# RustPBX 系统架构

> 本文描述**当前仓库代码**的系统架构（模块边界、数据/信令/媒体流、扩展点与部署形态）。状态口径与缺口清单见 `docs/open-source-integration-plan_zh.md`；测试与门禁命令见 `docs/testing_zh.md`；打包与发布命令见 `docs/packaging-release_zh.md`。

## 1. 定位与核心原则

RustPBX 是一个用 Rust 实现的软件定义 PBX（SIP 服务器 + 媒体处理 + HTTP/WebSocket 控制面）：

- **SIP/RTP 内核在进程内**：SIP 信令基于 `rsipstack`，RTP/RTCP 与转码/混音基于 `rustrtc` + `audio-codec`，媒体处理抽象在 workspace crate `rustpbx-media`（不依赖 SIP）。
- **可编程控制面外置**：HTTP Router（webhook 选路）、RWI（WebSocket 通话控制）、AMI（HTTP 管理/查询）、Console（管理台）、Outbound API（外呼 SSE）。
- **核心 + 可选 Addon**：社区 addon 在本仓库 `src/addons/`（ACME、Archive、Transcript、Queue、Observability），商业 addon/发行版在独立仓库，通过 `Addon` trait 组合进同一个二进制。
- **可插拔基础设施**：数据库（SQLite/PostgreSQL/MySQL）、定位器（DB/HTTP/内存）、会话注册表（DB/内存/Redis-Valkey/Noop）、存储（本地/S3/HTTP）、AI Provider 目录等均通过配置切换。
- **单机优先、集群可选**：默认单进程；集群通过共享 DB/Redis 会话注册表、Cluster AMI、Locator、滚动交接（rolling handover）协作。
- **质量门禁内建**：`rustpbx-testkit`、场景门禁、性能基线、静态纪律检查（见 `docs/testing_zh.md`）。

## 2. 进程与启动流程

入口：`src/bin/rustpbx.rs` → `rustpbx::builder::main_with_addons(vec![])`（`src/builder/mod.rs`）。

启动顺序（简化）：

1. 安装 rustls crypto provider、sqlx any 驱动；`dotenvy` 加载 `.env`；`clap` 解析 CLI（`--conf`、`--skip-migrate`、`--super-username/--super-password`、子命令 `check-config` / `dump`）。
2. 加载配置：`Config::load_async(path)`（启动路径）或 `Config::load`（一次性 CLI）；解析密钥引用（`src/config/secrets.rs`：`env:VAR` / `file:/path` / `literal:`）；执行加固校验与 `preflight::production_config_warnings`（弱/占位符密钥、开发开关、明文 HTTP 下 `secure_cookie=false` 等只告警不阻断）。
3. `AppBuilder::run()`：初始化日志/滚动日志、数据库连接与迁移（`rustpbx_models::create_db`）、各类模块状态。
4. `SipServerBuilder::build()`（`src/proxy/server/builder.rs`）装配 SIP 代理：传输层监听（UDP/TCP/TLS/WS）、模块（auth/registrar/call/queue/…）、定位器、Trunk 注册器与漂移巡检、集群会话注册表与节点心跳、媒体引擎、Trunk 健康检查、CDR/录音管线、RWI 网关、开关注入的 Addon。
5. 组装 `AppState` 与 axum Router（`src/app.rs::create_router_with_access_log`），启动 HTTP/HTTPS 监听（以及可选滚动交接 public listener）。
6. 接收 SIGTERM/`POST {ami_path}/shutdown`：进入 drain（拒新呼/新注册、健康检查返回 500 + draining），等待活动通话结束后取消运行时 token。

CLI 子命令（`src/builder/cli.rs`）：

| 命令 | 说明 |
|---|---|
| `rustpbx --conf config.toml` | 启动服务（`--super-username`/`--super-password` 可先建/改管理员） |
| `rustpbx --conf config.toml check-config` | 校验配置并退出（含 preflight 告警输出） |
| `rustpbx --conf config.toml dump --database-url <url>` | 输出数据库 DDL |
| `rustpbx --skip-migrate ...` | 跳过启动迁移 |

## 3. 代码分层与 Workspace 结构

