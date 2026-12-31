# 生产密钥注入、启动校验与轮换指南

本文对应开源集成计划 G-23 的生产部署收口：配置密钥不再以明文写在 `config.toml`
里，而是通过 `env:` / `file:` / `vault:` / `kms:` 引用注入；启动时对弱密钥/占位符/不安全开关给出告警。
`vault:`（Vault KV v1/v2）与 `kms:`（通用 HTTP 解密适配器）是进程内直连的远程提供者，
不依赖云厂商 SDK；云 KMS 由部署方提供一个符合 wire contract 的轻量 HTTP 适配器即可接入（见 §4）。

## 1. 密钥引用语法

配置中所有带密钥语义的字段都支持以下写法（实现见 `src/config/secrets.rs`）：

| 写法 | 含义 |
| --- | --- |
| `env:VAR_NAME` | 从进程环境变量读取。变量未设置或值为空白 → 配置加载直接失败（fail fast）。 |
| `file:/absolute/path` | 从文件读取，去掉末尾换行（`\r`/`\n`）。文件不可读或为空 → 配置加载直接失败。 |
| `vault:<mount>/<path>#<field>` | 从 HashiCorp Vault KV 读取一个字段（见 §4.1）。地址/token 来自 `VAULT_ADDR`/`VAULT_TOKEN`（或 `RUSTPBX_VAULT_*`）。 |
| `kms:<reference>` | 调用通用 HTTP 解密适配器 `RUSTPBX_KMS_ENDPOINT` 解密引用并取回明文（见 §4.2）。 |
| `literal:...` | 强制按字面值使用（用于值本身恰好以 `env:` / `file:` / `vault:` / `kms:` 开头的场景）。 |
| 其他值 | 保持原样作为字面值（向后兼容旧配置）。 |

支持引用的字段（`Config::load` / `Config::load_async` 反序列化后统一解析）：

- `database_url`
- `console.session_secret`
- `console.api_tokens[].token`
- `console.control_bootstrap_tokens[].token`
- `console.oidc_providers[].client_secret`
- `ai.llm_providers[].api_key`、`ai.stt_providers[].api_key`、`ai.tts_providers[].api_key`
  以及 `ai.tts_providers[].extra_params.api_key`
- `ice_servers[].secrete`、`ice_servers[].credential`
- `realtime[].api_key`
- `proxy.trunks.<name>.password`
- `rwi.tokens[].token`
- `mail.password`

解析发生在 `[cipher.http]` 解密之后、`validate_proxy_security_sections` 之前；解析失败
会让 `Config::load` / `Config::load_async` 返回错误，进程不会带着空密钥启动。

## 2. 生产配置样例

```toml
database_url = "env:RUSTPBX_DATABASE_URL"
# 或者由 KMS/Vault agent 落盘：
# database_url = "file:/run/secrets/rustpbx_database_url"

[console]
session_secret = "env:RUSTPBX_CONSOLE_SESSION_SECRET"
secure_cookie = true
expose_reset_link_dev = false

[ai]
default_llm = "llm-cloud"

[[ai.llm_providers]]
name = "llm-cloud"
kind = "openai_compatible"
base_url = "https://api.openai.com/v1"
api_key = "env:RUSTPBX_LLM_API_KEY"
model = "gpt-4o-mini"

[proxy.trunks.carrier]
dest = "sip:carrier.example.com"
register_enabled = true
username = "pbx01"
password = "file:/run/secrets/sip_carrier_password"
```

`config.toml.example` 顶部与 `[ai]` 段落也带有对应注释；启动/检查命令：

```bash
# 校验监听端口 + 打印生产加固告警（warning 不会阻止启动）
rustpbx --conf /etc/rustpbx/config.toml check-config
```

## 3. 启动期告警（`src/preflight.rs::production_config_warnings`）

`check-config` 会把告警打印到 stderr；正常启动时在日志初始化后以
`WARN configuration warning: ...` 输出（不阻止启动，避免误伤 dev/测试配置）。检查项：

- `console.session_secret`：为空、占位符或长度 < 24；
- `console.bootstrap_admin_password`：为空、常见弱口令（如 `admin123456`）或长度 < 12；
- `proxy.user_backends[].users[].password`：memory 后端明文 SIP 用户口令为空、常见弱口令（如 `123456`）或长度 < 8；
- `console.api_tokens[].token` / `console.control_bootstrap_tokens[].token` / `rwi.tokens[].token`：空、占位符或 < 16 字符；
- 已启用 OIDC provider 的 `client_secret` 为空、占位符或 < 16 字符；
- `console.expose_reset_link_dev = true`（开发专用重置链接暴露开关）；
- `http_addr` 为非 loopback 且未配置 `https_addr`、同时 `console.secure_cookie = false`；
- AI provider `api_key`、`realtime[].api_key`、TURN `secrete` / `credential` 为空、占位符或过短；
- trunk `password` / `mail.password` 为空或占位符。

