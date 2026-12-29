CREATE TABLE IF NOT EXISTS billing_webhook_subscription (
    tenant_id         BIGINT  NOT NULL,
    id                TEXT    NOT NULL,
    url               TEXT    NOT NULL,
    secret            TEXT    NOT NULL,
    event_types_json  TEXT    NOT NULL DEFAULT '["cdr.frozen"]',
    active            BIGINT  NOT NULL DEFAULT 1,
    created_at        BIGINT  NOT NULL,
    updated_at        BIGINT  NOT NULL,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, url)
);

CREATE TABLE IF NOT EXISTS billing_webhook_delivery (
    tenant_id        BIGINT NOT NULL,
    id               TEXT   NOT NULL,
    outbox_id        TEXT   NOT NULL,
    subscription_id  TEXT   NOT NULL,
    url              TEXT   NOT NULL,
    payload_json     TEXT   NOT NULL,
    signature        TEXT   NOT NULL,
    event_type       TEXT   NOT NULL,
    status           TEXT   NOT NULL,
    attempts         BIGINT NOT NULL DEFAULT 0,
    next_attempt_at  BIGINT NOT NULL,
    last_error       TEXT,
    created_at       BIGINT NOT NULL,
    updated_at       BIGINT NOT NULL,
    delivered_at     BIGINT,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, outbox_id, subscription_id)
);

CREATE INDEX IF NOT EXISTS idx_billing_webhook_delivery_due
    ON billing_webhook_delivery (status, next_attempt_at);
