CREATE TABLE campaign_scenarios (
    campaign_id   TEXT PRIMARY KEY REFERENCES campaigns(id) ON DELETE CASCADE,
    scenario_id   TEXT NOT NULL,
    version       INTEGER NOT NULL DEFAULT 1,
    scenario_json TEXT NOT NULL,
    created_at    TEXT NOT NULL
);
