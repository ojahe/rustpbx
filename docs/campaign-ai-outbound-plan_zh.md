# RustPBX 综合增强实施计划（含 AI 外呼）

日期：2026-12-15  
适用范围：本地原生运行优先（`config.toml.native`，RustPBX HTTP `18080`），Docker 仅作可选打包，不作为开发前置条件。

## 0. 综合产品优点与完整功能清单

本节是前面“综合多个项目成一个更完善项目”讨论的入口摘要。**完整项目清单（Rust/Go/Elixir/Erlang/C PBX、边缘 SBC、媒体/WebRTC、外呼与 AI 产品对标）、每家具体取什么长处、真实状态以及分阶段计划见 `docs/open-source-integration-plan_zh.md`。** AI 外呼/话术只是其中一条业务线，不能代表全部计划。

> 状态口径（与综合计划一致）：`[已接入]`=接入主链路并有测试；`[独立版]`=独立二进制/组件；`[原型]`=workspace crate 有实现但主链路零引用；`[待做]`=未实现。当前 `rustpbx-campaign`、`rustpbx-edge`、`rustpbx-tenant`/`rustpbx-authz`（campaign 控制面）、`rustpbx-billing`（campaign 计费）、`rustpbx-telemetry`（主程序通话质量 hook + `/metrics`）与 `rustpbx-testkit`（可执行门禁 CLI）已可运行并有测试；重复原型 `rustpbx-flow` 已删除，版本化 flow 统一 campaign `flow.v1`（新增 `/flows/{id}/simulate` 与 `/flows/{id}/rollback`，含 `schedule` 及 `ivr_menu`/`queue`/`ring_group`/`pickup`/`voicemail`/`park`/`record`/`webhook`/`goto` 电话节点，校验/编译/模拟；**调用期运行后端节点执行已接入主链路**：`compile_runtime` 把电话节点流编译为内联 `ivr` 树定义，主程序树 IVR 执行 `ivr_menu`/`queue`/`ring_group`/`voicemail`/`handoff`/`stage`）；campaign 新增组织级 MCP 服务器 `POST /campaign/v1/mcp`（JSON-RPC 2.0，租户按 token 隔离、逐工具 scope、拒绝 `tenant_id` 参数）；原零引用 `rustpbx-traits` 已删除，P6 内核替换降为基准观察项。最新批次（2026-12-26）补齐 C-01 拨号模式、C-05 STT/TTS/Prompt TTS、C-06 实时转人工与摘要、C-07 质检规则与录音留存、C-08 运营看板、C-10 阈值标定、C-11 多实例语义文档，详见 §17.2 与 §18。

### 0.1 分层选型结论

| 层 | 基础 | 取谁的优点 |
|---|---|---|
| PBX 产品骨架 | **RustPBX MIT 社区版** | 已有 SIP 注册、B2BUA、RTP 中继、WebRTC、IVR、队列、录音、CDR、Console、RWI/Webhook 外置控制；唯一成型的 Rust 全 PBX |
| SIP 协议内核 | **rsipstack** | 纯 SIP 栈、事务/对话/digest/PRACK/UDP/TCP/TLS/WS，边界适合审计与抽 crate |
| 媒体内核 | **rustrtc** | RTP/SRTP、WebRTC、ICE/STUN/TURN、T.38、no_std |
| 内核质量基线 | **rvoip / rvoip-sip** | 互通矩阵、RFC 7501/7502 基准、release gate、maturity 标记 |
| 公网边界 / SBC | **FreeSBC 设计** | 拓扑隐藏、注册爆破/扫描防护、限频、RTP/SRTP 中继、WebRTC 网关、Prometheus/WebUI |
| 控制面 / SaaS 化 | **siphon 设计思想** | 租户隔离、配置渲染、事件消费、管理面与数据面分离；不复制 siphon 的 SIP/RTP 内核 |
| Go 侧可借鉴 | **sipgo + diago** | dialog 与 media 分离、RTP/RTCP 统计、Pion WebRTC 接法；只借鉴架构，不复制 MPL 代码 |
| 业务语义参考 | Asterisk / FreeSWITCH / Kamailio | dialplan、queue、meetme、voicemail、CDR、转接、录音语义；参考行为，不搬 C 代码 |

一句话定案：**产品基线选 RustPBX；内核边界用 rsipstack + rustrtc；rvoip 做质量基线和可选内核替换；FreeSBC 做边缘；siphon 只取控制面设计；Go/Elixir 项目只取设计，不混代码。**

### 0.2 完整缺口与优先级 P0-P6

| 优先级 | 功能 | 取谁的优点 | 实现方式 | 当前状态 |
|---|---|---|---|---|
| P0 | testkit / release gate | rvoip 互通矩阵、性能基准、maturity 标记 | `rustpbx-testkit` 独立 CLI（`list`/`vectors`/`gate`/`maturity`） | `[独立版]` 已可运行：8 条 RFC 4475/3261 协议向量由真实 `rsipstack` parser 执行、manifest gate 支持 failed/passed/skipped 与 `--allow-unverified`、maturity 清单输出，含 lib+CLI 测试；SIPp 3.8.0 互通实测 manifest + `gate` 通过（`release_ready=true`，8/8 协议向量、RTP 250/250，`docs/interop-matrix_zh.md`），RFC 7501/7502 性能基线已用 3 轮 ×100 呼叫 @50cps 实测标定并写入 `regression/scripts/perf_baseline.json`（见综合计划 §8.15）；其余外部 SIP 对端（Asterisk/FreeSWITCH/Kamailio/OpenSIPS/baresip）互通场景待外部环境 |
| P1 | 多租户与权限 | hellory_vue 显式 `tenant_id` + 模板 fork；siphon 的事件/配置隔离思想 | `rustpbx-tenant` / `rustpbx-authz`，campaign 模块已内置 tenant token 映射 | `[已接入]`（campaign 控制面）：数据库化租户/token/审计、scope 中间件、管理 API、SQLite+PG 实测；控制面管理写操作审计与业务同事务；主程序 `/api` 数据库 token 解析与 `/api/control/*` 租户/令牌/审计管理 API 已接入（`src/api/control.rs`），主程序业务表租户化与跨租户隔离已落地 |
| P2 | versioned flow / IVR / AI 编排 | siphon 可版本化 flow；RustPBX 现有 IVR/RWI/realtime | `rustpbx-campaign`（`flow.v1`，`rustpbx-flow` 原型已删除） | `[已接入]` campaign 话术/流程版本（只追加不可变）+ 节点编排（`stage`/`handoff`/`schedule`/`ivr_menu`/`queue`/`ring_group`/`pickup`/`voicemail`/`park`/`record`/`webhook`/`goto`，编译为 instructions 并可确定性模拟）+ `POST /flows/{id}/simulate` + `POST /flows/{id}/rollback` + `POST /flows/{id}/fork` + 组织级 MCP `/mcp`；调用期 `compile_runtime` 已把电话节点流编译为内联 `ivr` 树并由主程序执行 `ivr_menu`/`queue`/`ring_group`/`voicemail`/`handoff`/`stage`/`goto`/`schedule`（综合计划 §8.14）；`pickup`/`park`/`record`/`webhook` 与带意图 `transitions`/`global_exit` 仍走 realtime instructions 路径 |
| P3 | 社区版 OTel / RTP 质量遥测 | rvoip / diago / FreeSBC 的 RTCP 统计和 Prometheus | `rustpbx-telemetry` | `[已接入]` `CallQualityStore`（call_id/tenant_id/trunk 标签、有界 2048 FIFO、简化 MOS）+ 主程序 `CallQualityHook` 从 CDR `media_quality` 采集 + `/metrics` 输出 + OTLP/HTTP JSON 导出（5 个 gauge、OTLP 属性、observability `otlp_endpoint` 后台定时推送，默认 15s/5s，跳过空样本）；SIP ladder/SIP+RTCP 抓包/pcap 下载已落地（`crates/rustpbx-sipflow/src/{ladder,pcap}.rs`），Console `/sipflow/ladder/{call_id}`、`/sipflow/pcap/{call_id}` 集成已接入（综合计划 §8.14） |
| P4 | CDR / billing / mediation 闭环 | siphon frozen CDR、signed webhook、quota/rate limit | `rustpbx-billing` | `[已接入]` campaign 接通终态冻结 CDR + 原子配额 + 并发额度预留（`billing_quota.reserved_micros`）+ 时间段/阶梯费率 + 费率/quota/CDR/outbox 管理 API + 签名 webhook outbox 重试/DLQ + 租户级多 webhook 订阅 + 主 PBX 通话记录 hook 汇入冻结 CDR（`PbxBillingHook`，`source=pbx`、`0009`；2026-12-16 第六轮及后续补齐，见 §16） |
| P5 | 公网边缘 SBC（最小防护代理） | FreeSBC（`rasonyang/freesbc`）拓扑隐藏、爆破防护、限频、RTP/SRTP 中继、WebRTC 入口 | `rustpbx-edge` 独立二进制/策略服务 | `[独立版]` SIP UDP/TCP/TLS 代理、扫描拦截、注册限频、拓扑隐藏、RTP/SRTP 多客户端不透明中继、WebRTC HTTP/WS 反代、Prometheus 指标、`/healthz` 健康检查、默认 `config/edge.toml`；边界为最小防护代理，non-goals 见综合计划（非完整 SBC/B2BUA/registrar/转码/TURN/ICE/SDP 改写，TURN 用 coturn） |
| P6 | 巨型文件物理拆分 + 内核替换观察项 | 分层架构讨论（`src/config/`、`src/proxy/server/`、`src/rwi/session/`） | 已删除零引用 `rustpbx-traits`；内核替换不预设计 trait，由 Phase 6 基准数据决定 | `[已接入]` 三个巨型文件已按领域物理拆分，门面模块保持原路径和导出符号不变；`rustpbx-traits` 已从 workspace 移除（零引用），SIP/RTP 内核替换降为观察项 |

注意：用户已明确调整优先级：**AI 编排、外呼任务、话术配置提前到第一梯队；租户不做 siphon 那套，不用子域推断；新增持久化优先 sqlx 0.9；原生跑通优先，少用 Docker。** 因此实现顺序变为：先保留本文档现有的 campaign 闭环，再补齐 P0-P6 的独立 crate/模块。

### 0.3 许可证边界

可整合：RustPBX 社区版 MIT、rsipstack MIT、rustrtc MIT、rvoip MIT、FreeSBC（`https://github.com/rasonyang/freesbc`，commit `2e4bcf18a95f51901409e30aad75a64cd45545c4`，SPDX `Apache-2.0`，注意与 TelcoBridges 商业 FreeSBC 同名不同项目）、sipgo BSD-2-Clause、Caracola Apache-2.0。  
需谨慎：diago MPL-2.0（只学设计不复制）、OpenRings AGPL-3.0+商业许可（除非授权否则不并入）、RustPBX 商业 add-on 不同源、GPL 项目不适合作为 MIT 内核。  
不引入 Pion(MIT)/LiveKit(Apache-2.0)/Pipecat(BSD-2-Clause)/str0m(双许可)/MediaSoup(ISC) 等项目的原因是语言与边界/运维一致性，不是许可证问题；所有参考项目只学设计/测试方法，不复制代码。

### 0.4 后续新增模块统一约定

```text
运行时:      tokio 1.53
HTTP:        axum 0.8 + tower 0.5 + tower-http 0.7
DB:          sqlx 0.9，runtime-tokio-rustls（新模块不引入 SeaORM 2）
TLS:         rustls 0.23 / tokio-rustls
日志:        tracing + tracing-subscriber
异步抽象:    async-trait 仅用于边界 trait，业务内部直接 async fn
并发容器:    dashmap / arc-swap / parking_lot
```

所有新模块默认 feature gate 或独立二进制，不参与现有呼叫主路径。

## 1. 目标与边界

### 1.1 本阶段目标

按优先级依次补齐以下能力：

1. **话术（script）配置**：tenant 内创建、版本化、复制（fork）话术模板。
2. **AI 编排（flow）配置**：tenant 内创建、版本化、复制 AI 流程；v1 先把流程编译成 RustPBX 现有 `realtime` app 的参数。
3. **外呼任务（campaign）**：tenant 内创建任务、导入目标号码、启动/暂停/恢复/取消、查看呼叫明细与事件。
4. **最小控制 API / SSE**：提供 `/campaign/v1/*` HTTP API；复用 RustPBX 现有 `/ami/v1/outbound/dial` 发起呼叫并消费其 SSE 生命周期事件。

### 1.2 明确不做

- 不修改 RustPBX 现有 SIP/PBX/RTP、dialplan、RWI、outbound 核心行为。
- 不接 siphon 的租户模型、不按子域猜租户、不接受请求体里的 `tenant_id`。
- 不把 SeaORM 2 引入新模块；新模块只用 `sqlx 0.9.0`。
- campaign 当前阶段不做计费、完整 SaaS 控制台、边缘 SBC；这些属于第 0 节 P4/P5，后续以独立 crate/二进制实现，不塞进现有呼叫主干。
- 不做旧数据兼容分支：项目尚未上线，所有新表按强约束建。
- 不在本阶段生成/发布源码给租户：fork 只复制设计 JSON（话术/流程版本内容），不生成源码。

### 1.3 固定环境事实

- 项目根目录：`d:/rustpbx`。
- RustPBX HTTP：`http://127.0.0.1:18080`。
- SIP UDP/TCP：`15060`，RTP：`20000-20200`。
- 控制台登录：`http://127.0.0.1:18080/console/login`，`admin / admin123456`。
- SIP 用户：`bob / 123456`、`alice / 123456`。
- `siphon-source-run` 保持 `8080`，不得停止。
- 不启动 `siphon-sip` / `siphon-rtp`，除非用户明确要求。

## 2. 总体架构

```text
HTTP 调用方
   │  X-Campaign-Token（或 Authorization: Bearer）
   ▼
/campaign/v1/*  ── 新增 rustpbx-campaign crate ── sqlx 0.9 ── SQLite campaign.sqlite3
   │
   ├─ 话术/流程版本 JSON → 编译为 realtime app_params
   │
   ├─ POST /ami/v1/outbound/dial（现有接口，不改）
   │     on_answer = { type: "app", app_name: "realtime", app_params: {...} }
   │     metadata  = { campaign_call_id, tenant_id, flow_version_id, ... }
   │
   ├─ 消费 outbound SSE（RWI 事件透传）→ campaign_call_event
   │
   └─（阶段 5）RWI WebSocket 事件接收 → AI/realtime 后续事件落库

RustPBX 核心：SIP/RTP/dialplan/RWI/outbound 实现保持不变
```

关键决策：

