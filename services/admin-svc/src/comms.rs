//! Announcements, contract requests and votes on them, for operators. Traders read these through
//! gw-rest (`/v1/announcements`, `/v1/polls`); database triggers push live copies to the WebSocket
//! `announcements` channel (migration 000037).
//!
//! * OWNER and OPERATOR write (Important announcements included); other roles read only.
//! * Every write is in the audit log.
//! * Messages to one trader (request under review, in a vote, listed, declined; "a contract you voted
//!   for is live") go into `gateway.notifications`, whose trigger pushes them live.
//! * A background job publishes scheduled announcements and closes polls past their end time.
//! * Listing contracts posts one New listings item per event (`announce_listing`, called by the builder).
//! * `GET /admin/v1/comms/live` streams every vote, new or closed vote and announcement change to the
//!   admin panel as it happens (server-sent events), fed by the same NOTIFY channels as gw-ws.

use crate::{audit, auth::Operator, builder::require_writer, error::ApiError, AppState};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use futures_util::stream::{self, Stream, StreamExt};
use std::convert::Infallible;
use tokio::sync::broadcast;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{postgres::PgRow, PgPool, Postgres, Row, Transaction};
use std::collections::BTreeMap;
use std::time::Duration;

pub const CATEGORIES: &[&str] = &["UPDATE", "LISTING", "VOTE"];
pub const SEVERITIES: &[&str] = &["INFO", "IMPORTANT"];
pub const LINK_KINDS: &[&str] = &["MARKET", "EVENT", "SERIES", "REQUESTS", "URL"];
pub const REQUEST_CATEGORIES: &[&str] = &["Economics", "Finance", "Crypto", "Commodities", "Climate", "Geopolitics / Shipping"];
pub const DEFAULT_POLL_DAYS: i64 = 7;
pub const MAX_POLL_DAYS: i64 = 14;
const MIN_POLL_HOURS: i64 = 1;
const JOB_EVERY: Duration = Duration::from_secs(30);
/// Any constant shared by every admin-svc copy; only the holder runs the job.
pub const JOB_LOCK_KEY: i64 = 0x5341_5256_434f_4d4d; // "SARVCOMM"

fn iso(value: Option<DateTime<Utc>>) -> Value {
    value.map(|t| json!(t.to_rfc3339())).unwrap_or(Value::Null)
}

fn not_found(what: &str) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "NOT_FOUND", format!("no such {what}"))
}

fn conflict(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "CONFLICT", message)
}

/// An `ai_run_id` sent with an action: a positive id, or nothing.
pub fn check_ai_run(id: Option<i64>) -> Result<Option<i64>, ApiError> {
    match id {
        Some(n) if n <= 0 => Err(ApiError::invalid("ai_run_id must be a positive id")),
        other => Ok(other),
    }
}

fn trimmed(value: &Option<String>) -> Option<String> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned)
}

/// Records a message to one trader inside the caller's transaction.
async fn notify_user(
    tx: &mut Transaction<'_, Postgres>,
    user_id: &str,
    kind: &str,
    title: &str,
    message: &str,
    data: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO gateway.notifications (user_id, kind, title, message, data) VALUES ($1, $2, $3, $4, $5)")
        .bind(user_id)
        .bind(kind)
        .bind(title)
        .bind(message)
        .bind(&data)
        .execute(&mut **tx)
        .await
        .map(|_| ())
}

/// Shortens to at most `max` characters, ending with "…" when cut.
pub fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out = out.trim_end().to_owned();
    out.push('…');
    out
}

// ================================================================ announcements

const ANNOUNCEMENT_COLUMNS: &str = "announcement_id, category, severity, title, body, link_kind, link_ref, meta, status, \
     publish_at, published_at, expires_at, edited_at, source, dedupe_key, created_by, ai_run_id, created_at, updated_at";

fn announcement_json(row: &PgRow) -> Value {
    json!({
        "announcement_id": row.get::<i64, _>("announcement_id"),
        "category": row.get::<String, _>("category"),
        "severity": row.get::<String, _>("severity"),
        "title": row.get::<String, _>("title"),
        "body": row.get::<String, _>("body"),
        "link_kind": row.get::<Option<String>, _>("link_kind"),
        "link_ref": row.get::<Option<String>, _>("link_ref"),
        "meta": row.get::<Value, _>("meta"),
        "status": row.get::<String, _>("status"),
        "publish_at": iso(row.get("publish_at")),
        "published_at": iso(row.get("published_at")),
        "expires_at": iso(row.get("expires_at")),
        "edited_at": iso(row.get("edited_at")),
        "source": row.get::<String, _>("source"),
        "ai_run_id": row.get::<Option<i64>, _>("ai_run_id"),
        "created_at": iso(Some(row.get("created_at"))),
        "updated_at": iso(Some(row.get("updated_at"))),
    })
}

#[derive(Debug, Default, Deserialize)]
pub struct AnnouncementFilter {
    status: Option<String>,
    category: Option<String>,
    limit: Option<i64>,
}

pub async fn list_announcements(
    State(state): State<AppState>,
    _operator: Operator,
    Query(filter): Query<AnnouncementFilter>,
) -> Result<Json<Value>, ApiError> {
    let rows = sqlx::query(&format!(
        "SELECT {ANNOUNCEMENT_COLUMNS} FROM comms.announcements \
         WHERE ($1::text IS NULL OR status = upper($1)) AND ($2::text IS NULL OR category = upper($2)) \
         ORDER BY announcement_id DESC LIMIT $3"
    ))
    .bind(trimmed(&filter.status))
    .bind(trimmed(&filter.category))
    .bind(filter.limit.unwrap_or(100).clamp(1, 500))
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows.iter().map(announcement_json).collect();
    Ok(Json(json!({"count": items.len(), "announcements": items})))
}

/// Fields of a new or edited announcement. On an edit, absent fields stay as they are;
/// `link_kind: ""` removes the link and `expires_at: null` is not distinguishable from absent,
/// so use `clear_expiry: true` to remove an end time.
#[derive(Debug, Default, Deserialize)]
pub struct AnnouncementInput {
    pub category: Option<String>,
    pub severity: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub link_kind: Option<String>,
    pub link_ref: Option<String>,
    pub meta: Option<Value>,
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub clear_expiry: bool,
    /// The AI run that drafted this text, when it came from one (recorded on the item and in the audit log).
    pub ai_run_id: Option<i64>,
}

/// A complete, checked announcement.
#[derive(Debug, Clone, PartialEq)]
pub struct AnnouncementDraft {
    pub category: String,
    pub severity: String,
    pub title: String,
    pub body: String,
    pub link: Option<(String, Option<String>)>,
    pub meta: Value,
    pub expires_at: Option<DateTime<Utc>>,
}

/// Applies `input` on top of `base` (an existing item, or empty for a new one) and checks the result.
pub fn merge_announcement(base: Option<&AnnouncementDraft>, input: &AnnouncementInput, now: DateTime<Utc>) -> Result<AnnouncementDraft, String> {
    let pick = |new: &Option<String>, old: Option<&str>| new.as_deref().map(str::trim).map(str::to_owned).or(old.map(str::to_owned));
    let category = pick(&input.category, base.map(|b| b.category.as_str())).unwrap_or_default().to_ascii_uppercase();
    if !CATEGORIES.contains(&category.as_str()) {
        return Err("category must be UPDATE, LISTING or VOTE".into());
    }
    let severity = pick(&input.severity, base.map(|b| b.severity.as_str())).unwrap_or_else(|| "INFO".into()).to_ascii_uppercase();
    if !SEVERITIES.contains(&severity.as_str()) {
        return Err("severity must be INFO or IMPORTANT".into());
    }
    let title = pick(&input.title, base.map(|b| b.title.as_str())).unwrap_or_default();
    if !(5..=120).contains(&title.chars().count()) {
        return Err("title must be 5 to 120 characters".into());
    }
    let body = pick(&input.body, base.map(|b| b.body.as_str())).unwrap_or_default();
    if body.chars().count() > 600 {
        return Err("text must be at most 600 characters".into());
    }
    let link = match input.link_kind.as_deref().map(str::trim) {
        None => match base {
            Some(b) => match (&b.link, &input.link_ref) {
                // Only the target changed.
                (Some((kind, _)), Some(r)) => Some((kind.clone(), Some(r.trim().to_owned()))),
                (link, _) => link.clone(),
            },
            None if input.link_ref.as_deref().is_some_and(|r| !r.trim().is_empty()) => return Err("give link_kind with link_ref".into()),
            None => None,
        },
        Some("") => None,
        Some(kind) => {
            let kind = kind.to_ascii_uppercase();
            if !LINK_KINDS.contains(&kind.as_str()) {
                return Err("link_kind must be MARKET, EVENT, SERIES, REQUESTS or URL".into());
            }
            let target = trimmed(&input.link_ref).or_else(|| base.and_then(|b| b.link.as_ref().and_then(|(_, r)| r.clone())));
            Some((kind, target))
        }
    };
    if let Some((kind, target)) = &link {
        match (kind.as_str(), target.as_deref()) {
            ("REQUESTS", _) => {}
            (_, None) | (_, Some("")) => return Err("this link needs link_ref".into()),
            ("URL", Some(url)) if !url.starts_with("https://") => return Err("a web link must start with https://".into()),
            (_, Some(target)) if target.chars().count() > 300 => return Err("link_ref is too long".into()),
            _ => {}
        }
    }
    let link = link.map(|(kind, target)| if kind == "REQUESTS" { (kind, None) } else { (kind, target) });
    let meta = input.meta.clone().or_else(|| base.map(|b| b.meta.clone())).unwrap_or_else(|| json!({}));
    if !meta.is_object() {
        return Err("meta must be an object".into());
    }
    let expires_at = if input.clear_expiry { None } else { input.expires_at.or(base.and_then(|b| b.expires_at)) };
    if input.expires_at.is_some_and(|t| t <= now) {
        return Err("expires_at must be in the future".into());
    }
    Ok(AnnouncementDraft { category, severity, title, body, link, meta, expires_at })
}

