# RustPBX 多开源项目综合借鉴与实施计划（取各家之长）

日期：2026-12-16  
配套文档：`docs/campaign-ai-outbound-plan_zh.md`、`docs/code-analysis-vs-siphon_zh.md`  
范围：2026-12-15 前后关于“综合多个开源项目/组件，以 RustPBX 为基础，取各家之长”的全部讨论归档，以及可执行的分阶段计划。**AI 外呼/话术只是其中一条业务线，不代表全部计划。**

## 0. 文档目的与状态口径

本文回答四件事：

1. 讨论过哪些开源项目、组件、商业产品，各自的长处是什么；
2. 哪些长处可以取、怎么取、落在 RustPBX 的哪个位置，哪些不能取（许可证/边界红线）；
3. 这些能力现在真实做到哪一步，哪些只是原型、哪些已经接入主链路；
4. 剩余工作按什么顺序排、每个阶段交付什么、怎么验收。

状态口径统一如下，避免再把“原型”说成“已对齐”：

| 标记 | 含义 |
|---|---|
| `[已接入]` | 已接入主程序或现有呼叫/控制链路，有自动测试 |
| `[独立版]` | 有可运行独立二进制或独立组件，但属于基础版，未完整接入主链路 |
| `[原型]` | workspace 内有 crate、有部分单测，但主链路零引用或只完成内部逻辑 |
| `[既有]` | RustPBX 社区版原本就有的能力，本轮未重写 |
| `[待做]` | 尚未实现或用现有能力补齐 |
| `[待核对]` | RustPBX 可能已有部分实现，需要对照代码确认产品化程度 |

## 1. 总体定案与分层架构

不做“多仓库源码硬合并”。正确路线是**分层选型**：选一个产品骨架，再把其他项目的成熟模块或设计思想放进明确边界。

| 层 | 基础 | 取谁的长处 | 边界 |
|---|---|---|---|
| PBX 产品骨架 | **RustPBX MIT 社区版** | 注册/B2BUA/路由/RTP/WebRTC/IVR/队列/录音/CDR/Console/RWI/Webhook | 商业 add-on 不同源，不并入 |
| SIP 协议内核 | **rsipstack** | 纯 SIP 栈、事务/对话/Digest/PRACK/UDP/TCP/TLS/WS，边界小、可审计 | 主工程已直接依赖 0.8.13 |
| 媒体内核 | **rustrtc** | RTP/SRTP、WebRTC、ICE/STUN/TURN、T.38、no_std | 主工程已直接依赖 0.6.16 |
| 内核质量基线 | **rvoip / rvoip-sip** | 互通矩阵、RFC 7501/7502 基准、release gate、maturity 标记、未测项披露 | 只做质量标尺/可选内核替换候选，不整体替换 |
| 公网边缘 SBC | **FreeSBC（`rasonyang/freesbc`，Apache-2.0）设计** | 拓扑隐藏、扫描/爆破防护、限频、RTP/SRTP 中继、WebRTC 网关、Prometheus | 独立边缘**最小防护代理**二进制；明确非目标：不做完整 SBC/B2BUA/registrar/转码、不自研 TURN/ICE/SDP 改写，TURN 直接用 coturn |
| 控制面/SaaS 化 | **siphon 设计 + hellory_vue 租户模型** | 控制面与数据面分离、显式 `tenant_id`、配置渲染、事件消费、审计同事务、token 安全存储 | 不用 siphon 的 hostname 租户模型，不复制其外部 SIP/RTP 内核 |
| 电话业务语义 | **Asterisk / FreeSWITCH 语义** | dialplan、queue、voicemail、AMD、转接、录音、CDR 语义 | 只参考行为/语义，不搬 C 代码 |
| 外呼/AI 产品 | **Genesys / Five9 / NICE / Amazon Connect / Twilio** | 拨号模式、pacing、合规、名单、摘要质检、实时语音编排 | 只参考产品语义与 API 形态 |
| 测试方法与对端 | **Caracola、SIPp、baresip** | RFC 4475 向量、互通矩阵、Digest/INVITE/BYE/RTP 压测方法 | 只取测试方法与场景脚本，不并入其实现 |

> 附录 9“不采纳/仅参考清单”列出其余参考项目（diago、Gobelisk、OpenRings、Routr/GOPBX、Kazoo/eSIP/YXA/NkSIP、Pion/LiveKit/Pipecat/str0m/Janus/MediaSoup/RTPEngine、FreePBX 系列、Jambonz/Drachtio、云厂商语音等）及不进入主选型表的原因；主表只保留会产生实际交付物的项目。

一句话定案：**产品基线选 RustPBX；内核边界用 rsipstack + rustrtc；rvoip 做质量基线和基准观察对象；FreeSBC 设计做最小边缘防护代理（TURN 用 coturn）；siphon + hellory_vue 做控制面/租户设计参考；Go/Elixir/Erlang 与成熟 C PBX 只取设计、语义和测试方法，不合并源码。**

## 2. 讨论过的开源项目/组件逐项评估

### 2.1 基座与 Rust 内核

| 项目/组件 | 许可证/边界 | 定位 | 取什么“长” | 不取什么/限制 | 落点 | 当前状态 |
|---|---|---|---|---|---|---|
| RustPBX 社区版 | MIT | 完整 Rust PBX | 现成 SIP 注册、B2BUA、路由、RTP/WebRTC、录音、队列、CDR、Console、RWI/Webhook、realtime AI 桥接；本机已验证 100 并发 REGISTER、单路 INVITE、RTP 250/250 | 商业 add-on 不同源；巨型文件耦合重；社区版非完整 SaaS | 主工程 `src/`、`crates/rustpbx-*` | `[既有]` |
| rsipstack | MIT | 纯 SIP 协议栈 | 事务/对话/Digest/PRACK/UDP/TCP/TLS/WS；模块边界比整 PBX 小，适合审计与替换评估 | 不是产品；需要自己接业务层 | `Cargo.toml` 直接依赖 0.8.13；不预设替换 trait（P6 降为观察项） | `[既有]` |
| rustrtc | MIT | 媒体内核 | RTP/SRTP、WebRTC、ICE/STUN/TURN、T.38、no_std | 不是信令/业务层 | 直接依赖 0.6.16；edge RTP 中继与 telemetry 输入 | `[既有]` |
| rvoip / rvoip-sip | MIT（`github.com/rvoip/rvoip`；未复制代码，引入评估前登记 commit） | Rust SIP/RTP 库（明确不是服务器） | 互通矩阵（Asterisk/FreeSWITCH/Kamailio/OpenSIPS/SIPp/baresip）、RFC 7501/7502 性能口径、stable/beta-preview maturity 标记、release gate、明确披露未测项（B2BUA/注册/转码/WebRTC/failover） | 不第一天替换 RustPBX；50 个 crate 供应链复杂；很多能力是 developer preview | `rustpbx-testkit` 可执行门禁；内核替换仅为观察项 | 测试门禁 `[独立版]`（CLI 可运行、协议向量+manifest gate）；内核替换观察项（不预设 trait） |

### 2.2 边缘 SBC、媒体与 WebRTC

| 项目/组件 | 许可证/边界（固定基线） | 定位 | 取什么“长” | 不取什么/限制 | 落点 | 当前状态 |
|---|---|---|---|---|---|---|
| FreeSBC | `https://github.com/rasonyang/freesbc`（Go），commit `2e4bcf18a95f51901409e30aad75a64cd45545c4`（2026-12-16），SPDX `Apache-2.0`；注意与 TelcoBridges 商业 FreeSBC 同名不同项目 | Go 边缘 SBC/边界代理 | 拓扑隐藏、扫描与爆破防护、滑动窗口限频、RTP/SRTP 中继、WebRTC 网关、Prometheus 指标 | 只借设计；`rustpbx-edge` 定位为最小防护代理，明确不做完整 SBC/B2BUA/registrar/转码/ICE/TURN；SDP 仅提供 opt-in 地址/端口改写，不做通用 SDP 协议栈 | `crates/rustpbx-edge` 独立二进制 | `[独立版]`（SIP UDP/TCP/TLS 代理、扫描拦截、限频、拓扑隐藏、RTP/SRTP 不透明中继、WebRTC HTTP/WS 反代、Prometheus、`/healthz` 健康检查、默认 `config/edge.toml`；可选 `[sdp_rewrite]` 地址/端口改写与 fail-open 指标；完整 SBC/长连接容量/转码等 non-goals 不做） |
| coturn | TURN/STUN 标准开源实现（部署组件，不并入源码） | NAT 穿透媒体中继 | TURN/STUN、TURN over TLS 443、长期凭证与配额运维经验 | 不自研 TURN；`rustpbx-edge` 不实现 TURN | Phase 3.5 浏览器软电话/WebRTC 部署 | `[已接入]`（部署与配置文档 `docs/webrtc-coturn-deployment_zh.md`；ICE/TURN 发现与 TURN REST 凭据 `/iceservers`、`mint_ice_servers`；真实公网经 coturn 的穿透实测依赖外部环境） |

> 边缘边界（`rustpbx-edge`）：只做**最小防护代理**——SIP 拓扑隐藏/扫描与限频、TLS 终止、健康检查/指标、不透明 RTP/SRTP 中继、WebRTC HTTP/WS 反代，以及 **opt-in、fail-open 的 SDP 地址/端口改写**（`[sdp_rewrite]`，仅 `o=`/`c=`/`m=`/`a=rtcp:`/`a=candidate:`，默认关闭）；**non-goals**：完整 SBC、B2BUA、registrar、媒体转码、通用 SDP offer/answer 引擎、ICE/TURN 服务（TURN 用 coturn）、集群状态。需要完整 SDP/长连接时先以 Kamailio/OpenSIPS/rtpengine 作对照或过渡，不把 `rustpbx-edge` 扩成自研 SBC。

Pion/LiveKit/Pipecat/Janus/MediaSoup/RTPEngine/str0m/libwebrtc 等仅作为参考项目，移入附录 9；不纳入的理由是语言与边界/运维一致性，不是许可证问题。

### 2.3 Go / Elixir / Erlang 项目

本类项目不进入主选型表（没有直接交付物或语言/边界不在 Rust 主工程内）：sipgo、diago、Gobelisk、OpenRings、Routr/GOPBX、Kazoo/eSIP/YXA/NkSIP 见附录 9“不采纳/仅参考清单”。其中 **Caracola**（Elixir，SPDX `Apache-2.0`）的 RFC 4475 测试与互通方法已转化为 `rustpbx-testkit` 协议向量与门禁需求，列入下方测试方法表。

### 2.4 成熟 PBX / SIP / SBC 与业务语义参考

| 项目/组件 | 许可证/边界 | 定位 | 取什么“长” | 不取什么/限制 | 落点 | 当前状态 |
|---|---|---|---|---|---|---|
| Asterisk | GPL 系（仅行为语义参考，不复制代码） | 成熟开源 PBX | dialplan、queue、meetme、voicemail、CDR、转接、录音、`AMD()` 语义、ARI 控制模型 | 只参考行为，不搬代码进 MIT 内核 | 电话业务清单、AMD 语义、测试对端（testkit） | `[既有]` 部分语义 + `[待做]` 产品化 |
| FreeSWITCH | MPL 系（仅行为语义参考，不复制代码） | 成熟软交换 | dialplan/ESL 事件、会议、mod_sofia、录音、媒体处理语义 | 不搬代码；作为互通测试对端 | 测试对端、业务语义参考 | `[待做]`（testkit 对端） |
| Caracola | `Apache-2.0`（Elixir；仅测试方法参考，不合并源码） | Elixir 现代 SIP 栈 | RFC 4475 测试、SIPp/FreeSWITCH/Asterisk 互通方法、容量测试公开口径 | 只做信令不做媒体；未承载生产流量、0.1.x API 可变 | 测试方法与互通场景参考（`testkit`） | `[已接入]` 协议向量（RFC 4475/3261 8 条）；外部互通场景 `[待做]` |
| SIPp / baresip | 测试工具（外部可执行对端） | 测试对端与压测 | 互通场景、Digest 注册、INVITE/BYE、RTP 回放、并发压测方法 | 无 | `tests/sipp-bench/` 与 `rustpbx-testkit` | 场景脚本 `[既有]`，自动门禁 `[独立版]`（CLI gate，外部场景待接） |

### 2.5 控制面与租户设计参考

| 项目/组件 | 许可证/边界 | 定位 | 取什么“长” | 不取什么/限制 | 落点 | 当前状态 |
|---|---|---|---|---|---|---|
| siphon-pbx | MIT（参考设计，不复制源码；引入评估前登记 commit） | 多组织 SaaS 电话控制面 | 控制面/数据面分离、租户贯穿数据与 CDR、配置渲染、事件消费、权限组、审计与业务同事务、token 只存 SHA-256+后四位、flow 版本/回滚/模拟时钟 | 不采用其 hostname/子域作为租户边界；不把外部 siphon-sip/siphon-rtp 当自有内核 | 控制面能力清单/审计/RWI/flow/前端管理面 | campaign 控制面 `[已接入]`（数据库化租户/token/审计、scope、管理 API、审计与业务同事务）；主程序 API 控制面 `[已接入]` 数据库 token 鉴权/scope/非 GET 审计 + `/api/control/*` 租户/token/审计管理 API（管理写操作审计与业务同事务、跨租户拒绝、禁止越权签发 scope）；主程序既有 console 业务表租户化 `[已接入]`（G-01/G-02 主体收口，残留见 §8.11）；已有 `docs/code-analysis-vs-siphon_zh.md` |
| hellory_vue 租户模型 | 参考项目（仅租户模型设计，不复制业务代码） | 低代码平台多租户方案 | 逻辑租户、显式 `tenant_id`、平台模板租户 `tenant_id=1`、租户 `>=2`、fork 只复制设计 JSON、`tenant_id` 只来自登录/服务端不取前端传参、行级返回带 `tenant_id` | 不复制其业务代码；不使用子域名作为安全边界 | `rustpbx-tenant`、`rustpbx-authz`、campaign 租户鉴权 | campaign 侧 `[已接入]`；`rustpbx-tenant`/`rustpbx-authz` 为 campaign 实际依赖，已数据库化并完成 PostgreSQL 实测 |

### 2.6 外呼与 AI 产品对标（赛道路径参考）

| 产品/组件 | 参考边界 | 取什么“长” | 本项目落点 | 当前状态 |
|---|---|---|---|---|
| Genesys Cloud | 商业产品，仅参考语义 | 六种拨号模式（preview/progressive/predictive/power/agentless 等）、pacing strategies、弃呼率控制 | campaign pacing/`dial_mode` | 五种拨号模式（preview/progressive/predictive/power/agentless）`[已接入]`（§8.14，按 `enabled_dial_modes` 启用） |
| Five9 | 商业产品 | 拨号模式、名单管理、合规、分析看板 | campaign 名单/频控/看板 | 名单/频控 `[已接入]`；五种拨号模式与运营看板 UI `[已接入]`（§8.14） |
| NICE CXone | 商业产品 | 质量管理、录音合规、AI 摘要/QA 评分 | campaign 摘要/质检、录音合规 | 摘要/意图/评分 `[已接入]`；录音合规后处理 `[已接入]`（留存清理/按号与时间范围删除/合规导出/质检规则 `qa-rules`，§3.4/§G-19） |
| Amazon Connect | 商业云 | campaign `abandonmentRate` 配置、contact flow、CTR 语义 | campaign pacing/告警、流程节点 | pacing/告警/节点流程 `[已接入]` |
| Twilio Flex / Programmable Voice | 商业 API | Studio flow、Media Streams、status callback、任务化路由、错误语义 | campaign 流程/SSE 事件/外呼 API | 流程/SSE `[已接入]`；回调健壮性部分 `[已接入]`（post-answer/失败回调 + 签名 webhook outbox 指数退避重试/DLQ + failure-webhook 幂等，`billing.rs`/`tests/billing.rs` 10 项）；通用通话状态回调订阅 `[待做]` |
| OpenAI Realtime API | 商业 API | Realtime 会话、工具调用、turn detection、打断 | 现有 `src/call/realtime` + campaign `realtime` app | 既有桥接 `[既有]`；campaign 编译/编排 `[已接入]` |

Google CCAI、阿里云/腾讯云语音、VICIDIAL/A-Dial、FreePBX/FusionPBX/3CX/Vodia/Wazo/XiVO/Issabel、Jambonz/Drachtio 等仅作功能清单核对、无独立交付物，移入附录 9。

### 2.7 基础组件与技术栈约定

可继续使用的现有栈：`tokio 1.53`、`axum 0.8`、`tower 0.5`/`tower-http 0.7`、`rustls 0.23`/`tokio-rustls`、`tracing`/`tracing-subscriber`、`sea-orm 2`（仅存量老代码）、`sqlx 0.9`（runtime-tokio-rustls）、`dashmap`/`arc-swap`/`parking_lot`、`prost` 等。

新模块约束：

```text
运行时：tokio 1.53
HTTP：axum 0.8 + tower / tower-http
持久化：新模块只用 sqlx 0.9，不引入 SeaORM 2
TLS：rustls 0.23 / tokio-rustls
日志/追踪：tracing；OTel 社区版实现走独立 crate
异步抽象：async-trait 只用于边界 trait，业务内部直接 async fn
运行方式：原生 cargo run / cargo test 优先，Docker 只作可选打包
```

**双 ORM 收敛决定（2026-12-16 定案）**：存量表与老代码继续沿用 SeaORM 2，不重写、不双写；所有新模块/新表（`rustpbx-tenant`、`rustpbx-campaign` 等）只用 `sqlx 0.9`，禁止再新增 SeaORM 实体或迁移。长期收敛方向是“老代码不动、新能力走 sqlx、跨模块只通过明确接口交换数据”，不在 Phase 2 做全量 ORM 迁移。

### 2.8 组件选型（Phase 2+ 前置，默认选择与切换条件）

| 组件 | 默认选择 | 备选 | 切换条件 / 部署边界 | 负责人 |
|---|---|---|---|---|
| IdP / SSO | Keycloak（自托管、OIDC/SAML、支持多租户 realm） | Authentik（轻量自托管）；云 IdP（Azure AD/Okta/钉钉/飞书） | 客户已有云 IdP 则直连（仅 OIDC）；本地/私有化默认 Keycloak；Authentik 在资源受限部署作为轻量替代 | Phase 2.2 |
| TURN | coturn（独立部署，TURN over TLS 443，长期凭证按租户前缀区分） | 云厂商 TURN 服务 | `rustpbx-edge` 不自研 TURN；NAT 穿透测试失败或需要隐私中继时部署 coturn | Phase 3.5 |
| 观测栈 | Prometheus + Grafana + Loki + Tempo（OpenTelemetry 采集） | 云厂商托管（CloudWatch/Grafana Cloud） | 自托管默认标准组合；客户已有云观测栈则通过 OTLP/Prometheus remote_write 接入，不改变应用埋点 | Phase 1b/4.1 |
| STT/TTS/LLM | 可插拔 provider 接口；默认本地/服务端配置（不落租户），摘要 LLM 已有服务端 URL 配置 | 云厂商 STT/TTS（按租户配置在服务端） | 延迟预算：实时对话端到端 P95 ≤800ms（STT 首字 ≤300ms、LLM 首 token ≤400ms、TTS 首包 ≤200ms 为内部目标）；任一 provider 超时/失败按 `fallback → 预录提示音/转人工摘要` 降级，不允许阻塞呼叫 | Phase 4.3 |
| 密钥管理 | 环境变量/受权限保护配置文件起步；生产接入系统 KMS/密钥服务（令牌、SIP 凭据、TTS 密钥统一托管） | Vault / 云 KMS | token 仅存哈希、SIP 凭据与 TTS 密钥加密存储并支持轮换；日志/API/审计禁止输出明文 | Phase 2.4/4.3 |
| 真实 SIP 测试环境 | 本地 SIPp + loopback 先跑通信令闭环；测试对端容器（Asterisk/FreeSWITCH/Kamailio） | 独立物理/云主机 + 公网端口 | owner：测试环境由项目测试负责人维护；Windows 本机端口冲突时改用 Linux 容器/远程测试机，不在主开发机抢占 18080/15060 | Phase 1a/3.2 |

## 3. 功能全清单：取各家之长对应到 RustPBX 的落点

### 3.1 工程基线与测试门禁

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| 互通矩阵（SIPp/Asterisk/FreeSWITCH/Kamailio/OpenSIPS/baresip） | rvoip、Caracola | `[独立版]` `rustpbx-testkit` 提供互通/协议向量与 gate；SIPp 3.8.0 实跑 `release_ready=true`（8/8 协议向量、RTP 250/250，`docs/interop-matrix_zh.md`）；其余外部对端互通场景 `[待做]` | 接入 CI/脚本，接入其余外部对端产物 manifest，形成 release gate |
| maturity 标记（stable/beta/preview） | rvoip | `[独立版]` `rustpbx-testkit maturity` 可输出清单 | 由外部实测结果驱动状态 |
| RFC 4475/3261 协议向量（真实 `rsipstack` parser） | Caracola/rvoip | `[已接入]` `rustpbx-testkit vectors` 8 条向量 | 扩展畸形消息/鉴权/对话用例 |
| SIPp Digest REGISTER / INVITE / RTP 250/250 场景 | 本机实测 + SIPp | `[既有]` `tests/sipp-bench/` | 固化为一键脚本并纳入回归 |
| RFC 7501/7502 CPS/p50/p99 基准 | rvoip | `[已接入]` 3 轮 ×100 呼叫 @50cps 实测标定（100% 接通，setup p50 9–13ms / p99 ≤597ms），阈值写入 `regression/scripts/perf_baseline.json`，脚本 `scripts/run_perf_sipp.py` | 按目标环境重标定 |
| 长通话/并发 RTP/转接/DTMF/录音门禁 | rvoip 测试思想 | `[已接入]` `scripts/run_scenario_gates.py` + `regression/scripts/scenario_gates.json`（8 场景 16 用例：DTMF/录音/转接/并发 RTP/re-INVITE/队列/长通话上限/集群会话归属，校验测试真实存在并可 `--run` 执行），CI lint job 已接入 `--self-test` | 分组场景扩展 + 阻断式 release gate |
| 静态纪律（禁止 `unsafe_code`、收紧 `unwrap_used/expect_used`） | siphon | `[已接入]`（持续收敛）13 个 crate 禁 `unsafe_code`，静态纪律基线三轮递减至 `unsafe=7 / unwrap=340 / expect=156`（剩余为生产代码锁/不变量 expect），`scripts/check_static_discipline.py` 已接入 CI lint | 剩余基线继续递减 |
| 审计写入与业务写入同事务 | siphon | `[已接入]` campaign 与主程序 `/api/control/*` 管理写操作审计与业务同一事务（`*_with_audit`），审计失败业务回滚、响应标记避免重复审计；失败请求由中间件补记状态码；主程序其他数据库 token 非 GET 请求写 `control_audit_log`（含 method/path/status/token_id，不含明文与 hash）；既有 console 业务表租户行级隔离与写操作审计同事务已落地（G-01/G-02 主体收口，残留见 §8.11） | 主程序其余控制面路由与 §8.11 残留项 |
| token 只存 SHA-256+后四位 | siphon | `[已接入]` `control_api_token` 只存 SHA-256、前缀与后四位，明文仅签发响应返回一次；bootstrap 配置种子同样先哈希入库 | 引导配置生产替换并收紧文件权限 |

### 3.2 多租户、身份、权限与审计

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| 显式 `tenant_id` + token→tenant | hellory_vue、siphon、campaign | campaign `[已接入]`（token 数据库哈希解析）；`rustpbx-tenant` 数据库化（`control_tenant`/`control_api_token`/`control_audit_log`），PG/SQLite 实测；主程序 `/api` 认证中间件 `[已接入]` 数据库 token 解析（吊销/过期/禁用租户拒绝，注入 `ControlPlanePrincipal`，`tenant_id` 只来自 token 行）；`/api/control/*` 管理 API 支持租户/令牌/审计生命周期并拒绝跨租户访问 | 主程序既有业务表补 `tenant_id` 并做行级隔离 |
| 安全红线：`tenant_id` 只来自登录态/服务端 token，不接受前端传参 | 用户定案 | campaign `[已接入]`（请求体多余 `tenant_id` 被拒绝） | 扩展到所有新接口，写测试防回归 |
| 子域名取舍：不使用子域名是部署/运维复杂度与产品形态取舍，不是安全红线 | 评审修订 | 文档已改为复杂度理由（证书、OIDC 回调、泛解析、Cookie 跨域） | 运营商/渠道商品牌走客户自有域名 CNAME 或独立部署 |
| 平台模板租户 1 + 租户 fork 设计 JSON | hellory_vue | campaign 话术/流程 `[已接入]` | 扩展到 flow/IVR 模板 |
| 行级返回携带 `tenant_id`，服务端显式赋归属 | hellory_vue、siphon | campaign `[已接入]` | 主程序租户表审计与迁移 |
| RBAC + API token scope / 权限组 | RustPBX 既有 + siphon | 既有 RBAC `[既有]`；campaign 中间件按方法+路径强制 campaign/tenant/token/audit scope `[已接入]`；主程序 API `[已接入]` 数据库 token scope 经 `scopes_to_permissions` 映射为 console RBAC 权限（console 权限名已纳入 `rustpbx-authz` 已知 scope）；签发 token 仅允许调用方自身 scope 子集，禁止越权提权 | 更细粒度权限组模型与按路由 scope 中间件统一 |
| operator / organisation 角色模型（隐去 hostname 入口） | siphon | `[已接入]` 内置 `platform_operator` / `organisation_admin` 角色；`PERMISSION_GROUPS` 权限组目录经 `GET /settings/permission-groups` 暴露，角色保存支持 `permission_groups` 按组展开去重；迁移 `rbac_role_hardening`（§8.12） | 管理 API 按组织禁用/租户配置渲染细化 |
| OIDC/SSO | siphon | `[已接入]` console 登录支持 OIDC（授权码 + PKCE S256 + nonce/state 签名信封；ID Token 支持 client_secret HS256 或 JWKS RS256，校验 iss/aud/exp/nbf/clock_skew）与 SAML 2.0 SP（HTTP-Redirect + POST ACS、独占 C14N、断言 RSA-SHA256 签名 + SHA-256 Reference 摘要、拒绝 SHA-1）；配置 `[[console.oidc_providers]]` / `[[console.saml_providers]]`；首次登录可自动建号（随机密码、无角色、默认租户），MFA 流程与本地登录一致（§8.12） | 控制面 `/api` token 登录接入 |
| Passkey/WebAuthn、2FA | siphon | TOTP 2FA `[已接入]`；Passkey `[已接入]`：`src/auth/webauthn.rs` 手写 CBOR/COSE 解码与 ES256/RS256 验签（`none` 证明、UP 标志、rpIdHash/origin/challenge/crossOrigin 校验、签名计数器单调递增），`rustpbx_passkeys` 表，`GET /account/passkeys`、注册/删除、`POST /login/passkey/{options,verify}`，登录页入口与 account_security 管理卡片（§8.12） | 多设备审计展示 |
| 组织禁用、地址/国家限制 | siphon | 组织禁用沿用控制面 `control_tenant.disabled`（查找/签发 token 时拒绝）；国家限制 `[已接入]`：租户合规策略 `rustpbx_compliance_policies`（允许/拒绝目的国、拒绝来源国 ISO-3166 alpha-2），路由匹配按规则所属租户的缓存策略强制拦截（403 Forbidden，§8.12） | 更细粒度地址/号码前缀策略 |
| 数据保留/法律保留（legal hold） | siphon | `[已接入]` `retention_days`（0=永久）+ `legal_hold`：每小时后台按租户清理过期 CDR，legal hold 跳过清理并阻止手动删除 CDR（409 Conflict）；`POST /settings/compliance/purge` 手动清理并审计；`src/retention.rs` 按数据类型保留策略 + 统一清理 worker 覆盖 CDR/录音/转写/摘要/留言（§8.12、§G-14） | 按部署策略调优周期 |
| 配额/限频（quota/rate limit） | siphon、billing | `[已接入]` campaign 外呼配额门禁 + 成交后原子扣减 + 管理 API（`/billing/quota`） | 主控制面其他 API 配额执行 |
| 租户品牌（logo/title/icon/系统名称） | 用户 UX 定案 + siphon | `[已接入]` 每租户品牌表 `rustpbx_tenant_branding`（站点名/登录标题/logo/icon/主色/页脚/登录背景/自定义 CSS/展示域名）+ `/console/settings/branding` GET/PUT；登录页与 Console 按登录态租户 → 最近租户展示 cookie → Host 域名解析品牌（display-only，不参与鉴权），详见 §8.13 | 登录页只读展示最近租户信息，租户身份仍由登录态决定 |

### 3.3 流程/IVR/AI 编排

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| 版本化 flow（draft/publish/rollback/pin） | siphon + campaign | campaign 节点流程版本 `[已接入]`：版本只追加不可变，`POST /flows/{id}/rollback` 复制目标版本为新的最新版本，`POST /flows/{id}/simulate` 暴露确定性路径模拟；重复原型 `rustpbx-flow`（`flow.nodes.v1`）已删除，统一采用 campaign `flow.v1`；调用期 `compile_runtime` 将电话节点流编译为内联 `ivr` 树定义并由主程序现有 IVR 执行器运行（queue/voicemail/handoff/menu 走既有后端），详见 §8.14 | 其余节点类型接入现有 IVR/RWI/队列 |
| 节点类型：IVR menu/queue/ring group/pickup/voicemail/park/record/webhook/goto/AI agent/schedule/holiday | siphon、Asterisk/FreeSWITCH 语义 | `[已接入]` campaign `ivr_menu`/`queue`/`ring_group`/`pickup`/`voicemail`/`park`/`record`/`webhook`/`goto`/`stage`/`handoff`/`schedule` 校验/编译/模拟；电话运行后端：`ivr_menu`/`queue`/`ring_group`/`voicemail`/`handoff`/`stage`/`goto`/`schedule` 由内联树 IVR 运行（`schedule`/`goto` 在呼出建立时解析，`queue`/`ring_group` 委托既有队列后端，`voicemail` 链到既有 voicemail app，`handoff` 播报后转接/队列），`pickup`/`park`/`record`/`webhook`（集成解析未落地）及带意图 `transitions`/`global_exit` 的流保留 realtime instructions 路径，详见 §8.14 | 在 campaign flow 与既有 step-mode IVR/RWI/队列上扩展，不再新建零引用 crate |
| 模拟器 + 模拟时钟 | siphon | 路径模拟 `[已接入]`：campaign `POST /flows/{id}/simulate` 支持 `simulated_now_ms` 模拟时钟，`schedule` 节点按模拟时间路由 | 带完整运行后端节点执行的端到端仿真 |
| 节假日/时区/呼叫窗口 | siphon、FCC/Genesys | campaign `call_window` 时区/跨午夜 `[已接入]`；flow `schedule` 节点营业时段/星期/节假日 `[已接入]`；调用期 `compile_runtime` 按呼出建立时刻解析 `schedule` 分支，详见 §8.14 | 统一日程策略与运行后端执行 |
| 现有 step-mode IVR + HTTP Router + RWI | RustPBX 既有 | `[既有]` | 保持兼容，作为 flow 执行节点后端 |
| 可视化画布/运营台 | siphon/FreePBX 等 | 运营看板 `[已接入]`（`GET /campaign/v1/dashboard` + `/overview` 聚合与 SSE + `dashboard.html`，§8.14）；流程可视化画布 `[待做]` | Console 管理面集成 |

### 3.4 AI 外呼 / 话术 / Campaign

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| 话术 CRUD、版本、模板 fork、变量插值、A/B 实验 | campaign + Genesys/Five9 | `[已接入]` | 保持并补运营 UI |
| 目标导入（JSON/CSV/FTP）、E.164 规范化、活动内去重、跨活动频控/冷却 | Five9/VICIDIAL + 合规 | `[已接入]` | 运营看板已接入（`/campaign/v1/dashboard`） |
| DNC（含过期）、呼叫窗口/时区、重试退避、频次上限 | FCC/TCPA、Genesys | `[已接入]` | — |
| 并发/CPS 节流、预测式 pacing、弃呼率守卫/告警 | Genesys/Amazon Connect | `[已接入]` | 真实流量标定参数 |
| 拨号模式 preview/power/agentless（含 progressive/predictive 共五种） | Genesys/Five9 | `[已接入]` | 按 campaign `enabled_dial_modes` 启用；preview 仅手动拨号（§8.14） |
| AMD 真人/答录机、RWI 上报、`voicemail_drop` | Asterisk AMD、Asterisk/流式 AMD | `[已接入]`（转写启发式 + API/RWI） | 生产阈值调优 |
| 节点式流程（nodes/transitions/next/end/global_exit） | siphon/Twilio Studio | `[已接入]`（realtime 编译/模拟） | 与可视化/运行时统一 |
| 通话后摘要、意图、0–100 质检分（启发式 + 可选服务端 LLM） | NICE/Amazon Connect/CCAI | `[已接入]` | 脱敏、质检规则配置 |
| 录音/合规告知、留存清理、按号删除、时间范围删除、合规导出 | TCPA/GDPR、NICE | `[已接入]` | 录音文件侧联动 |
| 可观测接口：`GET /campaigns/{id}/pacing`、`/alerts`、`/frequency`、`/timeseries`、`/stats`、events SSE | 业界看板 | `[已接入]` | 前端运营看板已接入（`GET /campaign/v1/dashboard` + `/overview`）；pacing 阈值标定 `/calibration` 已接入 |
| STT 转写接入、TTS 厂商配置、Prompt TTS | siphon/云厂商 | `[已接入]` 服务端 `[ai]` 目录（`llm_providers`/`stt_providers`/`tts_providers` + 默认项，`api_key` 仅存服务端配置且 Debug 脱敏）；每租户选择表 `rustpbx_tenant_ai_settings` + `GET/PUT /console|/api/settings/ai`；`POST /settings/ai/prompt-tts` 复用现有 HTTP TTS 驱动按租户选择→服务端默认回退合成；`POST /settings/ai/transcribe` 转写（multipart `/audio/transcriptions` 或本地 whisper `/inference`，≤8MiB，超时/失败 502、未配置 503），目录/响应永不含密钥，详见 §8.14 | 租户级密钥自行托管（KMS）与真实厂商端到端 |
| 打断/低延迟/转人工带摘要 | Pipecat/LiveKit/Twilio | `[已接入]`（`turn_detection=server_vad` + `SpeechStarted` barge-in + `handoff` function call 解析摘要并 `CallCommand::Transfer`，§G-19/§8.14） | 会话编排节点 |
| 真实 SIP 外呼端到端 | 实测 | `[已接入]`（本机 loopback/SIPp 真实信令+RTP 外呼→接通→事件→CDR→计费闭环已通过，§8.15；公网运营商/外部对端待测试环境负责人） | 本地以 SIPp+loopback 验证闭环已完成（`scripts/campaign_outbound_loopback.sh`）；外部对端按第 7 项互通矩阵补测 |