占位符识别（`looks_like_placeholder_secret`）覆盖：空串、`please_change_me`、
`replace-with`、`change-me`、`changeme`、`your-secret`、`example-secret`、`placeholder`、
`todo` 等常见模板残留。

## 4. KMS / Vault 接入方式

三种方式按环境选择；进程内直连与外部注入可以混用（同一个配置文件里不同字段用不同前缀）。

### 4.1 内置 Vault KV 提供者（`vault:` 引用）

```toml
[console]
session_secret = "vault:secret/rustpbx#session_secret"
[proxy.trunks.carrier]
password = "vault:secret/rustpbx#carrier_password"
```

- 语法：`vault:<mount>/<path>#<field>`，`path` 可含 `/`，`field` 仅 `[A-Za-z0-9_.-]`。
- 请求：`GET {VAULT_ADDR}/v1/{mount}/data/{path}`，请求头 `X-Vault-Token: <token>`。
  响应同时接受 KV v2（`data.data.<field>`）与扁平（`data.<field>`）两种结构；字段值为空串、
  缺失或非字符串都视为解析失败。
- 环境变量：`VAULT_ADDR`（或 `RUSTPBX_VAULT_ADDR`）、`VAULT_TOKEN`（或 `RUSTPBX_VAULT_TOKEN`），
  可选 `VAULT_TIMEOUT_MS`（默认 2000ms）。缺少地址或 token 时，只有配置里实际出现 `vault:`
  引用才会报错；出现即 fail fast。
- 错误信息只含提供者名、HTTP 状态码/通用原因（`request timed out`、`connection failed`）、
  字段名，不含 token 或明文；`VaultKvProvider` 故意不实现 `Debug`。
- 验证：本地 HTTP mock 单测覆盖成功/KV v1/缺字段/403/缺环境变量/超时/不泄露 token。
  真实 Vault dev 联调：`scripts/run_vault_dev_integration.sh` 启动 `hashicorp/vault:1.18`
  （Vault v1.18.5）`vault server -dev` 容器（端口 18200，`VAULT_DEV_ROOT_TOKEN_ID=root`），
  通过 `docker exec … vault kv put secret/rustpbx trunk_password=… session_secret=…` 写入
  KV v2，再运行 `config::secrets::tests::real_vault_dev_resolves_secret_through_config`
  （`#[ignore]`，读 `VAULT_ADDR`/`VAULT_TOKEN`）：`resolve_secret` 与 `resolve_config_secrets`
  解析成功、缺字段报 `secret field ... not found`、错误 token 返回 `HTTP 403` 且不泄露 token。
  2026-12-27 本机 Docker 实跑通过（`1 passed; 0 failed`，脚本 EXIT=0）。

### 4.2 内置通用 HTTP KMS 适配器（`kms:` 引用）

不链接任何云厂商 SDK，把解密委托给一个符合约定的 HTTP 适配器（可由部署方用 AWS KMS /
GCP KMS / Azure Key Vault / Vault Transit 封一层薄服务）：

- 配置：`api_key = "kms:prod/llm-api-key"`（`kms:` 后为非空引用串，原样透传给适配器）。
- 环境变量：`RUSTPBX_KMS_ENDPOINT`（必填，`http://` 或 `https://`）、`RUSTPBX_KMS_TOKEN`
  （可选，作为 `Authorization: Bearer <token>` 发送）、`RUSTPBX_KMS_TIMEOUT_MS`（默认 2000ms）。
- Wire contract：
  - 请求：`POST <endpoint>`，`Content-Type: application/json`，body `{"op":"decrypt","ref":"<reference>"}`；
  - 成功：`200` 且 body `{"value":"<plaintext>"}`（`value` 必须是非空字符串）；
  - 其他状态码 / 非法 JSON / 超时 / 连接失败 → 配置加载失败，错误信息不含响应体或 token。
- 真实云 KMS 联调需要部署方自建适配器与凭据，仓库内以本地 HTTP mock 单测验证 wire contract。

### 4.3 外部注入（无进程内网络依赖时）

1. **文件注入**：云 KMS / HashiCorp Vault Agent / Kubernetes Secrets Store CSI
   driver 把密钥写到 `/run/secrets/<name>`（tmpfs、权限 0400、属主为 rustpbx 运行用户），
   配置里写 `file:/run/secrets/<name>`。轮换时只需 agent 重写文件，重启或热加载配置后生效。
2. **环境变量注入**：systemd `EnvironmentFile=/etc/rustpbx/rustpbx.env`（权限 0600）或容器
   secret env，配置里写 `env:VAR_NAME`。注意环境变量可能出现在 `/proc/<pid>/environ`，权限
   面不如文件注入。

解析过程中远程引用按原始引用字符串在单次配置加载内去重缓存（多个字段写同一引用只请求一次）；
每次 `Config::load` / `load_async`（含重载）创建新的解析器并重新拉取，从而拿到轮换后的新值。
远程 HTTP 调用在独立 OS 线程上执行，`Config::load_async` 在 Tokio 运行时内调用解析也不会阻塞/panic。