fn draft_from_row(row: &PgRow) -> AnnouncementDraft {
    let kind: Option<String> = row.get("link_kind");
    AnnouncementDraft {
        category: row.get("category"),
        severity: row.get("severity"),
        title: row.get("title"),
        body: row.get("body"),
        link: kind.map(|k| (k, row.get("link_ref"))),
        meta: row.get("meta"),
        expires_at: row.get("expires_at"),
    }
}

pub async fn create_announcement(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Json(input): Json<AnnouncementInput>,
) -> Result<Response, ApiError> {
    require_writer(&operator)?;
    let ai_run_id = check_ai_run(input.ai_run_id)?;
    let draft = merge_announcement(None, &input, Utc::now()).map_err(ApiError::invalid)?;
    let mut tx = state.pool.begin().await?;
    let row = sqlx::query(&format!(
        "INSERT INTO comms.announcements (category, severity, title, body, link_kind, link_ref, meta, expires_at, created_by, ai_run_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING {ANNOUNCEMENT_COLUMNS}"
    ))
    .bind(&draft.category)
    .bind(&draft.severity)
    .bind(&draft.title)
    .bind(&draft.body)
    .bind(draft.link.as_ref().map(|(k, _)| k.clone()))
    .bind(draft.link.as_ref().and_then(|(_, r)| r.clone()))
    .bind(&draft.meta)
    .bind(draft.expires_at)
    .bind(operator.operator_id)
    .bind(ai_run_id)
    .fetch_one(&mut *tx)
    .await?;
    let id: i64 = row.get("announcement_id");
    audit::record(&mut *tx, Some((&operator.operator_id, &operator.username)), "announcement.create", "announcement", &id.to_string(),
        json!({"category": draft.category, "severity": draft.severity, "title": draft.title, "ai_run_id": ai_run_id})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({"announcement": announcement_json(&row)}))).into_response())
}

pub async fn update_announcement(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Path(id): Path<i64>,
    Json(input): Json<AnnouncementInput>,
) -> Result<Json<Value>, ApiError> {
    require_writer(&operator)?;
    let ai_run_id = check_ai_run(input.ai_run_id)?;
    let mut tx = state.pool.begin().await?;
    let current = sqlx::query(&format!("SELECT {ANNOUNCEMENT_COLUMNS} FROM comms.announcements WHERE announcement_id = $1 FOR UPDATE"))
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| not_found("announcement"))?;
    let status: String = current.get("status");
    if status == "WITHDRAWN" {
        return Err(conflict("a withdrawn announcement cannot be edited"));
    }
    let base = draft_from_row(&current);
    let draft = merge_announcement(Some(&base), &input, Utc::now()).map_err(ApiError::invalid)?;
    if draft == base && ai_run_id.is_none() {
        return Ok(Json(json!({"announcement": announcement_json(&current), "changed": false})));
    }
    let row = sqlx::query(&format!(
        "UPDATE comms.announcements SET category = $2, severity = $3, title = $4, body = $5, link_kind = $6, link_ref = $7, \
           meta = $8, expires_at = $9, ai_run_id = COALESCE($10, ai_run_id), \
           edited_at = CASE WHEN status = 'PUBLISHED' AND $11 THEN now() ELSE edited_at END, updated_at = now() \
         WHERE announcement_id = $1 RETURNING {ANNOUNCEMENT_COLUMNS}"
    ))
    .bind(id)
    .bind(&draft.category)
    .bind(&draft.severity)
    .bind(&draft.title)
    .bind(&draft.body)
    .bind(draft.link.as_ref().map(|(k, _)| k.clone()))
    .bind(draft.link.as_ref().and_then(|(_, r)| r.clone()))
    .bind(&draft.meta)
    .bind(draft.expires_at)
    .bind(ai_run_id)
    .bind(draft != base)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(&mut *tx, Some((&operator.operator_id, &operator.username)), "announcement.update", "announcement", &id.to_string(),
        json!({"status": status, "before": {"title": base.title, "severity": base.severity}, "after": {"title": draft.title, "severity": draft.severity}, "ai_run_id": ai_run_id})).await?;
    tx.commit().await?;
    Ok(Json(json!({"announcement": announcement_json(&row), "changed": true})))
}

#[derive(Debug, Default, Deserialize)]
pub struct PublishInput {
    /// Later than now: scheduled for that time. Absent or past: published now.
    pub publish_at: Option<DateTime<Utc>>,
}

pub async fn publish_announcement(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Path(id): Path<i64>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    require_writer(&operator)?;
    // The body is optional: empty means "publish now".
    let input: PublishInput = if body.iter().all(u8::is_ascii_whitespace) {
        PublishInput::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ApiError::invalid(format!("bad body: {e}")))?
    };
    let publish_at = input.publish_at.filter(|t| *t > Utc::now() + ChronoDuration::seconds(5));
    let mut tx = state.pool.begin().await?;
    let status: String = sqlx::query_scalar("SELECT status FROM comms.announcements WHERE announcement_id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| not_found("announcement"))?;
    if !matches!(status.as_str(), "DRAFT" | "SCHEDULED") {
        return Err(conflict(format!("only a draft or scheduled announcement can be published (this one is {status})")));
    }
    let row = sqlx::query(&format!(
        "UPDATE comms.announcements SET \
           status = CASE WHEN $2::timestamptz IS NULL THEN 'PUBLISHED' ELSE 'SCHEDULED' END, \
           publish_at = $2, published_at = CASE WHEN $2::timestamptz IS NULL THEN now() ELSE NULL END, updated_at = now() \
         WHERE announcement_id = $1 RETURNING {ANNOUNCEMENT_COLUMNS}"
    ))
    .bind(id)
    .bind(publish_at)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(&mut *tx, Some((&operator.operator_id, &operator.username)), "announcement.publish", "announcement", &id.to_string(),
        json!({"scheduled_for": publish_at.map(|t| t.to_rfc3339())})).await?;
    tx.commit().await?;
    Ok(Json(json!({"announcement": announcement_json(&row)})))
}

pub async fn withdraw_announcement(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    require_writer(&operator)?;
    let mut tx = state.pool.begin().await?;
    let row = sqlx::query(&format!(
        "UPDATE comms.announcements SET status = 'WITHDRAWN', updated_at = now() \
         WHERE announcement_id = $1 AND status <> 'WITHDRAWN' RETURNING {ANNOUNCEMENT_COLUMNS}"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM comms.announcements WHERE announcement_id = $1)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        return Err(if exists { conflict("already withdrawn") } else { not_found("announcement") });
    };
    audit::record(&mut *tx, Some((&operator.operator_id, &operator.username)), "announcement.withdraw", "announcement", &id.to_string(), json!({})).await?;
    tx.commit().await?;
    Ok(Json(json!({"announcement": announcement_json(&row)})))
}

// ================================================================ requests

#[derive(Debug, Default, Deserialize)]
pub struct RequestFilter {
    status: Option<String>,
    limit: Option<i64>,
}

