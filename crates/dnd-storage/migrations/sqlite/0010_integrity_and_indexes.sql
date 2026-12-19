-- 0010: Active-window uniqueness ('open' + 'closing'), real opens_at_ms column,
-- outbox progress/tombstone state, LLM error counts, character creation order,
-- and production query indexes.

-- Close any legacy duplicate active rows ('open' + 'closing' or multiple 'closing')
-- that v0.10.0's 'open'-only unique index permitted, keeping the newest active row.
UPDATE action_windows
   SET status = 'closed',
       version = version + 1,
       window_json = CASE
           WHEN json_valid(window_json)
               THEN json_set(window_json, '$.status', 'closed', '$.version', version + 1)
           ELSE window_json
       END
 WHERE status IN ('open', 'closing')
   AND rowid NOT IN (
       SELECT rid FROM (
           SELECT rowid AS rid,
                  ROW_NUMBER() OVER (
                      PARTITION BY campaign_id
                      ORDER BY CASE status WHEN 'open' THEN 0 ELSE 1 END,
                               updated_at DESC,
                               rowid DESC
                  ) AS rn
             FROM action_windows
            WHERE status IN ('open', 'closing')
       )
       WHERE rn = 1
   );

-- Reconcile any drifted JSON version/status with authoritative columns.
UPDATE action_windows
   SET window_json = json_set(window_json, '$.version', version, '$.status', status)
 WHERE json_valid(window_json)
   AND (
       json_extract(window_json, '$.version') != version
       OR json_extract(window_json, '$.status') != status
   );

DROP INDEX IF EXISTS action_windows_one_open_per_campaign;
CREATE UNIQUE INDEX IF NOT EXISTS action_windows_one_active_per_campaign
    ON action_windows (campaign_id)
    WHERE status IN ('open', 'closing');

ALTER TABLE action_windows ADD COLUMN opens_at_ms INTEGER NOT NULL DEFAULT 0;
UPDATE action_windows
   SET opens_at_ms = CASE
       WHEN json_valid(window_json)
           THEN COALESCE(CAST(json_extract(window_json, '$.opens_at_ms') AS INTEGER), 0)
       ELSE 0
   END;

CREATE INDEX IF NOT EXISTS action_windows_campaign_status_opens_idx
    ON action_windows (campaign_id, status, opens_at_ms DESC, updated_at DESC);
CREATE INDEX IF NOT EXISTS action_windows_active_deadline_idx
    ON action_windows (deadline_ms)
    WHERE status IN ('open', 'closing');

CREATE INDEX IF NOT EXISTS campaigns_chat_updated_idx
    ON campaigns (telegram_chat_id, updated_at DESC);
CREATE INDEX IF NOT EXISTS campaigns_chat_created_idx
    ON campaigns (telegram_chat_id, created_at DESC);

ALTER TABLE characters ADD COLUMN created_at TEXT NOT NULL DEFAULT '';
UPDATE characters
   SET created_at = printf('1970-01-01T00:00:00.%09dZ', rowid)
 WHERE created_at = '';
CREATE INDEX IF NOT EXISTS characters_campaign_created_idx
    ON characters (campaign_id, created_at, id);

ALTER TABLE pending_deliveries ADD COLUMN status TEXT NOT NULL DEFAULT 'pending';
ALTER TABLE pending_deliveries ADD COLUMN sent_parts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE pending_deliveries ADD COLUMN delivered_at_ms INTEGER;
UPDATE pending_deliveries
   SET status = 'dead'
 WHERE status = 'pending' AND attempts >= 10;
CREATE INDEX IF NOT EXISTS pending_deliveries_status_due_idx
    ON pending_deliveries (status, next_attempt_at_ms, attempts);
CREATE INDEX IF NOT EXISTS pending_deliveries_chat_idx
    ON pending_deliveries (chat_id);

ALTER TABLE llm_usage_daily ADD COLUMN errors INTEGER NOT NULL DEFAULT 0;
CREATE INDEX IF NOT EXISTS llm_usage_daily_day_chat_idx
    ON llm_usage_daily (day_utc, chat_id);

CREATE INDEX IF NOT EXISTS ui_callbacks_campaign_idx
    ON ui_callbacks (campaign_id, expires_at_ms);
