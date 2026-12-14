//! Platform announcements (the Updates and New listings tabs of the bell) and votes on requested
//! contracts (the Vote tab). Tables live in the `comms` schema (migration 000037); admin-svc writes
//! them, this module serves traders. Live copies go out on the WebSocket `announcements` channel.
//!
//! * Reading needs no sign-in. Signed-in readers also get read flags, unread counts, their own vote
//!   and the vote results. Logged-out readers never see vote counts.
//! * Voting, taking a vote back and marking read need a signed-in account (scope `account:read`).

use super::*;
use std::{collections::HashMap, sync::Mutex, sync::OnceLock};

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 100;
const MAX_IDS_PER_MARK: usize = 200;
const POLL_LIST_LIMIT: i64 = 50;
/// Closed polls stay listed this long.
const CLOSED_POLL_DAYS: i32 = 30;
/// Per account, per minute (on top of the gateway-wide write limit).
const VOTES_PER_MINUTE: u32 = 30;
const MARKS_PER_MINUTE: u32 = 60;

pub(crate) const CHOICES: &[&str] = &["INTERESTED", "NOT_INTERESTED"];
pub(crate) const SIZE_BUCKETS: &[&str] = &["LT_100", "100_1K", "1K_10K", "GT_10K"];

// ---------------------------------------------------------------- helpers

fn storage_error(error: sqlx::Error) -> Response {
    tracing::error!(%error, "comms storage error");
    error_response(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "announcement storage failed")
}

/// The signed-in user when credentials are sent, `None` when none are. Bad credentials are refused
/// rather than silently treated as logged out, so a client notices an expired token.
fn optional_user(headers: &HeaderMap, auth: &Authenticator) -> Result<Option<String>, Response> {
    if !headers.contains_key("authorization") && !headers.contains_key("x-api-key") {
        return Ok(None);
    }
    authenticated_user_with_scope(headers, auth, "account:read").map(Some)
}

/// `UPDATE` / `LISTING` / `VOTE`; the tab names the panel uses are accepted too.
pub(crate) fn parse_category(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "UPDATE" | "UPDATES" => Some("UPDATE"),
        "LISTING" | "LISTINGS" => Some("LISTING"),
        "VOTE" | "VOTES" => Some("VOTE"),
        _ => None,
    }
}