pub async fn list_requests(
    State(state): State<AppState>,
    _operator: Operator,
    Query(filter): Query<RequestFilter>,
) -> Result<Json<Value>, ApiError> {
    // "Asked by" counts distinct traders in the request's group: the request, the ones merged into it,
    // and unmerged requests with the same wording.
    let rows = sqlx::query(
        "SELECT r.request_id, r.user_id, r.question, r.kind, r.category, r.source, r.status, r.decline_reason, r.listed_ticker, \
                r.created_at, r.updated_at, r.poll_id, r.merged_into, \
                (SELECT count(DISTINCT s.user_id) FROM refdata.market_requests s \
                  WHERE s.request_id = r.request_id OR s.merged_into = r.request_id \
                     OR (s.merged_into IS NULL AND lower(btrim(s.question)) = lower(btrim(r.question)))) AS asked_by, \
                (SELECT count(*) FROM refdata.market_requests s WHERE s.merged_into = r.request_id) AS merged_count, \
                p.status AS poll_status, p.closes_at AS poll_closes_at, p.interested_count, p.not_interested_count \
         FROM refdata.market_requests r LEFT JOIN comms.polls p ON p.poll_id = r.poll_id \
         WHERE ($1::text IS NULL OR r.status = upper($1)) \
         ORDER BY r.created_at DESC LIMIT $2",
    )
    .bind(trimmed(&filter.status))
    .bind(filter.limit.unwrap_or(200).clamp(1, 1000))
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let poll = r.get::<Option<i64>, _>("poll_id").map(|id| {
                json!({
                    "poll_id": id,
                    "status": r.get::<Option<String>, _>("poll_status"),
                    "closes_at": iso(r.get("poll_closes_at")),
                    "interested": r.get::<Option<i32>, _>("interested_count"),
                    "not_interested": r.get::<Option<i32>, _>("not_interested_count"),
                })
            });
            let asked_by = r.get::<i64, _>("asked_by");
            json!({
                "request_id": r.get::<i64, _>("request_id"),
                "user_id": r.get::<String, _>("user_id"),
                "question": r.get::<String, _>("question"),
                "kind": r.get::<String, _>("kind"),
                "category": r.get::<String, _>("category"),
                "source": r.get::<Option<String>, _>("source"),
                "status": r.get::<String, _>("status"),
                "decline_reason": r.get::<Option<String>, _>("decline_reason"),
                "listed_ticker": r.get::<Option<String>, _>("listed_ticker"),
                "merged_into": r.get::<Option<i64>, _>("merged_into"),
                "merged_count": r.get::<i64, _>("merged_count"),
                "asked_by": asked_by,
                // Kept for older pages; same as asked_by.
                "same_count": asked_by,
                "created_at": iso(Some(r.get("created_at"))),
                "updated_at": iso(Some(r.get("updated_at"))),
                "poll": poll,
            })
        })
        .collect();
    Ok(Json(json!({"count": items.len(), "requests": items})))
}

/// The request row, locked, or 404.
async fn lock_request(tx: &mut Transaction<'_, Postgres>, request_id: i64) -> Result<PgRow, ApiError> {
    sqlx::query(
        "SELECT request_id, user_id, question, kind, category, status, merged_into FROM refdata.market_requests WHERE request_id = $1 FOR UPDATE",
    )
    .bind(request_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| not_found("request"))
}

/// Refuses an action on a merged request: it follows its main request.
fn not_merged(request: &PgRow) -> Result<(), ApiError> {
    match request.get::<Option<i64>, _>("merged_into") {
        Some(main) => Err(conflict(format!("this request is merged into #{main}; act on that one"))),
        None => Ok(()),
    }
}

/// A message to the traders of merged requests.
pub struct MergedNotice<'a> {
    pub kind: &'a str,
    pub title: &'a str,
    pub message: &'a str,
}

/// Brings requests merged into `main` to the main request's status, vote, listed ticker and decline reason,
/// and sends each of their traders the notice once. `only` limits it to some merged requests (a new
/// merge); traders in `skip` (already told) get nothing. Returns how many traders were told.
async fn sync_merged(
    tx: &mut Transaction<'_, Postgres>,
    main: i64,
    only: Option<&[i64]>,
    notice: Option<MergedNotice<'_>>,
    skip: &[String],
) -> Result<u64, sqlx::Error> {
    let users: Vec<String> = sqlx::query_scalar(
        "UPDATE refdata.market_requests m SET status = r.status, poll_id = r.poll_id, listed_ticker = r.listed_ticker, \
           decline_reason = r.decline_reason, updated_at = now() \
         FROM refdata.market_requests r \
         WHERE r.request_id = $1 AND m.merged_into = $1 AND ($2::bigint[] IS NULL OR m.request_id = ANY($2)) \
         RETURNING m.user_id",
    )
    .bind(main)
    .bind(only)
    .fetch_all(&mut **tx)
    .await?;
    let Some(notice) = notice else { return Ok(0) };
    let mut told: Vec<String> = skip.to_vec();
    let mut count = 0;
    for user in users {
        if told.contains(&user) {
            continue;
        }
        notify_user(tx, &user, notice.kind, notice.title, notice.message, json!({"request_id": main})).await?;
        told.push(user);
        count += 1;
    }
    Ok(count)
}