- 新模块是**旁路控制面**，通过 HTTP/SSE 调用现有能力，不直接触碰媒体和呼叫状态机。
- 已确认 `src/call/app/realtime.rs` 注释明确支持外呼场景 `on_answer: {"type":"app","app_name":"realtime"}`；`RealtimeParams::resolve` 支持 `preset` + 覆盖参数，且 `api_key` 只能来自配置，不能由 app params 注入。因此话术/流程编译结果只生成 `preset` / `instructions` / `voice` / `model` 等安全参数，不传密钥。
- 已确认 `/ami/v1/outbound/dial` 的 SSE 在 `call_answered` 后再保留 1 秒 grace window 就关闭（`src/outbound/api.rs` 的 `POST_DISPATCH_GRACE`）。因此拨号生命周期事件可从该 SSE 获取，但完整 AI 会话事件需要单独的 RWI WebSocket 监听，放在阶段 5。
- AMI 鉴权是 IP allowlist（`src/handler/middleware/ami_auth.rs`），本地 `127.0.0.1` 默认允许；campaign 服务调用 outbound 不需要新增 bearer token。

## 3. 工程落位与依赖

### 3.1 新增 crate

目录：`d:/rustpbx/crates/rustpbx-campaign`

模块规划：

```text
crates/rustpbx-campaign/
  Cargo.toml
  migrations/0001_init.sql
  src/
    lib.rs          # pub mod + router(config) + migrate()
    config.rs       # CampaignConfig、token→tenant_id 映射、租户校验
    error.rs        # 统一错误 → HTTP 响应
    db.rs           # sqlx::SqlitePool、sqlx::migrate!
    auth.rs         # X-Campaign-Token / Bearer 提取器，解析 tenant_id
    models.rs       # 请求/响应/领域结构
    repository.rs   # 所有 SQL，查询强制带 tenant_id
    service.rs      # 话术/流程/任务业务逻辑
    compile.rs      # script + flow → realtime app_params
    outbound.rs     # 调 /ami/v1/outbound/dial，解析 SSE
    events.rs       # RWI WS 事件监听（阶段 5）
    routes.rs       # axum router
```

### 3.2 依赖

crate 依赖限定为：

- `tokio`（full, tracing）
- `axum`
- `sqlx 0.9.0`，features：`runtime-tokio`, `tls-rustls-ring`, `sqlite`（后续可加 `postgres`）
- `serde`, `serde_json`
- `reqwest`（rustls，无默认 TLS）
- `futures`
- `tokio-util`（`CancellationToken`）
- `tracing`
- `uuid`（v4）
- `thiserror`, `anyhow`
- `toml`（仅 crate 独立配置测试时需要）

**禁止**在该 crate 引入 `sea-orm`、`sea-orm-migration`。

### 3.3 对主工程的最小改动

只改三处，均为装配层：

1. `d:/rustpbx/Cargo.toml`
   - `workspace.members` 增加 `"crates/rustpbx-campaign"`。
   - `[dependencies]` 增加 `rustpbx-campaign = { path = "crates/rustpbx-campaign" }`。
2. `d:/rustpbx/src/config.rs`
   - 根 `Config` 增加：
     ```rust
     #[serde(default)]
     pub campaign: Option<rustpbx_campaign::config::CampaignConfig>,
     ```
   - 不改动现有 SIP/RTP/RWI 配置结构。
3. `d:/rustpbx/src/app.rs`
   - 在 `create_router_with_access_log` 中，当 `state.config().campaign.is_some()` 时：
     ```rust
     router = router.merge(rustpbx_campaign::router(state.config().campaign.clone().unwrap()));
     ```
   - 只挂载路由，不改 middleware 顺序；campaign 自己的 token 鉴权在 crate 内完成。

## 4. 配置方案

### 4.1 原生配置

新建 `d:/rustpbx/config.toml.native`（从 `config.toml.example` 取本地运行所需节），追加：

```toml
[campaign]
enabled = true
# SQLite/PostgreSQL 均可（sqlx AnyPool）；生产推荐 PostgreSQL
database_url = "sqlite://data/campaign.sqlite3"
internal_token = "campaign-internal-token"
outbound_url = "http://127.0.0.1:18080/ami/v1/outbound/dial"
rwi_ws_url = "ws://127.0.0.1:18080/rwi/v1"
rwi_token = "campaign-rwi-token"
rwi_event_ingest = false
default_caller_id = "sip:1000@pbx.local"
max_concurrent_calls = 20

# Bootstrap tokens are seeded into the database (control_api_token) as
# SHA-256 hashes on first startup; existing rows are never overwritten, so a
# revoked token is not resurrected by restarting with the same config.
# Runtime token creation/revocation goes through /campaign/v1/admin/*.
[[campaign.bootstrap_tokens]]
token = "change-me-platform-token"
tenant_id = 1
name = "platform-admin"
scopes = ["campaign:read", "campaign:write", "campaign:admin", "tenant:read", "tenant:write", "token:read", "token:write", "audit:read"]

[[campaign.bootstrap_tokens]]
token = "change-me-tenant2-token"
tenant_id = 2
name = "tenant-2"
scopes = ["campaign:read", "campaign:write"]
```

> 安全提示：`bootstrap_tokens` 是首次建库的引导凭据，生产环境必须替换示例值并限制配置文件权限；签发/吊销后的正常运行凭据保存在 `control_api_token` 表（只存哈希、前缀与后四位，不回显明文）。

同时保证 RustPBX 现有配置满足：

```toml
# outbound/dial 需要 RWI 网关与 active-call registry；阶段 1-4 不消费 RWI WS
# 时，空表即可把这两个组件创建出来。
[rwi]

[outbound]
enabled = true

[ami]
# 默认已允许 127.0.0.1；如自定义 allowlist，必须包含 campaign 服务来源 IP
```

`rwi_token` 必须同时出现在 RustPBX `[rwi].tokens` 中，且具备订阅事件所需 scope；阶段 5 才会用到，阶段 1-4 可留 `rwi_event_ingest = false`。

### 4.2 租户规则

- 平台模板租户固定 `tenant_id = 1`（与 hellory_vue 参考方案一致），只做模板，不承载真实外呼数据；平台租户禁止禁用。
- 租户与 API token 持久化在控制面表（`control_tenant` / `control_api_token` / `control_audit_log` / `control_schema_migrations` / `control_id_seq`），由 `rustpbx-tenant` 管理并按版本幂等建表。
- 租户 id 由服务端 token 解析得到，**唯一来源**是数据库 token 哈希查找；配置里的 `bootstrap_tokens` 只负责首次种子写入，不覆盖已存在或已撤销的 token。
- token 明文只在签发响应中返回一次，库内只保存 SHA-256 哈希、前缀与后四位；支持 `expires_at` 过期、`revoked_at` 吊销与租户禁用即时拒绝。
- scope 由 `rustpbx-authz` 定义，中间件按 HTTP 方法 + 路径强制校验（campaign 读写、tenant 读写、token 读写、audit 读）；`/admin/me` 允许任意有效 token。
- 所有非 GET 业务/管理请求在响应后写入 `control_audit_log`（记录 token_id、method、path、状态码），不保存 token 明文或哈希。
- 请求体出现 `tenant_id` 字段必须直接拒绝（请求结构用 `deny_unknown_fields`，并额外显式检查）。
- 不按子域、Host、Referer、前端参数推断租户。
- 所有 repository 函数第一参数都是 `tenant_id`；所有 SQL 都带 `WHERE tenant_id = ?`。
- 平台模板读取：`GET /campaign/v1/templates/...` 固定读 `tenant_id = 1`，只读。
- Fork：把模板/源版本的设计 JSON 复制到当前 tenant 名下，记录 `source_tenant_id` / `source_script_version_id` / `source_flow_version_id`；**不生成源码**。

## 5. 数据模型（sqlx 0.9）

迁移文件：`crates/rustpbx-campaign/migrations/0001_init.sql`（另有 `0002`–`0004`）。  
统一用 `TEXT` UUID 主键，时间用 `BIGINT` unix milliseconds（`0001`–`0004` 中所有数值列均为 `BIGINT`，避免 PostgreSQL int4 在毫秒时间戳/64 位事件 id 上溢出；SQLite 下等价 64 位整数）。所有业务表 `tenant_id BIGINT NOT NULL`。
sqlx `AnyPool` 不重写占位符，所有 SQL 必须经 `rustpbx_tenant::any_sql` 助手执行（SQLite 保留 `?`，PostgreSQL 自动转 `$1..$N`），不要在 crate 内直接调用 `sqlx::query*`。

### 5.1 表清单

| 表 | 用途 | 关键约束 |
|---|---|---|
| `campaign_script` | 话术元数据 | `(tenant_id, id)` 唯一；`status` = draft/active/archived |
| `campaign_script_version` | 话术版本设计 JSON | `(tenant_id, script_id, version)` 唯一；`content_json NOT NULL` |
| `campaign_flow` | AI 流程元数据 | `(tenant_id, id)` 唯一 |
| `campaign_flow_version` | AI 流程版本设计 JSON | `(tenant_id, flow_id, version)` 唯一 |
| `campaign` | 外呼任务 | 引用 tenant 内的 script/flow version；状态机 |
| `campaign_target` | 目标号码与变量 | `(tenant_id, campaign_id, phone)` 唯一，防重复导入 |
| `campaign_call` | 每次外呼结果 | 关联 `campaign_target` 与 RustPBX `call_id` |
| `campaign_call_event` | SSE / RWI 事件流水 | `(tenant_id, campaign_call_id, seq)` 唯一 |
| `campaign_webhook_event` | 幂等键 | `(tenant_id, call_id, event_type, external_id)` 唯一 |

### 5.2 关键 DDL 摘录

```sql
CREATE TABLE IF NOT EXISTS campaign_script (
    tenant_id   INTEGER NOT NULL,
    id          TEXT    NOT NULL,
    name        TEXT    NOT NULL,
    description TEXT    NOT NULL DEFAULT '',
    status      TEXT    NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (tenant_id, id)
);

CREATE TABLE IF NOT EXISTS campaign_script_version (
    tenant_id         INTEGER NOT NULL,
    id                TEXT    NOT NULL,
    script_id         TEXT    NOT NULL,
    version           INTEGER NOT NULL,
    source_tenant_id  INTEGER,
    source_version_id TEXT,
    content_json      TEXT    NOT NULL,
    created_at        INTEGER NOT NULL,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, script_id, version),
    FOREIGN KEY (tenant_id, script_id)
        REFERENCES campaign_script (tenant_id, id)
);

CREATE TABLE IF NOT EXISTS campaign_flow_version (
    tenant_id         INTEGER NOT NULL,
    id                TEXT    NOT NULL,
    flow_id           TEXT    NOT NULL,
    version           INTEGER NOT NULL,
    source_tenant_id  INTEGER,
    source_version_id TEXT,
    content_json      TEXT    NOT NULL,
    created_at        INTEGER NOT NULL,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, flow_id, version)
);

CREATE TABLE IF NOT EXISTS campaign (
    tenant_id          INTEGER NOT NULL,
    id                 TEXT    NOT NULL,
    name               TEXT    NOT NULL,
    script_version_id  TEXT    NOT NULL,
    flow_version_id    TEXT,
    status             TEXT    NOT NULL,
    caller_id          TEXT,
    trunk              TEXT,
    ring_timeout_secs  INTEGER NOT NULL DEFAULT 30,
    max_concurrent     INTEGER NOT NULL DEFAULT 1,
    start_at           INTEGER,
    ended_at           INTEGER,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    PRIMARY KEY (tenant_id, id)
);

CREATE TABLE IF NOT EXISTS campaign_target (
    tenant_id    INTEGER NOT NULL,
    id           TEXT    NOT NULL,
    campaign_id  TEXT    NOT NULL,
    phone        TEXT    NOT NULL,
    display_name TEXT    NOT NULL DEFAULT '',
    vars_json    TEXT    NOT NULL DEFAULT '{}',
    status       TEXT    NOT NULL,
    attempts     INTEGER NOT NULL DEFAULT 0,
    last_error   TEXT,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, campaign_id, phone)
);

CREATE TABLE IF NOT EXISTS campaign_call (
    tenant_id         INTEGER NOT NULL,
    id                TEXT    NOT NULL,
    campaign_id       TEXT    NOT NULL,
    target_id         TEXT    NOT NULL,
    rustpbx_call_id   TEXT,
    session_id        TEXT,
    status            TEXT    NOT NULL,
    caller_id         TEXT,
    callee            TEXT,
    answered_at       INTEGER,
    ended_at          INTEGER,
    failure_reason    TEXT,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL,
    PRIMARY KEY (tenant_id, id)
);

CREATE TABLE IF NOT EXISTS campaign_call_event (
    tenant_id         INTEGER NOT NULL,
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    campaign_call_id  TEXT    NOT NULL,
    seq               INTEGER NOT NULL,
    event_type        TEXT    NOT NULL,
    payload_json      TEXT    NOT NULL,
    created_at        INTEGER NOT NULL,
    UNIQUE (tenant_id, campaign_call_id, seq)
);
```

`campaign_flow`、`campaign_webhook_event` 的完整 DDL 在实现时补齐，字段口径与上面一致。

### 5.3 状态机

- `campaign.status`：`draft` → `scheduled` → `running` ↔ `paused` → `completed`；任意运行态可 `cancelled`。
- `campaign_target.status`：`pending` → `calling` → `answered` / `failed` / `completed`。
- `campaign_call.status`：`originating` → `ringing` → `answered` → `ended`；失败为 `failed`，原因为 `busy` / `no_answer` / `rejected` / `error`。

## 6. 话术与 AI 流程设计 JSON

### 6.1 话术版本 `content_json` v1

```json
{
  "schema": "script.v1",
  "language": "zh-CN",
  "sections": {
    "greeting": "您好，这里是{{company}}。",
    "qualification": ["请问是{{contact_name}}吗？", "现在方便沟通吗？"],
    "closing": "感谢您的时间，再见。"
  },
  "variables": ["company", "contact_name"]
}
```

### 6.2 流程版本 `content_json` v1

```json
{
  "schema": "flow.v1",
  "engine": "realtime",
  "preset": "sales_realtime",
  "overrides": {
    "voice": "alloy",
    "model": "gpt-realtime"
  },
  "instructions_template": "按话术完成开场、确认身份、资格判断与收尾。公司={{company}}，联系人={{contact_name}}。",
  "hangup_on_disconnect": true
}
```

### 6.3 编译器规则（`compile.rs`）

1. 读取 tenant 名下的 script version 和 flow version，缺任一版本直接报错，不兜底。
2. 用 `campaign_target.vars_json` 渲染 `instructions_template` 和话术段落；变量缺失报错，不填空串。
3. 输出 `OnAnswer::App` 的 `app_params`：
   ```json
   {
     "preset": "sales_realtime",
     "instructions": "渲染后的完整指令",
     "voice": "alloy",
     "model": "gpt-realtime",
     "hangup_on_disconnect": true
   }
   ```
4. `preset` 必须存在于 RustPBX `[[realtime]]` 配置；campaign 配置只保存 preset 名。
5. **禁止**把 `api_key`、`url` 从 tenant 数据写入 app params；沿用 `RealtimeParams::resolve` 的安全边界。