pub(crate) fn clamp_limit(requested: Option<i64>) -> i64 {
    requested.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// The language a reader asked for, as a two-letter code (`hi-IN` → `hi`), or `None` for English or
/// anything unreadable. Only approved translations are ever returned; otherwise English.
pub(crate) fn parse_lang(raw: Option<&str>) -> Option<String> {
    let code = raw?.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    (code.len() == 2 && code.bytes().all(|b| b.is_ascii_lowercase()) && code != "en").then_some(code)
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct LangQuery {
    #[serde(default)]
    lang: Option<String>,
}

/// A small per-account, per-minute counter. Returns the seconds to wait when over the limit.
fn over_limit(bucket: &str, user_id: &str, limit: u32) -> Option<u64> {
    static WINDOWS: OnceLock<Mutex<HashMap<String, (u64, u32)>>> = OnceLock::new();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let minute = now / 60;
    let mut map = WINDOWS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner());
    if map.len() > 50_000 {
        map.retain(|_, (m, _)| *m == minute);
    }
    let entry = map.entry(format!("{bucket}:{user_id}")).or_insert((minute, 0));
    if entry.0 != minute {
        *entry = (minute, 0);
    }
    if entry.1 >= limit {
        return Some(60 - now % 60);
    }
    entry.1 += 1;
    None
}

fn rate_limited(retry: u64) -> Response {
    let mut response = error_response(StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED", "too many requests, slow down");
    if let Ok(value) = header::HeaderValue::from_str(&retry.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

fn iso(value: Option<DateTime<Utc>>) -> Value {
    value.map(|t| json!(t.to_rfc3339())).unwrap_or(Value::Null)
}

// ---------------------------------------------------------------- announcements

#[derive(Debug, Default, Deserialize)]
pub(crate) struct AnnouncementQuery {
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    /// Page back: only items with an id below this one (the previous `next_before`).
    #[serde(default)]
    before: Option<i64>,
    /// Two-letter language code; approved translations are returned where they exist.
    #[serde(default)]
    lang: Option<String>,
}

const VISIBLE: &str = "a.status = 'PUBLISHED' AND (a.expires_at IS NULL OR a.expires_at > now())";

fn announcement_json(row: &sqlx::postgres::PgRow) -> Value {
    json!({
        "announcement_id": row.get::<i64, _>("announcement_id"),
        "category": row.get::<String, _>("category"),
        "severity": row.get::<String, _>("severity"),
        "title": row.get::<String, _>("title"),
        "body": row.get::<String, _>("body"),
        "link_kind": row.get::<Option<String>, _>("link_kind"),
        "link_ref": row.get::<Option<String>, _>("link_ref"),
        "meta": row.get::<Value, _>("meta"),
        "published_at": iso(row.get::<Option<DateTime<Utc>>, _>("published_at")),
        "edited": row.get::<Option<DateTime<Utc>>, _>("edited_at").is_some(),
        "read": row.get::<bool, _>("read"),
        "lang": row.get::<String, _>("lang"),
    })
}

/// Unread counts per tab for one user: `{updates, listings, votes}`.
pub(crate) async fn unread_counts(pool: &PgPool, user_id: &str) -> Result<Value, sqlx::Error> {
    let rows = sqlx::query(&format!(
        "SELECT a.category, count(*) AS n FROM comms.announcements a \
         LEFT JOIN comms.announcement_cursors c ON c.user_id = $1 AND c.category = a.category \
         WHERE {VISIBLE} AND a.announcement_id > COALESCE(c.read_through_id, 0) \
           AND NOT EXISTS (SELECT 1 FROM comms.announcement_reads r WHERE r.user_id = $1 AND r.announcement_id = a.announcement_id) \
         GROUP BY a.category"
    ))
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let mut out = json!({"updates": 0, "listings": 0, "votes": 0});
    for row in rows {
        let key = match row.get::<String, _>("category").as_str() {
            "UPDATE" => "updates",
            "LISTING" => "listings",
            _ => "votes",
        };
        out[key] = json!(row.get::<i64, _>("n"));
    }
    Ok(out)
}

/// Published, unexpired items, newest first, with read flags for `user`.
/// Which announcements to load: a page of the list, or one item.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct AnnouncementSelect<'a> {
    pub category: Option<&'a str>,
    pub before: Option<i64>,
    pub only: Option<i64>,
    pub lang: Option<&'a str>,
}

pub(crate) async fn load_announcements(
    pool: &PgPool,
    user: Option<&str>,
    pick: AnnouncementSelect<'_>,
    limit: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(&format!(
        "SELECT a.announcement_id, a.category, a.severity, a.link_kind, a.link_ref, a.meta, a.published_at, a.edited_at, \
                COALESCE(t.title, a.title) AS title, CASE WHEN t.lang IS NULL THEN a.body ELSE t.body END AS body, \
                COALESCE(t.lang, 'en') AS lang, \
                CASE WHEN $1::text IS NULL THEN false \
                     ELSE (a.announcement_id <= COALESCE(c.read_through_id, 0) OR r.user_id IS NOT NULL) END AS read \
         FROM comms.announcements a \
         LEFT JOIN comms.announcement_cursors c ON c.user_id = $1 AND c.category = a.category \
         LEFT JOIN comms.announcement_reads r ON r.user_id = $1 AND r.announcement_id = a.announcement_id \
         LEFT JOIN comms.announcement_translations t ON t.announcement_id = a.announcement_id AND t.lang = $5 AND t.status = 'APPROVED' \
         WHERE {VISIBLE} AND ($2::text IS NULL OR a.category = $2) AND ($3::bigint IS NULL OR a.announcement_id < $3) \
           AND ($6::bigint IS NULL OR a.announcement_id = $6) \
         ORDER BY a.announcement_id DESC LIMIT $4"
    ))
    .bind(user)
    .bind(pick.category)
    .bind(pick.before)
    .bind(limit)
    .bind(pick.lang)
    .bind(pick.only)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(announcement_json).collect())
}

pub(crate) async fn list_announcements(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<AnnouncementQuery>,
) -> Response {
    let user = match optional_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let category = match query.category.as_deref().filter(|c| !c.trim().is_empty()) {
        None => None,
        Some(raw) => match parse_category(raw) {
            Some(value) => Some(value),
            None => return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "category must be UPDATE, LISTING or VOTE"),
        },
    };
    let limit = clamp_limit(query.limit);
    let lang = parse_lang(query.lang.as_deref());
    let pick = AnnouncementSelect { category, before: query.before, only: None, lang: lang.as_deref() };
    let items = match load_announcements(&state.pool, user.as_deref(), pick, limit).await {
        Ok(items) => items,
        Err(error) => return storage_error(error),
    };
    let unread = match &user {
        Some(user_id) => match unread_counts(&state.pool, user_id).await {
            Ok(value) => value,
            Err(error) => return storage_error(error),
        },
        None => Value::Null,
    };
    let next_before = if items.len() as i64 == limit { items.last().and_then(|i| i["announcement_id"].as_i64()) } else { None };
    Json(json!({"count": items.len(), "announcements": items, "unread": unread, "next_before": next_before})).into_response()
}

/// One published item, e.g. to fetch it again in the reader's language after a live message.
pub(crate) async fn get_announcement(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(query): Query<LangQuery>,
) -> Response {
    let user = match optional_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let lang = parse_lang(query.lang.as_deref());
    let pick = AnnouncementSelect { only: Some(id), lang: lang.as_deref(), ..Default::default() };
    match load_announcements(&state.pool, user.as_deref(), pick, 1).await {
        Ok(mut items) if !items.is_empty() => Json(json!({"announcement": items.remove(0)})).into_response(),
        Ok(_) => error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "no such announcement"),
        Err(error) => storage_error(error),
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct MarkRead {
    #[serde(default)]
    ids: Vec<i64>,
    #[serde(default)]
    all: bool,
    /// With `all`: only this tab. Without: every tab.
    #[serde(default)]
    category: Option<String>,
}

pub(crate) fn validate_mark_read(input: &MarkRead) -> Result<Option<&'static str>, String> {
    if !input.all && input.ids.is_empty() {
        return Err("give ids: [..] or all: true".into());
    }
    if input.all && !input.ids.is_empty() {
        return Err("give either ids or all, not both".into());
    }
    if input.ids.len() > MAX_IDS_PER_MARK {
        return Err(format!("at most {MAX_IDS_PER_MARK} ids per request"));
    }
    match input.category.as_deref().filter(|c| !c.trim().is_empty()) {
        None => Ok(None),
        Some(_) if !input.all => Err("category only goes with all: true".into()),
        Some(raw) => parse_category(raw).map(Some).ok_or_else(|| "category must be UPDATE, LISTING or VOTE".into()),
    }
}

/// Marks items read: by id, or every published item (of one tab, or all tabs) via the cursors.
pub(crate) async fn mark(pool: &PgPool, user_id: &str, ids: &[i64], all: bool, category: Option<&str>) -> Result<u64, sqlx::Error> {
    let done = if all {
        sqlx::query(
            "INSERT INTO comms.announcement_cursors (user_id, category, read_through_id) \
             SELECT $1, category, max(announcement_id) FROM comms.announcements \
             WHERE status = 'PUBLISHED' AND ($2::text IS NULL OR category = $2) GROUP BY category \
             ON CONFLICT (user_id, category) DO UPDATE \
               SET read_through_id = GREATEST(comms.announcement_cursors.read_through_id, EXCLUDED.read_through_id), updated_at = now()",
        )
        .bind(user_id)
        .bind(category)
        .execute(pool)
        .await?
    } else {
        sqlx::query(
            "INSERT INTO comms.announcement_reads (user_id, announcement_id) \
             SELECT $1, a.announcement_id FROM comms.announcements a WHERE a.announcement_id = ANY($2) AND a.status = 'PUBLISHED' \
             ON CONFLICT DO NOTHING",
        )
        .bind(user_id)
        .bind(ids)
        .execute(pool)
        .await?
    };
    Ok(done.rows_affected())
}

/// Idempotent, so it takes no Idempotency-Key.
pub(crate) async fn mark_read(State(state): State<AppState>, headers: HeaderMap, Json(input): Json<MarkRead>) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "account:read") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let category = match validate_mark_read(&input) {
        Ok(value) => value,
        Err(message) => return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &message),
    };
    if let Some(retry) = over_limit("mark", &user_id, MARKS_PER_MINUTE) {
        return rate_limited(retry);
    }
    let marked = match mark(&state.pool, &user_id, &input.ids, input.all, category).await {
        Ok(count) => count,
        Err(error) => return storage_error(error),
    };
    match unread_counts(&state.pool, &user_id).await {
        Ok(unread) => Json(json!({"marked": marked, "unread": unread})).into_response(),
        Err(error) => storage_error(error),
    }
}