pub async fn review_request(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Path(request_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    require_writer(&operator)?;
    let mut tx = state.pool.begin().await?;
    let request = lock_request(&mut tx, request_id).await?;
    not_merged(&request)?;
    let status: String = request.get("status");
    if status != "REQUESTED" {
        return Err(conflict(format!("only a new request can be put under review (this one is {status})")));
    }
    sqlx::query("UPDATE refdata.market_requests SET status = 'UNDER_REVIEW', updated_at = now() WHERE request_id = $1")
        .bind(request_id)
        .execute(&mut *tx)
        .await?;
    let question: String = request.get("question");
    let user: String = request.get("user_id");
    let message = format!("We're looking at “{}”.", clip(&question, 120));
    notify_user(&mut tx, &user, "REQUEST_UNDER_REVIEW", "Your request is under review", &message, json!({"request_id": request_id})).await?;
    sync_merged(&mut tx, request_id, None,
        Some(MergedNotice { kind: "REQUEST_UNDER_REVIEW", title: "Your request is under review", message: &message }), &[user]).await?;
    audit::record(&mut *tx, Some((&operator.operator_id, &operator.username)), "request.review", "market_request", &request_id.to_string(), json!({})).await?;
    tx.commit().await?;
    Ok(Json(json!({"request_id": request_id, "status": "UNDER_REVIEW"})))
}

#[derive(Debug, Default, Deserialize)]
pub struct DeclineInput {
    #[serde(default)]
    pub reason: String,
    /// The AI run that drafted the reason, when it came from one.
    pub ai_run_id: Option<i64>,
}

pub async fn decline_request(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Path(request_id): Path<i64>,
    Json(input): Json<DeclineInput>,
) -> Result<Json<Value>, ApiError> {
    require_writer(&operator)?;
    let ai_run_id = check_ai_run(input.ai_run_id)?;
    let reason = input.reason.trim();
    if !(3..=400).contains(&reason.chars().count()) {
        return Err(ApiError::invalid("give a reason of 3 to 400 characters; the trader sees it"));
    }
    let mut tx = state.pool.begin().await?;
    let request = lock_request(&mut tx, request_id).await?;
    not_merged(&request)?;
    let status: String = request.get("status");
    if !matches!(status.as_str(), "REQUESTED" | "UNDER_REVIEW") {
        return Err(conflict(match status.as_str() {
            "IN_VOTE" => "this request is in a vote; record the vote's outcome instead".to_owned(),
            other => format!("this request is already {other}"),
        }));
    }
    sqlx::query("UPDATE refdata.market_requests SET status = 'DECLINED', decline_reason = $2, updated_at = now() WHERE request_id = $1")
        .bind(request_id)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
    let question: String = request.get("question");
    let user: String = request.get("user_id");
    let message = format!("“{}”: {}", clip(&question, 100), reason);
    notify_user(&mut tx, &user, "REQUEST_DECLINED", "Your request was not listed", &message, json!({"request_id": request_id})).await?;
    let merged = sync_merged(&mut tx, request_id, None,
        Some(MergedNotice { kind: "REQUEST_DECLINED", title: "Your request was not listed", message: &message }), &[user]).await?;
    audit::record(&mut *tx, Some((&operator.operator_id, &operator.username)), "request.decline", "market_request", &request_id.to_string(),
        json!({"reason": reason, "ai_run_id": ai_run_id, "merged_traders_told": merged})).await?;
    tx.commit().await?;
    Ok(Json(json!({"request_id": request_id, "status": "DECLINED"})))
}

#[derive(Debug, Default, Deserialize)]
pub struct MergeInput {
    /// The main request this one joins.
    pub into: i64,
    /// The AI run that suggested the merge, when one did.
    pub ai_run_id: Option<i64>,
}

/// Merges a request into another that asks for the same contract. The merged request (and anything
/// already merged into it) then follows the main one: same status, same vote, same messages.
pub async fn merge_request(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Path(request_id): Path<i64>,
    Json(input): Json<MergeInput>,
) -> Result<Json<Value>, ApiError> {
    require_writer(&operator)?;
    let ai_run_id = check_ai_run(input.ai_run_id)?;
    if input.into == request_id {
        return Err(ApiError::invalid("a request cannot be merged into itself"));
    }
    let mut tx = state.pool.begin().await?;
    // Lock in id order so two merges at once cannot deadlock.
    let (first, second) = if request_id < input.into { (request_id, input.into) } else { (input.into, request_id) };
    let a = lock_request(&mut tx, first).await?;
    let b = lock_request(&mut tx, second).await?;
    let (source, main) = if first == request_id { (a, b) } else { (b, a) };
    not_merged(&source)?;
    if let Some(top) = main.get::<Option<i64>, _>("merged_into") {
        return Err(conflict(format!("#{} is itself merged into #{top}; merge into #{top} instead", input.into)));
    }
    let source_status: String = source.get("status");
    if !matches!(source_status.as_str(), "REQUESTED" | "UNDER_REVIEW") {
        return Err(conflict(format!("only a new or reviewed request can be merged (this one is {source_status})")));
    }
    let main_status: String = main.get("status");
    if !matches!(main_status.as_str(), "REQUESTED" | "UNDER_REVIEW" | "IN_VOTE") {
        return Err(conflict(format!("#{} is already {main_status}", input.into)));
    }
    // The request and whatever was merged into it move under the main request.
    let moved: Vec<i64> = sqlx::query_scalar(
        "UPDATE refdata.market_requests SET merged_into = $2, updated_at = now() WHERE request_id = $1 OR merged_into = $1 RETURNING request_id",
    )
    .bind(request_id)
    .bind(input.into)
    .fetch_all(&mut *tx)
    .await?;
    let question: String = main.get("question");
    let message = if main_status == "IN_VOTE" {
        format!("Your request was combined with the same request from other traders. “{}” is open for votes now.", clip(&question, 100))
    } else {
        format!("Your request was combined with the same request from other traders: “{}”.", clip(&question, 100))
    };
    let (kind, title) = if main_status == "IN_VOTE" {
        ("REQUEST_IN_VOTE", "Your request is up for a vote")
    } else {
        ("REQUEST_MERGED", "Your request was combined")
    };
    let told = sync_merged(&mut tx, input.into, Some(&moved), Some(MergedNotice { kind, title, message: &message }),
        &[main.get::<String, _>("user_id")]).await?;
    audit::record(&mut *tx, Some((&operator.operator_id, &operator.username)), "request.merge", "market_request", &request_id.to_string(),
        json!({"into": input.into, "moved": moved, "traders_told": told, "ai_run_id": ai_run_id})).await?;
    tx.commit().await?;
    Ok(Json(json!({"request_id": request_id, "merged_into": input.into, "moved": moved, "status": main_status})))
}

// ================================================================ polls

const POLL_COLUMNS: &str = "poll_id, request_id, question, details, kind, category, status, opens_at, closes_at, \
     interested_count, not_interested_count, outcome, outcome_note, listed_ticker, ai_run_id, created_at, updated_at";

fn poll_json(row: &PgRow) -> Value {
    let interested = row.get::<i32, _>("interested_count") as i64;
    let not_interested = row.get::<i32, _>("not_interested_count") as i64;
    json!({
        "poll_id": row.get::<i64, _>("poll_id"),
        "request_id": row.get::<Option<i64>, _>("request_id"),
        "question": row.get::<String, _>("question"),
        "details": row.get::<String, _>("details"),
        "kind": row.get::<String, _>("kind"),
        "category": row.get::<String, _>("category"),
        "status": row.get::<String, _>("status"),
        "opens_at": iso(Some(row.get("opens_at"))),
        "closes_at": iso(Some(row.get("closes_at"))),
        "interested": interested,
        "not_interested": not_interested,
        "total": interested + not_interested,
        "interested_share": if interested + not_interested > 0 { json!((interested * 100 + (interested + not_interested) / 2) / (interested + not_interested)) } else { Value::Null },
        "outcome": row.get::<Option<String>, _>("outcome"),
        "outcome_note": row.get::<Option<String>, _>("outcome_note"),
        "listed_ticker": row.get::<Option<String>, _>("listed_ticker"),
        "ai_run_id": row.get::<Option<i64>, _>("ai_run_id"),
        "created_at": iso(Some(row.get("created_at"))),
        "updated_at": iso(Some(row.get("updated_at"))),
    })
}

#[derive(Debug, Default, Deserialize)]
pub struct PollFilter {
    status: Option<String>,
    limit: Option<i64>,
}

pub async fn list_polls(
    State(state): State<AppState>,
    _operator: Operator,
    Query(filter): Query<PollFilter>,
) -> Result<Json<Value>, ApiError> {
    let rows = sqlx::query(&format!(
        "SELECT {POLL_COLUMNS} FROM comms.polls WHERE ($1::text IS NULL OR status = upper($1)) \
         ORDER BY CASE WHEN status = 'OPEN' THEN 0 ELSE 1 END, closes_at DESC LIMIT $2"
    ))
    .bind(trimmed(&filter.status))
    .bind(filter.limit.unwrap_or(100).clamp(1, 500))
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows.iter().map(poll_json).collect();
    Ok(Json(json!({"count": items.len(), "polls": items})))
}

#[derive(Debug, Default, Deserialize)]
pub struct PollInput {
    /// Start the vote from a trader's request; question, kind and category come from it unless given.
    pub request_id: Option<i64>,
    pub question: Option<String>,
    pub details: Option<String>,
    pub kind: Option<String>,
    pub category: Option<String>,
    /// Defaults to 7 days from now; 1 hour to 14 days allowed.
    pub closes_at: Option<DateTime<Utc>>,
    /// The AI run that drafted the question and details, when they came from one.
    pub ai_run_id: Option<i64>,
}

/// The checked poll: (question, details, kind, category, closes_at).
pub fn check_poll(
    input: &PollInput,
    from_request: Option<(&str, &str, &str)>,
    now: DateTime<Utc>,
) -> Result<(String, String, String, String, DateTime<Utc>), String> {
    let question = trimmed(&input.question).or_else(|| from_request.map(|r| r.0.trim().to_owned())).unwrap_or_default();
    if !(10..=300).contains(&question.chars().count()) {
        return Err("question must be 10 to 300 characters".into());
    }
    let details = input.details.as_deref().map(str::trim).unwrap_or("").to_owned();
    if details.chars().count() > 400 {
        return Err("details must be at most 400 characters".into());
    }
    let kind = trimmed(&input.kind).or_else(|| from_request.map(|r| r.1.to_owned())).unwrap_or_default().to_ascii_uppercase();
    if !matches!(kind.as_str(), "BINARY" | "FUTURE") {
        return Err("kind must be BINARY or FUTURE".into());
    }
    let category = trimmed(&input.category).or_else(|| from_request.map(|r| r.2.to_owned())).unwrap_or_default();
    let Some(category) = REQUEST_CATEGORIES.iter().find(|c| c.eq_ignore_ascii_case(&category)) else {
        return Err(format!("category must be one of: {}", REQUEST_CATEGORIES.join(", ")));
    };
    let closes_at = input.closes_at.unwrap_or(now + ChronoDuration::days(DEFAULT_POLL_DAYS));
    if closes_at < now + ChronoDuration::hours(MIN_POLL_HOURS) || closes_at > now + ChronoDuration::days(MAX_POLL_DAYS) {
        return Err(format!("a vote runs {MIN_POLL_HOURS} hour to {MAX_POLL_DAYS} days"));
    }
    Ok((question, details, kind, (*category).to_owned(), closes_at))
}

pub async fn create_poll(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Json(input): Json<PollInput>,
) -> Result<Response, ApiError> {
    require_writer(&operator)?;
    let ai_run_id = check_ai_run(input.ai_run_id)?;
    let now = Utc::now();
    let mut tx = state.pool.begin().await?;
    let request = match input.request_id {
        Some(id) => {
            let row = lock_request(&mut tx, id).await?;
            not_merged(&row)?;
            let status: String = row.get("status");
            if !matches!(status.as_str(), "REQUESTED" | "UNDER_REVIEW") {
                return Err(conflict(format!("only a new or reviewed request can go to a vote (this one is {status})")));
            }
            Some(row)
        }
        None => None,
    };
    let from_request = request.as_ref().map(|r| (r.get::<String, _>("question"), r.get::<String, _>("kind"), r.get::<String, _>("category")));
    let (question, details, kind, category, closes_at) = check_poll(
        &input,
        from_request.as_ref().map(|(q, k, c)| (q.as_str(), k.as_str(), c.as_str())),
        now,
    )
    .map_err(ApiError::invalid)?;
    let row = sqlx::query(&format!(
        "INSERT INTO comms.polls (request_id, question, details, kind, category, opens_at, closes_at, created_by, ai_run_id) \
         VALUES ($1, $2, $3, $4, $5, now(), $6, $7, $8) RETURNING {POLL_COLUMNS}"
    ))
    .bind(input.request_id)
    .bind(&question)
    .bind(&details)
    .bind(&kind)
    .bind(&category)
    .bind(closes_at)
    .bind(operator.operator_id)
    .bind(ai_run_id)
    .fetch_one(&mut *tx)
    .await?;
    let poll_id: i64 = row.get("poll_id");
    if let Some(request) = &request {
        let request_id: i64 = request.get("request_id");
        sqlx::query("UPDATE refdata.market_requests SET status = 'IN_VOTE', poll_id = $2, updated_at = now() WHERE request_id = $1")
            .bind(request_id)
            .bind(poll_id)
            .execute(&mut *tx)
            .await?;
        let user: String = request.get("user_id");
        let message = format!("“{}” is open for votes until {}.", clip(&question, 100), closes_at.format("%-d %b"));
        notify_user(&mut tx, &user, "REQUEST_IN_VOTE", "Your request is up for a vote", &message,
            json!({"request_id": request_id, "poll_id": poll_id})).await?;
        sync_merged(&mut tx, request_id, None,
            Some(MergedNotice { kind: "REQUEST_IN_VOTE", title: "Your request is up for a vote", message: &message }), &[user]).await?;
    }
    audit::record(&mut *tx, Some((&operator.operator_id, &operator.username)), "poll.create", "poll", &poll_id.to_string(),
        json!({"request_id": input.request_id, "question": question, "closes_at": closes_at.to_rfc3339(), "ai_run_id": ai_run_id})).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({"poll": poll_json(&row)}))).into_response())
}

