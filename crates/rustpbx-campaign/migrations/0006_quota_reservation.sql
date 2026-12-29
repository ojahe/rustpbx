ALTER TABLE billing_quota
    ADD COLUMN reserved_micros BIGINT NOT NULL DEFAULT 0;
