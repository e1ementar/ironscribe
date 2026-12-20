-- v0.13.0: Per-chat short delivery toggle and durable public turn records for
-- the "Подробности" button (#35, #36, #37).

ALTER TABLE bot_chats ADD COLUMN short_delivery_enabled INTEGER NOT NULL DEFAULT 1;

CREATE TABLE IF NOT EXISTS turn_records (
    id TEXT PRIMARY KEY,
    campaign_id TEXT NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    turn_number INTEGER NOT NULL,
    record_json TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_turn_records_campaign_turn
    ON turn_records (campaign_id, turn_number);
