//! Read-only analytics (plan step 20) and the activity feed (step 13). Bots (`u_bot_*`) and smoke
//! tests (`u_apitest_*`) are left out unless `include_bots=true`.

use crate::{auth::Operator, error::ApiError, AppState};
use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

const NOTIONAL: &str = "(CASE WHEN c.kind = 'BINARY' THEN f.price_ticks * f.count * 10000 ELSE f.price_ticks * f.count * c.tick_value_micro END)";

#[derive(Debug, Default, Deserialize)]
pub struct Params {
    days: Option<i64>,
    include_bots: Option<bool>,
    by: Option<String>,
    dim: Option<String>,
    limit: Option<i64>,
}

fn days(p: &Params) -> i64 {
    p.days.unwrap_or(30).clamp(1, 90)
}

/// SQL: a fill counts when at least one side is a non-bot user (or bots are included).
const FILL_VISIBLE: &str =
    "($2 OR NOT (f.maker_user_id LIKE 'u\\_bot\\_%' OR f.maker_user_id LIKE 'u\\_apitest\\_%') \
    OR NOT (f.taker_user_id LIKE 'u\\_bot\\_%' OR f.taker_user_id LIKE 'u\\_apitest\\_%'))";

pub async fn daily(
    State(state): State<AppState>,
    _operator: Operator,
    Query(p): Query<Params>,
) -> Result<Json<Value>, ApiError> {
    let d = days(&p);
    let bots = p.include_bots.unwrap_or(false);
    let sql = format!(
        "WITH days AS (SELECT g::date AS day FROM generate_series(current_date - ($1::int - 1), current_date, interval '1 day') g), \
         signups AS (SELECT created_at::date AS day, count(*) AS n FROM auth.users \
                     WHERE created_at >= current_date - ($1::int - 1) AND ($2 OR (user_id NOT LIKE 'u\\_bot\\_%' AND user_id NOT LIKE 'u\\_apitest\\_%')) GROUP BY 1), \
         logins AS (SELECT created_at::date AS day, count(*) AS n FROM auth.audit_events \
                    WHERE event_type = 'USER_LOGIN' AND created_at >= current_date - ($1::int - 1) GROUP BY 1), \
         visitors AS (SELECT usage_date AS day, count(DISTINCT user_id) AS n FROM admin.user_usage_daily \
                      WHERE usage_date >= current_date - ($1::int - 1) AND ($2 OR (user_id NOT LIKE 'u\\_bot\\_%' AND user_id NOT LIKE 'u\\_apitest\\_%')) GROUP BY 1), \
         fills AS (SELECT f.created_at::date AS day, count(*) AS fills, count(DISTINCT f.ticker) AS contracts, \
                          COALESCE(sum({NOTIONAL}), 0)::bigint AS volume, COALESCE(sum(f.maker_fee_micro_usdc + f.taker_fee_micro_usdc), 0)::bigint AS fees \
                   FROM orders.fills f JOIN refdata.contracts c ON c.ticker = f.ticker \
                   WHERE f.created_at >= current_date - ($1::int - 1) AND {FILL_VISIBLE} GROUP BY 1), \
         traders AS (SELECT day, count(DISTINCT p) AS n FROM ( \
                       SELECT f.created_at::date AS day, f.maker_user_id AS p FROM orders.fills f WHERE f.created_at >= current_date - ($1::int - 1) \
                       UNION ALL SELECT f.created_at::date, f.taker_user_id FROM orders.fills f WHERE f.created_at >= current_date - ($1::int - 1)) t \
                     WHERE $2 OR (p NOT LIKE 'u\\_bot\\_%' AND p NOT LIKE 'u\\_apitest\\_%') GROUP BY 1), \
         orders AS (SELECT created_at::date AS day, count(*) AS n FROM orders.orders \
                    WHERE created_at >= current_date - ($1::int - 1) AND ($2 OR (user_id NOT LIKE 'u\\_bot\\_%' AND user_id NOT LIKE 'u\\_apitest\\_%')) GROUP BY 1) \
         SELECT d.day::text AS day, COALESCE(s.n, 0) AS signups, COALESCE(l.n, 0) AS logins, COALESCE(v.n, 0) AS visitors, \
                COALESCE(f.fills, 0) AS fills, COALESCE(f.contracts, 0) AS contracts, COALESCE(f.volume, 0) AS volume, COALESCE(f.fees, 0) AS fees, \
                COALESCE(t.n, 0) AS traders, COALESCE(o.n, 0) AS orders \
         FROM days d LEFT JOIN signups s USING (day) LEFT JOIN logins l USING (day) LEFT JOIN visitors v USING (day) \
              LEFT JOIN fills f USING (day) LEFT JOIN traders t USING (day) LEFT JOIN orders o USING (day) ORDER BY d.day"
    );
    let rows = sqlx::query(&sql)
        .bind(d as i32)
        .bind(bots)
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({"days": rows.iter().map(|r| json!({
        "day": r.get::<String, _>("day"),
        "signups": r.get::<i64, _>("signups"),
        "logins": r.get::<i64, _>("logins"),
        "active_visitors": r.get::<i64, _>("visitors"),
        "active_traders": r.get::<i64, _>("traders"),
        "orders": r.get::<i64, _>("orders"),
        "fills": r.get::<i64, _>("fills"),
        "contracts_traded": r.get::<i64, _>("contracts"),
        "volume_micro_usdc": r.get::<i64, _>("volume"),
        "fees_micro_usdc": r.get::<i64, _>("fees"),
    })).collect::<Vec<_>>()})))
}