主 crate `rustpbx`（`src/`）职责：

| 路径 | 职责 |
|---|---|
| `src/builder/` | CLI、日志初始化、启动编排、优雅关闭 |
| `src/config/` | `Config` 模型、运行时加载/重载、密钥引用解析、配置测试 |
| `src/app.rs` | `AppState`、axum Router 组装、HTTP/HTTPS 服务运行 |
| `src/proxy/` | SIP 代理核心：`server/`（builder/inner/runtime）、`registrar`、`locator*`、`auth`、`routing/`、`acl`、`nat`、`trunk_*`、`cluster_*`、`presence`、`ws` 等 |
| `src/call/` | 通话领域逻辑：`sip`、`runtime/`（会话/会话注册表/会议/命令）、`app/`、`adapters/`、`policy`、`quality`、`stir_shaken`、`siprec`、限流（CPS/并发） |
| `src/callrecord/` | CDR 记录、存储、录音管线、SIPFlow 上传 |
| `src/handler/` | HTTP 路由：`ami.rs`（管理/查询/集群 API）、中间件、WebSocket（SIP over WS）、`/health`、`/iceservers` 等 |
| `src/rwi/` | Real-time WebSocket Interface（鉴权、网关、事件、processor、session、transfer、webhook） |
| `src/outbound/` | 外呼 API、调度器、事件流（SSE）、Webhook |
| `src/console/` | Web 管理台（模板/handler/middleware/i18n/租户），依赖 `console` feature |
| `src/api/` | Console 配套 REST API |
| `src/addons/` | Addon trait/registry 与社区 addon 实现 |
| `src/auth/` | 认证、SSO（`commerce` feature） |
| `src/telemetry.rs`, `src/metrics.rs`, `src/sip_telemetry.rs` | CDR 质量 hook 与 `/metrics` 指标 |
| `src/rolling.rs`, `src/shutdown.rs` | 进程内滚动交接与 drain |
| `src/ai.rs`, `src/tts/` | 服务端 AI Provider 目录、TTS 集成 |
| `src/mail.rs` | 邮件发送（含模板/品牌） |
| `src/bin/sipflow.rs` | 独立 `sipflow` 抓包/上传/导出二进制 |

Workspace crates（`crates/`，共 14 个 + 根 crate）：

| crate | 职责 |
|---|---|
| `rustpbx-models` | sea-orm 实体与迁移（用户/分机/中继/路由/CDR/租户/审计等） |
| `rustpbx-storage` | 对象/文件存储抽象（本地/S3/HTTP 等） |
| `rustpbx-media` | 与 SIP 无关的媒体引擎：桥接、播放、录音、DTMF、MCU 混音、转码 |
| `rustpbx-sipflow` | SIP+媒体抓包存储/协议/上传/诊断 |
| `rustpbx-record-common` | 实时录音与 CDR 文件录音共用的 WAV/记录原语 |
| `rustpbx-http-util` | HTTP 工具（客户端/编码等） |
| `rustpbx-crypto` | 字段级加密（CDR/配置等敏感值，可插拔 cipher） |
| `rustpbx-tenant` | 控制面租户、哈希 API token、审计日志（sqlx） |
| `rustpbx-authz` | 控制面 scope 鉴权 |
| `rustpbx-billing` | CDR 话单冻结/计费/配额（整数微单位） |
| `rustpbx-campaign` | 租户化外呼活动/话术/流程（`flow.v1`）侧车控制面与 MCP |
| `rustpbx-telemetry` | 通话质量存储、简化 MOS、Prometheus/OTLP 指标核心 |
| `rustpbx-edge` | 边界防护代理（限频/扫描/拓扑隐藏/RTP 中继/TLS 终止/可选 SDP 地址端口改写等，独立二进制/库） |
| `rustpbx-testkit` | 协议向量 + 互通 manifest + release gate CLI |

依赖方向：`crates/*` 不依赖主 crate（`rustpbx-testkit` 用 `rsipstack` 执行协议向量）；主 crate 通过 `pub use` 重导出 models/storage/media/sipflow/crypto/http-util。

## 4. 信令面（SIP Proxy）

