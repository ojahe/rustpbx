# 插件、控制台与管理

> 译者注：代码和配置示例原样保留。原文将 AMI 描述为 Asterisk Manager Interface/TCP 事件流；此前核对本项目当前 AMI 实现为 HTTP 管理接口。此处保留原文并单独指出差异，避免把翻译当作实现保证。

## 管理控制台

内置 Web 管理界面。

控制台允许管理员监控系统健康状况和管理核心平台设置，无需手工编辑 TOML 文件。主要管理功能包括：

- **平台**：日志、外部 IP 和 RTP 端口范围。
- **代理设置**：Realm、用户认证后端、Locator Webhook 和 HTTP Router，并提供内置测试工具。
- **存储**：媒体录音路径和 S3 存储桶集成。
- **安全**：ACL 规则管理。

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

# 可选：启动时自动创建超级管理员（仅当用户名/邮箱不存在时创建，不覆盖已有账号；
# 密码支持 env:/file: 密钥引用；生产环境请删除或改用密钥引用）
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

### 数据库控制面 API token（生产推荐）

控制面身份（租户、API token、审计）持久化在主 `database_url` 指向的数据库中（SQLite/PostgreSQL 均可，自动幂等建 `control_*` 表），不依赖配置文件中长期保存明文 token。启动引导：

```toml
[console]
# 必填：生产环境设置高强度随机值；未设置时启动随机生成，重启后旧会话失效
session_secret = "replace-with-a-long-random-secret"

# 可选：静态 token（明文保存在配置中，生产优先改用下方数据库 token）
# [[console.api_tokens]]
# token = "..."
# scopes = ["sipflow:read"]

# 数据库控制面引导 token：仅首次启动写入哈希；已存在/已吊销记录不会被覆盖
[[console.control_bootstrap_tokens]]
token = "replace-with-a-long-random-bootstrap-secret"
tenant_id = 1
tenant_name = "Platform"          # 可选：非平台租户首次创建时的显示名
name = "platform-admin"
scopes = ["tenant:read", "tenant:write", "token:read", "token:write", "audit:read"]
# expires_at = 1798761600000     # 可选：Unix 毫秒时间戳，须在未来
```

引导约束：token 不能为空或带首尾空白、同一配置内不能重复、不能与 `console.api_tokens` 重复；`scopes` 必须是已知 scope；任一校验失败启动即失败。token 只存 SHA-256 + 前缀/后四位，签发响应仅返回一次明文并带 `Cache-Control: no-store`；审计和日志不记录明文或 hash。

管理接口（`Authorization: Bearer <token>`，仅数据库 token 可访问；静态 token / 控制台会话不能调用）：

| 接口 | 所需 scope / 约束 |
|---|---|
| `GET /api/control/me` | 任意有效数据库 token；返回 `tenant_id`、token 名与 scopes |
| `GET /api/control/tenants` | 平台租户 + `tenant:read` |
| `POST /api/control/tenants` | 平台租户 + `tenant:write`；创建租户与审计同事务 |
| `PATCH /api/control/tenants/{id}` | 平台租户 + `tenant:write`；启用/禁用/改名与审计同事务；平台租户 1 不可禁用 |
| `GET /api/control/tenants/{id}/tokens` | `token:read`；跨租户操作额外要求平台租户 + `tenant:read` |
| `POST /api/control/tenants/{id}/tokens` | `token:write`；跨租户额外要求平台租户 + `tenant:read`；**只能签发调用方自身持有的 scope 子集**；创建与审计同事务 |
| `DELETE /api/control/tenants/{id}/tokens/{token_id}` | `token:write`；跨租户额外要求平台租户 + `tenant:read`；吊销与审计同事务 |
| `GET /api/control/audit?limit&before_id&tenant_id` | `audit:read`；默认查本租户；跨租户查询要求平台租户 + `tenant:read` |

已知 scope 包括控制面 `tenant:read/write`、`token:read/write`、`audit:read`、`campaign:*`、`flow:*`、`billing:*`，以及主控制台权限同名 scope：`extensions:read/write/delete`、`trunks:read/write`、`routes:write`、`departments:read/write`、`users:manage`、`system:read/write`、`cdr:read/write/delete`、`call_records:reveal_phone`、`callcontrol:read/command`、`sipflow:read`、`reports:read`、`ami:access`、`cc_reports:read`。数据库 token 认证后按这些 scope 映射到 console RBAC 权限；未授予的权限返回 403。所有数据库 token 发起的非 GET 请求都会写 `control_audit_log`（管理写操作与业务同事务只记一条，失败请求由中间件补记状态码）。

生产部署清单：
- 替换所有示例 token 和 `session_secret`，限制配置文件权限；不要把真实 token 写入日志或审计。
- 对外暴露前启用 HTTPS（`https_addr` + 证书，或可信反向代理并确认 `trust_forward_headers` 仅由代理覆盖）。
- 使用 PostgreSQL 作为生产库并纳入备份（控制面表与其他业务表同一实例）；SQLite 仅适合单机/小规模，注意文件权限与 WAL 备份。
- 以最小权限签发 token 并设置 `expires_at`，定期轮换/吊销；平台引导 token 仅用于首次签发与应急。
- 生产环境避免使用无 scope 的 `console.api_tokens`（等价于超级权限静态密钥）。

## AMI（Asterisk Manager Interface）

用于兼容旧系统集成的 TCP 事件流。

```toml
[ami]
# IP whitelist
allows = ["127.0.0.1", "10.0.1.10"]
```