// ---------------------------------------------------------------- polls

#[derive(Debug, Default, Deserialize)]
pub(crate) struct PollQuery {
    /// `open` (default) or `closed`.
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    lang: Option<String>,
}

/// Columns for one poll as seen by `$1` (a user id, or NULL when logged out) in language `$2`. A poll past its end
/// time reads as CLOSED even before the background job has closed it.
const POLL_SELECT: &str = "SELECT p.poll_id, COALESCE(pt.question, p.question) AS question, \
       CASE WHEN pt.lang IS NULL THEN p.details ELSE pt.details END AS details, COALESCE(pt.lang, 'en') AS lang, p.kind, p.category, \
       CASE WHEN p.status = 'OPEN' AND p.closes_at <= now() THEN 'CLOSED' ELSE p.status END AS status, \
       p.opens_at, p.closes_at, p.outcome, p.listed_ticker, p.interested_count, p.not_interested_count, \
       v.choice AS my_choice, v.size_bucket AS my_size, \
       CASE WHEN $1::text IS NULL THEN NULL ELSE \
         (SELECT COALESCE(jsonb_object_agg(s.size_bucket, s.n), '{}'::jsonb) FROM \
            (SELECT size_bucket, count(*) AS n FROM comms.poll_votes \
             WHERE poll_id = p.poll_id AND size_bucket IS NOT NULL GROUP BY size_bucket) s) END AS sizes \
     FROM comms.polls p \
     LEFT JOIN comms.poll_votes v ON v.poll_id = p.poll_id AND v.user_id = $1 \
     LEFT JOIN comms.poll_translations pt ON pt.poll_id = p.poll_id AND pt.lang = $2 AND pt.status = 'APPROVED'";