pub async fn close_poll(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Path(poll_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    require_writer(&operator)?;
    let mut tx = state.pool.begin().await?;
    // A vote closed within its first hour would break the minimum-length check, so its start moves back.
    let row = sqlx::query(&format!(
        "UPDATE comms.polls SET status = 'CLOSED', opens_at = LEAST(opens_at, now() - interval '1 hour'), \
           closes_at = LEAST(closes_at, now()), updated_at = now() \
         WHERE poll_id = $1 AND status = 'OPEN' RETURNING {POLL_COLUMNS}"
    ))
    .bind(poll_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM comms.polls WHERE poll_id = $1")
            .bind(poll_id)
            .fetch_optional(&mut *tx)
            .await?;
        return Err(match status {
            None => not_found("poll"),
            Some(s) => conflict(format!("this vote is already {s}")),
        });
    };
    audit::record(&mut *tx, Some((&operator.operator_id, &operator.username)), "poll.close", "poll", &poll_id.to_string(), json!({})).await?;
    tx.commit().await?;
    Ok(Json(json!({"poll": poll_json(&row)})))
}

#[derive(Debug, Default, Deserialize)]
pub struct OutcomeInput {
    #[serde(default)]
    pub outcome: String,
    /// With LISTED: the contract that was listed.
    pub ticker: Option<String>,
    /// With DECLINED: why (the requester sees it).
    pub note: Option<String>,
    /// The AI run that drafted the note or suggested the outcome, when one did.
    pub ai_run_id: Option<i64>,
}

pub async fn record_outcome(
    State(state): State<AppState>,
    Operator(operator): Operator,
    Path(poll_id): Path<i64>,
    Json(input): Json<OutcomeInput>,
) -> Result<Json<Value>, ApiError> {
    require_writer(&operator)?;
    let ai_run_id = check_ai_run(input.ai_run_id)?;
    let outcome = input.outcome.trim().to_ascii_uppercase();
    let ticker = trimmed(&input.ticker);
    let note = trimmed(&input.note);
    match outcome.as_str() {
        "LISTED" if ticker.is_none() => return Err(ApiError::invalid("give the listed contract's ticker")),
        "DECLINED" if note.as_deref().is_none_or(|n| n.chars().count() < 3) => {
            return Err(ApiError::invalid("give a note of at least 3 characters; the requester sees it"))
        }
        "LISTED" | "DECLINED" => {}
        _ => return Err(ApiError::invalid("outcome must be LISTED or DECLINED")),
    }
    if note.as_deref().is_some_and(|n| n.chars().count() > 400) {
        return Err(ApiError::invalid("note must be at most 400 characters"));
    }
    let mut tx = state.pool.begin().await?;
    let poll = sqlx::query(&format!("SELECT {POLL_COLUMNS} FROM comms.polls WHERE poll_id = $1 FOR UPDATE"))
        .bind(poll_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| not_found("poll"))?;
    let status: String = poll.get("status");
    let closes_at: DateTime<Utc> = poll.get("closes_at");
    if status == "CANCELLED" || poll.get::<Option<String>, _>("outcome").is_some() {
        return Err(conflict("this vote already has an outcome"));
    }
    if status == "OPEN" && closes_at > Utc::now() {
        return Err(conflict("the vote is still running; close it first"));
    }
    let event_ticker: Option<String> = match &ticker {
        Some(t) => Some(
            sqlx::query_scalar("SELECT event_ticker FROM refdata.contracts WHERE ticker = $1")
                .bind(t)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| ApiError::invalid(format!("no contract {t}")))?,
        ),
        None => None,
    };
    let listed = outcome == "LISTED";
    let row = sqlx::query(&format!(
        "UPDATE comms.polls SET status = 'CLOSED', outcome = $2, outcome_note = $3, listed_ticker = $4, updated_at = now() \
         WHERE poll_id = $1 RETURNING {POLL_COLUMNS}"
    ))
    .bind(poll_id)
    .bind(&outcome)
    .bind(&note)
    .bind(if listed { ticker.clone() } else { None })
    .fetch_one(&mut *tx)
    .await?;
    let question: String = poll.get("question");
    let interested: i32 = poll.get("interested_count");
    let request_id: Option<i64> = poll.get("request_id");
    let mut notified = 0u64;
    if let Some(request_id) = request_id {
        let requester: Option<String> = sqlx::query_scalar(
            "UPDATE refdata.market_requests SET status = $2, listed_ticker = $3, decline_reason = $4, updated_at = now() \
             WHERE request_id = $1 RETURNING user_id",
        )
        .bind(request_id)
        .bind(&outcome)
        .bind(if listed { ticker.clone() } else { None })
        .bind(if listed { None } else { note.clone() })
        .fetch_optional(&mut *tx)
        .await?;
        let (kind, title, message) = if listed {
            ("REQUEST_LISTED", "Your requested contract is live", format!("“{}” is now listed.", clip(&question, 120)))
        } else {
            ("REQUEST_DECLINED", "Your request was not listed", format!("“{}”: {}", clip(&question, 100), note.as_deref().unwrap_or("")))
        };
        let mut skip = Vec::new();
        if let Some(user) = requester {
            let data = if listed {
                json!({"request_id": request_id, "poll_id": poll_id, "ticker": ticker, "event_ticker": event_ticker})
            } else {
                json!({"request_id": request_id, "poll_id": poll_id})
            };
            notify_user(&mut tx, &user, kind, title, &message, data).await?;
            notified += 1;
            skip.push(user);
        }
        // Traders whose requests were merged into this one hear the same.
        notified += sync_merged(&mut tx, request_id, None, Some(MergedNotice { kind, title, message: &message }), &skip).await?;
    }
    if listed {
        // Everyone who said they would trade it hears that it is live (the requesters, merged ones
        // included, already did).
        let done = sqlx::query(
            "INSERT INTO gateway.notifications (user_id, kind, title, message, data) \
             SELECT v.user_id, 'POLL_LISTED', 'A contract you voted for is live', $2, $3 FROM comms.poll_votes v \
             WHERE v.poll_id = $1 AND v.choice = 'INTERESTED' \
               AND v.user_id NOT IN (SELECT user_id FROM refdata.market_requests WHERE request_id = $4 OR merged_into = $4)",
        )
        .bind(poll_id)
        .bind(format!("“{}” is now listed.", clip(&question, 120)))
        .bind(json!({"poll_id": poll_id, "ticker": ticker, "event_ticker": event_ticker}))
        .bind(request_id)
        .execute(&mut *tx)
        .await?;
        notified += done.rows_affected();
        // The New listings item for that event says why it was listed.
        if let Some(event) = &event_ticker {
            sqlx::query(
                "UPDATE comms.announcements SET body = left(btrim(body || ' Listed after ' || $2 || ' traders voted for it.'), 600), \
                   meta = meta || jsonb_build_object('poll_id', $3::bigint, 'voters', $2::int), updated_at = now() \
                 WHERE dedupe_key = $1 AND status <> 'WITHDRAWN' AND NOT (meta ? 'poll_id')",
            )
            .bind(format!("listing:{event}"))
            .bind(interested)
            .bind(poll_id)
            .execute(&mut *tx)
            .await?;
        }
    }
    audit::record(&mut *tx, Some((&operator.operator_id, &operator.username)), "poll.outcome", "poll", &poll_id.to_string(),
        json!({"outcome": outcome, "ticker": ticker, "note": note, "notified": notified, "ai_run_id": ai_run_id})).await?;
    tx.commit().await?;
    Ok(Json(json!({"poll": poll_json(&row), "notified": notified})))
}

