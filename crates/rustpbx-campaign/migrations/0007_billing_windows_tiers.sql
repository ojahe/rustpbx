ALTER TABLE billing_rate_rule
    ADD COLUMN timezone_offset_minutes BIGINT NOT NULL DEFAULT 0;
ALTER TABLE billing_rate_rule
    ADD COLUMN time_windows_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE billing_rate_rule
    ADD COLUMN tiers_json TEXT NOT NULL DEFAULT '[]';
