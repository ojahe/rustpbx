CREATE TABLE IF NOT EXISTS campaign_script (
    tenant_id   BIGINT NOT NULL,
    id          TEXT    NOT NULL,
    name        TEXT    NOT NULL,
    description TEXT    NOT NULL DEFAULT '',
    status      TEXT    NOT NULL,
    created_at  BIGINT NOT NULL,
    updated_at  BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, id)
);

CREATE TABLE IF NOT EXISTS campaign_script_version (
    tenant_id         BIGINT NOT NULL,
    id                TEXT    NOT NULL,
    script_id         TEXT    NOT NULL,
    version           BIGINT NOT NULL,
    source_tenant_id  BIGINT,
    source_version_id TEXT,
    content_json      TEXT    NOT NULL,
    created_at        BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, script_id, version),
    FOREIGN KEY (tenant_id, script_id) REFERENCES campaign_script (tenant_id, id)
);

CREATE TABLE IF NOT EXISTS campaign_flow (
    tenant_id   BIGINT NOT NULL,
    id          TEXT    NOT NULL,
    name        TEXT    NOT NULL,
    description TEXT    NOT NULL DEFAULT '',
    status      TEXT    NOT NULL,
    created_at  BIGINT NOT NULL,
    updated_at  BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, id)
);

CREATE TABLE IF NOT EXISTS campaign_flow_version (
    tenant_id         BIGINT NOT NULL,
    id                TEXT    NOT NULL,
    flow_id           TEXT    NOT NULL,
    version           BIGINT NOT NULL,
    source_tenant_id  BIGINT,
    source_version_id TEXT,
    content_json      TEXT    NOT NULL,
    created_at        BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, flow_id, version),
    FOREIGN KEY (tenant_id, flow_id) REFERENCES campaign_flow (tenant_id, id)
);

CREATE TABLE IF NOT EXISTS campaign (
    tenant_id         BIGINT NOT NULL,
    id                TEXT    NOT NULL,
    name              TEXT    NOT NULL,
    script_version_id TEXT    NOT NULL,
    flow_version_id   TEXT,
    status            TEXT    NOT NULL,
    caller_id         TEXT,
    trunk             TEXT,
    ring_timeout_secs BIGINT NOT NULL DEFAULT 30,
    max_concurrent    BIGINT NOT NULL DEFAULT 1,
    start_at          BIGINT,
    ended_at          BIGINT,
    created_at        BIGINT NOT NULL,
    updated_at        BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, id)
);

CREATE TABLE IF NOT EXISTS campaign_target (
    tenant_id    BIGINT NOT NULL,
    id           TEXT    NOT NULL,
    campaign_id  TEXT    NOT NULL,
    phone        TEXT    NOT NULL,
    display_name TEXT    NOT NULL DEFAULT '',
    vars_json    TEXT    NOT NULL DEFAULT '{}',
    status       TEXT    NOT NULL,
    attempts     BIGINT NOT NULL DEFAULT 0,
    last_error   TEXT,
    created_at   BIGINT NOT NULL,
    updated_at   BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, campaign_id, phone)
);

CREATE TABLE IF NOT EXISTS campaign_call (
    tenant_id       BIGINT NOT NULL,
    id              TEXT    NOT NULL,
    campaign_id     TEXT    NOT NULL,
    target_id       TEXT    NOT NULL,
    rustpbx_call_id TEXT,
    session_id      TEXT,
    status          TEXT    NOT NULL,
    caller_id       TEXT,
    callee          TEXT,
    answered_at     BIGINT,
    ended_at        BIGINT,
    failure_reason  TEXT,
    created_at      BIGINT NOT NULL,
    updated_at      BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, id)
);

CREATE TABLE IF NOT EXISTS campaign_call_event (
    tenant_id        BIGINT NOT NULL,
    -- Generated from Uuid::as_u128() as i64 (64-bit). Must be BIGINT on
    -- PostgreSQL (BIGINT is int4 there and would overflow); SQLite treats
    -- BIGINT as a 64-bit BIGINT, so this stays portable.
    id               BIGINT  NOT NULL PRIMARY KEY,
    campaign_call_id TEXT    NOT NULL,
    seq              BIGINT NOT NULL,
    event_type       TEXT    NOT NULL,
    payload_json     TEXT    NOT NULL,
    created_at       BIGINT NOT NULL,
    UNIQUE (tenant_id, campaign_call_id, seq)
);

CREATE TABLE IF NOT EXISTS campaign_webhook_event (
    tenant_id    BIGINT NOT NULL,
    id           TEXT    NOT NULL,
    call_id      TEXT    NOT NULL,
    event_type   TEXT    NOT NULL,
    external_id  TEXT    NOT NULL,
    payload_json TEXT    NOT NULL DEFAULT '{}',
    created_at   BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, call_id, event_type, external_id)
);