pub async fn poll_results(
    State(state): State<AppState>,
    _operator: Operator,
    Path(poll_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let poll = sqlx::query(&format!("SELECT {POLL_COLUMNS} FROM comms.polls WHERE poll_id = $1"))
        .bind(poll_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| not_found("poll"))?;
    let sizes = sqlx::query(
        "SELECT size_bucket, count(*) AS n FROM comms.poll_votes WHERE poll_id = $1 AND size_bucket IS NOT NULL GROUP BY size_bucket",
    )
    .bind(poll_id)
    .fetch_all(&state.pool)
    .await?;
    let mut by_size = json!({"LT_100": 0, "100_1K": 0, "1K_10K": 0, "GT_10K": 0});
    for row in sizes {
        by_size[row.get::<String, _>("size_bucket")] = json!(row.get::<i64, _>("n"));
    }
    // Real demand: voters who have traded in the last 30 days. Counts only, no names.
    let active = sqlx::query(
        "SELECT count(*) FILTER (WHERE v.choice = 'INTERESTED') AS interested, count(*) AS voters FROM comms.poll_votes v \
         WHERE v.poll_id = $1 AND EXISTS (SELECT 1 FROM orders.fills f \
           WHERE (f.maker_user_id = v.user_id OR f.taker_user_id = v.user_id) AND f.created_at > now() - interval '30 days')",
    )
    .bind(poll_id)
    .fetch_one(&state.pool)
    .await?;
    // Warning signals, worked out here so people (and later the AI summary) read the same numbers:
    // voters whose account was under 7 days old when they voted, and the busiest 10 minutes.
    let signals = sqlx::query(
        "SELECT count(*) AS voters, \
                count(*) FILTER (WHERE u.created_at > v.created_at - interval '7 days') AS new_accounts, \
                COALESCE((SELECT max(n) FROM (SELECT count(*) OVER (ORDER BY w.created_at \
                   RANGE BETWEEN CURRENT ROW AND interval '10 minutes' FOLLOWING) AS n \
                   FROM comms.poll_votes w WHERE w.poll_id = $1) burst), 0) AS busiest_10_min \
         FROM comms.poll_votes v LEFT JOIN auth.users u ON u.user_id = v.user_id WHERE v.poll_id = $1",
    )
    .bind(poll_id)
    .fetch_one(&state.pool)
    .await?;
    let signals = vote_signals(signals.get("voters"), signals.get("new_accounts"), signals.get("busiest_10_min"));
    Ok(Json(json!({
        "poll": poll_json(&poll),
        "sizes": by_size,
        "traded_last_30_days": {"voters": active.get::<i64, _>("voters"), "interested": active.get::<i64, _>("interested")},
        "signals": signals,
    })))
}

/// Voters needed before the warning flags mean anything.
pub const SIGNAL_MIN_VOTERS: i64 = 10;
/// Share (percent) of voters with new accounts that raises `MANY_NEW_ACCOUNTS`.
pub const NEW_ACCOUNT_FLAG_PCT: i64 = 40;
/// Share (percent) of all votes inside one 10-minute window that raises `VOTE_BURST`.
pub const BURST_FLAG_PCT: i64 = 50;

/// The warning signals of a vote: shares in whole percent, and the flags they raise.
pub fn vote_signals(voters: i64, new_accounts: i64, busiest_10_min: i64) -> Value {
    let pct = |n: i64| if voters > 0 { (n * 100 + voters / 2) / voters } else { 0 };
    let mut flags = Vec::new();
    if voters >= SIGNAL_MIN_VOTERS && pct(new_accounts) >= NEW_ACCOUNT_FLAG_PCT {
        flags.push("MANY_NEW_ACCOUNTS");
    }
    if voters >= SIGNAL_MIN_VOTERS && pct(busiest_10_min) >= BURST_FLAG_PCT {
        flags.push("VOTE_BURST");
    }
    json!({
        "voters": voters,
        "new_accounts": new_accounts,
        "new_account_pct": pct(new_accounts),
        "busiest_10_min": busiest_10_min,
        "busiest_10_min_pct": pct(busiest_10_min),
        "flags": flags,
    })
}

// ================================================================ background tasks

/// What one run of the Comms tasks changed.
#[derive(Debug, Default, PartialEq)]
pub struct JobRun {
    pub published: u64,
    pub closed: u64,
    /// False when another admin-svc copy held the lock.
    pub ran: bool,
}

/// Publishes scheduled announcements that are due. Returns how many.
pub async fn publish_due<'e>(db: impl sqlx::PgExecutor<'e>) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE comms.announcements SET status = 'PUBLISHED', published_at = publish_at, updated_at = now() \
         WHERE status = 'SCHEDULED' AND publish_at <= now()",
    )
    .execute(db)
    .await?
    .rows_affected())
}

/// Closes votes past their end time. Returns how many.
pub async fn close_ended<'e>(db: impl sqlx::PgExecutor<'e>) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("UPDATE comms.polls SET status = 'CLOSED', updated_at = now() WHERE status = 'OPEN' AND closes_at <= now()")
        .execute(db)
        .await?
        .rows_affected())
}

/// Both Comms tasks at once under one transaction-level advisory lock (used by tests and by hand).
pub async fn run_job_once(pool: &PgPool) -> Result<JobRun, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)").bind(JOB_LOCK_KEY).fetch_one(&mut *tx).await?;
    if !locked {
        return Ok(JobRun::default());
    }
    let published = publish_due(&mut *tx).await?;
    let closed = close_ended(&mut *tx).await?;
    tx.commit().await?;
    Ok(JobRun { published, closed, ran: true })
}

/// What a background task returns: how many things it changed.
pub type TaskFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Result<u64, sqlx::Error>> + Send>>;

/// A background task run every `every`, by one admin-svc copy at a time. The AI module registers
/// its own (request triage every 15 minutes, the daily calendar scout) the same way.
pub struct Task {
    pub name: &'static str,
    pub every: Duration,
    pub run: fn(PgPool) -> TaskFuture,
}

/// The advisory lock key of a task: the Comms key mixed with the task's name (FNV-1a).
pub fn task_lock_key(name: &str) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    JOB_LOCK_KEY ^ hash as i64
}

/// Runs a task once if no other copy is running it. `None` when another copy holds its lock.
pub async fn run_task_once(pool: &PgPool, task: &Task) -> Result<Option<u64>, sqlx::Error> {
    let key = task_lock_key(task.name);
    let mut conn = pool.acquire().await?;
    let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)").bind(key).fetch_one(&mut *conn).await?;
    if !locked {
        return Ok(None);
    }
    let result = (task.run)(pool.clone()).await;
    // Unlock even when the task failed; a dropped connection releases it too.
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)").bind(key).execute(&mut *conn).await;
    result.map(Some)
}

/// The Comms tasks: publish scheduled announcements, close ended votes, every 30 seconds.
pub fn comms_tasks() -> Vec<Task> {
    vec![
        Task { name: "comms.publish_due", every: JOB_EVERY, run: |pool| Box::pin(async move { publish_due(&pool).await }) },
        Task { name: "comms.close_ended", every: JOB_EVERY, run: |pool| Box::pin(async move { close_ended(&pool).await }) },
    ]
}

/// Starts each task on its own timer.
pub fn spawn_tasks(pool: PgPool, tasks: Vec<Task>) {
    for task in tasks {
        let pool = pool.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(task.every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                match run_task_once(&pool, &task).await {
                    Ok(Some(changed)) if changed > 0 => tracing::info!(task = task.name, changed, "background task"),
                    Ok(_) => {}
                    Err(error) => tracing::warn!(task = task.name, %error, "background task failed; will retry"),
                }
            }
        });
    }
}

/// Starts the Comms tasks. `ADMIN_COMMS_JOB=off` turns them off.
pub fn spawn_job(pool: PgPool) {
    if std::env::var("ADMIN_COMMS_JOB").is_ok_and(|v| v.eq_ignore_ascii_case("off")) {
        tracing::info!("ADMIN_COMMS_JOB=off: scheduled announcements and vote closing are off");
        return;
    }
    spawn_tasks(pool, comms_tasks());
}

// ================================================================ settings for the admin page

/// What the admin page may show: `{ai_enabled, languages, can_write}`. `AI_ENABLED` (on/true/1)
/// shows AI buttons once the AI module exists; `COMMS_LANGUAGES` (e.g. `en,hi,ar`) lists the
/// languages announcements and votes can be translated into. English is always first.
pub fn config_json(ai_enabled: Option<&str>, languages: Option<&str>, role: &str) -> Value {
    let ai = ai_enabled.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "on" | "true" | "1" | "yes"));
    let mut langs = vec!["en".to_owned()];
    for code in languages.unwrap_or("").split(',').map(|c| c.trim().to_ascii_lowercase()) {
        if code.len() == 2 && code.bytes().all(|b| b.is_ascii_lowercase()) && !langs.contains(&code) {
            langs.push(code);
        }
    }
    json!({"ai_enabled": ai, "languages": langs, "can_write": role == "OWNER" || role == "OPERATOR"})
}

pub async fn config(Operator(operator): Operator) -> Json<Value> {
    Json(config_json(
        std::env::var("AI_ENABLED").ok().as_deref(),
        std::env::var("COMMS_LANGUAGES").ok().as_deref(),
        &operator.role,
    ))
}

// ================================================================ listing announcements

