ALTER TABLE bot_chats ADD COLUMN auto_cleanup_secs INTEGER NOT NULL DEFAULT 300;
ALTER TABLE bot_chats ADD COLUMN changelog_enabled INTEGER NOT NULL DEFAULT 1;
ALTER TABLE bot_chats ADD COLUMN last_announced_version TEXT;
