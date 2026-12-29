CREATE TABLE IF NOT EXISTS campaign_pacing_calibration (
    tenant_id        BIGINT NOT NULL,
    id               TEXT   NOT NULL,
    campaign_id      TEXT   NOT NULL,
    days             BIGINT NOT NULL,
    sample_calls     BIGINT NOT NULL,
    metrics_json     TEXT   NOT NULL,
    recommended_json TEXT   NOT NULL,
    applied_json     TEXT   NOT NULL DEFAULT '{}',
    previous_json    TEXT   NOT NULL DEFAULT '{}',
    created_at       BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, id)
);

CREATE INDEX IF NOT EXISTS idx_campaign_pacing_calibration_campaign
    ON campaign_pacing_calibration (tenant_id, campaign_id, created_at);
