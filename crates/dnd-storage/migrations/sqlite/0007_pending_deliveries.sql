CREATE TABLE IF NOT EXISTS pending_deliveries (
  id                 TEXT    PRIMARY KEY,
  campaign_id        TEXT    NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
  chat_id            INTEGER NOT NULL,
  thread_id          INTEGER,
  payload_json       TEXT    NOT NULL,
  attempts           INTEGER NOT NULL DEFAULT 0,
  next_attempt_at_ms INTEGER NOT NULL,
  created_at         TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS pending_deliveries_due_idx ON pending_deliveries (next_attempt_at_ms);