- **传输与解析**：`src/proxy/server/` 通过 `rsipstack` 监听 UDP/TCP/TLS/WS（WebRTC 信令经 `/ws` 升级，`src/handler` + `src/app.rs::with_ws_routes`）；TLS 证书热加载（`src/tls_reloader.rs`，ACME addon 可签发证书）。
- **处理链**：入站请求经 ACL（`acl.rs`）、认证（`auth.rs`、摘要/WebSocket/Trunk）、NAT 修正（`nat.rs`、`auto_external_ip.rs`）、注册器（`registrar.rs`）、定位器（`locator*.rs`：DB/HTTP/内存/Redis-Valkey）、路由（`routing/`：静态/正则/HTTP Router/脚本）、主叫策略（CPS/并发限制）、转发到 `proxy_call`。
- **B2BUA 与媒体**：`proxy_call` 维护呼叫腿/对话，协商 SDP（含 SDES-SRTP、DTLS-SRTP/WebRTC），按配置启停 `rustpbx-media`（直通/中继/转码/录音/混音）；录音/DTMF/队列/会议/IVR 由 `call/runtime` 与媒体引擎协作。
- **Trunk 管理**：`trunk_registrar.rs` 管理外呼中继注册，新增漂移检测（missing/stale/dead_task/config_changed/invalid_profile/unhealthy）与 30s 自动 reconcile；`trunk_health.rs` 健康探测。
- **呼叫状态与归属**：`active_call_registry.rs` 维护本节点活动通话；`call/runtime/session_registry.rs` 维护跨节点会话归属（`db` / `memory` / `redis|valkey` / `noop` 后端），节点心跳批量刷新；`proxy/locator*.rs` 维护注册/AOR 定位。
- **集群协同**：`cluster_sync.rs` / `cluster_event.rs` / `cluster_forward.rs` 提供配置/事件同步、跨节点转发与 Cluster AMI（`/dialogs`、`/cluster/*` 等）；集群所有权冲突用会话注册表的 `claim`（原子 first-writer-wins）裁决。

Redis/Valkey 会话注册表实现（`src/call/runtime/redis_session_registry.rs`）：

- 配置：`[cluster] session_registry_backend = "redis"`（或 `"valkey"`）+ `session_registry_redis_url = "redis://..."` + 可选 `session_registry_redis_prefix`（默认 `rustpbx:session:`）。
- 每个会话一个字符串键，值为 `SessionInfo` JSON + `started_at_ms`；`register`/`unregister`/`heartbeat`/`sweep` 用内嵌 Lua 脚本保证别名优先级、条件删除与节点所有权校验；`claim` 用 `SET NX PX`。
- 新鲜度由 Redis 键 TTL（`PX`）承担，心跳用 `PEXPIRE` 续期且只续本节点仍存活的 call id；年龄上限由每 60s 的 `SCAN`+Lua 清扫承担。
- 仅支持 `redis://` 明文 RESP2（单连接复用 + 出错重连）；`rediss://` 明确拒绝（需前置 TLS 终止代理）。

## 5. 通话运行时与媒体面

- `src/call/runtime/`：`AppRuntime`/`default_app_runtime`（通话应用与命令执行）、`SessionRuntime`、`command_dispatch/executor`、`ConferenceManager/Server`（会议室与混音桥）、`test_utils`。
- `crates/rustpbx-media`：媒体流/桥接/播放/录音/DTMF/混音/转码；依赖 `audio-codec`、`rustrtc`。
- 录音与 CDR：`src/callrecord/` + `crates/rustpbx-record-common` + `rustpbx-sipflow`；支持本地/S3/HTTP 存储、录音上传、按保留策略清理、`sipflow` 信令+媒体抓包与 pcap/ladder 导出。
- 合规：`src/compliance.rs`（法律保留等）、`call/stir_shaken.rs`（ES256 PASSporT 签发/验签；`verify_keys` 静态公钥与 `trust_anchors` + `x5u_fetch` 证书链/信任锚校验）、`call/siprec.rs`（RFC 7865/7866 元数据与 multipart 构造；`SiprecSession` 向 SRS 发起 INVITE/200/ACK/BYE 会话）。
- 实时事件与质量：`src/rwi/`（通话内控制、事件推送、webhook）、`src/telemetry.rs` 将 CDR `media_quality` 汇总到 `/metrics` 与 OTLP/HTTP JSON。

