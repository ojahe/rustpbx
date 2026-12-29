# Addons, Console & Admin

## Admin Console
Built-in web management interface. 

The console allows administrators to monitor system health and manage core platform settings without editing TOML files manually. Key management features include:
- **Platform**: Logging, External IP, and RTP port ranges.
- **Proxy Settings**: Realms, User Authentication Backends, Locator Webhooks, and HTTP Routers with built-in testing tools.
- **Storage**: Media recording paths and S3 bucket integrations.
- **Security**: ACL rule management.

```toml
[console]
base_path = "/console"
# API prefix for REST endpoints (default: "/api")
api_prefix = "/api"
# Static files HTTP path prefix (default: "/static")
static_path = "/static"
session_secret = "change-me-random-string-must-be-long"

# Allow first user to create account?
allow_registration = false

# Cookie security
secure_cookie = false # Set true behind HTTPS proxy

# Optional: create a console super user at startup when no account with that
# username/email exists yet (existing accounts are never overwritten). The
# password accepts env:/file: secret references. Remove for production or use
# a secret reference.
# bootstrap_admin_username = "admin"
# bootstrap_admin_password = "change-me"
# bootstrap_admin_email = "admin@localhost"

# Default locale and available locales (i18n)
# locale_default = "en"
# [console.locales]
# en = { label = "English", flag = "🇬🇧" }
# zh = { label = "中文", flag = "🇨🇳" }

# API tokens for programmatic access to console REST APIs
# [[console.api_tokens]]
# token = "api-token-here"
# scopes = ["read", "write"]
# description = "Monitoring script token"

# Optional: override CDN URLs for frontend JS libraries.
# Configuring these to local paths or a nearby CDN mirror can significantly
# speed up page load / first-render time in restricted-network environments.
#
# Default values (loaded from public CDNs when not set):
#   alpine_js   = "https://cdnjs.cloudflare.com/ajax/libs/alpinejs/3.15.0/cdn.min.js"
#   tailwind_js = "https://cdnjs.cloudflare.com/ajax/libs/tailwindcss-browser/4.1.13/index.global.min.js"
#   chart_js    = "https://cdnjs.cloudflare.com/ajax/libs/Chart.js/4.5.0/chart.umd.min.js"
#   jssip_js    = "//jssip.net/download/releases/jssip-3.10.0.js"
#
# alpine_js   = "/static/js/alpine.min.js"
# tailwind_js = "/static/js/tailwind.min.js"
# chart_js    = "/static/js/chart.umd.min.js"
# jssip_js    = "/static/js/jssip.min.js"
```

### Database-backed control-plane API tokens (production)

Control-plane identity (tenants, API tokens, audit log) is persisted in the
main `database_url` database (SQLite or PostgreSQL; `control_*` tables are
created idempotently on startup). Bootstrap configuration:

```toml
[console]
# Required in production: strong random value. If omitted, a random secret is
# generated at startup and existing sessions become invalid on restart.
session_secret = "replace-with-a-long-random-secret"

[[console.control_bootstrap_tokens]]
token = "replace-with-a-long-random-bootstrap-secret"
tenant_id = 1
tenant_name = "Platform"          # optional display name on first tenant creation
name = "platform-admin"
scopes = ["tenant:read", "tenant:write", "token:read", "token:write", "audit:read"]
# expires_at = 1798761600000     # optional Unix milliseconds in the future
```

Bootstrap entries are hashed (SHA-256 + prefix/last4) on first seed and are
never overwritten, so revoking a bootstrap token survives restarts. Empty or
whitespace-padded tokens, duplicates (including against `console.api_tokens`),
unknown scopes and invalid tenant ids fail startup. Issued tokens are returned
in plaintext once with `Cache-Control: no-store`; audit/logs never contain the
plaintext or hash.

Admin API (`Authorization: Bearer <token>`, database tokens only):

| Endpoint | Required scope / constraints |
|---|---|
| `GET /api/control/me` | any valid database token |
| `GET /api/control/tenants` | platform tenant + `tenant:read` |
| `POST /api/control/tenants` | platform tenant + `tenant:write`; tenant + audit in one transaction |
| `PATCH /api/control/tenants/{id}` | platform tenant + `tenant:write`; platform tenant 1 cannot be disabled |
| `GET /api/control/tenants/{id}/tokens` | `token:read`; cross-tenant also platform + `tenant:read` |
| `POST /api/control/tenants/{id}/tokens` | `token:write`; cross-tenant also platform + `tenant:read`; callers may only mint scopes they hold; atomic audit |
| `DELETE /api/control/tenants/{id}/tokens/{token_id}` | `token:write`; cross-tenant also platform + `tenant:read`; atomic audit |
| `GET /api/control/audit` | `audit:read`; own tenant by default, platform + `tenant:read` for `tenant_id` override |