后续阶段若要支持确定性 IVR 流程，再增加 `engine = "ivr"` 的编译器，不改变 v1 数据结构。

## 7. HTTP API

所有业务接口都需要 `Authorization: Bearer <token>`（兼容 `X-Campaign-Token: <token>`）；token 与 tenant 由数据库 `control_api_token` 解析得到，按路由强制 scope 校验，写操作落审计。

### 7.1 话术

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/campaign/v1/scripts` | 创建话术，同时创建 v1 版本 |
| GET | `/campaign/v1/scripts` | 当前 tenant 话术列表 |
| GET | `/campaign/v1/scripts/{id}` | 详情 + 版本摘要 |
| POST | `/campaign/v1/scripts/{id}/versions` | 新增版本 |
| GET | `/campaign/v1/scripts/{id}/versions` | 版本列表 |
| POST | `/campaign/v1/scripts/{id}/fork` | fork（可指定 `source=platform`） |
| GET | `/campaign/v1/templates/scripts` | 平台模板列表，`tenant_id=1`，只读 |

### 7.2 AI 流程

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/campaign/v1/flows` | 创建流程，同时创建 v1 版本 |
| GET | `/campaign/v1/flows` | 当前 tenant 流程列表 |
| GET | `/campaign/v1/flows/{id}` | 详情 + 版本摘要 |
| POST | `/campaign/v1/flows/{id}/versions` | 新增版本 |
| GET | `/campaign/v1/flows/{id}/versions` | 版本列表（只追加、不可变） |
| POST | `/campaign/v1/flows/{id}/simulate` | 确定性路径模拟（可选 `version`，省略用最新版；`vars`/`intents`/`simulated_now_ms`，返回 `visited`；`schedule` 节点按模拟时钟走 `open_next`/`closed_next`） |
| POST | `/campaign/v1/flows/{id}/rollback` | 回滚：复制 `to_version` 内容为新的最新不可变版本（返回新 `version`） |
| POST | `/campaign/v1/flows/{id}/fork` | fork（可指定 `source=platform`） |
| GET | `/campaign/v1/templates/flows` | 平台模板列表，`tenant_id=1`，只读 |

流程节点类型：`stage`（prompt/instructions/text + transitions/next/end）、`handoff`（`target` 必填 + 可选 `message`）、`schedule`（`schedule.utc_offset_minutes` 时区、`open_windows[{start_minute,end_minute}]` 营业时段、可选 `days_of_week` ISO 星期 1-7、`holidays["YYYY-MM-DD"]` 节假日，`open_next`/`closed_next` 必填并校验引用；`schedule` 在调用时按服务端时钟判定，模拟时用 `simulated_now_ms` 覆盖时钟）、`ivr_menu`（`ivr_menu: { prompt, options: {"1": node_id, ...}, invalid_next?, timeout_next?, max_retries? 0-5, timeout_secs? 1-60 }`，按键 `0-9*#` 1-8 位并校验引用；模拟时以 intent 作为按键）、`queue`（`queue: { name, max_wait_secs? 1-3600, priority? 1-9, music_on_hold? }`，`next` 必填为等待超时回落）、`ring_group`（`ring_group: { group, strategy?: ring_all|round_robin|longest_idle, ring_timeout_secs? 5-120, members?: [] }`，`next` 必填）、`pickup`（`pickup: { target?, group?, timeout_secs? 1-60 }` 至少填一个，`next` 必填）、`voicemail`（`voicemail: { mailbox, greeting?, email_notify?, max_secs? 5-600 }`，有 `next` 才继续否则终止）、`park`（`park: { slot? 1-8 位字母数字, timeout_secs? 10-600, music_on_hold? }`，有 `next` 才继续否则终止）、`record`（`record: { format?: wav|mp3|ogg, max_secs? 1-3600, beep? }`）、`webhook`（`webhook: { integration 必填, method?: POST|PUT, timeout_secs? 1-30, on_success?/on_failure? 至少一个, payload_template? <=4096B, include_transcript? }`；只允许引用服务端已配置集成名，`deny_unknown_fields` 拒绝 `url`/凭据字段；模拟默认走 `on_success`）、`goto`（`target` 必填并校验引用，检测 goto 环；模拟立即跳转）。校验统一收集所有节点引用并确认目标存在，编译把节点语义写入 realtime instructions 并渲染模板变量，模拟按 `intents` 确定性推进（`handoff` 追加 `handoff:<target>`）。

