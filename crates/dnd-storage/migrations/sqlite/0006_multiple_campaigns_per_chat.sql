-- no-transaction
-- 0006: allow multiple campaigns per Telegram chat.
-- SQLite cannot drop a UNIQUE constraint in place, so rebuild `campaigns`
-- without `UNIQUE` on `telegram_chat_id`. Historical campaigns (and their
-- characters/events/snapshots/lore via FK cascade targets) are preserved.

PRAGMA foreign_keys = OFF;

BEGIN;

DROP TABLE IF EXISTS campaigns_new;

CREATE TABLE campaigns_new (
    id                 TEXT    PRIMARY KEY,
    telegram_chat_id   INTEGER NOT NULL,
    telegram_thread_id INTEGER,
    name               TEXT    NOT NULL,
    settings_json      TEXT    NOT NULL,
    owner_id           INTEGER NOT NULL,
    members_json       TEXT    NOT NULL,
    turn               INTEGER NOT NULL,
    version            INTEGER NOT NULL,
    initiative_json    TEXT    NOT NULL,
    active_character   TEXT,
    created_at         TEXT    NOT NULL,
    updated_at         TEXT    NOT NULL
);

INSERT INTO campaigns_new (
    id, telegram_chat_id, telegram_thread_id, name, settings_json, owner_id,
    members_json, turn, version, initiative_json, active_character,
    created_at, updated_at
)
SELECT
    id, telegram_chat_id, telegram_thread_id, name, settings_json, owner_id,
    members_json, turn, version, initiative_json, active_character,
    created_at, updated_at
FROM campaigns;

DROP TABLE campaigns;

ALTER TABLE campaigns_new RENAME TO campaigns;

CREATE INDEX IF NOT EXISTS campaigns_chat_created_idx ON campaigns (telegram_chat_id, created_at DESC);

PRAGMA foreign_key_check;

COMMIT;

PRAGMA foreign_keys = ON;