Console permission names are accepted as token scopes
(`extensions:read/write/delete`, `trunks:read/write`, `routes:write`,
`departments:read/write`, `users:manage`, `system:read/write`,
`cdr:read/write/delete`, `call_records:reveal_phone`,
`callcontrol:read/command`, `sipflow:read`, `reports:read`, `ami:access`,
`cc_reports:read`). Every non-GET request authenticated by a database token is
audited in `control_audit_log`; admin mutations write exactly one audit record
atomically with the business change, and failed requests are recorded by the
middleware with their status code.

Production checklist:
- Replace all placeholder tokens and `session_secret`; restrict config file permissions.
- Terminate TLS (`https_addr` or a trusted reverse proxy) before public exposure.
- Prefer PostgreSQL, include the `control_*` tables in backups, and use least-privilege short-lived tokens with rotation/revocation.
- Do not use unscoped `console.api_tokens` in production (equivalent to full superuser static keys).

## AMI (Asterisk Manager Interface)
TCP event stream for legacy integrations.

```toml
[ami]
# IP whitelist
allows = ["127.0.0.1", "10.0.1.10"]
```

## Generic Storage (`[storage]`)
Used by various addons (transcripts, wholesale exports, etc) to store blobs. Distinguishable from Call Recording storage.

```toml
# Local Storage
[storage]
type = "local"
path = "storage/blobs"

# S3 Storage
# [storage]
# type = "s3"
# vendor = "aws"
# bucket = "app-assets"
# region = "us-west-2"
# access_key = "..."
# secret_key = "..."
```

## Archive Addon
Auto-archives old data.

```toml
[archive]
enabled = true
archive_time = "03:00:00"
retention_days = 90
```

## Wholesale Addon
Enable the addon in the proxy configuration.

```toml
[proxy]
addons = ["wholesale"]
```

## Data Retention (`[retention]`)

Unified per-data-type cleanup. Every day limit is optional; omitting it or setting `0`
keeps that data type forever. Omitting the whole `[retention]` section keeps everything.

```toml
[retention]
cdr_days = 365          # default CDR retention for tenants without a compliance policy
recording_days = 90     # local audio/video recordings under [recording].path
transcript_days = 30    # *.transcript.json sidecar files
summary_days = 30       # *.summary.json sidecar files
voicemail_days = 180    # *voicemail* audio captures under [recording].path
sweep_interval_secs = 3600  # sweep cadence (default 3600; 0 disables the worker)
```

- **CDR precedence**: a tenant's `rustpbx_compliance_policies.retention_days` overrides
  `cdr_days`; `retention_days = 0` keeps that tenant's CDRs forever, and legal hold
  (`legal_hold = true`) always wins. `cdr_days` only applies to tenants without a policy row.
- **Local file sweep**: files are classified by name (`*.transcript.json`,
  `*.summary.json`, audio/video containing `voicemail`, other audio/video recordings) and
  deleted once older than the matching limit by modification time. Files with a sibling
  `.upload_failed.<name>` marker (pending upload retry) are never deleted.
- **Legal-hold file protection**: local files referenced by a legal-hold tenant's CDRs
  (`recording_url` or a file name containing the `call_id`) are skipped.
- **Validation**: setting any day limit with `sweep_interval_secs = 0` fails startup/reload
  preflight with a field error; negative values fail config parsing.
- **Implementation**: `src/retention.rs` (`sweep_retention`, `spawn_retention_worker`),
  spawned from `src/app.rs`; the hourly compliance CDR purge (`src/compliance.rs`) stays active.

## Cluster Configuration

Multi-node clustering for high availability. Each node lists **every**
node (including itself — self-resolution matches the local listener
against this list).