## 6. 控制面与接口

HTTP 路由在主 Router（`src/app.rs`）中按功能拼接：

| 入口 | 组件/说明 |
|---|---|
| `GET /health`、`GET/POST {ami_path}/*` | `src/handler/ami.rs`：健康、对话/事务查询、挂断、shutdown、reload、trunk 注册与漂移、sipflow 查询、外呼 dial、集群接口（部分受 feature 控制） |
| `GET /api/config/phone`、`GET {ice_servers_path}` | WebRTC 软电话配置与 ICE/TURN 凭据（含短期 TURN REST 凭据） |
| `/console/*` | Web 管理台（`src/console/`，`console` feature） |
| `/api/*` | Console REST API（`src/api/`，`console` feature） |
| `GET {rwi_path}`（默认 `/rwi/v1`） | RWI WebSocket（`src/rwi/`，鉴权 + 事件 + 通话命令） |
| `/campaign/v1/*` | `rustpbx-campaign` 侧车控制面（`[campaign].enabled` 时挂载；自带 token/租户/scope/MCP，不走 AMI/Console 鉴权） |
| `/outbound/*` / SSE | 外呼提交、状态事件流（`src/outbound/`） |
| 滚动交接路由 | `src/rolling.rs`（hello/manifest/relay 等，仅交接期启用） |
| SSO 路由 | `commerce` feature + `[sso]` 配置时挂载 |
| `/` 与 `/{static_path}/*` | 静态资源（先工作目录 `static/`，回退编译期 crate 目录 `static/`，支持自定义静态路径与 addon 静态目录） |

外呼链路：`src/outbound/` 接收请求 → `dispatcher` 驱动 `/ami/v1/outbound/dial` 与活动 `rustpbx-campaign` 状态机（campaign 通过 sqlx 存储定义、驱动 dial、管理 pacing/话术/流程/AI 服务商/质检/看板）。

## 7. 数据、安全与配置

- **数据库**：`sqlite://` / `postgres://` / `mysql://`（`sea-orm` + `sqlx`）；模型与迁移集中在 `crates/rustpbx-models/src/`；启动默认自动迁移（`--skip-migrate` 关闭）。
- **配置**：TOML（`config.toml`，示例 `config.toml.example`，分章节文档见 `docs/configuration_zh.md`）；支持配置重载（reload 路由/trunk/ACL/Console ACL/IVR/队列/应用等）。
- **密钥**：配置值支持 `env:VAR`、`file:/path`、`literal:`（详见 `docs/production-secrets-and-rotation_zh.md`）；`preflight::production_config_warnings` 在启动与 `check-config` 时对弱/占位符密钥给出告警。
- **加密**：`rustpbx-crypto` 提供字段级加密与掩码配置（`[cipher]`），`docs/field_cipher.md`；Console 读路径默认掩码敏感号码。
- **鉴权**：Console 账号/RBAC（`rustpbx-models` 用户/角色）、Console API Token（`console.api_tokens`、`control_bootstrap_tokens`）、RWI 鉴权、campaign 租户 token（`rustpbx-tenant` 仅存 SHA-256 前缀/哈希）与 `rustpbx-authz` scope 中间件、Trunk digest、SIP ACL。
- **观测性**：`/metrics`（Prometheus 文本，`metrics` + addon-observability）、可选 OTLP/HTTP JSON 指标推送、日志轮转与日志查询接口、SIPFlow 抓包、CDR 质量指标（`rustpbx-telemetry`）。
- **配置校验**：`rustpbx --conf <file> check-config`；生产启动的加固告警走 `preflight`。

## 8. 高可用、集群与升级

