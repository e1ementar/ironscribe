CREATE TABLE action_windows (
    id          TEXT PRIMARY KEY,
    campaign_id TEXT NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    scene_id    TEXT NOT NULL,
    kind        TEXT NOT NULL,
    status      TEXT NOT NULL,
    deadline_ms BIGINT NOT NULL,
    version     BIGINT NOT NULL,
    window_json JSONB NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX action_windows_one_open_per_campaign
    ON action_windows (campaign_id)
    WHERE status = 'open';

CREATE INDEX action_windows_status_deadline
    ON action_windows (status, deadline_ms);

CREATE TABLE episode_summaries (
    id             TEXT PRIMARY KEY,
    campaign_id    TEXT NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    episode_number INTEGER NOT NULL,
    summary_json   JSONB NOT NULL,
    approved       BOOLEAN NOT NULL DEFAULT FALSE,
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (campaign_id, episode_number)
);

CREATE TABLE ui_callbacks (
    token         TEXT PRIMARY KEY,
    campaign_id   TEXT NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    user_id       BIGINT NOT NULL,
    action_kind   TEXT NOT NULL,
    payload_json  JSONB NOT NULL,
    expires_at_ms BIGINT NOT NULL
);

CREATE INDEX ui_callbacks_expires_at ON ui_callbacks (expires_at_ms);
