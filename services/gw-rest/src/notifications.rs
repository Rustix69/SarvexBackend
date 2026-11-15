//! Account notifications: things that happened to an account that it did not ask for in that
//! moment. Stored in `gateway.notifications` (migration 000028), listed and marked read here, pushed
//! on the WebSocket `notifications` channel by a database trigger. See
//! `docs/api-expansion/PHASE_D_DESIGN.md`.

use super::*;

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;
const MAX_IDS_PER_MARK: usize = 200;
/// Read notifications are kept this long; unread ones a good deal longer.
pub(crate) const KEEP_READ_DAYS: i64 = 30;
pub(crate) const KEEP_ANY_DAYS: i64 = 180;

/// Records a notification. Best effort: a failure here must never fail the action that caused it,
/// so it is logged and swallowed.
pub(crate) async fn notify(pool: &PgPool, user_id: &str, kind: &str, title: &str, message: &str, data: Value) {
    if let Err(error) = sqlx::query(
        "INSERT INTO gateway.notifications (user_id, kind, title, message, data) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(user_id)
    .bind(kind)
    .bind(title)
    .bind(message)
    .bind(&data)
    .execute(pool)
    .await
    {
        tracing::warn!(%error, kind, "could not record a notification");
    }
}

/// Deletes old notifications. Returns how many went.
pub(crate) async fn prune(pool: &PgPool) -> Result<u64, sqlx::Error> {
    sqlx::query(
        "DELETE FROM gateway.notifications WHERE (read_at IS NOT NULL AND created_at < now() - make_interval(days => $1)) \
         OR created_at < now() - make_interval(days => $2)",
    )
    .bind(KEEP_READ_DAYS as i32)
    .bind(KEEP_ANY_DAYS as i32)
    .execute(pool)
    .await
    .map(|result| result.rows_affected())
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct ListQuery {
    /// Only unread notifications.
    #[serde(default)]
    unread: Option<bool>,
    #[serde(default)]
    limit: Option<i64>,
    /// Page back: only notifications with an id below this one (use the previous `next_before`).
    #[serde(default)]
    before: Option<i64>,
}

pub(crate) fn clamp_limit(requested: Option<i64>) -> i64 {
    requested.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

fn storage_error(error: sqlx::Error) -> Response {
    tracing::error!(%error, "notifications storage error");
    error_response(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL", "notification storage failed")
}

async fn unread_count(pool: &PgPool, user_id: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM gateway.notifications WHERE user_id = $1 AND read_at IS NULL")
        .bind(user_id)
        .fetch_one(pool)
        .await
}

pub(crate) async fn list(State(state): State<AppState>, headers: HeaderMap, Query(query): Query<ListQuery>) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "account:read") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let limit = clamp_limit(query.limit);
    let rows = match sqlx::query(
        "SELECT notification_id, kind, title, message, data, created_at, read_at FROM gateway.notifications \
         WHERE user_id = $1 AND ($2::boolean IS NOT TRUE OR read_at IS NULL) AND ($3::bigint IS NULL OR notification_id < $3) \
         ORDER BY notification_id DESC LIMIT $4",
    )
    .bind(&user_id)
    .bind(query.unread)
    .bind(query.before)
    .bind(limit)
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => return storage_error(error),
    };
    let unread = match unread_count(&state.pool, &user_id).await {
        Ok(count) => count,
        Err(error) => return storage_error(error),
    };
    let items: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "notification_id": row.get::<i64, _>("notification_id"),
                "kind": row.get::<String, _>("kind"),
                "title": row.get::<String, _>("title"),
                "message": row.get::<String, _>("message"),
                "data": row.get::<Value, _>("data"),
                "created_at": row.get::<DateTime<Utc>, _>("created_at").to_rfc3339(),
                "read_at": row.get::<Option<DateTime<Utc>>, _>("read_at").map(|t| t.to_rfc3339()),
            })
        })
        .collect();
    let next_before = if items.len() as i64 == limit { items.last().and_then(|i| i["notification_id"].as_i64()) } else { None };
    Json(json!({"count": items.len(), "unread_count": unread, "notifications": items, "next_before": next_before})).into_response()
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct MarkRead {
    /// Ids to mark read.
    #[serde(default)]
    ids: Vec<i64>,
    /// Mark every unread notification read.
    #[serde(default)]
    all: bool,
}

/// What a mark-read request asks for, or why it is refused.
pub(crate) fn validate_mark_read(input: &MarkRead) -> Result<(), String> {
    if !input.all && input.ids.is_empty() {
        return Err("give ids: [..] or all: true".into());
    }
    if input.all && !input.ids.is_empty() {
        return Err("give either ids or all, not both".into());
    }
    if input.ids.len() > MAX_IDS_PER_MARK {
        return Err(format!("at most {MAX_IDS_PER_MARK} ids per request"));
    }
    Ok(())
}

/// Marking read is naturally idempotent, so (like the margin preview) it takes no Idempotency-Key.
pub(crate) async fn mark_read(State(state): State<AppState>, headers: HeaderMap, Json(input): Json<MarkRead>) -> Response {
    let user_id = match authenticated_user_with_scope(&headers, &state.auth, "account:read") {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Err(message) = validate_mark_read(&input) {
        return error_response(StatusCode::BAD_REQUEST, "INVALID_ARGUMENT", &message);
    }
    let marked = match sqlx::query(
        "UPDATE gateway.notifications SET read_at = now() WHERE user_id = $1 AND read_at IS NULL AND ($2::boolean OR notification_id = ANY($3))",
    )
    .bind(&user_id)
    .bind(input.all)
    .bind(&input.ids)
    .execute(&state.pool)
    .await
    {
        Ok(result) => result.rows_affected(),
        Err(error) => return storage_error(error),
    };
    let unread = match unread_count(&state.pool, &user_id).await {
        Ok(count) => count,
        Err(error) => return storage_error(error),
    };
    Json(json!({"marked": marked, "unread_count": unread})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_size_is_clamped() {
        assert_eq!(clamp_limit(None), 50);
        assert_eq!(clamp_limit(Some(0)), 1);
        assert_eq!(clamp_limit(Some(-5)), 1);
        assert_eq!(clamp_limit(Some(10)), 10);
        assert_eq!(clamp_limit(Some(10_000)), 200);
    }

    #[test]
    fn mark_read_needs_ids_or_all_but_not_both() {
        assert!(validate_mark_read(&MarkRead::default()).is_err());
        assert!(validate_mark_read(&MarkRead { ids: vec![1, 2], all: false }).is_ok());
        assert!(validate_mark_read(&MarkRead { ids: vec![], all: true }).is_ok());
        assert!(validate_mark_read(&MarkRead { ids: vec![1], all: true }).is_err());
        assert!(validate_mark_read(&MarkRead { ids: (0..=200).collect(), all: false }).is_err());
        assert!(validate_mark_read(&MarkRead { ids: (0..200).collect(), all: false }).is_ok());
    }
}