- **滚动交接**：`src/rolling.rs` + `docs/rolling-handover.md`；`sigterm`/`POST /shutdown` 先 drain 再释放端口，支持同端口新旧进程交接、UI/节点状态 API、媒体/信令中继；`scripts/rolling_container_smoke.sh` 验证容器重启/改名场景。
- **多节点集群**：`[cluster]` 配置 `peers`（SIP/AMI 端口）、会话注册表后端（`db` / `memory` / `redis|valkey` / `noop`）、心跳与 TTL/最大年龄；节点通过 Locator、集群 AMI、会话注册表完成跨节点查询/转发/所有权仲裁。详见 `docs/cluster-multi-node_zh.md`。
- **Trunk 高可用**：`trunk_registrar` 漂移巡检 + 自动修复；`trunk_health` 健康状态。
- **故障边界**：会话注册表可区分“无此会话（404）”与“后端不可用（503）”；Redis/DB 不可用时返回 `RegistryError::Unavailable` 并记录日志。

## 9. 扩展机制（Addon）

`src/addons/mod.rs` 定义 `Addon` trait（生命周期 `initialize`、路由 `router`、静态资源、模板、迁移、菜单项等），`registry.rs` 聚合 addon 路由/静态目录/迁移；社区 addon 通过 Cargo feature 编译：

- `console`（管理台基础，默认开启）
- `addon-acme`、`addon-archive`、`addon-transcript`、`addon-observability`（默认开启）
- `commerce`（商业版核心：集群 reload/settings、集群 AMI、SSO broker、license digest；`commerce = ["console"]`）
- 测试辅助：`e2e-testing`、`test-support`

商业发行版（commerce/wholesale/cc）以独立仓库实现 addon，通过 `main_with_addons` 组合；本仓库不含其源码。参见 `src/addons/README.md`。

## 10. 请求/呼叫生命周期示例（入站 INVITE）

1. SIP 传输层接收 → `proxy` 模块链：ACL → 认证（用户/Trunk）→ NAT/Contact 修正 → 本地或 Locator 路由。
2. 路由命中（静态/正则/HTTP Router/IVR/队列/外呼）→ 创建 `SipSession` 与 `ActiveProxyCall`，在会话注册表 `claim`/`register`（集群模式），启动 `NodeHeartbeat` 维护存活。
3. 编辑 SDP 与媒体模式（直通/中继/录音/转码/SRTP/WebRTC）→ 呼叫后续腿。
4. 通话中：DTMF（INFO/RFC2833）、录音、队列/会议/IVR、RWI 命令、订阅事件、Admin/Console 查询（跨节点通过会话注册表定位 owner 并转发）。
5. 挂断：RAII `SessionGuard` 触发注销（带重试），结束 CDR（含录音/质量/元数据），发送事件/Webhook；AFTER 清理由 sweeper/保留策略兜底。

## 11. 明确边界（当前不做/待做）

- 不做 TURN/STUN 服务器（由 coturn 等外部组件承担，见 `docs/webrtc-coturn-deployment_zh.md`）；`rustpbx-edge` 不做完整 SBC/媒体转码/注册服务器。
- 长尾协议（XCAP、Microsoft Teams Direct Routing、IMS transfer/conference/queue）未实现，实现边界见 `docs/long-tail-protocols_zh.md`。
- 跨节点媒体/信令故障接管阶段 A/B/C（通话快照、AMI 查询、接管判定/状态机、drain 跨节点移交、re-INVITE/媒体重锚定、崩溃 watcher 与 `node_lost` CDR）、共享 PG 多实例编排门禁、trunk 跨节点注册归属租约、数据保留清理 `[retention]`、SIP AOR Locator 的 Redis/Valkey 后端已于 2026-12-27 落地；真实多进程 SIP 级接管演练、外部 SIP 对端自动化互通矩阵、真实压测基线实测标定仍为 `[待做]`，详见 `docs/open-source-integration-plan_zh.md` §8.8/§8.14/§8.15 与 `docs/cluster-multi-node_zh.md`。
- 外部依赖项（真实 `ossrs/srs` SIPREC 端到端与通话生命周期/RTP 中继挂载、STIR 运营商证书互通、真实浏览器经 coturn 端到端、真实 SIP 外呼环境验收）需要对应环境，代码侧已就绪并留测试/脚本/文档入口（`scripts/siprec_sipp_mock.sh`、`src/call/stir_shaken.rs` 自签证书链单测）。

各项剩余 `[待做]` 的具体做法（前置条件、涉及文件、步骤、命令、验收）见 `docs/remaining-todo-guide_zh.md`。