### 7.3 任务与执行

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/campaign/v1/campaigns` | 创建任务，引用 tenant 内 script/flow version |
| GET | `/campaign/v1/campaigns` | 任务列表 |
| GET | `/campaign/v1/campaigns/{id}` | 任务详情 |
| POST | `/campaign/v1/campaigns/{id}/targets` | 批量导入目标（JSON 数组） |
| POST | `/campaign/v1/campaigns/{id}/start` | 启动，校验 script/flow 与 preset |
| POST | `/campaign/v1/campaigns/{id}/pause` | 暂停 |
| POST | `/campaign/v1/campaigns/{id}/resume` | 恢复 |
| POST | `/campaign/v1/campaigns/{id}/cancel` | 取消，触发 `CancellationToken` |
| GET | `/campaign/v1/campaigns/{id}/calls` | 呼叫明细 |
| GET | `/campaign/v1/campaigns/{id}/events` | 事件流水（也支持 SSE） |

### 7.4 内部接口

| 方法 | 路径 | 鉴权 | 说明 |
|---|---|---|---|
| GET | `/campaign/v1/internal/health` | 内部 token | 健康检查 |
| POST | `/campaign/v1/internal/failure-webhook` | 内部 token + call_id 校验 | 可选失败回调，写幂等表 |

内部接口不作为 tenant 控制面，不给前端使用。

### 7.5 管理接口（控制面）

| 方法 | 路径 | 鉴权 | 说明 |
|---|---|---|---|
| GET | `/campaign/v1/admin/me` | 任意有效 token | 返回 token id/name、tenant_id、scopes、是否平台租户 |
| GET | `/campaign/v1/admin/tenants` | 平台 token + `tenant:read` | 租户列表 |
| POST | `/campaign/v1/admin/tenants` | 平台 token + `tenant:write` | 创建组织租户（id 由 `control_id_seq` 分配） |
| PATCH | `/campaign/v1/admin/tenants/{id}` | 平台 token + `tenant:write` | 修改名称/状态（禁用）；禁止禁用平台租户 1 |
| GET | `/campaign/v1/admin/tenants/{tenant_id}/tokens` | 本租户或平台 + `token:read` | token 元数据列表（不含明文/哈希） |
| POST | `/campaign/v1/admin/tenants/{tenant_id}/tokens` | 本租户或平台 + `token:write` | 签发 token；明文仅本响应返回一次，支持 `name`/`scopes`/`expires_at` |
| DELETE | `/campaign/v1/admin/tenants/{tenant_id}/tokens/{token_id}` | 本租户或平台 + `token:write` | 吊销 token（幂等语义，不存在返回 404） |
| GET | `/campaign/v1/admin/audit?limit&before_id&tenant_id` | `audit:read`；非平台只能看本租户 | 审计分页（游标 `before_id`） |

鉴权与审计规则：中间件先校验 token 有效（未吊销、未过期、租户 active），再按方法+路径校验 scope，然后执行业务 handler；所有非 GET 请求无论成功失败都写审计记录（响应状态码写入 detail），审计 detail 不包含 token 明文/hash。控制面管理写操作（租户创建/修改、token 签发/吊销）的审计记录在业务同一数据库事务内写入：审计失败则业务回滚；业务失败则事务回滚并由中间件补记失败审计（含响应状态码），保证不留半成品状态。

### 7.6 组织级 MCP 服务器

- 端点：`POST /campaign/v1/mcp`（挂在受保护路由内，复用数据库 token 鉴权与失败审计；路径为 `/mcp` 时中间件跳过按方法的统一 scope 判定，改由处理器按工具逐个校验）。
- 协议：JSON-RPC 2.0（MCP Streamable HTTP 的 JSON 响应模式），实现 `initialize`（协商 `2024-11-05`/`2025-03-26`，返回 `capabilities.tools` 与 `serverInfo`）、`ping`、`notifications/*`（HTTP 202 空响应）、`tools/list`、`tools/call`；未知方法 `-32601`、解析错误 `-32700`、非法请求/批量请求 `-32600`、参数错误/未知工具 `-32602`。
- 租户隔离：token 由中间件解析为 `AuthPrincipal`，工具一律以该 `tenant_id` 调 repository/service（跨租户资源表现为 tool error `not found`）；任何工具参数带 `tenant_id` 直接返回 tool error（`isError: true`）。
- 工具（共 10 个，`tools/list` 按 token scope 过滤）：
  - 读（`campaign:read`）：`list_campaigns(limit?)`、`get_campaign(id)`、`campaign_stats(id)`、`list_calls(id, limit?)`、`list_flows()`、`simulate_flow(flow_id, version?, vars?, intents?, simulated_now_ms?)`。
  - 写（`campaign:write`）：`start_campaign(id)`、`pause_campaign(id)`、`resume_campaign(id)`、`cancel_campaign(id)`。
- 响应：成功为 `result.structuredContent` + `result.content[0].text`（JSON 文本）+ `isError: false`；工具执行错误（校验失败/未找到等）为 `result.isError: true` 且文本含原因；token 缺少工具所需 scope 时 HTTP 403。`tools/call` 为 POST，失败/成功均走中间件审计（`POST /mcp`）。

## 8. 外呼执行链路

1. `start` 校验：任务属于当前 tenant；script version 属于当前 tenant；flow version 属于当前 tenant；preset 名非空；目标数 `> 0`。
2. 每个 campaign 启动一个 tokio task，用 `Semaphore(max_concurrent)` 控并发，用 `CancellationToken` 支持暂停/取消。
3. 对每个 pending target：
   - 状态置 `calling`，`attempts += 1`。
   - 编译 `app_params`。
   - 构造现有 `DialRequest`：
     ```json
     {
       "call_id": "campaign-call-<uuid>",
       "session_id": "campaign-<uuid>",
       "caller_id": "<campaign.caller_id or config.default_caller_id>",
       "destination": "<target.phone>",
       "trunk": "<campaign.trunk>",
       "ring_timeout": "<campaign.ring_timeout_secs>",
       "on_answer": {
         "type": "app",
         "app_name": "realtime",
         "app_params": "<compile.rs 输出>"
       },
       "metadata": {
         "campaign_call_id": "<campaign_call.id>",
         "tenant_id": "<服务端 tenant_id>",
         "script_version_id": "...",
         "flow_version_id": "..."
       }
     }
     ```
   - `POST {outbound_url}`，用 `reqwest` 以流式响应读取 SSE。
   - 解析 `event:` / `data:` 行，逐条写入 `campaign_call_event`；`call_answered` 更新 `answered_at`，失败事件更新 `failure_reason`。
   - SSE EOF 后更新 target/call 终态并释放并发许可。
4. 不消费 UI 侧 SSE 也能跑任务；UI 侧 `/campaigns/{id}/events` 从 DB 读取，避免长连接依赖。

## 9. 分阶段实施步骤

### Step 1：crate 骨架 + workspace 装配

- 新建 `crates/rustpbx-campaign`，含 `Cargo.toml` 与最小 `lib.rs`（`router()` 返回空 router 或 health）。
- 根 `Cargo.toml` 加 member + dependency。
- 验证：`cargo check -p rustpbx-campaign`。

### Step 2：配置 + 数据库 + 迁移

- 实现 `config.rs`、`db.rs`、`migrations/0001_init.sql`。
- 主工程 `Config` 加 `campaign` 字段，`app.rs` 条件挂载 health router。
- 建 `config.toml.native` 并写入 `[campaign]`。
- 验证：启动 RustPBX，`curl http://127.0.0.1:18080/campaign/v1/internal/health` 返回 200，SQLite 文件与表生成。

### Step 3：租户鉴权 + repository 约束

- 实现 `auth.rs` 提取器、`error.rs`、所有 repository 的 `tenant_id` 参数。
- 请求结构统一 `deny_unknown_fields`，显式拒绝 `tenant_id`。
- 验证：单元测试覆盖跨 tenant 读写返回 404/403；带 `tenant_id` 的请求返回 400。

### Step 4：话术/流程 CRUD + 版本 + fork

- 实现 script/flow 的 create/list/get/version/fork/templates。
- fork 只复制 `content_json` 和来源元数据。
- 验证：`cargo test -p rustpbx-campaign`，并用 curl 跑 tenant 2 创建 v1 → fork 平台模板 → 新增 v2 的流程。

### Step 5：campaign/targets + 编译器 + outbound 调度

- 实现 campaign CRUD、targets 导入、start/pause/resume/cancel。
- 实现 `compile.rs` 与 `outbound.rs` 的 SSE 消费。
- 验证：用 `bob`/`alice` 或本地 SIPp UAS 做真实外呼；确认 `campaign_call`、`campaign_call_event` 有数据。

### Step 6：RWI WebSocket 事件接入（可选增强）

- 当 `rwi_event_ingest = true` 时，crate 启动一个 WS 客户端连 `{rwi_ws_url}?token={rwi_token}`。
- 订阅目标 call 的 context，把 realtime/AI 后续事件写入 `campaign_call_event`。
- 若连接失败只告警，不影响拨号主链；事件缺口由 SSE 阶段事件兜底。

### Step 7：原生端到端验收

- `cargo check --workspace`
- `cargo test -p rustpbx-campaign`
- `cargo run -- --conf config.toml.native`
- curl 冒烟：创建话术 → 创建流程 → fork → 建任务 → 导入号码 → start → 查询 calls/events → cancel。
- 确认 siphon `8080` 未受影响。

## 10. 验证与验收标准

### 10.1 编译与测试

```bash
cd /d/rustpbx
cargo check -p rustpbx-campaign
cargo test  -p rustpbx-campaign
cargo check --workspace
```

### 10.2 启动

```bash
cd /d/rustpbx
cargo run -- --conf config.toml.native
```

### 10.3 人工 curl 冒烟

```bash
curl -sS http://127.0.0.1:18080/campaign/v1/internal/health \
  -H 'X-Campaign-Internal-Token: campaign-internal-token'

curl -sS -X POST http://127.0.0.1:18080/campaign/v1/scripts \
  -H 'X-Campaign-Token: tnt_demo_2' \
  -H 'Content-Type: application/json' \
  -d '{"name":"默认销售话术","content":{"schema":"script.v1","language":"zh-CN","sections":{"greeting":"您好","qualification":[],"closing":"再见"},"variables":[]}}'

curl -sS -X POST http://127.0.0.1:18080/campaign/v1/flows \
  -H 'X-Campaign-Token: tnt_demo_2' \
  -H 'Content-Type: application/json' \
  -d '{"name":"默认实时AI流程","content":{"schema":"flow.v1","engine":"realtime","preset":"sales_realtime","overrides":{},"instructions_template":"完成开场与收尾。","hangup_on_disconnect":true}}'
```

### 10.4 验收点

- 带错 token / 不带 token 请求返回 401。
- 请求体带 `tenant_id` 返回 400。
- tenant 2 不能读 tenant 3 的任何 script/flow/campaign/call。
- fork 平台模板后，tenant 2 得到自己的新 id 和 version 1，源数据不变。
- 启动任务后 `campaign_call` 有对应行，`campaign_call_event` 至少包含 ring/answer 或失败事件。
- RustPBX 原有 `/console/login`、`/ami/v1/outbound/dial`、SIP 注册与 RTP 通话回归不失败。

## 11. 风险与注意点

1. **SSE 生命周期短**：outbound SSE answer 后只保留 1 秒，完整 AI 事件必须靠 RWI WS，不能靠加长 outbound SSE（会改核心行为）。
2. **realtime preset 是配置资产**：tenant 只能选 preset 名，不能传 url/api_key；这是现有安全边界，不在新模块里绕开。
3. **配置热加载**：阶段 1-7 不做 campaign 配置热加载；改 `[campaign]` 后重启 RustPBX。
4. **SQLite / PostgreSQL 双后端**：当前已支持并用真实 PostgreSQL 验证（`rustpbx-tenant::any_sql` 负责 `?`→`$1..$N` 占位符改写、迁移全 `BIGINT`、聚合显式 CAST）；本地默认可用 SQLite，生产推荐 PostgreSQL；新增 SQL 必须经 `any_sql` 助手执行并保持两种方言可移植。
5. **不做浏览器自动测试**：按用户约定，完成后直接交付改动说明，由用户实测反馈。
6. **不启停 siphon 服务**：验证只在 RustPBX 临时端口 `18081`/SIP `15061` 与本地 SSE mock 进行，未动 `18080`/SIP `15060`。

## 12. 当前状态

- 计划文档已补全“综合多项目优点 + P0-P6 完整清单”，并读回核对。完整多项目借鉴清单、真实状态口径与分阶段路线见 `docs/open-source-integration-plan_zh.md`（本文 §0 的展开版）。
- `rustpbx-campaign`：已实现 Step 1-6（crate 骨架、配置/迁移/路由装配、租户鉴权、话术/AI 流程版本化与 fork、任务/目标/调用持久化、编译器、outbound SSE 消费与启动/暂停/恢复/取消、RWI WebSocket 事件接入 `rwi_ingest.rs`）。
- P0-P6 新增 crate 已全部加入 workspace：
  - `rustpbx-testkit`：互通矩阵、maturity、release gate；2026-12-16 评审整改后已升级为独立可执行 CLI（`vectors`/`gate`/`maturity`，真实 `rsipstack` parser 执行 RFC 4475/3261 向量）。
  - `rustpbx-tenant` / `rustpbx-authz`：显式租户、token 解析、scope、跨租户拒绝；数据库化并接入 campaign 控制面（SQLite+PG 实测）。
  - `rustpbx-flow`：已删除（重复的 `flow.nodes.v1` 原型；版本化 flow 统一采用 campaign `flow.v1`）。
  - `rustpbx-telemetry`：已接入主程序 CDR 质量 hook 与 `/metrics`（call_id/tenant_id/trunk 标签、有界存储、简化 MOS）。
  - `rustpbx-billing`：整数微单位 CDR 计价、HMAC 签名 webhook、quota；已在 campaign 接通并持久化（见 §16），非原型。
  - `rustpbx-edge`：独立 `rustpbx-edge` 二进制；SIP UDP/TCP/TLS 代理、扫描识别、注册限频、拓扑隐藏、RTP/SRTP 不透明中继、WebRTC HTTP/WebSocket 反代、Prometheus 指标、`/healthz`、默认 `config/edge.toml`（最小防护代理，non-goals 见综合计划）。
  - `rustpbx-traits`：已从 workspace 删除（零引用，P6 内核替换降为观察项，不预设计 trait）。
  - P6 物理拆分：`src/rwi/session/{command,request,state,tests}.rs`、`src/proxy/server/{builder,inner,runtime,contact}.rs`、`src/config/{common,recording,core,media,signaling,routing,runtime,tests}.rs`；原模块路径与导出符号不变。
- 迁移文件：`crates/rustpbx-campaign/migrations/0001_init.sql`、`0002_runtime_policy.sql`（DNC/窗口/重试/告知）、`0003_pacing_experiment.sql`（CPS 节流/频控/A-B/留存）。
- 本地原生配置：`config.toml.native`（HTTP 18080、SIP 15060、`[rwi]`、`[outbound]`、`[[realtime]]`、`[campaign]`）；临时冒烟配置 `config.toml.smoke` 使用 HTTP 18081、SIP 15061、独立 SQLite，避免占用 18080/15060。
- 修复项：campaign router 实际挂载到 `/campaign/v1`（此前误挂根路径）；Windows MSVC 构建设置 8 MB 主线程栈，避免 debug 启动栈溢出；outbound metadata 全字符串且 `flow_version_id` 为空时省略；`app_params` 全字符串。
- 验证结果：
  - `cargo +stable check --workspace`：通过（仅原有 rustls 弃用与 sipflow 未用变量警告）。
  - `cargo +stable build --bin rustpbx`：通过。
  - `cargo +stable test -p rustpbx-campaign`：48 个测试通过（30 单测含 webhook/事件幂等、scheduled 到期查询、DNC 抑制与重试退避、呼叫窗口时区/跨午夜、跨活动频控冷却、留存清理、A/B 分桶与权重、统计分臂、号码规范化、主体数据删除、时序分桶与分桶指标、AMD 归一化/语音信箱识别、预测式 pacing/弃呼率守卫、FTP URL/PASV 解析、节点流程校验、摘要提取/意图/评分、AMD+摘要+导出+范围删除；9 campaign 集成含 engine 拒绝/缺失拒绝、DNC API 与运行时策略字段/变体校验、CSV 导入/时序/主体删除、预测式 pacing/频率/告警/合规导出与节点流程、FTP 导入；9 scripts/flows 集成含业务 token 401、flow fork 跨租户、failure-webhook 鉴权、events SSE 鉴权）。
  - `cargo +stable test -p rustpbx-edge -p rustpbx-flow`：edge 17 个通过（含 RTP 多客户端回环、SRTP 策略 488、策略路径校验），flow 2 个通过。
  - `cargo +stable test -p rustpbx-testkit -p rustpbx-tenant -p rustpbx-authz -p rustpbx-flow -p rustpbx-telemetry -p rustpbx-billing -p rustpbx-edge`：以上为 2026-12-16 评审整改前记录（已移除 `rustpbx-traits`），最新结果见 §15。
  - 原生 HTTP 冒烟（18081）：健康接口、缺/错 token 401、请求体 `tenant_id` 400、话术/流程创建与版本递增、平台模板 fork、任务/目标去重、跨租户 404、启动/取消均通过。
  - campaign → outbound → 事件落库：用本地 SSE mock 验证 `call_ringing` / `call_failed` 两条事件按序写入 `campaign_call_event`。
- 状态修正（2026-12-16 复核，代码事实为准）：
  - P5 `rustpbx-edge` 已是**能跑的独立二进制**：`main.rs` 拉起 SIP UDP/TCP 代理（`proxy.rs::serve_udp/serve_tcp`）、RTP 包中继（`rtp.rs::serve_relay`）、WebRTC HTTP/WS 反代（`webrtc.rs`）、Prometheus 指标；拓扑隐藏已改写 Contact/Record-Route/Path/Via。旧表述"只是策略模型、未接入代理"作废。仍属基础版缺口：SDP body 未改写、RTP 中继为单客户端 `last_client` 模型、`srtp_required`/`webrtc_public_entry`/`prometheus_path` 三个策略字段只定义未使用、默认 `config/edge.toml` 不存在（走内置默认）。
  - P6 物理拆分**已完成**：原 `src/config.rs`、`src/proxy/server.rs`、`src/rwi/session.rs` 已删除，改为同名目录多子模块，门面 `mod.rs` 用 `pub use` 保持原路径导出符号不变。旧表述"尚未开始"作废。
  - Step 6 RWI WebSocket 事件接入**已完成**：`rwi_ingest.rs` 含连接、订阅、断线重连、事件解析与落库。
- 本轮已修复（2026-12-16，逐条补齐上文缺口）：
  - **failure-webhook 已实现**：`POST /internal/failure-webhook`（内部 token 鉴权），tenant 由 `call_id` 服务端反查（`find_call_by_any_id` 支持 campaign call id / wire id / session id），请求体带 `tenant_id` 返回 400；`campaign_webhook_event` 用 `ON CONFLICT ... DO NOTHING` 幂等落库（PG/SQLite 通用），首次投递才把 call 置 failed；幂等有单测覆盖。
  - **状态机补全**：`campaign.status` 支持 `scheduled`（`CreateCampaignRequest.start_at` 传未来毫秒，创建即 scheduled）；SSE 收到 `call_ringing`/`call_progress` 写 `campaign_call.status = ringing`；`failure_reason` 覆盖 `busy`/`no_answer`/`hangup`/`rejected`/`error`。
  - **cancel 生效**：`run_dial` 用 `tokio::select!` 把 outbound dial future 与 `cancel.cancelled()` 竞速，pause/cancel 可中断在途拨号；事件入库循环每轮检查取消。
  - **engine 校验**：`compile.rs` 拒绝非 `realtime` 的 `engine`（如 `ivr`）返回 400，不再静默编译；IVR 编译器本身仍属 §6.3 后续可选项。
  - **测试覆盖补齐**：新增业务 token 401、flow fork + 跨租户 flow 读、failure-webhook 鉴权/404/tenant_id 400、webhook 幂等单测、engine 拒绝测试。
  - **PG 兼容修复**：`campaign_call_event.id` 由 `INTEGER` 改 `BIGINT`（`Uuid::as_u128() as i64` 是 64 位，PG 的 INTEGER 是 int4 会溢出）；完整 migration 9 条 DDL 已在真实本机 PG `rustpbx` 库验证通过。
  - **.gitignore 修复**：`config/` 改 `/config/`（只忽略根运行时配置），并加 `!src/config/` 与 `!**/migrations/*.sql` 白名单——此前 `src/config/`（P6 拆分）和 campaign migration 被误忽略，`git status` 不可见，直接提交会漏文件导致编译断裂。另加 `!*.md`/`!/*.toml`/`!tests/sipp-bench/*.xml` 白名单使文档与配置可入库，sqlite/pcap 仍忽略。
  - **运行生命周期重构（2026-12-16 第二轮）**：三条同根缺口（运行态管理不完整）一次修复——① cancel/暂停在途拨号时，call 与 target 都写 `cancelled` 终态，不再留 `originating`/`calling` 孤儿行；② `run_loop` 用 `JoinSet` 等待所有在途 target 收口后才标记 `completed` 并移除 cancel token（此前提前完成 + 提前移除 token 导致 pause/cancel 对在途拨号失效）；③ `scheduled` 状态新增后台调度器 `service::run_scheduler`（每秒扫描 `start_at <= now` 的 scheduled 任务并自动 start），`start` 不再用当前时间覆盖 `start_at`（保留计划时间）。新增 `list_due_scheduled` 查询及单测。
- 本轮已补齐（2026-12-16 第三轮：兑现文档承诺 + 业界对标能力）：
  - **events SSE 兑现**：新增 `GET /campaigns/{id}/events/stream`（axum SSE + `list_events_after` 游标增量轮询 + keepalive 心跳；支持 `after_created_at`/`after_seq` 断线续传），原 JSON `/events` 仍为持久记录，SSE 不替代它。
  - **outbound 流式落库**：`outbound::dial` 从"收齐 Vec 再返回"改为逐事件回调，`service::run_dial` 收到一条即写 `campaign_call_event` 并推进 `ringing/answered` 状态；在途取消不再丢失已收到的整批事件。
  - **preset 白名单校验**：`CampaignConfig.allowed_presets`（`config.toml.native/smoke` 配 `["sales_realtime"]`），`start` 时校验 flow 版本 preset 在清单内，缺省走默认 preset 也校验。
  - **DNC 黑名单（合规）**：`campaign_dnc` 表（tenant 级，支持 `expires_at` 过期）；`POST /dnc`、`GET /dnc`、`DELETE /dnc/{phone}`；`claim_next_target` 命中 DNC 的目标置 `suppressed` 且不消耗 attempt（过期 DNC 自动失效）。
  - **呼叫时段/时区**：`campaign.call_window`（`utc_offset_minutes` + `start_minute`/`end_minute`，支持跨午夜窗口）；`run_loop` 在窗口外不取号、睡眠到窗口开启（可被 cancel 唤醒）。
  - **重试与退避**：`campaign.max_attempts` / `retry_delay_secs` + `campaign_target.next_attempt_at`；失败目标在 attempt 未用尽时回 `pending` 并退避，退避期间 `claim_next_target` 不取号。
  - **录音/合规告知**：`campaign.consent_notice`，非空时作为 instructions 首段注入（"开场必须先播报以下录音告知"）。
  - **统计可观测**：`GET /campaigns/{id}/stats` 返回 target/call 按状态计数、总 attempts、接通率、平均通话时长。
  - **事件幂等修复**：`insert_event` 主键限定正 64 位并加 `ON CONFLICT DO NOTHING`，重放/并发 seq 冲突不再导致整批事件入库失败；`compile.rs` 缺 `engine` 明确 400；`call_hangup` 仅未接通时算失败（接通后不再误记 failure_reason）。
- 本轮评估与补齐（2026-12-16 第四轮：复核"设计如此" + 补齐业界差距）：
  - **CPS 节流**：`campaign.max_calls_per_minute`（滑动 60s 窗口，超限等待并对 cancel 敏感）。
  - **跨活动频控**：`campaign.contact_cooldown_secs`，同租户任意活动对同一号码在冷却期内延期（target 保持 pending 并设置 `next_attempt_at`），不直接抑制。
  - **话术 A/B 实验**：`variant_b = { script_version_id, flow_version_id?, weight(1..99) }`；按 `campaign_id:phone` FNV-1a 哈希确定性分桶，重试保持同臂；call 行记录 `arm`，outbound metadata 带 `experiment_arm`，`/stats` 输出 `arms` 分臂接通率。
  - **留存清理**：`campaign.retention_days`，scheduler 每分钟清理到期活动的 call/event（0 关闭）。
  - **edge 不合理设计修正**：RTP 中继改多客户端学习表（见 §13.1）；`srtp_required`/`webrtc_public_entry`/`prometheus_path` 三个空转策略字段真正生效；`rustpbx-flow` schema 改名 `flow.nodes.v1` 消除与 campaign `flow.v1` 冲突。
- 仍遗留（非代码缺陷 / 后续可选）：
  - 真实 SIP 外呼端到端：本机 `18080` 由 WSL/Docker 端口转发占用，未强行接管；冒烟实例的未注册号码外呼在 Windows 上报 UDP 10049，未产生真实 SIP 事件（环境阻塞）。
  - 业界能力后续路线见 §13（拨号模式与动态 pacing、AMD、话术 A/B、通话后摘要与质检、CSV 导入、STT 转录、IVR 及 edge 基础版缺口）。
- 数据库（2026-12-16 切换）：`config.toml.native` 主库与 campaign 均改为本机 PostgreSQL `postgres://postgres:123456@127.0.0.1:5433/rustpbx`；已建 `rustpbx` 空库，主库由 SeaORM `create_db`、campaign 由 `sqlx::migrate!` 在启动时自动建表。原 sqlite 数据未迁移。`config.toml.smoke` 仍用 `rustpbx_test` 库。
- 工具链备注：当前会话使用 `C:/Users/Administrator/.rustup` 的 stable 1.100.1（`cargo +stable`）。`E:/rustup` 的 1.96.1/1.98.1 存在但 `libcore` 只有元数据 stub，编译报 `can't find crate for std`，未用于构建。
  - 2026-12-16：D 盘曾满（151G/151G，0 可用）导致 test 编译报 `磁盘空间不足 os error 112`；已把 `CARGO_TARGET_DIR` 改到空间充足的 `F:/rustpbx_target`。
  - 全新 target 全量重编时，`rustc` 处理 `rustpbx` 这个超大 lib crate 会崩 `STATUS_STACK_BUFFER_OVERRUN (0xc0000409)`（编译器自身栈不足，非代码问题；D 盘旧缓存命中时不触发）。规避：`RUST_MIN_STACK=268435456`（256MB）+ `CARGO_BUILD_JOBS=1`。命令：`export CARGO_TARGET_DIR=F:/rustpbx_target RUST_MIN_STACK=268435456 CARGO_BUILD_JOBS=1 && cargo +stable check --workspace`。

## 13. 业界对标矩阵与后续路线（2026-12-16 调研）

调研对象：Genesys Cloud / Five9 / NICE CXone / Amazon Connect / Twilio Flex / Google CCAI / 阿里云 / 腾讯云 / VICIDIAL / Asterisk AMD 等。本项目是没有人工坐席池的"AI 实时语音坐席外呼"，下文"坐席"转译为"可用 realtime AI 会话槽位"。

| 能力 | 业界做法 | 本项目现状 |
|---|---|---|
| 拨号模式 | Predictive/Progressive/Power/Preview/Agentless（Genesys 6 种、Five9 4 种、AWS outboundMode tagged union） | **已实现** `dial_mode=progressive|predictive`：progressive 固定 `max_concurrent`；predictive 按滚动窗口接通率放大并发（`1/answer_rate`，上限 `predictive_max_factor` 1..=5），滚动弃呼率超过 `max_abandon_rate_pct` 自动降级回 1×；`GET /campaigns/{id}/pacing` 输出实时决策、窗口统计与 pacing 事件 |
| 名单与频控 | CSV/FTP 导入、号码规范化、跨活动去重、List Penetration、时区/频次上限 | **已实现** 跨活动频控 `contact_cooldown_secs`；JSON 批量导入 + 活动内 phone UNIQUE + `POST /campaigns/{id}/targets/csv`（RFC4180）+ `POST /campaigns/{id}/targets/ftp`（被动模式 FTP，10MiB 限制/超时）+ E.164 号码规范化；`/stats` 提供 `list_penetration`（总呼叫/接通数）与 cooldown/退避延迟目标数；`GET /campaigns/{id}/frequency` 可视化当前受频控/退避延迟的目标 |
| DNC / 呼叫时段 / 时区 | 号码级时区窗口（FCC 8:00-21:00 当地）、DNC 列表与过期、频次上限 | **本轮已实现** tenant DNC（含过期）+ 活动级 `call_window`（含时区偏移、跨午夜） |
| 并发/节流 | 弃呼率滚动 30 天 ≤3%（FCC）、2.5% 自动降级 1× / 2.0% 恢复、CPS/并发限速、answer detection 排除机器接听 | **已实现** `max_calls_per_minute` 滑动 60s 节流 + 动态并发上限 + 滚动弃呼率守卫（`pacing_window_secs`/`abandon_window_secs`/`max_abandon_rate_pct`，超阈值自动 1× 并发）；被取消且已振铃/接通的呼叫记 `abandoned=1`；AMD 机器接听标记为 `machine` 且目标不再重试 |
| AMD 真人/答录机 | Asterisk `AMD()`、流式 AMD WebSocket、voicemail drop | **已实现** AMD 闭环：显式 RWI `amd_result`/`call_amd_result` 事件、`POST /campaigns/{id}/calls/{call_id}/amd` 上报、realtime `transcript_final` 语音信箱关键词启发式识别；`machine` 使目标进入终态 `machine`（不重试/不占 AI 会话槽）并按 `voicemail_drop` 记录 `voicemail_drop` 事件 |
| AI 外呼/话术 | 打断 barge-in、意图路由、转人工带摘要、通话后总结（Bedrock/Contact Lens）、全局节点退出 | **已实现** 话术版本 + 模板插值 + realtime preset + A/B 实验 + 节点式流程（`nodes[]` + `transitions`/`next`/`end` + `global_exit`，校验引用完整性并编译为节点驱动 instructions，`compile::simulate_flow` 可模拟路径）+ 通话后 `campaign_call_summary`（转写提取、摘要、意图标签、0-100 质检分；默认离线启发式，可配服务端 `summary_llm_url/model/api_key` 走 LLM，凭据仅服务端配置） |
| 合规 | 录音同意（开场播报）、留存与删除权、TCPA/GDPR | **已实现** `consent_notice` 首段注入 + `retention_days` 过期清理 + `DELETE /campaigns/{id}/targets/{phone}` 按号删除 + `DELETE /campaigns/{id}/data?from&to` 按时间范围删除 call/event/summary + `GET /campaigns/{id}/export?from&to` 合规导出 targets/calls/events/summaries |
| 可观测 | 实时看板、CDR 聚合、A/B 话术、质检评分 | **已实现** `/stats`（含 `arms`、`abandon_rate`、`machine_calls`、`list_penetration`、频控/退避延迟数）+ SSE 事件流 + `/timeseries`（每桶 calls/answered/failed/answer_rate/retries/abandoned/abandon_rate/machines/rate_limited/pacing_events）+ `/pacing` + `/alerts`（弃呼率超限/低接通率/限流/延迟目标告警）+ 通话摘要/意图/质检评分 |
| 重试/调度 | Attempt Controls（上限+间隔+按结果 Recall）、回调、最佳时段 | **本轮已实现** `max_attempts` + `retry_delay_secs` 退避 + `start_at` 自动调度 |

### 13.1 "设计如此"逐项复核（2026-12-16 第二轮评估结论）
- **edge RTP `last_client` 单客户端模型 → 判定不合理，已改设计**：行业 SBC 的 RTP 中继是 symmetric RTP + 地址学习，且一个 listener 可能服务多个端点/发生 NAT 端口漂移。改为多客户端学习表（空闲 60s 过期、上限 64、上游包扇出到所有活跃客户端；新源自动学习），补 UDP 回环测试验证双客户端都收到上游回包。
- **edge 三个策略字段空转 → 判定不合理，已落地**：`prometheus_path` 真正决定指标路由（validate 强制以 `/` 开头）；`webrtc_public_entry=false` 时 `/webrtc*` 返回 404；`srtp_required=true` 时带明文 SDP (`RTP/AVP` 无 `crypto`) 的 INVITE 直接回 `488 Not Acceptable Here`，并新增 `edge_srtp_rejected_total` 指标（含单测）。
- **`rustpbx-flow` 与 campaign 的 `flow.v1` schema 同名冲突 → 判定不合理，已改名**：`rustpbx-flow` 的原型节点流 schema 改为 `flow.nodes.v1`，避免与 campaign 的 `flow.v1`（realtime 预设编译模型）混淆。
- **P0-P6 独立 crate 未接线 → 已收口**：`rustpbx-traits` 已从 workspace 删除（零引用、P6 内核替换降为观察项）；`rustpbx-tenant`/`rustpbx-authz`/`rustpbx-billing` 已成为 campaign 控制面的真实依赖；`rustpbx-testkit` 已可作为独立门禁 CLI 运行；`rustpbx-telemetry`/`rustpbx-flow` 仍为原型级 crate，未接主链路（按综合计划 Phase 1b 逐个决策：接真实 adapter 或删除，不长期零引用挂 workspace）。
- **IVR 确定性编译器（`engine="ivr"`）→ 维持不做**：外呼产品线当前只承诺 realtime AI 坐席；节点式流程编排已通过 `flow.v1` 的 `nodes[] + global_exit` 在 realtime 引擎落地（节点驱动 instructions + 路径模拟），不引入独立 IVR 引擎。
- **未识别 RWI 事件原样落库 → 保持**：`call_hangup` 失败语义已收窄为"未接通才失败"；未知事件保留数据不丢。
- **本轮补齐（2026-12-16）**：号码 E.164 规范化（`normalize_phone`/`validate_phone`，targets/DNC 入口统一校验，存库前规范化）；CSV 名单导入 `POST /campaigns/{id}/targets/csv`（RFC4180 引号/逗号/转义/CRLF/BOM，phone/mobile/number 列识别，额外列入 `vars_json`，无效行计入 `skipped`）；按号主体数据删除 `DELETE /campaigns/{id}/targets/{phone}`（同租户同活动删除 targets/calls/events 并返回三表计数）；时序指标 `GET /campaigns/{id}/timeseries`（参数校验与 1000 桶上限）。
- **全量补齐（2026-12-16 第三轮）**：以上 §13.2 六项全部落地——预测式 pacing/弃呼率守卫 + AMD 闭环（RWI/API/转写启发式，machine 终态与 voicemail_drop 事件）；节点式流程（`nodes[] + global_exit` 校验/编译/模拟）；通话后摘要/意图/质检（`campaign_call_summary`，服务端可选 LLM）；FTP 导入 + `list_penetration` + `/frequency` 可视化；按时间范围删除与 `/export` 合规导出；`/timeseries` 扩展退避/节流/弃呼/机器指标 + `/alerts` 告警。迁移 `0004_full_capability.sql`。

### 13.2 当前状态（六项全部完成）
1. **预测式 pacing / 弃呼率控制 + AMD**：已完成（campaign 配置项、`/pacing`、`/alerts`、AMD API/RWI/转写识别、machine 分流与 voicemail_drop）。
2. **节点式话术流程编排**：已完成（`nodes[]` 意图转移/顺序 next/end、`global_exit` 全局退出、引用完整性校验、节点 instructions 编译、路径模拟）。
3. **通话后摘要 / 意图标签 / 质检评分**：已完成（`campaign_call_summary`、自动/手动生成、启发式 + 服务端 LLM 可选）。
4. **名单导入增强**：已完成（FTP 被动模式导入、`list_penetration` 指标、`/frequency` 频控可视化）。
5. **数据主体删除与合规导出**：已完成（按号删除、按时间范围删除、`/export` 导出）。
6. **可观测时序化**：已完成（扩展 `/timeseries` 桶指标、`/pacing`、`/alerts` 看板告警）。

## 14. 生产化改造（2026-12-16 第四轮：控制面数据库化与双数据库验证）

本轮按"生产级产品而非原型"要求，先把 campaign 控制面身份/权限/审计从内存配置升级为数据库驱动，并打通 SQLite + PostgreSQL 双后端实测：

- **租户/token/审计持久化（`rustpbx-tenant`）**
  - 新增版本化幂等 schema：`control_schema_migrations`、`control_tenant`、`control_api_token`、`control_audit_log`、`control_id_seq`（`ensure_schema` 逐版本事务执行，PostgreSQL/SQLite 通用）。
  - `TenantStore`：租户列表/查询/创建（`control_id_seq` 事务内递增分配 id）/更新（平台租户 1 禁止禁用）、token 签发（`pbx_<uuid><uuid>`，仅存 SHA-256 `token_hash` + `token_prefix` + `token_last4`，支持 `expires_at`）、bootstrap 种子写入（`ON CONFLICT (token_hash) DO NOTHING`，撤销后重启不复活）、认证（拒绝吊销/过期/租户禁用，节流更新 `last_used_at`）、token 列表/吊销、审计插入与游标分页查询（租户隔离）。
- **scope 体系（`rustpbx-authz`）**
  - 新增 scope 常量与校验：`campaign:read/write/admin`、`tenant:read/write`、`token:read/write`、`audit:read` 等；未知 scope 在签发时拒绝。
- **campaign 鉴权/管理面**
  - 删除 `[campaign.tokens]` 明文映射；配置改为 `[[campaign.bootstrap_tokens]]`（仅首次引导写入数据库，校验重复/未知 scope/过期时间须在未来）。
  - 鉴权中间件：数据库 token 解析 → 方法+路径 scope 校验 → 注入 principal → 所有非 GET 请求落审计（含响应状态码，不记录明文/hash）。
  - 新增管理接口 `/admin/me`、`/admin/tenants`（列表/创建/修改）、`/admin/tenants/{id}/tokens`（列表/签发/吊销）、`/admin/audit`；平台租户专属写操作、跨租户访问 403、租户禁用后全部 token 拒绝。
  - 签发响应仅返回一次明文 token；列表/审计不返回明文或哈希。
- **sqlx AnyPool 双数据库兼容**
  - `rustpbx-tenant::any_sql`：按连接 URL 判定方言，SQLite 保持 `?`，PostgreSQL 自动把占位符改写为 `$1..$N`（处理字符串字面量），并提供 `query/query_as/query_scalar` 统一入口；campaign 全部 SQL 已切到该入口。
  - campaign 迁移 0001–0004 的所有数值列由 `INTEGER` 统一为 `BIGINT`（修复 PostgreSQL int4 在毫秒时间戳、64 位事件 id 上溢出）；`INSERT OR IGNORE` 改为通用的 `ON CONFLICT (...) DO NOTHING`；统计聚合 `SUM`/`AVG` 增加 `CAST(... AS BIGINT)` / `CAST(... AS DOUBLE PRECISION)`（PostgreSQL 的 `SUM/AVG` 返回 NUMERIC，Any 驱动不支持）。
- **配置**：`config.toml.native` 使用本机 PostgreSQL `rustpbx`；`config.toml.smoke` 使用 `rustpbx_test`；两者均为三组 `[[campaign.bootstrap_tokens]]`（平台全 scope + demo 租户 2/3 读写）。生产部署时需替换示例 token 并限制配置文件权限。
- **验证结果（2026-12-16）**
  - `cargo test -p rustpbx-testkit -p rustpbx-tenant -p rustpbx-authz -p rustpbx-campaign -- --include-ignored`（`RUSTPBX_TEST_POSTGRES_URL=...`）：最新结果见 §15（第五轮整改后控制面管理写审计已同事务）。
  - SQLite 内存库测试与 PostgreSQL 真实库测试均通过；campaign 迁移包含 `_sqlx_migrations` 在 PG 上从空库重建验证通过。
- **仍未完成 / 不在本轮范围**
  - `rustpbx-flow` 已删除（统一 campaign `flow.v1`）；`rustpbx-telemetry` 已接入主程序 CDR 质量 hook 与 `/metrics`（`src/telemetry.rs`、`crates/rustpbx-telemetry`，有界质量存储 + 简化 MOS）；`rustpbx-billing` 已接入 campaign 外呼计费闭环（见 §16）；`rustpbx-testkit` 已可独立运行门禁但外部 SIP 对端/RFC 7501/7502 性能基线仍待做；`rustpbx-traits` 已删除。
  - campaign 运行态 `runs` 取消令牌仍为进程内 `Mutex<HashMap>`（单实例部署语义）；真实 SIP 端到端仍需环境可用时验证。

## 15. 外呼与 AI 外呼文档评审整改（2026-12-16 第五轮）

- **审计与业务同事务**：`rustpbx-tenant` 新增 `AuditEntry` 与 `create_tenant_with_audit` / `update_tenant_with_audit` / `issue_token_with_audit` / `revoke_token_with_audit`，业务 SQL 与 `insert_audit_in_tx` 共用同一事务；campaign 管理 handler 调用这些方法并通过响应扩展 `AuditWritten` 通知中间件跳过重复审计。业务/审计任一失败则整体回滚；业务失败（4xx/5xx）仍由中间件补记失败审计（含状态码）。审计 detail 不记录明文 token/hash。
- **测试证据**：
  - `crates/rustpbx-tenant/src/lib.rs`：新增 `mutation_and_audit_commit_atomically`（DROP 审计表后创建租户回滚）；PG ignored 用例 `postgres_schema_and_token_roundtrip` 覆盖审计同事务更新。
  - `crates/rustpbx-campaign/tests/tenant_security.rs`：新增 `admin_mutations_audit_atomically_without_duplicates_or_secrets`（管理写操作各只一条审计、400 失败有审计、吊销审计含 token_id、无明文/哈希泄露）。
  - `crates/rustpbx-testkit`：可执行门禁 CLI（`vectors`/`gate`/`maturity`），8 条 RFC 4475/3261 向量由真实 `rsipstack` parser 执行；lib 5 + CLI 2 测试通过。
  - `crates/rustpbx-edge`：默认 `config/edge.toml` 入库、SIP-TLS/HTTPS 监听、`/healthz`、Prometheus 健康检查指标；23 项测试通过（含明文/TLS `/healthz` 与 TLS 证书校验）。
  - 主工程 `cargo check -p rustpbx` 通过（仅有原有 rustls 弃用与 sipflow 未用变量警告）。
- **本轮实测命令与结果**（本机环境参数见综合计划附录 10）：
  - `cargo +stable test --offline -p rustpbx-testkit -p rustpbx-edge -p rustpbx-tenant -p rustpbx-authz -p rustpbx-campaign -- --include-ignored`（`RUSTPBX_TEST_POSTGRES_URL=postgres://postgres:123456@127.0.0.1:5433/rustpbx_test`）：全部通过；campaign 32 单测 + 9 campaign 集成 + 9 scripts/flows 集成 + 6 tenant_security 集成 = 56；tenant 8（含 PG）；edge 23；testkit 7（lib 5 + CLI 2）；authz 2。
- **清理**：`rustpbx-traits` 已从 workspace 与仓库删除（确认零引用）；不预设计 SIP/RTP 替换 trait，P6 内核替换降为基准观察项。
- **剩余**：主程序既有 console 业务表行级租户隔离与写操作审计同事务（G-01/G-02）已落地（§8.11）；G-12 的 flow 调用期运行后端节点执行已接入主链路（内联 `ivr` 树定义）；G-15 的 SIP ladder/SIP+RTCP 抓包与 pcap 下载已实现（`sipflow` crate `pcap.rs`/`ladder.rs` + console `/sipflow/ladder/{call_id}`、`/sipflow/pcap/{call_id}`）；外部 SIP 对端互通与公网/外部对端外呼环境（C-02 本机 loopback 已通过，§19）；零引用原型 crate 门禁已由 `scripts/check_unused_crates.py` 接入 CI lint job；C-01/C-05/C-06/C-07/C-08/C-10/C-11 已落地（§18）。详见 `docs/open-source-integration-plan_zh.md` §8.7/§8.14 与 Phase 1b。

## 16. 计费/mediation 闭环（2026-12-16 第六轮）

- **`rustpbx-billing` 加固**：金额改为整数微单位（`MICROS_PER_UNIT=1_000_000`），彻底移除浮点计价；`RateRule` 支持连接费/最小计费时长/计费步长/币种并做规则校验；按最长前缀匹配，未接通零时长 CDR 不收费；配额校验防负数与溢出；`SignedEnvelope::verify` 使用 HMAC 常量时间验签并校验签名编码。
- **schema**：`0005_billing.sql` 建 `billing_rate_rule`（租户级费率规则，唯一 `(tenant_id, trunk, called_prefix)`）、`billing_quota`（`limit_micros`/`used_micros`）、`billing_cdr`（冻结 CDR，唯一 `(tenant_id, campaign_call_id)` 幂等）、`billing_webhook_outbox`（签名发件箱，含 attempts/next_attempt_at/last_error/delivered_at）；`0006_quota_reservation.sql` 为 `billing_quota` 增加 `reserved_micros`；`0007_billing_windows_tiers.sql` 为 `billing_rate_rule` 增加 `timezone_offset_minutes`/`time_windows_json`/`tiers_json`；`0008_webhook_subscriptions.sql` 建 `billing_webhook_subscription`（租户级 webhook 订阅，同租户 URL 唯一，存 `secret`/`event_types_json`/`active`）与 `billing_webhook_delivery`（逐订阅投递行，唯一 `(tenant_id, outbox_id, subscription_id)`，独立 `attempts`/`next_attempt_at`/`last_error`/`delivered_at`）；`0009_billing_cdr_source.sql` 为 `billing_cdr` 增加 `source`（`campaign|pbx`，默认 `campaign`）与 `(tenant_id, source, created_at)` 索引。
- **真实外呼路径接入**：`run_dial` 从 SSE 事件记录真实 `answered_at`/`ended_at` 并写回 `campaign_call`；接通终态调用 `billing::settle_answered_call` 在一个事务内插入冻结 CDR + 累加配额 + 写签名 outbox；重复调用返回已有 CDR 不重复扣费；事务失败整体回滚。
- **主 PBX CDR 汇入**：`src/callrecord/billing_hook.rs` 的 `PbxBillingHook` 在 `[billing].enabled` 时注册到 `CallRecordHook`（独立于 `[campaign]`；`[campaign].enabled` 且无 `[billing]` 时保持原挂载；`billing.database_url` 可回退 `[campaign].database_url`，webhook 字段可覆盖），对每条归属本进程的完成通话记录调用 `billing::settle_pbx_call` 写冻结 CDR（`source=pbx`、`campaign_id=pbx`、`campaign_call_id=pbx:<call_id>:<start_ms>`，幂等重放不重复扣费；未接通呼叫记录但 `duration_secs/billable_secs/amount_micros` 为 0）；租户取通话元数据 `tenant_id`，缺失时回落 `billing.tenant_id`/`campaign.pbx_billing_tenant_id`（默认 1，须为正数）；属于 campaign 的呼叫（按 `campaign_call` 的 call id / wire id / session id 查询 `campaign_call_owner`）跳过，避免与 campaign 结算重复计费。
- **配额执行与并发预留**：`start`（含 resume/scheduler）在配额耗尽时返回 402 `quota_exceeded`；`run_loop` 每次取号前检查配额，耗尽后记录 `quota_exhausted` pacing 事件、停止新拨号并将会话置为 `paused`（在途呼叫正常收口/结算）。取号后、拨号前按 `campaign.billing_reservation_secs`（默认 60，0 关闭，上限 3600）用 `billing::reservation_estimate`（对匹配规则取时间段/阶梯的最大费率估算，避免低估）原子预占 `billing_quota.reserved_micros`（`used + reserved + amount <= limit`）；预占失败则 `release_claimed_target` 把目标退回 pending 且不计 attempt，记录 `quota_exhausted` 并暂停；调用任务结束后（无论成功/失败/取消）`release_quota` 释放预留，实际接通结算再累加 `used_micros`，等价于“多退少补”。`QuotaRecord.remaining_micros`/`exhausted` 已计入 `reserved_micros`。
- **时间段/阶梯费率**：`RateRule` 新增 `timezone_offset_minutes`（-840..=840）、`time_windows`（`start_minute`/`end_minute`，支持跨午夜；按接通时刻命中第一条匹配窗口的费率/连接费，无命中回落基础费率）、`tiers`（按可计费时长分段，`from_secs` 首档必须为 0 且严格递增）；校验失败返回 400；`RateRuleRecord` 通过 `time_windows`/`tiers` JSON 字段读写。
- **管理 API（`billing:read`/`billing:write` scope）**：`GET/POST /billing/rate-rules`、`DELETE /billing/rate-rules/{id}`、`GET/PUT /billing/quota`、`GET /billing/cdrs?campaign_id&limit`、`GET /billing/reports/usage?from_ms&to_ms&group_by=trunk|day`、`GET /billing/mediation/export?campaign_id&from_ms&to_ms&limit&format=csv|json`、`GET /billing/outbox?status&limit`、`POST /billing/outbox/{id}/retry`、`GET/POST /billing/webhook-subscriptions`、`PATCH/DELETE /billing/webhook-subscriptions/{id}`、`GET /billing/webhook-deliveries?status&subscription_id&limit`、`POST /billing/webhook-deliveries/{id}/retry`；非 GET 走既有审计中间件。订阅列表/创建/修改响应不返回密钥；同租户 URL 冲突 409；停用/删除订阅会取消未投递的 pending 投递（置 `dead_letter` 并保留审计行）。报表按中继或 UTC 日聚合调用数/计费秒/金额；mediation 导出 CSV 固定列顺序（UTF-8、`Content-Disposition`、`Cache-Control: no-store`，最多 10000 行）或 JSON。接受端验签/幂等/重试契约见 `docs/billing-mediation-contract_zh.md`。
- **签名 webhook 投递**：租户级多订阅（`billing_webhook_subscription`/`billing_webhook_delivery`）在每次接通结算的同一事务内，对 `active=1` 且 `event_types` 含 `cdr.frozen` 的订阅各写一行 `pending` 投递并用该订阅自己的 `secret` 签名；后台 worker 每 5s 扫描到期 pending 行（无论 legacy URL 是否配置），POST `SignedEnvelope` 并带 `x-rustpbx-signature`/`x-rustpbx-event`/`x-rustpbx-delivery` 头；2xx 置 `delivered`，失败按指数退避重试，达到 `billing_webhook_max_attempts` 置 `dead_letter`，可经管理 API 手动重试。实例级 legacy 单接收端 `campaign.billing_webhook_url` + `billing_webhook_secret` 保留兼容（写 `billing_webhook_outbox` 并同规则投递）。
- **摘要/转写脱敏与 handoff 节点**：`CampaignConfig.redact_pii`（默认 true）在转写持久化、提交 LLM 和摘要前将手机号/长数字证件号掩码为 `[phone]`、邮箱为 `[email]`（保留日期格式）；流程节点支持 `type="handoff"` + 必填非空 `target`，校验、编译为转人工 instructions，并在 `simulate_flow` 输出 `handoff:<target>`。
- **测试证据**：`crates/rustpbx-billing/src/lib.rs` 8 项单测（含时间段跨午夜/时区与阶梯分段）；`crates/rustpbx-campaign/src/lib.rs` 33 项单测（含 `summary::tests::redacts_phone_email_and_long_identifiers`）；`crates/rustpbx-campaign/tests/billing.rs` 10 项集成测试（管理 API/scope 403/校验/quotas 与 402、真实本地外呼 SSE 接通→CDR→配额→验签 webhook→用量报表/mediation JSON+CSV 导出、结算幂等+缺表回滚、outbox 失败重试→dead_letter→手动重试→验签投递、并发配额预留不超额与释放、时间段/阶梯规则持久化与结算及非法 API 400、租户级订阅 CRUD/校验/跨租户隔离、多订阅扇出逐订阅验签/重试/DLQ、停用/删除订阅取消 pending 投递、主 PBX CDR 结算 `source=pbx`/幂等/未接通零收费/归属查询；含 `/campaign/v1` 嵌套挂载下的 `/billing` scope 识别）；`tests/campaign.rs::node_flow_compiles_validates_and_simulates` 覆盖 handoff 节点校验/编译/模拟；`tests/tenant_security.rs::postgres_migrations_auth_and_campaign_flow` 在 PG 上验证 0005–0009 迁移与计费 SQL。
- **回归结果（2026-12-17 电话节点 + MCP 批次）**：最新 `cargo +stable test --offline -p rustpbx-campaign -- --test-threads=1` 通过 74 项 + 1 ignored PG（36 单测 + 10 billing + 9 campaign + 2 mcp + 12 scripts_flows + 5 tenant_security）；新增 `compile::tests::telephony_nodes_validate_compile_and_simulate`、`compile::tests::telephony_nodes_reject_invalid_configurations`、`tests/scripts_flows.rs::telephony_flow_nodes_validate_and_simulate_via_api` 覆盖 `ivr_menu`/`queue`/`ring_group`/`pickup`/`voicemail`/`park`/`record`/`webhook`/`goto` 的配置校验（含未知引用/DTMF 键/超时范围/`url` 字段拒绝/goto 环）、编译指令文本渲染、确定性模拟与跨租户 404；新增 `tests/mcp.rs` 2 项覆盖 JSON-RPC 握手/通知 202/错误码/按 scope 过滤工具、10 个工具租户隔离执行、`tenant_id` 参数拒绝、只读 token 调写工具 403、campaign 生命周期与跨租户拒绝；`crates/rustpbx-telemetry` 4 项通过（含 OTLP JSON gauge/转义/int64 字符串/空样本/时钟回退收敛）；主程序 `cargo +stable test --offline -p rustpbx --lib telemetry::tests -- --test-threads=1` 通过 6 项（主程序 `src/telemetry.rs` 5 项与原有 `sip_telemetry` 1 项），`--lib addons::observability::config::tests` 通过 2 项（OTLP 配置默认值/解析）；`python scripts/check_unused_crates.py` 通过（15 个 workspace crate 全部可达，合成孤立 crate fixture 退出码 1）；`cargo +stable check --offline -p rustpbx` 通过（仅既有 rustls 弃用与 sipflow 未使用变量警告）；PG 重建用例（`tenant_security.rs`）历史已验证 `0005`–`0009`；`cargo +stable check --offline -p rustpbx-campaign` 通过。既有全量回归（2026-12-16）：authz 2、billing 8、tenant 8（含 PG）通过；CI `.github/workflows/ci.yml::module-gates` 已加入模块测试与 `rustpbx-testkit gate --allow-unverified`，lint job 已加入 `scripts/check_unused_crates.py`。

## 17. 业界差距对账与补齐计划（2026-12-16 固化）

本节把“campaign 与业界是否还有差距”的两次对账结论固化，避免把 §13 已完成的六项误读为“外呼产品线与业界无差距”。总表见 `docs/open-source-integration-plan_zh.md` §8.8（G-01–G-23），本节只列外呼/AI campaign 线剩余项。

### 17.1 已完成部分（不再重复排期）

- 业界对标矩阵六项：预测式 pacing/弃呼率守卫 + AMD 闭环、节点式流程、通话后摘要/意图/质检、CSV/FTP 名单导入与频控可视化、按号/按范围删除与合规导出、时序指标/告警/SSE。
- 控制面数据库化（租户/token/审计/scope/管理 API/审计同事务）与 SQLite+PG 实测。
- 计费/mediation 闭环（冻结 CDR、主 PBX CDR hook 汇入、整数微单位、费率、配额、并发配额预留、时间段/阶梯费率、用量报表、mediation CSV/JSON 导出、租户级多 webhook 订阅与接收端 webhook 幂等契约、HMAC 签名 webhook outbox 重试/DLQ）。
- 摘要/转写 PII 脱敏（手机号/邮箱/长数字证件号）与流程 handoff 节点（校验/编译/模拟）。
- 流程版本化收口：版本只追加不可变、`/flows/{id}/rollback` 追加新版本回滚、`/flows/{id}/simulate` 确定性路径模拟（含 `simulated_now_ms`）、`schedule` 节点营业时段/星期/节假日路由（校验/编译/模拟）。
- 电话节点与 MCP：`ivr_menu`/`queue`/`ring_group`/`pickup`/`voicemail`/`park`/`record`/`webhook`/`goto` 节点校验/编译/模拟（webhook 仅引用配置集成名拒绝 `url`，goto 检测环）；组织级 MCP 服务器 `POST /campaign/v1/mcp`（JSON-RPC 2.0，10 个工具，按 token 租户隔离、逐工具 scope、`tenant_id` 参数拒绝）。
- 其余工程项：运行生命周期（pause/cancel 收口、scheduled 调度器）、CSV RFC4180、E.164 规范化、合规告知/留存清理、A/B 实验、跨活动频控、CPS 节流。

### 17.2 剩余差距清单

| 编号 | 差距 | 当前状态 | 优先级 | 补齐动作 | 验收标准 |
|---|---|---|---|---|---|
| C-01 | preview/power/agentless 拨号模式未实现（仅 progressive/predictive） | `[已接入]` | P2 | `DialMode` 五模式（`progressive`/`predictive`/`preview`/`power`/`agentless`），`CampaignConfig.enabled_dial_modes` 默认仅 progressive/predictive，未启用 400 拒绝；preview 不自动取号、`POST /campaigns/{id}/targets/{target_id}/dial` 手动拨号一次后不可重复；power/agentless 固定并发；pacing 返回 `auto_dial` | 每种已启用模式有状态机与集成测试（`tests/campaign.rs::dial_modes_require_enablement_and_preview_uses_manual_dial_state`），未启用模式 400 拒绝 |
| C-02 | 真实 SIP 外呼端到端（本机 loopback/SIPp 闭环已通过；公网运营商对端待外部环境） | `[已接入]` | P0 | 新增 `scripts/campaign_outbound_loopback.sh`（+ `.py`）：随机空闲端口 + 临时 SQLite + Docker/本机 SIPp UAS + 真实 `rustpbx` 进程，`/ami/v1/outbound/dial` SSE → 真实 SIP INVITE/180/200/ACK/RTP/BYE → post-answer webhook → Console CDR → campaign billing；修复 loopback 暴露问题：webhook `hangup` 指令不发挂断、originate CDR 缺 trunk 归属、`called_number` 为 SIP URI 导致费率前缀不匹配、scheduler 首次 tick 迁移未建表 | 可重复脚本退出 0 + `target/campaign-outbound-loopback/report.json`（两次连续通过，见 §19）；不占用 5060/常用端口；公网运营商/外部对端验收按指南第 7 项环境补测 |
| C-03 | ~~并发拨号额度预留未做，接通结算后扣减可能短暂超额~~ 已完成：`billing_quota.reserved_micros` + 拨号前预占 + 调用收口后释放 + 退回目标/暂停逻辑 | `[已接入]` | P0 | 取号/拨号前预占额度，结算时多退少补，取消/失败释放预占 | 并发用例证明 used+reserved 不超 limit；取消/失败可释放（`billing.rs::quota_reservation_blocks_concurrent_overrun_and_releases`；PG 预留/释放用例） |
| C-04 | ~~主 PBX 全量 CDR 未汇入 billing，PG 计费集成用例未补~~ 已完成：`0009_billing_cdr_source.sql` 增 `billing_cdr.source`（`campaign|pbx`）与索引，`billing::settle_pbx_call` 幂等冻结 PBX CDR（未接通零收费）；`src/callrecord/billing_hook.rs::PbxBillingHook` 在 `[billing].enabled` 时注册到 `CallRecordHook`（独立于 `[campaign]`，`database_url` 可回退 campaign），按元数据 `tenant_id`（缺失回落 `billing.tenant_id`/`campaign.pbx_billing_tenant_id` 默认 1）入账并跳过 `campaign_call_owner` 命中的 campaign 呼叫；PG 重建/计费用例已补 | `[已接入]` | P0 | 主 PBX CDR 钩子已接入；后续如扩多实例需保证每通话仅一次归属结算（当前幂等键 `pbx:<call_id>:<start_ms>` + 租户隔离保障） | 非 campaign 呼叫能生成 `source=pbx` 冻结 CDR、幂等重放不重复扣费、未接通零收费、campaign 呼叫不重复计费（`billing.rs::pbx_cdr_settles_with_source_idempotency_and_owner_lookup`、PG `tenant_security.rs::postgres_migrations_auth_and_campaign_flow`、`cargo check -p rustpbx` 通过） |
| C-05 | STT 转写、TTS 厂商配置、Prompt TTS 未做 | `[已接入]` | P1 | `[ai]` 服务端目录（LLM/STT/TTS provider，超时/默认项/唯一名校验、Debug 脱敏）；租户选择表 `rustpbx_tenant_ai_settings`；`GET/PUT /console|/api/settings/ai`、`POST /settings/ai/prompt-tts`、`POST /settings/ai/transcribe`；解析顺序租户选择→服务端默认，未配置 503、上游失败 502，密钥不出现在响应/日志/审计 | provider 配置/切换/超时降级测试（`console::handlers::ai::tests::{ai_settings_roundtrip_validates_isolates_and_hides_secrets,prompt_tts_and_transcribe_fall_back_and_never_leak_secrets}`；`ai::tests` 14 项含 openai 协议/回退） |
| C-06 | 打断（barge-in）、turn detection、转人工带摘要未完整落地；handoff 节点已落地 | `[已接入]` | P1 | `OpenAiRealtime` session.update 配置 `turn_detection=server_vad`；bridge 收到 `speech_started` 时 mute playout（`EgressSource::Silence`）+ `response.cancel` + 广播 `barge_in`，`speech_stopped` 恢复；会话侧消费者在 `function_call`（`handoff`/`transfer_to_human` 等）调用 `call::realtime::handoff::parse_handoff_call` 解析 target/summary（缺省由最近转写折叠），广播 `realtime_event{kind:"handoff", data:{target,summary,reason,transcript}}` 并对 caller 腿执行 `CallCommand::Transfer`，随后关闭 bridge | 节点流程模拟（已完成）；真实/回环音频验证与转人工摘要由 `call::realtime::handoff::tests` 5 项 + `call::realtime` 协议测试覆盖（真实音频回环仍属 C-02 环境项） |
| C-07 | 录音合规后处理、质检规则配置未做；转写/摘要 PII 脱敏已实现（`redact_pii`） | `[已接入]` | P1 | 迁移 `0010_recording_qa_rules.sql`：`campaign.qa_rules_json`/`recording_retention_days`、`campaign_call_summary.qa_flags_json`、`campaign_recording`；`QaRules`（required/forbidden phrases + penalty + min/max score，校验/归一化）；`GET/PUT /campaigns/{id}/qa-rules`；摘要生成时 `apply_qa_rules` 约束评分并写 `qa_flags_json`；RWI `record_end`/`record_stopped` 落 `campaign_recording`（幂等），`GET /campaigns/{id}/calls/{call_id}/recordings`；`purge_expired_calls` 同时清 summary/recording，`purge_expired_recordings` 按 `recording_retention_days` 清理；合规导出附带 `recordings` 与 `qa_flags_json` | 脱敏单测（已完成）；规则变更/校验测试（`summary::tests::qa_rules_*`、`tests/campaign.rs::qa_rules_api_validates_updates_and_isolates_tenants`）；清理任务测试（`repository.rs::qa_rules_update_and_recording_retention_cleanup`）；合规导出联动测试（同 repository 用例校验 `export.recordings`/`summaries`） |
| C-08 | 运营看板前端 UI 未做 | `[已接入]` | P2 | 迁移无；`src/dashboard.rs` + `dashboard.html`（`GET /campaign/v1/dashboard` 静态壳，浏览器输入 token+campaign 后拉取 `/overview` 并每 5s 刷新，通过 fetch 流式消费 `/events/stream` SSE）；`GET /campaigns/{id}/overview` 聚合 `campaign`/`stats`/`pacing`/`alerts`/`timeseries`/`recent_events`，与 `/stats`、`/pacing`、`/alerts` 共用同一构建函数 | 看板数据与 API 一致；权限/租户隔离测试（`tests/campaign.rs::dashboard_page_and_overview_match_apis_and_enforce_tenancy`：overview 与独立接口逐字段一致、非法 range 400、跨租户 404、无 token 401、HTML 200） |
| C-09 | 时间段/阶梯费率、用量报表、mediation CSV/JSON 导出、webhook 接收端幂等契约文档、租户级多 webhook 订阅（`0008`：`billing_webhook_subscription`/`billing_webhook_delivery`，CRUD + 逐订阅签名扇出/重试/跨租户隔离）已实现 | `[已接入]` | P2 | 扩展费率规则（已完成）；对账报表/导出（已完成）；租户级多订阅 CRUD 与逐订阅投递（已完成，legacy 实例级单 URL 保留兼容） | 费率/报表/导出用例（`time_windows_and_tiers_persist_and_rate_settlements`、`answered_campaign_call_...`）；订阅 CRUD/隔离与扇出验签/重试用例（`webhook_subscription_crud_validation_and_tenant_isolation`、`webhook_subscriptions_fanout_sign_retry_and_dead_letter`） |
| C-10 | pacing/弃呼/AMD 阈值未按真实流量标定 | `[已接入]` | P1 | 新增 `src/calibration.rs` + 迁移 `0011_pacing_calibration.sql`（`campaign_pacing_calibration` 基线/历史表）；`GET /campaigns/{id}/calibration?days=` 报告（观测 calls/answered/abandoned/machine + answer/abandon/amd_hit_rate + 推荐阈值 + 最新基线），`POST .../calibration {days, apply}` 生成并保存基线，`apply=true` 回写 `max_abandon_rate_pct`/`predictive_max_factor`/`pacing_window_secs`/`abandon_window_secs`/`amd_enabled` 并记录 previous/applied，`GET .../calibration/history` 追溯阈值变更；样本 <50 保持当前阈值并标 `insufficient_sample` | 有标定报告与回归基线；阈值变更可追溯（`calibration::tests` 5 项推荐规则单测；`tests/campaign.rs::calibration_report_apply_and_history_record_baseline` 覆盖报告/校验/apply 基线/历史/跨租户 404） |
| C-11 | campaign 运行态取消令牌为进程内 `Mutex<HashMap>`，多实例语义未定义 | `[已接入]` | P2 | 单机语义文档化：`docs/campaign-runtime-semantics_zh.md`（运行态清单、单机保证、重启行为、`CampaignState::connect` 不启后台任务；多实例改造契约：共享 `runs`、调度器单活、取消传播、运行租约、预览归属、outbox 抢占、RWI 订阅策略） | 单机语义文档化；共享取消/调度测试列为多实例改造验收项（未启用多实例） |

### 17.3 外呼线补齐顺序

1. **P0（先做）**：C-02 真实外呼端到端（本机 loopback/SIPp 闭环已完成，见 §19；公网运营商/外部对端验收待环境）；C-03 额度预留、C-04 主 PBX CDR→billing 与 PG 用例已完成。
2. **P1（生产可用与体验）**：C-05 STT/TTS/Prompt TTS、C-06 打断/turn detection/转人工摘要、C-07 录音后处理/质检规则、C-10 阈值标定 → 均已完成（见 §18）。
3. **P2（产品化）**：C-01 拨号模式、C-08 运营看板、C-09 费率/报表/订阅契约、C-11 多实例语义 → 已完成（见 §18）；C-02 本机 loopback 已完成（见 §19），仅剩公网/外部 SIP 对端环境验收。

### 17.4 完成定义

- 每项完成必须同时具备：实现代码、自动化测试（涉及租户的含跨租户拒绝、涉及密钥的含不泄露断言）、本文状态从 `[待做]` 更新为 `[已接入]` 并附证据（测试文件/命令）。
- C-02 仅完成本机 loopback/SIPp 闭环；在公网运营商/外部对端验收完成前，不得宣称外呼线“全环境生产就绪”或“与业界无差距”。

## 18. 2026-12-26 批次落地记录（C-01/C-05/C-06/C-07/C-08/C-10/C-11）

本节记录 §17.2 剩余项的落地事实与测试证据；C-02 本机 loopback/SIPp 真实 SIP 外呼闭环已于 2026-12-27 通过（见 §19），公网运营商/外部对端验收仍按 §17.4 与环境项保留待补测，不宣称外呼线全环境生产就绪。

> C-02 及本计划剩余项的具体实施步骤（loopback 脚本、SIPp 场景、外部环境验收清单）见 `docs/remaining-todo-guide_zh.md` 第 6–8 项。

**C-01 拨号模式（`[已接入]`）**
- `DialMode` 五种：`progressive`/`predictive`/`preview`/`power`/`agentless`；`CampaignConfig.enabled_dial_modes` 默认仅 `progressive`/`predictive`，创建/更新时校验，未启用模式返回 400 拒绝。
- `preview` 不自动取号，仅通过 `POST /campaigns/{id}/targets/{target_id}/dial` 手动拨号且同一目标不可重复；`power`/`agentless` 使用固定并发；pacing 返回 `auto_dial` 标识。
- 测试：`crates/rustpbx-campaign/tests/campaign.rs::dial_modes_require_enablement_and_preview_uses_manual_dial_state`。

**C-05 STT/TTS/Prompt TTS（`[已接入]`，主程序侧）**
- `[ai]` 服务端目录（`src/config/ai.rs`：`default_llm/default_stt/default_tts`、`allow_tenant_selection`、`llm_providers`/`stt_providers`/`tts_providers`，URL/超时/唯一性/默认项校验，Debug 脱敏）；租户选择表 `rustpbx_tenant_ai_settings`；`src/ai.rs` 解析顺序租户选择→服务端默认。
- 路由：`GET/PUT /console|/api/settings/ai`、`POST /console|/api/settings/ai/prompt-tts`、`POST /console|/api/settings/ai/transcribe`（`system:read/write`、审计同事务、响应/目录不含密钥；未配置 503、上游失败 502）。
- 测试：`src/console/handlers/ai.rs::tests` 2 项（往返校验/租户隔离/隐藏密钥；prompt-tts 与 transcribe 回退/不泄露密钥）；`src/ai.rs::tests` 14 项（openai/anthropic 协议、回退、multipart 等）。

**C-06 打断 / turn detection / 转人工带摘要（`[已接入]`）**
- `OpenAiRealtime` session.update 配置 `"turn_detection": {"type":"server_vad"}`。
- `src/proxy/proxy_call/sip_session/realtime_bridge.rs`：`SpeechStarted` → 静音播放（`EgressSource::Silence`）+ `response.cancel` + 广播 `barge_in`；`SpeechStopped` 恢复；累计 `transcript_final` 文本。
- `function_call` 命中 `handoff`/`handoff_to_human`/`transfer_to_human`/`transfer_call`/`transfer_to_agent`（`src/call/realtime/handoff.rs::is_handoff_function`，忽略大小写与命名空间前缀）时：`parse_handoff_call` 解析 `target`/`summary`/`reason`（target 支持 `target`/`destination`/`transfer_to`/`to`，`queue` 映射 `queue:{value}`；arguments 支持对象或 JSON 字符串；summary 缺省由最近转写行折叠并截断 2000 字符）；广播 `RealtimeEvent{kind:"handoff", data:{target,summary,reason,transcript}}`；对 caller 腿执行 `CallCommand::Transfer` 并关闭输出消费者，后续事件丢弃。
- 测试：`call::realtime::handoff::tests` 5 项（函数名识别、显式/折叠摘要与截断、参数解析与队列目标、事件载荷）；协议测试 `call::realtime` 随主 crate 回归。

**C-07 质检规则与录音留存（`[已接入]`）**
- 迁移 `0010_recording_qa_rules.sql`：`campaign.qa_rules_json`、`campaign.recording_retention_days`、`campaign_call_summary.qa_flags_json`、新建 `campaign_recording`（含索引）。
- `QaRules`（`models.rs`）：`required_phrases`/`forbidden_phrases`（≤100 条、非空、≤200 字符、无控制字符、按大小写不敏感去重）、`forbidden_penalty`(25)/`missing_required_penalty`(10)、`min_score`(0)/`max_score`(100)，`normalize_and_validate` + JSON 序列化。
- 摘要：`summary.rs::apply_qa_rules` 检测缺失必说短语与命中禁止短语生成 `missing_required_phrase:{p}`/`forbidden_phrase:{p}` 标记并扣分/夹逼到 `[min,max]`，`generate_and_store` 落库 `qa_flags_json`。
- 路由：`GET/PUT /campaigns/{id}/qa-rules`（校验、租户隔离）；`GET /campaigns/{id}/calls/{call_id}/recordings`。
- 录音采集：`rwi_ingest.rs::recording_reference` 从 `record_end`/`record_stopped` 提取 url/时长/大小并幂等写入 `campaign_recording`。
- 清理：`purge_expired_calls` 同时删 summary/recording；`purge_expired_recordings` 按 `recording_retention_days`（0 关闭）清理并由 scheduler 周期调用；合规导出附带 `recordings`。
- 测试：`summary::tests::{qa_rules_adjust_score_and_emit_flags,qa_rules_validate_bounds_and_phrases}`；`repository.rs::qa_rules_update_and_recording_retention_cleanup`；`rwi_ingest.rs::extracts_recording_references_from_rwi_events`；`tests/campaign.rs::qa_rules_api_validates_updates_and_isolates_tenants`。

**C-08 运营看板（`[已接入]`）**
- `GET /campaign/v1/dashboard` 返回内置静态看板壳（`dashboard.rs` + `dashboard.html`，无认证，浏览器输入 token 与 campaign id）；页面每 5s 拉取 `/overview` 并用 fetch 流式消费 `/events/stream` SSE。
- `GET /campaigns/{id}/overview?from=&to=&bucket_ms=` 聚合 `campaign`/`stats`/`pacing`/`alerts`/`timeseries`/`recent_events`（最近 50），与 `/stats`、`/pacing`、`/alerts` 共用同一构建函数保证口径一致；默认最近 1h、60s 桶；非法时间范围 400。
- 测试：`tests/campaign.rs::dashboard_page_and_overview_match_apis_and_enforce_tenancy`（HTML 200、overview 与独立接口逐字段一致、非法 range 400、跨租户 404、无 token 401）。

**C-10 pacing 阈值标定（`[已接入]`）**
- 迁移 `0011_pacing_calibration.sql` 建 `campaign_pacing_calibration` 基线/历史表（统计指标、推荐、已应用、变更前值）。
- `src/calibration.rs`：`MIN_CALIBRATION_SAMPLE=50`；`CalibrationMetrics`（总/应答/放弃/机器呼叫、answer_rate、abandon_rate=abandoned/answered、amd_hit_rate、avg_talk_ms）；`recommend` 规则：样本不足保持当前阈值并标 `insufficient_sample`；`predictive_max_factor` 按 answer_rate ≥0.60→3 / ≥0.30→2 / 否则 1；`max_abandon_rate_pct` 在观测弃呼率高于当前时上调至 `ceil(abandon_rate*100)+1` 并夹逼 1..20；`pacing_window_secs` 呼叫<200 时 600，否则保持并夹逼 30..3600；`amd_enabled` 在 `amd_hit_rate≥0.05` 或已启用时开启；`abandon_window_secs ≥ pacing*4` 夹逼 60..86400。
- 路由：`GET /campaigns/{id}/calibration?days=` 返回观测/当前配置/推荐/最新基线；`POST .../calibration {days, apply}` 生成并保存基线，`apply=true` 回写 campaign 配置并记录 `previous_json`/`applied_json`；`GET .../calibration/history` 查阅历史；days 1..=365 校验。
- 测试：`calibration::tests` 5 项（样本不足保持、高应答率提高倍率并上调弃呼阈值、低应答率保守默认、弃呼阈值上限 20%、中应答率 2x）；`tests/campaign.rs::calibration_report_apply_and_history_record_baseline`。

**C-11 运行态单机语义（`[已接入]` 文档）**
- 新增 `docs/campaign-runtime-semantics_zh.md`：单机运行态清单（`CampaignState.runs` Mutex<HashMap>、scheduler tick、`run_loop`、RWI ingest、webhook worker、SSE 轮询）、单机不变量、重启行为、`CampaignState::connect` 不启动后台任务；多实例改造契约（共享 runs、调度器单活、取消传播、运行租约/心跳、预览归属、outbox `FOR UPDATE SKIP LOCKED`、RWI 订阅策略）。

**回归证据（2026-12-26）**
- `cargo +stable test --offline -p rustpbx-campaign -- --test-threads=1`：91 passed / 1 ignored（PG）：lib 49、billing 10、campaign 13、mcp 2、scripts_flows 12、tenant_security 5（+1 PG ignored）。
- `cargo +stable test --offline -p rustpbx-sipflow`：82 passed / 0 failed（含 `pcap`/`ladder` 新单测）。
- 主 crate：build 18 验证 G-13/G-15 功能与回归（`dnd` 6、`is_dnd` 1、`feature_code` 3、`ring_group` 1、`trunk_health` 21、`provisioning` 1、`voicemail` 28/4 ignored、`mail` 24、`inline_flow_ivr` 1、`mcp` 3、`ai` 2+14）；`docs/api/openapi.json` 重新生成至 277 paths / 354 operations。
- 主 crate 最终复验（build 20，`CARGO_INCREMENTAL=0 cargo +stable test --offline -p rustpbx --lib --no-run` EXIT=0，二进制 `target/debug/build/rustpbx/837b3753fa6248f7/out/rustpbx-837b3753fa6248f7.exe` 直跑）：`call::realtime::handoff` 5 passed；`console::handlers::copilot` 1 passed（修正测试 mock 对默认 provider 密钥 `sk-default-secret` 的鉴权判定）；`openapi::tests` 2 passed（含全路由覆盖）；`call::realtime` 22 passed；`console::handlers::mcp` 3 passed；`console::handlers::ai` 2 passed；`ai::tests` 14 passed；`dnd` 6 / `is_dnd` 1 / `feature_code` 3 / `ring_group` 1 / `trunk_health` 21 / `provisioning` 1 / `voicemail` 28（4 ignored）/ `mail::tests` 24 / `inline_flow_ivr` 1 passed。

## 19. 2026-12-27 C-02 真实 SIP 外呼 loopback 验收记录

**入口**：`scripts/campaign_outbound_loopback.sh`（Python 驱动 `scripts/campaign_outbound_loopback.py`，参数 `--bin/--sipp-mode/--sipp-image/--report/--workdir/--timeout/--answer-hold-secs`；`SIPP_BIN`/`SIPP_IMAGE` 可覆盖对端来源）。脚本每次选择随机空闲端口（HTTP/SIP UDP/SIPp UAS/SIPp 媒体/RTP 范围），生成临时 TOML 与 SQLite 文件，启动本地 SIPp UAS（优先本机 `sipp`，否则 Docker 镜像 `sipp:3.8.0`，按需自动拉取）与真实 `rustpbx --conf` 进程；结束时清理进程/容器并写报告。

**环境**：Windows 11 + Git-Bash，`rustpbx` debug 二进制（`CARGO_INCREMENTAL=0 cargo build --offline --bin rustpbx` EXIT=0，11m24s）；SIPp 对端 Docker 镜像 `docker.1ms.run/sipp/sipp:3.8.0`（容器 `-i 0.0.0.0 -p <uas_port> -mi 0.0.0.0 -mp <media_port>`，经 LAN IP 互通）；本地 SIPp 场景 `loopback_uas.xml`（180/200+SDP PCMU → ACK 后回放 `g711u_5s.pcap` → 等 BYE 回 200）。

**命令**：
```bash
bash scripts/campaign_outbound_loopback.sh --bin target/debug/rustpbx.exe
```

**结果（连续两次通过，退出码 0，`LOOPBACK OK`）**：
- 2026-12-27 17:29:12（`run-20261227-172912`）：16 项断言全 PASS；SSE 事件序列 `call_created, call_ringing, call_ringing, call_answered, call_answered, call_hangup`；webhook 1 次；CDR `status=answered duration_secs=1 outbound_trunk=loopback outbound_trunk_dest=192.168.11.170:49627`；billing `trunk=loopback source=pbx billable_secs=1 amount_micros=16667 currency=CNY`。
- 2026-12-27 17:29:57（`run-20261227-172957`）：16 项断言全 PASS，`call_id=loopback-20261227-172957`，billing `id=e86d8f17-8c55-49c4-b1cb-d5a2324c7511`、`amount_micros=16667`；日志无 campaign scheduler 迁移告警。
- 断言清单：`sipp_started`、`health_ok`、`rate_rule_created`、`outbound_dial_sse_started`、`sse_call_answered`、`sse_call_hangup`、`answer_webhook_received`、`sipp_scenario_completed`（SIPp exit 0）、`sipp_no_unexpected_messages`（errors log 0 字节）、`cdr_recorded`、`cdr_completed`、`cdr_trunk_attributed`（`outbound_trunk=loopback`）、`billing_cdr_recorded`、`billing_cdr_rated`（trunk/source/amount/billable_secs）。
- 报告：`target/campaign-outbound-loopback/report.json`（`passed: true`，含环境、端口、SSE 事件、webhook 载荷、CDR、billing 行与产物路径）；运行目录保留 `rustpbx.toml`/`loopback_uas.xml`/`rustpbx.log`/`sipp*.log`/`pbx.db`/`campaign.db`。

**loopback 暴露并修复的真实问题**：
1. `src/outbound/dispatcher.rs`：post-answer/失败回退 webhook 返回 `{"action":"hangup"}` 时原先把 `Hangup` 解析成 `OnAnswer::ExecuteFlow`（呼叫不挂断）且 fallback `Hangup` 返回 `None` → `resolve_webhook_instruction` 改为 `Option<OnAnswer>`，两处 `None` 分支调用 `dispatch_hangup` 发送 RWI `call.hangup`（`reason=by_system`）；新增单测 `outbound::dispatcher::tests::webhook_hangup_instruction_resolves_to_hangup_not_execute_flow`。
2. `src/rwi/processor.rs::originate_call`：显式 trunk 外呼不经过路由匹配器，originate CDR 缺 `outbound_trunk_name`/`outbound_trunk_dest`（`PbxBillingHook` 回退为 `pbx`，费率规则 `loopback` 匹配不到）→ 在 originate CDR metadata 写入与 session 路径同构的 `OutboundTrunkContext` 字段（显式 trunk 由 `resolve_originate_trunk` 构造，路由路径复用 hints 扩展）。
3. `src/callrecord/billing_hook.rs::called_number`：originate CDR 的 `to_number`/`callee_final` 为完整 `sip:user@host` URI，数字前缀费率规则（`called_prefix="138"`）永不匹配 → 新增 `normalize_called_number` 提取 URI user 部分并扩展单测 `extracts_called_number_and_trunk_fallbacks`。
4. `crates/rustpbx-campaign/src/service.rs::run_scheduler`：全新 DB 上首个 tick 早于任何 HTTP 请求迁移，日志报 `no such table: campaign` → tick 内先 `ensure_migrated()`，失败记录告警并跳过本轮。
5. 配置/场景要求：`/ami/v1/outbound/dial` 依赖 `[rwi]` 段创建的 gateway/registry（缺失时 503）；post-answer webhook 延迟 1.5s 应答使通话时长 ≥1s 可计费；SIPp 场景 ACK 后直接 `recv BYE`（BYE 到达时若在 `pause` 中会报 `Unexpected BYE` 并退出 1）；健康探测容忍首次连接失败。

**回归（2026-12-27）**：`CARGO_INCREMENTAL=0 cargo test --offline --lib outbound::dispatcher::tests` → 3 passed；`--lib callrecord::billing_hook::tests` → 2 passed；`cargo test --offline -p rustpbx-campaign --lib` → 49 passed；`python scripts/check_static_discipline.py` OK、`bash scripts/check_test_sleeps.sh` OK。

**边界**：本记录以本机 SIPp UAS（真实 UDP SIP 信令 + PCMU RTP 回放）作为对端，验证了 RustPBX 自身外呼信令/事件/挂断/CDR/计费闭环；公网运营商 trunk（认证/号码改写/NAT）与 Asterisk/FreeSWITCH/Kamailio/OpenSIPS/baresip 外部对端矩阵仍属指南第 7 项与环境项，需在具备外网与凭据的环境按第 7 项 manifest 门禁补测并回填结果。

