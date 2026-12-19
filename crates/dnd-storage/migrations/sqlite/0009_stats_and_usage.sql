ALTER TABLE bot_chats ADD COLUMN left_at_ms INTEGER;

CREATE TABLE IF NOT EXISTS llm_usage_daily (
    chat_id          INTEGER NOT NULL,
    day_utc          TEXT    NOT NULL,
    model            TEXT    NOT NULL,
    stage            TEXT    NOT NULL,
    calls            INTEGER NOT NULL DEFAULT 0,
    input_tokens     INTEGER NOT NULL DEFAULT 0,
    output_tokens    INTEGER NOT NULL DEFAULT 0,
    cached_tokens    INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens INTEGER NOT NULL DEFAULT 0,
    est_cost_micros  INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (chat_id, day_utc, model, stage)
);
