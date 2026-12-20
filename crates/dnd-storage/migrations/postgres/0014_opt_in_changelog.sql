-- v0.14.1: Make release changelog announcements opt-in for all chats.
-- Admins can manually toggle announcements per chat with /changelog_post.

ALTER TABLE bot_chats ALTER COLUMN changelog_enabled SET DEFAULT FALSE;
UPDATE bot_chats SET changelog_enabled = FALSE;