pub async fn top_markets(
    State(state): State<AppState>,
    _operator: Operator,
    Query(p): Query<Params>,
) -> Result<Json<Value>, ApiError> {
    let order = match p.by.as_deref().unwrap_or("volume") {
        "volume" => "volume",
        "fills" => "fills",
        "traders" => "traders",
        _ => return Err(ApiError::invalid("by must be volume, fills or traders")),
    };
    let sql = format!(
        "SELECT f.ticker, count(*) AS fills, COALESCE(sum({NOTIONAL}), 0)::bigint AS volume, \
                count(DISTINCT f.maker_user_id) + count(DISTINCT f.taker_user_id) AS traders \
         FROM orders.fills f JOIN refdata.contracts c ON c.ticker = f.ticker \
         WHERE f.created_at >= now() - make_interval(days => $1::int) AND {FILL_VISIBLE} \
         GROUP BY f.ticker ORDER BY {order} DESC LIMIT $3"
    );
    let rows = sqlx::query(&sql)
        .bind(days(&p) as i32)
        .bind(p.include_bots.unwrap_or(false))
        .bind(p.limit.unwrap_or(20).clamp(1, 100))
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({"items": rows.iter().map(|r| json!({
        "ticker": r.get::<String, _>("ticker"),
        "fills": r.get::<i64, _>("fills"),
        "volume_micro_usdc": r.get::<i64, _>("volume"),
        "traders": r.get::<i64, _>("traders"),
    })).collect::<Vec<_>>()})))
}

pub async fn top_users(
    State(state): State<AppState>,
    _operator: Operator,
    Query(p): Query<Params>,
) -> Result<Json<Value>, ApiError> {
    let order = match p.by.as_deref().unwrap_or("volume") {
        "volume" => "volume",
        "fills" => "fills",
        "fees" => "fees",
        _ => return Err(ApiError::invalid("by must be volume, fills or fees")),
    };
    let sql = format!(
        "SELECT u AS user_id, count(*) AS fills, COALESCE(sum(vol), 0)::bigint AS volume, COALESCE(sum(fee), 0)::bigint AS fees FROM ( \
           SELECT f.maker_user_id AS u, {NOTIONAL} AS vol, f.maker_fee_micro_usdc AS fee FROM orders.fills f JOIN refdata.contracts c ON c.ticker = f.ticker \
             WHERE f.created_at >= now() - make_interval(days => $1::int) \
           UNION ALL \
           SELECT f.taker_user_id, {NOTIONAL}, f.taker_fee_micro_usdc FROM orders.fills f JOIN refdata.contracts c ON c.ticker = f.ticker \
             WHERE f.created_at >= now() - make_interval(days => $1::int) \
         ) t WHERE $2 OR (u NOT LIKE 'u\\_bot\\_%' AND u NOT LIKE 'u\\_apitest\\_%') \
         GROUP BY u ORDER BY {order} DESC LIMIT $3"
    );
    let rows = sqlx::query(&sql)
        .bind(days(&p) as i32)
        .bind(p.include_bots.unwrap_or(false))
        .bind(p.limit.unwrap_or(20).clamp(1, 100))
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({"items": rows.iter().map(|r| json!({
        "user_id": r.get::<String, _>("user_id"),
        "fills": r.get::<i64, _>("fills"),
        "volume_micro_usdc": r.get::<i64, _>("volume"),
        "fees_micro_usdc": r.get::<i64, _>("fees"),
    })).collect::<Vec<_>>()})))
}