pub(crate) fn poll_json(row: &sqlx::postgres::PgRow, signed_in: bool) -> Value {
    let interested = row.get::<i32, _>("interested_count") as i64;
    let not_interested = row.get::<i32, _>("not_interested_count") as i64;
    let my_vote = row
        .get::<Option<String>, _>("my_choice")
        .map(|choice| json!({"choice": choice, "size_bucket": row.get::<Option<String>, _>("my_size")}));
    let results = if signed_in {
        let mut sizes = row.get::<Option<Value>, _>("sizes").unwrap_or_else(|| json!({}));
        for bucket in SIZE_BUCKETS {
            if sizes.get(*bucket).is_none() {
                sizes[*bucket] = json!(0);
            }
        }
        json!({"interested": interested, "not_interested": not_interested, "total": interested + not_interested, "sizes": sizes})
    } else {
        Value::Null
    };
    json!({
        "poll_id": row.get::<i64, _>("poll_id"),
        "question": row.get::<String, _>("question"),
        "details": row.get::<String, _>("details"),
        "kind": row.get::<String, _>("kind"),
        "category": row.get::<String, _>("category"),
        "status": row.get::<String, _>("status"),
        "opens_at": row.get::<DateTime<Utc>, _>("opens_at").to_rfc3339(),
        "closes_at": row.get::<DateTime<Utc>, _>("closes_at").to_rfc3339(),
        "outcome": row.get::<Option<String>, _>("outcome"),
        "listed_ticker": row.get::<Option<String>, _>("listed_ticker"),
        "my_vote": my_vote,
        "results": results,
        "lang": row.get::<String, _>("lang"),
    })
}

pub(crate) async fn load_poll(pool: &PgPool, poll_id: i64, user: Option<&str>, lang: Option<&str>) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query(&format!("{POLL_SELECT} WHERE p.poll_id = $3 AND p.status <> 'CANCELLED'"))
        .bind(user)
        .bind(lang)
        .bind(poll_id)
        .fetch_optional(pool)
        .await?;
    Ok(row.map(|row| poll_json(&row, user.is_some())))
}

/// Open polls (closing soonest first) or polls closed in the last 30 days (latest first).
pub(crate) async fn load_polls(pool: &PgPool, user: Option<&str>, closed: bool, lang: Option<&str>) -> Result<Vec<Value>, sqlx::Error> {
    let sql = if closed {
        format!(
            "{POLL_SELECT} WHERE (p.status = 'CLOSED' OR (p.status = 'OPEN' AND p.closes_at <= now())) \
             AND p.closes_at > now() - make_interval(days => {CLOSED_POLL_DAYS}) ORDER BY p.closes_at DESC LIMIT {POLL_LIST_LIMIT}"
        )
    } else {
        format!("{POLL_SELECT} WHERE p.status = 'OPEN' AND p.closes_at > now() ORDER BY p.closes_at ASC LIMIT {POLL_LIST_LIMIT}")
    };
    let rows = sqlx::query(&sql).bind(user).bind(lang).fetch_all(pool).await?;
    Ok(rows.iter().map(|row| poll_json(row, user.is_some())).collect())
}

pub(crate) async fn list_polls(State(state): State<AppState>, headers: HeaderMap, Query(query): Query<PollQuery>) -> Response {
    let user = match optional_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let closed = match query.status.as_deref().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("open") => false,
        Some("closed") => true,
        Some(_) => return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", "status must be open or closed"),
    };
    let lang = parse_lang(query.lang.as_deref());
    match load_polls(&state.pool, user.as_deref(), closed, lang.as_deref()).await {
        Ok(polls) => Json(json!({"count": polls.len(), "polls": polls})).into_response(),
        Err(error) => storage_error(error),
    }
}

