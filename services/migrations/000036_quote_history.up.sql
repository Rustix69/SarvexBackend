-- Best bid / ask of every open market, sampled by gw-rest (quotes.rs). A row is written when the quote changes,
-- so "the quote at time t" is the latest row at or before t. bid / ask are NULL when that side of the book is empty.
CREATE SCHEMA IF NOT EXISTS charts;
CREATE TABLE IF NOT EXISTS charts.quote_history (
  ticker TEXT        NOT NULL,
  ts     TIMESTAMPTZ NOT NULL,
  bid    INTEGER,
  ask    INTEGER,
  PRIMARY KEY (ticker, ts)
);
