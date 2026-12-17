ALTER TABLE campaigns ADD COLUMN IF NOT EXISTS telegram_thread_id INTEGER;
ALTER TABLE bot_chats ADD COLUMN IF NOT EXISTS changelog_thread_id INTEGER;

INSERT INTO bot_chats (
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
    (EXTRACT(EPOCH FROM now()) * 1000)::BIGINT,
    (EXTRACT(EPOCH FROM now()) * 1000)::BIGINT,
    0,
    0,
    0,
    NULL
FROM campaigns c
ON CONFLICT (chat_id) DO NOTHING;