/// One contract of a listing batch, as the announcement needs it.
#[derive(Debug, Clone)]
pub struct ListedContract {
    pub ticker: String,
    pub event_ticker: String,
    pub series_ticker: String,
    pub future: bool,
    /// False for contracts listed as drafts: those are not announced.
    pub tradable: bool,
    pub open_at: Option<DateTime<Utc>>,
    pub close_at: DateTime<Utc>,
}

/// The strike in a ticker such as `SX-INCPI-26JAN-T4.25` ("4.25"), if it has one.
pub fn strike_of(ticker: &str) -> Option<&str> {
    let (_, tail) = ticker.rsplit_once("-T")?;
    (!tail.is_empty() && tail.parse::<f64>().is_ok()).then_some(tail)
}

/// Languages with a fixed New listings template. Others fall back to English until a template is added
/// (fixed templates, not AI, because this wording never changes).
pub const LISTING_TEMPLATE_LANGUAGES: &[&str] = &["en"];

/// The text of a New listings item for one event: "5 strikes from 5.25 to 6.25. Closes 26 Feb 2027."
/// `lang` picks the template; an unknown language gets English.
pub fn listing_body_in(contracts: &[&ListedContract], lang: &str) -> String {
    match lang {
        "en" => listing_body(contracts),
        // Add a language: an arm with its own three sentences, plus its code in LISTING_TEMPLATE_LANGUAGES.
        _ => listing_body(contracts),
    }
}

/// The English New listings text.
pub fn listing_body(contracts: &[&ListedContract]) -> String {
    let close = contracts.iter().map(|c| c.close_at).min();
    let closes = close.map(|t| format!(" Closes {}.", t.format("%-d %b %Y"))).unwrap_or_default();
    if contracts.iter().all(|c| c.future) {
        return format!("Futures contract.{closes}").trim().to_owned();
    }
    let mut strikes: Vec<(f64, &str)> = contracts.iter().filter_map(|c| strike_of(&c.ticker)).filter_map(|s| s.parse().ok().map(|v| (v, s))).collect();
    strikes.sort_by(|a, b| a.0.total_cmp(&b.0));
    strikes.dedup_by(|a, b| a.1 == b.1);
    let head = match (strikes.len(), strikes.first(), strikes.last()) {
        (0, _, _) => format!("{} new contract{}.", contracts.len(), if contracts.len() == 1 { "" } else { "s" }),
        (1, Some(only), _) => format!("1 strike at {}.", only.1),
        (n, Some(low), Some(high)) => format!("{n} strikes from {} to {}.", low.1, high.1),
        _ => String::new(),
    };
    format!("{head}{closes}")
}

/// When the item should go out: now, or when the first contract opens if they all open later.
pub fn listing_publish_at(contracts: &[&ListedContract], now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let later: Vec<DateTime<Utc>> = contracts.iter().map(|c| c.open_at.unwrap_or(now)).collect();
    let first = later.into_iter().min()?;
    (first > now + ChronoDuration::seconds(30)).then_some(first)
}

/// Posts one New listings item per event in a listing batch, inside the batch's transaction. An
/// event already announced (strikes added later) is left alone. Returns the events announced.
pub async fn announce_listing(
    tx: &mut Transaction<'_, Postgres>,
    contracts: &[ListedContract],
    now: DateTime<Utc>,
) -> Result<Vec<String>, sqlx::Error> {
    let mut by_event: BTreeMap<&str, Vec<&ListedContract>> = BTreeMap::new();
    for c in contracts.iter().filter(|c| c.tradable) {
        by_event.entry(c.event_ticker.as_str()).or_default().push(c);
    }
    let mut announced = Vec::new();
    for (event, list) in by_event {
        let title: Option<String> = sqlx::query_scalar("SELECT title FROM refdata.events WHERE event_ticker = $1")
            .bind(event)
            .fetch_optional(&mut **tx)
            .await?;
        let mut title = clip(title.as_deref().map(str::trim).filter(|t| !t.is_empty()).unwrap_or(event), 120);
        if title.chars().count() < 5 {
            title = format!("New: {title}");
        }
        let publish_at = listing_publish_at(&list, now);
        let strikes = list.iter().filter(|c| strike_of(&c.ticker).is_some()).count();
        let meta = json!({
            "strikes": if strikes > 0 { json!(strikes) } else { Value::Null },
            "contracts": list.len(),
            "series": list[0].series_ticker,
            "kind": if list.iter().all(|c| c.future) { "FUTURE" } else { "BINARY" },
        });
        let done = sqlx::query(
            "INSERT INTO comms.announcements (category, severity, title, body, link_kind, link_ref, meta, status, publish_at, published_at, source, dedupe_key) \
             VALUES ('LISTING', 'INFO', $1, $2, 'EVENT', $3, $4, \
                     CASE WHEN $5::timestamptz IS NULL THEN 'PUBLISHED' ELSE 'SCHEDULED' END, $5, \
                     CASE WHEN $5::timestamptz IS NULL THEN now() ELSE NULL END, 'AUTO_LISTING', $6) \
             ON CONFLICT (dedupe_key) DO NOTHING",
        )
        .bind(&title)
        .bind(clip(&listing_body_in(&list, "en"), 600))
        .bind(event)
        .bind(&meta)
        .bind(publish_at)
        .bind(format!("listing:{event}"))
        .execute(&mut **tx)
        .await?;
        if done.rows_affected() > 0 {
            announced.push(event.to_owned());
        }
    }
    Ok(announced)
}

// ================================================================ live feed for the admin panel

/// NOTIFY channels the admin panel follows live (both written by migration 000037's triggers).
pub const LIVE_CHANNELS: [&str; 2] = ["announcements", "poll_counts"];

/// A NOTIFY payload as the event the admin panel gets. Vote counts gain a `type` and a `total`.
pub fn live_event(channel: &str, payload: Value) -> Option<Value> {
    match channel {
        "poll_counts" => {
            let interested = payload.get("interested")?.as_i64()?;
            let not_interested = payload.get("not_interested")?.as_i64()?;
            Some(json!({
                "type": "poll_counts", "poll_id": payload.get("poll_id")?.as_i64()?,
                "interested": interested, "not_interested": not_interested, "total": interested + not_interested,
            }))
        }
        "announcements" => payload.get("type").and_then(Value::as_str).is_some().then_some(payload),
        _ => None,
    }
}