pub(crate) async fn get_poll(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(poll_id): Path<i64>,
    Query(query): Query<LangQuery>,
) -> Response {
    let user = match optional_user(&headers, &state.auth) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let lang = parse_lang(query.lang.as_deref());
    match load_poll(&state.pool, poll_id, user.as_deref(), lang.as_deref()).await {
        Ok(Some(poll)) => Json(json!({"poll": poll})).into_response(),
        Ok(None) => error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "no such poll"),
        Err(error) => storage_error(error),
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct VoteInput {
    #[serde(default)]
    choice: String,
    #[serde(default)]
    size_bucket: Option<String>,
}

/// The normalised choice and size, or why the vote is refused.
pub(crate) fn validate_vote(input: &VoteInput) -> Result<(&'static str, Option<&'static str>), String> {
    let choice = input.choice.trim().to_ascii_uppercase();
    let choice = CHOICES.iter().find(|c| **c == choice).copied().ok_or("choice must be INTERESTED or NOT_INTERESTED")?;
    let size = match input.size_bucket.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(raw) => {
            let raw = raw.to_ascii_uppercase();
            Some(SIZE_BUCKETS.iter().find(|b| **b == raw).copied().ok_or("size_bucket must be LT_100, 100_1K, 1K_10K or GT_10K")?)
        }
    };
    if size.is_some() && choice != "INTERESTED" {
        return Err("a trade size only goes with INTERESTED".into());
    }
    Ok((choice, size))
}

#[derive(Debug, PartialEq)]
pub(crate) enum VoteOutcome {
    Saved,
    NoPoll,
    Closed,
}

/// Whether the poll exists and is still taking votes.
async fn poll_open(pool: &PgPool, poll_id: i64) -> Result<VoteOutcome, sqlx::Error> {
    let open: Option<bool> = sqlx::query_scalar(
        "SELECT status = 'OPEN' AND closes_at > now() FROM comms.polls WHERE poll_id = $1 AND status <> 'CANCELLED'",
    )
    .bind(poll_id)
    .fetch_optional(pool)
    .await?;
    Ok(match open {
        None => VoteOutcome::NoPoll,
        Some(false) => VoteOutcome::Closed,
        Some(true) => VoteOutcome::Saved,
    })
}

/// Saves or replaces a vote. The same choice again without a size keeps the size already given.
pub(crate) async fn save_vote(
    pool: &PgPool,
    poll_id: i64,
    user_id: &str,
    choice: &str,
    size: Option<&str>,
) -> Result<VoteOutcome, sqlx::Error> {
    let done = sqlx::query(
        "INSERT INTO comms.poll_votes (poll_id, user_id, choice, size_bucket) \
         SELECT p.poll_id, $2, $3, $4 FROM comms.polls p WHERE p.poll_id = $1 AND p.status = 'OPEN' AND p.closes_at > now() \
         ON CONFLICT (poll_id, user_id) DO UPDATE SET \
           size_bucket = CASE WHEN EXCLUDED.size_bucket IS NULL AND comms.poll_votes.choice = EXCLUDED.choice \
                              THEN comms.poll_votes.size_bucket ELSE EXCLUDED.size_bucket END, \
           choice = EXCLUDED.choice, updated_at = now()",
    )
    .bind(poll_id)
    .bind(user_id)
    .bind(choice)
    .bind(size)
    .execute(pool)
    .await?;
    if done.rows_affected() > 0 {
        Ok(VoteOutcome::Saved)
    } else {
        poll_open(pool, poll_id).await
    }
}

/// Takes a vote back while the poll is open. No vote to take back is fine (`Saved`).
pub(crate) async fn remove_vote(pool: &PgPool, poll_id: i64, user_id: &str) -> Result<VoteOutcome, sqlx::Error> {
    match poll_open(pool, poll_id).await? {
        VoteOutcome::Saved => {}
        other => return Ok(other),
    }
    sqlx::query(
        "DELETE FROM comms.poll_votes v USING comms.polls p \
         WHERE v.poll_id = $1 AND v.user_id = $2 AND p.poll_id = v.poll_id AND p.status = 'OPEN' AND p.closes_at > now()",
    )
    .bind(poll_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(VoteOutcome::Saved)
}

async fn poll_response(pool: &PgPool, poll_id: i64, user_id: &str, lang: Option<&str>) -> Response {
    match load_poll(pool, poll_id, Some(user_id), lang).await {
        Ok(Some(poll)) => Json(json!({"poll": poll})).into_response(),
        Ok(None) => error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "no such poll"),
        Err(error) => storage_error(error),
    }
}

/// Saves or replaces the caller's vote. Sending the same choice again without a size keeps the size
/// already given, so "I'd trade this" followed by a size pick works in either order.
pub(crate) async fn vote(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(poll_id): Path<i64>,
    Query(query): Query<LangQuery>,
    Json(input): Json<VoteInput>,
) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "account:read") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let (choice, size) = match validate_vote(&input) {
        Ok(value) => value,
        Err(message) => return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &message),
    };
    if let Some(retry) = over_limit("vote", &user_id, VOTES_PER_MINUTE) {
        return rate_limited(retry);
    }
    match save_vote(&state.pool, poll_id, &user_id, choice, size).await {
        Ok(VoteOutcome::Saved) => poll_response(&state.pool, poll_id, &user_id, parse_lang(query.lang.as_deref()).as_deref()).await,
        Ok(VoteOutcome::NoPoll) => error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "no such poll"),
        Ok(VoteOutcome::Closed) => error_response(StatusCode::CONFLICT, "POLL_CLOSED", "voting on this poll has ended"),
        Err(error) => storage_error(error),
    }
}

