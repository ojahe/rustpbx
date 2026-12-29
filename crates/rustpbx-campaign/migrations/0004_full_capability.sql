ALTER TABLE campaign ADD COLUMN dial_mode TEXT NOT NULL DEFAULT 'progressive';
ALTER TABLE campaign ADD COLUMN predictive_max_factor BIGINT NOT NULL DEFAULT 2;
ALTER TABLE campaign ADD COLUMN pacing_window_secs BIGINT NOT NULL DEFAULT 300;
ALTER TABLE campaign ADD COLUMN abandon_window_secs BIGINT NOT NULL DEFAULT 1800;
ALTER TABLE campaign ADD COLUMN max_abandon_rate_pct BIGINT NOT NULL DEFAULT 3;
ALTER TABLE campaign ADD COLUMN amd_enabled BIGINT NOT NULL DEFAULT 1;
ALTER TABLE campaign ADD COLUMN voicemail_drop TEXT;
ALTER TABLE campaign ADD COLUMN summary_enabled BIGINT NOT NULL DEFAULT 1;

ALTER TABLE campaign_call ADD COLUMN attempt_no BIGINT NOT NULL DEFAULT 1;
ALTER TABLE campaign_call ADD COLUMN amd_result TEXT;
ALTER TABLE campaign_call ADD COLUMN abandoned BIGINT NOT NULL DEFAULT 0;

CREATE TABLE IF NOT EXISTS campaign_call_summary (
    tenant_id         BIGINT NOT NULL,
    campaign_call_id  TEXT    NOT NULL,
    campaign_id       TEXT    NOT NULL,
    transcript_json   TEXT    NOT NULL DEFAULT '[]',
    transcript_text   TEXT    NOT NULL DEFAULT '',
    summary           TEXT    NOT NULL DEFAULT '',
    intent            TEXT    NOT NULL DEFAULT 'other',
    quality_score     BIGINT NOT NULL DEFAULT 0,
    engine            TEXT    NOT NULL DEFAULT 'heuristic',
    created_at        BIGINT NOT NULL,
    updated_at        BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, campaign_call_id)
);

CREATE TABLE IF NOT EXISTS campaign_pacing_event (
    id          BIGINT  NOT NULL PRIMARY KEY,
    tenant_id   BIGINT NOT NULL,
    campaign_id TEXT    NOT NULL,
    kind        TEXT    NOT NULL,
    detail_json TEXT    NOT NULL DEFAULT '{}',
    created_at  BIGINT NOT NULL
);
