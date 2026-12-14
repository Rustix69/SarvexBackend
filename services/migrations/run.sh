#!/bin/sh

set -eu

run_sql() {
  psql -h postgres -U sarvex -d sarvex -v ON_ERROR_STOP=1 -f "$1"
}

run_sql /migrations/000001_refdata.up.sql
run_sql /migrations/000002_ledger.up.sql
run_sql /migrations/000003_risk.up.sql
run_sql /migrations/000004_orders.up.sql
run_sql /migrations/000005_execution_events.up.sql
run_sql /migrations/000006_position_consumer.up.sql
run_sql /migrations/000007_oracle_settlement.up.sql
run_sql /migrations/000008_gateway_idempotency.up.sql
run_sql /migrations/000009_event_futures_scaling.up.sql
run_sql /seeds/000001_refdata.sql
run_sql /seeds/000002_risk.sql
run_sql /seeds/000003_trade_bots.sql
run_sql /seeds/000004_contract_catalog.sql
run_sql /migrations/000010_event_futures_scaling_data.up.sql
run_sql /migrations/000011_order_position_reservations.up.sql
run_sql /migrations/000012_api_contract_corrections.up.sql
run_sql /migrations/000013_rfq.up.sql
run_sql /migrations/000014_auth.up.sql
run_sql /migrations/000015_auth_display_name.up.sql
run_sql /migrations/000016_portfolio_margin.up.sql
run_sql /migrations/000017_event_settlement_positions.up.sql
run_sql /migrations/000018_market_requests.up.sql
run_sql /migrations/000019_hot_path_indexes.up.sql
run_sql /migrations/000020_more_hot_path_indexes.up.sql
run_sql /migrations/000021_close_proceeds.up.sql
run_sql /migrations/000022_api_expansion.up.sql
run_sql /migrations/000023_ws_events.up.sql
run_sql /migrations/000024_trading_fees.up.sql
run_sql /migrations/000025_maker_incentives.up.sql
run_sql /migrations/000026_exchange_controls.up.sql
run_sql /migrations/000027_trigger_orders.up.sql
run_sql /migrations/000028_notifications.up.sql
run_sql /migrations/000029_rfq_listing.up.sql
run_sql /migrations/000030_admin_panel.up.sql
run_sql /migrations/000031_trigger_hold.up.sql
run_sql /migrations/000032_admin_2fa.up.sql
run_sql /migrations/000033_admin_tracking.up.sql
run_sql /migrations/000034_orders_created_index.up.sql
run_sql /migrations/000035_listing_runs.up.sql
run_sql /migrations/000036_quote_history.up.sql
run_sql /migrations/000037_announcements_polls.up.sql
# The seeds above re-upsert contract terms on every start, which undoes the cross-margin backfill; re-apply it (idempotent).
run_sql /migrations/proposals/proposed_payoff_rules.sql
run_sql /migrations/proposals/proposed_source_alignment.sql
run_sql /migrations/proposals/demo_expiry_alignment.sql
