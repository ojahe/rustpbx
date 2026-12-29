CREATE TABLE IF NOT EXISTS billing_rate_rule (
    tenant_id                BIGINT NOT NULL,
    id                       TEXT   NOT NULL,
    trunk                    TEXT   NOT NULL,
    called_prefix            TEXT   NOT NULL,
    rate_per_minute_micros   BIGINT NOT NULL,
    connection_fee_micros    BIGINT NOT NULL DEFAULT 0,
    billing_increment_secs   BIGINT NOT NULL DEFAULT 60,
    min_billable_secs        BIGINT NOT NULL DEFAULT 0,
    currency                 TEXT   NOT NULL DEFAULT 'CNY',
    created_at               BIGINT NOT NULL,
    updated_at               BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, trunk, called_prefix)
);

CREATE TABLE IF NOT EXISTS billing_quota (
    tenant_id    BIGINT NOT NULL PRIMARY KEY,
    limit_micros BIGINT NOT NULL,
    used_micros  BIGINT NOT NULL DEFAULT 0,
    currency     TEXT   NOT NULL DEFAULT 'CNY',
    updated_at   BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS billing_cdr (
    tenant_id                BIGINT NOT NULL,
    id                       TEXT   NOT NULL,
    campaign_id              TEXT   NOT NULL,
    campaign_call_id         TEXT   NOT NULL,
    rustpbx_call_id          TEXT,
    trunk                    TEXT   NOT NULL,
    called_number            TEXT   NOT NULL,
    started_at_ms            BIGINT NOT NULL,
    answered_at_ms           BIGINT NOT NULL,
    ended_at_ms              BIGINT NOT NULL,
    duration_secs            BIGINT NOT NULL,
    billable_secs            BIGINT NOT NULL,
    rate_rule_id             TEXT,
    rate_per_minute_micros   BIGINT NOT NULL,
    connection_fee_micros    BIGINT NOT NULL,
    amount_micros            BIGINT NOT NULL,
    currency                 TEXT   NOT NULL,
    status                   TEXT   NOT NULL,
    created_at               BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, campaign_call_id)
);

CREATE TABLE IF NOT EXISTS billing_webhook_outbox (
    tenant_id       BIGINT NOT NULL,
    id              TEXT   NOT NULL,
    event_type      TEXT   NOT NULL,
    aggregate_id    TEXT   NOT NULL,
    payload_json    TEXT   NOT NULL,
    signature       TEXT   NOT NULL,
    status          TEXT   NOT NULL,
    attempts        BIGINT NOT NULL DEFAULT 0,
    next_attempt_at BIGINT NOT NULL,
    last_error      TEXT,
    created_at      BIGINT NOT NULL,
    updated_at      BIGINT NOT NULL,
    delivered_at    BIGINT,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, event_type, aggregate_id)
);

CREATE INDEX IF NOT EXISTS idx_billing_cdr_campaign
    ON billing_cdr (tenant_id, campaign_id, created_at);
CREATE INDEX IF NOT EXISTS idx_billing_outbox_due
    ON billing_webhook_outbox (status, next_attempt_at);
