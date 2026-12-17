ALTER TABLE campaigns ADD COLUMN telegram_thread_id INTEGER;
ALTER TABLE bot_chats ADD COLUMN changelog_thread_id INTEGER;

INSERT OR IGNORE INTO bot_chats (
    chat_id,
    chat_type,
    title,
    status,
    added_at_ms,
    last_activity_ms,
    turns_count,
    rolls_count,
    commands_count,
    last_announced_version
)
SELECT DISTINCT
    c.telegram_chat_id,
    CASE
        WHEN c.telegram_chat_id <= -1000000000000 THEN 'supergroup'
        WHEN c.telegram_chat_id < 0 THEN 'group'
        ELSE 'private'
    END,
    NULL,
    'active',
    CAST(strftime('%s', 'now') AS INTEGER) * 1000,
    CAST(strftime('%s', 'now') AS INTEGER) * 1000,
    0,
    0,
    0,
    NULL
FROM campaigns c;
