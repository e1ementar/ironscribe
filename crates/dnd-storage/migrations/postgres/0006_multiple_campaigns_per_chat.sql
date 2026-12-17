-- 0006: allow multiple campaigns per Telegram chat.
-- Dynamically drop any UNIQUE constraint on campaigns(telegram_chat_id)
-- regardless of its auto-generated name, so a chat can host multiple campaigns.

DO $$
DECLARE
    con_name TEXT;
BEGIN
    FOR con_name IN
        SELECT c.conname
          FROM pg_constraint c
          JOIN pg_attribute a
            ON a.attrelid = c.conrelid AND a.attnum = ANY(c.conkey)
         WHERE c.conrelid = 'campaigns'::regclass
           AND c.contype = 'u'
           AND array_length(c.conkey, 1) = 1
           AND a.attname = 'telegram_chat_id'
    LOOP
        EXECUTE format('ALTER TABLE campaigns DROP CONSTRAINT %I', con_name);
    END LOOP;
END $$;

CREATE INDEX IF NOT EXISTS campaigns_chat_created_idx ON campaigns (telegram_chat_id, created_at DESC, id DESC);