```toml
[cluster]
session_registry_backend = "db"   # "db" (default; shared PostgreSQL/MySQL),
                                   # "memory", "redis"/"valkey" (shared Redis/Valkey),
                                   # or "noop"/"disabled"
# Only for backend = "redis"/"valkey": plain RESP over TCP (rediss:// rejected;
# use a TLS-terminating proxy if needed).
# session_registry_redis_url = "redis://127.0.0.1:6379/0"
# session_registry_redis_prefix = "rustpbx:session:"
session_registry_ttl_secs = 3600      # crashed-node reclaim window
session_registry_heartbeat_secs = 30  # per-node batch refresh interval
dialog_snapshot_interval_secs = 10    # publish local call snapshots (0 disables)
dialog_snapshot_ttl_secs = 90         # snapshot expiry after last publish
dialog_takeover_enabled = true        # cross-node takeover watcher (Stages B/C)
dialog_takeover_interval_secs = 10    # watcher pass period
dialog_takeover_timeout_secs = 30     # bound for one takeover attempt

[[cluster.peers]]
addr = "10.0.0.1"
sip_port = 5060
ami_port = 8080

[[cluster.peers]]
addr = "10.0.0.2"
sip_port = 5060
ami_port = 8080
```

The session registry answers "which node owns call X". Every session
registers its owning node at birth (RAII unregister on hangup); console
and cc REST call commands consult it to forward control requests to the
node hosting the session, with a fan-out to all peers as the fallback.
`GET {ami_path}/cluster/session_owner/{call_id}` resolves a call's owner
(commerce builds).

### Dialog snapshots (failover Stages A/B/C)

Every node publishes snapshots of its active calls every
`dialog_snapshot_interval_secs` seconds into the shared store (backend
follows `session_registry_backend`: Redis/Valkey keys
`{session_registry_redis_prefix}dialog_snapshot:{call_id}`, DB table
`cluster_dialog_snapshots`). A snapshot holds ownership, call metadata,
leg dialog identities (Call-ID/from-tag/to-tag), the serialized confirmed
dialog state used for re-INVITE restoration and negotiated media streams
(address/port/transport/codecs/SRTP flag — never raw SDP). Snapshots
expire after `dialog_snapshot_ttl_secs` once publishing stops and are
swept by live nodes; local rows are removed when calls end.
`GET {ami_path}/cluster/dialog_snapshots[?node=&include_expired=true]`
and `GET {ami_path}/cluster/dialog_snapshots/{call_id}` expose snapshots
and counters (commerce builds).

When `dialog_takeover_enabled` is true, every node runs the takeover
watcher (`dialog_takeover_interval_secs`, per-attempt
`dialog_takeover_timeout_secs`). Eligible calls owned by a crashed node
(expired snapshot + node not in the session registry live set) or
released by a draining node (`handover_requested`) are restored on the
surviving node: both dialogs are restored, fresh media legs are allocated
and a media re-anchoring re-INVITE is sent on each leg. Only 2-leg calls
with relayed media (`media_path = "anchored"`) are attempted; other calls
or rejected/timed-out attempts are finalized with a CDR carrying hangup
reason `node_lost` (SIP 503 + `takeover_*` metadata) and their snapshot
is removed. See `docs/cluster-multi-node_zh.md` for boundaries.

## Commercial Licenses

Map commercial addons to named license keys.

```toml
[licenses]
[licenses.addons]
wholesale         = "enterprise"
voicemail         = "basic"
ivr_editor        = "enterprise"

[licenses.keys]
enterprise = "LICENSE-KEY-XXXX-XXXX-XXXX"
basic      = "LICENSE-KEY-YYYY-YYYY-YYYY"
```

## RWI (Real-time WebSocket Interface)

Configuration for the RWI subsystem, which provides JSON-over-WebSocket call
control. RWI is enabled whenever a `[rwi]` section is present. See
[RWI Protocol](../rwi.md) for the full protocol reference.

```toml
[rwi]
max_connections = 2000
max_calls_per_connection = 200
orphan_hold_secs = 30
originate_rate_limit = 10

# API tokens for RWI access
[[rwi.tokens]]
token = "my-static-token"
scopes = ["call", "session", "media", "record", "conference", "queue"]
```

## RWI Webhook (`[rwi_webhook]`)

Top-level webhook for RWI real-time events (call started, call ended, media recorded, etc.). Uses the same structure as `[proxy.locator_webhook]`.

```toml
[rwi_webhook]
url = "https://events.example.com/rwi"
events = ["call.started", "call.ended", "media.recorded"]
headers = { "Authorization" = "Bearer token123" }
timeout_ms = 5000
```
