ALTER TABLE campaign ADD COLUMN qa_rules_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE campaign ADD COLUMN recording_retention_days BIGINT NOT NULL DEFAULT 0;

ALTER TABLE campaign_call_summary ADD COLUMN qa_flags_json TEXT NOT NULL DEFAULT '[]';

CREATE TABLE IF NOT EXISTS campaign_recording (
    tenant_id        BIGINT NOT NULL,
    id               TEXT    NOT NULL,
    campaign_id      TEXT    NOT NULL,
    campaign_call_id TEXT    NOT NULL,
    url              TEXT    NOT NULL,
    duration_secs    BIGINT,
    file_size        BIGINT,
    created_at       BIGINT  NOT NULL,
    PRIMARY KEY (tenant_id, id)
);

CREATE INDEX IF NOT EXISTS idx_campaign_recording_call
    ON campaign_recording (tenant_id, campaign_call_id);

CREATE INDEX IF NOT EXISTS idx_campaign_recording_campaign
    ON campaign_recording (tenant_id, campaign_id, created_at);