/// Takes the caller's vote back while the poll is open. Taking back a vote that is not there is fine.
pub(crate) async fn unvote(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(poll_id): Path<i64>,
    Query(query): Query<LangQuery>,
) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "account:read") {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Some(retry) = over_limit("vote", &user_id, VOTES_PER_MINUTE) {
        return rate_limited(retry);
    }
    match remove_vote(&state.pool, poll_id, &user_id).await {
        Ok(VoteOutcome::Saved) => {}
        Ok(VoteOutcome::NoPoll) => return error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "no such poll"),
        Ok(VoteOutcome::Closed) => return error_response(StatusCode::CONFLICT, "POLL_CLOSED", "voting on this poll has ended"),
        Err(error) => return storage_error(error),
    }
    poll_response(&state.pool, poll_id, &user_id, parse_lang(query.lang.as_deref()).as_deref()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_are_two_letter_codes() {
        assert_eq!(parse_lang(Some("hi-IN")), Some("hi".into()));
        assert_eq!(parse_lang(Some(" AR ")), Some("ar".into()));
        assert_eq!(parse_lang(Some("en-GB")), None, "English is the item itself");
        assert_eq!(parse_lang(Some("klingon")), None);
        assert_eq!(parse_lang(Some("")), None);
        assert_eq!(parse_lang(None), None);
    }

    #[test]
    fn categories_accept_tab_names() {
        assert_eq!(parse_category("updates"), Some("UPDATE"));
        assert_eq!(parse_category(" LISTING "), Some("LISTING"));
        assert_eq!(parse_category("Votes"), Some("VOTE"));
        assert_eq!(parse_category("account"), None);
    }

    #[test]
    fn mark_read_needs_ids_or_all() {
        let ok = |ids: Vec<i64>, all: bool, category: Option<&str>| {
            validate_mark_read(&MarkRead { ids, all, category: category.map(str::to_owned) })
        };
        assert!(ok(vec![], false, None).is_err());
        assert!(ok(vec![1], true, None).is_err());
        assert_eq!(ok(vec![1, 2], false, None), Ok(None));
        assert_eq!(ok(vec![], true, Some("listings")), Ok(Some("LISTING")));
        assert!(ok(vec![1], false, Some("UPDATE")).is_err(), "category only with all");
        assert!(ok(vec![], true, Some("nope")).is_err());
        assert!(ok((0..201).collect(), false, None).is_err());
    }

    #[test]
    fn votes_are_checked() {
        let v = |choice: &str, size: Option<&str>| validate_vote(&VoteInput { choice: choice.into(), size_bucket: size.map(str::to_owned) });
        assert_eq!(v("interested", None), Ok(("INTERESTED", None)));
        assert_eq!(v("INTERESTED", Some("1k_10k")), Ok(("INTERESTED", Some("1K_10K"))));
        assert_eq!(v("NOT_INTERESTED", Some("")), Ok(("NOT_INTERESTED", None)));
        assert!(v("NOT_INTERESTED", Some("LT_100")).is_err(), "no size with Not for me");
        assert!(v("maybe", None).is_err());
        assert!(v("INTERESTED", Some("HUGE")).is_err());
    }

    #[test]
    fn the_per_account_limit_resets() {
        let user = format!("limit-test-{}", std::process::id());
        for _ in 0..3 {
            assert!(over_limit("t", &user, 3).is_none());
        }
        assert!(over_limit("t", &user, 3).is_some());
        assert!(over_limit("t", "someone-else", 3).is_none(), "accounts do not share a budget");
    }

    /// Against a real database: set GW_TEST_DATABASE_URL to a migrated database (000037 included).
    #[tokio::test]
    async fn announcements_read_state_and_votes_against_the_database() {
        let Ok(url) = std::env::var("GW_TEST_DATABASE_URL") else {
            eprintln!("skipped: GW_TEST_DATABASE_URL not set");
            return;
        };
        let pool = sqlx::postgres::PgPoolOptions::new().max_connections(2).connect(&url).await.unwrap();
        for q in [
            "DELETE FROM comms.polls WHERE question LIKE 'ZCOMMS%'",
            "DELETE FROM comms.announcements WHERE title LIKE 'ZCOMMS%'",
            "DELETE FROM comms.announcement_cursors WHERE user_id LIKE 'zcomms-%'",
        ] {
            sqlx::query(q).execute(&pool).await.unwrap();
        }
        let mut ids = Vec::new();
        for (category, status, title) in [
            ("UPDATE", "PUBLISHED", "ZCOMMS update one"),
            ("UPDATE", "PUBLISHED", "ZCOMMS update two"),
            ("LISTING", "PUBLISHED", "ZCOMMS listing one"),
            ("UPDATE", "DRAFT", "ZCOMMS draft"),
            ("UPDATE", "WITHDRAWN", "ZCOMMS withdrawn"),
        ] {
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO comms.announcements (category, status, title, published_at) \
                 VALUES ($1, $2, $3, CASE WHEN $2 = 'DRAFT' THEN NULL ELSE now() END) RETURNING announcement_id",
            )
            .bind(category).bind(status).bind(title).fetch_one(&pool).await.unwrap();
            ids.push(id);
        }
        let ours = |items: &[Value]| items.iter().filter(|i| i["title"].as_str().unwrap_or("").starts_with("ZCOMMS")).cloned().collect::<Vec<_>>();

        // Logged out: published only, no read flags.
        let anon = ours(&load_announcements(&pool, None, AnnouncementSelect::default(), 100).await.unwrap());
        assert_eq!(anon.len(), 3, "drafts and withdrawn items never show");
        assert!(anon.iter().all(|i| i["read"] == false));
        assert_eq!(ours(&load_announcements(&pool, None, AnnouncementSelect { category: Some("LISTING"), ..Default::default() }, 100).await.unwrap()).len(), 1);

        // Read by id, then mark one tab read with the cursor.
        let user = "zcomms-alice";
        let before = unread_counts(&pool, user).await.unwrap();
        assert_eq!(mark(&pool, user, &[ids[0], ids[3]], false, None).await.unwrap(), 1, "a draft cannot be marked");
        let after = unread_counts(&pool, user).await.unwrap();
        assert_eq!(after["updates"].as_i64().unwrap(), before["updates"].as_i64().unwrap() - 1);
        mark(&pool, user, &[], true, Some("UPDATE")).await.unwrap();
        let after = unread_counts(&pool, user).await.unwrap();
        assert_eq!(after["updates"], 0);
        assert_eq!(after["listings"].as_i64().unwrap(), before["listings"].as_i64().unwrap(), "other tabs untouched");
        let seen = ours(&load_announcements(&pool, Some(user), AnnouncementSelect::default(), 100).await.unwrap());
        assert!(seen.iter().filter(|i| i["category"] == "UPDATE").all(|i| i["read"] == true));
        assert!(seen.iter().filter(|i| i["category"] == "LISTING").all(|i| i["read"] == false));

        // Translations: only approved ones are shown, in the language asked for; English otherwise.
        sqlx::query("INSERT INTO comms.announcement_translations (announcement_id, lang, title, body, status, approved_at) VALUES ($1, 'hi', 'ZCOMMS हिंदी शीर्षक', 'पाठ', 'APPROVED', now()), ($2, 'hi', 'ZCOMMS draft only', '', 'DRAFT', NULL)")
            .bind(ids[0]).bind(ids[1]).execute(&pool).await.unwrap();
        let hindi = load_announcements(&pool, None, AnnouncementSelect { only: Some(ids[0]), lang: Some("hi"), ..Default::default() }, 1).await.unwrap();
        assert_eq!((hindi[0]["title"].as_str(), hindi[0]["body"].as_str(), hindi[0]["lang"].as_str()), (Some("ZCOMMS हिंदी शीर्षक"), Some("पाठ"), Some("hi")));
        let draft = load_announcements(&pool, None, AnnouncementSelect { only: Some(ids[1]), lang: Some("hi"), ..Default::default() }, 1).await.unwrap();
        assert_eq!((draft[0]["title"].as_str(), draft[0]["lang"].as_str()), (Some("ZCOMMS update two"), Some("en")), "a draft translation is never shown");
        let arabic = load_announcements(&pool, None, AnnouncementSelect { only: Some(ids[0]), lang: Some("ar"), ..Default::default() }, 1).await.unwrap();
        assert_eq!(arabic[0]["lang"], "en", "no Arabic yet: English");
        assert!(load_announcements(&pool, None, AnnouncementSelect { only: Some(ids[3]), ..Default::default() }, 1).await.unwrap().is_empty(), "drafts are not readable by id either");

        // Polls: results only for signed-in readers, votes replace votes, sizes stick, votes come back.
        let poll: i64 = sqlx::query_scalar(
            "INSERT INTO comms.polls (question, kind, category, closes_at) VALUES ('ZCOMMS will this be listed?', 'BINARY', 'Finance', now() + interval '7 days') RETURNING poll_id",
        )
        .fetch_one(&pool).await.unwrap();
        assert_eq!(save_vote(&pool, poll, "zcomms-a", "INTERESTED", None).await.unwrap(), VoteOutcome::Saved);
        assert_eq!(save_vote(&pool, poll, "zcomms-a", "INTERESTED", Some("1K_10K")).await.unwrap(), VoteOutcome::Saved);
        assert_eq!(save_vote(&pool, poll, "zcomms-a", "INTERESTED", None).await.unwrap(), VoteOutcome::Saved);
        save_vote(&pool, poll, "zcomms-b", "NOT_INTERESTED", None).await.unwrap();
        save_vote(&pool, poll, "zcomms-c", "INTERESTED", Some("LT_100")).await.unwrap();
        let mine = load_poll(&pool, poll, Some("zcomms-a"), None).await.unwrap().unwrap();
        assert_eq!(mine["my_vote"]["size_bucket"], "1K_10K", "the size stays when the same choice is sent again");
        assert_eq!(mine["results"]["interested"], 2);
        assert_eq!(mine["results"]["not_interested"], 1);
        assert_eq!(mine["results"]["total"], 3);
        assert_eq!(mine["results"]["sizes"]["1K_10K"], 1);
        assert_eq!(mine["results"]["sizes"]["GT_10K"], 0);
        let watcher = load_poll(&pool, poll, Some("zcomms-z"), None).await.unwrap().unwrap();
        assert_eq!(watcher["my_vote"], Value::Null);
        assert_eq!(watcher["results"]["total"], 3, "signed-in traders see results before voting");
        sqlx::query("INSERT INTO comms.poll_translations (poll_id, lang, question, details, status, approved_at) VALUES ($1, 'ar', 'ZCOMMS سؤال', '', 'APPROVED', now())")
            .bind(poll).execute(&pool).await.unwrap();
        let ar = load_poll(&pool, poll, Some("zcomms-z"), Some("ar")).await.unwrap().unwrap();
        assert_eq!((ar["question"].as_str(), ar["lang"].as_str(), ar["results"]["total"].as_i64()), (Some("ZCOMMS سؤال"), Some("ar"), Some(3)));
        assert_eq!(load_polls(&pool, None, false, Some("ar")).await.unwrap().iter().find(|p| p["poll_id"] == poll).unwrap()["question"], "ZCOMMS سؤال");
        let anon = load_poll(&pool, poll, None, None).await.unwrap().unwrap();
        assert_eq!(anon["results"], Value::Null, "logged-out visitors never see counts");

        save_vote(&pool, poll, "zcomms-a", "NOT_INTERESTED", None).await.unwrap();
        let switched = load_poll(&pool, poll, Some("zcomms-a"), None).await.unwrap().unwrap();
        assert_eq!(switched["my_vote"]["size_bucket"], Value::Null, "switching to Not for me drops the size");
        assert_eq!(switched["results"]["interested"], 1);
        assert_eq!(remove_vote(&pool, poll, "zcomms-a").await.unwrap(), VoteOutcome::Saved);
        assert_eq!(remove_vote(&pool, poll, "zcomms-a").await.unwrap(), VoteOutcome::Saved, "taking back twice is fine");
        let gone = load_poll(&pool, poll, Some("zcomms-a"), None).await.unwrap().unwrap();
        assert_eq!(gone["my_vote"], Value::Null);
        assert_eq!(gone["results"]["total"], 2);
        assert!(load_polls(&pool, None, false, None).await.unwrap().iter().any(|p| p["poll_id"] == poll));

        // Past its end time: reads as closed, refuses votes, lists under closed.
        sqlx::query("UPDATE comms.polls SET opens_at = now() - interval '8 days', closes_at = now() - interval '1 minute' WHERE poll_id = $1")
            .bind(poll).execute(&pool).await.unwrap();
        assert_eq!(save_vote(&pool, poll, "zcomms-d", "INTERESTED", None).await.unwrap(), VoteOutcome::Closed);
        assert_eq!(remove_vote(&pool, poll, "zcomms-b").await.unwrap(), VoteOutcome::Closed);
        assert_eq!(load_poll(&pool, poll, None, None).await.unwrap().unwrap()["status"], "CLOSED");
        assert!(load_polls(&pool, None, true, None).await.unwrap().iter().any(|p| p["poll_id"] == poll));
        assert!(!load_polls(&pool, None, false, None).await.unwrap().iter().any(|p| p["poll_id"] == poll));
        assert_eq!(save_vote(&pool, i64::MAX, "zcomms-d", "INTERESTED", None).await.unwrap(), VoteOutcome::NoPoll);

        for q in [
            "DELETE FROM comms.polls WHERE question LIKE 'ZCOMMS%'",
            "DELETE FROM comms.announcements WHERE title LIKE 'ZCOMMS%'",
            "DELETE FROM comms.announcement_cursors WHERE user_id LIKE 'zcomms-%'",
        ] {
            sqlx::query(q).execute(&pool).await.unwrap();
        }
    }
}
