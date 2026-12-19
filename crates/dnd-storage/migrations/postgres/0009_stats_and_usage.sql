ALTER TABLE bot_chats ADD COLUMN IF NOT EXISTS left_at_ms BIGINT;

CREATE TABLE IF NOT EXISTS llm_usage_daily (
    chat_id          BIGINT NOT NULL,
    day_utc          TEXT   NOT NULL,
    model            TEXT   NOT NULL,
    stage            TEXT   NOT NULL,
    calls            BIGINT NOT NULL DEFAULT 0,
    input_tokens     BIGINT NOT NULL DEFAULT 0,
    output_tokens    BIGINT NOT NULL DEFAULT 0,
    cached_tokens    BIGINT NOT NULL DEFAULT 0,
    reasoning_tokens BIGINT NOT NULL DEFAULT 0,
    est_cost_micros  BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (chat_id, day_utc, model, stage)
);