/// Volume per contract kind, series or category.
pub async fn breakdown(
    State(state): State<AppState>,
    _operator: Operator,
    Query(p): Query<Params>,
) -> Result<Json<Value>, ApiError> {
    let bucket = match p.dim.as_deref().unwrap_or("kind") {
        "kind" => "c.kind::text",
        "series" => "c.series_ticker",
        "category" => "COALESCE(c.settlement_rule->>'category', 'uncategorised')",
        _ => return Err(ApiError::invalid("dim must be kind, series or category")),
    };
    let sql = format!(
        "SELECT {bucket} AS bucket, count(*) AS fills, COALESCE(sum({NOTIONAL}), 0)::bigint AS volume \
         FROM orders.fills f JOIN refdata.contracts c ON c.ticker = f.ticker \
         WHERE f.created_at >= now() - make_interval(days => $1::int) AND {FILL_VISIBLE} \
         GROUP BY 1 ORDER BY volume DESC LIMIT 50"
    );
    let rows = sqlx::query(&sql)
        .bind(days(&p) as i32)
        .bind(p.include_bots.unwrap_or(false))
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({"items": rows.iter().map(|r| json!({
        "bucket": r.get::<String, _>("bucket"),
        "fills": r.get::<i64, _>("fills"),
        "volume_micro_usdc": r.get::<i64, _>("volume"),
    })).collect::<Vec<_>>()})))
}

/// Fills by weekday and hour (UTC): a 7 x 24 grid, Sunday first.
pub async fn heatmap(
    State(state): State<AppState>,
    _operator: Operator,
    Query(p): Query<Params>,
) -> Result<Json<Value>, ApiError> {
    let sql = format!(
        "SELECT extract(dow FROM f.created_at AT TIME ZONE 'UTC')::int AS dow, extract(hour FROM f.created_at AT TIME ZONE 'UTC')::int AS hour, count(*) AS n \
         FROM orders.fills f WHERE f.created_at >= now() - make_interval(days => $1::int) AND {FILL_VISIBLE} GROUP BY 1, 2"
    );
    let rows = sqlx::query(&sql)
        .bind(days(&p) as i32)
        .bind(p.include_bots.unwrap_or(false))
        .fetch_all(&state.pool)
        .await?;
    let mut grid = vec![vec![0i64; 24]; 7];
    for r in rows {
        let (d, h) = (
            r.get::<i32, _>("dow") as usize,
            r.get::<i32, _>("hour") as usize,
        );
        if d < 7 && h < 24 {
            grid[d][h] = r.get::<i64, _>("n");
        }
    }
    Ok(Json(json!({"grid": grid})))
}

/// Daily volume split between people and bots (a fill with a person on either side counts as human).
pub async fn bot_share(
    State(state): State<AppState>,
    _operator: Operator,
    Query(p): Query<Params>,
) -> Result<Json<Value>, ApiError> {
    let sql = format!(
        "SELECT f.created_at::date::text AS day, \
                COALESCE(sum({NOTIONAL}) FILTER (WHERE NOT ((f.maker_user_id LIKE 'u\\_bot\\_%' OR f.maker_user_id LIKE 'u\\_apitest\\_%') \
                       AND (f.taker_user_id LIKE 'u\\_bot\\_%' OR f.taker_user_id LIKE 'u\\_apitest\\_%'))), 0)::bigint AS human, \
                COALESCE(sum({NOTIONAL}) FILTER (WHERE (f.maker_user_id LIKE 'u\\_bot\\_%' OR f.maker_user_id LIKE 'u\\_apitest\\_%') \
                       AND (f.taker_user_id LIKE 'u\\_bot\\_%' OR f.taker_user_id LIKE 'u\\_apitest\\_%')), 0)::bigint AS bots \
         FROM orders.fills f JOIN refdata.contracts c ON c.ticker = f.ticker \
         WHERE f.created_at >= current_date - ($1::int - 1) GROUP BY 1 ORDER BY 1"
    );
    let rows = sqlx::query(&sql)
        .bind(days(&p) as i32)
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(json!({"days": rows.iter().map(|r| json!({
        "day": r.get::<String, _>("day"),
        "human_volume_micro_usdc": r.get::<i64, _>("human"),
        "bot_volume_micro_usdc": r.get::<i64, _>("bots"),
    })).collect::<Vec<_>>()})))
}