`check-config` 在缺文件/缺环境变量/远程提供者不可用时返回非零退出码，可放进部署流水线的预检步骤。

## 5. 轮换流程

通用步骤：先在源（KMS/Vault/环境）生成新值 → 更新 secret 文件/环境 → 滚动重启或触发热
加载 → 验证后吊销旧值。`vault:`/`kms:` 引用与 `file:`/`env:` 一样在每次配置加载时重新解析，
源端轮换后触发重载或重启即可生效（无跨轮换的进程内持久缓存）。各字段差异：

| 字段 | 生效方式 | 轮换注意 |
| --- | --- | --- |
| `console.session_secret` | 重启（加载期解析） | 用作 console 会话及 passkey/federation 签名的密钥材料（`Sha256(session_secret)`），轮换会立即使现有 console 登录会话/签名状态失效，需安排维护窗口。 |
| `console.control_bootstrap_tokens[].token` | 重启（仅首次 seed） | 只在数据库中不存在该 token 哈希时写入，**不会覆盖已存在记录**；移除配置项也不会吊销。正式轮换走控制面 API：`/api/control/tenants/{id}/tokens`（此处以 OpenAPI 为准，令牌哈希写入 `control_api_token`）。 |
| `console.api_tokens[].token` | 重启 | 静态 API token 列表；吊销/替换后重启生效，确认调用方已切换。 |
| `proxy.trunks.<name>.password` | 配置重载/重启 | 通过 AMI/console 重载配置触发 `TrunkRegistrar::reconcile`，密码变化会重启该 trunk 的 REGISTER 任务（先发 Expires: 0 再重新注册）。轮换前确认对端允许新旧密码并存或安排短窗。 |
| `ai.*.api_key`、`realtime[].api_key` | 重启 | 新请求使用新 key；确认旧 key 在供应商侧仍有短宽限期再吊销。 |
| `ice_servers[].secrete` / `.credential` | 重启 | TURN REST 共享密钥需与 coturn/miuturn 同步替换；见 `docs/webrtc-coturn-deployment_zh.md`。 |
| `rwi.tokens[].token` | 重启 | 客户端同步更新 token；旧 token 立即失效。 |
| `database_url` | 重启 | 先在数据库侧创建/轮换账号密码，再更新 secret 并分批重启（多节点逐台滚动，避免全部中断连接）。 |
| `mail.password` | 重启 | 更新 SMTP 应用专用密码或 OAuth 凭据后重启。 |

## 6. 备份 / 升级演练清单

- **备份**：PostgreSQL 使用 `pg_dump -Fc`（或云快照）+ 定期演练 `pg_restore` 到临时库；
  SQLite 在停写或执行 `PRAGMA wal_checkpoint(TRUNCATE)` 后拷贝文件（含 `-wal`/`-shm`）。
  录制文件、`sipflow` 归档按存储后端分别做生命周期备份。
  可重复演练脚本：`scripts/backup_restore_drill.sh`（临时 PG + 真实 `rustpbx` 容器完成
  `pg_dump -Fc` → 删库 → `pg_restore` → 冷启动 → 数据/写入/迁移断言）；2026-12-28 实跑
  12/12 断言 PASS（报告 `E:\rustpbx-build\backup-work\run3\report.json`），流程与边界见
  `docs/backup-restore_zh.md`。
- **TLS 演练**：`scripts/tls_drill.sh` 覆盖 HTTPS 健康检查/证书链校验/Secure Cookie/Console
  API、SIP over TLS 与 WSS Digest 注册，配置与状态见 `docs/tls-deployment_zh.md`。
- **升级前**：用新版本执行 `rustpbx --conf ... check-config`；确认 `[cipher]`/DB 迁移脚本
  和密钥引用可解析；保留旧二进制与配置一份用于回滚。
- **滚动升级**：参考 `docs/rolling-handover.md`（进程内新旧并行交接 + 排空）；容器环境可用
  `scripts/rolling_container_smoke.sh` 与 `tests/rolling_handover.rs` 做演练验证。
- **升级后**：检查 `/health`、`/metrics`、trunk 注册状态（含新增的 `drift` 字段）与 CDR 写入；
  确认 `configuration warning` 日志中没有新增告警。

## 7. 剩余项（诚实记录）

- 进程内已内置 `vault:`（Vault KV）与 `kms:`（通用 HTTP 解密适配器），不引入云厂商 SDK；
  各云厂商 KMS 的专用适配器/真实云账号联调未做（仓库内以本地 HTTP mock 单测覆盖 wire contract、
  缓存/重载、超时、非 2xx、错误信息不泄露明文/token；Vault 路径另已用 `hashicorp/vault:1.18`
  dev server 实跑 `scripts/run_vault_dev_integration.sh` 验证 KV v2 解析与错误处理）。
  如需直连某云 KMS，只需实现 `SecretProvider` 或部署 §4.2 适配器，无需改动各配置结构体。
- 真实生产测试环境的责任人（owner）与端口规划信息属于运营事项，不在代码内收口。
