ALTER TABLE campaign ADD COLUMN max_attempts BIGINT NOT NULL DEFAULT 1;
ALTER TABLE campaign ADD COLUMN retry_delay_secs BIGINT NOT NULL DEFAULT 300;
ALTER TABLE campaign ADD COLUMN call_window_json TEXT;
ALTER TABLE campaign ADD COLUMN consent_notice TEXT;

ALTER TABLE campaign_target ADD COLUMN next_attempt_at BIGINT;

CREATE TABLE IF NOT EXISTS campaign_dnc (
    tenant_id  BIGINT NOT NULL,
    phone      TEXT    NOT NULL,
    reason     TEXT    NOT NULL DEFAULT '',
    expires_at BIGINT,
    created_at BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, phone)
);
