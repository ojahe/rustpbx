ALTER TABLE billing_cdr
    ADD COLUMN source TEXT NOT NULL DEFAULT 'campaign';

CREATE INDEX IF NOT EXISTS idx_billing_cdr_source
    ON billing_cdr (tenant_id, source, created_at);