## 通用存储（`[storage]`）

由多个插件（转写、批发业务导出等）用于存储 Blob 数据。它与通话录音存储不同。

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

## Archive 插件

自动归档旧数据。

```toml
[archive]
enabled = true
archive_time = "03:00:00"
retention_days = 90
```

## Wholesale 插件

在代理配置中启用该插件。

```toml
[proxy]
addons = ["wholesale"]
```

## 数据保留（`[retention]`）

统一按数据类型清理历史数据。所有天数上限可选，省略或设为 `0` 表示该类型永久保留；
`[retention]` 整节省略时所有类型均永久保留。

```toml
[retention]
cdr_days = 365          # 无合规策略租户的 CDR 默认保留天数
recording_days = 90     # [recording].path 下本地音视频录音
transcript_days = 30    # *.transcript.json 转写侧车文件
summary_days = 30       # *.summary.json 摘要侧车文件
voicemail_days = 180    # [recording].path 下 *voicemail* 留言录音
sweep_interval_secs = 3600  # 扫描周期（默认 3600；0 关闭后台清理）
```

- **CDR 优先级**：租户在 `rustpbx_compliance_policies` 中的 `retention_days` 优先于
  `cdr_days`；`retention_days = 0` 表示该租户永久保留，法律保留（`legal_hold = true`）
  始终最高优先级。`cdr_days` 仅作用于没有合规策略行的租户。
- **本地文件清扫**：按文件名分类（`*.transcript.json`、`*.summary.json`、含
  `voicemail` 的音视频、其余音视频录音），按文件修改时间早于截止时间删除；存在同目录
  `.upload_failed.<文件名>` 标记（等待重试上传）的文件不会删除。
- **法律保留保护文件**：被法律保留租户 CDR 引用（`recording_url` 或文件名包含
  `call_id`）的本地文件在清扫时跳过。
- 校验：设置了任一天数上限但 `sweep_interval_secs = 0` 时启动/重载预检失败并给出
  字段级错误；负数在配置解析阶段即报错。
- 实现：`src/retention.rs`（`sweep_retention`、`spawn_retention_worker`），启动时在
  `src/app.rs` 挂载后台 worker；合规 CDR 清理（`src/compliance.rs`）继续每小时运行。

## 集群配置

用于高可用的多节点集群。每个节点都列出**所有**节点（包括自身；自身解析会将本地监听地址与此列表匹配）。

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

会话注册表用于回答“通话 X 属于哪个节点”。每个会话创建时注册所属节点（挂断时通过 RAII 注销）；Console 和 CC 的 REST 通话命令查询注册表，将控制请求转发给承载会话的节点，回退方式是向所有对等节点广播。`GET {ami_path}/cluster/session_owner/{call_id}` 用于解析通话所属节点（commerce 构建）。

### 通话快照（跨节点故障切换阶段 A/B/C）

每个节点每 `dialog_snapshot_interval_secs` 秒把本机活动通话快照写入共享存储（后端跟随 `session_registry_backend`：Redis/Valkey 用 `{session_registry_redis_prefix}dialog_snapshot:{call_id}` 键，DB 用 `cluster_dialog_snapshots` 表），内容包括归属节点、主被叫/方向/状态、A/B 腿 Dialog 标识（Call-ID/from-tag/to-tag）、用于 re-INVITE 恢复的已确认 Dialog 状态（`recovery`）与协商媒体流（地址/端口/传输/编码/SRTP 标志，不落原始 SDP）。快照 TTL 由 `dialog_snapshot_ttl_secs` 控制，节点停止发布后自动过期并可被存活节点 `sweep_expired` 清理（保留 300s 接管宽限期由接管 watcher 先行处理）；本机快照在通话结束后由发布任务删除。`GET {ami_path}/cluster/dialog_snapshots[?node=&include_expired=true]` 与 `GET {ami_path}/cluster/dialog_snapshots/{call_id}` 查询快照和计数指标（commerce 构建）。

`dialog_takeover_enabled = true`（默认）时每个节点运行接管 watcher（周期 `dialog_takeover_interval_secs`，单次尝试上限 `dialog_takeover_timeout_secs`）：对崩溃节点（快照已过期且不在会话注册表 live 集合）或排空节点释放（`handover_requested`）的通话，在本节点恢复双腿 Dialog、分配新媒体腿并发起媒体重锚定 re-INVITE，成功后桥接媒体并接管；仅尝试媒体经中继（`media_path = "anchored"`）的 2 腿通话，其余拓扑、对端拒绝或超时的通话以 `node_lost` 挂断原因写 CDR（SIP 503 + `takeover_*` 元数据）并删除共享快照。边界与演练结果见 `docs/cluster-multi-node_zh.md`。

## 商业许可证

将商业插件映射到命名许可证密钥。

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

## RWI（实时 WebSocket 接口）

RWI 子系统提供基于 WebSocket 的 JSON 通话控制。只要存在 `[rwi]` 节就会启用 RWI。完整协议参考见 [RWI 协议](../rwi_zh.md)。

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

## RWI Webhook（`[rwi_webhook]`）

用于 RWI 实时事件（通话开始、通话结束、媒体录制等）的顶层 Webhook。结构与 `[proxy.locator_webhook]` 相同。

```toml
[rwi_webhook]
url = "https://events.example.com/rwi"
events = ["call.started", "call.ended", "media.recorded"]
headers = { "Authorization" = "Bearer token123" }
timeout_ms = 5000
```