### 3.5 电话业务（对照 siphon/成熟 PBX 产品化）

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| 分机、SIP 凭据、开通链接/二维码 | siphon/FreePBX | `[待核对]` RustPBX 有分机/用户管理基础 | 补齐凭据/开通体验 |
| Trunk 注册/健康检查/故障切换 | siphon/Kamailio | `[待核对]` 已有 `src/proxy/trunk_health.rs`、`trunk_registrar.rs` | 对齐健康检查与 failover 策略 |
| 按组织 outbound flow / 号码归属与拨号计划 | siphon/RustPBX | `[待核对]` | 与租户、route 结合 |
| DND、呼叫转移、feature code、代接、呼叫停车 | Asterisk/FreePBX/siphon | `[待核对]` | 补齐产品化配置 |
| Voicemail + 邮件投递 | Asterisk/FreePBX/siphon | `[待核对]` | 邮件投递与录音附件 |
| Ring-all 队列 | siphon/RustPBX queue | `[待核对]` | 队列策略扩展 |
| 实时通话列表/强制挂断 | siphon 运营台 | `[已接入]`（Console `/calls/active*` 列表/详情/指令/userdata，实时通话带租户标签并按操作者租户过滤，跨租户 404，见 §8.15） | Console 运营能力（已具备） |
| 会议/meetme 语义 | Asterisk/现有 `network-conference.md` | `[待核对]` | 以现有会议实现为准核对 |

### 3.6 媒体、WebRTC、录音与合规

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| 浏览器软电话（JsSIP/SIP.js 参考） | siphon/开源软电话 | `[已接入]` `static/phone.html`、`static/phone_jssip.html`（WebRTC/JsSIP 注册/通话/状态） | 公网经 coturn 的浏览器端到端实测待环境 |
| ICE/TURN，TURN over TLS 443 | siphon/原生 WebRTC | 部分 `[已接入]`（ICE/TURN 发现端点 `/iceservers` + TURN REST 凭据 `mint_ice_servers`、`Cache-Control: no-store`；coturn 部署与 TURN over TLS 443 配置见 `docs/webrtc-coturn-deployment_zh.md`） | 真实公网经 coturn 的 NAT 穿透端到端实测（依赖外部环境） |
| WebRTC 网关/HTTP+WS 反代 | FreeSBC | `[独立版]` edge 已有反代 | TURN/ICE 与 SDP 改写 |
| SDP body 改写 | FreeSBC/RTPEngine | `[独立版]`（opt-in `[sdp_rewrite]`：仅改写 `o=`/`c=`/`m=`/`a=rtcp:`/`a=candidate:` 地址与线性端口映射，保留未知 attribute/`a=crypto` 原样，重算 `Content-Length`，非法 SDP fail-open 并计数，2026-12-27，见 §8.15） | 仍不做完整 SDP offer/answer/SBC |
| SRTP 强制策略 | FreeSBC/合规 | `[独立版]` edge 对明文 SDP 返回 488 | 完善密钥协商与回退 |
| SIPREC 接入 | siphon | `[已接入]` 元数据 XML、RFC 7866 会话 INVITE/200/ACK/BYE、通话应答后建会话/清理时 BYE、`rustpbx-media` 非阻塞 RTP tap 中继、`call::siprec::tests` 14 passed / 1 ignored、SIPp UAS mock；真实 `ossrs/srs` 端到端录制待环境 | 录音合规扩展 |
| 录音列表/播放/投递接收方 | siphon/NICE | `[已接入]` 录音列表/播放（`GET /call-records/{id}/recording`）、上传投递（`src/callrecord/recording_upload.rs`，§G-14） | 投递重试与权限细化 |
| 按数据类型配置保留策略 | siphon | `[已接入]` `src/retention.rs` 按数据类型保留策略 + 统一清理 worker（4 项单测通过），campaign 已按活动留存 | 按部署策略调优周期 |
| RTP 质量采集（RTCP jitter/loss/MOS） | rvoip/diago/FreeSBC | `[已接入]` 逐通话 RTP 质量指标与简化 MOS 经 `rustpbx-telemetry` 接入 `/metrics`（§G-14） | 生产阈值调优 |

### 3.7 CDR / 计费 / Mediation / 配额

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| CDR/SipFlow/每日 rollup/报表 | RustPBX 既有 | `[既有]` | 保留 |
| 冻结 CDR（frozen CDR）+ 不可变计费输入 | siphon | `[已接入]` campaign 接通终态冻结 CDR + 主 PBX 通话记录 hook 汇入冻结 CDR（`source=campaign|pbx`、幂等键 `campaign_call_id`、同事务扣配额、整数微单位计价） | — |
| 费率规则（最长前缀等） | siphon/billing | `[已接入]` `billing_rate_rule` 租户级持久化 + 最长前缀匹配 + `GET/POST/DELETE /billing/rate-rules` | 时间段/阶梯费率 |
| HMAC 签名 webhook + 重试/DLQ | siphon | `[已接入]` 冻结 CDR 同事务写 outbox 并按租户订阅扇出 `billing_webhook_delivery`，HMAC-SHA256 SignedEnvelope 逐订阅密钥签名/常量时间验签，后台投递 + 指数退避 + dead_letter + 手动重试；租户级订阅 CRUD（同租户 URL 唯一） | 多实例防重复投递由接收端幂等键兜底 |
| quota / rate limit 执行 | siphon | `[已接入]` campaign start 402 `quota_exceeded`、run_loop 取号前阻断并暂停、成交后原子累计 used | 并发拨号预留额度 |
| 计费报表/mediation 对外接口 | siphon | `[已接入]` `GET /billing/reports/usage`（按中继/按日聚合）、`GET /billing/mediation/export?format=csv|json` | — |

### 3.8 可观测性与质量分析

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| Prometheus 指标与呼叫/租户/trunk 标签 | RustPBX 既有 + FreeSBC/telemetry | 既有指标 `[既有]`；标签/聚合 `[原型]` | 主链路暴露指标 |
| OTel/OTLP 社区版导出 | 文档缺口 + rvoip | Prometheus 已接主链路 `[已接入]`（通话质量 hook + `/metrics`）；OTLP/HTTP JSON 导出已接入（`rustpbx-telemetry::render_otlp_metrics_json` 无外部依赖生成 ExportMetricsServiceRequest，主程序 `otlp_metrics_json` + observability `otlp_endpoint` 后台 HTTP 推送，支持 `otlp_interval_secs`/`otlp_timeout_secs`，无样本跳过，取消令牌退出） | 可选后续：OTLP gRPC/tracing 导出与 collector 集成部署文档 |
| 逐通话质量分 | siphon | `[已接入]`（简化 MOS）`rustpbx-telemetry::CallQualityStore` + `src/telemetry.rs::CallQualityHook` 从 CDR `media_quality` 计算并按 call_id/tenant_id/trunk 输出 Prometheus 与 OTLP JSON | 基于 RTCP/RTP 指标精细化 |
| SIP ladder / SIP+RTCP 抓包 / pcap 下载 | siphon + SipFlow 基础 | `[已接入]` `crates/rustpbx-sipflow/src/{ladder,pcap}.rs` 提供 ladder 生成、SIP+RTCP 抓包与 pcap 下载 | Console 集成查看 |
| 日志/指标外送 | siphon | `[既有]` 日志与指标基础 | OTel/外部系统 |
| 外呼时序指标与告警 | campaign | `[已接入]` | — |

### 3.9 公网边缘 SBC（最小防护代理）

> 边界：`rustpbx-edge` 只做最小防护代理（见 §2.2 non-goals），不是完整 SBC，不实现 B2BUA/registrar/转码/通用 SDP offer-answer 改写/TURN/ICE（仅 opt-in `[sdp_rewrite]` 地址/端口改写）；TURN 用 coturn。

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| SIP UDP/TCP/TLS 代理 | FreeSBC | `[独立版]` UDP/TCP 代理 + TLS（rustls，单证书/任意 SNI，不支持 per-tenant SNI） | 长连接容量与 TLS 运维文档 |
| 拓扑隐藏（Via/Contact/Record-Route/Path 改写） | FreeSBC | `[独立版]` | 覆盖更多头（SDP 改写为 non-goal） |
| 扫描识别 + 滑动窗口限频 | FreeSBC | `[独立版]` | 每 IP/每账号维度与黑名单持久化 |
| RTP/SRTP 不透明中继（多客户端学习表） | FreeSBC + symmetric RTP | `[独立版]`（已由单客户端改多客户端） | 超时/容量/防放大加固 |
| WebRTC HTTP/WS 反代 | FreeSBC | `[独立版]` | 与 coturn TURN/ICE 配合 |
| Prometheus 指标与策略字段（`prometheus_path`/`webrtc_public_entry`/`srtp_required`） | FreeSBC | `[独立版]`（已真正生效） | 补指标项 |
| 默认配置文件与运维入口 | FreeSBC | `[已接入]` 默认 `config/edge.toml` 已入库（`TlsConfig` 校验证书成对、监听地址格式），其余 `/config/*` 仍为运行时忽略 | 配置样例与校验完善 |
| 健康检查 `/healthz` | 生产运维要求 | `[独立版]` 明文 HTTP 与 HTTPS 均可响应，含 `edge_health_checks_total` 指标与测试 | 接入负载均衡探活 |
| 通用 SDP 改写、TURN、ICE、转码、完整 SBC/B2BUA/registrar | FreeSBC/WebRTC | **non-goals**：TURN 用 coturn；通用 SDP 改写（仅保留 opt-in 地址/端口改写）/长连接先用 Kamailio/OpenSIPS/rtpengine 对照或过渡 | 不把 `rustpbx-edge` 扩成自研 SBC |
| 边缘压测/长稳测试（含 7×24） | FreeSBC/rvoip | `[已接入]`（有界 soak）`scripts/soak_sipp.py` 900s / 7200 呼叫全成功、0 健康异常、预热后 RSS +41.16 MiB；72h/168h 长稳 `[待做]` | 专用长稳机补 72h/168h 报告 |

### 3.10 集群、高可用与滚动升级

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| 单机热重载与 rolling handover | RustPBX 既有 | `[既有]`（`docs/rolling-handover.md`、`src/rolling.rs`） | 保留并实测 |
| 共享数据库多节点 | siphon/Kazoo | `[已接入]` 部分：会话注册表 `db`/`memory`/`redis`/`valkey`/`noop` 后端 + 节点心跳 + home-proxy 路由，e2e `tests/proxy_e2e/test_cluster_*`（共享 sqlite）；共享 PG 多实例编排门禁已完成（`scripts/cluster_multinode_smoke.sh`，本机 2/3 节点 + 共享 PostgreSQL + `db`/Redis 会话后端真实进程呼叫/排空/强杀演练全部通过，§8.15）；跨节点故障切换阶段 A/B/C 代码已完成（`dialog_snapshot.rs` + `dialog_takeover.rs`，单测 19 passed / 1 ignored，§8.15） | CI 手动 job（`cluster-smoke` 等 5 项）待 GitHub runner 实跑；真实双进程 SIP re-INVITE 接管演练 kill/term/postgres 三模式各 12/12 PASS（`scripts/dialog_takeover_drill.py`） |
| Redis/Valkey registrar | siphon/Kamailio | `[已接入]` 部分：会话注册表 `redis`/`valkey` 后端（`src/call/runtime/redis_session_registry.rs`，共享 RESP2 客户端 `src/call/runtime/redis_resp.rs`，Lua 原子语义、TTL/心跳/年龄清扫、8 项单测 + 真实 Redis 联调测试 `real_redis_lua_scripts_roundtrip` 已于 2026-12-27 在本机 Redis 3.0.504 通过）与 trunk 注册归属租约 Redis 后端（`src/proxy/trunk_lease.rs`，Lua acquire/renew/release + `real_redis_trunk_lease_lifecycle`）以及 SIP AOR `Locator` 的 Redis 后端（`src/proxy/locator_redis.rs`，`[proxy.locator] type="redis"`，Lua 原子注册 + compare-and-delete 清理，单测 4 项 + 真实 Redis 集成测试 6 项通过） | 共享注册状态（session registry / locator 均可插拔为 redis，trunk 租约按同后端选择存储）；剩余 Redis 7/Valkey 8 矩阵与双进程 SIP 注册互通 e2e |
| Trunk 注册漂移处理 | siphon | `[已接入]` 本地漂移检测 + 30s watcher 自动 reconcile + AMI `drift` 快照 + 跨节点注册归属租约（`src/proxy/trunk_lease.rs` memory/db/redis 存储 + `trunk_registrar.rs` standby 降级 + AMI `owner_node`/`lease_epoch`，2026-12-27，见 `docs/cluster-multi-node_zh.md`） | 跨节点故障接管的会话恢复（媒体接管） |
| 升级排空、新旧版本并行运行 | siphon | `[既有]` 全局 draining + `graceful_shutdown` + rolling handover（进程内新旧交接、端口移交） | 与容器滚动发布演练扩展 |
| 节点故障切换/会话恢复 | siphon/Kazoo | `[已接入]` 阶段 A/B/C（2026-12-27）：通话快照 schema v2（`recovery` 可恢复 Dialog 状态、`tenant_id`、`handover_requested`）+ 四种存储 + 后台发布器（300s 接管宽限期）+ AMI 查询 + `evaluate_takeover`/`TakeoverTracker`（`src/call/runtime/dialog_snapshot.rs`）；`src/call/runtime/dialog_takeover.rs` 实现 drain 释放 `handover_requested` 快照、`SessionRegistry::live_nodes()`、`DialogTakeoverWatcher` + `TakeoverController`（失败/超时/不支持落 `node_lost` CDR，503 + `{other:"node_lost"}` + `takeover_*` 元数据，5 分钟去重清理）与 `ReinviteTakeoverExecutor`（双腿 Dialog 恢复 + Contact/Route 重写 + 媒体 re-INVITE 重锚定 + `MediaBridge` + 监督任务）；测试 `dialog_snapshot::tests` 11 passed / 1 ignored、`dialog_takeover::tests` 8 passed、真实 Redis 1 项通过；多进程节点终止/重启演练已由 `scripts/cluster_multinode_smoke.sh` 覆盖（存活节点继续服务、死节点注册行与快照被清扫回收，§8.15），真实双进程 SIP re-INVITE 接管演练 kill/term/postgres 三模式各 12/12 PASS（`scripts/dialog_takeover_drill.py`）；剩余外部环境矩阵 | 外部 SIP 对端接管演练与 Redis 7 / Valkey 8 矩阵 |