/// Listens on the live channels forever (reconnecting) and fans events out to every open admin feed.
pub fn spawn_listener(pool: PgPool, tx: broadcast::Sender<Value>) {
    tokio::spawn(async move {
        loop {
            match sqlx::postgres::PgListener::connect_with(&pool).await {
                Ok(mut listener) => match listener.listen_all(LIVE_CHANNELS).await {
                    Ok(()) => loop {
                        match listener.recv().await {
                            Ok(note) => {
                                let parsed = serde_json::from_str::<Value>(note.payload()).ok();
                                if let Some(event) = parsed.and_then(|p| live_event(note.channel(), p)) {
                                    // No open admin feed is normal; ignore the error.
                                    let _ = tx.send(event);
                                }
                            }
                            Err(error) => {
                                tracing::warn!(%error, "admin live feed listener dropped; reconnecting");
                                break;
                            }
                        }
                    },
                    Err(error) => tracing::warn!(%error, "admin live feed could not LISTEN; retrying"),
                },
                Err(error) => tracing::warn!(%error, "admin live feed could not connect; retrying"),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

/// `GET /admin/v1/comms/live`: server-sent events, one JSON object per `data:` line, starting with
/// `{"type":"hello"}`. Types: `poll_counts` (every vote), `poll_opened`, `poll_closed`,
/// `announcement`, `announcement_withdrawn`, and `resync` when this feed fell behind (reload lists).
/// Any signed-in operator may follow it. The panel reads it with fetch (it needs the Bearer header).
pub async fn live(State(state): State<AppState>, _operator: Operator) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.comms_live.subscribe();
    let hello = stream::once(async { Ok(Event::default().data(json!({"type": "hello"}).to_string())) });
    let events = stream::unfold(rx, |mut rx| async move {
        let value = match rx.recv().await {
            Ok(value) => value,
            Err(broadcast::error::RecvError::Lagged(_)) => json!({"type": "resync"}),
            Err(broadcast::error::RecvError::Closed) => return None,
        };
        Some((Ok(Event::default().data(value.to_string())), rx))
    });
    Sse::new(hello.chain(events)).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(y: i32, m: u32, d: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap()
    }

    fn input(v: Value) -> AnnouncementInput {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn new_announcements_are_checked() {
        let now = at(2026, 12, 8);
        let ok = merge_announcement(None, &input(json!({"category": "update", "title": "Maintenance on Sunday"})), now).unwrap();
        assert_eq!((ok.category.as_str(), ok.severity.as_str(), ok.link.clone()), ("UPDATE", "INFO", None));
        assert!(merge_announcement(None, &input(json!({"category": "NEWS", "title": "Maintenance on Sunday"})), now).is_err());
        assert!(merge_announcement(None, &input(json!({"category": "UPDATE", "title": "Hi"})), now).is_err());
        assert!(merge_announcement(None, &input(json!({"category": "UPDATE", "title": "Fine title", "body": "x".repeat(601)})), now).is_err());
        assert!(merge_announcement(None, &input(json!({"category": "UPDATE", "title": "Fine title", "link_kind": "URL", "link_ref": "http://x"})), now).is_err());
        assert!(merge_announcement(None, &input(json!({"category": "UPDATE", "title": "Fine title", "link_kind": "MARKET"})), now).is_err());
        assert!(merge_announcement(None, &input(json!({"category": "UPDATE", "title": "Fine title", "link_ref": "SX-A"})), now).is_err());
        let requests = merge_announcement(None, &input(json!({"category": "VOTE", "title": "Vote on new contracts", "link_kind": "requests", "link_ref": "ignored"})), now).unwrap();
        assert_eq!(requests.link, Some(("REQUESTS".into(), None)));
        assert!(merge_announcement(None, &input(json!({"category": "UPDATE", "title": "Fine title", "expires_at": "2026-01-01T00:00:00Z"})), now).is_err());
        assert!(merge_announcement(None, &input(json!({"category": "UPDATE", "title": "Fine title", "meta": [1]})), now).is_err());
    }

    #[test]
    fn edits_keep_what_they_do_not_name() {
        let now = at(2026, 12, 8);
        let base = merge_announcement(None, &input(json!({
            "category": "LISTING", "severity": "IMPORTANT", "title": "RBI repo rate", "body": "5 strikes",
            "link_kind": "EVENT", "link_ref": "INREPO-27FEB", "expires_at": "2027-01-01T00:00:00Z"
        })), now).unwrap();
        let edited = merge_announcement(Some(&base), &input(json!({"title": "RBI repo rate — Feb"})), now).unwrap();
        assert_eq!(edited.title, "RBI repo rate — Feb");
        assert_eq!((edited.severity.as_str(), edited.body.as_str()), ("IMPORTANT", "5 strikes"));
        assert_eq!(edited.link, Some(("EVENT".into(), Some("INREPO-27FEB".into()))));
        assert!(edited.expires_at.is_some());
        let retarget = merge_announcement(Some(&base), &input(json!({"link_ref": "INREPO-27APR"})), now).unwrap();
        assert_eq!(retarget.link, Some(("EVENT".into(), Some("INREPO-27APR".into()))));
        let unlinked = merge_announcement(Some(&base), &input(json!({"link_kind": "", "clear_expiry": true})), now).unwrap();
        assert_eq!((unlinked.link, unlinked.expires_at), (None, None));
        assert_eq!(merge_announcement(Some(&base), &input(json!({})), now).unwrap(), base, "an empty edit changes nothing");
    }

    #[test]
    fn polls_default_to_seven_days_and_take_request_text() {
        let now = at(2026, 12, 8);
        let poll = |v: Value, req: Option<(&str, &str, &str)>| check_poll(&serde_json::from_value(v).unwrap(), req, now);
        let (q, d, k, c, closes) = poll(json!({}), Some(("Will NIFTY 50 close above 26,000?", "BINARY", "Finance"))).unwrap();
        assert_eq!((q.as_str(), d.as_str(), k.as_str(), c.as_str()), ("Will NIFTY 50 close above 26,000?", "", "BINARY", "Finance"));
        assert_eq!(closes, now + ChronoDuration::days(7));
        let (q, _, k, c, _) = poll(json!({"question": "Brent monthly average (futures)", "kind": "future", "category": "commodities"}), None).unwrap();
        assert_eq!((q.as_str(), k.as_str(), c.as_str()), ("Brent monthly average (futures)", "FUTURE", "Commodities"));
        assert!(poll(json!({"question": "short"}), None).is_err());
        assert!(poll(json!({"question": "A long enough question", "kind": "BINARY", "category": "Sports"}), None).is_err());
        assert!(poll(json!({"question": "A long enough question", "kind": "BINARY", "category": "Finance", "closes_at": "2026-12-08T12:30:00Z"}), None).is_err());
        assert!(poll(json!({"question": "A long enough question", "kind": "BINARY", "category": "Finance", "closes_at": "2026-12-23T12:00:00Z"}), None).is_err());
        assert!(poll(json!({"question": "A long enough question", "kind": "BINARY", "category": "Finance", "closes_at": "2026-12-22T12:00:00Z"}), None).is_ok());
    }

    fn contract(ticker: &str, future: bool, open: Option<DateTime<Utc>>) -> ListedContract {
        ListedContract {
            ticker: ticker.into(),
            event_ticker: "INREPO-27FEB".into(),
            series_ticker: "INREPO".into(),
            future,
            tradable: true,
            open_at: open,
            close_at: at(2027, 2, 26),
        }
    }

    #[test]
    fn listing_text_names_the_strike_range() {
        let a = contract("SX-INREPO-27FEB-T6.25", false, None);
        let b = contract("SX-INREPO-27FEB-T5.25", false, None);
        let c = contract("SX-INREPO-27FEB-T5.75", false, None);
        assert_eq!(listing_body(&[&a, &b, &c]), "3 strikes from 5.25 to 6.25. Closes 26 Feb 2027.");
        assert_eq!(listing_body(&[&a]), "1 strike at 6.25. Closes 26 Feb 2027.");
        let f = contract("SXF-INREPO-27FEB", true, None);
        assert_eq!(listing_body(&[&f]), "Futures contract. Closes 26 Feb 2027.");
        let odd = contract("SX-ODD-27FEB", false, None);
        assert_eq!(listing_body(&[&odd]), "1 new contract. Closes 26 Feb 2027.");
        assert_eq!(strike_of("SX-USCPIYOY-26DEC-T3.25"), Some("3.25"));
        assert_eq!(strike_of("SX-X-TOKYO"), None);
    }

    #[test]
    fn listings_that_open_later_are_scheduled() {
        let now = at(2026, 12, 8);
        let soon = contract("SX-A-T1", false, Some(now + ChronoDuration::days(2)));
        let later = contract("SX-A-T2", false, Some(now + ChronoDuration::days(3)));
        let open = contract("SX-A-T3", false, None);
        assert_eq!(listing_publish_at(&[&soon, &later], now), Some(now + ChronoDuration::days(2)));
        assert_eq!(listing_publish_at(&[&soon, &open], now), None, "anything open now goes out now");
    }

    #[test]
    fn live_events_are_shaped_for_the_panel() {
        assert_eq!(
            live_event("poll_counts", json!({"poll_id": 3, "interested": 5, "not_interested": 2})),
            Some(json!({"type": "poll_counts", "poll_id": 3, "interested": 5, "not_interested": 2, "total": 7}))
        );
        assert_eq!(live_event("poll_counts", json!({"poll_id": 3})), None);
        assert!(live_event("announcements", json!({"type": "poll_opened", "poll_id": 3})).is_some());
        assert_eq!(live_event("announcements", json!({"poll_id": 3})), None);
        assert_eq!(live_event("order_events", json!({"type": "x"})), None);
    }

    #[test]
    fn vote_signals_flag_new_accounts_and_bursts() {
        let quiet = vote_signals(40, 4, 6);
        assert_eq!((quiet["new_account_pct"].as_i64(), quiet["busiest_10_min_pct"].as_i64()), (Some(10), Some(15)));
        assert_eq!(quiet["flags"], json!([]));
        let odd = vote_signals(20, 9, 12);
        assert_eq!(odd["flags"], json!(["MANY_NEW_ACCOUNTS", "VOTE_BURST"]));
        assert_eq!(vote_signals(5, 5, 5)["flags"], json!([]), "too few voters to judge");
        assert_eq!(vote_signals(0, 0, 0)["new_account_pct"], 0);
    }

    #[test]
    fn settings_for_the_admin_page() {
        assert_eq!(config_json(None, None, "OWNER"), json!({"ai_enabled": false, "languages": ["en"], "can_write": true}));
        let c = config_json(Some(" ON "), Some("hi, AR,en,xyz,hi"), "ANALYST");
        assert_eq!(c, json!({"ai_enabled": true, "languages": ["en", "hi", "ar"], "can_write": false}));
        assert_eq!(config_json(Some("off"), None, "OPERATOR")["ai_enabled"], false);
    }

    #[test]
    fn task_locks_differ_per_task_and_listing_text_falls_back_to_english() {
        assert_ne!(task_lock_key("comms.publish_due"), task_lock_key("comms.close_ended"));
        assert_eq!(task_lock_key("x"), task_lock_key("x"));
        assert_eq!(comms_tasks().len(), 2);
        let c = contract("SX-INREPO-27FEB-T6.25", false, None);
        assert_eq!(listing_body_in(&[&c], "hi"), listing_body(&[&c]));
        assert!(check_ai_run(Some(0)).is_err());
        assert_eq!(check_ai_run(Some(7)).unwrap(), Some(7));
    }

    #[test]
    fn clip_marks_cuts() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("a long sentence here", 8), "a long…");
    }
}