/// Order outcomes: how many fill, cancel, reject (by reason), and the average size.
pub async fn order_stats(
    State(state): State<AppState>,
    _operator: Operator,
    Query(p): Query<Params>,
) -> Result<Json<Value>, ApiError> {
    let bots = p.include_bots.unwrap_or(false);
    let d = days(&p) as i32;
    let by_status = sqlx::query(
        "SELECT status, count(*) AS n, COALESCE(avg(count), 0)::float8 AS avg_size FROM orders.orders \
         WHERE created_at >= now() - make_interval(days => $1) AND ($2 OR (user_id NOT LIKE 'u\\_bot\\_%' AND user_id NOT LIKE 'u\\_apitest\\_%')) \
         GROUP BY status ORDER BY n DESC",
    )
    .bind(d)
    .bind(bots)
    .fetch_all(&state.pool)
    .await?;
    let rejects = sqlx::query(
        "SELECT COALESCE(reject_code, 'unknown') AS code, count(*) AS n FROM orders.orders \
         WHERE status = 'REJECTED' AND created_at >= now() - make_interval(days => $1) \
           AND ($2 OR (user_id NOT LIKE 'u\\_bot\\_%' AND user_id NOT LIKE 'u\\_apitest\\_%')) \
         GROUP BY 1 ORDER BY n DESC LIMIT 20",
    )
    .bind(d)
    .bind(bots)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({
        "by_status": by_status.iter().map(|r| json!({
            "status": r.get::<String, _>("status"),
            "orders": r.get::<i64, _>("n"),
            "avg_size": r.get::<f64, _>("avg_size"),
        })).collect::<Vec<_>>(),
        "rejects": rejects.iter().map(|r| json!({
            "code": r.get::<String, _>("code"),
            "orders": r.get::<i64, _>("n"),
        })).collect::<Vec<_>>(),
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct ActivityQuery {
    limit: Option<i64>,
}

/// Latest happenings in one list: trades, signups, contract state changes and operator actions.
pub async fn activity(
    State(state): State<AppState>,
    _operator: Operator,
    Query(q): Query<ActivityQuery>,
) -> Result<Json<Value>, ApiError> {
    let rows = sqlx::query(
        "SELECT * FROM ( \
           (SELECT created_at AS at, 'fill' AS kind, ticker || ' ' || count || ' @ ' || price_ticks || ' (' || taker_user_id || ' took from ' || maker_user_id || ')' AS text \
              FROM orders.fills ORDER BY global_seq DESC LIMIT 25) \
           UNION ALL (SELECT created_at, 'signup', user_id || ' signed up' FROM auth.users ORDER BY created_at DESC LIMIT 15) \
           UNION ALL (SELECT changed_at, 'contract', ticker || ': ' || COALESCE(old_state::text, 'new') || ' -> ' || new_state::text || COALESCE(' (' || reason || ')', '') \
              FROM refdata.contract_state_history ORDER BY changed_at DESC LIMIT 20) \
           UNION ALL (SELECT created_at, 'operator', operator_username || ' ' || action || ' ' || target_type || ' ' || target_id \
              FROM admin.audit_log ORDER BY audit_id DESC LIMIT 20) \
         ) x ORDER BY at DESC LIMIT $1",
    )
    .bind(q.limit.unwrap_or(60).clamp(1, 100))
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({"items": rows.iter().map(|r| json!({
        "at": r.get::<chrono::DateTime<chrono::Utc>, _>("at").to_rfc3339(),
        "kind": r.get::<String, _>("kind"),
        "text": r.get::<String, _>("text"),
    })).collect::<Vec<_>>()})))
}
