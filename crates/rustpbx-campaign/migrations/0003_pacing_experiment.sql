ALTER TABLE campaign ADD COLUMN max_calls_per_minute BIGINT;
ALTER TABLE campaign ADD COLUMN contact_cooldown_secs BIGINT NOT NULL DEFAULT 0;
ALTER TABLE campaign ADD COLUMN variant_b_script_version_id TEXT;
ALTER TABLE campaign ADD COLUMN variant_b_flow_version_id TEXT;
ALTER TABLE campaign ADD COLUMN variant_b_weight BIGINT NOT NULL DEFAULT 0;
ALTER TABLE campaign ADD COLUMN retention_days BIGINT NOT NULL DEFAULT 0;

ALTER TABLE campaign_call ADD COLUMN arm TEXT NOT NULL DEFAULT 'a';
