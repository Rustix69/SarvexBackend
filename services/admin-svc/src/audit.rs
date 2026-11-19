//! The append-only record of what operators did. The table refuses updates and deletes.

use crate::{error::ApiError, AppState};
use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgExecutor, Row};
use uuid::Uuid;

/// Writes one audit row. `operator` is `None` for events with no signed-in operator (a failed login).
pub async fn record<'e>(
    executor: impl PgExecutor<'e>,
    operator: Option<(&Uuid, &str)>,
    action: &str,
    target_type: &str,
    target_id: &str,
    detail: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO admin.audit_log (operator_id, operator_username, action, target_type, target_id, detail) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(operator.map(|(id, _)| *id))
    .bind(operator.map(|(_, name)| name).unwrap_or(""))
    .bind(action)
    .bind(target_type)
    .bind(target_id)
    .bind(&detail)
    .execute(executor)
    .await
    .map(|_| ())
}

#[derive(Debug, Default, Deserialize)]
pub struct AuditQuery {
    limit: Option<i64>,
    /// Only this action, e.g. `operator.login`.
    action: Option<String>,
    /// Page back: only rows with an id below this (use the previous `next_before`).
    before: Option<i64>,
    operator: Option<String>,
    target_type: Option<String>,
    target_id: Option<String>,
    /// Inclusive start / exclusive end, RFC 3339.
    from: Option<chrono::DateTime<chrono::Utc>>,
    to: Option<chrono::DateTime<chrono::Utc>>,
}

fn blank_none(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

pub fn clamp_limit(requested: Option<i64>) -> i64 {
    requested.unwrap_or(50).clamp(1, 200)
}

pub async fn list(
    State(state): State<AppState>,
    _operator: crate::auth::Operator,
    Query(query): Query<AuditQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = clamp_limit(query.limit);
    let rows = sqlx::query(
        "SELECT audit_id, operator_username, action, target_type, target_id, detail, created_at FROM admin.audit_log \
         WHERE ($1::text IS NULL OR action = $1) AND ($2::bigint IS NULL OR audit_id < $2) \
           AND ($4::text IS NULL OR operator_username = $4) AND ($5::text IS NULL OR target_type = $5) \
           AND ($6::text IS NULL OR target_id = $6) AND ($7::timestamptz IS NULL OR created_at >= $7) \
           AND ($8::timestamptz IS NULL OR created_at < $8) ORDER BY audit_id DESC LIMIT $3",
    )
    .bind(blank_none(&query.action))
    .bind(query.before)
    .bind(limit)
    .bind(blank_none(&query.operator))
    .bind(blank_none(&query.target_type))
    .bind(blank_none(&query.target_id))
    .bind(query.from)
    .bind(query.to)
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "audit_id": row.get::<i64, _>("audit_id"),
                "operator": row.get::<String, _>("operator_username"),
                "action": row.get::<String, _>("action"),
                "target_type": row.get::<String, _>("target_type"),
                "target_id": row.get::<String, _>("target_id"),
                "detail": row.get::<Value, _>("detail"),
                "created_at": row.get::<chrono::DateTime<chrono::Utc>, _>("created_at").to_rfc3339(),
            })
        })
        .collect();
    let next_before = if items.len() as i64 == limit {
        items.last().and_then(|i| i["audit_id"].as_i64())
    } else {
        None
    };
    Ok(Json(json!({"items": items, "next_before": next_before})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_size_is_clamped() {
        assert_eq!(clamp_limit(None), 50);
        assert_eq!(clamp_limit(Some(0)), 1);
        assert_eq!(clamp_limit(Some(-3)), 1);
        assert_eq!(clamp_limit(Some(25)), 25);
        assert_eq!(clamp_limit(Some(9_999)), 200);
    }
}
