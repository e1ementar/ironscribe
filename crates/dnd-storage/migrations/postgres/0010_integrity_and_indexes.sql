-- 0010: Active-window uniqueness ('open' + 'closing'), real opens_at_ms column,
-- outbox progress/tombstone state, LLM error counts, character creation order,
-- campaign_scenarios JSONB/TIMESTAMPTZ parity, and production query indexes.

-- Close any legacy duplicate active rows ('open' + 'closing' or multiple 'closing')
-- that v0.10.0's 'open'-only unique index permitted, keeping the newest active row.
WITH ranked AS (
    SELECT ctid,
           ROW_NUMBER() OVER (
               PARTITION BY campaign_id
               ORDER BY CASE status WHEN 'open' THEN 0 ELSE 1 END,
                        updated_at DESC,
                        ctid DESC
           ) AS rn
      FROM action_windows
     WHERE status IN ('open', 'closing')
)
UPDATE action_windows aw
   SET status = 'closed',
       version = aw.version + 1,
       window_json = jsonb_set(
           jsonb_set(aw.window_json, '{status}', '"closed"'::jsonb, true),
           '{version}',
           to_jsonb(aw.version + 1),
           true
       )
  FROM ranked r
 WHERE aw.ctid = r.ctid
   AND r.rn > 1;

-- Reconcile any drifted JSON version/status with authoritative columns.
UPDATE action_windows
   SET window_json = jsonb_set(
       jsonb_set(window_json, '{status}', to_jsonb(status), true),
       '{version}',
       to_jsonb(version),
       true
   )
 WHERE (window_json->>'status') IS DISTINCT FROM status
    OR (window_json->>'version') IS DISTINCT FROM version::text;

DROP INDEX IF EXISTS action_windows_one_open_per_campaign;
CREATE UNIQUE INDEX IF NOT EXISTS action_windows_one_active_per_campaign
    ON action_windows (campaign_id)
    WHERE status IN ('open', 'closing');

ALTER TABLE action_windows ADD COLUMN IF NOT EXISTS opens_at_ms BIGINT NOT NULL DEFAULT 0;
UPDATE action_windows
   SET opens_at_ms = CASE
       WHEN (window_json->>'opens_at_ms') ~ '^[0-9]+$'
           THEN (window_json->>'opens_at_ms')::bigint
       ELSE 0
   END
 WHERE opens_at_ms = 0;

CREATE INDEX IF NOT EXISTS action_windows_campaign_status_opens_idx
    ON action_windows (campaign_id, status, opens_at_ms DESC, updated_at DESC);
CREATE INDEX IF NOT EXISTS action_windows_active_deadline_idx
    ON action_windows (deadline_ms)
    WHERE status IN ('open', 'closing');

CREATE INDEX IF NOT EXISTS campaigns_chat_updated_idx
    ON campaigns (telegram_chat_id, updated_at DESC);

ALTER TABLE characters ADD COLUMN created_at TIMESTAMPTZ NOT NULL DEFAULT now();
UPDATE characters SET created_at = updated_at;
CREATE INDEX IF NOT EXISTS characters_campaign_created_idx
    ON characters (campaign_id, created_at, id);

ALTER TABLE pending_deliveries ADD COLUMN IF NOT EXISTS status TEXT NOT NULL DEFAULT 'pending';
ALTER TABLE pending_deliveries ADD COLUMN IF NOT EXISTS sent_parts INTEGER NOT NULL DEFAULT 0;
ALTER TABLE pending_deliveries ADD COLUMN IF NOT EXISTS delivered_at_ms BIGINT;
UPDATE pending_deliveries
   SET status = 'dead'
 WHERE status = 'pending' AND attempts >= 10;
CREATE INDEX IF NOT EXISTS pending_deliveries_status_due_idx
    ON pending_deliveries (status, next_attempt_at_ms, attempts);
CREATE INDEX IF NOT EXISTS pending_deliveries_chat_idx
    ON pending_deliveries (chat_id);

ALTER TABLE llm_usage_daily ADD COLUMN IF NOT EXISTS errors BIGINT NOT NULL DEFAULT 0;
CREATE INDEX IF NOT EXISTS llm_usage_daily_day_chat_idx
    ON llm_usage_daily (day_utc, chat_id);

CREATE INDEX IF NOT EXISTS ui_callbacks_campaign_idx
    ON ui_callbacks (campaign_id, expires_at_ms);

ALTER TABLE campaign_scenarios
    ALTER COLUMN scenario_json TYPE JSONB USING scenario_json::jsonb,
    ALTER COLUMN created_at TYPE TIMESTAMPTZ USING created_at::timestamptz;
