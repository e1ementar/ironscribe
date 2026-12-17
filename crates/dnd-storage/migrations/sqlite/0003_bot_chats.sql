CREATE TABLE bot_chats (
    chat_id          INTEGER PRIMARY KEY,
    chat_type        TEXT NOT NULL,
    title            TEXT,
    status           TEXT NOT NULL DEFAULT 'active',
    added_at_ms      INTEGER NOT NULL,
    last_activity_ms INTEGER NOT NULL,
    turns_count      INTEGER NOT NULL DEFAULT 0,
    rolls_count      INTEGER NOT NULL DEFAULT 0,
    commands_count   INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX bot_chats_status_activity ON bot_chats (status, last_activity_ms DESC);