### 3.11 外部集成 / OpenAPI / MCP / AI 能力配置

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| RWI / outbound / webhook | RustPBX 既有 | `[既有]` | 保持兼容，增签名/重试 |
| OpenAPI 全量文档 | siphon | `[已接入]` `scripts/generate_openapi.py` 从实际路由注册生成 `docs/api/openapi.json`（当前 264 paths / 339 operations），`GET /api/openapi.json` 公开返回，单测校验源码路由全量覆盖（缺失/陈旧即失败），详见 §8.13 | `--check` 纳入漂移门禁 |
| 组织级 API token scope | siphon | `[已接入]` 主程序 `/api` 接受数据库哈希存储的租户 token（`Bearer`），scope 映射为 console RBAC 权限，非 GET 写审计；`/api/control/*` 管理 API（租户/令牌/审计、同事务审计、跨租户拒绝、scope 子集校验）；`[[console.control_bootstrap_tokens]]` 启动引导（哈希入库、已吊销不复活、配置校验）；静态 `[console.api_tokens]` 仍优先 | 与权限组、配额统一；主程序业务表租户化 |
| 每组织 MCP server | siphon | `[已接入]` 产品域 `POST /api/mcp`（JSON-RPC 2.0 2025-03-26：`initialize`/`ping`/`notifications/*`→202/`tools/list`/`tools/call`；6 个只读工具 extensions/trunks/routes/call_records/compliance，按 console RBAC 权限过滤与拒绝 403、租户取 token 所属用户、传 `tenant_id` 报 -32602、trunk 永不返回认证凭据、未知参数 `isError`）；campaign 控制面 `POST /campaign/v1/mcp`（10 工具），详见 §8.14 | 写工具/更多产品域工具按需扩展 |
| 组织自选 AI 提供方/本地 GPU | siphon | `[已接入]` `[ai]` 服务端目录（llm kind `openai_compatible\|anthropic\|local_gpu`，stt `openai_compatible\|local_whisper`，tts `http`，超时 100–60000ms，URL 仅 http(s)，名称唯一与默认项存在校验）；租户选择表 `rustpbx_tenant_ai_settings`（可在 `allow_tenant_selection=true` 时选择 provider/model/voice），解析顺序租户选择优先于服务端默认，详见 §8.14 | 真实本地 GPU 推理服务编排 |
| Prompt TTS、厂商 STT/摘要配置 | siphon | `[已接入]` `POST /console|/api/settings/ai/prompt-tts`（1–2000 字，返回 provider/voice/format/content_type/audio_base64）与 `POST /console|/api/settings/ai/transcribe`（audio_base64 ≤8MiB，audio/* 或 octet-stream，返回 provider/model/text/language）；目录 API 仅暴露 `has_api_key` 布尔与脱敏字段，密钥只存服务端配置且不落日志/响应；`POST /console|/api/copilot/ask` 复用 LLM 目录做运营问答，详见 §8.14 | 密钥引用/启动告警已接入（G-23）；内置 `vault:`/`kms:` 引用与外部 KMS agent 注入 |
| Copilot | siphon | `[已接入]` `POST /console|/api/copilot/ask`（`dashboard:read`，问题 ≤1000 字，按租户实时汇总 extensions/active trunks/routes/24h 呼叫与状态分布作为上下文，调用租户选择或服务端默认 LLM；未配置 503、上游失败 502，上下文与响应不含密钥），详见 §8.14 | 对话式多轮/可执行操作 |

### 3.12 IMS / Teams / XCAP

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| IMS transfer/conference/queue | siphon README 披露/IMS 需求 | `[待做]`（P3 延后；已核对现状/边界/触发条件，见 `docs/long-tail-protocols_zh.md`） | 长周期，待业务触发 |
| Microsoft Teams Direct Routing | siphon | `[待做]`（P3 延后；见 `docs/long-tail-protocols_zh.md`） | 证书/路由/SBC 对接，待业务触发 |
| XCAP | siphon | `[待做]`（P3 延后；见 `docs/long-tail-protocols_zh.md`） | 后续 |

### 3.13 内核可替换性（P6，降为观察项）

| 能力 | 来源 | 现状 | 下一步/落点 |
|---|---|---|---|
| trait 边界预设计 | 讨论定案修订 | `rustpbx-traits` 零引用，已从 workspace 删除；不预设计 `SipTransport`/`DialogLayer` 等 trait | 只有当真实 adapter 需求出现时才抽取边界，不再保留空 trait crate |
| 巨型文件物理拆分（`session.rs`/`server.rs`/`config.rs`） | 工程审计 | `[已接入]` 已完成门面子模块拆分（`src/rwi/session/`、`src/proxy/server/`、`src/config/`），导出路径不变 | 保持导出稳定 |
| rsipstack ↔ rvoip-sip 替换评估 | rvoip | 观察项（`[待做]`）：不预设切换 | 仅当 Phase 6 基准数据证明替换更优时才评估 |

## 4. 分阶段实施计划

原则：**不再无限新增“零接线原型 crate”。每个阶段必须有可运行入口、接线点或独立二进制，并有可重复运行的验收测试。** 阶段顺序以用户优先级为准：AI 外呼/话术/编排已提前完成；之后先收口已投入的 P0–P6 原型，再向控制面、电话业务、规模化推进。

### Phase 0：已落地基线（2026-12-16 前）

- `rustpbx-campaign`：`[已接入]`（由 `[campaign].enabled` 挂到 `/campaign/v1`），外呼 AI 链路全套能力；控制面已数据库化（`rustpbx-tenant`/`rustpbx-authz`：租户 CRUD、哈希 token、scope 中间件、审计与管理 API、控制面管理写操作审计与业务同事务），SQLite 与 PostgreSQL 均实测通过。
- `rustpbx-edge`：`[独立版]` 二进制，SIP/RTP/WebRTC 反代、TLS 终止、`/healthz` 健康检查、默认 `config/edge.toml`、设备级测试 33 项（含 TLS `/healthz`、证书校验与 opt-in SDP 改写/fail-open 用例）。
- `rustpbx-flow`：`[已删除]`（重复的 `flow.nodes.v1` 原型已按 Phase 1b.4 删除，版本化 flow 统一为 campaign `flow.v1`）。
- P6 物理拆分 `[已接入]`：`src/config/`、`src/proxy/server/`、`src/rwi/session/`；`rustpbx-traits` 已删除（零引用）。
- `rustpbx-testkit`：`[独立版]` 可执行门禁 CLI（协议向量 + manifest gate + maturity），lib 5 项 + CLI 2 项测试。
- `rustpbx-tenant` / `rustpbx-authz` / `rustpbx-billing`：`[已接入]`（campaign 真实依赖，SQLite + PG 实测；billing 已在 campaign 外呼终态完成冻结 CDR/配额/签名 webhook outbox 闭环，见 campaign 文档 §16）；`rustpbx-telemetry` 已接入主程序通话记录质量 hook 与 `/metrics` 抓取（`src/telemetry.rs`、`src/addons/observability/mod.rs`）。
- 已完成文档：`docs/campaign-ai-outbound-plan_zh.md`（campaign 实施与业界对标）、`docs/code-analysis-vs-siphon_zh.md`（siphon 对比与差距）。

### Phase 1a：优先交付——门禁 + 控制面纪律 + 边缘最小防护（2026-12-16 已完成）

| 工作包 | 来源 | 交付 | 验收标准 | 证据 |
|---|---|---|---|---|
| 1a.1 测试门禁 | rvoip、Caracola、SIPp | `rustpbx-testkit` 独立 CLI：`vectors`（真实 `rsipstack` parser 执行 8 条 RFC 4475/3261 向量）、`gate --manifest`（未知 case/未通过阻断，`--allow-unverified` 仅放宽缺失观测）、`maturity` | 无 manifest 时 `gate` 退出码 1；完整 stable manifest 退出码 0；协议向量全部通过 | `crates/rustpbx-testkit/{src/lib.rs,src/main.rs,tests/cli.rs}`；`cargo test -p rustpbx-testkit` |
| 1a.2 控制面纪律 | hellory_vue、siphon | `rustpbx-tenant` + `rustpbx-authz` 接入 campaign 控制面：数据库化租户/token/审计、scope 中间件、管理 API、控制面管理写操作（租户创建/修改、token 签发/吊销）审计与业务同事务；审计失败回滚业务、失败请求补记状态码 | 跨租户拒绝/令牌吊销/过期/租户禁用/防伪造 `tenant_id`/审计不含明文或 hash/同事务回滚、PG 端到端测试 | `crates/rustpbx-campaign/tests/tenant_security.rs`；`crates/rustpbx-tenant/src/lib.rs` 单测 `mutation_and_audit_commit_atomically`；`cargo test -p rustpbx-tenant -p rustpbx-authz -p rustpbx-campaign -- --include-ignored` |
| 1a.3 边缘加固 | FreeSBC/rasonyang、WebRTC 运维 | `rustpbx-edge` 最小防护代理：默认 `config/edge.toml` 入库、SIP-TLS/HTTPS 监听（rustls ring，证书/密钥成对校验）、`/healthz` 健康检查与指标、non-goals 明确（非完整 SBC/B2BUA/registrar/转码/TURN/ICE/SDP 改写，TURN 用 coturn） | 默认配置校验；TLS 证书构建/畸形 PEM 拒绝；明文与 TLS `/healthz` 测试 | `crates/rustpbx-edge/{src/config.rs,src/tls.rs,src/metrics.rs,src/proxy.rs,src/main.rs}`；`config/edge.toml`；`cargo test -p rustpbx-edge` |
| 1a.4 文档与许可边界 | 评审修订 | 固定 FreeSBC `URL+commit+SPDX`；参考项目分主表/附录不采纳清单；子域名改复杂度取舍；双 ORM 收敛决定；补齐 IdP/TURN/观测/STT-TTS/密钥/测试环境选型；本机命令移入附录 | 文档无“以仓库 LICENSE 为准”；主表无无交付物参考项；组件选型表齐全 | 本文 §2.7/§2.8/§6/附录 9/附录 10；`docs/campaign-ai-outbound-plan_zh.md` §0.2/§0.3/§7.5/§15 |

**Phase 1a 出口标准**：上述 4 个工作包测试全绿（含 ignored 的 PostgreSQL 用例）；`cargo +stable check --offline -p rustpbx` 通过；`rustpbx-traits` 零引用问题已删除解决。

### Phase 1b：其余原型 crate 取舍与主程序推广（下一优先）

目标：把 `[原型]` 变成 `[已接入]` 或明确删除，不再让 workspace 里长期存在零引用 crate；把控制面纪律推广到主程序其他控制面路由。

| 工作包 | 来源 | 交付 | 验收标准 |
|---|---|---|---|
| 1b.1 主程序控制面推广 | siphon/hellory_vue | **已完成（控制面身份与管理 API）**：`/api` 认证中间件接入 `TenantStore` 数据库 token（哈希解析、吊销/过期/禁用租户拒绝、scope→RBAC 权限、`ControlPlanePrincipal` 注入、非 GET 审计）；`/api/control/*` 租户/令牌/审计管理 API（平台/租户权限边界、跨租户拒绝、签发 scope 子集约束、管理写审计同事务、失败响应补审计、token 响应 `no-store`）；`[[console.control_bootstrap_tokens]]` 引导配置校验+哈希种子（已吊销不复活、与静态 token 去重）；`AppStateBuilder` 启动建 `TenantStore` 并 `ensure_schema` | 选定路由有跨租户拒绝 + 审计同事务测试（已覆盖：`src/api/mod.rs` SQLite + PG ignored 用例）；既有 console 业务表租户化另列 Phase 2 |
| 1b.2 遥测接线决策 | rvoip/diago/FreeSBC | **已完成（Prometheus 接线 + OTLP/HTTP JSON 导出）**：`rustpbx-telemetry` 增加有界 `CallQualityStore`（按 `call_id`/`tenant_id`/`trunk` 标签，FIFO 淘汰）与简化 MOS 估算，`render_otlp_metrics_json` 无外部依赖生成 OTLP ExportMetricsServiceRequest（5 个 gauge、JSON 转义、64 位整数按字符串编码）；主程序新增 `src/telemetry.rs::CallQualityHook` 挂到 `CallRecordManager` 核心 hook，从 CDR `media_quality` 采集主叫/被叫 trunk 侧 RTP 包数、jitter、loss 并注册质量指标，observability addon 的 `/metrics` 与 `render_prometheus` 追加输出，`otlp_endpoint` 配置后在 `initialize` 启动后台推送任务（默认 15s 间隔/5s 超时、跳过空样本、取消令牌退出）；同时修复 `extract_trunk_media_quality` 兼容实际 camelCase 字段（`lossPct`/`jitterUs`/`rttUs`）与历史 snake_case | 指标带 call_id/tenant_id/trunk 标签并有测试（`rustpbx-telemetry` 4 项、`src/telemetry.rs` 5 项、observability 配置 2 项） |
| 1b.3 计费/mediation 决策 | siphon | **已落地（campaign 侧）**：`rustpbx-billing` 整数微单位计价 + 最长前缀费率 + 时间段/阶梯费率，campaign 拨号前按估算预留配额、接通终态同事务冻结 CDR/扣配额/写 outbox、任务结束后释放预留，管理员费率/quota/CDR/outbox API，签名 webhook 重试/DLQ/手动重试、租户级多订阅 CRUD 与逐订阅签名扇出、主 PBX CDR hook 汇入（`0009` + `src/callrecord/billing_hook.rs`）；测试见 `crates/rustpbx-billing/src/lib.rs`（8 项）与 `crates/rustpbx-campaign/tests/billing.rs`（10 项，SQLite 实测），PG 迁移与配额预留/主 PBX 结算用例见 `tests/tenant_security.rs` | 已覆盖 campaign 与主 PBX 通话记录 hook；外部真实 SIP 端到端见 C-02 |
| 1b.4 flow 统一决策 | siphon、现有 IVR/RWI | **已决策并落地（保留 campaign 版本）**：删除重复原型 crate `rustpbx-flow`（workspace/CI/文档同步清理），统一使用 campaign `flow.v1`；campaign 新增 `POST /flows/{id}/simulate`（按版本/最新版模拟并返回 `visited`，支持 `simulated_now_ms` 模拟时钟，校验模板变量）与 `POST /flows/{id}/rollback`（复制指定历史版本为新的不可变版本，历史版本永不改写）；新增 `schedule` 节点（时区/营业时段/星期/节假日 + `open_next`/`closed_next` 路由，校验、编译、模拟）；跨租户 404、非法版本/配置 400、未知字段 400 | 版本不可变/回滚/模拟器集成测试 `tests/scripts_flows.rs::flow_simulate_and_rollback_keep_versions_immutable`、`schedule_flow_node_simulates_with_simulated_clock`；单元测试 `compile::tests::schedule_node_validates_compiles_and_routes_by_simulated_clock`；调用期运行后端节点执行已接入（campaign `compile_runtime` → 内联 `ivr` 树定义 → 主程序既有树 IVR/队列/voicemail/转接执行器，§8.14） |
| 1b.5 campaign 收尾 | 业界与 siphon | STT/摘要脱敏、handoff 节点、运营看板所需接口核对；真实 SIP 端到端在测试环境可用时补齐 | 脱敏测试；handoff 流程模拟测试；真实外呼可验证（环境阻塞则记录替代路径验证） |
| 1b.6 依赖审计门禁 | 评审建议 | CI 增加 `cargo tree` 零引用/原型 crate 检查，防止状态漂移（当前 workspace 已无零引用库 crate：`rustpbx-telemetry` 接入主程序、`rustpbx-flow` 删除）；已落地 `scripts/check_unused_crates.py`（不依赖 cargo，解析 workspace 成员/普通+构建+目标依赖图，从根包与二进制 crate 计算可达性）并接入 `.github/workflows/ci.yml` lint job，合成 fixture 验证存在孤立 crate 时退出码 1 | 零引用新 crate 触发检查失败（门禁脚本已接入） |

**Phase 1b 出口标准**：P0–P6 不再有“主链路零引用且无计划”的 crate；每个剩余 crate 要么接入，要么明确删除/替换；`cargo check --workspace` 与相关测试通过；CI 权威命令不带本机路径/离线参数。

### Phase 2：控制面 SaaS 化（多组织 + 身份安全）

| 工作包 | 来源 | 交付 | 验收标准 |
|---|---|---|---|
| 2.1 多组织/角色管理 | siphon + hellory_vue | 逻辑租户管理 API、operator/组织角色（不使用 hostname 隔离）、组织禁用、租户配置渲染 | 跨租户隔离测试；禁用组织全部接口拒绝；行带 `tenant_id` |
| 2.2 登录安全 | siphon | OIDC/SAML、Passkey/WebAuthn；TOTP 2FA 已完成（`src/console/handlers/mfa.rs`），补集成测试 | 至少一种外部 IdP 登录闭环测试；WebAuthn 注册/登录测试；2FA 流程测试 |
| 2.3 权限组与 API token | siphon | 权限组、scope 校验、token 生命周期、审计同事务 | 权限越界 403/404 测试；审计与业务同事务回滚测试 |
| 2.4 合规策略 | siphon/FCC | 保留策略、legal hold、地址/国家限制、配额执行 | 策略拦截测试；数据删除/保留边界测试 |
| 2.5 租户品牌展示 | 用户 UX 定案 | 登录页与 Console 展示租户 logo/title/icon；租户身份始终来自登录态 | 只改展示不参与鉴权；缓存/登录边界测试 |

**Phase 2 出口标准**：所有控制面写接口具备租户隔离与审计同事务测试（含回滚）；至少一种 IdP 完成登录闭环；权限越界 403/404 用例覆盖；密钥不以明文进日志/API/审计；`cargo test` 全绿且 PG 集成测试通过。负责人：控制面后端 + 测试环境负责人。

### Phase 3：电话业务、录音合规与 WebRTC 产品化

| 工作包 | 来源 | 交付 | 验收标准 |
|---|---|---|---|
| 3.1 分机与开通 | siphon/FreePBX | 分机/SIP 凭据管理、开通链接/二维码 | 分机 CRUD 与注册成功测试 |
| 3.2 Trunk 健康与故障切换 | siphon/RustPBX 现有 | 注册健康检查、故障切换、按组织 trunk/outbound flow | 断 trunk 切换测试；注册恢复测试 |
| 3.3 号码/拨号计划/呼控 | siphon/FreePBX | 号码归属、DND、转移、feature code、代接、park、ring-all 队列 | 每项功能有集成测试 |
| 3.4 Voicemail/录音闭环 | siphon/NICE | 邮件投递、录音列表/播放/投递接收方、按数据类型保留、SIPREC 接入 | 录音生成→播放→投递测试；SIPREC 接入测试 |
| 3.5 浏览器电话与 NAT 穿透 | siphon/WebRTC | 浏览器软电话、ICE/TURN（coturn，TURN over TLS 443）；edge 最小 WebRTC 反代入口 | 浏览器注册/呼叫测试；TURN 443 穿透测试；coturn 部署文档 |
| 3.6 实时通话运营 | siphon | Console 实时通话列表、强制挂断、质量查看 | 呼叫状态实时更新；挂断权限测试 |

**Phase 3 出口标准**：分机开通→注册→外呼→录音/投递全链路集成测试通过；trunk 断线切换演练通过；浏览器软电话经 coturn 完成 NAT 穿透测试；真实 SIP 测试环境（SIPp + Asterisk/FreeSWITCH/Kamailio 对端）有固定 owner 与可重复测试脚本；性能/长稳（含 edge 7×24 压测）在独立阶段产出报告，不阻塞基础功能交付。

### Phase 4：可观测、集成与 AI 生态

| 工作包 | 来源 | 交付 | 验收标准 |
|---|---|---|---|
| 4.1 质量分析与抓包 | siphon | 逐通话质量分、SIP ladder、SIP/RTCP 抓包与 pcap 下载 | 通话结束后可查看 ladder/质量分/下载 pcap |
| 4.2 OpenAPI/MCP | siphon | 全量 OpenAPI 文档、组织级 MCP server（含租户隔离） | 文档覆盖全部公开端点；MCP 越权拒绝测试 |
| 4.3 AI 供应商与语音配置 | siphon/云厂商 | 组织级 AI 提供方选择、本地 GPU、Prompt TTS、STT/摘要配置、转写/脱敏 | 配置校验测试；密钥不出现在日志/API 响应；租户隔离测试 |
| 4.4 Copilot 与运营辅助 | siphon | 后续按产品需要排期 | 单独验收 |

**Phase 4 出口标准**：观测栈（Prometheus/Grafana/Loki/Tempo 或客户等价云服务）部署文档与仪表盘可复现；OTLP 导出与关键指标有集成测试；OpenAPI 覆盖全部公开端点且 MCP 越权测试通过；STT/TTS/LLM provider 可插拔并有超时/失败降级测试，密钥不落前端/日志且支持轮换；延迟预算（P95 目标）有实测报告。

### Phase 5：集群高可用、滚动升级与长周期协议

| 工作包 | 来源 | 交付 | 验收标准 |
|---|---|---|---|
| 5.1 多节点共享状态 | siphon/Kazoo | 共享 DB 多节点部署、Redis/Valkey registrar、trunk 注册漂移处理 | 双节点注册/呼叫故障切换演练 |
| 5.2 升级排空 | siphon/RustPBX rolling handover | 零中断滚动升级、新旧版本并行、会话排空 | 滚动升级期间既有通话不中断；注册自动恢复 |
| 5.3 集群压测与指标 | rvoip/Kamailio | 集群级 CPS/并发/故障注入测试 | 发布门禁报告 |
| 5.4 IMS / Teams Direct Routing / XCAP | siphon 边界功能 | 按业务需要分项实现 | 每项独立互联/协议测试 |

**Phase 5 出口标准**：多节点故障切换与滚动升级演练脚本可重复执行且既有通话不中断；集群级压测/故障注入报告含 CPS/p50/p99；edge 长稳压测独立报告；每项长周期协议有独立互操作验证记录；所有节点配置边界符合“dev 单机、prod 用户自配”的部署约定。

### Phase 6：内核可替换性评估（观察项，不预设切换）

- 用 Phase 1 的 testkit 在同一硬件上跑 rsipstack 当前内核 vs rvoip-sip 候选的互通/性能/稳定性矩阵。
- 只有门禁数据明确证明替换更优时才评估替换 SIP 栈；媒体栈同理。**不预设计替换 trait**，已删除零引用的 `rustpbx-traits`，不为其复活提前写 adapter。
- 在此之前保持 `rsipstack 0.8.13` + `rustrtc 0.6.16`，不因“上游证据好看”而全盘替换。

## 5. 验收与测试总约定

1. **测试命令（CI 权威门禁；不含本机路径/离线/单并发参数）**：

```bash
cargo test -p rustpbx-testkit -p rustpbx-tenant -p rustpbx-authz -p rustpbx-campaign \
  -p rustpbx-edge -p rustpbx-telemetry -p rustpbx-billing
cargo check --workspace
```

本机开发命令（`CARGO_TARGET_DIR=F:/rustpbx_target`、`--offline`、`CARGO_BUILD_JOBS=1`、`unset RUST_MIN_STACK`、`RUSTPBX_TEST_POSTGRES_URL`）仅是当前 Windows 开发机的资源约束，见附录 10，不作为永久验收标准。

2. **阶段门禁**：每个工作包必须有对应的单元/集成测试；涉及租户的必须有跨租户拒绝测试；涉及 webhook/事件的必须有幂等测试；涉及外呼/媒体的必须有模拟或本机 SIPp 回归；涉及许可证参考的项目不得复制代码，评审时检查。
3. **状态如实更新**：完成一项只把该项从 `[原型]`/`[待做]` 改为 `[已接入]`/`[独立版]`，并附测试证据；不再使用“全部对齐/完整覆盖”之类笼统表述。
4. **发布前清理**：workspace 不允许长期保留零引用原型 crate；要么接入，要么删除或明确标为实验 feature gate。

## 6. 红线与取舍

- 不做多仓库源码硬合并；不把 Go/C/Elixir 代码搬进 Rust 内核；参考项目只学设计/语义/测试方法，凡复制代码必须先在 `docs/third_party_manifest` 登记仓库 URL+commit+SPDX 并确认许可证兼容。
- `diago` 是 MPL-2.0，只学设计不复制；`OpenRings` 是 AGPL-3.0+商业许可，不未经授权并入；Asterisk/FreeSWITCH 等只参考行为语义；RustPBX 商业 add-on 不同源不合并。不引入 Pion(MIT)/LiveKit(Apache-2.0)/Pipecat(BSD-2-Clause)/str0m(双许可)/MediaSoup(ISC) 是语言与边界/运维一致性原因，不是许可证问题。
- 租户安全红线：`tenant_id` 只来自登录态/服务端 token，不接受前端传参、客户端/调用方不猜租户。**不使用子域名是部署/运维复杂度与产品形态取舍（证书、OIDC 回调、泛解析、Cookie 跨域），不是安全红线。**
- 新模块只用 `sqlx 0.9`；存量 SeaORM 2 不重写、不双写，不新增 SeaORM 模型/迁移（双 ORM 收敛决定见 §2.7）；原生运行优先，Docker 只作可选打包。
- `rustpbx-edge` 边界固定为最小防护代理：不做完整 SBC/B2BUA/registrar/转码/通用 SDP offer-answer 改写/TURN/ICE（仅 opt-in `[sdp_rewrite]` 地址/端口改写）；TURN 用 coturn，通用 SDP 改写/长连接先用 Kamailio/OpenSIPS/rtpengine 对照或过渡。
- 现有 SIP/RTP 呼叫主干默认冻结，新能力以旁路服务/独立 crate/独立二进制接入；必须先有测试门禁再谈内核替换；不为内核替换预设计 trait。
- 对外表述以代码与测试为准：`[原型]` 不等于交付，`[独立版]` 不等于完整产品；真实状态见本文第 0/2/3 节与 `campaign-ai-outbound-plan_zh.md` §12/§15。

## 7. 与现有文档的关系

- `docs/campaign-ai-outbound-plan_zh.md`：AI 外呼 campaign 的详细设计、API、数据模型、测试记录与业界对标矩阵；其中 §0 只是本综合计划的入口摘要，详细项目清单与分阶段计划以本文为准。
- `docs/code-analysis-vs-siphon_zh.md`：RustPBX 与 siphon 的 SIP/RTP 实现质量、功能差距与实测记录，是 siphon 能力补齐清单的来源。
- 本文件：所有讨论过的开源项目/组件/产品“取各家之长”的总清单、真实状态与分阶段实施路线。

## 8. 独立评审结论与修订建议（2026-12-16）

本节是对第 0–7 节的独立评审记录，不改变前文的状态标记；前文若与本节的“需核实/需修订”冲突，以核实结果为准。评审已按当前仓库状态同步（`rustpbx-tenant` 数据库化、campaign 控制面鉴权/审计/scope 已接入），依据为 `crates/rustpbx-tenant/src/lib.rs`、`crates/rustpbx-campaign/src/auth.rs`、`admin.rs` 与 `tests/tenant_security.rs`。

### 8.1 总评与评分

| 维度 | 分数 | 说明 |
|---|---|---|
| 路线判断（不硬合并、分层选型、内核冻结、先门禁后替换） | 8.5 | 方向正确且克制，避免跨语言硬合并 |
| 状态口径与诚实度 | 8.5 | `[原型]`/`[独立版]`/`[已接入]` 区分清楚，不夸大 |
| 组件选择正确性 | 7.5 | 主骨架稳；边缘与 P6 判断偏乐观 |
| **是否真取到各家长处** | **6–6.5** | 已落地集中在 campaign 控制面与 edge；其余不少仍停在“列出长处” |
| 可执行性与阶段划分 | 6.5 | Phase 1 过宽，Phase 2–5 缺出口标准，真实 SIP 环境为无主阻塞项 |
| 完整性与治理 | 6.5 | 缺 IdP、TURN、观测后端、STT/TTS、密钥管理、上游治理 |

> 评分是方向性判断，不是客观度量，不作为验收依据；验收以每个 Phase 的交付物、测试证据与出口标准为准。

**一句话结论**：骨架、内核、控制面、外呼四条主线选得对；已落地实现集中在 `rustpbx-campaign`（含租户/鉴权/审计/scope 控制面）、主程序 `/api/control/*`、`rustpbx-edge` 与 `rustpbx-testkit`，其余不少仍停在 `[待做]`/`[参考]`。下一步价值不在继续增加参考项目，而在把 **rvoip 测试门禁接入 CI、控制面纪律推广到既有 console 业务表、FreeSBC 边缘边界补齐（coturn 部署/SDP 改写对照）** 三件真正落成可运行代码与门禁。

### 8.2 组件选择逐项评价

| 组件 | 选择判断 | 评价 | 是否取到其“长” |
|---|---|---|---|
| RustPBX MIT 社区版 | 骨架 | 对。注册/路由/RTP/Console/CDR 完整，商业 add-on 边界清楚 | 采用了既有完整度；需补“社区版 vs 商业版功能缺口清单”与上游治理策略 |
| rsipstack 0.8.13 | SIP 内核 | 对，冻结合理 | 仅使用；缺上游跟进/补丁自持/版本 pin 流程 |
| rustrtc 0.6.16 | 媒体内核 | 对 | 同上 |
| rvoip / rvoip-sip | 质量标尺 | 对，不立即替换 | 已成 `[独立版]` 可执行门禁 CLI（协议向量 + manifest gate + maturity）；协议向量门禁已接入 CI `module-gates` job（`gate --allow-unverified`）；**最大未兑现点**：外部互通矩阵、RFC 7501/7502 性能基线未落地 |
| FreeSBC（`rasonyang/freesbc`，Go，Apache-2.0） | 独立边缘二进制 | 方向对；许可证本身不是障碍。注意与 TelcoBridges 的商业 FreeSBC 是两个同名项目，文档需固定为 `github.com/rasonyang/freesbc` + commit + SPDX | 部分：限频/扫描/拓扑隐藏/RTP 中继、TLS 终止、`/healthz`、默认配置已在 `[独立版]`；SDP 改写已 `[独立版]`（opt-in `[sdp_rewrite]`，见 §8.15）；TURN/coturn 由部署组件承担（`docs/webrtc-coturn-deployment_zh.md`） |
| siphon-pbx | 控制面设计 | 概念选择正确（租户贯穿、审计与业务同事务、token 哈希、flow 版本化） | 控制面纪律已在 campaign 落地：`control_tenant`/`control_api_token`/`control_audit_log` 数据库化，token 只存 SHA-256+前缀+后四位，方法+路径 scope 中间件、非 GET 审计、管理 API，SQLite+PG 实测；**控制面管理写操作审计与业务同事务已完成（含回滚测试）**；同一纪律已接入主程序 `/api/control/*`（§8.7/§8.9）。**剩余**：既有 console 业务表缺 `tenant_id` 行级隔离与写操作审计同事务；flow 版本化/回滚/模拟已接入 campaign `flow.v1`（`/flows/{id}/simulate`、`/flows/{id}/rollback`）并删除重复原型 `rustpbx-flow` |
| hellory_vue 租户模型 | 逻辑租户 | 对 | `rustpbx-tenant`/`rustpbx-authz` 已被 campaign 实际依赖并数据库化，不再是纯原型；租户模型已覆盖 campaign 与主程序 `/api/control/*`，既有 console 业务表行级隔离待接入 |
| Asterisk / FreeSWITCH | 业务语义参考 | 对 | 偏弱：仅 AMD 落成实现，dialplan/queue/voicemail/feature code/ring-all 多为 `[待核对]` |
| Kamailio / OpenSIPS | 运维与路由参考 | 对 | 仅作测试对端；dispatcher/registrar/dialog、NAT、集群经验未转成具体设计 |
| Genesys/Five9/NICE/Amazon Connect/Twilio | 外呼产品语义 | 对 | **取到最好**：pacing、弃呼守卫、窗口、DNC、名单、AMD、摘要质检已接入 |
| OpenAI Realtime | 实时 AI | 对 | 既有桥接 + campaign 编排已接入 |
| Pion / LiveKit / Pipecat / str0m / Janus / MediaSoup / RTPEngine | 仅参考 | 选择理由应是语言/边界，而非许可证（Pion MIT、LiveKit Apache-2.0、Pipecat BSD-2、str0m 双许可、MediaSoup ISC）；“仅参考”不是失败，但应只保留会转化为设计/测试的条目 | 已转化的少：Pipecat 打断/turn detection、RTPEngine SDP 改写模型、Caracola RFC 4475 测试向量尚未落成具体设计 |
| diago / Gobelisk / OpenRings / Routr / GOPBX / Caracola / Kazoo / eSIP / YXA / NkSIP | 仅参考 | 多数边际价值低，建议移入附录“不采纳清单与理由” | Caracola 测试方法有价值，其余仅功能清单核对 |
| baresip / SIPp | 测试对端 | 对，已用 | 场景脚本 `[既有]`，自动门禁 `[独立版]`（CLI 已接入 CI；外部对端互通矩阵仍未接） |

### 8.3 “取到各家长处”分级清单

**已取到（有代码且已接入）**
- Genesys/Five9/Amazon Connect/Twilio 外呼语义 → `rustpbx-campaign`：拨号、pacing、弃呼率、呼叫窗口、频控、摘要、合规留存。
- Asterisk AMD 语义 → RWI/API/转写启发式。
- RustPBX 既有媒体/信令能力 → rsipstack + rustrtc。
- FreeSBC 防护思路 → `rustpbx-edge`：限频、扫描拦截、拓扑隐藏、RTP 中继。
- siphon + hellory_vue 控制面纪律（campaign 控制面）：数据库化租户、SHA-256 token（前缀+后四位）、方法+路径 scope、非 GET 审计、租户/令牌管理 API，SQLite+PG 实测（64 项）；同一纪律已接入主程序 `/api/control/*`。

**部分取到（有设计/原型或仅覆盖部分模块）**
- siphon 控制面纪律的剩余部分：既有 console 业务表 `tenant_id` 行级隔离与写操作审计同事务、flow 版本化/回滚。
- rvoip 测试门禁与 maturity 机制（testkit CLI 已可运行，外部互通/性能基线未接）。
- FreeSBC WebRTC 反代与 TLS 终止（缺 TURN/ICE/SDP 改写）。

**仅停留在“打算取”（无交付）**
- rvoip RFC 7501/7502 性能基线报告。
- Caracola RFC 4475 协议向量已转化为 testkit `[独立版]` 门禁；外部互通矩阵与性能基线仍待做。
- Pipecat/LiveKit 的打断、turn detection、agent 管线。
- Janus/RTPEngine 的 SDP 改写与 NAT 模型。
- Asterisk/FreeSWITCH 队列、语音信箱、呼叫转移等产品语义。
- Kamailio/OpenSIPS 集群与分发经验。
- Pion/str0m 互通测试对照用例。

### 8.4 发现的问题与遗漏

**需修正**
1. **FreeSBC 身份固定**：不是许可证风险——文档引用的是 `github.com/rasonyang/freesbc`（Go、Apache-2.0），与 TelcoBridges 的商业 FreeSBC 同名不同项目。需在选型表固定仓库 URL + commit + SPDX，避免后续混淆与误判。
2. **“以仓库 LICENSE 为准”不可作为决策**：选型表需给出 `仓库 URL + commit/tag + SPDX`；Pion(MIT)、LiveKit(Apache-2.0)、Pipecat(BSD-2)、str0m(双许可)、MediaSoup(ISC) 等并非许可证问题，不引入的理由应改为语言/边界/运维一致性。
3. **子域名条款**：不使用子域名的理由是**部署与运维复杂度**（证书、OIDC 回调、泛解析、多环境、Cookie 跨域），不是安全边界；安全红线单列为“`tenant_id` 只来自登录态/服务端 token，不采信前端传参”。目标客户为运营商/渠道商时，品牌应落在自有域名，共享平台也只考虑客户自带域名 CNAME 映射，否则直接独立部署。
4. **边缘 SBC 范围过大**：明确 `rustpbx-edge` 只做最小防护代理；TURN 直接用 coturn，SDP 改写/长连接可先以 Kamailio/OpenSIPS/rtpengine 作对照或过渡，避免自研完整 SBC。
5. **P6 内核替换**：降为基准测试观察项，不为其提前设计 trait；trait 由 Phase 1.8 的真实 adapter 需求驱动。
6. **双 ORM**：明确 Phase 2 内给出“新表走 sqlx、存量表统一或封装”的收敛决策。
7. **状态同步**：评审早期“tenant/auth 仍是原型、token 哈希待做”的判断已过时，按当前代码更正；本轮代码对账（§8.9）进一步确认：`rustpbx-traits` 已删除，`rustpbx-billing` 已接入 campaign，`rustpbx-testkit` 已有可执行 CLI；后续批次已把 `rustpbx-telemetry` 接入主程序 CDR 质量 hook 与 `/metrics`（有测试），并删除重复原型 `rustpbx-flow`，workspace 不再有零引用库 crate；且 `[已接入]` 缺测试证据链接。

**缺失的组件选型**
- IdP/SSO 具体选择（Keycloak / Authentik / 云 IdP），是 Phase 2.2 前置。
- TURN（coturn）。
- 可观测后端（Grafana/Prometheus/Loki/Tempo 或云）。
- STT/TTS/LLM 供应商对比、延迟预算与降级。
- 密钥管理（token、SIP 凭据、TTS 密钥）与轮换。
- 真实 SIP 测试环境：明确 owner、所需端口与替代路径（如 SIPp + loopback 先跑通信令闭环）。

**文档与验收**
- 所有 `[已接入]` 补测试证据链接（测试文件名/命令）。
- 本机测试命令（`F:/`、`--offline`、`CARGO_BUILD_JOBS=1`）移至附录开发笔记，CI 为权威门禁。
- Phase 1 拆为 1a（门禁 + 租户/鉴权 + 遥测）与 1b（billing + flow + traits）；7×24 压测移出 Phase 1；Phase 2–5 补出口标准与 owner。
- 建立 `cargo tree` 检查，自动发现“主链路零引用”的原型 crate，防止状态漂移。

### 8.5 建议动作（按优先级）

1. **先修文档事实与边界**（成本低、收益立竿见影）：FreeSBC 固定为 `rasonyang/freesbc` + commit + SPDX；参考项目分为“主表（会产生交付物）”与“附录不采纳清单”；补 Phase 2–5 出口标准与 owner；本机测试命令移出验收标准；子域名理由改为复杂度；许可证归因改为语言/边界。
2. **第一阶段代码聚焦三件**：
   - `rustpbx-testkit`：互通矩阵至少先有可运行 CLI、SIPp/本机交换与结果报告（先落 rvoip 门禁的最小子集）；
   - `rustpbx-edge`：最小防护代理——默认配置、TLS 终止、健康检查、明确非目标（不自研 TURN，接 coturn）；
   - 控制面纪律：把 campaign 已验证的租户/鉴权/审计/scope 模式推广到主 RustPBX 其他控制面，并决策“审计与业务同事务”是否实现。
3. **其余原型按出口标准逐个决策**：telemetry、billing、flow 不要为“消灭原型”硬接主链路，要么接真实 adapter，要么明确删除/替换。
4. **补齐组件选型后再进入 Phase 2–4**：IdP、coturn、可观测后端、STT/TTS/LLM、密钥管理各写一页对比，明确默认选择、备选与切换条件、部署配置负责人。
5. 把 3.x 的“参考”改写为“交付物 + 验收测试 + 文件位置”，避免主表长期堆积 `[待做]`。

### 8.6 评审修正记录（2026-12-16）

| 首次评审判断 | 核实后结论 |
|---|---|
| FreeSBC 许可证可能非 Apache-2.0 | 误把 TelcoBridges 商业 FreeSBC 与开源 `rasonyang/freesbc`（Go，Apache-2.0）混淆；许可证不是障碍，但文档必须固定仓库 URL + commit + SPDX |
| token 哈希/租户上下文仍为 `[原型]`/`[待做]` | 已过时：`rustpbx-tenant` 数据库化并接入 campaign；`control_api_token` 只存 SHA-256+前缀+后四位；方法+路径 scope 中间件、非 GET 审计、管理 API、SQLite+PG 实测，共 64 项测试通过 |
| 审计与业务同事务 `[待做]` | **本轮已完成**：campaign 控制面管理写操作（租户创建/修改、token 签发/吊销）在业务同一事务内写审计，`rustpbx-tenant` 回滚单测 + `tenant_security.rs` 覆盖；失败请求由中间件补记状态码 |
| 租户/鉴权覆盖范围 | 已过时：主程序 `/api/control/*` 也已接入数据库 token、scope 与审计同事务（`src/api/control.rs`、`src/api/mod.rs`）；真正未覆盖的是既有 console 业务表与路由的行级租户隔离（见 §8.9 与 G-01/G-02） |
| “仅参考项目=失败” | 标准偏高：参考项目应分层（主表产生交付物 / 附录不采纳），不要求每个都变代码；Pion 等不引入的理由是语言与边界而非许可证 |
| 评分 5.5–6 | 调整为 6–6.5，并注明评分仅方向性，不作为验收依据 |

### 8.7 评审整改落地状态（2026-12-16 本轮，已执行）

- 文档整改：FreeSBC 固定为 `https://github.com/rasonyang/freesbc` + commit `2e4bcf18a95f51901409e30aad75a64cd45545c4` + SPDX `Apache-2.0`；主选型表只保留会产生交付物的项目，其余移入附录 9；子域名理由改为复杂度取舍并单列安全红线；双 ORM 收敛决定写入 §2.7；组件选型补齐于 §2.8；本机命令移入附录 10；Phase 1 拆分为 1a/1b，Phase 2–5 补出口标准，7×24 压测移出 Phase 1；同步更新 `docs/campaign-ai-outbound-plan_zh.md`。
- 代码落地：
  - `rustpbx-testkit`：可执行门禁 CLI（`vectors`/`gate`/`maturity`），8 条 RFC 4475/3261 协议向量由真实 `rsipstack` parser 执行，manifest gate 对缺失观测/失败阻断，新增 lib+CLI 测试。
  - `rustpbx-edge`：默认 `config/edge.toml` 入库、SIP-TLS/HTTPS 监听（rustls ring、证书与密钥 PEM 校验）、`/healthz` 健康检查与指标，TLS 健康检查测试通过；non-goals 明确（最小防护代理，TURN 用 coturn）。
  - `rustpbx-tenant` + `rustpbx-campaign`：控制面管理写操作审计与业务同事务（`*_with_audit` 方法 + `insert_audit_in_tx`，失败回滚、响应标记避免重复审计），SQLite + PostgreSQL 实测通过。
  - `rustpbx-traits`：确认零引用后已从 workspace 与仓库删除；P6 内核替换降为观察项，不预设计 trait。
  - `rustpbx-billing` + `rustpbx-campaign`：计费/mediation 接通真实外呼路径——`rustpbx-billing` 改为整数微单位计价（禁止浮点金额）、最小计费时长/计费步长/连接费、常量时间 HMAC 验签；`0005_billing.sql` 新增费率规则/配额/冻结 CDR/签名 outbox 表；`run_dial` 记录真实 `answered_at`/`ended_at` 并在接通终态幂等冻结 CDR（同事务累计配额、写 outbox）；`billing:read/write` scope 保护 `/billing/*` 管理 API；quota 耗尽时 `start` 返回 402 `quota_exceeded`、运行中在取号前暂停；outbox 后台签投递、指数退避、dead_letter、手动重试；主 PBX 通话记录经 `PbxBillingHook` 汇入同一 billing CDR（`source=pbx`、按租户元数据/默认租户归属、跳过 campaign 呼叫、未接通零收费）。测试 `crates/rustpbx-campaign/tests/billing.rs` 本轮扩容后为 10 项通过（含真实本地外呼 SSE + 收端验签、幂等/事务回滚、重试/DLQ/重试投递、scope 403、quota 402、并发预留、时间段/阶梯、报表与导出、租户级多订阅 CRUD/隔离/逐订阅扇出验签/停用删除取消待投递、主 PBX CDR 幂等/归属）。
  - 主程序 `/api` 控制面身份层：`ConsoleState` 可挂载 `TenantStore`（`AppStateBuilder::build` 用主 `database_url` 建池并 `ensure_schema`，SQLite 路径沿用 `normalize_sqlite_url`/`prepare_sqlite_database`）；`api_auth_middleware` 在静态 token 之后尝试数据库 token（`TenantStore::authenticate`），成功注入 `ApiTokenAuth`（负合成 id、非超管、scope→RBAC 权限）与 `ControlPlanePrincipal`（`tenant_id` 来自 token 行）；非 GET/HEAD/OPTIONS 写 `control_audit_log`（actor=`token:<name>`，detail 仅 token_id/method/path/status，不含明文或 hash），失败响应也记状态码；吊销/过期/未知 token 返回 401；`src/api/mod.rs` 新增 5 项单测（含静态 token 优先、无审计、SQLite 嵌套目录建库、Windows 盘符 URL 百分号编码修复）。
  - 主程序控制面生产化（`src/api/control.rs`）：新增 `/api/control/me`、`/control/tenants`（GET/POST）、`/control/tenants/{id}`（PATCH）、`/control/tenants/{id}/tokens`（GET/POST）、`/control/tenants/{id}/tokens/{token_id}`（DELETE）、`/control/audit`（GET）；平台/租户边界与跨租户拒绝；签发 scope 必须已知且为调用方 scope 子集（防提权）；管理写操作调用 `*_with_audit` 与业务同事务并标记响应跳过中间件重复审计；`expires_at` 必须为未来；错误响应统一 JSON 错误信封且不泄露 SQL 细节；签发响应带 `Cache-Control: no-store`。`rustpbx-authz` 已知 scope 扩充全部 console RBAC 权限名；`ConsoleConfig` 新增 `[[console.control_bootstrap_tokens]]`（token/tenant_id/name/scopes/expires_at/tenant_name）启动校验与哈希种子；`config.toml.example`、`docs/config/07-addons-admin-storage{,_zh}.md` 增加生产配置与部署清单。
- 仍未完成：主程序既有 console 业务表的 `tenant_id` 行级隔离与业务写+审计同事务已在本轮落地（G-01/G-02 主体收口，证据与残留见 §8.11：console 自服务登录/MFA/重置密码流转与平台配置文件写入仍只走中间件审计或用户自持行；表级全局唯一索引未改为租户内复合唯一，跨租户同名会在数据库层失败）；真实 SIP 对端/外呼端到端环境；外部互通工具链与 RFC 7501/7502 性能基线。已完成项：`rustpbx-telemetry` 已接入主程序通话记录质量 hook 与 `/metrics`（`src/telemetry.rs`、`src/addons/observability/mod.rs`、`crates/rustpbx-telemetry` 有界质量存储 + MOS 估算），并新增 OTLP/HTTP JSON 导出（`render_otlp_metrics_json` + observability `otlp_endpoint` 后台定时推送）；重复原型 `rustpbx-flow` 已删除，版本化 flow 统一 campaign `flow.v1` 并新增 `POST /flows/{id}/simulate` 与 `POST /flows/{id}/rollback`（不可变版本/回滚/模拟测试见 `tests/scripts_flows.rs`），流程节点补齐 `schedule` 与电话节点 `ivr_menu`/`queue`/`ring_group`/`pickup`/`voicemail`/`park`/`record`/`webhook`/`goto`（校验/编译/确定性模拟，`compile.rs` 单测 + `scripts_flows.rs` 2 项路由用例）；campaign 新增组织级 MCP 服务器 `POST /campaign/v1/mcp`（JSON-RPC 2.0、10 个工具、token 租户隔离、逐工具 scope、拒绝 `tenant_id` 参数，`tests/mcp.rs` 2 项）；主 PBX 全量 CDR 汇接与 billing 已通过 `src/callrecord/billing_hook.rs` + `0009_billing_cdr_source.sql` 完成（并发额度预留、时间段/阶梯费率、报表/mediation 导出、租户级多订阅与脱敏亦已完成，PG 迁移及预留/费率/报表/PBX 用例见 `tests/tenant_security.rs`）；CI 已含 `module-gates`（测试 + testkit 协议向量门禁）与 lint job 的 `scripts/check_unused_crates.py` 零引用原型 crate 可达性门禁。

### 8.8 与 siphon / 业界差距对账与补齐计划（2026-12-16 固化）

本节把“缺口是否补完”“siphon 的功能是否都有”“与业界的差距是否补完”三次对账结果固化到文档，避免再把“部分能力已接入”误读为“全平台补齐”。状态口径沿用 §0（`[已接入]`/`[独立版]`/`[原型]`/`[既有]`/`[待做]`/`[待核对]`）。

**一句话结论**：已补齐的是 campaign 业界对标六项 + campaign 计费闭环、主程序 `/api/control/*` 控制面身份与管理 API，以及 tenant/authz/billing/testkit/edge 等可验证模块；**全平台与 siphon / 业界成熟电话 SaaS 的差距没有补完，不能宣称“缺口全补完 / siphon 功能都有 / 与业界无差距 / 生产完全就绪”**。

#### 8.8.1 差距总表

| 编号 | 领域 | 差距 | 对标来源 | 当前状态 | 优先级 | 计划落点 |
|---|---|---|---|---|---|---|
| G-01 | 控制面租户隔离 | 主程序既有 console 业务表（users/departments/extensions/extension_departments/sip_trunks/routes/call_records）已补 `tenant_id` 行级隔离并统一查询/写入过滤、显式赋归属与行级返回 `tenant_id`；既有业务写操作接入业务写+审计同事务（`audit_in_tx` + 响应标记防中间件重复）；2026-12-27 收口：表级唯一约束改为租户内复合唯一（迁移 `tenant_unique_indexes.rs`，`ON CONFLICT` 目标同步 `(tenant_id, call_id)`，用户查重按租户），`console/auth.rs` 自服务认证流（注册/联邦开户/忘记密码/改密/登录/MFA 启停）改为业务写+审计同事务；仍剩：平台 config 文件写入文件系统无 DB 事务（中间件兜底审计）、进程全局注册表按平台租户限制/按租户过滤未分片（详见 §8.11/§8.15） | siphon、hellory_vue | `[已接入]`（残余见 §8.15） | P0 | Phase 2.0 |
| G-02 | 控制面覆盖 | 主程序既有 console 管理路由已统一接入 scope 校验（extensions/trunks/routes/cdr/callcontrol/system/security/dashboard/reports/sipflow/users 等）、非安全方法审计中间件（含被拒绝请求）与租户隔离测试；进程全局注册表（metrics/notifications 发布）限定平台租户，实时通话列表已按会话租户标签过滤（2026-12-27，见 §8.15） | siphon | `[已接入]` 部分 | P0 | Phase 2.0 |
| G-03 | 权限模型 | 已补齐内置 `platform_operator` / `organisation_admin` 角色、权限组目录与角色按权限组展开（`GET /settings/permission-groups`、`RolePayload.permission_groups`、迁移 `rbac_role_hardening`），详见 §8.12 | siphon | `[已接入]` | P1 | Phase 2.1 / 2.3 |
| G-04 | 登录安全 | OIDC（PKCE S256/nonce/state 信封；HS256 client_secret 与 RS256 JWKS 验签）与 SAML 2.0 SP（HTTP-Redirect/POST ACS、独占 C14N、RSA-SHA256 + SHA-256、拒绝 SHA-1）登录闭环已接入 console，`[[console.oidc_providers]]` / `[[console.saml_providers]]`，自动建号与 MFA 衔接，详见 §8.12；`commerce` feature 下 JWT SSO broker（`src/auth/sso/`）保持既有 | siphon | `[已接入]` | P1 | Phase 2.2 |
| G-05 | 登录安全 | TOTP 2FA 已实现（`src/console/handlers/mfa.rs`、`templates/console/login_mfa.html`、`src/console/auth.rs`）；Passkey/WebAuthn 已实现（手写 CBOR/COSE + ES256/RS256 验签、`rustpbx_passkeys` 表、注册/登录/删除端点与模板入口），详见 §8.12 | siphon | TOTP `[已接入]` / Passkey `[已接入]` | P1 | Phase 2.2 |
| G-06 | 合规策略 | 租户合规策略表 `rustpbx_compliance_policies` + `/settings/compliance` GET/PUT + 手动清理 `/settings/compliance/purge`；路由匹配按租户执行目的国允许/拒绝与来源国拒绝（403）；每小时 CDR 保留清理与 legal hold（清理跳过、手动删除 409），详见 §8.12 | siphon | `[已接入]` | P1 | Phase 2.4 |
| G-07 | 租户品牌 | 已接入：每租户品牌表 `rustpbx_tenant_branding`（site_name/login_title/logo/logo_mini/favicon/primary_color/footer_text/login_background_url/custom_css/domains）；`GET/PUT /console/settings/branding`（`system:read/write`、URL/颜色/域名/长度校验、审计同事务）；`TenantBrandingCache` + 30s 后台 loader；登录页/Console 按登录态租户 → 最近租户展示 cookie → Host 域名顺序解析品牌；登录响应仅追加展示用 `rustpbx_last_tenant` cookie（不授予任何访问权限），详见 §8.13 | 用户 UX 定案、siphon | `[已接入]` | P2 | Phase 2.5 |
| G-08 | 外部接口文档 | 已接入：`scripts/generate_openapi.py` 扫描 `src/console/handlers/*.rs`（urls/api_urls）、`src/api/mod.rs`、`src/api/control.rs`、campaign 路由与 queue addon 生成 OpenAPI 3.0.3 文档 `docs/api/openapi.json`（当前 277 paths / 354 operations；bearerAuth + sessionCookie；公开路径 security 为空），`GET /api/openapi.json` 无需认证返回；`src/openapi.rs` 单测校验文档结构与源码路由全量覆盖，`--check` 供 CI 漂移检查，详见 §8.13/§8.14 | siphon | `[已接入]` | P1 | Phase 4.2 |
| G-09 | AI/MCP 集成 | 已接入：产品域 MCP server `POST /api/mcp`（`src/console/handlers/mcp.rs`；JSON-RPC 2.0 协议 2025-03-26：`initialize`/`ping`/`notifications/*`→202/`tools/list`/`tools/call`；工具 `list_extensions`/`get_extension`（extensions:read）、`list_sip_trunks`（trunks:read，永不返回 auth_username/auth_password/metadata）、`list_routes`（routes:read）、`list_call_records`（cdr:read，按时间倒序）、`get_compliance_policy`（security:read，租户策略缺失返回空策略）；工具按 `has_permission` 过滤，越权 403；租户恒取 token 所属用户 `user_tenant_id`，参数携带 `tenant_id` 报 -32602，未知参数 `isError`；API token scope 经 `ApiTokenAuth` 生效）；campaign 控制面 `POST /campaign/v1/mcp`（10 工具）保持；详见 §8.14 | siphon | `[已接入]` | P2 | Phase 4.2 |
| G-10 | AI 配置 | 已接入：`[ai]` 服务端目录（`src/config/ai.rs`：`default_llm/default_stt/default_tts`、`allow_tenant_selection`、`llm_providers`(openai_compatible/anthropic/local_gpu)、`stt_providers`(openai_compatible/local_whisper)、`tts_providers`(http)；名称 `[A-Za-z0-9._-]{1,64}`、http(s) URL、超时 100–60000ms、名称唯一、默认项存在校验；自定义 Debug 脱敏 api_key/headers/extra）；租户选择表 `rustpbx_tenant_ai_settings`（`crates/rustpbx-models/src/ai_settings.rs`）；`src/ai.rs` 解析顺序租户选择→服务端默认、`chat_completion`（openai/anthropic）、`transcribe_audio`（multipart，≤8MiB）、`synthesize_prompt_tts`（复用 `tts::http_driver`，失败回退默认 provider）；路由 `GET/PUT /console|/api/settings/ai`、`POST /console|/api/settings/ai/prompt-tts`、`POST /console|/api/settings/ai/transcribe`（system:read/write、校验、审计同事务、响应/目录不含密钥、503 未配置/502 上游失败），详见 §8.14 | siphon、云厂商 | `[已接入]` | P1 | Phase 4.3 |
| G-11 | 运营辅助 | 已接入：运营 Copilot `POST /console|/api/copilot/ask`（`src/console/handlers/copilot.rs`，`dashboard:read`；问题 ≤1000 字；租户实时上下文 extensions/active trunks/routes/24h 呼叫量与状态分布；调用租户选择或服务端默认 LLM（openai/anthropic）；返回 `answer/provider/model/context`；未配置 503、上游失败 502；上下文与响应不含密钥），详见 §8.14 | siphon | `[已接入]` | P3 | Phase 4.4 |
| G-12 | Flow/IVR | `rustpbx-flow` 重复原型已删除并统一到 campaign `flow.v1`；campaign 已提供版本不可变（只追加）、`POST /flows/{id}/rollback`（复制旧版为新的最新版本）与 `POST /flows/{id}/simulate`（支持 `simulated_now_ms` 模拟时钟）；节点含 `stage`/`handoff`/`schedule`（时区 `utc_offset_minutes`、营业时段 `open_windows`、星期 `days_of_week`、节假日 `holidays`，按模拟时间路由 `open_next`/`closed_next`）及电话节点 `ivr_menu`（DTMF 选项/无效与超时回落/重试）、`queue`、`ring_group`、`pickup`、`voicemail`、`park`、`record`、`webhook`（仅引用配置集成名，`deny_unknown_fields` 拒绝 `url`/凭据）、`goto`（跳转与环检测），统一校验引用完整性、编译为 instructions 并确定性模拟；**调用期运行后端执行节点已接入**：campaign `compile::compile_runtime`（`service.rs::run_dial` 调用，按呼出建立时刻解析 `schedule`/`goto`）把电话节点流编译为内联 `ivr` 树定义（`app_params.definition`），主程序 `BuiltinAppFactory` 的 `"ivr"` 分支识别内联定义并交给现有树 IVR 执行器：`ivr_menu`→DTMF 菜单（含重试/无效/超时回落）、`queue`/`ring_group`→既有队列后端、`voicemail`→`start_app` 既有 voicemail、`handoff`→播报后转接/队列、`stage`（无意图转移）→TTS 播报后推进；`pickup`/`park`/`record`/`webhook`（集成 URL 未落地）及带 `transitions`/`global_exit` 的流保留 realtime 路径，详见 §8.14 | siphon、Asterisk/FreeSWITCH 语义 | `[已接入]` | P0 | Phase 1b.4 |
| G-13 | 电话业务产品化 | 已接入：分机开通链接与二维码（`GET /api/extensions/{id}/provisioning`，`qrcodegen` 生成 provisioning QR）；DND 呼叫门禁（`build_dialplan` 命中被叫 DND 时以 `CALLEE_DND` 拒接）与 presence 状态、`*76`/`*77` feature code（`src/call/app/feature_code.rs`）切换；`*80<slot>` park / `*81<slot>` pickup feature code（`parse_feature_code` 仅接受槽位 `1..=9`，park 将通话加入 `park-{slot}` 会议房间并启动 300s 超时，超时仍无人 pickup 时自动挂断、已被 pickup 则续期；pickup 先检查槽位房间有成员，空槽直接挂断，否则加入同一会议房间；`ApplicationContext` 注入 `conference_manager`）；`app = "conference"` 会议室接入由会话入队 `CallCommand::JoinConference`（`ctrl.join_conference`），`ConferenceApp` `#` 退出会议；`[proxy.ring_groups]` 静态振铃组并发振铃并跳过 DND 成员；Trunk 健康检查与 failover（`src/proxy/routing/matcher.rs::select_trunk`/`healthy_trunk_candidates`，`GET /api/sip-trunk/health`）；Voicemail 邮件投递（`src/mail.rs::delivery_transport_from_config`、`SipServerBuilder::with_mail_config`） | siphon、FreePBX、Asterisk/FreeSWITCH 语义 | `[已接入]` | P1 | Phase 3.1–3.6 |
| G-14 | 媒体/WebRTC/合规 | 已接入部分：浏览器软电话（`static/phone.html` + `/api/config/phone` + SIP over WebSocket `ws_handler`）、ICE/TURN 发现端点与 TURN REST 凭据（`/iceservers`、`mint_ice_servers`，`Cache-Control: no-store`）、主代理 B2BUA SDP 协商（SDES-SRTP `RTP/SAVP`+`a=crypto` 与 DTLS-SRTP/WebRTC，rustrtc 生成/改写 SDP）、edge `srtp_required` 明文 SDP 488、录音列表/播放（`GET /call-records/{id}/recording`）、上传投递（`src/callrecord/recording_upload.rs`）；STIR/SHAKEN（`src/call/stir_shaken.rs`，`[proxy.stir_shaken]`，ES256 PASSporT 签发与入站验签，`Identity` 头出站附加、`stir_*` 写入 CDR metadata；2026-12-27 新增 `trust_anchors`/`x5u_fetch`/`x5u_allow_hosts`/超时与大小限制、x5u 证书链逐级验签到信任锚与 origid 绑定、自签链单测 8 项）与 SIPREC（`src/call/siprec.rs`，`[proxy.siprec]`，RFC 7865 XML + RFC 7866 multipart、`GET /call-records/{id}/siprec-metadata`；2026-12-27 新增 `SiprecSession`/`start_siprec_session` 向 SRS 发 INVITE/200/ACK/BYE、进程内 Mock SRS 单测与 `scripts/siprec_sipp_mock.sh` SIPp UAS mock 6 项断言），coturn 部署/TURN over TLS 443 指南（`docs/webrtc-coturn-deployment_zh.md`）；数据保留清理 `[retention]`（`src/retention.rs`，CDR/录音/转写/摘要/留言按类型与租户策略删除、legal hold 保护、待上传文件跳过、周期 worker，2026-12-27）；剩余：真实 SRS 联调（SIPREC 生命周期挂载/RTP 中继已落地，`call::siprec::tests` 14 passed / 1 ignored）、STIR/SHAKEN 运营商证书与生产 CRL/OCSP 互通、真实浏览器经 coturn 的 NAT 穿透端到端测试（依赖外部环境） | siphon、FreeSBC、NICE | `[已接入]` 部分 / 剩余 `[待做]` | P1/P2 | Phase 3.4–3.5 |
| G-15 | 质量与可观测 | `rustpbx-telemetry` `[已接入]`：主程序 `CallQualityHook`（`src/telemetry.rs`）从 CDR `media_quality` 按 trunk 侧腿采集 RTP 包数/jitter/loss，写入有界 `CallQualityStore`（call_id/tenant_id/trunk 标签、FIFO 淘汰 2048）并计算简化 MOS，observability `/metrics` 追加输出；修复实际 camelCase `media_quality` 字段解析；新增 OTLP/HTTP JSON 导出：`rustpbx-telemetry::render_otlp_metrics_json`（无外部依赖，5 个 gauge + `service.name`/`call.id`/`tenant.id`/`trunk` 属性、64 位整数按字符串编码、JSON 字符串转义、时钟回退收敛）、主程序 `src/telemetry.rs::otlp_metrics_json`（无样本返回 None），observability 配置 `otlp_endpoint`/`otlp_interval_secs`（默认 15）/`otlp_timeout_secs`（默认 5），`initialize` 校验 http(s) URL 后启动后台推送任务（跳过空样本、应用取消令牌退出、失败仅告警不含 URL 日志）；SIP ladder 与逐通话 SIP+RTCP 抓包/pcap 下载已接入主链路：`rustpbx-sipflow` 新增 `ladder.rs`（SIP 请求/响应解析、RTP 标注）与 `pcap.rs`（libpcap 头 + 原始 IPv4/UDP 包），console 提供 `GET /console|/api/sipflow/ladder/{call_id}` 与 `GET /console|/api/sipflow/pcap/{call_id}`（`Content-Type: application/vnd.tcpdump.pcap`、attachment 下载），详见 §8.14 | rvoip、diago、FreeSBC、siphon | `[已接入]` | P1 | Phase 1b.2 / 4.1 |
| G-16 | 计费全链路 | ~~主 PBX 全量 CDR 汇入 billing 未做；PG 计费集成用例未补~~ 已完成：`0009_billing_cdr_source.sql` 增 `billing_cdr.source`（`campaign|pbx`），`billing::settle_pbx_call` 幂等冻结 PBX CDR（未接通零收费）；`src/callrecord/billing_hook.rs::PbxBillingHook` 在 `[billing].enabled` 时挂载到 `CallRecordHook`（独立于 `[campaign]`，`billing.database_url` 可回退 `[campaign].database_url`；`[campaign].enabled` 且无 `[billing]` 时保持原挂载），租户取元数据 `tenant_id` 或 `billing.tenant_id`/`campaign.pbx_billing_tenant_id`（默认 1），按 `campaign_call_owner` 跳过 campaign 呼叫；PG 迁移/结算用例已补 | siphon、billing | `[已接入]` | P0 | Phase 1b.3 |
| G-17 | 计费配额并发 | ~~并发拨号额度预留未做~~ 已完成：`billing_quota.reserved_micros`（迁移 `0006_quota_reservation.sql`），`run_loop` 取号后在拨号前按 `billing_reservation_secs` 估算金额原子预占（`used_micros + reserved_micros + amount <= limit_micros`），预留失败则目标退回 pending 不计 attempt 并暂停活动；调用结束（结算/失败/取消）后释放预留；测试 `billing.rs::quota_reservation_blocks_concurrent_overrun_and_releases` 与 PG `tenant_security.rs::postgres_migrations_auth_and_campaign_flow` | siphon、billing | `[已接入]` | P0 | Phase 1b.3 / 2.4 |
| G-18 | 计费/mediation 产品化 | 已完成：时间段/阶梯费率（`0007_billing_windows_tiers.sql`）、用量报表 `GET /billing/reports/usage?group_by=trunk|day`、mediation 导出 `GET /billing/mediation/export?format=csv|json`、接收端幂等契约文档 `docs/billing-mediation-contract_zh.md`（签名/header/去重/重试/DLQ）、租户级多 webhook 订阅（`0008_webhook_subscriptions.sql`，`billing_webhook_subscription`/`billing_webhook_delivery`，CRUD + 逐订阅签名扇出/重试/跨租户隔离） | siphon、billing | `[已接入]` | P2 | Phase 3.7 |
| G-19 | Campaign 业界剩余 | 已完成：handoff 流程节点、通话转写与摘要 PII 脱敏（`redact_pii`）、五种拨号模式（progressive/predictive/preview/power/agentless，需在 campaign 启用，preview 不自动取号仅手动拨号）、STT/TTS/Prompt TTS 配置与租户选择（`[ai]` 服务端目录 + `/settings/ai*`）、实时打断/turn detection/转人工带摘要（`turn_detection=server_vad` + `SpeechStarted` barge-in + `handoff` 等 function call 解析摘要并 `CallCommand::Transfer`）、质检规则与录音留存清理（`qa-rules` + `campaign_recording` + 定期清理）、运营看板 UI（`/campaign/v1/dashboard` + `/overview` 聚合与 SSE）、pacing 阈值标定（`/calibration` 报告/apply/历史基线）、campaign 运行态单机语义与多实例契约文档；C-02 真实 SIP 外呼端到端本机 loopback/SIPp 闭环已通过（§8.15），公网运营商/外部对端验收仍需测试环境 | Genesys/Five9/NICE/Amazon Connect/Twilio | 部分落地 / 剩余 `[待做]`（仅 C-02） | P0/P1 | §17 + Phase 3/4 |
| G-20 | 集群与高可用 | 部分落地：集群共享会话注册表（`db`/`memory`/`redis`/`valkey`/`noop` 后端、节点心跳 TTL 清扫、home-proxy 路由）与 `tests/proxy_e2e/test_cluster_*` e2e 既有；升级排空（`src/shutdown.rs`）与进程内 rolling handover（`src/rolling.rs`、`docs/rolling-handover.md`、`tests/rolling_handover.rs`）既有；Trunk 注册漂移：`TrunkRegistrar::detect_drift`（missing/stale/dead_task/config_changed/invalid_profile/unhealthy）+ 30s `spawn_drift_watch` 自动 `reconcile` 修复 + AMI `GET /trunk_registrations` 附加 `drift` 字段（单测 3 项）；新增 Redis/Valkey 会话注册表后端（`src/call/runtime/redis_session_registry.rs`，RESP2 无新增依赖、Lua 原子注册/注销/心跳/年龄清扫、`[cluster] session_registry_backend="redis"|"valkey"` + `session_registry_redis_url` + `session_registry_redis_prefix`，8 项单测含假 RESP 服务端）；2026-12-27 新增：trunk 跨节点注册归属租约（`src/proxy/trunk_lease.rs`，memory/db/redis 存储、Lua 原子 acquire/renew/release、TTL 90s、`epoch` 递增防双主，`trunk_registrar` 降级 standby + 漂移 `standby` 列表 + AMI `owner_node`/`lease_epoch`，builder 按 `cluster` peers + `session_registry_backend` 自动选择存储；测试 `proxy::trunk_lease::tests` 4 项含 DB/Redis 契约与真实 Redis `#[ignore]` 测试、`trunk_registrar::tests::test_lease_allows_single_owner_and_failover`）；真实 Redis 联调已在本机 Redis 3.0.504 通过 `real_redis_lua_scripts_roundtrip`（详见 `docs/cluster-multi-node_zh.md`）；2026-12-27 续：SIP AOR `Locator` 的 Redis/Valkey 后端（`src/proxy/locator_redis.rs`：每身份哈希 `{prefix}locator:aor:{identifier}` + JSON 投影，Lua `-- rustpbx:locator_register` 原子注册/expires=0/同 instance_id 目的地修复，`-- rustpbx:locator_cas_hdel` 并发安全清理；`LocatorConfig::Redis { url, prefix, ttl_secs }`，启动 PING 失败 fail fast，diagnostics `locator_type="redis"`；真实 Redis 6 项集成测试与单测 4 项通过）；2026-12-27 再续：跨节点故障切换阶段 A（`src/call/runtime/dialog_snapshot.rs`：`CallDialogSnapshot`/SDP 媒体流解析不落原始 SDP/`DialogSnapshotStore` 内存-Redis-SQLite-DB 实现/`DialogSnapshotPublisher` 后台发布与清理/`DialogSnapshotMetrics`、`[cluster] dialog_snapshot_interval_secs|dialog_snapshot_ttl_secs`、AMI `GET /cluster/dialog_snapshots[/{call_id}]`、`evaluate_takeover` 与 `TakeoverTracker` 状态机；迁移 `crates/rustpbx-models/src/cluster_dialog_snapshot.rs`；测试 `call::runtime::dialog_snapshot::tests` 9 passed / 1 ignored、真实 Redis `real_redis_dialog_snapshot_store_lifecycle` 通过、`config::tests` 77 passed）；2026-12-27 续：共享 PG 多实例编排门禁（`scripts/cluster_multinode_smoke.sh`，2/3 节点 + 共享 PG/Redis 真实进程呼叫/优雅排空/强杀演练通过，§8.15）；2026-12-27 续二：跨节点故障切换阶段 B/C（`src/call/runtime/dialog_takeover.rs`：drain 释放 `handover_requested` 快照、`SessionRegistry::live_nodes()` Memory/DB/Redis 实现、`DialogTakeoverWatcher`/`TakeoverController` 接管状态机与 5 分钟 finalized 去重、`node_lost` CDR 503+`{other:"node_lost"}`+`takeover_*` 元数据、`ReinviteTakeoverExecutor` 双腿恢复/媒体 re-INVITE 重锚定/`MediaBridge`/监督任务、`[cluster] dialog_takeover_enabled|interval_secs|timeout_secs`，§8.15；测试 `dialog_snapshot::tests` 11 passed / 1 ignored + `dialog_takeover::tests` 8 passed）；仍剩：真实多进程 SIP 级 re-INVITE 接管演练、Redis 7 / Valkey 8 容器矩阵、真实双进程 SIP 注册互通 e2e（详见 `docs/cluster-multi-node_zh.md`）；2026-12-28 续：Linux 容器多节点 smoke 在 db（2/3 节点）、Redis 7（2/3 节点）、Valkey 8（2 节点）全部 PASS；新增 `scripts/dialog_takeover_drill.py/.sh` 真实双进程接管演练并修复 caller Dialog `Confirmed` 后快照缓存未刷新导致的 `wait_ack` 不可恢复缺陷（最终 Linux 二进制 kill/term/postgres 三模式各 12/12 PASS，见 `docs/production-readiness_zh.md` §1） | siphon、Kazoo、Kamailio | `[已接入]` 部分 / 剩余 `[待做]` | P2 | Phase 5.1–5.3 |
| G-21 | 长周期协议 | IMS transfer/conference/queue、Microsoft Teams Direct Routing、XCAP 未实现；已核对现状、实现边界与触发条件并记录于 `docs/long-tail-protocols_zh.md`（P3 按业务需要分项实现，不引入占位实现） | siphon 边界功能 | `[待做]`（P3 延后，已定边界） | P3 | Phase 5.4 |
| G-22 | 质量门禁与基线 | 已完成：`.github/workflows/ci.yml::module-gates` 运行 campaign/tenant/authz/billing/edge/testkit/telemetry 测试并执行 `rustpbx-testkit gate --allow-unverified`；lint job 新增 `scripts/check_unused_crates.py`（解析 workspace 成员与依赖可达性，零引用原型 crate 即失败，合成 fixture 验证）；本轮补齐：①静态纪律门禁 `scripts/check_static_discipline.py` + 基线 `regression/scripts/static_discipline_baseline.json`（扫描根 crate 与 workspace 成员，禁止新增 `unsafe`、`unwrap`/`expect` 只降不升；13 个 workspace crate `lib.rs` 加 `#![forbid(unsafe_code)]`）；②RFC 7501/7502 性能基线 `scripts/perf_baseline.py` + `regression/scripts/perf_baseline.json`（CPS/接通率/建立时延与通话时长 p50/p95/p99 + 阈值门禁 + `--self-test`）；③场景门禁 `scripts/run_scenario_gates.py` + `regression/scripts/scenario_gates.json`（8 场景 16 用例：DTMF/录音/转接/并发 RTP/re-INVITE/队列/长通话上限/集群会话归属，校验测试真实存在并可 `--run` 执行）；lint job 接入三项 `--self-test`；2026-12-27 续（指南第 18 项首轮）：10 个 crate（billing/record-common/testkit/storage/telemetry/http-util/edge/models/tenant/crypto）unwrap/expect 归零（测试统一 `Must` helper、非测试改显式 match/let-else），根 crate `session_registry.rs` 16 处归零且 2 处固定 sleep 改轮询并移出 sleep 基线，静态基线由 `unsafe=7/unwrap=13280/expect=5096` 下调为 `unsafe=7/unwrap=13083/expect=4999`；2026-12-27 续二（指南第 18 项第二轮）：根 crate `src/call/app/` 5 个测试文件（`ivr_test`/`queue_test`/`queue_recovery_test`/`ivr/executor_test`/`app_test`）339 unwrap / 268 expect 改用 `Must` helper，`ivr_test.rs` 与 `queue_test.rs` 的固定 sleep 改事件/轮询等待并移出 sleep 基线（`MockCallStack` 新增 `assert_no_cmd_for`/`drain_cmds_for`/`drain_cmds_until`），静态基线下调为 `unsafe=7/unwrap=12405/expect=4463`（`cargo test --offline --lib call::app::` 421 passed）；仍剩：外部 SIP 对端互通矩阵（Asterisk/FreeSWITCH/Kamailio/OpenSIPS/baresip）适配器自动门禁与 CI 手动 job；2026-12-28 续：SIPp 3.8.0 互通实测 manifest + `gate` 通过（`release_ready=true`，8/8 协议向量，`docs/interop-matrix_zh.md`），RFC 7501/7502 性能基线已用 3 轮 ×100 呼叫 @50cps 实测标定并写入 `regression/scripts/perf_baseline.json`，Linux 容器集群矩阵 5 组（db/redis/valkey，2/3 节点）全部 PASS（§8.15） | rvoip、Caracola、siphon | 部分 `[已接入]` / 剩余 `[待做]` | P1 | Phase 1a / 1b.6 |
| G-23 | 生产部署收口 | 部分落地：配置密钥引用 `env:VAR_NAME` / `file:/path` / `literal:`（`src/config/secrets.rs`，覆盖 database_url、console.session_secret/api_tokens/control_bootstrap_tokens/oidc client_secret、ai/realtime api_key、ice_servers secrete/credential、trunk password、rwi token、mail password），两个加载入口统一解析、缺失/空值 fail fast；启动生产加固告警 `preflight::production_config_warnings`（弱/占位符 session_secret/API token/AI key/TURN secret/trunk 密码/expose_reset_link_dev/明文 HTTP 下 secure_cookie=false，`check-config` 打印 stderr、正常启动打 WARN，不阻止启动）；文档 `docs/production-secrets-and-rotation_zh.md`（注入/轮换/备份升级演练清单）+ `config.toml.example` 说明；2026-12-27 续：进程内远程密钥提供者——`vault:<mount>/<path>#<field>`（Vault KV v2 `data.data` / 扁平 `data`，`VAULT_ADDR`/`VAULT_TOKEN` 或 `RUSTPBX_VAULT_*`、`VAULT_TIMEOUT_MS`）与 `kms:<reference>`（通用 HTTP 解密适配器，`RUSTPBX_KMS_ENDPOINT` + 可选 `RUSTPBX_KMS_TOKEN`/`RUSTPBX_KMS_TIMEOUT_MS`，wire contract `POST {"op":"decrypt","ref":"..."}` → `200 {"value":"<plain>"}`），`SecretProvider` trait + 单次加载按引用去重缓存/重载重新拉取、独立 OS 线程执行（Tokio 内安全）、错误不含 token/明文；`config::secrets::tests` 9 passed（5 项新增本地 HTTP mock，零新增 crate）；仍剩：真实云 KMS/Vault 专用适配器与凭据联调（部署方提供，文档 §4.2/§7 已写明 wire contract）、真实测试环境 owner 与端口规划（运营事项）；2026-12-28 续：PostgreSQL 备份/恢复演练 12/12 PASS（`scripts/backup_restore_drill.sh` + `docs/backup-restore_zh.md`），TLS 演练（HTTPS/WSS/SIP-TLS）与 Secure Cookie 修复（`src/app.rs` 内部 `x-rustpbx-tls` 标记 + `is_secure_request`，`docs/tls-deployment_zh.md`）待重编二进制复跑 | siphon、生产运维要求 | `[已接入]`（真实云联调与运营事项除外） | P1 | Phase 2.4 / 4.3 |

#### 8.8.2 补齐顺序（工作包）

1. **P0-1 控制面隔离收口（Phase 2.0）**
   - console 既有业务表统一补 `tenant_id`，所有查询/写入按租户过滤并显式赋归属，行级返回带 `tenant_id`。
   - 既有业务写操作接入审计同事务；补跨租户拒绝、越权访问、审计回滚、失败补审计测试（SQLite + PG）。
   - 验收：除公共库外，所有 console 业务读写均带租户；跨租户访问 403/404；审计与业务同事务回滚用例通过。

2. **P0-2 Campaign / 计费真实链路（Phase 1b.3）**
   - 补真实 SIP 外呼端到端验收（SIPp + loopback 先通信令闭环，环境可用后接真实对端）。
   - 主 PBX 全量 CDR 汇入 `rustpbx-billing`（已通过 `PbxBillingHook` + `0009` 完成）；PG 计费集成用例已补；并发拨号额度预留已实现（`0006`）。
   - 验收：外呼→接通→冻结 CDR→配额→签名 webhook 全链路可重复；额度预留测试证明并发不超额。

3. **P0-3 原型 crate 收口（Phase 1b.2 / 1b.4）** — 本轮已完成
   - `rustpbx-flow`：已删除（workspace/CI/文档无残留引用），版本化 flow 统一采用 campaign `flow.v1`，补 `POST /flows/{id}/rollback`（追加新版本回滚）与 `POST /flows/{id}/simulate` 路径模拟；`schedule` 与电话节点（`ivr_menu`/`queue`/`ring_group`/`pickup`/`voicemail`/`park`/`record`/`webhook`/`goto`）已校验/编译/模拟；调用期运行后端节点执行已接入（`compile_runtime` 编译内联 `ivr` 定义，主程序内联定义分支运行，§8.14）。
   - `rustpbx-telemetry`：已接入主程序 CDR 质量 hook 与 `/metrics`（call_id/tenant_id/trunk 标签 + 有界存储 + 简化 MOS），并新增 OTLP/HTTP JSON 指标导出（`render_otlp_metrics_json` + observability `otlp_endpoint` 后台推送）；SIP ladder/抓包/pcap 下载已接入（`sipflow` crate `ladder.rs`/`pcap.rs` + `/sipflow/ladder/{call_id}`、`/sipflow/pcap/{call_id}`，§8.14）。
   - 验收：workspace 无“零引用且无计划”的原型 crate（`rustpbx-flow` 删除、`rustpbx-telemetry` 已接入）；`scripts/check_unused_crates.py` 已接入 CI lint job 自动门禁。

4. **P1 安全/合规/产品化（Phase 2–4）**
   - 角色/权限组、OIDC/SAML、Passkey/WebAuthn（TOTP 2FA 已完成）、合规策略与 legal hold、租户品牌。
   - 电话业务产品化（分机/凭据/开通、trunk failover、DND/转移/feature code/park/ring-all、voicemail 邮件投递、实时通话列表/强制挂断、会议核对）。
   - 媒体与 WebRTC：浏览器软电话、coturn 部署、SDP 改写、SIPREC、录音列表/播放/投递、按类型保留、质量分析/pcap 下载。
   - campaign：拨号模式、STT/TTS 配置、打断/turn detection/转人工摘要、录音后处理/质检规则、运营看板 UI、pacing 标定、计费报表/mediation 接口均已完成（§8.14 / campaign 文档 §18）；C-02 本机 loopback/SIPp 真实 SIP 外呼闭环已完成（§8.15 / campaign 文档 §19），公网运营商/外部对端验收待测试环境。
   - 验收：每项有集成测试；涉及租户的必须有跨租户拒绝测试；涉及密钥的不得出现在日志/API/审计中。

5. **P2/P3 规模化与生态（Phase 4–5）**
   - 集群/HA、升级排空、节点故障切换（单机部署下不阻塞上线，按需推进）。
   - OpenAPI 全量文档、组织级 MCP、组织 AI 供应商/本地 GPU、Copilot、IMS/Teams Direct Routing/XCAP。
   - 验收：独立验收记录与互操作测试；不把“有接口/原型”记作“已补齐”。

#### 8.8.3 执行纪律

- 每个差距项的完成标准是“代码 + 自动化测试 + 文档状态回写”，状态只能按 §0 口径升级，不得笼统写“全部对齐/完整覆盖”。
- 每次对账先更新本表状态与证据（测试文件/命令），再决定是否调整阶段顺序；未验证项保持 `[待核对]`/`[待做]`。
- 政企/运营商类需求若先落地，优先做 P0-1、P0-2、P1 合规与媒体项；预览式拨号、Copilot、IMS/Teams 等按业务需要排期。

### 8.9 代码对账结果（2026-12-16）

本节按工作区**实际代码**逐项核对前文状态，区分“已真正落地 / 部分落地 / 仅文档或注释声明”，避免把文档声明当成交付。核对范围：workspace `Cargo.toml`、主程序 `src/`、`crates/rustpbx-*` 与 `.github/workflows/ci.yml`。下表中的测试数为源码测试函数计数（非本次全量运行结果），运行门禁见 §5/§10。

#### 8.9.1 已真正落地（有代码证据）

| 能力 | 代码证据 | 测试/证据 |
|---|---|---|
| Workspace 组成 | `Cargo.toml` 共 15 个成员：`rustpbx-{models,storage,http-util,sipflow,media,record-common,crypto,campaign,testkit,tenant,authz,flow,telemetry,billing,edge}`；`rustpbx-traits` 已删除；主 crate 内部依赖仅 `rustpbx-campaign`/`rustpbx-tenant`/`rustpbx-authz`（`rustpbx-billing` 由 campaign 经 `billing.rs` 使用；telemetry/flow 主链路零引用；testkit/edge 为独立二进制） | — |
| 主程序控制面身份与管理 API | `src/api/control.rs`：`/api/control/me`、`/control/tenants` GET/POST、`/control/tenants/{id}` PATCH、`/control/tenants/{id}/tokens` GET/POST、`/control/tenants/{id}/tokens/{token_id}` DELETE、`/control/audit` GET；`src/api/mod.rs` merge `control::routes()` | `src/api/mod.rs` 5 项单测；SQLite + PG ignored 用例 |
| 业务写与审计同事务 | `rustpbx-tenant`：`create_tenant_with_audit`/`update_tenant_with_audit`/`issue_token_with_audit`/`revoke_token_with_audit`、`insert_audit_in_tx`；campaign `auth.rs` 的 `AuditWritten` marker、`admin.rs` 使用 `audit_entry` + `*_with_audit`，非 GET 由中间件兜底写审计 | `rustpbx-tenant` 单测 `mutation_and_audit_commit_atomically`；`tests/tenant_security.rs` 覆盖跨租户/吊销/过期/禁用/防伪造/审计不含明文与 hash/回滚；SQLite + PG 实测 |
| 电话指令与登录安全 | `src/call/domain/command.rs` 含 `Transfer`/`TransferWithCompletion`/`BlindTransferCustomer`/`Hold`/`Unhold`/`Park`/`Record`；console TOTP 2FA：`src/console/handlers/mfa.rs`（enroll/enable/disable）、`templates/console/login_mfa.html`、`src/console/auth.rs`（MFA session token）、依赖 `totp-rs`；`commerce` feature 下有 JWT SSO broker `src/auth/sso/`（非 OIDC） | 对应差距表已同步（G-04/G-05/G-13） |
| 控制面 console 行级租户隔离与审计同事务 | `crates/rustpbx-models/src/tenant_isolation.rs`（7 张业务表补 `tenant_id` + 索引，`PLATFORM_TENANT_ID=1`，创建 `control_audit_log`/`control_id_seq`；`callrecord::ensure_session_id_column` 兼容旧日切 CDR sqlite 文件）；`src/console/tenant.rs`（`user_tenant_id`/`audit_in_tx`/`audit_standalone`/`console_audit_middleware`/`validate_tenant_departments`/`tenant_not_found`，跨租户与缺失统一 404）；`src/console/handlers/{extension,sip_trunk,routing,setting,call_record,call_control,metrics,notifications,presence,licenses,dashboard,reports,sipflow,diagnostics}.rs` 查询/写入按租户过滤并显式赋归属、行级返回带 `tenant_id`，写操作事务内写审计并标记跳过重复审计；`src/api/mod.rs` 数据库 token/静态 token 请求接入审计与租户；`crates/rustpbx-authz` 补 `routes:read/write`、`dashboard:read` 等 scope | `src/console/tenant.rs` 测试 `console_api_isolates_tenant_rows_and_audits_mutations`、`audit_failure_rolls_back_business_write`；`src/console/handlers/call_record.rs` 测试 `call_records_are_tenant_isolated_and_mutations_audited`；主 crate 测试二进制 `console::` 179 passed / 2 ignored；`rustpbx-models` 24 passed + 1 集成 passed（1 ignored） |
| Campaign 控制面与外呼 | `routes.rs` 覆盖话术/流程/任务 targets CSV/FTP、DNC、timeseries、data delete、export、frequency、pacing、alerts、amd、summaries、start/pause/resume/cancel、calls、events/stream、stats 及 `/billing/*`（含 `/billing/reports/usage`、`/billing/mediation/export`）；`mcp.rs` 提供组织级 MCP `/mcp`（JSON-RPC 2.0、10 工具、token 租户隔离、逐工具 scope、拒绝 `tenant_id` 参数）；`models.rs` 支持五种拨号模式（`progressive`/`predictive`/`preview`/`power`/`agentless`，按 `enabled_dial_modes` 启用），流程节点含 `stage`/`handoff`/`schedule`/`ivr_menu`/`queue`/`ring_group`/`pickup`/`voicemail`/`park`/`record`/`webhook`/`goto`；`billing.rs` 有费率规则（含时间段/阶梯、JSON 列序列化）/quota（含 `reserved_micros` 预留/释放）/冻结 CDR（`source=campaign|pbx`）/outbox/租户级 webhook 订阅与逐订阅投递；`src/callrecord/billing_hook.rs` 将主 PBX 通话记录汇入 billing；`summary.rs` 含 `redact_pii` 脱敏 | campaign 91 项（49 单测 + 42 集成，其中 PG 1 ignored；`tests/{billing,campaign,mcp,scripts_flows,tenant_security}.rs`） |
| 计费闭环（campaign 侧 + 主 PBX） | campaign 终态冻结 CDR、同事务累计配额并写 outbox，HMAC 验签、重试/DLQ/手动重试；拨号前按 `billing_reservation_secs` 预占配额并在调用收口后释放（多退少补），失败释放目标不计 attempt；时间段/阶梯费率按接通时间和可计费时长计费；用量报表（按中继/按日）与 mediation CSV/JSON 导出；租户级多订阅 CRUD/逐订阅签名扇出/停用删除取消待投递；主 PBX 通话记录经 `PbxBillingHook` 结算为 `source=pbx` 冻结 CDR（未接通零收费、跳过 campaign 呼叫、租户取元数据或 `campaign.pbx_billing_tenant_id`）；接收端幂等契约见 `docs/billing-mediation-contract_zh.md` | `rustpbx-billing` 8 项；`tests/billing.rs` 10 项；PG 迁移/预留/费率/报表/导出/订阅/主 PBX 结算用例在 `tenant_security.rs` |
| 边缘最小防护代理 | `crates/rustpbx-edge`：`src/tls.rs` TLS termination、`serve_tls`、`/healthz`、`config/edge.toml`；`src/sdp.rs` opt-in SDP 地址/端口改写（fail-open + 指标）；`src/lib.rs` 明确 non-goals（ICE/TURN server、通用 SDP offer/answer rewriting）；SDP 仍含 `sdp_has_srtp`/`has_sdp` 检测 | edge 33 项 |
| 门禁与原型 crate | `rustpbx-testkit` 可执行 CLI（vectors/gate/maturity）；`rustpbx-flow` 已删除（统一 campaign `flow.v1`）；`rustpbx-telemetry` 已接入主程序 `CallQualityHook` + `/metrics`（`src/telemetry.rs`，有界 `CallQualityStore` + MOS）；campaign 新增 `/flows/{id}/simulate`（含 `simulated_now_ms`）与 `/flows/{id}/rollback`、`schedule` 及电话节点（`ivr_menu`/`queue`/`ring_group`/`pickup`/`voicemail`/`park`/`record`/`webhook`/`goto` 校验/编译/模拟）与 MCP `/mcp`；主工程 `src/tts` 有 `http_driver`/`cli_driver`/`TtsService`（未接 campaign） | testkit 7、telemetry 4（+ 主程序 `telemetry::tests` 6、observability 配置 2）、tenant 8、authz 3、campaign 74（含 `schedule`/电话节点/MCP 新增用例）；主工程测试函数约 2810（源码计数） |

#### 8.9.2 真实差距（P0/P1）

**P0（主链路/数量级缺口）**

1. **多租户行级隔离已覆盖既有 console 业务表（G-01/G-02 主体落地，2026-12-26）**：`crates/rustpbx-models/src/tenant_isolation.rs` 为 7 张 console 业务表补 `tenant_id`（`NOT NULL DEFAULT 1`，平台租户=1）与索引并创建 `control_audit_log`/`control_id_seq`；console 查询/写入按认证主体的 `user.tenant_id` 过滤与赋归属，跨租户/缺失统一 404；业务写与审计同事务（失败回滚）；console/API 非安全方法由 `console_audit_middleware` / `api_auth_middleware` 兜底审计（含被拒绝请求）；进程全局注册表（metrics、实时通话控制、通知）限制平台租户或按租户过滤；行级返回（extension/sip_trunk/routing/call_record/user/department）带 `tenant_id`。测试：主 crate `console::` 179 passed / 2 ignored（含 `console::tenant::tests::{console_api_isolates_tenant_rows_and_audits_mutations,audit_failure_rolls_back_business_write}` 与 `call_records_are_tenant_isolated_and_mutations_audited`），`rustpbx-models` 24 passed + 1 集成 passed（1 PG ignored 未运行）。残留：①`src/console/auth.rs` 自服务登录/MFA/密码重置对当前用户自身行的更新未纳入 `audit_in_tx`（登录/登出/重置路径亦在审计中间件豁免名单）；②`setting.rs` 平台配置文件（TOML）写入仅由中间件审计，非与文件写入同事务；③表级唯一索引仍为全局（`rustpbx_users.email/username`、`rustpbx_extensions.extension`、`rustpbx_routes.name`、`rustpbx_departments.name`、`rustpbx_call_records.call_id`），跨租户同名在数据库约束层失败而非租户内允许；④`telemetry::tests` 为进程全局存储，并行跑存在测试间竞态（单线程 6/6 通过）；⑤全量主 crate 测试未全部跑完（`api::`/`callrecord::`/`report::`/`addons::observability` 等 215 passed / 8 ignored；`proxy::` 测试因既有网络/栈溢出未纳入本轮）。G-01/G-02 状态改为 `[已接入]` 部分；其中残留①（console 自服务认证流审计同事务）与③（表级唯一索引改租户内复合唯一）已于 2026-12-27 在 §8.15 收口。
2. **计费覆盖 campaign 外呼与主 PBX 通话记录**：主 PBX 通话记录已通过 `src/callrecord/billing_hook.rs`（`0009_billing_cdr_source.sql`，`source=pbx`）汇入 `rustpbx-billing`；并发额度预留（`reserved_micros` + 拨号前预占/收口后释放）、时间段/阶梯费率、用量报表与 mediation CSV/JSON 导出、接收端幂等契约、租户级多 webhook 订阅（`0008`）已落地，PG 迁移、配额预留、费率、报表导出、订阅 CRUD/扇出验签、主 PBX 结算用例已补（G-16/G-17/G-18 收口）；C-02 真实 SIP 外呼 loopback 闭环已通过（§8.15），公网运营商/外部对端待环境。
3. **原型 crate 已收口（G-12/G-15 部分）**：重复原型 `rustpbx-flow` 已删除，版本化 flow 统一 campaign `flow.v1` 并新增模拟/回滚接口（不可变版本）、`schedule` 节点（营业时段/星期/节假日 + `simulated_now_ms` 模拟时钟）及电话节点 `ivr_menu`/`queue`/`ring_group`/`pickup`/`voicemail`/`park`/`record`/`webhook`/`goto`（校验引用完整性/环检测、编译 instructions、确定性模拟）；`rustpbx-telemetry` 已接入主程序 CDR 质量 hook 与 `/metrics`（带 call_id/tenant_id/trunk 标签、有界存储、简化 MOS），并修复 `media_quality` 实际 camelCase 字段解析，新增 OTLP/HTTP JSON 导出（5 个 gauge、OTLP 属性、64 位整数按字符串编码）与 observability 可配置 `otlp_endpoint` 后台推送（默认 15s，跳过空样本，取消令牌退出）。G-12 的调用期运行后端节点执行已接入（`compile_runtime` + 内联 `ivr` 树定义，§8.14）；G-15 的 SIP ladder/SIP+RTCP 抓包与 pcap 下载已接入（`rustpbx-sipflow` `ladder.rs`/`pcap.rs` + console `/sipflow/ladder/{call_id}`、`/sipflow/pcap/{call_id}`，§8.14）。
4. **Campaign 与业界之差不剩产品缺口（2026-12-26 补齐，§8.14）**：五种拨号模式（progressive/predictive/preview/power/agentless，按 campaign `enabled_dial_modes` 启用）、STT/TTS/Prompt TTS 配置（`[ai]` 目录 + 租户选择 + `/settings/ai*`）、实时打断/turn detection/转人工带摘要（realtime bridge `barge_in` + `handoff` function call 解析摘要并转接）、质检规则与录音留存清理（`qa-rules` + `campaign_recording`）、运营看板（`/campaign/v1/dashboard` + `/overview` + SSE）、pacing 阈值标定（`/calibration` 报告/apply/历史）、campaign 运行态单机语义与多实例契约文档均已实现并有测试；C-02 真实 SIP 外呼端到端本机 loopback/SIPp 闭环已通过（§8.15），公网运营商/外部对端验收仍待测试环境。
5. **质量门禁**：CI 已新增 `module-gates` job 跑 campaign/tenant/authz/billing/edge/testkit/telemetry 测试与 testkit 协议向量门禁，lint job 新增 `scripts/check_unused_crates.py` 零引用原型 crate 可达性门禁（解析 workspace 依赖图，从根包/二进制 crate 出发，孤立成员即失败），以及本轮新增的静态纪律门禁 `scripts/check_static_discipline.py`（基线 `regression/scripts/static_discipline_baseline.json`，13 个 crate `#![forbid(unsafe_code)]`）、性能基线 `scripts/perf_baseline.py --self-test` 与场景门禁 `scripts/run_scenario_gates.py --self-test`；仍缺外部 SIP 对端互通矩阵（Asterisk/FreeSWITCH/Kamailio/OpenSIPS/baresip）自动门禁与真实压测基线实测值标定；G-22 部分收口。

**P1（安全/业务/合规/媒体）**

- **登录安全**：TOTP 2FA、Passkey/WebAuthn 与 OIDC/SAML 联邦登录均已实现并有测试（§8.12/§8.13：`src/console/handlers/mfa.rs`、`src/auth/webauthn.rs` + `src/console/handlers/passkey.rs`、`src/auth/federation.rs` + `src/console/handlers/federation.rs`；`auth::webauthn` 3 passed、`console::handlers::passkey` 2 passed、`auth::federation` 7 passed、`console::handlers::federation` 4 passed）；剩余为真实外部 IdP 凭据联调与多设备审计展示。
- **电话业务**：DND 呼叫门禁（`CALLEE_DND`）与 `*76`/`*77` feature code、`*80<slot>` park/`*81<slot>` pickup feature code（槽位会议房间 + 300s 超时/续期 + 空槽挂断）、`app = "conference"` 会议室接入与 `ConferenceApp` `#` 退出核对、静态 `ring_groups` 并发振铃（跳过 DND 成员）、Trunk 健康检查/failover 与 `GET /api/sip-trunk/health`、Voicemail 邮件投递、分机 provisioning 链接/QR 已接入并有测试（§8.14）。
- **媒体/合规**：SIPREC、STIR/SHAKEN 已接入（G-14：`src/call/stir_shaken.rs`、`src/call/siprec.rs`，见 §8.14；2026-12-27 补齐 SIPREC 会话层/SIPp UAS mock 与 STIR 证书链/x5u 验签，2026-12-28 补齐 SIPREC 通话应答后建会话/清理时 BYE 与 `rustpbx-media` 非阻塞 RTP tap 中继，`call::siprec::tests` 14 passed / 1 ignored；真实 SRS 与运营商互通仍 `[待做]`，依赖外部环境）；SDP 只检测不改写；coturn 部署/TLS 说明见 `docs/webrtc-coturn-deployment_zh.md`；OTLP/HTTP JSON 导出已接入 observability（`otlp_endpoint` 后台推送、`rustpbx-telemetry::render_otlp_metrics_json`）；SIP ladder 与逐通话 SIP+RTCP 抓包/pcap 下载已接入主链路（`/sipflow/ladder/{call_id}`、`/sipflow/pcap/{call_id}`，§8.14；逐通话 RTP 质量指标与简化 MOS 已通过 `rustpbx-telemetry` 接入 `/metrics`）；集群 HA 部分落地（共享 DB/Redis-Valkey 会话注册表 + SIP AOR Locator 的 Redis/Valkey 后端 + Trunk 注册漂移巡检 + Trunk 跨节点注册归属租约 + 数据保留清理 `[retention]` + 跨节点故障切换阶段 A/B/C 通话快照/AMI 查询/接管判定/状态机/drain 移交/watcher+re-INVITE 执行器/`node_lost` CDR，见 `docs/cluster-multi-node_zh.md`、`docs/config/03-auth-users_zh.md` 与 `docs/config/07-addons-admin-storage_zh.md`；真实多进程 SIP 级接管演练已由 `scripts/dialog_takeover_drill.py` 在最终 Linux 二进制上 kill/term/postgres 三模式各 12/12 PASS，见 `docs/production-readiness_zh.md` §1）；IMS/Teams Direct Routing/XCAP 维持 P3 延后（G-21，边界见 `docs/long-tail-protocols_zh.md`）。
- **AI 语音链路**：`[ai]` 服务端目录（LLM/STT/TTS provider）+ 租户选择与 `/settings/ai*` 管理端点已接入，campaign 实时桥接已支持 voice barge-in、`turn_detection=server_vad`、`handoff` function call 摘要与转接（§8.14）；C-02 外呼信令/事件/计费 loopback 已通过（§8.15），真实厂商 STT/TTS/LLM 与真实音频回环仍需外部 provider 环境。

#### 8.9.3 本轮同步修正的文档过时条目

| 文档原判断（过时） | 对账后修正 | 已修正位置 |
|---|---|---|
| 审计与业务同事务待做、仅 campaign 控制面接入、主程序其他控制面未接入 | 主程序 `/api/control/*` 与 campaign 均已接入数据库 token/scope、管理写操作业务+审计同事务；既有 console 业务表行级隔离与业务写+审计同事务已落地（G-01/G-02 主体收口，残留：console 自服务登录/MFA/重置密码流转与平台配置文件写入只走中间件审计或用户自持行；表级全局唯一索引未改为租户内复合唯一，见 §8.11） | §8.4 第 7 条、§8.6、§8.7、§8.8 G-01/G-02、§8.9、§8.11 |
| 2FA 未实现 | console TOTP 2FA、Passkey/WebAuthn 与 OIDC/SAML 联邦均已实现（§8.12/§8.13） | §8.8 G-05、§8.12、§8.13 |
| SSO 未接入 | OIDC/SAML 联邦登录已实现（`src/auth/federation.rs` + `src/console/handlers/federation.rs`，7 + 4 passed）；`commerce` feature 下另有 JWT SSO broker | §8.8 G-04、§8.12 |
| DND/转移/feature code/代接/park/ring-all 均未核对 | Transfer/Hold/Park/Record 已有指令模型；DND 仅 presence；pickup 仅注释；ring-all/feature code 无 | §8.8 G-13 |
| edge 的 TLS 为 `[待做]` | 已过时：edge TLS 终止、`/healthz`、默认配置、opt-in `[sdp_rewrite]` 均已落地；coturn 由部署组件承担（`docs/webrtc-coturn-deployment_zh.md`）；真实公网穿透实测依赖外部环境 | §8.2、§8.8 G-14、§8.15 |
| testkit / 自动门禁仍为 `[原型]` | `rustpbx-testkit` 已是可运行 `[独立版]` CLI；已接入 CI `module-gates`（协议向量 `gate --allow-unverified`）；lint job 另含静态纪律/性能基线自检/场景门禁清单自检；仍未接外部对端互通矩阵与真实压测基线值标定 | §8.2、§8.3、§8.8 G-22 |
| 计费闭环已接入 | campaign 外呼终态闭环 + 主 PBX 通话记录 hook 已汇入；已补并发额度预留、时间段/阶梯费率、用量报表/mediation 导出、接收端幂等契约与租户级多 webhook 订阅（`0008`，逐订阅签名扇出/重试/隔离）、主 PBX CDR（`0009`，`source=pbx`/幂等/未接通零收费/跳过 campaign 呼叫）、PG 迁移/预留/费率/报表/订阅/PBX 结算用例；结算历史记录仍写基础费率字段（金额按生效时间段/阶梯计算） | §8.8 G-16/G-17/G-18、§8.9 |

### 8.10 二次代码核对与文档状态同步（2026-12-16）

外部核对报告中的以下“文档/代码不一致”项，在当前工作区基线上已复核并修正（部分在报告生成前的新批次已落地）：

| 报告指出 | 当前代码/文档事实 |
|---|---|
| 文档称配额无预留、无时间段/阶梯、无计费报表 | 已落地 `reserved_micros` 配额预占/释放、`time_windows`/`tiers` 费率、`/billing/reports/usage` 与 `/billing/mediation/export`；见 `crates/rustpbx-campaign/src/billing.rs`、`migrations/0006`–`0007`、`tests/billing.rs` |
| 文档称 2FA 未实现 | 文档 §8.8 G-05 已写 TOTP 2FA、Passkey/WebAuthn 与 OIDC/SAML 联邦均已实现；代码见 `src/console/handlers/mfa.rs`、`src/auth/webauthn.rs` + `src/console/handlers/passkey.rs`、`src/auth/federation.rs` + `src/console/handlers/federation.rs` |
| 文档称 SSO 未接入 | 文档 §8.8 G-04 已写 OIDC/SAML 联邦已实现（`src/auth/federation.rs`、`src/console/handlers/federation.rs`），`commerce` feature 下另有 JWT SSO broker |
| 文档称主程序控制面未接入租户/审计 | §8.6/§8.7/§8.9 已更正：主程序 `/api/control/*` 已接入数据库 token/scope/审计同事务；真正缺口是既有 console 业务表无 `tenant_id`（G-01/G-02） |
| 文档称 `pickup/ring-all/feature-code` 未核对 | §8.8 G-13 已写：Transfer/Hold/Park/Record 有指令模型；DND 仅 presence；pickup 仅注释；ring-all/feature-code 无代码 |
| 测试/CI 数字过时 | campaign 现为 74 项（36 单测 + 38 集成，含租户级 webhook 订阅、MCP 服务器与电话节点用例）；billing 8 项；CI 已新增 `module-gates` 跑模块测试与 testkit 协议向量门禁、lint job 跑 `scripts/check_unused_crates.py` 零引用原型 crate 门禁；仍缺外部 SIP 互通矩阵/性能基线与静态纪律 |

本轮新增可验证交付：计费用量报表、mediation CSV/JSON 导出、webhook 接收端幂等契约文档、租户级多 webhook 订阅（`0008`）、通话摘要/转写 PII 脱敏、流程 `handoff` 节点、CI `module-gates`、主 PBX CDR 汇入 billing（`0009` + `src/callrecord/billing_hook.rs`）；后续批次新增：`rustpbx-telemetry` 接入主程序 CDR 质量 hook + `/metrics`（有界存储、call_id/tenant_id/trunk 标签、简化 MOS、camelCase `media_quality` 修复，`src/telemetry.rs` + `crates/rustpbx-telemetry`，测试 4 + 主程序 6 项（`src/telemetry.rs` 5 + `sip_telemetry` 1））并新增 OTLP/HTTP JSON 导出（`render_otlp_metrics_json` 无外部依赖、observability `otlp_endpoint`/`otlp_interval_secs`/`otlp_timeout_secs` 后台推送，跳过空样本、取消令牌退出，配置测试 2 项）、删除重复原型 `rustpbx-flow` 并统一 campaign `flow.v1`，campaign 新增 `POST /flows/{id}/simulate` 与 `POST /flows/{id}/rollback`（不可变版本回滚/模拟，测试 `tests/scripts_flows.rs::flow_simulate_and_rollback_keep_versions_immutable`）、`schedule` 与电话节点（`ivr_menu`/`queue`/`ring_group`/`pickup`/`voicemail`/`park`/`record`/`webhook`/`goto`，校验/编译/模拟，`compile.rs` 2 项 + `scripts_flows.rs` 2 项）以及组织级 MCP 服务器 `POST /campaign/v1/mcp`（`src/mcp.rs`，JSON-RPC 2.0、10 工具、租户隔离、逐工具 scope、拒绝 `tenant_id`，`tests/mcp.rs` 2 项）；CI lint job 新增 `scripts/check_unused_crates.py` 零引用原型 crate 可达性门禁（合成 fixture 验证孤立成员退出码 1）。最新批次（G-20/G-21/G-22/G-23）新增：STIR/SHAKEN 与 SIPREC 接入（G-14 剩余外部联调）、Trunk 注册漂移检测 + 30s watcher 自动 reconcile + AMI `drift` 快照、密钥 `env:`/`file:`/`literal:` 引用与启动生产加固告警（`src/config/secrets.rs`、`src/preflight.rs`）、静态纪律门禁（13 crate `#![forbid(unsafe_code)]` + 基线）、RFC 7501/7502 性能基线脚本、场景门禁清单/执行器、长周期协议边界文档与生产密钥/轮换/备份升级演练指南。最新批次（G-20 剩余/文档批次）新增：Redis/Valkey 会话注册表后端（8 项单测，无新增依赖）+ 系统架构/测试门禁/打包发布三份中文文档（`docs/architecture_zh.md`、`docs/testing_zh.md`、`docs/packaging-release_zh.md`）。仍未收口的高优先项：SIP AOR locator Redis 后端、节点故障切换会话恢复、真实 SIP 外呼/互通门禁（C-02/G-22 外部对端矩阵）、内置 Vault/KMS 密钥提供者（`vault:`/`kms:` 已实现，真实云 KMS 适配器与凭据需部署方提供）、IMS/Teams Direct Routing/XCAP（G-21 P3 延后）；G-12 运行后端/G-15 的 SIP ladder/抓包见 §8.8。

### 8.11 Console 行级租户隔离与审计同事务落地记录（2026-12-26）

**落地范围**
- 数据层：`crates/rustpbx-models/src/tenant_isolation.rs` 为 `rustpbx_users`、`rustpbx_departments`、`rustpbx_extensions`、`rustpbx_extension_departments`、`rustpbx_sip_trunks`、`rustpbx_routes`、`rustpbx_call_records` 增加 `tenant_id BIGINT NOT NULL DEFAULT 1` 与索引，并幂等创建 `control_audit_log`/`control_id_seq`；migration 顺序放在 `call_record_created_at_index` 之前，`down` 先删索引再删列；`src/callrecord/mod.rs` 的日切 CDR sqlite 建表/轮转与 `src/console/mod.rs` 打开旧日切文件时补 `tenant_id`（旧行归属平台租户 1）。
- 身份与审计：`src/console/tenant.rs` 提供 `PLATFORM_TENANT_ID` 语义下的 `user_tenant_id`、`actor_name`、`write_audit`、`audit_in_tx`（业务写与审计同事务、失败回滚）、`audit_standalone`、`mark_audited`（响应标记避免中间件重复写）、`console_audit_middleware`（非安全方法记录含被拒绝请求，跳过登录/注册/重置/登出/MFA 登录路径）、`validate_tenant_departments`（跨租户部门 id 返回 400）与 `tenant_not_found`（跨租户与缺失统一 404）。`src/api/mod.rs` 的数据库 token 与静态 token 分支同样按 token 租户/平台租户写入审计并按 scope 生成权限。
- 处理器：extension、sip_trunk（含 trunk-tenant 关联，非平台调用方禁止改写 `tenant_id`）、routing（`routes:read/write`）、setting（部门/用户/角色、RBAC 写操作事务内审计）、call_record（`cdr:read/write/delete`，更新/删除按租户过滤，行级 payload 带 `tenant_id`）、call_control（实时通话注册表仅平台租户可见/可操作，其余返回 404）、metrics（`system:read` + 仅平台租户）、notifications（按权读取，已读/全部已读事务内审计）、presence（非平台租户先校验本租户分机存在）、licenses（`system:write`）、dashboard（按租户聚合）、reports（报表按租户过滤）、sipflow/diagnostics（按租户过滤/仅平台租户运行时诊断）均完成租户过滤、显式归属与审计接入；extension/sip_trunk/routing/call_record 行级返回携带 `tenant_id`。

**验证证据（2026-12-26，本机 `--offline`，SQLite 内存库）**
- `cargo +stable test --offline -p rustpbx-models`：lib 24 passed；integration `report_migrations_resume_without_losing_rows` 1 passed；1 ignored（PG 用例未运行）。
- 主 crate 测试二进制（`CARGO_INCREMENTAL=0 cargo +stable test --offline -p rustpbx --lib --no-run`）：
  - `console::`：179 passed / 0 failed / 2 ignored（含新增 `console::tenant::tests::console_api_isolates_tenant_rows_and_audits_mutations`、`console::tenant::tests::audit_failure_rolls_back_business_write`、`console::handlers::call_record::tests::call_records_are_tenant_isolated_and_mutations_audited`）。
  - `api:: callrecord:: report:: telemetry addons::observability`：215 passed / 8 ignored；`telemetry::tests::hook_skips_records_without_media_quality_and_defaults_platform_tenant` 在并行运行时受同模块全局质量存储竞态影响失败，单线程重跑 `telemetry::tests` 6/6 通过（既有测试隔离问题，非本轮逻辑回归）。
  - `proxy::` 相关用例未完成：既有 `proxy::proxy_call::reporter::tests::test_call_record_preserves_dynamic_sip_leg_call_ids` 触发栈溢出且测试运行尝试网络访问被沙箱拦截，本轮未纳入结果。

**有意保留/未收口**（2026-12-27 更新：第 1、3 项已在 §8.15 收口）
1. `src/console/auth.rs` 自服务认证流（注册、联邦开户、忘记密码重置 token、自助改密、登录更新 last_login、
   MFA 启用/禁用）现已全部改为业务写与 `audit_in_tx` 同事务（action：`auth.register` /
   `auth.federated_provision` / `auth.password_reset_request` / `auth.password_change` /
   `auth.login` / `auth.mfa_enable` / `auth.mfa_disable`），审计详情不含 token/密码；中间件豁免名单保留
   （避免重复记录）。
2. `setting.rs` 平台配置文件（TOML）写入由中间件记录失败/成功审计，但文件写入本身无数据库事务。
3. 表级唯一索引已改为租户内复合唯一（`tenant_unique_indexes.rs`：users email/username、extensions
   extension、routes name、departments name、call_records call_id；`user.rs` 基础迁移移除内联 UNIQUE，
   PostgreSQL 先 DROP 旧约束；`callrecord` 的 `ON CONFLICT` 目标同步改为 `(tenant_id, call_id)` 且
   `create_call_record_table` 建复合唯一索引）；SQLite 既有旧库的内联 auto-index 不会原地消失（未上线、
   新库直接是复合唯一）。
4. 实时通话注册表、metrics 采集、notifications 发布为进程全局状态，当前策略是限制平台租户或按租户过滤，未做全租户分片。实时通话注册表已带会话租户标签（`ActiveProxyCallEntry.tenant_id`，来自 DB 路由规则/trunk 上下文），Console 按操作者租户过滤、跨租户 404（2026-12-27，见 §8.15）。

### 8.12 权限组 / OIDC-SAML / Passkey / 合规策略落地记录（2026-12-26）

**G-03 权限模型**
- `crates/rustpbx-models/src/rbac.rs`：`SYSTEM_ROLES` 新增 `platform_operator`、`organisation_admin`；`PERMISSION_GROUPS` 权限组目录（extensions/trunks/routing/call_control/cdr/security/users/system/api_control 等）；`expand_permission_groups` 组展开去重；`ROLE_PERMISSIONS` 改 `pub(crate)`。
- `crates/rustpbx-models/src/rbac_role_hardening.rs` + migration（排在 `call_record_created_at_index` 之前）：角色表新增 `permission_groups` 等加固列。
- `src/console/handlers/`：`GET /settings/permission-groups` 返回权限组目录；角色保存接受 `permission_groups`（与逐项权限合并去重）；合规端点使用 `security:read` / `security:write`。

**G-04 OIDC / SAML 联邦登录**
- 配置：`src/config/federation.rs`（`OidcProviderConfig` / `SamlProviderConfig`），`ConsoleConfig` 新增 `[[console.oidc_providers]]` / `[[console.saml_providers]]`，`src/config/mod.rs` 导出。
- 协议：`src/auth/federation.rs`（纯校验）——OIDC 授权码 + PKCE S256 + nonce/state，流程状态用 HS256 JWT 信封 `seal_flow_state`/`unseal_flow_state`（iss=`rustpbx-federation`、exp=+600s、绑定 provider 类型与名称）；ID Token 校验 iss/aud/exp/nbf/clock_skew，支持 `client_secret` HS256 与 JWKS RS256（按 `kid` 匹配）；SAML 2.0 SP 生成 deflate+base64 HTTP-Redirect AuthnRequest，POST ACS 解析响应，独占 C14N 规范化后验证断言 RSA-SHA256 签名与 SHA-256 Reference 摘要（去除 Signature 节点后计算），拒绝 SHA-1 / 过期 / 错误 audience / 篡改。
- 处理器：`src/console/handlers/federation.rs`，路由 `/login/oidc/{provider}`、`/login/oidc/{provider}/callback`、`/login/saml/{provider}`、`/login/saml/{provider}/acs`；流程 cookie `rustpbx_federation_flow`（HttpOnly、SameSite=Lax、Max-Age 600）；`resolve_identity_user` 按邮箱→用户名匹配，配置 `auto_provision` 时 `state.create_federated_user`（随机密码、无角色、默认租户）自动建号，避免注册开关限制；登录完成沿用 `mark_login` + session cookie + `resolve_next_redirect`，MFA 需求与密码登录一致；认证路径加入 CSRF 与审计豁免（`path.contains("/login/oidc/")`、`/login/saml/`、`/login/passkey`）。
- 测试夹具：`tests/fixtures/oidc_test_rsa_pkcs8.b64`（PKCS#8 RSA-2048，ring 验签用）、`tests/fixtures/oidc_test_jwk.json`、`tests/fixtures/saml_test_cert.pem`、`tests/fixtures/saml_test_key.pem`。

**G-05 Passkey / WebAuthn**
- `src/auth/webauthn.rs`：手写 CBOR 解析与 COSE 公钥解码；支持 ES256（ring `ECDSA_P256_SHA256_ASN1`）与 RS256；`none` attestation；校验 UP 标志、rpIdHash、origin、challenge、crossOrigin，认证时校验签名与签名计数器单调递增。
- `crates/rustpbx-models/src/passkey.rs` + migration：`rustpbx_passkeys`（tenant_id、user_id、credential_id 唯一、public_key base64、sign_count、aaguid、transports、name、created_at、last_used_at）。
- 处理器 `src/console/handlers/passkey.rs`：`GET /account/passkeys`、`POST /account/passkeys/register/options`、`POST /account/passkeys/register`、`POST /account/passkeys/{id}/delete`、`POST /login/passkey/options`、`POST /login/passkey/verify`；challenge cookie `rustpbx_webauthn_challenge` 由 HS256 信封封存（600s）；每用户上限 10 个；登录成功设置 session 或 MFA cookie。
- 模板/文案：`templates/console/login.html` 增加 passkey 登录按钮与调用脚本；`templates/console/account_security.html` 增加 passkey 列表/新增/删除卡片（带 `X-CSRF-Token`）；`locales/{en,zh,de}.toml` 增加对应文案。

**G-06 合规策略（国家限制 + 保留 + legal hold）**
- 数据层：`crates/rustpbx-models/src/compliance.rs` + migration：`rustpbx_compliance_policies`（tenant_id 唯一、允许/拒绝目的国与拒绝来源国 CSV、`retention_days`、`legal_hold`、updated_at/by），`parse_country_list`/`format_country_list` 规范化去重排序。
- 服务层：`src/compliance.rs`：`TenantCompliancePolicy`、`CompliancePolicyCache`（RwLock 快照，`get/upsert/remove/replace_all`）、`load_all_policies`/`load_tenant_policy`/`refresh_cache`、`run_policy_loader`（30s 周期重载）、`check_call_countries`（目的国拒绝/允许列表与来源国拒绝，libphonenumber 解析）、`purge_expired_call_records`（按租户保留期删除，legal hold 跳过）、`count_expired_call_records`、`spawn_retention_worker`（每小时）。
- 路由强制：`RoutingState.compliance_cache`（有数据库时由 `CallModule::new` 初始化），`RouteRule.tenant_id` 由 DB 路由转换时写入（`src/proxy/data.rs::convert_route`），`src/proxy/routing/matcher.rs` 在规则策略后按租户策略调用 `check_call_countries`，命中拒绝返回 `403 Forbidden` 并记录 trace。
- 管理 API：`src/console/handlers/compliance.rs`：`GET/PUT /settings/compliance`（ISO-3166 alpha-2 校验、`retention_days` 0..=3650、业务写入与审计同事务、提交后立即 upsert 路由缓存）、`POST /settings/compliance/purge`（手动清理并审计）；`delete_call_record` 在租户 legal hold 时返回 `409 Conflict`。
- 后台任务：`src/app.rs` 在 CDR rollup 后启动策略加载任务与保留清理任务（`core.token.child_token()` 取消）。

**验证证据（2026-12-26，主 crate 测试二进制直跑，本机 `--offline`）**
- `auth::federation`：7 passed / 0 failed（OIDC PKCE/state、HS256 签名与 claims、RS256 JWKS 与未知 kid、流程信封防篡改、SAML deflate 请求、签名断言验签与身份提取、篡改/过期/audience/SHA-1 拒绝）。
- `auth::webauthn`：3 passed / 0 failed（ES256 注册验签、认证签名与计数器、options JSON 形状）。
- `console::handlers::federation`：4 passed / 0 failed；`console::handlers::passkey`：2 passed / 0 failed（完整注册→认证登录→删除流程，含 ECDSA P-256 真实签名）。
- `console::handlers::compliance`：1 passed / 0 failed（PUT 规范化回读、非法国家码 400、保留期越界 400）；`compliance::tests`：2 passed / 0 failed（保留清理与 legal hold、国家列表规范化）。
- 回归：`console::handlers::call_record::tests::delete_call_record*` 2 passed；`console::handlers::user` 8 passed；`console::handlers::setting` 19 passed。
- `cargo +stable test --offline -p rustpbx-models`：lib 26 passed / 0 failed（含 passkey/compliance 迁移与 rbac 角色/权限组）；integration `report_migrations_resume_without_losing_rows` 1 passed；1 ignored（PG 用例未运行）。迁移顺序修正：`passkey`、`compliance` 排在 `call_record_created_at_index` 之前，保证既有“最后一个迁移可回滚”测试语义。

### 8.13 租户品牌 / OpenAPI 落地记录（2026-12-26）

**G-07 租户品牌（display-only）**
- 数据层：`crates/rustpbx-models/src/branding.rs` + migration `rustpbx_tenant_branding`（tenant_id 唯一；site_name/login_title/logo_url/logo_mini_url/favicon_url/primary_color/footer_text/login_background_url/custom_css/domains/updated_at/updated_by）；排在 `call_record_created_at_index` 之前。
- 缓存与解析：`src/branding.rs` 新增 `TenantBrandingCache`（`brand_for_tenant`/`tenant_for_host`/`tenant_for_user`/`upsert`/`replace_all`）、`load_all_branding`/`refresh_branding_cache`/`run_branding_loader`（30s 周期）；`ConsoleState.branding_cache`；`inject_request_host` 注入登录用户 id 与 `rustpbx_last_tenant` 展示 cookie；`render_with_locale` 解析顺序：登录态用户所属租户品牌 → 最近租户展示 cookie 品牌 → 测试 provider / Host 域名命中品牌。
- 登录边界：`src/console/auth.rs` 新增 `brand_tenant_cookie_header` 与 `append_login_cookies`；所有登录完成路径（密码登录/注册/重置/MFA 验证与注册/passkey/联邦）统一追加 session cookie 与展示用 `rustpbx_last_tenant=<tenant_id>`（Path=/、Max-Age 1y，仅用于展示，不参与认证，伪造它仍会被重定向登录）。
- 管理 API：`src/console/handlers/branding.rs`：`GET/PUT /console/settings/branding`（`system:read`/`system:write`）；校验 URL 仅 http(s) 或绝对路径、主色字符集、域名去端口/小写去重 ≤32 个、各字段长度上限与 custom_css ≤20000；写入与审计同事务提交，提交后立即 upsert 缓存；响应永不包含文件内容以外的敏感项。
- 后台：`src/app.rs` 为 console 启动 `run_branding_loader`。

**G-08 OpenAPI 全量文档**
- `scripts/generate_openapi.py`：解析源码中 `.route(...)` 字面量（console handlers 的 `urls()`→`/console`、`api_urls()`→`/api`，`src/api/mod.rs::router` 与 `control.rs::routes`→`/api`，campaign `routes.rs`/`admin.rs`/`mcp.rs`→`/campaign/v1`，queue addon handlers）生成 OpenAPI 3.0.3 文档到 `docs/api/openapi.json`；带 `--check` 漂移检查模式；公开认证路径（`/login`、`/logout`、`/register`、`/forgot`、`/reset/`、`/openapi.json`）标记 `security: []`，其余默认 `bearerAuth` / `sessionCookie`。
- `src/openapi.rs`：`OPENAPI_JSON = include_str!("../docs/api/openapi.json")`、`openapi_document()`、`openapi_json()`；单测 `openapi_document_has_expected_shape`（3.0.3、安全方案、operationId/summary/tags/200 响应、关键路径存在，含 `/api/mcp` 与 `/api/settings/ai`）与 `openapi_document_covers_all_registered_routes`（运行时重新扫描源码路由，与文档双向比对缺失/陈旧）。
- 路由：`GET /api/openapi.json` 挂在 `src/api/mod.rs` 认证层之外（公开）；`docs/api/openapi.json` 重新生成至 262 paths / 337 operations。

**验证证据（2026-12-26，主 crate 测试二进制直跑，`--offline`）**
- `console::handlers::branding`：2 passed / 0 failed（默认展示→PUT 校验与归一化域名/颜色/URL→缓存即时生效→登录页按最近租户 cookie 渲染品牌→Console 登录态渲染品牌→登录响应携带 `rustpbx_last_tenant=1`→非法 payload 400 且已存品牌不变；伪造展示 cookie 无 session 仍重定向登录）。
- 回归：`console::handlers::user` 8 passed、`console::handlers::setting` 19 passed、`console::handlers::passkey` 2 passed、`console::handlers::federation` 4 passed、`console::handlers::compliance` 1 passed、`call_record::delete_call_record` 2 passed、`auth::federation` 7 passed、`auth::webauthn` 3 passed、`api::` 15 passed。
- `openapi::tests::openapi_document_has_expected_shape`：1 passed。`openapi_document_covers_all_registered_routes` 在本轮构建（嵌入的是 G-07/G-08 提交时的旧文档）失败并精确报告缺失 9 条路由（`/api/mcp`、`/api/settings/ai*`、`/console/settings/ai*`，均属随后实现的 G-09/G-10 源码）；文档已重新生成（262 paths / 337 operations），将在下一轮构建复验。

### 8.14 电话业务 / AI 语音 / Campaign / SIP ladder 补齐记录（2026-12-26）

本轮按 §8.8（G-01–G-23）与 `docs/campaign-ai-outbound-plan_zh.md` §17.2（C-01–C-11）顺序实施；以下为接入事实与测试证据，未完成项明确保留为 `[待做]`。

**G-13 电话业务产品化（`[已接入]`）**
- DND 门禁：`src/proxy/call.rs::build_dialplan` 对被叫调用 `presence_manager.is_dnd` 命中即拒绝并返回错误码 `CALLEE_DND`（`src/proxy/error_catalog.rs`）。
- Feature code：`src/call/app/feature_code.rs` 支持 `*76`（DND 开）/`*77`（DND 关）并写回 `presence_manager`，以及 `*80<slot>` park / `*81<slot>` pickup（槽位 `1..=9`）：`parse_feature_code` 解析动作与槽位，`build_dialplan` 命中即路由 `feature_code` app 并传入 `action`/`extension`/`slot`；park 呼叫 `ctrl.join_conference(park_room_id(slot))` 加入 `park-{slot}` 会议房间并设置 300s 释放定时器；pickup 先查 `conference_manager` 中该槽位房间是否有人，空槽挂断，有人则加入同一房间；定时器到期若房间仅剩被 park 的呼叫则挂断，已有 pickup 加入则续期。`ApplicationContext` 携带 `presence_manager`/`conference_manager`（`SipSession` 注入）。
- 会议核对：`app = "conference"` 的 `ConferenceApp` 由 `BuiltinAppFactory` 构建（会话入队 `CallCommand::JoinConference`，`ctrl.join_conference` 同步可用），`ConferenceApp` 应答后保持通话、`#` 挂断退出；`participant_leg` 与会议房间成员路径核对通过单测。
- 静态振铃组：`ProxyConfig.ring_groups`（`[proxy.ring_groups]`）按名字映射成员分机，`build_dialplan` 命中时对成员并发振铃并跳过 DND 成员。
- Trunk 健康：`src/proxy/routing/matcher.rs::select_trunk`/`healthy_trunk_candidates` 在故障时按健康状态 failover；console `GET /api/sip-trunk/health`（`src/console/handlers/sip_trunk.rs`）。
- Voicemail 邮件：`src/call/app/voicemail.rs` 通过 `crate::mail::delivery_transport_from_config` 获取投递通道，`SipServerBuilder::with_mail_config` 在 `src/app.rs` 注入；`src/mail.rs` 单测覆盖配置→传输构造。
- 分机开通：`GET /api/extensions/{id}/provisioning`（`src/console/handlers/extension.rs::extension_provisioning`）返回 SIP 凭据/服务器/`provisioning_uri` 与 `qrcodegen` 生成的 SVG 二维码。
- 回归：build 18 主 crate 二进制直跑：`is_dnd` 1 passed、`dnd` 6 passed、`feature_code` 3 passed、`ring_group` 1 passed、`trunk_health` 21 passed、`provisioning` 1 passed、`voicemail` 28 passed / 4 ignored、`mail::tests` 24 passed；build 21 新增 `feature_code::tests::{parses_park_and_pickup_feature_codes, park_feature_code_joins_slot_room_and_releases_on_timeout, pickup_feature_code_joins_occupied_slot_and_hangs_up_when_empty, park_timeout_rearms_while_slot_is_occupied_by_pickup}`、`call::app::conference::tests::conference_app_answers_and_exits_on_hash_dtmf`、`builtin_app_factory::tests::{conference_factory_builds_app_and_answers_until_hash, feature_code_factory_requires_slot_for_park_and_pickup}`、`proxy::tests::test_call::default_resolve_maps_park_and_pickup_feature_codes_with_slots`；build 22 定稿回归（主 crate 二进制直跑）：`feature_code` 9 passed、`conference_app` 1 passed、`conference_factory` 1 passed、`feature_code_factory` 1 passed、`builtin_app_factory` 7 passed、`default_resolve_maps_park_and_pickup_feature_codes_with_slots` 1 passed、`default_resolve_maps_dnd_feature_codes_to_feature_code_app` 1 passed、`dnd` 6 passed、`ring_group` 1 passed、`is_dnd` 1 passed、`call::app::conference` 1 passed、`call::app::controller` 4 passed、`proxy::tests::test_call` 55 passed、`call::app::ivr_test` 51 passed（修复 park 超时在房间对象缺失时误续期：`get_conference(...).map_or(true, |room| room.participant_count() <= 1)`）。
- 剩余：真实 SIP 端到端媒体核对（两路外部话机 park/pickup 听到互通）依赖 SIP 对端环境。

**G-14 媒体 / WebRTC / 合规（部分 `[已接入]`）**
- 已有能力核对：浏览器软电话 `static/phone.html` + `GET /api/config/phone` + SIP over WebSocket（`src/app.rs::with_ws_routes` 注册 `ws_handler`）；ICE/TURN 发现 `GET /iceservers`（`mint_ice_servers`，`Cache-Control: no-store`）；主代理 B2BUA 终止并重写两侧 SDP（rustrtc），支持 SDES-SRTP（`RTP/SAVP` + `a=crypto`）与 DTLS-SRTP（WebRTC），`crates/rustpbx-edge` 的 `srtp_required` 对明文 SDP 返回 488；录音列表/播放 `GET /call-records/{id}/recording`（分段与声道选择）、上传投递 `src/callrecord/recording_upload.rs`、campaign 录音质检/留存清理。
- STIR/SHAKEN（2026-12-27 补齐证书链）：`src/call/stir_shaken.rs` 实现 RFC 8224/8225：`StirShakenConfig`（`[proxy.stir_shaken]`：`enabled`/`verify_inbound`/`private_key_path`/`cert_url`/`origid`/`attestation`/`max_age_secs`/`verify_keys`，新增 `trust_anchors`（PEM 文件/目录/内联 PEM/`file:` 引用）/`x5u_fetch`/`x5u_allow_hosts`/`x5u_timeout_secs`/`x5u_cache_ttl_secs`/`x5u_max_bytes`）；`create_identity_header` 用 `ring` ES256（P-256 fixed r||s）签发 PASSporT（`typ=passport`/`ppt=shaken`/`x5u`，PEM PKCS#8 私钥文件加载并缓存），生成 `Identity: <jwt>;info=<cert_url>;alg=ES256;ppt=shaken`；`verify_identity_header` 校验 alg/ppt/typ、签名、`iat` 新鲜度（`max_age_secs` + 60s 时钟偏差）、`dest.tn` 与请求 URI 匹配、origid 公钥（base64 裸点 / SPKI DER / PEM PUBLIC KEY，`*` 通配）；新增 `x5u` 证书链路径（直接依赖 `x509-parser 0.18.1` features `verify`）：无静态 key 时按 `x5u`/`info` URL 取链（强制 HTTPS、主机在 `x5u_allow_hosts`、无凭据、不跟随重定向、响应大小/超时限制、独立线程 blocking reqwest + TTL 缓存），`verify_cert_chain_for_origid` 逐级验签到信任锚（叶证书时效/非 CA/DigitalSignature、CN 或 DNS/URI SAN 绑定 `origid`、中间 CA 时效/CA/keyCertSign、锚证书校验），再用叶子证书 P-256 公钥验 PASSporT 签名，失败安全返回 `Err`；`verify_identity_header_with_cert_chain` 供直接链校验/测试；`SipSession` 出站 INVITE（`build_target_invite_option` 与动态腿）在双方均为号码时附加 `Identity`，入站 INVITE（`new_inner`）验签并把 `stir_attestation`/`stir_verified`/`stir_origid`/`stir_orig_tn`（失败写 `stir_error`）写入会话扩展（进入 CDR metadata）；`Config::load`/`load_async` 启动即校验配置（含 x5u 开关/白名单/超时/大小/信任锚可加载）。测试：rcgen 生成自签根+中间+叶子链，`call::stir_shaken::tests` 16 passed（新增 8 项覆盖有效链/过期/未信任/未绑定 origid/篡改 payload/x5u 白名单与关闭/不可达失败安全/配置校验）。
- STIR/SHAKEN TNAuthList 与 CRL 吊销（2026-12-30）：`StirShakenConfig` 新增 `require_tnauthlist`/`revocation_check`（`off`/`crl`）/`crl_allow_hosts`/`crl_timeout_secs`/`crl_cache_ttl_secs`/`crl_max_bytes`；解析 RFC 8226 `id-pe-TNAuthList`（1.3.6.1.5.5.7.1.26，`spc`/`range`/`one`）并校验 PASSporT `orig.tn` 覆盖（仅 SPC 列表时要求 SPC 等于 `origid`），`require_tnauthlist` 强制叶证书带扩展且静态 `verify_keys` 不可满足；`revocation_check = "crl"` 按证书 CRL Distribution Points 拉取 CRL（http/https + 白名单 + 超时/大小限制 + TTL 缓存），校验签发者、签名、`thisUpdate`/`nextUpdate` 与序列号吊销，缺失/不可达/过期/吊销失败关闭；`call::stir_shaken::tests` 22 passed（新增 6 项）；本轮仍未做 OCSP（下一轮已补齐，见下条）与真实运营商证书/生产 CRL 联调。
- STIR/SHAKEN OCSP 吊销（2026-12-30 第二轮）：`StirShakenConfig` 新增 `revocation_check = "ocsp"` 与 `ocsp_allow_hosts`/`ocsp_timeout_secs`/`ocsp_cache_ttl_secs`/`ocsp_max_bytes`（配置校验覆盖非法模式/空白名单/缺信任锚/0 值）；从证书 AIA（`id-ad-ocsp`）取 responder URI，POST `application/ocsp-request`（http/https + 主机白名单 + 无凭据 + 不跟随重定向 + 超时/大小限制 + TTL 缓存），手写 DER 解析 `OCSPResponse`/`BasicOCSPResponse`/`ResponseData`/`SingleResponse`（SHA-1/SHA-256 CertID），校验响应签名（issuer 直接签名或同一 issuer 签发且带 OCSPSigning EKU 的非 CA 委托证书）、responderID byName/byKey、CertID 签发者名称/公钥哈希与序列号、`producedAt`/`thisUpdate`/`nextUpdate` 时效，good 通过，revoked/unknown/过期/缺 nextUpdate/无匹配条目/缺 AIA/未授权主机/篡改签名一律失败关闭；`call::stir_shaken::tests` **27 passed**（新增 5 项，含委托证书/无 EKU 拒绝、 revoked/unknown/过期/未来 producedAt、未授权主机/缺 AIA/篡改/无条目、OCSP/TNAuthList/PASSporT 截断与单字节变异不 panic）；`[billing]` 独立开关同步解耦主 PBX 计费挂载（`callrecord::billing_hook::tests` 4 passed、`config::tests::tests::billing_and_ocsp_sections_parse_and_validate` 1 passed）；静态纪律 `unsafe=7 / unwrap=12379 / expect=4457` 与 sleep/断言质量/未使用 crate 门禁通过。边界：真实运营商证书与生产 CRL/OCSP responder 联调仍未做（OpenSSL 生成的真实 OCSP 响应 DER 结构已核对一致）。
- SIPREC（2026-12-27 补齐会话层与 SIPp UAS mock）：`src/call/siprec.rs` 实现 RFC 7865/7866：`SiprecConfig`（`[proxy.siprec]`：`enabled`/`recording_server`/`metadata_export`/`timeout_secs` 默认 5）、RFC 7865 metadata XML（participants/streams、XML 转义）与 RFC 7866 multipart/mixed（SDP + `application/rs-metadata+xml`，`Content-ID: <metadata@rustpbx>`）构造；新增 `SiprecSession` 与 `start_siprec_session`：rsipstack 独立 UDP 端向 SRS（IP 字面量或 DNS 域名，仅 UDP，拒绝 sips/tcp）发 multipart INVITE，等待 2xx（ACK 由对话框层处理）保存应答 SDP，`stop()` 发 BYE 并释放对话框/传输，SRS 拒绝（非 2xx）、超时、配置错误返回 `Err`；Console 既有 `GET /call-records/{id}/siprec-metadata` 保持不变。测试：`call::siprec::tests` 11 passed / 1 ignored——进程内 rsipstack Mock SRS 覆盖 INVITE/200/ACK/BYE + multipart 内容断言、486 拒绝、1s 超时；`siprec_session_against_external_sipp_uas`（ignored）由 `scripts/siprec_sipp_mock.sh`/`scripts/siprec_sipp_mock.py` 驱动，渲染 `tests/sipp-bench/siprec_srs_uas.xml` 并以 Docker `docker.1ms.run/sipp/sipp:3.8.0` 启动真实 SIPp UAS，校验 SIPp 消息日志含 `multipart/mixed;boundary=rustpbx-siprec-boundary`、`application/rs-metadata+xml`、`recording` 命名空间、ACK、BYE 与两次 200 OK，6 项断言 PASS，报告 `target/siprec-sipp-mock/report.json`；`config::tests::tests::stir_shaken_and_siprec_sections_parse_and_validate` 通过（含 `timeout_secs` 解析与 0 值拒绝）。
- 部署文档与样例：新增 `docs/webrtc-coturn-deployment_zh.md`（coturn 配置、TURN REST 共享密钥、TURN over TLS 443 的直绑/端口映射两种方案、证书链、防火墙与 relay 端口、Trickle ICE/软电话验证、常见问题）；`config.toml.example` 增加 `turns:...:443` 示例与 `[proxy.stir_shaken]`（含 trust_anchors/x5u 字段）/`[proxy.siprec]`（含 `timeout_secs`）注释。
- 回归（2026-12-27 本机）：`call::stir_shaken::tests` 16 passed、`call::siprec::tests` 11 passed / 1 ignored、SIPp UAS mock 6/6 断言 PASS、`config::tests::tests::stir_shaken_and_siprec_sections_parse_and_validate` 1 passed；静态纪律（7/12397/4463）、sleep、断言质量（findings=0）、未使用 crate 门禁通过。
- 剩余：真实 `ossrs/srs` 端到端录制文件联调依赖 SRS 环境（通话生命周期挂载与 RTP 中继已落地：`session_recording.rs` 应答后发起/清理时 BYE，`call::siprec::tests` 14 passed / 1 ignored）；STIR/SHAKEN 仅剩真实运营商证书与生产 CRL/OCSP responder 互通待做（TNAuthList 解析与 CRL/OCSP 吊销校验已实现）；真实浏览器经 coturn 的 NAT 穿透端到端测试依赖外网/对端环境；按数据类型细分的保留策略已由 `[retention]` 统一实现（CDR/录音/转写/摘要/留言 + legal hold + 周期 worker，`retention::tests` 6 passed）。

**G-15 SIP ladder / 抓包（`[已接入]`）**
- `crates/rustpbx-sipflow/src/ladder.rs`：`build_ladder(&[SipFlowItem])` 解析 SIP 请求/响应（method/status_code/reason/call_id/cseq/from/to）并标注 RTP 项；单测 `parses_request_and_response_lines`、`marks_rtp_items_without_sip_parsing`。
- `crates/rustpbx-sipflow/src/pcap.rs`：`build_pcap` 输出 libpcap 全局头 + 原始 IPv4/UDP 包；单测 `builds_pcap_with_sip_and_rtp_records`、`skips_items_with_unparseable_addresses`。
- 路由：`src/console/handlers/sipflow.rs` 新增 `GET /sipflow/ladder/{call_id}` 与 `GET /sipflow/pcap/{call_id}`（pcap 附件下载）。
- 回归：`cargo +stable test --offline -p rustpbx-sipflow` → 82 passed / 0 failed。

**G-20 集群与高可用（部分 `[已接入]`）**
- 既有能力核对：`ClusterConfig` + `src/call/runtime/session_registry.rs`（`db`/`memory`/`noop` 后端、节点心跳 TTL 清扫、`SessionGuard` RAII 归属）、home-proxy 路由与 `tests/proxy_e2e/test_cluster_*.rs` e2e（共享 sqlite 数据库下 A/B 双节点归属互见与通话结束清理）；`src/shutdown.rs` draining 与 `src/rolling.rs` 滚动交接（`docs/rolling-handover.md`、`tests/rolling_handover.rs`）。
- 本轮新增 Trunk 注册漂移处理（`src/proxy/trunk_registrar.rs`）：`TrunkRegistrationDrift`（`missing`/`stale`/`dead_task`/`config_changed`/`invalid_profile`/`unhealthy`，`is_clean`/`needs_heal`）；`TrunkRegistrar::detect_drift(&trunks)` 纯检查（抽离 `registration_matches` 与 `desired_contact_policy`，复用网络 profile 校验与字段对比）；`spawn_drift_watch` 每 30s 巡检，存在可修复漂移时 warn 并 `reconcile` 自动修复（任务死亡重启、移除项停止、配置变化重启），`drift_snapshot()` 保存最近结果；`SipServerBuilder::build` 在首次 `reconcile` 后启动 watcher；AMI `GET /trunk_registrations` 响应新增 `"drift"` 字段（兼容原 `"registrations"`）；`reconcile` 完成后刷新 drift 快照。
- Redis/Valkey 会话注册表后端（`src/call/runtime/redis_session_registry.rs`）：新增 `RedisSessionRegistry` 实现 `SessionRegistry`，`ClusterConfig` 增加 `session_registry_redis_url` 与 `session_registry_redis_prefix`（默认 `rustpbx:session:`），builder 支持 `session_registry_backend = "redis" | "valkey"`（URL 缺失/非法告警回退 noop）；无新增 crate 依赖（自实现 RESP2 over `tokio::net::TcpStream`，单连接复用 + 失败重连；支持 `redis://[[user]:password@]host:port[/db]`，`rediss://` 明确拒绝）。语义与 DB 后端一致：Lua 脚本实现 register 别名优先级与 unregister 条件匹配、`claim` 用 `SET NX PX`、`heartbeat_node` 管线化 Lua 仅续期本节点 live call id、60s `SCAN`+Lua 清理 `started_at` 超过 max_age 的行（新鲜度由键 TTL 承担）。配置文档与样例更新（`config.toml.example`、`docs/config/07-addons-admin-storage*.md`）。
- 文档：新增 `docs/cluster-multi-node_zh.md`（已实现能力、漂移检测语义、Redis/Valkey 会话注册表后端、剩余 SIP AOR locator Redis 后端、跨节点故障接管、共享 PG 多实例编排门禁）；新增 `docs/architecture_zh.md`（系统架构）、`docs/testing_zh.md`（测试与门禁）、`docs/packaging-release_zh.md`（打包发布命令），README 文档表补充链接并修正容器内首次初始化管理员命令为 `/app/rustpbx`。
- 剩余 `[待做]` 的落地做法汇总于 `docs/remaining-todo-guide_zh.md`（含前置条件/涉及文件/步骤/验证命令/验收标准，按「本机可写 / 需外部服务 / 按业务触发」分类；完成一项后更新本文与指南状态）。
- 验证（build 26/27 主 crate 二进制直跑）：`proxy::trunk_registrar::tests` 12 passed / 0 failed（含新增 `test_detect_drift_reports_missing_trunks`、`test_detect_drift_reports_dead_task_and_stale_registration`、`test_detect_drift_reports_config_change_and_invalid_profile`）。
- Redis/Valkey 会话注册表验证（build 30：`CARGO_INCREMENTAL=0 cargo +stable test --offline -p rustpbx --lib --no-run` EXIT=0，13m58s；主 crate 测试二进制 `target/debug/build/rustpbx/837b3753fa6248f7/out/rustpbx-837b3753fa6248f7.exe` 直跑）：`call::runtime::redis_session_registry::tests` 8 passed / 0 failed（16.15s）、`call::runtime::session_registry::tests` 13 passed / 0 failed、`config::tests` 77 passed、`preflight::tests` 4 passed；`check_static_discipline.py` 通过（unsafe=7, unwrap=13280, expect=5096 未变）、`check_test_sleeps.sh` 通过（测试用假 RESP 服务端逻辑时钟 `advance()` 代替真实 sleep；并登记先前遗留的 `tests/proxy_e2e/test_cluster_routing_user_data_e2e.rs` 6 处旧 sleep 到基线）、`check_unused_crates.py`、`perf_baseline.py --self-test`、`run_scenario_gates.py --self-test/--check-manifest` 均通过；`cargo +stable check --offline --lib` EXIT=0（11m40s）。真实 Redis/Valkey 服务上的 Lua 执行未在本机验证（内置假服务端按脚本注释标记模拟同等语义），已在 `docs/cluster-multi-node_zh.md` 标注待联调（2026-12-27 已由本机 Docker Redis 7.4.12/Valkey 8.1.13 矩阵补齐，见 §8.15「本机 Docker 集成测试矩阵」）。

**G-21 长周期协议（`[待做]`，P3 边界记录）**
- 核对 XCAP / Microsoft Teams Direct Routing / IMS transfer-conference-queue 均零实现；新增 `docs/long-tail-protocols_zh.md` 记录现状（可复用的 IMS Digest 私有标识/network profile/通用 transfer·conference·queue、TLS/SRTP/OPTIONS 保活/header passthrough 等）、每项实现边界与触发条件；不写占位代码，状态维持 `[待做]`（P3，按业务需要分项实现）。

**G-22 质量门禁与基线（部分 `[已接入]`）**
- 静态纪律：`scripts/check_static_discipline.py` 扫描根 `src/` 与 `[workspace].members` 各 crate（剥离注释后统计 `unsafe`、`.unwrap(`、`.expect(`），对照 `regression/scripts/static_discipline_baseline.json`：任一计数上升即失败，`forbid_unsafe_code` 列出的 crate 必须保留 `lib.rs` 的 `#![forbid(unsafe_code)]`；13 个 workspace crate（authz/billing/campaign/crypto/edge/http-util/media/models/record-common/storage/tenant/telemetry/testkit）已添加 `#![forbid(unsafe_code)]`；基线在纳入本轮新增单测后刷新（`unsafe=7, unwrap=13280, expect=5096`）。
- RFC 7501/7502 性能基线：`scripts/perf_baseline.py`（nearest-rank 分位、CPS/接通率/建立时延/通话时长汇总、`check_baseline` 阈值检查、`--self-test` 含合成样本与失败阈值验证、`--input/--baseline/--json` CLI）；阈值文件 `regression/scripts/perf_baseline.json`（`min_cps=50`、`min_answer_rate=0.95`、`max_p50_setup_ms=500`、`max_p99_setup_ms=1500`、`max_p50_duration_secs=610`、`max_p99_duration_secs=660`）。
- 场景门禁：`scripts/run_scenario_gates.py` + `regression/scripts/scenario_gates.json`（8 场景 16 用例：dtmf 3、recording 3、transfer 2、concurrent_rtp 2、codec_reinvite 1、queue 2、long_duration 1、cluster_session_registry 2）；`--self-test` 校验清单并与测试源码交叉验证（文件存在、`fn` 定义、suite 模块声明、`e2e_core` 聚合包含），构造缺失函数/缺失文件负例；`--check-manifest`、`--run [--scenario <id>] [--binary <path>] [--report <json>]` 可逐项执行门禁。
- CI：`.github/workflows/ci.yml::lint` 追加 `python3 scripts/check_static_discipline.py`、`python3 scripts/perf_baseline.py --self-test`、`python3 scripts/run_scenario_gates.py --self-test`。
- 文档：`tests/bench/bench.md` 补充基线与场景门禁用法；`config.toml.example` 等引用同步。
- 验证（build 27 `CARGO_INCREMENTAL=0 cargo +stable test --offline -p rustpbx --lib --no-run` EXIT=0，15m06s）：`perf_baseline.py --self-test` 通过、`run_scenario_gates.py --self-test` 通过（8 scenarios / 16 tests）、`check_static_discipline.py` 通过（unsafe=7, unwrap=13280, expect=5096）；主 crate 二进制直跑：`config::secrets::tests` 4 passed、`preflight::tests` 4 passed、`proxy::trunk_registrar::tests` 12 passed、`config::tests` 77 passed、`openapi::tests` 2 passed；13 个加 `#![forbid(unsafe_code)]` 的 crate 均通过主 crate 编译，且 `cargo +stable test --offline -p rustpbx-{authz,billing,campaign,crypto,edge,http-util,media,models,record-common,storage,tenant,telemetry,testkit} --lib --no-run` EXIT=0（7m47s）。`run_scenario_gates.py --run` 未在本机全量执行（e2e 场景由 `e2e_core` CI job 覆盖，本机环境/端口受限）。

**G-23 生产部署收口（部分 `[已接入]`）**
- 配置密钥引用（`src/config/secrets.rs`）：支持 `env:VAR_NAME` / `file:/path` / `literal:`（其余按字面值），`resolve_config_secrets` 在 `Config::load` 与 `Config::load_async`/`from_document_async` 统一解析，缺失环境变量、空值、文件不可读直接报错（fail fast）；覆盖字段：`database_url`、`console.session_secret`、`console.api_tokens[].token`、`console.control_bootstrap_tokens[].token`、`console.oidc_providers[].client_secret`、`ai.llm/stt/tts_providers[].api_key`（含 tts `extra_params.api_key`）、`ice_servers[].secrete`/`.credential`、`realtime[].api_key`、`proxy.trunks.*.password`、`rwi.tokens[].token`、`mail.password`。解析函数内部注入 env 查询闭包，测试无需 `unsafe set_var`。
- 启动生产加固告警（`src/preflight.rs::production_config_warnings`）：弱/占位符 `console.session_secret`（<24）、API/control bootstrap/RWI token（<16）、已启用 OIDC client_secret、AI/realtime API key、TURN secrete/credential、trunk/mail 密码；`console.expose_reset_link_dev=true`；非 loopback 明文 HTTP 且 `secure_cookie=false`。`SipServerBuilder` 在日志初始化后逐条 `WARN configuration warning: ...`（不阻止启动），`check-config` 以 `warning - field: message` 输出到 stderr（仍仅在 `validate_start` 有阻塞问题时退出非零）。
- 配置样例与文档：`config.toml.example` 顶部新增密钥引用说明与 `env:`/`file:` 示例（`database_url`/`[ai]` 段落补充）；新增 `docs/production-secrets-and-rotation_zh.md`（语法/支持字段、生产配置样例、启动告警清单、KMS/Vault 外部注入方式、逐字段轮换流程与注意点、备份/升级演练清单、剩余未做项）。
- 验证（build 27 主 crate 二进制直跑）：`config::secrets::tests` 4 passed（引用前缀解析/环境-文件-字面量解析与缺失报错/Config 加载解析/占位符与弱值识别）、`preflight::tests` 4 passed（弱 console secret 与 dev 重置链接告警、强 secret+loopback 无告警、弱 AI key、占位符 trunk 密码）、`config::tests` 77 passed 回归。

**Campaign C-01/C-05/C-06/C-07/C-08/C-10/C-11（详见 campaign 文档 §18）**
- C-01 五种 `DialMode`（按 `enabled_dial_modes` 启用，未启用 400；preview 仅 `POST /campaigns/{id}/targets/{target_id}/dial` 手动拨号一次）；C-05 `[ai]` 目录 + 租户选择 + `/settings/ai*`；C-06 `call::realtime::handoff`（5 单测）+ `realtime_bridge.rs` 的 `barge_in` 与 `handoff` function call（摘要 + `CallCommand::Transfer`）；C-07 `0010_recording_qa_rules.sql` + `QaRules` 校验/摘要打分/录音清单/留存清理；C-08 `dashboard.rs`/`dashboard.html` + `GET /campaign/v1/dashboard` + `/campaigns/{id}/overview` 聚合；C-10 `0011_pacing_calibration.sql` + `calibration.rs` 推荐/apply/历史；C-11 `docs/campaign-runtime-semantics_zh.md`。
- 回归：`cargo +stable test --offline -p rustpbx-campaign -- --test-threads=1` → 91 passed / 1 ignored（PG）：lib 49、billing 10、campaign 13（含 `dial_modes_require_enablement_and_preview_uses_manual_dial_state`、`qa_rules_api_validates_updates_and_isolates_tenants`、`dashboard_page_and_overview_match_apis_and_enforce_tenancy`、`calibration_report_apply_and_history_record_baseline`）、mcp 2、scripts_flows 12、tenant_security 5（+1 PG ignored）。

**主 crate 回归与修复（build 18/19）**
- 修复 `src/api/mod.rs` 测试环境 token 映射取 `state.config().console` 为空导致 401 的问题，改为遍历 `state.console_config().api_tokens`；`mcp_route_is_mounted_under_api_with_scoped_token` 通过。
- `src/console/handlers/mcp.rs` 测试期望与国家列表排序一致（`["CA","US"]`）。
- `src/console/handlers/copilot.rs` 测试 `llm_config()` 在仅配置 `default_url` 时补 `default_llm`（避免无 provider 可选 503），mock 鉴权同时接受租户 provider 与默认 provider 密钥（`sk-copilot-secret`/`sk-default-secret`），修复回退路径误报 `missing auth`。
- `docs/api/openapi.json` 重新生成（277 paths / 354 operations，补齐 15 条缺失路由）；`openapi::tests` 2 passed。
- build 20（`CARGO_INCREMENTAL=0 cargo +stable test --offline -p rustpbx --lib --no-run` EXIT=0）二进制直跑复验：`call::realtime::handoff` 5 passed、`console::handlers::copilot` 1 passed、`openapi::tests` 2 passed、`call::realtime` 22 passed、`console::handlers::mcp` 3 passed、`console::handlers::ai` 2 passed、`ai::tests` 14 passed、`dnd` 6 passed、`is_dnd` 1 passed、`feature_code` 3 passed、`ring_group` 1 passed、`trunk_health` 21 passed、`provisioning` 1 passed、`voicemail` 28 passed / 4 ignored、`mail::tests` 24 passed、`inline_flow_ivr` 1 passed。

### 8.15 商用化补齐记录（2026-12-27）

按 `docs/remaining-todo-guide_zh.md` 中「本机可写」项顺序实施；需外部环境的项保留 `[待做]` 并在指南中注明验收条件。以下为代码事实与测试证据（本轮测试结果见各节「测试」行与构建记录）。

**本机 Docker 集成测试矩阵（指南第 1/2/3/5/17 项外部环境实跑，2026-12-27）**
- 环境：本机 Docker Desktop（Windows）；镜像 `docker.1ms.run/library/redis:7-alpine`（`Redis server v=7.4.12`）、`docker.1ms.run/valkey/valkey:8-alpine`（`Valkey server v=8.1.13`）、`docker.1ms.run/library/postgres:17-alpine`（`PostgreSQL 17.12`）、`docker.1ms.run/hashicorp/vault:1.18`（`Vault v1.18.5`）。
- Redis/Valkey 矩阵：新增 `scripts/run_redis_matrix.sh`（临时起两个容器，`trap cleanup EXIT` 自动清理；对每个服务依次运行 4 组 `#[ignore]` 套件并汇总失败套件数）：Redis 7.4.12 与 Valkey 8.1.13 各 `real_redis_lua_scripts_roundtrip` 1 passed（2.00s / 2.08s）、`real_redis_dialog_snapshot_store_lifecycle` 1 passed（0.08s / 0.22s）、`real_redis_locator_*` 6 passed（0.28s / 0.29s）、`real_redis_trunk_lease_lifecycle` 1 passed（0.02s / 0.03s）→ 每服务 9 passed / 0 failed，合计 18 项，脚本 EXIT=0。
- PostgreSQL 17 集成测试：新增 `scripts/run_postgres_integration.sh`（临时起 `rustpbx-pg-test` 端口 15432，创建 `rustpbx_it`/`rustpbx_it_campaign`/`rustpbx_registrytest_pg` 三个一次性库，`trap cleanup EXIT` 自动清理）：root lib `-- postgres --ignored` 7 passed（`api::tests::postgres_control_plane_admin_api_roundtrip`、`callrecord::tests::{test_call_record_indexes_created_once_postgres, test_custom_cdr_postgres_timestamptz_upgrade, test_custom_saver_writes_on_postgres}`、`console::handlers::metrics::tests::test_voicemail_metrics_postgres`、`proxy::tests::user_db_test::test_db_backend_lookups_postgres`、`report::domain_report::tests::test_voicemail_report_postgres`）、`rustpbx-tenant` `postgres_schema_and_token_roundtrip` 1 passed、`rustpbx-models` `postgres_timestamp_columns_become_timestamptz` 1 passed、`rustpbx-campaign` `postgres_migrations_auth_and_campaign_flow` 1 passed、`proxy::cluster_forward::tests::proxy_stream_forwards_from_owning_peer`（postgres backend，`--exact`）1 passed → 共 11 passed / 0 failed，脚本 EXIT=0（修复脚本首版 `--exact` 只写短名导致过滤 2941 项、0 executed 的问题，改为全路径）。
- Vault dev 联调：新增 `#[ignore]` 测试 `config::secrets::tests::real_vault_dev_resolves_secret_through_config` 与 `scripts/run_vault_dev_integration.sh`（`hashicorp/vault:1.18` dev server 端口 18200，`VAULT_DEV_ROOT_TOKEN_ID=root`，`docker exec … vault kv put secret/rustpbx trunk_password=… session_secret=…` 写入 KV v2）：进程环境 `resolve_secret` / `resolve_config_secrets` 解析出 `trunk_password`、缺字段报 `secret field \`missing_field\` not found`、错误 token 返回 `HTTP 403` 且错误文本不含 token；`config::secrets::tests` 9 passed / 1 ignored（原 9 项 + 新增 1 项 ignored），脚本 EXIT=0。
- 三个脚本均在退出时删除自建容器；`.gitignore` 增加 `!scripts/run_redis_matrix.sh`、`!scripts/run_postgres_integration.sh`、`!scripts/run_vault_dev_integration.sh` 例外。结果同步写入 `docs/cluster-multi-node_zh.md`、`docs/remaining-todo-guide_zh.md`、`docs/production-secrets-and-rotation_zh.md`。

**真实 Redis 联调（指南第 1 项）**
- 本机 Redis 3.0.504（127.0.0.1:6379/15）实跑 `call::runtime::redis_session_registry::tests::real_redis_lua_scripts_roundtrip`：`1 passed; 0 failed`（EXIT=0；重跑 1.99s）。`call::runtime::redis_session_registry::tests` 8 passed / 1 ignored；`console::handlers::call_control::tests` 1 passed。覆盖 register/lookup、别名不覆盖规范键、条件 unregister、规范键覆盖、claim 先写者得 + 再 claim、真实 TTL 过期与心跳续期、他人心跳被拒、年龄清扫、SCAN+DEL 清理。入口脚本 `scripts/run_redis_lua_integration.sh`（默认 `RUSTPBX_TEST_REDIS_URL=redis://127.0.0.1:6379/15`）。
- 为复用连接层，抽出共享 RESP2 客户端 `src/call/runtime/redis_resp.rs`（`RedisEndpoint::parse/socket_addr`、`Resp`、`encode_commands`/`cmd`、`Connection::connect/roundtrip`；拒绝 `rediss://` 与非 redis scheme、支持 AUTH user/password 与 SELECT db），`redis_session_registry.rs` 改为复用并 `pub use RedisEndpoint`，对外 API 不变；后续 SIP AOR Redis Locator 可直接复用。
- Redis 7 / Valkey 8 容器矩阵已由 `scripts/run_redis_matrix.sh` 在 Docker 实跑通过（Redis 7.4.12 与 Valkey 8.1.13 各 9 passed / 0 failed，见上方「本机 Docker 集成测试矩阵」）。

**Trunk 跨节点注册归属租约（指南第 5 项）**
- 新模块 `src/proxy/trunk_lease.rs`：`TrunkLeaseStore` 异步 trait（`acquire/renew/release/owner`，对象安全）；三种实现 `MemoryTrunkLeaseStore`、`DbTrunkLeaseStore`（模型 `crates/rustpbx-models/src/cluster_lease.rs` 表 `cluster_leases`，`lease_key` 主键 + `owner_node` + `epoch` + `expires_at_ms`，迁移已注册；insert-once 抢占、条件 UPDATE 续约、过期接管自增 epoch、带 owner+epoch 校验的 delete）、`RedisTrunkLeaseStore`（键 `trunk_lease:{trunk}`，Lua 脚本标记 `-- rustpbx:trunk_lease_acquire|renew|release`，JSON `{owner,epoch,expires_at_ms}`，`PX ttl`；失败重连、2s 超时）；`DEFAULT_LEASE_TTL_MS = 90_000`；`LeaseInfo/LeaseGrant/LeaseOutcome/LeaseRenewal` 类型。
- `src/proxy/trunk_registrar.rs`：`set_node_id/set_lease_store/has_lease_store/lease_epoch`；`reconcile` 在配置租约存储时先获取/续约，未持有则停注册并置状态 `lease held by {owner}`，`detect_drift` 将非本节点租约的 trunk 归入新增 `standby` 字段（`TrunkRegistrationDrift.standby`），`spawn_drift_watch` 每 tick 先 `reconcile`（续期/抢占）再算漂移，`stop_all` 释放已持租约；`TrunkRegistrationStatus` 新增可选 `owner_node`/`lease_epoch`（AMI `GET /trunk_registrations` 可见）。builder（`src/proxy/server/builder.rs`）按 `cluster` peers + `session_registry_backend` 自动选择：`memory`→内存、`redis`/`valkey`→Redis（URL 非法告警停用）、`noop`/`disabled`→不启用、其余（db）→DB 存储；无 peers 不启用。
- 文档：`docs/cluster-multi-node_zh.md` 增加「Trunk 跨节点注册归属租约」说明与剩余项更新；`docs/config/07-addons-admin-storage_zh.md` / `.md` 增加 `[retention]` 章节。
- 测试（build 34 主 crate 二进制直跑，`CARGO_INCREMENTAL=0 cargo test --offline -p rustpbx --lib --no-run` EXIT=0，11m29s）：`proxy::trunk_lease::tests` 3 passed / 1 ignored（`db_store_lease_lifecycle`、`memory_store_lease_lifecycle`、`redis_lease_store_requires_redis_url`）、`proxy::trunk_registrar::tests` 13 passed 含 `test_lease_allows_single_owner_and_failover`（双 registrar 共享内存租约存储：A 获 epoch 1、B standby 不注册且 `missing` 为空、A 释放后 B 接管并注册、A reconcile 后停止注册、`stop_all` 后所有者清空）；真实 Redis 测试 `real_redis_trunk_lease_lifecycle` 在 127.0.0.1:6379/15（Redis 3.0.504）通过 `1 passed; 0 failed`（EXIT=0）。

**数据保留清理 `[retention]`（指南第 13 项）**
- 新模块 `src/retention.rs`：`RetentionConfig`（`cdr_days`/`recording_days`/`transcript_days`/`summary_days`/`voicemail_days` 均可选，0 或缺省=永久保留；`sweep_interval_secs` 默认 3600）；`validate()` 拒绝启用清理却设 interval 0；配置挂 `Config.retention: Option<RetentionConfig>`（`src/config/core.rs`，默认 None），`config.toml.example` 增加注释示例；preflight 校验（`src/preflight.rs`）。
- CDR 清理：`src/compliance.rs::purge_expired_call_records_with_default`，租户 `rustpbx_compliance_policies.retention_days` 优先，无策略租户回退 `[retention].cdr_days`；legal hold 租户恒跳过（记入 `held`）；原 `purge_expired_call_records` 委托新函数（兼容其既有调用方）。
- 文件清理：分类 `*.transcript.json`→转写、`*.summary.json`→摘要、音视频后缀含 `voicemail`→留言、其余音视频→录音、隐藏/其他→忽略；按 mtime 超期删除；`.upload_failed.<name>` 标记的待上传文件跳过；legal hold 租户 CDR 引用（`recording_url` 文件名/词干/路径后缀或文件名含 `call_id`）受保护；根目录取 `[recording].path` 与本地 CDR root，规范化去重。
- 调度：`spawn_retention_worker` 在 `src/app.rs` 启动，跳过首个 tick；无任何启用项仅记 idle 日志。
- 测试：`retention::tests` 4 passed（`config_parses_validates_and_defaults_interval`、`classifies_artifacts_by_name`、`sweep_deletes_expired_files_by_type_and_skips_pending_uploads`、`cdr_retention_prefers_policy_then_default_and_protects_legal_hold_files`）；`compliance::tests` 3 passed 回归含 `retention_purges_expired_rows_and_respects_legal_hold`；`preflight::tests` 4 passed、`config::tests` 77 passed（均 build 34 二进制直跑，EXIT=0）。

**SIP AOR Locator 的 Redis/Valkey 后端（指南第 2 项）**
- 实现 `src/proxy/locator_redis.rs`：`RedisLocator` 实现 `Locator` 全部方法。存储为每身份一个 Redis 哈希 `{prefix}locator:aor:{identifier}`（identifier=`username` 或 `username@realm`，本机 realm 归并为 `localhost`），字段=`Location::binding_key()`，值为 JSON 投影（与 `DbLocator` 持久化字段一致：AoR、expires、destination/transport、last_modified 秒、supports_webrtc、registered username/realm/AoR、instance_id、user_agent、home_proxy）；键级安全 TTL 取「最晚绑定截止(last_modified+expires+grace)+120s」与 `ttl_secs` 下限的较大值。复用 `src/call/runtime/redis_resp.rs`（无新增依赖）。
- 原子性与语义：注册 / `expires=0` 注销 / 同 `instance_id` 目的地修复在 Lua `-- rustpbx:locator_register` 单脚本内完成；跨身份与过期删除逐条 compare-and-delete Lua `-- rustpbx:locator_cas_hdel`（按原始 JSON 比较，不误删并发刷新）。`lookup` 顺序：精确 AoR/`registered_aor` → `.invalid` 回退（AoR 模式、用户名）→ 身份标识（含本机 realm 回退）→ 跨 realm 用户+realm 扫描；过期候选清理后在事件锁下按 `locations_without_active_bindings` 广播 `Offline(Expired)`；`unregister_with_address` 保留 5s 重连宽限，`unregister_with_address_now`/`unregister_user_with_address_now` 为严格模式；`sweep_expired`/`dump_registrations`/`online_stats`/`diagnostic_lookup`/`lock_active_registrations*`/`active_bindings*`/`unregister_all_for_user` 均实现。
- 配置与装配：`LocatorConfig::Redis { url, prefix, ttl_secs }`（`src/config/core.rs`），`create_locator_with_migrate` 构造后 `PING` 失败即 fail fast（不静默回退 memory），日志输出 backend/prefix；diagnostics 页面 `locator_type="redis"`；`config.toml.example` 与 `docs/config/03-auth-users*.md` 增加配置说明；测试脚本 `scripts/run_redis_locator_integration.sh`。
- 测试（本机 Redis 3.0.504 `127.0.0.1:6379/15`，测试二进制直跑）：`proxy::locator_redis::tests` 4 passed / 6 ignored（URL 与前缀校验、StoredBinding 字段序列化往返、配置解析、Redis 不可达启动 fail fast）；`real_redis_locator_*` 6 passed / 0 failed（注册/查路/刷新/expires=0/注销；跨 realm 身份扫描与同 instance_id 目的地修复、跨标识不串写；地址注销宽限与用户范围严格注销保留 sibling 身份；过期清理 + `Offline(Expired)` 事件 + sweep + online_stats + dump；双节点共享读写 + `.invalid` 回退；锁快照与 diagnostic_lookup 只读不清理）；回归 `proxy::locator::tests` 38 passed、`config::tests` 77 passed。
- 限制：跨身份操作为 `SCAN` + 管线化 `HGETALL`（O(注册表键数)，适合 PBX 规模注册表）；`lock_active_registrations*` 仅持节点本地事件锁（与内存后端一致，非分布式锁）；真实双进程 SIP 注册互通 e2e 未执行（待外部环境）；Redis 7.4.12 与 Valkey 8.1.13 容器矩阵已通过（`scripts/run_redis_matrix.sh`）。

**集群通话快照与接管基础件（指南第 3 项阶段 A）**
- 新模块 `src/call/runtime/dialog_snapshot.rs`：`CallDialogSnapshot`（归属节点、主被叫/方向/状态、`state`/`leg_count`/`bridge_active`/`media_path`、A/B 腿 `DialogLegSnapshot{dialog_call_id,local_tag,remote_tag,side}`、媒体流 `MediaStreamSnapshot{kind,port,transport,address,codecs,srtp}`、时间戳与 `expires_at_ms`）；`parse_sdp_media` 解析 `m=`/`c=`/`a=rtpmap`（静态载荷映射 PCMU/PCMA/G722/G729）/`a=crypto` 与 `*SAVP*` SRTP 标志，**不落原始 SDP**；`SessionSnapshot` 新增 `#[serde(skip)] caller_dialog` 暴露 A 腿 DialogId（Console API 形状不变）。
- 存储：`DialogSnapshotStore` trait（`upsert`/`delete_owned`/`get`/`list_for_node`/`list_all`/`sweep_expired`）+ `NoopDialogSnapshotStore`/`MemoryDialogSnapshotStore`/`RedisDialogSnapshotStore`（键 `{session_registry_redis_prefix}dialog_snapshot:{call_id}`、值 JSON、键 PX TTL=有效期+120s、Lua `-- rustpbx:dialog_snapshot_delete` owner 校验删除、Lua `-- rustpbx:dialog_snapshot_expire` 原始值比较删除、SCAN+分块 MGET 列举）/`DbDialogSnapshotStore`（新表 `cluster_dialog_snapshots`：`call_id` PK、`node_id`、`payload`、`updated_at_ms`、`expires_at_ms`，索引 node/expires；模型+迁移 `crates/rustpbx-models/src/cluster_dialog_snapshot.rs` 已注册 `Migrator`）。
- 发布与可观测：`DialogSnapshotPublisher` 由 builder 在存在集群 peers 且 `dialog_snapshot_interval_secs > 0` 时启动（默认 10s，TTL 默认 90s；存储后端跟随 `session_registry_backend`），每 tick 读取 `ActiveProxyCallRegistry` 活动条目与 `SipSessionHandle::snapshot()` 缓存构造快照 upsert，本节点已结束通话 `delete_owned` 清理，过期快照 `sweep_expired`，指标 `DialogSnapshotMetrics`（`upsert_ok`/`upsert_failed`/`local_pruned`/`expired_swept`/`maintenance_failed`/`takeover_attempts`/`takeover_succeeded`/`takeover_failed`/`takeover_timed_out`）。新增配置项 `[cluster] dialog_snapshot_interval_secs`/`dialog_snapshot_ttl_secs`（`src/config/core.rs`）。AMI（commerce）：`GET /cluster/dialog_snapshots[?node=&include_expired=true]` 返回 `{data:{node,count,snapshots,metrics}}`，`GET /cluster/dialog_snapshots/{call_id}` 单条（404/503）。
- 接管基础件：`evaluate_takeover(snapshot, now_ms, live_nodes)` 对 `handover_requested` 快照跳过存活/新鲜检查，其余仅在节点已死（不在 live 集）且快照过期时继续；均要求 `media_path == "anchored"` 且至少一条 dialog 腿带可恢复 `recovery`，否则 `NotEligible(NodeAlive|SnapshotFresh|MediaNotRelayed|NoRecoverableDialogs)`；`TakeoverTracker` 状态机 `Pending → Attempting → Succeeded/Failed/TimedOut` 并记账指标。
- 跨节点接管阶段 B/C（2026-12-27，`src/call/runtime/dialog_takeover.rs`）：快照 schema v2 增加 `DialogLegSnapshot.recovery`（`RecoverableDialogState`，序列化已确认 Dialog 头/CSeq/Contact/route-set/Session-ID，恢复时 `to_dialog_snapshot(Some(local_contact))` 重写本地 Contact 与旧节点 Route）与 `CallDialogSnapshot.tenant_id`/`handover_requested`；发布器 sweep 保留 300s 接管宽限期。`SessionRegistry::live_nodes()`（Memory/DB distinct node_id/Redis SCAN）提供存活节点集合。`DialogTakeoverWatcher`（builder 在集群 peers+发布启用+`dialog_takeover_enabled` 时启动，周期/超时 `dialog_takeover_interval_secs`/`dialog_takeover_timeout_secs`）在 drain 时调用 `release_local_snapshots_for_takeover` 发布 `handover_requested=true` TTL 0 快照。`TakeoverController::pass` 跳过自身节点、对不支持（直连媒体/无 recovery）直接写 `node_lost` CDR 并删快照、可接管调用经 `TakeoverTracker` 与执行器尝试（拒绝/错误/超时写 `node_lost`，删除失败靠 5 分钟 finalized 表去重并在后续 tick 重试）。`node_lost_call_record` 落 503、`hangup_reason={other:"node_lost"}`、`hangup_messages` 与 `takeover_result/takeover_owner_node/takeover_reason/takeover_media_path/takeover_legs` 元数据，`ServerNodeLostSink` 写入 callrecord 通道。`ReinviteTakeoverExecutor` 仅处理 2 条带 `recovery` 的腿：恢复双腿入 `DialogLayer`、按默认网络 profile 分配新媒体腿并逐腿发 re-INVITE（10s 超时）、校验 2xx+answer SDP 后 `apply_remote_sdp`/`accept`、`MediaBridge` 桥接、登记活动通话/会话注册表、刷新快照缓存并 spawn 监督任务处理 BYE/会话内 re-INVITE/Console Hangup/取消，结束时清理双腿与注册；失败路径 `TakeoverRollbackGuard` 停腿并移除 Dialog。测试：`call::runtime::dialog_snapshot::tests` 11 passed / 1 ignored（含可恢复 Dialog 往返/Route 重写、drain 释放标记、配置 `dialog_takeover_*` 默认与自定义）、`call::runtime::dialog_takeover::tests` 8 passed（CDR 字段/serde、自身/存活/新快照跳过、崩溃与 drain 接管删除、直连媒体/无 recovery 落 CDR、拒绝/错误/超时、删除失败重试与去重、保留期过期）；边界：真实多进程 SIP 级 re-INVITE 接管演练未在本机执行（快照存储在 Redis 7.4.12/Valkey 8.1.13 容器矩阵中已通过，见上方 Docker 矩阵），边界写入 `docs/cluster-multi-node_zh.md`、`docs/remaining-todo-guide_zh.md` 与配置文档。
- 测试（2026-12-27，测试二进制直跑）：`call::runtime::dialog_snapshot::tests` 9 passed / 1 ignored（SDP 解析与静态编码/SRTP、快照构造与 serde 往返、内存与 SQLite 存储全语义含 owner 校验删除与过期清扫、Redis URL/前缀校验、配置解析默认/自定义、接管资格判定、状态机与指标、发布周期 upsert+本地清理+过期清扫）；真实 Redis 集成测试 `real_redis_dialog_snapshot_store_lifecycle` 在本机 Redis 3.0.504（`127.0.0.1:6379/15`）通过 `1 passed; 0 failed`（0.11s），脚本 `scripts/run_redis_snapshot_integration.sh`；`config::tests` 77 passed 回归。

**C-02 真实 SIP 外呼 loopback（指南第 6 项，`[已接入]`，本机闭环）**
- 新增 `scripts/campaign_outbound_loopback.sh` + `scripts/campaign_outbound_loopback.py`：随机空闲端口（HTTP/SIP UDP/SIPp UAS/媒体/RTP）、临时 SQLite、生成 TOML（`[proxy]`+`[outbound]`+`[rwi]`+`[ami]`+`[console]`+`[campaign]`+`trunk loopback`）、启动 Docker/本机 SIPp UAS（180/200+SDP PCMU、ACK 后回放 `g711u_5s.pcap`、等 BYE）与真实 `rustpbx --conf` 进程，走 `/ami/v1/outbound/dial` SSE（`on_answer=webhook`，延迟 1.5s 应答 `{"action":"hangup"}`）→ 断言 SSE `call_answered`/`call_hangup`、webhook 收到 post-answer、SIPp exit 0 且无 unexpected、Console CDR（`status=answered`、`outbound_trunk=loopback`）、campaign billing 行冻结计费（`trunk=loopback`、`source=pbx`、`billable_secs=1`、`amount_micros=16667`、CNY）。连续两次运行退出码 0、16 项断言全 PASS（`run-20261227-172912` / `run-20261227-172957`，报告 `target/campaign-outbound-loopback/report.json`）。
- 修复 loopback 暴露的真实问题：`src/outbound/dispatcher.rs` webhook `hangup`/fallback `hangup` 发送 RWI `call.hangup`（原解析为 `ExecuteFlow` 不挂断）；`src/rwi/processor.rs::originate_call` 写入 `outbound_trunk_name`/`outbound_trunk_dest`（显式 trunk 外呼 CDR 可归属）；`src/callrecord/billing_hook.rs::called_number` 归一化 SIP URI 为 user 部分；`crates/rustpbx-campaign/src/service.rs::run_scheduler` tick 先 `ensure_migrated()`。
- 回归：主 crate 测试二进制（`CARGO_INCREMENTAL=0 cargo test --offline --lib`）：`outbound::dispatcher::tests` 3 passed、`callrecord::billing_hook::tests` 2 passed；`cargo test --offline -p rustpbx-campaign --lib` 49 passed；二进制 `CARGO_INCREMENTAL=0 cargo build --offline --bin rustpbx` EXIT=0（11m24s）。边界：公网运营商 trunk 与外部 SIP 对端（Asterisk/FreeSWITCH/Kamailio 等）验收仍属指南第 7 项互通矩阵，需外网与凭据环境。

**共享 PG 多实例编排门禁（指南第 4 项，本机完成）**
- 新增 `scripts/cluster_multinode_smoke.sh` + `scripts/cluster_multinode_smoke.py`：生成每节点独立 TOML（不同 HTTP/SIP/RTP/UAS 端口、共享 `database_url`、`[cluster].peers` 全量含自身、`session_registry_ttl_secs=5`/心跳 2s/快照 2s/TTL 8s），先 `check-config` 再启动真实 `rustpbx --conf` 进程（`--features commerce` 才有集群 AMI 路由）；缺省自动起临时 Docker `postgres:17-alpine`，Redis 后端优先用本机 `127.0.0.1:6379/15`、否则临时 Docker Redis；Python 内置最小 RESP 客户端清理本次前缀键。用 `/ami/v1/outbound/dial` SSE + 每节点专属 SIPp UAS 端口（Docker/本机 SIPp）+ post-answer webhook 挂住通话，断言：跨节点 `/cluster/session_owner/{call_id}` 归属、跨节点 `/cluster/dialog_snapshots/{call_id}`（`node_id`/`media_path=anchored`/`dialogs`）、非 owner 节点 `/dialogs` 与 `/cluster/list_calls` 本地隔离、挂断后注册表与快照 404；滚动重启（POSIX SIGTERM / Windows AMI `/shutdown` 排空）期间存活节点健康且新呼叫 c2 完成；强制终止 node-a（SIGKILL / TerminateProcess）后存活节点继续服务 c4、node-b 仍可读残留注册行、60s SWEA 清扫回收死节点注册行与过期快照（404）、node-a 重启恢复健康；报告 `target/cluster-smoke/report.json`（环境/断言/节点事件/日志路径）。
- 实测（2026-12-27，Windows 10 + Docker Desktop，`CARGO_INCREMENTAL=0 cargo build --offline --bin rustpbx --features commerce` EXIT=0 11m34s，SIPp 镜像 `docker.1ms.run/sipp/sipp:3.8.0`）：`--session-backend db --nodes 2` 32/32 断言 PASS（87.95s，`report-db.json`）、`--session-backend redis --nodes 2` 32/32 PASS（46.0s，本机 Redis 3.0.504，`report-redis.json`）、`--session-backend db --nodes 3` 34/34 PASS（82.95s，`report-3nodes.json`），全部 `CLUSTER SMOKE OK` 退出码 0。
- CI：`.github/workflows/ci.yml` 增加 `workflow_dispatch` 触发与手动 job `cluster-smoke`（`services: postgres:17-alpine`，`cargo build --bin rustpbx --features commerce` 后运行 db 后端 smoke，失败上传 `target/cluster-smoke/`）；暂不挂 push/PR 门禁，待在 GitHub runner 实跑一次确认 Linux SIGTERM/SIGKILL 路径。
- 修复脚本自身三处问题：SIPp 场景 `[last-Call-ID:]` 拼写、Windows 绑定 `127.0.0.1` socket 无法向 LAN 地址发 SIP（统一绑定/通告宿主 LAN IP，原生 SIPp 用 `127.0.0.1`）、SSE 事件需边读边写入调用对象与 `HoldHook` 未 `start()` 导致 `shutdown()` 死锁。边界：不包含真实 SIP 级通话 re-INVITE 接管演练（阶段 B/C 代码与单测见上，需对端支持 re-INVITE 的多进程场景）；Windows 无 POSIX 信号（报告中记录 `method`）。

**edge SDP 地址/端口改写（指南第 14 项，opt-in + fail-open）**
- 新增 `crates/rustpbx-edge/src/sdp.rs`：`SdpRewrite::from_config` 解析 `[sdp_rewrite]`（`enabled` 默认 false、`external_ip`、可选线性 `port_map { internal_start, internal_end, external_start }`、`rewrite_candidates` 默认 true）；`rewrite_sdp_body` 仅改写 `o=`/`c=` 地址、`m=` 端口、`a=rtcp:` 端口/地址、`a=candidate:` 地址/端口（mDNS/主机名候选、非映射端口、`0.0.0.0`/`::` hold 地址保持原样），其余行（编解码、`a=crypto:` 密钥、`a=fingerprint:`、未知 attribute）逐字节保留；`rewrite_sip_message` 校验 SDP（`v=0`、`Content-Length` 与 body 一致）并重算 `Content-Length`。
- 配置：`EdgeConfig.sdp_rewrite: Option<SdpRewriteConfig>`（`#[serde(default)]`）并在 `EdgeConfig::validate` 校验（启用必须有合法 `external_ip`、端口映射不越界）；`config/edge.toml` 增加注释样例；`crates/rustpbx-edge/src/lib.rs` 导出 `sdp`/`SdpRewriteConfig`/`SdpPortMap` 并更新 non-goals 边界（仍不是 SBC/SDP answer 引擎）。
- 集成与可观测：`crates/rustpbx-edge/src/proxy.rs::forward_payload`（UDP 与 TCP/TLS 转发共用）在开关开启时调用改写，失败/非法 SDP **fail-open** 透传原报文并 `warn`+计数；`Metrics` 新增 `edge_sdp_rewritten_total`、`edge_sdp_rewrite_failed_total`（Prometheus 渲染与 `render_contains_all_counters` 断言同步）。关闭（默认）时行为与既有透明代理一致。
- 测试：`CARGO_INCREMENTAL=0 cargo test --offline -p rustpbx-edge` → **33 passed / 0 failed**（原 23 项 + 新增 10 项：PCMU 明文 RTP 往返改写、WebRTC ICE/SRTP 往返且 crypto/fingerprint/codec 未改、`a=candidate` 开关、无 SDP/noop、非法 SDP/长度不符报错、地址族不匹配与 hold 地址保留、端口映射边界、配置校验、`forward_payload` 开关与指标计数）。边界：`a=candidate` 的 `raddr/rport` 不改写；不做完整 SDP offer/answer、转码、ICE-TURN。

**进程内 Vault/KMS 密钥提供者（指南第 17 项，零新增 crate）**
- `src/config/secrets.rs` 新增两个远程引用前缀：`vault:<mount>/<path>#<field>`（`VaultKvProvider`：`GET {VAULT_ADDR}/v1/{mount}/data/{path}` + `X-Vault-Token`，同时接受 KV v2 `data.data.<field>` 与扁平 `data.<field>`，字段缺失/非字符串/空串报错；环境变量 `VAULT_ADDR`/`VAULT_TOKEN` 或 `RUSTPBX_VAULT_*`，`VAULT_TIMEOUT_MS` 默认 2000）与 `kms:<reference>`（`HttpKmsProvider`：`POST {RUSTPBX_KMS_ENDPOINT}` body `{"op":"decrypt","ref":"<reference>"}`，可选 `RUSTPBX_KMS_TOKEN` 作 Bearer，`RUSTPBX_KMS_TIMEOUT_MS` 默认 2000，期望 `200 {"value":"<plain>"}`）；`literal:` 可用于以这些前缀开头的字面值。
- 抽象与语义：`SecretProvider` trait（`name`/`fetch`）；`SecretResolver` 单次配置加载内按原始引用字符串去重缓存，每次 `Config::load`/`load_async`（含重载）重建解析器并重新拉取，从而拿到轮换后的值；远程 HTTP 在独立 OS 线程执行（`Config::load_async` 在 Tokio 运行时内安全）。错误类型 `ProviderUnavailable` 只含提供者名/字段/通用原因（`request timed out`、`connection failed`、`vault returned HTTP 403` 等），不含 token、响应体或明文；provider 结构体不实现 `Debug`。
- 文档：`docs/production-secrets-and-rotation_zh.md` 增 §4.1（Vault）/§4.2（HTTP KMS wire contract）/§4.3（外部注入）并更新 §1 语法表、§5 轮换说明与 §7 剩余项（真实云适配器/凭据联调仍需部署方）。
- 测试：`CARGO_INCREMENTAL=0 cargo test --offline --lib config::secrets::tests` → **9 passed / 0 failed**（既有 4 项 + 新增 5 项：`parses_vault_and_kms_references`、`vault_provider_resolves_fields_caches_and_refreshes_on_reload`（两个 trunk 同引用只发 1 次请求 + 重载后取到 v2 + 校验 token 头）、`vault_provider_accepts_kv1_and_errors_do_not_leak_secrets`（扁平 data、缺字段/403/缺失环境变量/空值且错误文本不含密钥或 token）、`kms_http_provider_decrypts_and_fails_fast`（POST 路径/Bearer/JSON body、空值、HTTP 500、50ms 超时、缺环境变量）、`remote_secret_resolution_is_safe_inside_tokio_runtime`（`#[tokio::test]` 内解析成功））；测试均为本地 `MockServer`（127.0.0.1:0 原生 TCP，无新依赖）。Vault dev 实跑：新增 `real_vault_dev_resolves_secret_through_config`（`#[ignore]`）与 `scripts/run_vault_dev_integration.sh`，对真实 Vault v1.18.5 dev server 的 KV v2 `secret/rustpbx` 验证 `resolve_secret` / `resolve_config_secrets` 成功、缺字段报错与错误 token 403 不泄露；`config::secrets::tests` → 9 passed / 1 ignored，脚本 EXIT=0。边界：不链接 AWS/GCP/Azure SDK，真实云 KMS 需部署方提供符合 wire contract 的适配器与凭据。

**静态纪律基线下调与测试卫生（指南第 18 项首轮，零新增依赖）**
- 测试代码统一 `Must` helper（`Result<T, E: Debug>` / `Option<T>` → `match`/`panic!`），替换以下 crate 的 `.unwrap()` / `.expect("...")`：`rustpbx-billing`、`rustpbx-record-common`、`rustpbx-testkit`、`rustpbx-storage`、`rustpbx-telemetry`、`rustpbx-http-util`、`rustpbx-edge`、`rustpbx-models`、`rustpbx-tenant`、`rustpbx-crypto`；非测试路径改显式错误处理：`billing::sign_payload`（HMAC `InvalidLength` 分支 panic 不可达）、`record_common::LegCodecPipeline::decode`（非法重采样率跳过而非 panic）、`storage::upload_file`（缺本地根返回错误）、`models::append_call_trace_batch`（`pop_first`）、`models::sanitize_database_url`（`let-else`，不再 `expect("checked above")`）、`edge::sip::hide_topology_headers`（缺冒号行原样输出）。
- 根 crate：`src/call/runtime/session_registry.rs` 测试 18 处 unwrap/expect 改 `Must`，`node_heartbeat_spawn_scopes_to_live_ids` 与 `session_guard_drop_retries_failed_unregister` 的 200ms 固定 sleep 改为有界轮询（10ms tick，语义等价：等待 ghost 变老 / 等待重试注销落地），并从 `scripts/check_test_sleeps.sh` 的 `TEST_SLEEP_BASELINE` 移除该文件。
- 修复第 3 项引入迁移后的陈旧单测：`crates/rustpbx-models/src/call_record_created_at_index.rs` 原先假设本迁移是最后一个（`Migrator::down(Some(1))` 回滚自己），新增 `cluster_dialog_snapshot` 后回滚成别的迁移；改为 `UpToTargetMigrator`/`LegacyMigrator`（截断到目标迁移的迁移链）并更新 `PREVIOUS_MIGRATION="ai_settings"`，两项迁移回滚测试恢复通过。
- 基线：`python scripts/check_static_discipline.py --write-baseline` 下调为 `unsafe=7 / unwrap=13083 / expect=4999`（原 13280 / 5096，−197 / −97），未放松任何 crate；gates：static OK、`bash scripts/check_test_sleeps.sh` OK、`python regression/scripts/check_assertion_quality.py` OK（findings=0 new=0）。
- 测试：`cargo test --offline -p rustpbx-billing -p rustpbx-record-common -p rustpbx-testkit -p rustpbx-storage -p rustpbx-telemetry -p rustpbx-http-util` 全通过（billing/record-common/storage/telemetry/http-util 各套件 + testkit lib 5 / cli 2）；`-p rustpbx-edge` 33 passed；`-p rustpbx-models` 26 passed + 集成 1 passed + PG 1 ignored；`-p rustpbx-tenant` 7 passed / 1 ignored；`-p rustpbx-crypto` 35 passed + doctest 1；根 crate `--lib call::runtime::session_registry::tests` 13 passed（测试二进制重建 16m09s）。剩余：根 crate 其余文件 unwrap/expect 与 `src/call/app/{ivr_test,queue_test}.rs` 固定 sleep 基线，下一轮继续递减。

**静态纪律基线第二轮（指南第 18 项第二轮，零新增依赖）**
- 根 crate `src/call/app/` 下 5 个测试文件的 `.unwrap()` / `.expect("...")` 全部改用模块内 `Must` helper：`ivr_test.rs`（11 unwrap / 30 expect）、`queue_test.rs`（151 / 136）、`queue_recovery_test.rs`（66 / 0）、`ivr/executor_test.rs`（102 / 97）、`app_test.rs`（10 / 5）；根 crate 基线 `unwrap 5908→5569`、`expect 2203→1935`，总计 `unwrap=13083→12405`、`expect=4999→4463`。
- `MockCallStack` 新增三个 10ms 轮询 helper（`src/call/app/testing.rs`）：`assert_no_cmd_for(window, label)`（静默窗口内出现任何可执行命令即失败）、`drain_cmds_for(window)`（收集观察窗口内的命令，供“不得出现某类命令”断言）、`drain_cmds_until(timeout, label, predicate)`（正期望谓词等待，超时带已见命令列表）。
- `src/call/app/ivr_test.rs`（16 处固定 sleep）：`expect_and_play` 等待 `wire_real_playback` 的模拟播放任务把 `AudioComplete` 入队后再返回（事件通道 FIFO，后续 `dtmf`/`timeout` 必然排在其后），`next_cmd` 超时 500→2000ms；唯一否定断言改用 `assert_no_cmd_for(100ms)`。
- `src/call/app/queue_test.rs`（27 处固定 sleep）：escalation/retention 状态改 `wait_until(2000ms, || registry 条件)`（测试模块内 helper，10ms tick）与 `assert_holds_for(150ms, || 不变式)`；stale ring timeout / stale agent failure / callback 否定断言改 `assert_no_cmd_for` 或 `drain_cmds_for`；正期望命令（ring timeout 的 notify+LegRemove、stale dialog teardown 的 LegRemove、fallback 的 LegAdd）改 `drain_cmds_until`；两处“等 dial settle 再发 timeout”的 sleep 删除（事件循环顺序处理，前一条命令发出后再入队的事件必然在后）。
- `scripts/check_test_sleeps.sh`：`TEST_SLEEP_BASELINE` 移除 `src/call/app/ivr_test.rs` 与 `src/call/app/queue_test.rs`。
- 测试：`CARGO_INCREMENTAL=0 cargo test --offline --lib call::app::` → **421 passed / 0 failed**（测试二进制重建 16m12s；首次编译 `wire_real_playback` 缺返回类型修复后全绿）；`python scripts/check_static_discipline.py --write-baseline` 下调基线 → gate OK（unsafe=7, unwrap=12405, expect=4463）；`bash scripts/check_test_sleeps.sh` OK；`python regression/scripts/check_assertion_quality.py` OK（findings=0 new=0）；`python scripts/check_unused_crates.py` OK。顺带移除 `crates/rustpbx-models/src/tenant_unique_indexes.rs` 未使用的 `DatabaseBackend`/`Statement` 导入。剩余：根 crate 其余文件 unwrap/expect 与 sleep 基线清单（proxy/tests、tests/ 等）继续递减。

**Console 业务表租户化收口（指南第 16 项，租户内唯一 + 认证流同事务审计）**
- 租户内唯一：新增迁移 `crates/rustpbx-models/src/tenant_unique_indexes.rs`（注册在 `tenant_isolation` 之后）：将 `rustpbx_extensions.extension`、`rustpbx_routes.name`、`rustpbx_call_records.call_id` 旧全局唯一索引删除，新增复合唯一索引 `uq_rustpbx_extensions_tenant_extension` / `uq_rustpbx_routes_tenant_name` / `uq_rustpbx_call_records_tenant_call_id` / `uq_rustpbx_departments_tenant_name` / `uq_rustpbx_users_tenant_email` / `uq_rustpbx_users_tenant_username`（均 `(tenant_id, <column>)`）；`user.rs` 基础建表迁移去掉 email/username 的 `string_len_uniq` 内联 UNIQUE（SQLite 新库不再有无法删除的 auto-index），PostgreSQL 上 DROP `rustpbx_users_email_key`/`rustpbx_users_username_key`；`user.rs` 模型去掉 email/username 上误导性的 `#[sea_orm(unique)]`（唯一性改由复合索引表达）。
- 冲突目标与写入：`src/callrecord/database.rs` 的 `persist_owned_episodes`（`on_conflict_do_nothing_on([TenantId, CallId])`）与 `upsert_call_record_models`（`OnConflict::columns([TenantId, CallId])`）改为按租户冲突；`src/callrecord/mod.rs::create_call_record_table` 的 `idx_{table}_call_id` 改为 `(tenant_id, call_id)` 复合唯一，避免日切/自定义 CDR 库仍按全局唯一冲突。行为变化：同一 `call_id` 在不同租户各自落一行（原为跨租户唯一冲突）；同租户仍幂等 upsert。
- 用户查重：`src/console/handlers/setting.rs` 的 `email_exists`/`username_exists` 增加 `tenant_id` 参数并过滤 `TenantId`，租户管理员创建/更新用户时同租户内查重（跨租户可复用同一 email/username）。
- 认证流同事务审计：`src/console/auth.rs` 的 `create_user_in_tenant`（`auth.register`）、`create_federated_user`（`auth.federated_provision`）、`upsert_reset_token`（`auth.password_reset_request`）、`update_password`（`auth.password_change`）、`mark_login`（`auth.login`）、`enable_mfa`/`disable_mfa`（`auth.mfa_enable`/`auth.mfa_disable`）均在数据库事务内写业务行后调用 `tenant::audit_in_tx` 再提交，审计失败回滚业务写；审计详情只含 user id/flag，不含重置 token/密码。
- 测试：`cargo test --offline -p rustpbx-models` → **27 passed** + 集成 `report_migrations_resume_without_losing_rows` 1 passed（+1 PG ignored），含新迁移测试 `tenant_unique_indexes::tests::composite_unique_indexes_allow_same_key_per_tenant`（跨租户同 email/username 插入成功、同租户重复失败、旧全局唯一索引已不存在）；主 crate `cargo test --offline --lib console::` → 197 passed / 1 failed（既有并行共享 `config/trunks/trunks.generated.toml` 文件竞态，单独重跑 `reveal_returns_plaintext_and_never_cache_headers` 1 passed）/ 2 ignored；`--lib console::tenant::tests` → 3 passed（`console_api_isolates_tenant_rows_and_audits_mutations` 增加跨租户同 email/username 创建 CREATED + 同租户重复 400 断言；新增 `self_service_auth_flows_write_audit_rows` 断言 4 条认证审计行与详情无 token）；`--lib callrecord::` → 163 passed / 5 ignored（修复前 20 项因测试表仍全局唯一 `idx_*_call_id` 失败，更新 `create_call_record_table` 后全通过）。
- 边界：SQLite 旧库内联 auto-index 不再重建（未上线，新库为复合唯一；PostgreSQL 已有库由迁移 DROP 旧约束）；平台配置 TOML 文件写入无数据库事务；进程全局注册表仍按平台租户限制/按租户过滤。

**Console 呼叫控制（指南第 15 项：实时通话租户标签与租户级视图，2026-12-27 本机完成）**
- 租户标签：`ActiveProxyCallEntry`（`src/proxy/active_call_registry.rs`）新增 `tenant_id: Option<i64>`（`None`=平台/共享通话），序列化随 meta 下发；`MatchedRoute`（`src/call/cookie.rs`）新增 `tenant_id`，路由匹配器（`src/proxy/routing/matcher.rs`）从 `RouteRule.tenant_id` 写入（DB 路由为 `Some`，config-only 路由为 `None`）；新增 `call::cookie::{hint_tenant_id, context_tenant_id}` 统一解析 cookie/dialplan 扩展。写入路径：SipSession 注册改用 `register_handle_with_tenant`（`session.rs`，租户取自上下文扩展）；RWI originate（`rwi/processor.rs`）取 routed hints/trunk context；入站 REFER 转接（`sip_session/refer.rs`）沿用原会话标签；其余构造点补 `tenant_id: None`。
- Console 过滤：`src/console/handlers/call_control.rs` 移除“非平台租户一律空列表/404”的临时限制，改为 `operator_tenant_scope`（平台租户=`None` 看全部；其他租户=`Some(tenant)` 仅看标签匹配项）过滤列表/详情/指令/userdata，跨租户与未打标通话统一 404（不泄露存在性），平台租户响应 meta 含 `tenant_id`。列表对 peer 结果同样按 `meta.tenant_id` 过滤，详情对 peer 响应校验 `meta.tenant_id`；集群转发新增 `ScopedConsoleCommandOp`/`ScopedUserdataOp`（`src/proxy/cluster_forward.rs`）携带 `tenant_id`，owner 节点 `handler/ami.rs` 的 `cluster/dispatch_command`、`cluster/set_userdata`、`cluster/get_userdata` 经 `tenant_scope_allows` 校验后才执行（不匹配 404）。指令接收审计日志带操作者租户 `tenant_id`。
- 测试：`CARGO_INCREMENTAL=0 cargo test --offline --lib console::handlers::call_control::` → **2 passed / 0 failed**（归属测试 + `active_call_tenant_isolation_scopes_list_show_command_and_userdata`：平台看全部/标签下发、租户 2 只列本租户、跨租户/平台/不存在通话 404、跨租户指令 404 与本租户指令 200、userdata 跨租户 404/本租户 409、无权限 403；两个测试共享 `APP_BUILD_LOCK` 串行 `AppStateBuilder` 避免既有 `trunks.generated.toml` 竞态）；`call::cookie::tests` 1 passed；`proxy::active_call_registry::tests` 12 passed；`cargo check --offline --lib --bins` 与 `--lib --features commerce` 均 EXIT=0；`python scripts/check_static_discipline.py --write-baseline` 下调基线 → gate OK（unsafe=7, unwrap=12397, expect=4463）；`bash scripts/check_test_sleeps.sh` OK；`python regression/scripts/check_assertion_quality.py` OK（findings=0 new=0）；`python scripts/check_unused_crates.py` OK。
- 边界：config-only 路由或无租户归属同步的会话为平台/共享（`tenant_id: None`），仅平台租户可见；集群终端端点沿用内网可信边界，租户拦截依赖转发方传入 `tenant_id`。状态更新于 `docs/remaining-todo-guide_zh.md` §15/总览/最新完成。


**本轮构建与门禁（2026-12-27）**
- 最新（本机 Docker 集成测试矩阵批次）：`scripts/run_redis_matrix.sh` EXIT=0（Redis 7.4.12 与 Valkey 8.1.13 各 9 passed / 0 failed，合计 18 项）；`scripts/run_postgres_integration.sh` EXIT=0（PostgreSQL 17.12：root lib 7 + tenant 1 + models 1 + campaign 1 + cluster-forward 1 = 11 passed / 0 failed，重跑 37.5s）；`scripts/run_vault_dev_integration.sh` EXIT=0（Vault v1.18.5 dev：`real_vault_dev_resolves_secret_through_config` 1 passed）；`CARGO_INCREMENTAL=0 cargo test --offline --lib config::secrets::tests` → 9 passed / 1 ignored / 0 failed；三个脚本 `bash -n` 通过、`trap cleanup EXIT` 清理容器后 `docker ps` 无残留。
- 上一批（实时通话租户标签批次）：`CARGO_INCREMENTAL=0 cargo check --offline --lib --bins` EXIT=0（5m41s）；`--lib --features commerce` EXIT=0（4m22s）；`CARGO_INCREMENTAL=0 cargo test --offline --lib console::handlers::call_control::` → 2 passed / 0 failed（测试二进制重建 13m36s；首次并行两测撞既有 `config/trunks/trunks.generated.toml` 文件竞态，新增 `APP_BUILD_LOCK` 串行后通过）；`call::cookie::tests` 1 passed、`proxy::active_call_registry::tests` 12 passed；`python scripts/check_static_discipline.py --write-baseline` 下调基线（unsafe=7, unwrap=12397, expect=4463）→ gate OK；`bash scripts/check_test_sleeps.sh` OK；`python regression/scripts/check_assertion_quality.py` OK（findings=0 new=0）；`python scripts/check_unused_crates.py` OK。
- 上一批（静态纪律第二轮批次）：`CARGO_INCREMENTAL=0 cargo test --offline --lib call::app::` → 421 passed / 0 failed（测试二进制重建 16m12s；首次 `wire_real_playback` 缺返回类型 `-> tokio::task::JoinHandle<()>` 编译失败，修复后全绿）；`python scripts/check_static_discipline.py --write-baseline` 下调基线（unsafe=7, unwrap=12405, expect=4463，原 13083/4999）→ gate OK；`bash scripts/check_test_sleeps.sh` OK（`src/call/app/ivr_test.rs` 与 `src/call/app/queue_test.rs` 移出基线）；`python regression/scripts/check_assertion_quality.py` OK（findings=0 new=0）；`python scripts/check_unused_crates.py` OK。
- Console 租户化收口批次：`cargo test --offline -p rustpbx-models` → 27 passed + 集成 1 passed（+1 PG ignored，EXIT=0）；主 crate `cargo test --offline --lib console::` → 197 passed / 1 failed（既有 `config/trunks/trunks.generated.toml` 并行共享文件竞态，单测重跑通过）/ 2 ignored；`--lib console::tenant::tests` 3 passed；`--lib callrecord::` 163 passed / 5 ignored（首次 20 项失败因测试建表 helper 仍建全局唯一 `idx_*_call_id`，改为 `(tenant_id, call_id)` 复合唯一后全通过；测试二进制重建 14m27s）；`python scripts/check_static_discipline.py` OK（unsafe=7, unwrap=13083, expect=4999 未变）；`bash scripts/check_test_sleeps.sh` OK；`python regression/scripts/check_assertion_quality.py` OK（findings=0 new=0）。
- 静态纪律首轮批次：`cargo test --offline -p rustpbx-{billing,record-common,testkit,storage,telemetry,http-util}` 全通过（EXIT=0）；`-p rustpbx-edge` 33 passed；`-p rustpbx-models` 26 passed + 集成 1 passed（修复旧迁移回滚测试后）；`-p rustpbx-tenant` 7 passed / 1 ignored；`-p rustpbx-crypto` 35 passed + doctest 1；根 crate `--lib call::runtime::session_registry::tests` 13 passed（测试二进制重建 16m09s，EXIT=0）；`python scripts/check_static_discipline.py --write-baseline` 下调基线 → gate OK（unsafe=7, unwrap=13083, expect=4999，原 13280/5096）；`bash scripts/check_test_sleeps.sh` OK（`src/call/runtime/session_registry.rs` 移出基线）；`python regression/scripts/check_assertion_quality.py` OK（findings=0 new=0）。
- Vault/KMS 密钥提供者批次：`CARGO_INCREMENTAL=0 cargo test --offline --lib config::secrets::tests` → 9 passed / 0 failed（EXIT=0；首次因 `env_with` 借用临时数组在 Rust 2024 报 E0716、二次因 `HashMap<String,String>` 从 `(&str,String)` collect 报 E0277，均修正后全绿；测试二进制重建约 13 分钟）；`python scripts/check_static_discipline.py` OK（unsafe=7, unwrap=13280, expect=5096 未变）；`bash scripts/check_test_sleeps.sh` OK。
- edge SDP 改写批次：`CARGO_INCREMENTAL=0 cargo test --offline -p rustpbx-edge` → 33 passed / 0 failed（EXIT=0，新增 `config::tests::sdp_rewrite_section_parses_and_validates`、`sdp::tests` 8 项、`proxy::tests::sdp_rewrite_switch_controls_forward_payload_and_counts_metrics`；仅首次因既有 `INVITE_PLAIN` fixture `Content-Length: 38` 与真实 body 长度 31 不符（fail-open 未改写）修正 fixture 后全绿）；`python scripts/check_static_discipline.py` OK（unsafe=7, unwrap=13280, expect=5096 未变）；`bash scripts/check_test_sleeps.sh` OK。
- 集群多节点 smoke 批次：`CARGO_INCREMENTAL=0 cargo build --offline --bin rustpbx --features commerce` EXIT=0（11m34s，仅既有 warning）；`scripts/cluster_multinode_smoke.sh --session-backend db --nodes 2` 32/32 PASS（87.95s，EXIT=0）、`--session-backend redis --nodes 2` 32/32 PASS（46.0s，本机 Redis 3.0.504，EXIT=0）、`--session-backend db --nodes 3` 34/34 PASS（82.95s，EXIT=0）；脚本 `python -m py_compile` OK、`bash -n` OK；`python scripts/check_static_discipline.py` OK（unsafe=7, unwrap=13280, expect=5096 未变）；`bash scripts/check_test_sleeps.sh` OK。
- 上一批（C-02 loopback 批次）：`CARGO_INCREMENTAL=0 cargo build --offline --bin rustpbx` EXIT=0（11m24s）；`scripts/campaign_outbound_loopback.sh` 连续两次 EXIT=0（各 16 项断言全 PASS）；`CARGO_INCREMENTAL=0 cargo test --offline --lib outbound::dispatcher::tests` 3 passed、`--lib callrecord::billing_hook::tests` 2 passed（测试二进制重建 16m36s）、`cargo test --offline -p rustpbx-campaign --lib` 49 passed；`python scripts/check_static_discipline.py` OK（unsafe=7, unwrap=13280, expect=5096 未变）；`bash scripts/check_test_sleeps.sh` OK。
- 通话快照批次：`CARGO_INCREMENTAL=0 cargo check --offline --lib --bins` EXIT=0（5m39s，仅既有 warning）；`CARGO_INCREMENTAL=0 cargo check --offline --lib --features commerce` EXIT=0（5m11s，AMI 处理器分支）；`CARGO_INCREMENTAL=0 cargo test --offline -p rustpbx --lib --no-run` EXIT=0（12m46s；首次因测试断言把 `String` 当 `Option` 用了 `as_deref` 编译失败，改为直接比较后通过）；`call::runtime::dialog_snapshot::tests` 9 passed / 1 ignored、`config::tests` 77 passed、真实 Redis 1 passed（均 EXIT=0）。
- 跨节点接管阶段 B/C 批次（2026-12-27）：`CARGO_INCREMENTAL=0 cargo check --offline --lib --bins` EXIT=0（4m10s，仅既有 warning）；`CARGO_INCREMENTAL=0 cargo check --offline --lib --features commerce` EXIT=0（5m09s）；`CARGO_INCREMENTAL=0 cargo test --offline --lib call::runtime::dialog_` → 19 passed / 1 ignored（测试二进制重建 16m24s；首次两项快照测试失败——Uri 把 `transport=udp` 规范为 `transport=UDP`、handover 释放测试的 handle 未设快照缓存——修正后全绿）；`python scripts/check_static_discipline.py` OK（unsafe=7/unwrap=12397/expect=4463 未放宽）、`bash scripts/check_test_sleeps.sh` OK、`python regression/scripts/check_assertion_quality.py` OK（findings=0 new=0）、`python scripts/check_unused_crates.py` OK。
- `CARGO_INCREMENTAL=0 cargo check --offline --lib --bins` EXIT=0（4m52s，仅既有 warning）；`CARGO_INCREMENTAL=0 cargo test --offline -p rustpbx --lib --no-run` EXIT=0（11m29s；Locator 批次后 `cargo check --offline --lib` EXIT=0 4m01s、测试二进制重建 EXIT=0 12m57s，测试二进制 `target/debug/build/rustpbx/837b3753fa6248f7/out/rustpbx-837b3753fa6248f7.exe`；注意：不带 `CARGO_INCREMENTAL=0` 时 LLVM 代码生成内存不足，本机需显式关闭增量编译）。
- `python scripts/check_static_discipline.py` OK（unsafe=7, unwrap=13280, expect=5096 未变）；`bash scripts/check_test_sleeps.sh` OK。

**生产级补强与演练（2026-12-28）**
- 环境：本机 Windows 10 + Git-Bash + Docker Desktop；Linux release 二进制（`--features commerce`，`rustpbx 0.5.2`，Git `abbc835`，构建于 `rustpbx-u24-base:local`）；SIPp 3.8.0 静态二进制（`docker.1ms.run/sipp/sipp:3.8.0`）；测试网络 `rustpbx-it-net`，服务容器 `rustpbx-it-pg`（postgres:17-alpine，PG 17.12）、`rustpbx-it-redis7`（redis:7-alpine，Redis 7.4.12）、`rustpbx-it-valkey`（valkey/valkey:8-alpine，Valkey 8.1.13）。
- Linux 集群矩阵（指南第 4 项扩展，5 组全 PASS）：`scripts/cluster_multinode_smoke.py` 在容器内实跑——`db` 2 节点 32/32（67.18s）、`db` 3 节点 34/34（68.70s）、`redis` 2 节点 32/32（20.29s）、`redis` 3 节点 34/34（23.24s）、Valkey 8 2 节点 32/32（26.32s）；报告 `E:\rustpbx-build\cluster-work\report-{db2,db3,redis2,redis3,valkey2}.json`。脚本修复：`cluster_multinode_smoke.py` 快照断言等待 `media_path=anchored` 且 `dialogs>=1` 的快照行（发布器 tick 可能先写入仅元数据的同行）。
- 外部 SIP 对端互通（指南第 7 项）：新增 `scripts/run_interop_matrix.py/.sh` 与 `docs/interop-matrix_zh.md`；SIPp 3.8.0 mixed UAS(alice)/UAC(bob) 实跑（`media_proxy=all`，PCMU `g711u_5s.pcap` 回放，不同 127/8 地址），观测 `register_success=true`、`invite_bye=true`、`rtp_sent=250`、`rtp_received=250`；`rustpbx-testkit gate --manifest observations.json --json` → `release_ready=true`（8/8 协议向量通过，EXIT=0，无 `--allow-unverified`）；证据 `E:\rustpbx-build\interop-work\run2\{observations.json,report.json,gate.json}`。其余对端（Asterisk/FreeSWITCH/Kamailio/OpenSIPS/baresip）仍为待执行。
- RFC 7501/7502 基线标定（指南第 8 项）：新增 `scripts/run_perf_sipp.py/.sh` 与 `scripts/bench_to_perf_samples.py`；3 轮 × 100 呼叫 @ 50 cps（5s 保持、PCMU 回放）实测每轮 100/100 接通，CPS 50.53/50.53/50.48，setup p50 13/9/9 ms、p99 597/71/41 ms，duration p50 7.519/7.514/7.515 s；实测值与环境写入 `regression/scripts/perf_baseline.json` 的 `calibration`，阈值 `min_cps=50`、`min_answer_rate=0.95`、`max_p50_setup_ms=500`、`max_p99_setup_ms=1500`、`max_p50_duration_secs=610`、`max_p99_duration_secs=660`；报告 `E:\rustpbx-build\perf-work\run2\report.json`（passed=true，44.14s）。
- 备份/恢复演练：新增 `scripts/backup_restore_drill.py/.sh` 与 `docs/backup-restore_zh.md`；PostgreSQL 17.12 上 `pg_dump -Fc`（83261 字节）→ `DROP DATABASE` → `pg_restore --no-owner --exit-on-error` → 冷启动第二个 `rustpbx` 容器，12/12 断言 PASS（表 32/32、迁移 48/48、用户 1/1、分机行一致、恢复后 API 可检索并可继续写入 1002、迁移数稳定；`stamp=20261228-082715`，`E:\rustpbx-build\backup-work\run3\report.json`）。修复演练脚本：启动前需从发布目录拷贝 `templates/`、`locales/`、`static/` 到进程工作目录（否则 Console 登录页 500）。
- TLS 演练（HTTPS/WSS/SIP-TLS）：新增 `scripts/tls_drill.py/.sh` 与 `docs/tls-deployment_zh.md`；生成自签 CA+服务器证书，断言 `check-config`、HTTPS 健康校验、HTTP 监听、未信任链拒绝、Console 登录 Cookie `Secure/HttpOnly/SameSite=Lax`、Console API+CSRF、TLS 上 SIP Digest REGISTER、WSS 上 SIP Digest REGISTER。首跑（旧二进制）8/9 PASS，唯一失败 `https_console_login_secure_cookie`：直连内置 HTTPS 监听时 `is_secure_request()` 依赖 `trust_forward_headers`（默认关）→ Cookie 无 `Secure`。修复：`src/app.rs` 为 HTTPS 监听注入内部头 `x-rustpbx-tls: 1` 并在所有入站请求最外层剥离（防明文伪造），`src/console/handlers/user.rs::is_secure_request` 信任该内部标记；另保留反向代理 `trust_forward_headers` 旧路径。新 Linux release 二进制复跑 **9/9 PASS**（`E:\rustpbx-build\tls-work\run2\report.json`）。
- 跨节点接管演练（指南第 3 项联动）：新增 `scripts/dialog_takeover_drill.py/.sh`（双进程 + SIPp 真实通话，`--mode kill|term`、`--db postgres://...`，断言双腿快照 `confirmed`、节点 B 接管 re-INVITE 重锚定、原通话继续与 BYE）；首跑暴露真实缺陷 `dialog state is not restorable: wait_ack`（探针 `recovery_states=wait_ack,confirmed`）：caller 侧 Dialog 在 ACK 后由 rsipstack 推送 `DialogState::Confirmed`，但会话状态已是 Active，未调用 `update_snapshot_cache()`，快照停留在 `wait_ack`。修复：`src/proxy/proxy_call/sip_session/session.rs` 的 `handle_dialog_state` caller `Confirmed` 分支与 `handle_callee_state` `Confirmed` 分支补 `self.update_snapshot_cache()`，演练脚本 `snapshot_ready()` 收紧为要求全部可恢复腿 `state=="confirmed"`。新 Linux release 二进制复跑 `kill`、`term`、`postgres` 三模式各 **12/12 PASS**（`E:\rustpbx-build\takeover-work\run-fix-{kill,term2,pg}\report.json`）；同时修正演练脚本 term 模式等待窗口 10s→20s（需覆盖 2s drain + `media_runtime.shutdown_timeout(10s)`）。
- 有界 soak 门禁（指南第 19 项）：新增 `scripts/soak_sipp.py/.sh`（真实 `rustpbx` + alice mixed UAS 分批呼叫，`--duration-secs` 默认 900，`/proc/<pid>/status` 采样 VmRSS/Threads 与 fd 数，周期 `/ami/v1/health`，断言批次成功率、预热后 RSS 增长 ≤ `--max-rss-growth-mb`）。首跑暴露三处测试夹具/门禁问题并逐一修正：① `[proxy] max_registrar_expires = 3600` 匹配 `uas_register.xml` 的 `Expires: 3600`（默认 50s + 30s grace 会在 ~80s 后令 alice 定位记录过期）；② 延长注册场景 `pause` 覆盖 900s 窗口（原 120s 后 UAS 退出）；③ warmup 窗口按注释取前 10%（原 `min(10s, 10%)` 把启动爬坡误算成内存增长），并输出 `rss_timeline`。容器本地 ext4 工作目录复跑 **SOAK OK**：900s / 72 批 × 100 呼叫 @20cps，7200/7200 成功、0 失败、健康 0 异常，10% 预热后 RSS +33.68 MiB ≤ 128 MiB（`E:\rustpbx-build\soak-work\run5\report.json`）；72h/168h 长稳仍需专用机器。
- 构建机环境事件（诚实记录）：本轮重建 Linux release 二进制时 Docker 虚拟机磁盘写满，`cargo` 写 `/build/target/...` 报 `Read-only file system (os error 30)`、Docker 引擎元数据只读。已停止 Docker Desktop，将 WSL 数据盘（`docker-desktop-data`，约 13.9GB）迁至 `E:\DockerData\wsl`（经 junction 保留原路径，C: 盘释放约 14GB）。机器重启后 Docker Desktop 恢复；但宿主 9p 挂载在密集文件 I/O 下单文件打开延迟十几秒，遂将源码/工具链/构建缓存打包进容器本地 ext4 完成 release 重建（EXIT=0，41m07s），缓存镜像提交为 `rustpbx-u24-buildcache:local`，随后完成上述 TLS 与接管演练复跑。
- 文档：新增 `docs/backup-restore_zh.md`、`docs/tls-deployment_zh.md`、`docs/interop-matrix_zh.md`；更新 `docs/remaining-todo-guide_zh.md`（头部/总览/§3/§4/§7/§8/§19/§20/附录 A）、`docs/cluster-multi-node_zh.md`、`docs/testing_zh.md`、`docs/production-secrets-and-rotation_zh.md` §6；`.gitignore` 增加新脚本 `.sh` 白名单。
- 最终二进制精确认证（2026-12-28）：`rustpbx 0.5.2-abbc835-dirty-commerce` 直接复跑 TLS `9/9 PASS`（`E:\rustpbx-build\tls-work\run3\report.json`）、接管 `kill`/`term`/`postgres` 各 `12/12 PASS`（`E:\rustpbx-build\takeover-work\final-{kill,term,pg}\report.json`）、900s soak `7200/7200` / 0 健康异常 / RSS +41.16 MiB / fd 峰值 1236（`E:\rustpbx-build\soak-work\final\report.json`）；发布包 `D:\rustpbx\dist\rustpbx-ubuntu24-x86_64.tar.gz`（59M / 117 项）剔除 `trunks.generated.toml` 与 169 个 `.bak` 后经 `E:/rustpbx-build/verify/run_verify.sh` 全项自检通过（详见 `docs/production-readiness_zh.md`）。
- 后续本地补强（2026-12-28，代码已落地并通过 `cargo check --offline --lib --bins --features commerce`，宿主 `CARGO_BUILD_JOBS=1` 单线程编译避开 LLVM OOM 后单元测试通过：`tls_reloader::tests` 3 passed、`call::siprec::tests` 14 passed / 1 ignored、`retention::tests` 4 passed、`config::tests::tests::test_cluster_config_toml_roundtrip` 1 passed、`call::runtime::dialog_*` 19 passed / 1 ignored、静态纪律编辑涉及模块 7 passed；实机演练待 Docker 恢复）：① TLS 证书热加载：`src/tls_reloader.rs` 新增 `reload_configured_certificates` 与 `resolve_cert_paths`，`src/builder/mod.rs` 接收 SIGHUP 同时重载 HTTPS/SIP-TLS，新增 `scripts/tls_reload_drill.py`，`scripts/tls_drill.py` 支持 `--host`；② SIPREC 生命周期：`crates/rustpbx-media/src/media_recorder.rs` 增加非阻塞 `RtpTapPacket` tap，`src/call/siprec.rs` 增加 SRS SDP 应答解析/RFC 3550 RTP 中继/`SiprecRuntime`，`session_recording.rs` + `session.rs` 通话应答后发起、清理时 BYE；③ Trunk 归属租约演练 `scripts/trunk_lease_drill.py`；④ `.github/workflows/ci.yml` 新增 `workflow_dispatch` 手动 job `drill-tls`/`drill-takeover-and-lease`/`drill-soak`/`drill-interop`；⑤ 静态纪律收敛一轮（−20：当前 `unsafe=7/unwrap=12379/expect=4459`）；实机 TLS 热重载演练 `scripts/tls_reload_drill.py --host` 在最新 Linux 二进制上 **11/11 PASS**（`E:\rustpbx-build\tls-reload-work\report.json`），验证 SIGHUP 原地重载 HTTPS/SIP-TLS 证书且 PID 不变；复查中发现并修复 SIGHUP 一次性 arm 会跳出主循环的问题，以及 `TrunkRegistrar::stop_registration` 在重启注册时冲掉租约归属/epoch 印记的问题；修复后的 Linux 二进制复跑 `scripts/trunk_lease_drill.py` **12/12 PASS**（`E:\rustpbx-build\trunk-lease-work\report.json`，单归属/仅 owner 注册/DB 租约/epoch 1→2→3/kill 与 SIGTERM 交接/旧 owner 重启不抢租约），同一二进制复跑 TLS 热重载演练亦 11/11 PASS。

## 9. 附录：不采纳/仅参考清单与理由

以下项目不进入主选型表、不产生直接交付物；只作设计/功能清单/测试口径参考，不复制源码。不选理由与许可证无关（Pion/LiveKit/Pipecat/str0m/MediaSoup 等已确认宽松许可证），主要是语言、边界、运维一致性或边际价值。

| 项目/组件 | 许可证（SPDX，已确认者标注） | 不采纳/仅参考理由 | 可借鉴点（如有） |
|---|---|---|---|
| Pion | MIT | Go WebRTC 栈，不混语言；现有 rustrtc 已覆盖 | ICE/DTLS/SRTP 状态机与测试场景 |
| LiveKit | Apache-2.0 | 房间/SFU/agents 体系与现有信令媒体内核重叠，不替换 | 实时语音 agent 管线、打断 |
| Pipecat | BSD-2-Clause | Python 语音 agent 框架，不并入 Rust 生产链路 | 流式 STT/LLM/TTS 管线与 turn detection 语义 |
| Janus / MediaSoup / RTPEngine | GPL/MPL 等（仅参考，不复制） | 媒体网关/SFU/中继完整实现，不部署为新核心；SDP 改写非 `rustpbx-edge` 目标 | 媒体网关/SDP 改写/长连接对照模型 |
| str0m / libwebrtc | MIT OR Apache-2.0 / BSD-3-Clause | 不替换 rustrtc；浏览器/互通测试对照即可 | 互通测试与状态机设计 |
| diago | MPL-2.0 | MPL 文件级 copyleft，只学设计不复制；Go 生态 | dialog/media 分离、RTP/RTCP 统计、DTMF |
| Gobelisk | MIT | 社区沉淀薄（讨论时约 39 commits/22 stars），不作内核候选 | PBX 功能/API 清单核对 |
| OpenRings / orswitch | AGPL-3.0（另有商业许可） | AGPL 不未经授权并入；公开资料有限 | 功能清单/产品形态核对 |
| Routr / GOPBX | 未核验（不纳入选型） | 控制面/编排项目，不是 SIP/RTP 内核 | 配置下发/编排 API 形态 |
| Kazoo / eSIP / YXA / NkSIP | 未核验（不纳入选型） | 历史/停更迹象、Erlang 控制面，不作可替代内核 | 历史架构与运维经验 |
| sipgo | BSD-2-Clause | Go 纯 SIP 栈，不混语言 | 事务/对话分层对照 |
| Kamailio / OpenSIPS | GPLv2+（仅行为/部署参考，不复制） | 非嵌入式 Rust 内核；作为外部 SIP 对端/过渡参照 | 路由/限频/NAT/长连接对照；rtpengine 过渡 SDP 改写 |
| FreePBX / FusionPBX / 3CX / Vodia / Wazo / XiVO / Issabel | 混合（GPL/MPL/商业） | 完整 PBX 管理产品，只提供功能/UX 盘点 | Console 产品化差距清单 |
| Jambonz / Drachtio / Asterisk ARI | 混合（不纳入选型） | 不另起控制面，沿用 RustPBX RWI/Webhook | Webhook/WebSocket 语音应用控制语义 |
| Google CCAI / 阿里云语音 / 腾讯云语音 | 商业云 | 商业产品，无独立交付；按需作为 provider 接入 | 会话 AI/摘要/ASR/TTS 产品语义 |
| VICIDIAL / A-Dial | 开源/商业混合 | 外呼功能矩阵参考，不并入代码 | 预测拨号/名单/DNC/时区窗口/AMD 语义 |
| Asterisk `AMD()` | 参考 `Asterisk` 行为语义（不复制代码） | 已在 §2.4 语义参考落地为 campaign AMD/RWI | AMD 状态机与 `voicemail_drop` 语义 |

## 10. 附录：本地开发与测试说明（非永久验收标准）

当前 Windows 开发机资源约束（D 盘紧张、共享 target 目录、单并发避免栈溢出）仅适用于本机开发，不写入 CI 或永久验收标准。CI 使用 §5 的权威命令。

```bash
export CARGO_TARGET_DIR=F:/rustpbx_target
export CARGO_BUILD_JOBS=1
unset RUST_MIN_STACK
export RUSTPBX_TEST_POSTGRES_URL='postgres://postgres:123456@127.0.0.1:5433/rustpbx_test'
cargo +stable test --offline -p rustpbx-tenant -p rustpbx-authz -p rustpbx-campaign \
  -p rustpbx-testkit -p rustpbx-edge -- --include-ignored
cargo +stable check --offline -p rustpbx
```

PostgreSQL 集成用例（`#[ignore]`）需要 `RUSTPBX_TEST_POSTGRES_URL` 指向可清空测试库；SQLite 内存库用例默认运行。`.sqlite3`/`.pcap` 等二进制运行产物不入 git。
