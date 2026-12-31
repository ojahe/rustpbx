# RustPBX 增强发行版 1.0.0 · 超详细实战教程

> 依据本机 `D:\rustpbx` 增强发行版 v1.0.0（fork 基点：RustPBX v0.5.2，MIT，`Copyright (c) 2025 Restsend`）的实际源码、配置与文档逐项核对编写；再创作归属与商标边界见 [NOTICE](../NOTICE)，版本沿革见 [CHANGELOG](../CHANGELOG.md)。覆盖：是什么、架构与信令、功能全景、与 FreeSWITCH/Asterisk 对比、建分机与内线通话、SIP Trunk 呼外线、HTTP Router/RWI/AMI 编程接口、AI 自动外呼与话术/流程、呼叫中心、配置逐段详解、打包发布、运维监控与安全排障。
> 所有默认端口与口令以仓库实际 `config.toml` 为准；社区版与商业 addon 边界明确标注，不把商业插件功能写成社区版自带。
> 在线实测实例：<http://101.35.214.198:18080/console/>（登录页见下图；该实例已收紧 AMI 只允许本机访问，从外部访问 `/ami/v1/health` 会返回 `Access denied`，属预期安全行为）。

![在线实例登录页](../docs/screenshots/live-login.png)

---

## 目录

- [0. 一页速查、在线实例与学习路线](#0-一页速查在线实例与学习路线)
- [1. 是什么：定位、架构与呼叫信令](#1-是什么定位架构与呼叫信令)
- [2. 功能全景（逐项展开）](#2-功能全景逐项展开)
- [3. 与 FreeSWITCH / Asterisk 的深度对比与选型](#3-与-freeswitch--asterisk-的深度对比与选型)
- [4. 快速开始：启动、登录与网页电话](#4-快速开始启动登录与网页电话)
- [5. 普通使用：建分机、内线通话、呼外线与编程接口](#5-普通使用建分机内线通话呼外线与编程接口)
- [6. AI 自动打电话：配置、话术、流程与 Campaign 任务](#6-ai-自动打电话配置话术流程与-campaign-任务)
- [7. 呼叫中心功能：社区版队列与商业版 CC](#7-呼叫中心功能社区版队列与商业版-cc)
- [8. 配置逐段详解](#8-配置逐段详解)
- [9. 打包、发布与生产部署](#9-打包发布与生产部署)
- [10. 运维、监控、安全与排障](#10-运维监控安全与排障)
- [11. 术语表与仓库延伸阅读索引](#11-术语表与仓库延伸阅读索引)

---

## 0. 一页速查、在线实例与学习路线

### 0.1 本机默认环境（`D:\rustpbx\config.toml` 实际值）

| 项目 | 实际值 | 说明 |
|---|---|---|
| 主程序 | `D:\rustpbx\target\release\rustpbx.exe` | 已构建；SIP PBX 主服务 |
| 独立抓包程序 | `D:\rustpbx\target\release\sipflow.exe` | `[sipflow] type="local"` 时**不需要启动** |
| 配置文件 | `D:\rustpbx\config.toml` | 不传 `--conf` 时按「当前目录 → exe 目录及上级目录」查找 |
| 数据库 | `sqlite://rustpbx.sqlite3` | 相对工作目录，启动时自动建表迁移 |
| HTTP 控制台 / API | `http://127.0.0.1:18080/console/login` | `http_addr = "0.0.0.0:18080"` |
| 控制台管理员 | `admin` / `admin123456` | 首次启动按 `bootstrap_admin_*` 创建；已存在则不覆盖 |
| SIP 注册端口 | `127.0.0.1:15060` UDP | `[proxy] udp_port = 15060` |
| 内置测试分机 | `bob` / `123456`、`alice` / `123456` | `memory` 后端 |
| 内置网页电话 | `http://127.0.0.1:18080/static/phone.html` | WS `ws://127.0.0.1:18080/ws` |
| RTP / WebRTC 端口 | `20000-20100` / `20101-20200` UDP | 收窄范围方便防火墙放行 |
| 健康检查 | `http://127.0.0.1:18080/ami/v1/health` | AMI 白名单 `[ami] allows = ["127.0.0.1", "::1"]` |
| 录音与抓包 | `[recording] enabled=true, auto_start=true, type="local"`；`[sipflow] type="local", root="./config/sipflow"` | 录音文件默认在 `./config/recorders` |

> **口径提醒 1**：仓库 README 与 `config.toml.example` 中的通用示例使用 HTTP `8080`、SIP `5060`；本教程一律以当前实际 `config.toml`（HTTP `18080`、SIP `15060`、管理员 `admin / admin123456`、测试分机 `bob / alice / 123456`）为准。若你的实例是从其他配置启动，请以该实例的 `config.toml` 为准。**对外使用前必须改掉全部默认弱口令。**
>
> **口径提醒 2**：`docs/screenshots/*.png` 与 `docs/tab_*.png` 是仓库自带的真实控制台截图，部分来自历史版本（如 `metrics.png` 显示 `0.3.21-commerce`）；用于说明界面布局与功能位置，字段细节以 v1.0.0 源码与当前页面为准。`live-login.png` 是本次对在线实例 <http://101.35.214.198:18080/console/> 的实测截图。

### 0.2 截图索引（点击即可对照界面）

| 截图 | 对应操作环节 |
|---|---|
| [在线实例登录页](../docs/screenshots/live-login.png) | 控制台登录、语言切换、忘记密码、注册已禁用 |
| [分机编辑页](../docs/screenshots/extensions.png) | 分机 Profile / 部门权限 / 呼叫转移 / 注册状态 |
| [路由编辑页](../docs/screenshots/route-editor.png) | Match 正则、Rewrite、Trunks & delivery、Regex helper 测试器 |
| [诊断 Web Dialer](../docs/screenshots/web-dailer.png) | WebSocket 注册、SIP 请求/响应抓包、快速拨号测试 |
| [通话详情 SIP Flow](../docs/screenshots/call-detail-sipflow.png) | 信令梯形图、RTP 流统计、407 质询与 180 Ringing |
| [指标页](../docs/screenshots/metrics.png) | Prometheus 端点、活跃通话、注册统计 |
| [通话记录列表](../docs/screenshots/call-logs.png) | CDR 列表与筛选 |
| [设置页](../docs/screenshots/settings.png) | 平台/代理/存储配置 |
| [通话详情转写](../docs/screenshots/call-detail-transcript.png) | 实时转写与 Trace |
| [中继标签页](../docs/tab_trunk.png) / [中继热力图](../docs/tab_trunk_heat.png) | Trunk 管理与负载 |
| [路由标签页](../docs/tab_route.png) | 路由表 |
| [定位器/在线分机](../docs/tab_locator.png) | 注册绑定与设备在线状态 |
| [呼叫中心报表](../docs/tab_cc.png) / [坐席组](../docs/tab_cc_groups.png) / [热力图](../docs/tab_cc_heat.png) / [坐席页](../docs/tab_call.png) / [语音信箱](../docs/tab_voicemail.png) | 商业 CC 界面示意（商业版能力） |

### 0.3 发行版与许可证口径

| 版本 | 来源 | 包含 |
|---|---|---|
| 社区版（本仓库） | MIT，`ghcr.io/restsend/rustpbx:latest` | PBX 核心 + ACME / Archive / Transcript / Queue / Observability 社区 addon |
| Commerce | `docker.cnb.cool/miuda.ai/rustpbx:commerce` | + 授权平台、品牌化外发邮件 |
| Wholesale | `docker.cnb.cool/miuda.ai/rustpbx:wholesale` | + 语音批发（费率、计费、中继交易） |
| Contact Center | `docker.cnb.cool/miuda.ai/rustpbx:cc` | + 坐席、技能组、ACD、话务看板 |

**商业 addon 源码不在本仓库树内**（见 `src/addons/README.md`）；社区仓库通过 `Addon` trait 与 `commerce` feature 预留装配点。商业版默认试用模式，需 `[licenses]` 激活。

### 0.4 三条学习路线

| 目标 | 按章节顺序 | 预计产出 |
|---|---|---|
| **A. 先跑通内部通话** | 4 → 5.1 → 5.2 → 5.3 | 两个分机互通，能看到 CDR、录音与 SIP 时序图 |
| **B. 接一条外线** | 5.4 → 5.5 → 8.2 | 分机拨手机号出局，呼入路由到分机/队列 |
| **C. 做 AI 外呼/呼叫中心** | 5.4 → 6 → 7 → 10 | 话术+流程+名单+任务自动外呼，或 IVR+ACD 呼入中心 |

---

## 1. 是什么：定位、架构与呼叫信令

RustPBX 是用 Rust 编写的**软件定义 PBX（Software-Defined PBX）**：一个可自托管的 SIP 服务器 + 媒体引擎 + 可编程控制面。官网 <https://miuda.ai>，源码 <https://github.com/restsend/rustpbx>，中文镜像 <https://atomgit.com/restsend/rustpbx>。

**与传统 PBX 的根本区别**：所有呼叫控制都外置到 HTTP / WebSocket / Webhook。路由决策、媒体控制、AI 对话、外呼策略可以用任意语言编写，不需要写 C 模块、不需要重新编译核心。

### 1.1 架构分层

```
                       ┌──────────────────────────────────────────┐
   SIP 软电话 / 话机 ───▶ │ SIP 信令面 (rsipstack)  UDP/TCP/TLS/WS    │
   运营商 SIP Trunk  ◀── │ ACL → Auth → NAT → Registrar → Routing   │
                       │ B2BUA / 媒体面 (rustrtc + audio-codec)    │
                       │ 桥接 · 转码 · 录音 · DTMF · 混音 · SRTP    │
                       └───────────────────┬──────────────────────┘
                                           │
        ┌──────────────────────────────────┼───────────────────────────────┐
        │              可编程控制面（HTTP / WebSocket）                     │
        │  HTTP Router  │  RWI /rwi/v1  │  AMI /ami/v1  │  Outbound SSE     │
        │  Console /api │  /campaign/v1 │  sipflow      │  /metrics         │
        └──────────────────────────────────┼───────────────────────────────┘
                                           │
        ┌──────────────────────────────────┴───────────────────────────────┐
        │ 存储与扩展：SQLite / PostgreSQL / MySQL · Redis-Valkey(会话注册)   │
        │ 本地 / S3 / HTTP 存储 · AI Provider 目录 · 社区/商业 Addon          │
        └──────────────────────────────────────────────────────────────────┘
```

**B2BUA 的含义**：RustPBX 不是简单转发 SIP 包的 Proxy，它会「终结」主叫腿（A-leg）并「重新发起」被叫腿（B-leg），因此能独立控制两边的编解码、媒体是否经 PBX 代理、录音、鉴权、改写、早媒体、挂断原因与 CDR。这也是「接通但没声音」通常出自 SDP 地址/媒体代理配置，而不是信令不通的原因。

### 1.2 一次典型通话的 SIP 消息时序

以 `bob(127.0.0.1:59065) → 1001` 为例，对照 [通话详情 SIP Flow](../docs/screenshots/call-detail-sipflow.png) 可以逐条看懂：

```
bob                          RustPBX (B2BUA)                      1001 / Trunk
 │  REGISTER (Contact, Digest)     │                                   │
 │ ──────────────────────────────▶ │ 查 user_backends → Locator 写绑定  │
 │ ◀────────────── 200 OK ──────── │                                   │
 │                                 │                                   │
 │  INVITE (SDP offer)             │                                   │
 │ ──────────────────────────────▶ │ ① ACL ② Auth ③ 路由评估           │
 │ ◀── 407 Proxy Authentication ─ │（或 401 Unauthorized）            │
 │  ACK                            │                                   │
 │  INVITE + Proxy-Authorization   │                                   │
 │ ──────────────────────────────▶ │                                   │
 │ ◀──────────── 100 Trying ────── │ ── INVITE (新 Call-ID/新腿) ───▶ │
 │                                 │ ◀── 100 Trying ───────────────── │
 │ ◀──────────── 180 Ringing ───── │ ◀── 180 Ringing ──────────────── │
 │       （若 183 + SDP = 早期媒体，可开始回铃音/振铃段录音）            │
 │ ◀──────────── 200 OK (SDP) ──── │ ◀── 200 OK (SDP answer) ──────── │
 │  ACK ─────────────────────────▶ │ ── ACK ─────────────────────────▶ │
 │ ◀═══════════════ 双向 RTP / SRTP（直连或经 PBX 代理）═════════════▶│
 │  BYE ─────────────────────────▶ │ ── BYE ─────────────────────────▶ │
 │ ◀──────────── 200 OK ────────── │ ◀── 200 OK ───────────────────── │
 │                                 │ 生成 CDR、结束录音、推送 Webhook   │
```

排障时最有用的三个观察点：
1. **407/401 之后是否带上 Authorization 重发 INVITE** → 鉴权失败看密码/realm/后端；
2. **谁先发 183 带 SDP** → 决定是否安装早媒体录音器与回铃音透传；
3. **200 OK 的 SDP `c=` 行 IP 是否可达** → 决定「接通无声」。

### 1.3 代码结构（Cargo.toml workspace：根 crate + 14 个子 crate）

| 模块 | 职责 |
|---|---|
| `src/proxy/` | SIP 代理核心：传输、ACL、鉴权、注册、定位器、路由、NAT、Trunk、集群同步 |
| `src/call/` | 通话运行时、会话注册表、会议、IVR/应用、STIR/SHAKEN、SIPREC、限流 |
| `crates/rustpbx-media` | 与 SIP 解耦的媒体引擎：桥接、播放、录音、DTMF、MCU 混音、转码、质量统计 |
| `src/rwi/` | Real-time WebSocket Interface：通话内实时控制与事件推送 |
| `src/outbound/` | 外呼 API（`POST /ami/v1/outbound/dial`）、SSE 事件流、回调 |
| `crates/rustpbx-campaign` | 外呼活动控制面：租户/token、话术与流程版本、DNC、pacing、AMD、质检、MCP |
| `src/console/`、`src/api/` | Web 管理台与 REST API |
| `src/addons/` | Addon trait 与社区 addon（ACME、Archive、Transcript、Queue、Observability） |
| `src/ai.rs`、`src/tts/` | 服务端 AI Provider 目录与 TTS 集成 |
| `crates/rustpbx-*` | models / storage / crypto / sipflow / tenant / authz / billing / edge / telemetry / testkit |

**关键组件版本**：`rsipstack 0.8.13`（SIP 栈）、`rustrtc 0.6.16`（RTP/WebRTC）、`audio-codec 0.4.14`、`axum 0.8.9`、`tokio 1.53`、`sea-orm 2` + `sqlx 0.9`。Rust 2024 edition。

---

## 2. 功能全景（逐项展开）

### 2.1 SIP 与媒体

| 能力 | 具体说明 | 相关配置 |
|---|---|---|
| 传输 | UDP / TCP / TLS / WebSocket / WebRTC；SIP 100rel/PRACK | `[proxy]`、`[proxy.tls]` |
| 加密 | TLS / SRTP（SDES、DTLS-SRTP），ACME 自动证书 | `[acme]`、`[proxy.tls]` |
| 媒体 | RTP/RTCP 中继、直通、转码（PCMU/PCMA/G.722/Opus 等）、混音会议、录音、DTMF、回铃音与保持音乐 | `[proxy] media_proxy`、`[recording]` |
| NAT 穿越 | `external_ip`/`sip_external_ip`、`media_proxy="auto"`、`ice_servers_path="/iceservers"` | 顶层与 `[proxy]`、`[[network_profile]]` |
| 合规 | STIR/SHAKEN（ES256 PASSporT 签发/验签）、SIPREC（RFC 7865/7866）、字段级加密 | `[stir_shaken]`、`[siprec]`、`[field_cipher]` |

> **编解码关键约束**：中继上的 `codec = ["pcma","pcmu"]` 表示允许的编码；PBX 默认不做 G.729 等商业编码转码。与运营商协商时必须确认双方编码一致，否则会出现「振铃后无声」或 488 Not Acceptable Here。

### 2.2 路由与控制

| 接口 | 用途 | 典型场景 |
|---|---|---|
| **HTTP Router** | 每个入站 INVITE POST 到业务 webhook，返回 `forward`/`reject`/`abort`/`spam`/`not_handled` | CRM 按主叫查客户、按时段路由、防骚扰 |
| **RWI**（`/rwi/v1` WebSocket） | `call.originate`、`answer`、`hangup`、`bridge`、`transfer`、`play`、`record.start`、队列/ACD、监听/耳语/强插、会议 | 呼叫中心坐席、AI 机器人、点击拨号 |
| **AMI**（`/ami/v1/*`） | `/health`、`/dialogs`、`/hangup/{id}`、`/reload/*`、`/sipflow/*`、`/outbound/dial`、`/shutdown` | 运维与外呼触发 |
| **静态路由** `[[proxy.routes]]` | 正则匹配 `to.user`/`from.user`/SIP 头，支持 `forward`/`reject`/`queue`/`app`、`rewrite`、优先级、`rr`/`sequential`/`parallel`、忙时等待 camp-on | 大部分固定拨号计划 |
| **IVR** | 树模式（拖拽菜单）+ 步模式（外部 HTTP Provider + ActionNode JSON），带 Trace 调试 | 语音导航、按键查询余额 |
| **控制台 REST API** `/api/*` | 分机/中继/路由/CDR CRUD、活动通话控制、用户数据 | 后台管理系统对接 |

### 2.3 AI 原生与外呼（Campaign）

- **AI 作为原生通话参与方**：`[[realtime]]` 预设通过 WebSocket 接入 OpenAI Realtime（`protocol="openai"`）或自托管 PCM16 服务（`protocol="pcm"`），支持 listen / speak / barge-in / transfer；凭据只放在服务端配置与 WS 升级头，**不进 `app_params`、URL、日志或 CDR**。
- **AI Provider 目录**：`[ai]` 配置 LLM（`openai_compatible`/`anthropic`/`local_gpu`）、STT（`openai_compatible`/`local_whisper`）、TTS（`http`），租户在控制台选择命名 provider/model/voice。
- **Campaign 控制面**（`/campaign/v1`）：租户与 hash token、scope 鉴权与审计、话术与流程版本化/fork/回滚、平台模板、MCP（10 个工具）。
- **合规与调度**：DNC 黑名单、呼叫时段/时区、CPS 节流、跨活动频控冷却、预测式 pacing 与弃呼率守卫、AMD 真人/答录机识别、录音同意告知、留存清理、按号/按时间段删除与合规导出。
- **分析与质检**：通话后摘要/意图标签/0-100 质检分（离线启发式或服务端 LLM）、A/B 话术分桶、时序指标、告警。

### 2.4 录音、抓包与可观测

- **录音**：`[recording]` 支持 `local` / `http` / `s3` / `sipflow`；`auto_start_at = "media"`（默认，含早媒体）或 `"answer"`；`discard_unanswered = true` 丢弃未接通录音；`record.start` 支持分段与 `mixed`（单声道混音）/ `separate_legs`（立体声双声道）。
- **CDR**：落库 + `[callrecord]` HTTP Webhook（`multipart/form-data`，字段 `calllog.json`），`max_concurrent` 默认 64。
- **SipFlow**：统一 SIP + RTP 抓包，支持 `local` 与独立 `sipflow.exe` 的 `remote` 模式，可导出 pcap / 信令梯形图 / WAV。
- **监控**：Prometheus `/metrics`、OpenTelemetry、Grafana 面板（`docs/grafana/rustpbx-overview.json`）、CDR 质量指标与简化 MOS。

### 2.5 性能口径（仓库实测与外推，勿混淆）

- 仓库内置基准实测：**最高 800 路并发通话、0% 丢包**；纯信令扩展近似线性。
- **5,000 路并发是从该数据外推**，不是实测结果：带 RTP 中继约需 9.6 核，纯信令约 2.6 核；官方 CC 介绍页「5000+ / ~3.8 核」为产品宣传口径。
- 端口规划经验：默认 `12000–42000` 约 30,000 个端口，**每路并发通话按约 2 个 RTP 端口**估算；生产按真实话务模型做并发、CPS 与长稳（soak）压测。

---

## 3. 与 FreeSWITCH / Asterisk 的深度对比与选型

### 3.1 核心对比

| 维度 | RustPBX 增强发行版 1.0.0（上游基线 0.5.2） | FreeSWITCH | Asterisk |
|---|---|---|---|
| 语言 / 安全 | Rust，编译期内存安全，无 GC 停顿 | C（部分 C++），需人工管理内存 | C，需人工管理内存 |
| 许可 | 社区 MIT；商业 addon 另售 | MPL 1.1（核心）；G.729A、AMD 等为商业模块 | GPLv2 |
| 架构 | 单进程多线程（Tokio），B2BUA + 媒体引擎 | 多线程 C 核心 + `.so` 模块（`libfreeswitch` 可嵌入） | 多线程 C 核心 + 动态模块 |
| 扩展方式 | HTTP Webhook / RWI WebSocket / Addon trait / Rust 重编 | C 模块、Dialplan XML、ESL（Event Socket）、Lua/JS/Python | Dialplan、AGI/AMI、C 模块 |
| 控制面 | 内置 Console + REST + WebSocket + Campaign + MCP，开箱即用 | 需自建或搭配 FusionPBX；ESL 需自行开发业务层 | 需自建或搭配 FreePBX |
| AI 原生 | `[[realtime]]` 预设 + Campaign 话术/流程/质检/AMD 一体化 | 需通过 ESL / mod_audio_fork 等自行对接 | 需通过 ARI/AGI 自行对接 |
| WebRTC | 内建 WS 信令 + `/static/phone.html` + ICE/TURN 端点 | 支持（需配置 verto / WebRTC 模块） | 支持（需配置 PJSIP/WebRTC） |
| 协议与硬件 | 以 SIP 为核心；无 TDM/PRI 硬件直连 | SIP、SCCP、H.323、TDM/FreeTDM、传真 T.38、视频会议 | SIP、IAX2、TDM/DAHDI、传真、视频 |
| 集群与升级 | 共享 DB/Redis 会话注册表、滚动交接（sub-second 端口移交）、ACD 感知摘除 | 需外部 DB/负载均衡与自研高可用方案 | 需外部方案 |
| 部署与运维 | 单二进制 + 资源目录 / Docker / systemd，自带 HTTPS/ACME、备份演练 | 模块与配置体系庞大，运维门槛高 | 配置体系庞大，运维门槛高 |
| 生态成熟度 | 年轻（0.5.x），社区与第三方模块少 | 2006 年至今，20 年生态，大量运营商与云厂商在用 | 1999 年至今，最大 PBX 社区与教程库 |
| 性能参考 | 800 并发 0% 丢包实测；5000 为外推 | 标准 PC 上数千并发；2011 年 ClueCon 演示过 1000 CPS / 3 万并发（非日常基线） | 取决于调优与硬件 |

### 3.2 开发体验对比：同一条「来电查 CRM 再决定路由」

**FreeSWITCH（ESL，Python 示意）**：
```python
# 需要常驻 ESL 客户端、解析 Event 头、手动 execute 命令
conn = ESLconnection("127.0.0.1", "8021", "ClueCon")
ev = conn.waitForEvent(10)
if ev and ev.getHeader("Event-Name") == "CHANNEL_PARK":
    customer = crm.lookup(ev.getHeader("Caller-Caller-ID-Number"))
    conn.api(f"uuid_transfer {ev.getHeader('Unique-ID')} bridge:sofia/gateway/{customer.trunk}/...")
```

**RustPBX（HTTP Router，无状态 Webhook）**：
```json
// POST https://your-api.com/pbx/route 的响应，直接返回决策
{
  "action": "forward",
  "targets": [{"trunk": "operator", "callee": "8613800138000"}],
  "headers": {"X-CRM-Ticket": "T-8812"},
  "record": true,
  "timeout": 30
}
```
差别不只是语法：RustPBX 把「鉴权 → 路由 → 中继选择 → 媒体策略 → 重试 → CDR」收进一次声明式响应，业务服务保持无状态、可水平扩容；FreeSWITCH 的 ESL 是长连接事件循环，需要自己维护连接、通话状态与异常恢复。

### 3.3 选型结论

**RustPBX 的强项**：PBX + 管理台 + 外呼中心 + AI 语音坐席 + 合规控制做成开箱即用的现代化单二进制；控制面完全 HTTP/WebSocket 化，二次开发不碰 C 模块；内存安全、滚动升级、字段级加密、Tenant/token 隔离面向现代 SaaS 场景。

**FreeSWITCH 的强项**：20 年验证的电信级稳定性、极广的协议与硬件覆盖（TDM/PRI/H.323/SCCP/T.38/视频）、海量第三方模块与成熟社区、大规模运营商部署案例。

| 场景 | 推荐 |
|---|---|
| 新建 AI 外呼 / 智能客服 / SaaS 多租户通信平台，业务用 Web 技术栈快速迭代 | **RustPBX** |
| 需要 PRI/E1、TDM 网关、H.323、老系统互通、现成 FusionPBX 生态 | **FreeSWITCH** |
| 已有大量 Asterisk dialplan / FreePBX 运维积累 | 继续 **Asterisk/FreeSWITCH** |
| 关键生产上线前 | 无论选谁，都必须按自身话务模型做并发、CPS、长稳（soak）与互通压测 |

---

## 4. 快速开始：启动、登录与网页电话

### 4.1 校验配置并启动

```powershell
cd D:\rustpbx
.\target\release\rustpbx.exe --conf .\config.toml check-config
.\target\release\rustpbx.exe --conf .\config.toml
```

`check-config` 会校验配置、检查所需端口是否可用，成功输出 `Configuration is valid; all required sockets are available.`，并顺带打印生产配置告警（弱口令/占位符密钥等，格式 `warning - 字段: 说明`），**不启动服务**。不传 `--conf` 时会自动查找 `config.toml`，启动日志第一行会打印 `Loading config from: ...`——排障时先核对它是不是你以为的那份配置。

首次启动会自动：① 连接/创建 SQLite 并执行迁移；② 当数据库中不存在 `admin` 时按 `bootstrap_admin_username/password` 创建超级管理员；③ 加载 `memory` 与 `extension` 两个分机后端；④ 开启 `[recording]` 与 `[sipflow]` 本地采集。

强制重置管理员密码（执行完直接退出，不启动服务；已存在账号不会被 bootstrap 覆盖）：

```powershell
.\target\release\rustpbx.exe --conf .\config.toml --super-username admin --super-password '<新强密码>'
```
成功输出 `Console super user 'admin' ensured with email 'admin@localhost'`。

### 4.2 验证服务与端口

```powershell
curl.exe http://127.0.0.1:18080/ami/v1/health
curl.exe -I http://127.0.0.1:18080/console/login
```

健康检查返回 `"status":"running"`、登录页返回 `200 OK` 即正常（在线实例 <http://101.35.214.198:18080/console/> 的 `/ami/v1/health` 从公网访问被拒绝是 `[ami] allows` 生效的正常表现）。

端口被占用时：

```powershell
netstat -ano | findstr :18080
taskkill /PID <PID> /F
```
或直接改 `config.toml` 的 `http_addr` / `[proxy] udp_port` / RTP 端口范围。

### 4.3 登录控制台

浏览器打开 `http://127.0.0.1:18080/console/login`（在线实例：<http://101.35.214.198:18080/console/>），账号 `admin` / `admin123456`；登录标识符支持用户名或邮箱（默认邮箱 `admin@localhost`）。右上角可切换语言（EN / 中文），登录页显示「注册已禁用」，对应 `[console] allow_registration = false`。

![在线实例登录页](../docs/screenshots/live-login.png)

控制台主要页面：

| 页面 | 地址 | 用途 |
|---|---|---|
| 概览 | `/console/` | 仪表盘 |
| 分机 | `/console/extensions` | 新建/查询/编辑分机、注册状态、SIP 密码与配置二维码 |
| 路由 | `/console/routing` | 呼入/呼出路由规则，Match/Rewrite/Trunks 分步编辑 |
| SIP 中继 | `/console/sip-trunk` | 对接运营商/上游 SIP 服务器 |
| 通话记录 | `/console/call-records` | CDR 列表与详情（含录音、SIP 时序、转写、Trace） |
| 诊断 | `/console/diagnostics` | 活动对话、Trunk Test、Route Evaluate、Web Dialer、WebRTC 探测 |
| 设置 | `/console/settings` | 平台/代理/存储/安全 |
| 指标/报表 | `/console/metrics/runtime`、`/console/reports` | 运行指标与报表 |
| 呼叫中心（商业版） | `/console/cc` 等 | 坐席、技能组、话务报表 |

> `[console] allow_registration` 控制的是**控制台管理员自助注册**（`/console/register`），与 SIP 分机注册无关。

### 4.4 不装软电话：浏览器内置 WebRTC 电话

1. 打开 `http://127.0.0.1:18080/static/phone.html`。
2. 注册框填写：SIP Server `ws://127.0.0.1:18080/ws`（对应 `[proxy] ws_handler = "/ws"`），Username `bob`，Password `123456`，Display Name 随意，勾选 Enable ICE，点 **Register**。
3. 再开一个**无痕窗口**打开同一页面，注册 `alice / 123456`。
4. bob 拨 `alice` → alice 接听 → 双向音频 → 挂断。

诊断页也内嵌了 Web Dialer，可直接注册、查看 WebSocket SIP 请求/响应、发起测试呼叫：

![诊断页 Web Dialer](../docs/screenshots/web-dailer.png)

> 浏览器麦克风要求安全上下文：`http://127.0.0.1` / `localhost` 可直接用；从另一台电脑以局域网 IP 访问 HTTP 页面会被禁麦，需改用 SIP 软电话或给页面套 HTTPS。页面自动从 `/api/config/phone` 读取 WS/ICE 路径，也可用 `?ws=` 临时覆盖。

### 4.5 快速公网拨测（可选）

从任意已注册分机拨 `sip:echo@probe.rustpbx.com`（回显自己的声音）、`sip:ivr@probe.rustpbx.com`（IVR 菜单）、`sip:voicemail@probe.rustpbx.com`（5 秒后录音），可端到端验证 SIP + 双向 RTP；需要服务器具备公网出口与 DNS。

---

## 5. 普通使用：建分机、内线通话、呼外线与编程接口

### 5.1 建正式分机

1. 控制台 → **Extensions** → **New Extension**。
2. 关键字段：
   - `extension`：分机号（软电话 Username/Login，例如 `1001`）
   - `sip_password`：SIP 密码（软电话 Password）
   - `display_name`、`email`、`notes`
   - `login_disabled`（禁止注册/登录）、`allow_guest_calls`（允许未注册直接呼入）、呼叫转移（无转移 / 总是转移 / 忙时转移 / 无人接听转移，目标类型支持 Standard URI / Queue / Voicemail，振铃超时范围 5–120 秒）
3. 保存后由 `[[proxy.user_backends]] type = "extension"` 从数据库读取，立即生效；分机详情可查看 SIP 密码与 provisioning 二维码（供支持自动配置的话机使用）。

![分机编辑页：Profile / Call forwarding / Registrations](../docs/screenshots/extensions.png)

**通过 REST API 创建分机**（需控制台会话 Cookie 或 `[console] api_tokens` 静态 Token）：

```bash
curl -X POST http://127.0.0.1:18080/api/extensions \
  -H 'Authorization: Bearer my-api-token' -H 'Content-Type: application/json' \
  -d '{"extension":"1001","sip_password":"StrongP@ssw0rd!","display_name":"张三","email":"1001@example.com"}'
```

**认证后端链**（`[[proxy.user_backends]]` 按顺序查找，配置是**完整替换而非追加**）：

| `type` | 用途 | 配置要点 |
|---|---|---|
| `memory` | 静态测试账号 | `users = [{ username="bob", password="123456" }]`；生产务必删除 |
| `extension` | 数据库正式分机 | 默认主库，可 `database_url` 指向独立分机库 |
| `database` | 自定义表结构 | `table`、列名覆盖 |
| `http` | 外部 LDAP/OAuth/自有系统 | GET `?username=...&realm=...`，返回密码/HA1 或 403 |
| `plain` | 纯文本用户列表 | 简单静态 |
| `token` / `jwt` | 一次往返注册、免 401/407 挑战 | 可配 `issuer`/`audience`/`sip_header_name`/`ws_token_param`/`token_cache_ttl_secs` |

`config.toml` 中 `memory`（bob/alice）与 `extension` 两个后端共存，按顺序查找。**对外使用前删除 memory 测试后端。**

### 5.2 软电话接入（MicroSIP / Linphone / Zoiper）

通用参数：

| 字段 | 值 |
|---|---|
| SIP Server / Proxy | `PBX_IP:15060`（本机 `127.0.0.1:15060`） |
| Transport | `UDP`（或已启用的 TCP/TLS/WS） |
| Username / Auth Name | 分机号（`1001`，或 `bob` / `alice`） |
| Password | 该分机的 `sip_password`（测试号 `123456`） |
| Domain / Realm | `PBX_IP:15060` |
| STUN/TURN、媒体加密 | 初期关闭，跑通后再启用 TLS/SRTP |

**MicroSIP（Windows）**：官网 <https://www.microsip.org/downloads> 下载 portable zip；同机要同时注册 bob 与 alice 需解压两份（MicroSIP 一次只激活一个账号）。不用 SIP Proxy 时，端口要**同时**写在 SIP Server 和 Domain 后面。

**Linphone（Android/iOS）**：`Settings → Accounts → Add Account → Use a SIP Account`，Username/Password/Domain(`192.168.x.x:15060`)/Transport `UDP`；若界面把域名与端口分开填，Domain 填 IP、Port 填 `15060`。

**手机/局域网设备**必须用运行 PBX 的电脑的**局域网 IP**（手机上的 `127.0.0.1` 是手机自己），并在 `config.toml` 顶部设置：

```toml
external_ip = "192.168.1.100"       # 写进 SDP 的 RTP 地址 / ICE 候选
sip_external_ip = "192.168.1.100"   # 写进 SIP Contact
```

Windows 防火墙放行（PowerShell 管理员）：

```powershell
New-NetFirewallRule -DisplayName "RustPBX SIP" -Direction Inbound -Protocol UDP -LocalPort 15060 -Action Allow
New-NetFirewallRule -DisplayName "RustPBX RTP" -Direction Inbound -Protocol UDP -LocalPort 20000-20100 -Action Allow
```

**注册成功判据**：软电话显示 `Online`/`Registered`；控制台 Extensions / Locator 显示在线；`/ami/v1/health` 的 `locator.online_users` / `locator.online_locations` > 0。可在控制台的定位器页面对照：

![定位器/在线分机](../docs/tab_locator.png)

### 5.3 第一通内线电话与 CDR / SIP Flow 验证

1. 两个分机分别注册（软电话与网页电话可混用）。
2. `bob` 拨 `alice` → 接听 → 确认双向音频 → 挂断。
3. 控制台 `/console/call-records` 出现 CDR：

![通话记录列表](../docs/screenshots/call-logs.png)

4. 点开详情，查看两腿信息、Call-ID、START/RING/ANSWER/END/DURATION、录音与 **Signalling** 标签页，能看到 `INVITE → 407 Proxy Authentication Required → ACK → INVITE → 100 Trying → 180 Ringing → 200 OK` 与 RTP 包计数：

![通话详情 SIP Flow](../docs/screenshots/call-detail-sipflow.png)
5. 通话期间 `/ami/v1/health` 的 `sipserver.calls`/`dialogs` 会变化；控制台 `/console/diagnostics` 可看活动对话与路由评估。
6. 也可通过 API 取详情：`GET /api/call-records/{id}/cdr-json`、`GET /api/call-records/{id}/sip-flow?detail=true`、`GET /api/call-records/{id}/recording`（`{id}` 是数据库数值主键，不是 SIP Call-ID）。

### 5.4 呼外线：SIP Trunk + 路由 + NAT（完整 7 步）

外呼成功需要 4 项同时满足：可用运营商 SIP Trunk、正确 NAT/防火墙、分机鉴权后端、把号码映射到 Trunk 的路由。

**第 1 步：向线路商取得参数**

| 参数 | 说明 |
|---|---|
| SIP 服务器地址/端口 | 如 `sip.example.com:5060`，同时问备用地址 |
| 认证方式 | Digest 用户名/密码，或 IP 白名单（需把 PBX 公网出口 IP 报给线路商） |
| 是否 REGISTER | 有的线路只在呼出时质询 401/407，不需要 REGISTER |
| 报备主叫 DID | 主叫号码必须与报备一致，否则运营商直接 403 |
| 并发路数 / CPS 上限 | 填 `max_calls` / `max_cps`，避免被运营商限流或封禁 |
| 编码 | `pcma`/`pcmu`/`g722`/`g729`；与线路商一致 |
| 号码格式 | 11 位 / `0086` / `+86` / `0` 前缀 |
| 合规资质 | 国内开通需企业资质、实名与主叫报备 |

**第 2 步：配置公网地址与防火墙**

```toml
[proxy]
addr = "0.0.0.0"
udp_port = 15060
external_ip = "203.0.113.10"       # 云服务器公网 IP；局域网测试填局域网 IP
sip_external_ip = "203.0.113.10"
rtp_start_port = 12000
rtp_end_port = 42000
```

| 端口 | 协议 | 放行对象 |
|---|---|---|
| `15060` | UDP | SIP 信令（对运营商 + 对分机） |
| `12000-42000` | UDP | RTP 媒体（与配置一致；800 路约需 1600 端口） |
| `18080`（或你的 `http_addr`） | TCP | 控制台/API，建议仅内网或前置 HTTPS 反代 |

> 不配 `external_ip` 时 SDP 会公布 `192.168.x.x` 等不可达地址，典型症状就是「接通但没声音」。纯内网/无 NAT 场景可设 `sip_contact_always_bind = true`。

**第 3 步：配置 Trunk（控制台「SIP Trunk」或 TOML）**

```toml
[proxy.trunks.operator]
dest = "sip:203.0.113.50:5060"
backup_dest = "sip:203.0.113.51:5060"
username = "线路账号"
password = "file:/etc/rustpbx/secrets/trunk.pass"   # 支持 env: / file:
register_enabled = true
codec = ["pcma", "pcmu"]          # 与线路商一致；系统不做 G.729 转码
max_calls = 10
max_cps = 5
weight = 10
direction = "outbound"
inbound_hosts = ["203.0.113.50"]  # 入站来源白名单
did_numbers = ["021xxxxxxxx"]     # 本中继拥有的 DID
# send_p_asserted_identity = true # 出站带 PAI，需客户端主叫已报备
# header_passthrough = { mode = "whitelist", whitelist = ["X-CRM-Ticket"] }
# max_ring_time = 60              # 中继级最大振铃时长，0 禁用
# profile = "wan-a"               # 引用 [[network_profile]] 多出口档
```

完整中继字段速查：

| 字段 | 默认值 | 说明 |
|---|---|---|
| `dest` | 必填 | 网关 SIP URI |
| `backup_dest` | 无 | 故障切换地址 |
| `username` / `password` / `auth_username` | 无 | Digest 凭据；`register_username` 可与 `auth_username` 分离 |
| `codec` | `[]` | 允许编码（别名 `allow_codecs`/`audio_codecs`） |
| `transport` | 自动 | 覆盖传输协议如 `"tcp"`/`"tls"` |
| `max_calls` / `max_cps` / `weight` | 无 | 并发上限 / 每秒呼出上限 / 负载均衡权重 |
| `direction` | `"bidirectional"` | `inbound` / `outbound` / `bidirectional` |
| `inbound_hosts` | `[]` | 入站 IP 白名单 |
| `disabled` | `false` | 临时停用而不删除 |
| `country` / `did_numbers` | 无 / `[]` | 号码规范化国家码 / 入站 DID |
| `call_id_mode` / `rewrite_hostport` | 无 / `true` | Call-ID 改写（`prefix`/`suffix`/`none`）/ 改写 Contact host:port |
| `recording` / `ringback` | 无 | 中继级录音与回铃音覆盖 |
| `max_ring_time` | 跟随全局 | 超时以 408 拒绝；`0` 禁用 |
| `external_ip` / `bind_ip` | 跟随配置档 | 该中继腿的 SDP 公布 IP / RTP 绑定 IP（适合 Tailscale/WireGuard） |
| `nat_fix` | 跟随全局 | 将私网 Contact 改写为实际来源地址 |
| `passthrough_custom_sdp_attrs` | `true` | 非标准 SDP `a=` 属性双向透传 |
| `profile` | 无 | `[[network_profile]]` 多出口配置档 |
| `header_passthrough` | 不转发 | `all`/`whitelist`/`blacklist`/`x_only`；标准 SIP 头始终不转发 |

控制台保存后自动热加载，或 `POST /ami/v1/reload/trunks`；中继管理与负载热力图：

![中继标签页](../docs/tab_trunk.png)

**第 4 步：配置外呼路由**

```toml
[[proxy.routes]]
name = "outbound-mobile"
priority = 10                    # 数值越大越先匹配
direction = "outbound"

[proxy.routes.match]
"to.user" = "^1[3-9][0-9]{9}$"

[proxy.routes.rewrite]
# "to.user" = "0086{1}"          # 线路要求国际前缀时启用（{1} 为捕获组）
"from.user" = "021xxxxxxxx"      # 必须是线路商报备的主叫号码

action = "forward"
dest = "operator"                # 引用 Trunk 名称
select = "sequential"
```

路由匹配与动作字段：

| 字段 | 默认值 | 说明 |
|---|---|---|
| `priority` | `0` | 从高到低求值，同优先级按定义顺序 |
| `direction` | `any` | `inbound` / `outbound` / `any` |
| `source_trunks` / `source_trunk_ids` | `[]` | 限定来自哪些中继 |
| `[match]` | 必填 | 正则：`to.user`、`from.user`、`to.host`、`header.X-*` 等 |
| `[rewrite]` | 无 | 改写 `to.user`/`from.user`/`to.host` 等，`{1}` 为捕获组 |
| `action` | 本地处理 | `forward` / `reject` / `queue` / `app` |
| `dest` / `select` | 无 / `"rr"` | 目标中继或 URI；`rr`（轮询）/ `sequential` / `parallel` |
| `reject` | `403` | 如 `{ code = 486, reason = "Busy Here" }` |
| `queue` / `app` / `app_params` | 无 | 入队或运行应用（`auto_answer` 默认 `true`） |
| `busy_wait` | 无 | 忙时等待 camp-on，见下 |
| `disabled` / `codecs` / `policy` | `false` / `[]` / 无 | 停用、编码限制、计费策略 |

![路由编辑页：Match 正则与 Regex helper](../docs/screenshots/route-editor.png)

![路由标签页](../docs/tab_route.png)

常见号码改写速查：

| 业务 | `match["to.user"]` | `rewrite["to.user"]` |
|---|---|---|
| 11 位手机 | `^1[3-9][0-9]{9}$` | 不改写 |
| 国内固话 | `^0[0-9]{9,11}$` | 不改写 |
| 要求 `0086` | `^1([3-9][0-9]{9})$` | `0086{1}` |
| 要求 `+86` | `^1([3-9][0-9]{9})$` | `+86{1}` |

**忙时等待（camp-on）**：未配置 `dest` 的 forward 路由指向本域分机时，若分机返回 **486 Busy**，可保持主叫并周期重拨：

```toml
[[proxy.routes]]
name = "busy-wait-1001"
priority = 10
[proxy.routes.match]
"to.user" = "1001"
[proxy.routes.busy_wait]
enabled = true
max_wait_secs = 60          # 0 表示一直等待
retry_interval_secs = 5     # 最小 1 秒
hold_audio = "sounds/phone-calling.wav"
```
只有 486 触发等待；分机注销/无人接听仍立即按对应提示音拒接；主叫挂机立即停止重拨。

**第 5 步：HTTP 动态路由（可选，最灵活的扩展点）**

```toml
[proxy.http_router]
url = "https://your-api.com/pbx/route"
fallback_to_static = true
timeout_ms = 5000
[proxy.http_router.headers]
X-API-Key = "secret-token"
```

每个入站 INVITE，RustPBX 会 POST 完整上下文：

```json
{
  "call_id": "ab39-551-229",
  "from": "<sip:1001@pbx.com>",
  "to": "<sip:200@pbx.com>",
  "source_addr": "1.2.3.4:5060",
  "source_trunk": "carrier-a",
  "direction": "inbound",
  "method": "INVITE",
  "uri": "sip:200@pbx.com",
  "headers": {"User-Agent": "Yealink T54W", "X-Client-ID": "998877"},
  "body": "v=0\r\n..."
}
```

业务服务返回决策（可混用 URI 目标与中继目标、指定重试状态码与 RTP 网卡）：

```json
{
  "action": "forward",
  "strategy": "sequential",
  "targets": [
    {"uri": "sip:1001@192.0.2.10:5060", "retry_policy": {"status_codes": [408, 503]}},
    {"trunk": "carrier-b", "callee": "8613800000000", "retry_policy": {"status_codes": [503]}}
  ],
  "record": true,
  "record_start_at": "media",
  "timeout": 30,
  "max_ring_time": 90,
  "media_proxy": "all",
  "rtp_config": {"bind_ip": "10.0.0.10", "external_ip": "203.0.113.10"},
  "caller": "021xxxxxxxx",
  "headers": {"X-Call-Reason": "support-ticket-123"},
  "with_original_headers": false
}
```
要点：`retry_policy.status_codes` 范围 300–699，空列表禁止继续重试；`parallel` 不使用目标级重试；顶层 `max_ring_time` 限制整个建立阶段，`timeout` 限制通话时长；`trunk` 与 `uri` 互斥；`rtp_config.external_ip` 优先级高于中继与全局配置。完整参考 `examples/http_router_service.py`、`examples/jsonrpc_router.py`。

**第 6 步：验证**

```powershell
.\target\release\rustpbx.exe --conf .\config.toml check-config
curl.exe http://127.0.0.1:18080/ami/v1/health   # 确认 trunks >= 1
```
分机 `1001` 注册后直接拨 `13800138000`；在 `/console/call-records` 看 CDR，在 `/console/diagnostics` 用 **Trunk Test** 与 **Route Evaluate** 验证连通与路由，在 SIP Flow 看信令梯形图。

**第 7 步：收尾排障速查**

| 现象 | 常见原因 | 处理 |
|---|---|---|
| 拨号立即 403/404 | 路由正则不匹配、`dest` 与 Trunk 名不一致、Trunk `disabled` | Diagnostics → Route Evaluate；核对 `priority` |
| 运营商 401/403 | 认证凭据错、IP 白名单未报备、主叫未报备 | 核对 Digest、`inbound_hosts`/公网出口 IP、`from.user` 改写 |
| 运营商 404/484 | 被叫号码格式不符 | 在 `[proxy.routes.rewrite]` 补 `0`/`0086`/`+86` |
| 488 Not Acceptable | 编码不匹配 | 对齐 `codec`，确认 PBX 支持该编码（不做商业编码转码） |
| 接通无声音 | `external_ip` 错误、RTP 端口未放行、媒体被 NAT 拦截 | 核对 SDP `c=` 行、`media_proxy`、防火墙 |
| 单向有声 | 对端 NAT hairpin / `nat_fix` / `sip_contact_always_bind` | 调整 NAT 与配置档，必要时 `media_proxy = "all"` |

### 5.5 单条 API 外呼（`/ami/v1/outbound/dial`）

需要 `[outbound] enabled = true` 且来源 IP 在 `[ami] allows` 白名单内。请求体 `DialRequest` 全部字段（`src/outbound/request.rs`）：

| 字段 | 类型 | 说明 |
|---|---|---|
| `call_id` | string? | 显式 Call-ID，省略则生成并在首个 SSE 事件返回 |
| `session_id` | string? | 全局会话关联键；非空、≤120 字符、仅 `A-Za-z0-9._@-`，非法值直接失败 |
| `caller_id` | string? | A-leg SIP URI，如 `sip:1001@pbx.local` |
| `destination` | **必填** | 被叫 SIP URI 或号码，如 `sip:13800000000@trunk` 或 `13800138000` |
| `trunk` | string? | 显式指定中继名，直接 Stamp 下一跳/凭据/PAI |
| `extra_headers` | map | 附加到出站 INVITE 的 SIP 头 |
| `ring_timeout` | u64? | 振铃超时秒数，默认 `[outbound]` 或 30 |
| `on_answer` | object | 接听后动作，默认 `{"type":"execute_flow"}` |
| `record` | object | 与 RWI `record.start` 同形；首个远端 SDP 建立媒体时自动开录；振铃段接通后丢弃、未接通保留 |
| `on_failure` | object | 失败回调 `{"webhook": {...}}` |
| `metadata` | map<string,string> | 透传到 Webhook 并写入 CDR |

最简调用（返回 SSE 事件流）：

```bash
curl -N -X POST http://127.0.0.1:18080/ami/v1/outbound/dial \
  -H 'Content-Type: application/json' \
  -d '{"caller_id":"sip:1001@pbx.local","destination":"13800138000","trunk":"operator"}'
```

`on_answer` 六种动作的完整写法：

```json
// 1) execute_flow（默认）：继续执行拨号计划
{"type": "execute_flow"}

// 2) bridge_to_leg：接通后桥接到已有腿
{"type": "bridge_to_leg", "leg_id": "c_92f4"}

// 3) enqueue：接通后进入 ACD 队列
{"type": "enqueue", "queue": "support_main", "priority": 5}

// 4) app：运行 IVR / realtime AI 应用
{"type": "app", "app_name": "realtime",
 "app_params": {"preset": "sales_realtime", "instructions": "按话术开场并完成确认。"}}

// 5) webhook：接听后同步 POST 决策，超时/失败走 fallback
{"type": "webhook", "url": "https://crm.example.com/on-answer",
 "headers": {"X-Api-Key": "..."}, "timeout_secs": 5,
 "fallback": {"type": "hangup"}}

// 6) dial：点击拨号（先呼用户话机，接听后由 PBX 再拨 destination 并桥接）
{"type": "dial", "destination": "sip:+8621xxxxxxxx@operator"}
```

`fallback` 可选 `hangup` / `bridge{leg_id}` / `enqueue{queue}`。典型 SSE 事件：`call_ringing`、`call_early_media`、`call_answered`、`call_hangup`、`call_no_answer`、`call_busy`、`call_userdata_updated`。

### 5.6 RWI 实时控制与事件（`/rwi/v1`）

RWI 是 JSON-over-WebSocket 控制面，沿用 Asterisk AMI 的动作/事件模型，但**完全异步**：客户端发 `action` + `action_id`，服务端通过 `command_completed` / `command_failed` 事件回传，不提供同步响应。

升级认证（HTTP 头或查询参数，无效则握手前 `401`）：

```
GET /rwi/v1 HTTP/1.1
Upgrade: websocket
Authorization: Bearer <ami_token>
```

命令示例（外呼 + 录音）：

```json
{"action_id": "req-021", "action": "call.originate",
 "params": {"call_id": "c_out1", "destination": "sip:1002@pbx.local",
            "caller_id": "sip:1000@pbx.local", "timeout_secs": 30,
            "record": {"mode": "mixed", "beep": false, "storage": {"path": ""}}}}
```
```json
{"type": "command_completed", "action_id": "req-021", "action": "call.originate",
 "status": "success", "data": {"call_id": "c_out1"}}
```

常用命令分类（完整清单见 `docs/rwi_zh.md`）：

| 类别 | 命令 |
|---|---|
| 会话 | `session.subscribe`、`session.unsubscribe`、`session.list_calls`、`session.attach_call`、`session.detach_call`、`session.resume` |
| 通话 | `call.originate`、`call.answer`、`call.answer_device`（话机自动摘机 NOTIFY Event: talk）、`call.reject`、`call.ring`、`call.hangup`、`call.bridge`、`call.unbridge`、`call.transfer`、`call.transfer.attended`、`call.transfer.complete`、`call.transfer.cancel`、`call.hold`、`call.unhold`、`call.set_var`/`get_var`、`call.set_userdata`/`get_userdata`、`call.send_dtmf`、`dtmf.collect`、`call.leg_add`/`leg_remove`、`call.app_start`/`app_stop`、`app.chain` |
| 媒体 | `media.play`（`file`/`silence`/`ringback`，`interrupt_on_dtmf`）、`media.stop`；实时双向 PCM 用 `call.transfer` → `voip_bridge:ws://...` |
| 录音 | `record.start`、`record.pause`、`record.resume`、`record.stop` |
| 队列 | `queue.enqueue`、`queue.dequeue`、`queue.hold`、`queue.unhold`、`queue.set_priority`、`queue.assign_agent`、`queue.requeue` |
| 督导 | `supervisor.listen`、`supervisor.whisper`、`supervisor.barge`、`supervisor.takeover`、`supervisor.stop` |
| 会议 | `conference.create`/`add`/`remove`/`mute`/`unmute`/`destroy`/`end`/`merge`/`seat_replace` |
| SIP | `sip.message`、`sip.notify`、`sip.options_ping` |

**会话用户数据（user_data）**：`call.set_userdata` 或 `PUT /api/calls/active/{session_id}/userdata` 写入 ≤16 KiB 的 JSON 对象（全量替换），会自动附加到后续 call-scoped 事件并写入 CDR `metadata["user_data"]`，集群模式同步到所有节点。适合挂 CRM 工单号、客户等级、弹屏信息。

**实现边界（文档标注）**：会话/通话控制/媒体播放/录音/队列/SIP 消息为完整实现；督导音频混音与会议静音为部分实现；`media.stream_start`/`inject_start` 已移除，改用 `voip_bridge:`；RWI 文档第 12 节的 `smart_routing`/`local_rules` 是**未实现的设计提案**，会被静默忽略，不要依赖。

### 5.7 步模式 IVR 与实时质检（进阶）

**步模式 IVR**：通话事件 POST 到外部 Provider，Provider 返回 `ActionNode`。

```
POST {url}/start  → 会话通知（不等响应）
POST {url}        → 每个步骤（必须返回 ActionNode）
POST {url}/fail   → 节点失败恢复（返回 ActionNode）
POST {url}/end    → 会话清理（不等响应）
```

请求 `ProviderContext` 示例：

```json
{"session_id":"call_abc123","caller":"1001","callee":"2000","direction":"inbound",
 "tenant_id":null,"ivr_id":"proj_42","variables":{"user_phone":"13800138000"},
 "event":{"type":"dtmf","digit":"1"}}
```

`event.type` 含 `session_start`、`dtmf`、`dtmf_timeout`、`audio_complete`、`api_response`、`phone_collected`、`recording_complete`、`input_voice`、`error`、`resume` 等；`resume` 表示 `voip_bridge` 挂起后的续接，`session_start` 在全流程中严格只发一次。

响应 `ActionNode` 分终结动作（`transfer`、`queue`、`voicemail`、`hangup`、`play_and_hangup`、`jump_ivr`、`route_to_agent`、`voip_bridge`）与非终结动作（`prompt`、`dtmf_menu`、`collect_dtmf`、`input_phone`、`input_voice`、`api`、`torecord`、`record_start`、`record_stop`）。非终结动作可用 `next` 串联，无需额外 HTTP 往返：

```json
{"type": "prompt", "file": "hello.wav", "interruptible": true,
 "step_id": "welcome", "step_name": "欢迎语",
 "extra": {"tenantId": "didi", "callPath": "F_11,F"},
 "next": {"type": "dtmf_menu", "greeting": "menu.wav", "timeout_ms": 5000,
          "entries": {"1": {"type": "transfer", "target": "2001"},
                      "2": {"type": "queue", "target": "support"}}}}
```

零依赖示例：`python3 examples/unified_ivr_provider.py 8080`，然后 `curl -X POST http://localhost:8080/ivr/step -H 'Content-Type: application/json' -d '{"session_id":"call_001","caller":"1001","callee":"2000","event":{"type":"session_start"}}'`。

**实时语音质检**（`[proxy.quality]`）：接听后按 `sides = caller|callee|both` 分别建立 WebSocket，每连接单声道 PCM16LE 二进制帧（无 WAV 头、无 base64）；服务每 10 秒发 WebSocket Ping 控制帧，PBX 15 秒无消息即关闭质检连接但电话继续；服务可返回 `text`（转写）、`calltrace`（标记）、`hangup`（请求挂断）、`error`。第三方独立服务 `miuda-ai/realtime-quality` 支持英语/印尼语关键词与 1309Hz beep 检测。通话详情中的转写视图：

![通话详情转写](../docs/screenshots/call-detail-transcript.png)

---

## 6. AI 自动打电话：配置、话术、流程与 Campaign 任务

AI 外呼由两部分配合：**RustPBX 主服务**（SIP、媒体、realtime WebSocket、outbound SSE）+ **`rustpbx-campaign` 控制面**（内嵌在 `rustpbx` 进程中，`[campaign].enabled = true` 时挂载到 `/campaign/v1`，另带 `/campaign/v1/dashboard` 仪表盘页）。

**完整链路**：

```
Campaign 调度器（每秒扫描）
   ↓ 校验 script/flow 版本 + preset + 目标数
   ↓ 编译话术与流程 → 渲染模板变量 → app_params（仅含 preset/instructions/voice/model）
POST /ami/v1/outbound/dial（on_answer = app realtime）
   ↓ Trunk 呼出 → 接通（200 OK）
   ↓ 把 B-leg 接到 [[realtime]] AI 端点（WebSocket，凭据只在服务端升级头）
   ↓ AI 对话 / barge-in / 转人工 / 挂断
   ↓ SSE 事件 + 摘要/意图/质检分 + CDR 落库
```

### 6.1 开启必要配置

默认 `config.toml` 未启用外呼/AI/Campaign。参考 `config.toml.native` 的 956–1006 行，把以下段落追加到配置：

```toml
[rwi]

[outbound]
enabled = true
max_concurrent = 100
default_ring_timeout = 30
default_answer_timeout = 60

# AI 实时语音端点（二选一或都配）
[[realtime]]
name = "sales_realtime"
url = "wss://api.openai.com/v1/realtime"
protocol = "openai"                 # 或 "pcm"（自托管 PCM16 + DTMF JSON）
api_key = "env:OPENAI_API_KEY"      # 只在 WS 升级头传输，不进日志/CDR
model = "gpt-realtime-2.1"
voice = "alloy"
instructions = "你是电话销售助理，按话术完成开场、确认身份与收尾，回复简短。"
sample_rate = 24000                 # openai 默认 24000；pcm 默认 8000
hangup_on_disconnect = true

[campaign]
enabled = true
database_url = "postgres://rustpbx:<pass>@127.0.0.1:5432/rustpbx"  # SQLite 亦可，生产推荐 PG
internal_token = "file:/etc/rustpbx/secrets/campaign_internal.token"
outbound_url = "http://127.0.0.1:18080/ami/v1/outbound/dial"
rwi_ws_url = "ws://127.0.0.1:18080/rwi/v1"
rwi_token = "file:/etc/rustpbx/secrets/campaign_rwi.token"
rwi_event_ingest = false            # 需要事件入库时设 true，并把 rwi_token 加入 [rwi].tokens
default_caller_id = "sip:021xxxxxxxx@pbx.local"
max_concurrent_calls = 20
allowed_presets = ["sales_realtime"]   # 白名单，必须匹配 [[realtime]].name

# 仅首次建库时种子写入（库里只存 SHA-256 哈希；运行时通过 /admin/* 签发/吊销）
[[campaign.bootstrap_tokens]]
token = "file:/etc/rustpbx/secrets/platform.token"
tenant_id = 1
name = "platform-admin"
scopes = ["campaign:read","campaign:write","campaign:admin","tenant:read","tenant:write","token:read","token:write","audit:read"]
```

**`[[realtime]]` 两种协议**：
- `protocol = "openai"`：对接 OpenAI Realtime 兼容 WebSocket，支持 `model`、`voice`、`instructions`、`sample_rate`（默认 24000），服务端负责鉴权头与音频格式转换；
- `protocol = "pcm"`：对接自托管 PCM16 服务，默认 8000 Hz，DTMF 以 JSON 文本帧传输，适合私有化 ASR/LLM/TTS 流水线。

**安全约定（必须理解）**：
- `tenant_id` 唯一来源是数据库 token 哈希查找；**请求体中出现 `tenant_id` 字段直接 400 拒绝**；不按 Host/Referer/前端参数推断租户；
- `tenant_id = 1` 是平台模板租户，只读模板，禁止禁用；业务租户从 2 开始；
- token 明文只在签发响应中出现一次；`bootstrap_tokens` 不覆盖已存在或已吊销的 token；
- 若自定义 `[ami] allows`，必须包含 campaign 服务来源 IP；
- `api_key`、`url` 绝不能写入 `flow` 的 `app_params` 或任何租户数据。

### 6.2 `[ai]` Provider 目录（LLM / STT / TTS）

供控制台 AI 设置、Prompt TTS、转写及通话摘要使用：

```toml
[ai]
default_llm = "openai-main"
default_stt = "whisper-main"
default_tts = "tts-main"
allow_tenant_selection = true

[[ai.llm_providers]]
name = "openai-main"
kind = "openai_compatible"        # openai_compatible / anthropic / local_gpu
base_url = "https://api.openai.com/v1"
api_key = "env:OPENAI_API_KEY"
model = "gpt-4o-mini"
timeout_ms = 15000

[[ai.stt_providers]]
name = "whisper-main"
kind = "openai_compatible"        # 或 local_whisper
base_url = "https://api.openai.com/v1"
api_key = "env:OPENAI_API_KEY"
model = "whisper-1"
language = "zh"

[[ai.tts_providers]]
name = "tts-main"
kind = "http"
url = "https://api.openai.com/v1/audio/speech"
api_key = "env:OPENAI_API_KEY"
model = "gpt-4o-mini-tts"
voice = "alloy"
output_format = "mp3"
```

控制台端点：`GET/PUT /api/settings/ai`、`POST /api/settings/ai/prompt-tts`、`POST /api/settings/ai/transcribe`。Provider 定义与密钥只在服务端配置，租户只能选择命名 provider/model/voice。

### 6.3 配置话术（Script）与 AI 流程（Flow）

Campaign API 统一使用 `Authorization: Bearer <token>`（兼容 `X-Campaign-Token`）；版本只追加、不可变，回滚通过复制旧版内容为新版实现。

**话术版本 `script.v1`**：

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

**流程版本 `flow.v1`（realtime 引擎）**：

```json
{
  "schema": "flow.v1",
  "engine": "realtime",
  "preset": "sales_realtime",
  "overrides": { "voice": "alloy", "model": "gpt-realtime-2.1" },
  "instructions_template": "按话术完成开场、确认身份、资格判断与收尾。公司={{company}}，联系人={{contact_name}}。",
  "hangup_on_disconnect": true
}
```

**编译器规则**（`crates/rustpbx-campaign/src/compile.rs`）：
1. 话术与流程版本必须都属于当前 tenant，缺任一版本直接报错，不兜底；
2. 用目标 `vars_json` 渲染模板；**变量缺失直接报错，不填空串**；
3. 输出 `OnAnswer::App` 的 `app_params`：`preset`、`instructions`（渲染后的完整指令）、`voice`、`model`、`hangup_on_disconnect`；
4. `preset` 必须同时存在于 `[campaign].allowed_presets` 与 `[[realtime]].name`；
5. **禁止**把 `api_key`、`url` 写入 `app_params`。

**扩展的节点式流程**（`nodes[]` + `transitions`/`next`/`end` + `global_exit`）：校验时会收集所有节点引用并确认目标存在，编译时把节点语义写入 realtime instructions 并渲染模板变量。支持 11 类节点：

| 节点 | 关键字段与约束 |
|---|---|
| `stage` | `prompt`/`instructions`/`text` + `transitions`/`next`/`end` |
| `handoff` | `target` 必填，可选 `message`；转人工 |
| `schedule` | `schedule.utc_offset_minutes` 时区、`open_windows[{start_minute,end_minute}]` 营业时段、可选 `days_of_week`（ISO 1–7）、`holidays["YYYY-MM-DD"]`；`open_next`/`closed_next` 必填且校验引用；按服务端时钟判定，模拟时用 `simulated_now_ms` |
| `ivr_menu` | `ivr_menu: { prompt, options: {"1": node_id}, invalid_next?, timeout_next?, max_retries? 0-5, timeout_secs? 1-60 }`；按键 `0-9*#` 1–8 位 |
| `queue` | `queue: { name, max_wait_secs? 1-3600, priority? 1-9, music_on_hold? }`；`next` 必填为超时回落 |
| `ring_group` | `ring_group: { group, strategy?: ring_all\|round_robin\|longest_idle, ring_timeout_secs? 5-120, members?: [] }`；`next` 必填 |
| `pickup` | `pickup: { target?, group?, timeout_secs? 1-60 }` 至少填一个；`next` 必填 |
| `voicemail` | `voicemail: { mailbox, greeting?, email_notify?, max_secs? 5-600 }`；有 `next` 才继续 |
| `park` | `park: { slot? 1-8 位字母数字, timeout_secs? 10-600, music_on_hold? }`；有 `next` 才继续 |
| `record` | `record: { format?: wav\|mp3\|ogg, max_secs? 1-3600, beep? }` |
| `webhook` | `webhook: { integration 必填, method?: POST\|PUT, timeout_secs? 1-30, on_success?/on_failure? 至少一个, payload_template? <=4096B, include_transcript? }`；只允许引用服务端已配置集成名，`deny_unknown_fields` 拒绝 `url`/凭据字段 |
| `goto` | `target` 必填并校验引用，检测 goto 环 |

**模拟与回滚**：`POST /campaign/v1/flows/{id}/simulate` 按 `intents` 确定性推进路径（可带 `vars`、`simulated_now_ms`，返回 `visited`；`handoff` 追加 `handoff:<target>`）；`POST /campaign/v1/flows/{id}/rollback` 把 `to_version` 复制为新不可变版本；`POST /campaign/v1/flows/{id}/fork` 可指定 `source=platform` 从平台模板派生。

### 6.4 完整操作步骤（curl 逐步执行）

设 `TOKEN=<你的 campaign token>`，以下请求体**不得包含 `tenant_id`**：

```bash
BASE=http://127.0.0.1:18080/campaign/v1
AUTH="Authorization: Bearer $TOKEN"

# 0. 用平台 token 查看当前身份与创建业务租户/签发 token（仅平台管理员）
curl -s "$BASE/admin/me" -H "$AUTH"
curl -s -X POST "$BASE/admin/tenants" -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"name":"华东电销"}'
curl -s -X POST "$BASE/admin/tenants/2/tokens" -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"name":"east-sales","scopes":["campaign:read","campaign:write"]}'
# 注意：token 明文只在此响应返回一次，立即保存到安全位置

# 1. 创建话术（字段名 content，同时创建 v1 版本）
curl -s -X POST "$BASE/scripts" -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"name":"电销开场","content":{"schema":"script.v1","language":"zh-CN",
       "sections":{"greeting":"您好，这里是{{company}}。",
                   "qualification":["请问是{{contact_name}}吗？","现在方便沟通吗？"],
                   "closing":"感谢您的时间，再见。"},
       "variables":["company","contact_name"]}}'

# 2. 创建流程（字段名 content，同时创建 v1 版本）
curl -s -X POST "$BASE/flows" -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"name":"realtime 销售","content":{"schema":"flow.v1","engine":"realtime",
       "preset":"sales_realtime","overrides":{"voice":"alloy"},
       "instructions_template":"按话术完成开场、确认身份、资格判断与收尾。公司={{company}}，联系人={{contact_name}}。",
       "hangup_on_disconnect":true}}'

# 3. 先用 simulate 验证流程路径（可选但推荐）
curl -s -X POST "$BASE/flows/1/simulate" -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"vars":{"company":"明远科技","contact_name":"王先生"},"intents":["greeting","qualification"]}'

# 4. 创建任务（script_version_id / flow_version_id 为字符串 ID；并发字段是 max_concurrent）
curl -s -X POST "$BASE/campaigns" -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"name":"12月回访","script_version_id":"<脚本版本ID>","flow_version_id":"<流程版本ID>",
       "caller_id":"sip:021xxxxxxxx@pbx.local","trunk":"operator",
       "ring_timeout_secs":30,"max_concurrent":10,"max_attempts":3,"retry_delay_secs":300,
       "max_calls_per_minute":30,"contact_cooldown_secs":86400,
       "consent_notice":"本次通话将被录音用于服务质量检查。",
       "call_window":{"utc_offset_minutes":480,"start_minute":540,"end_minute":1260},
       "retention_days":90,"dial_mode":"progressive","amd_enabled":true,
       "summary_enabled":true}'

# 5. 导入目标
curl -s -X POST "$BASE/campaigns/1/targets" -H "$AUTH" -H 'Content-Type: application/json' \
  -d '[{"phone":"13800138000","display_name":"王先生","vars":{"company":"明远科技","contact_name":"王先生"}}]'
# CSV: POST /campaigns/{id}/targets/csv    (multipart，RFC4180，识别 phone/mobile/number 列)
# FTP: POST /campaigns/{id}/targets/ftp    (被动模式，10MiB 上限，{"url":"ftp://..."})

# 6. 启动 / 暂停 / 恢复 / 取消
curl -s -X POST "$BASE/campaigns/1/start"   -H "$AUTH"
curl -s -X POST "$BASE/campaigns/1/pause"   -H "$AUTH"
curl -s -X POST "$BASE/campaigns/1/resume"  -H "$AUTH"
curl -s -X POST "$BASE/campaigns/1/cancel"  -H "$AUTH"

# 7. 观测与合规操作
curl -s "$BASE/campaigns/1/stats"           -H "$AUTH"   # 接通率、A/B 分臂、弃呼率等
curl -s "$BASE/campaigns/1/overview"        -H "$AUTH"   # 总览
curl -s "$BASE/campaigns/1/events"          -H "$AUTH"   # 事件流水（/events/stream 为 SSE）
curl -s "$BASE/campaigns/1/timeseries"      -H "$AUTH"   # 时序桶
curl -s "$BASE/campaigns/1/pacing"          -H "$AUTH"   # 预测式并发决策
curl -s "$BASE/campaigns/1/alerts"          -H "$AUTH"   # 告警
curl -s "$BASE/campaigns/1/calls"           -H "$AUTH"   # 呼叫明细
curl -s "$BASE/campaigns/1/export"          -H "$AUTH"   # 合规导出
curl -s -X POST "$BASE/dnc" -H "$AUTH" -H 'Content-Type: application/json' \
  -d '{"phone":"13800138000","reason":"opt_out"}'
curl -s -X DELETE "$BASE/campaigns/1/targets/13800138000" -H "$AUTH"  # 主体删除
```

**`CreateCampaignRequest` 全部字段**（`crates/rustpbx-campaign/src/models.rs`，`deny_unknown_fields`）：

| 字段 | 默认值 | 说明 |
|---|---|---|
| `name` | 必填 | 任务名 |
| `script_version_id` | 必填 | 字符串版本 ID（本租户内） |
| `flow_version_id` | 无 | 字符串版本 ID |
| `caller_id` / `trunk` | `[campaign]` 默认 | 主叫 URI / 中继名 |
| `ring_timeout_secs` | 全局默认 | 振铃超时 |
| `max_concurrent` | `[campaign]` 默认 | 最大并发外呼 |
| `max_attempts` / `retry_delay_secs` | `1` / 无 | 每目标最大尝试次数 / 重试延迟秒数 |
| `call_window` | 不限时 | `{utc_offset_minutes, start_minute, end_minute}` |
| `consent_notice` | 无 | 每通开场录音告知 |
| `max_calls_per_minute` | 无 | 滚动每分钟最大发起数（CPS 节流） |
| `contact_cooldown_secs` | 无 | 同号码跨活动频控冷却秒数 |
| `variant_b` | 无 | `{script_version_id, flow_version_id?, weight 1..=99}` A/B 分桶，按号码哈希确定性分配，重试保持同臂 |
| `retention_days` | 无 | 记录/事件留存天数，`0` 关闭清理 |
| `dial_mode` | `"progressive"` | `progressive` 或 `predictive` |
| `predictive_max_factor` | `2` | 预测式过拨倍率上限 `1..=5` |
| `pacing_window_secs` / `abandon_window_secs` | `300` / `1800` | 接通率 / 弃呼率滚动窗口 |
| `max_abandon_rate_pct` | `3` | 弃呼率守卫阈值（百分比） |
| `amd_enabled` | `true` | 答录机识别开关 |
| `voicemail_drop` | 无 | AMD 判定为答录机时的留言文本 |
| `summary_enabled` | `true` | 通话后摘要/意图/质检分生成 |
| `qa_rules` | 无 | 针对质检分的规则 |
| `recording_retention_days` | 无 | 录音引用留存天数，`0` 随 CDR 保留 |
| `start_at` | 无 | Unix 毫秒；未来时间则创建为 `scheduled` 状态，`start` 仍需显式调用 |

### 6.5 Campaign API 端点总表（`crates/rustpbx-campaign/src/routes.rs`）

| 分组 | 方法与路径 |
|---|---|
| 话术 | `POST/GET /scripts`、`GET /scripts/{id}`、`POST/GET /scripts/{id}/versions`、`POST /scripts/{id}/fork`、`GET /templates/scripts` |
| 流程 | `POST/GET /flows`、`GET /flows/{id}`、`POST/GET /flows/{id}/versions`、`POST /flows/{id}/simulate`、`POST /flows/{id}/rollback`、`POST /flows/{id}/fork`、`GET /templates/flows` |
| 任务 | `POST/GET /campaigns`、`GET /campaigns/{id}`、`POST /campaigns/{id}/{start,pause,resume,cancel}` |
| 目标与名单 | `POST/GET /campaigns/{id}/targets`、`POST /targets/csv`、`POST /targets/ftp`、`DELETE /targets/{phone}`、`POST /targets/{target_id}/dial`（单条试拨） |
| 观测与质检 | `GET /campaigns/{id}/{stats,overview,events,events/stream,timeseries,pacing,alerts,frequency,calls,summaries}`、`GET/POST /campaigns/{id}/calibration`、`GET /calibration/history`、`POST /calls/{call_id}/amd`、`GET/POST /calls/{call_id}/summary`、`GET /calls/{call_id}/recordings`、`GET/PUT /campaigns/{id}/qa-rules` |
| 数据与合规 | `DELETE /campaigns/{id}/data`（按时间段删除）、`GET /campaigns/{id}/export`、`POST/GET /dnc`、`DELETE /dnc/{phone}` |
| 管理面 | `GET /admin/me`、`GET/POST /admin/tenants`、`PATCH /admin/tenants/{id}`、`GET/POST /admin/tenants/{tenant_id}/tokens`、`DELETE /admin/tenants/{tenant_id}/tokens/{token_id}`、`GET /admin/audit` |
| 内部 | `GET /internal/health`、`POST /internal/failure-webhook`（内部 token） |
| MCP | `POST /campaign/v1/mcp`（JSON-RPC 2.0） |
| 页面 | `GET /campaign/v1/dashboard` |

**MCP 10 个工具**（按 token scope 过滤）：读 `list_campaigns`、`get_campaign`、`campaign_stats`、`list_calls`、`list_flows`、`simulate_flow`；写 `start_campaign`、`pause_campaign`、`resume_campaign`、`cancel_campaign`。任何工具参数带 `tenant_id` 直接返回 `isError: true`。

**单机运行态限制**：Campaign 当前按**单实例**部署，调度器 `runs` 取消令牌存在进程内；多实例需要按 `docs/campaign-runtime-semantics_zh.md` §3 完成共享运行态、调度器单活与租约改造，不要直接起多个 campaign 实例。

### 6.6 合规提醒

营销外呼必须确保：主叫号码与线路商报备一致；遵守外呼时段（`call_window`）、频次（`contact_cooldown_secs`、`max_calls_per_minute`）与退订（DNC）要求；`consent_notice` 开场告知录音；按 `retention_days` 定期清理并按数据主体请求删除/导出。

---

## 7. 呼叫中心功能：社区版队列与商业版 CC

### 7.1 社区版：队列（ACD）+ IVR

本仓库自带 `[proxy.queues]` 与 `src/addons/queue`：

```toml
[proxy.queues.support_main]
name = "General Support"
accept_immediately = true
# acd_policy = "default"          # 引用商业 CC 的 ACD 策略

[proxy.queues.support_main.hold]
audio_file = "sounds/hold_music.wav"
loop_playback = true

[proxy.queues.support_main.strategy]
mode = "sequential"        # sequential（顺序）或 parallel（全员振铃）
wait_timeout_secs = 20

[[proxy.queues.support_main.strategy.targets]]
uri = "sip:1001@local"
label = "Alice"

[[proxy.queues.support_main.strategy.targets]]
uri = "sip:1002@local"
label = "Bob"

[proxy.queues.support_main.fallback]
redirect = "sip:voicemail@local"
# failure_code = 486
# failure_reason = "No agents available"

[proxy.queues.support_main.voice_prompts]
estimated_wait = "sounds/estimated_wait.wav"
position = "sounds/position.wav"
periodic = "sounds/thank_you.wav"
periodic_interval_secs = 60
```

全局等待音兜底：`[proxy] queue_hold_music = "sounds/moh/kzmusic.wav"`、`voicemail_greeting = "..."`，逐队列配置优先；队列无自带音频时，技能组队列回落内置回铃音，路由队列保持无音。

- 通过路由 `action = "queue"`、`queue = "support_main"` 或呼叫转接 `queue:support` 进入队列。
- 队列转接查询参数：
  - `?target=skillgroup:sales`
  - `?return_app=ivr&return_target=main_menu`（无坐席接听或坐席挂断后返回 IVR）
  - `?overflow_group=support_l2&overflow_after=30&overflow_mode=cumulative&overflow_wait=120`
- 等待语音提示：`estimated_wait`、`position`、`periodic` / `periodic_interval_secs`。
- RWI 队列命令：`queue.enqueue`、`queue.dequeue`、`queue.hold`、`queue.unhold`、`queue.set_priority`、`queue.assign_agent`、`queue.requeue`；事件：`queue.joined`、`queue.position_changed`、`queue.agent_offered`、`queue.agent_connected`、`queue.left`、`queue.wait_timeout`。
- IVR：控制台 IVR Editor 支持树模式与步模式（见 5.7 节）；自带 Trace 调试与诊断页 Web Dialer（DTMF 键盘）。

### 7.2 商业版：Contact Center addon（`rustpbx:cc`）

以下能力属于**独立商业 addon，不在本仓库源码中**，需使用 `docker.cnb.cool/miuda.ai/rustpbx:cc` 镜像并按 `[licenses]` 激活：

- **呼入全链路**：`IVR → 队列 → ACD → Web 坐席 → CSAT 评分`
- **ACD 分配策略**：`LongestIdle`、`LeastAnswered`、`RoundRobin`、`SkillBased`、`Random`；溢出降级链（同组重试 → 备用技能组 → 回 IVR → 语音信箱 → 回呼任务）
- **坐席状态机**：`Offline / Idle / Ringing / Away / Busy / WrapUp`；技能熟练度 1–10、优先级 0–100、Screen Pop 弹屏
- **通话中操作**：Hold、Blind/Attended Transfer、Conference、Listen、Whisper、Barge、Takeover
- **CSAT**：接通坐席且通话 ≥20s、4 小时内去重后进入评分 IVR，DTMF 1–5 分落 `survey_result`
- **CTI OpenAPI**：OpenAPI 3.1.0，75+ REST 端点（`/cc/agents`、`/cc/skill-groups`、`/cc/acd/*`、`/cc/calls/*`、`/cc/supervisor/sessions`、`/cc/stats` 等），Session/HMAC 双认证
- **坐席看板 / 话务壁板（wallboards）**：仓库自带如下界面截图（商业 CC 界面示意）

![呼叫中心报表](../docs/tab_cc.png)

![坐席组](../docs/tab_cc_groups.png)

社区版的 ACD 队列 + RWI + HTTP Router 已经能自建基础呼入中心；需要完整坐席管理、技能组、质检与看板时再上 `cc` 商业版。

---

## 8. 配置逐段详解

### 8.1 加载顺序、密钥引用与生产告警

- 优先 `--conf <path>`；不传时按「当前目录 → exe 目录及上级目录」查找 `config.toml`；都找不到才用内置默认（HTTP `0.0.0.0:8080`、SQLite、SIP `5060`、**无控制台/无测试分机**）。启动日志 `Loading config from: ...` 是最可靠的确认方式。
- 密钥字段（`database_url`、`console.session_secret`、token、trunk 密码、AI key、TURN 凭据等）支持 `env:VAR`、`file:/path`、`literal:`；**缺失或空值 fail fast**，不静默回退。
- 启动与 `check-config` 都会运行 `preflight::production_config_warnings`：弱口令/占位符密钥、`expose_reset_link_dev=true`、非回环 HTTP 且 `secure_cookie=false` 等打印 WARN（告警但不阻断）。
- 通过管理 API 保存的部分设置会写回当前 `--conf` 指向的 TOML 并热更新（`requires_restart: false`）；注意别检查了另一个工作目录下的同名文件。

### 8.2 主要配置段速查

| 段 | 作用 | 关键字段 |
|---|---|---|
| 顶层 | 服务与数据库 | `http_addr`、`database_url`、`log_level`、`log_file`、`log_rotate`、`external_ip`、`auto_external_ip`、`sip_external_ip`、`rtp_start_port/end_port`、`webrtc_port_start/end_port`、`local_networks`、`demo_mode` |
| `[console]` | Web 控制台 | `base_path`、`api_prefix`、`allow_registration`、`require_mfa`、`secure_cookie`、`session_secret`、`static_path`、`bootstrap_admin_username/password`、`api_tokens`、`[console.acl]` |
| `[ami]` | 管理接口 | `allows`（IP/CIDR 白名单）、`ami_path` |
| `[graceful_shutdown]` | 停机排空 | 等待在途通话结束的时长 |
| `[proxy]` | SIP 核心 | `addr`、`udp_port`、`modules`、`registrar_expires`、`ws_handler`、`media_proxy`、`nat_fix`、`queue_hold_music`、`voicemail_greeting`、`max_ring_time`、`trunks_files`、`ice_servers_path` |
| `[[proxy.user_backends]]` | 分机鉴权 | `type = "memory"/"extension"/"database"/"http"/"plain"/"token"/"jwt"`；按顺序查找，完整替换而非追加 |
| `[proxy.trunks.<name>]` | SIP 中继 | `dest`/`backup_dest`、`username/password/auth_username`、`register_enabled`、`codec`、`max_calls/max_cps`、`direction`、`inbound_hosts`、`send_p_asserted_identity`、`header_passthrough`、`profile` |
| `[[proxy.routes]]` | 路由规则 | `priority`、`direction`、`match`、`rewrite`、`action`、`dest`、`select`、`queue`、`app`、`busy_wait`、`disabled` |
| `[proxy.http_router]` | 动态路由 | `url`、`fallback_to_static`、`timeout_ms`、`[headers]` |
| `[proxy.queues.<name>]` | 队列 ACD | `strategy.mode/targets/wait_timeout_secs`、`hold`、`fallback`、`voice_prompts` |
| `[proxy.quality]` | 实时质检 | `enabled`、`url`、`sides`、`start_when`、`receive_timeout_secs`、`headers`、`[parameters]` |
| `[recording]` / `[sipflow]` | 录音与抓包 | `enabled`、`auto_start`、`auto_start_at`、`discard_unanswered`、`type = "local"/"http"/"s3"/"sipflow"`、`root`、`subdirs`、`[sipflow.upload]` |
| `[rwi]` / `[outbound]` | 实时控制与外呼 | `tokens`、`contexts`、`max_connections`、`enabled`、`max_concurrent`、`default_ring_timeout`、`default_answer_timeout` |
| `[[realtime]]` | AI 实时语音预设 | `name`、`url`、`protocol`、`api_key`、`model`、`voice`、`instructions`、`sample_rate`、`hangup_on_disconnect` |
| `[ai]` | AI Provider 目录 | `default_llm/stt/tts`、`allow_tenant_selection`、`llm_providers`、`stt_providers`、`tts_providers` |
| `[campaign]` | AI 外呼侧车 | `enabled`、`database_url`、`outbound_url`、`rwi_ws_url`、`allowed_presets`、`max_concurrent_calls`、`bootstrap_tokens` |
| `[cluster]` | 多节点 | `session_registry_backend = "db"/"memory"/"redis"/"valkey"`、`session_registry_redis_url` |
| `[graceful_shutdown]` / `[rolling]` | 优雅停机与滚动交接 | 停机等待时长、sub-second 端口移交 |

完整选项见 `config.toml.example`（1187 行注释版）与 `docs/config/00-overview_zh.md` ~ `08-sipflow_zh.md`。

### 8.3 网络、NAT 与多出口配置要点

- `external_ip`：写进 SDP `c=`/`o=` 与 ICE 候选的公网 IP；可用 `auto_external_ip = "http://ifconfig.me"` 自动探测（与 `external_ip` 互斥）。
- `sip_external_ip`：写进 SIP Contact 的公网地址；纯 LAN 可设 `sip_contact_always_bind = true`。
- `local_networks`：判定「本地对等体」的 CIDR 列表，空则默认 RFC1918 + 回环。
- `[[network_profile]]`：成组定义 RTP/SDP 与 SIP Contact 设置，在中继上用 `profile = "<id>"` 引用；中继级 `external_ip`/`bind_ip` 优先级更高。
- `media_proxy = "auto"`：按 NAT 情况自动决定是否让 RTP 经 PBX；`all` 强制全程代理（跨 NAT/Overlay 网络、需要录音或质检时常用）；`none`/`bypass` 直连。
- 多节点/容器化时 `session_registry_backend` 选 `redis`/`valkey`/`db`，保证注册与通话可在节点间共享。

---

## 9. 打包、发布与生产部署

### 9.1 本机构建（Windows 原生 MSVC 推荐）

```powershell
# 1) 若改过前端样式，先重建控制台静态资源（需要 Node 22）
cd D:\rustpbx\frontend
npm ci --ignore-scripts --no-audit --no-fund
npm run build
cd D:\rustpbx

# 2) 构建 release（默认 features：console + addon-acme/transcript/archive/observability）
cargo build --release --bin rustpbx --bin sipflow

# 3) 最小无控制台构建 / 商业核心特性构建
cargo build --release --no-default-features --bin rustpbx --bin sipflow
cargo build --release --features commerce --bin rustpbx --bin sipflow

# 4) 自检
.\target\release\rustpbx.exe --version
.\target\release\rustpbx.exe --conf .\config.toml check-config
```

`build.rs` 在 release 构建时自动写入 Git commit/branch/dirty 与版本信息（`-community` 或 `-commerce`）。大型 crate 全量重编若遇 `rustc` 栈溢出，可设 `RUST_MIN_STACK=268435456`、`CARGO_BUILD_JOBS=1`。

### 9.2 可分发目录

```text
rustpbx-pkg/
├── rustpbx.exe / rustpbx          # 主程序
├── sipflow.exe / sipflow          # 可选，仅远端采集模式需要
├── config.toml                    # 生产配置，禁止弱口令，密钥用 env:/file:
├── static/                        # console.css、vendor/、phone.html 等
├── templates/                     # 控制台模板
├── locales/                       # 多语言文件
├── config/sounds/                 # 语音提示音
└── （启用社区 addon 时）static/{acme,transcript,queue}/、templates/{acme,archive,queue,transcript}/
```

`src/app.rs` 静态资源优先读工作目录的 `static/`，找不到才回退编译期路径；**生产包必须带齐资源目录**，否则控制台会出现样式/页面缺失。数据库文件默认相对工作目录（如 `rustpbx.sqlite3`），因此 `WorkingDirectory` 必须固定且可写。

### 9.3 交叉编译

```bash
# Linux amd64 / arm64（使用 Cross.toml 指定镜像）
cross build --release --target x86_64-unknown-linux-gnu --bin rustpbx --bin sipflow
cross build --release --target aarch64-unknown-linux-gnu --bin rustpbx --bin sipflow

# 从 Linux/macOS 交叉编译 Windows x64
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu --bin rustpbx --bin sipflow
```

### 9.4 Docker 镜像与 Compose

`Dockerfile` 多阶段：Node 22 构建控制台资源 → `debian:trixie-slim` 运行阶段；**二进制由外部 `bin/amd64/`、`bin/arm64/` 提供，纯 Docker 内不编译 Rust**。

```bash
# 本地构建 amd64 镜像
cross build --release --target x86_64-unknown-linux-gnu --bin rustpbx --bin sipflow
mkdir -p bin/amd64 && cp target/x86_64-unknown-linux-gnu/release/{rustpbx,sipflow} bin/amd64/
docker build -t rustpbx:local .

# 官方镜像运行（--net host 便于直接暴露 SIP/RTP 端口）
mkdir -p /srv/rustpbx && cd /srv/rustpbx
docker run -d --name rustpbx --net host \
  -v "$(pwd)/config.toml:/app/config.toml" \
  ghcr.io/restsend/rustpbx:latest --conf /app/config.toml

# 首次创建/重置管理员（执行完退出）
docker exec rustpbx /app/rustpbx --conf /app/config.toml \
  --super-username admin --super-password '<强密码>'
```

典型 `docker-compose.yaml`（生产要点：密钥走 `.env`、AMI 不裸露、RTP 端口映射、数据卷持久化）：

```yaml
services:
  rustpbx:
    image: ghcr.io/restsend/rustpbx:latest
    container_name: rustpbx
    network_mode: host          # 或桥接并显式映射 UDP 15060 与 RTP 端口段
    restart: unless-stopped
    environment:
      LITELLM_MASTER_KEY: ""    # 本项无需，仅示意 env: 注入方式；按实际 config.toml 填
    volumes:
      - ./config.toml:/app/config.toml:ro
      - ./data:/app/data
      - ./config/sounds:/app/config/sounds:ro
    command: ["--conf", "/app/config.toml"]
```

> 上面 `environment` 仅示意「通过环境变量注入 `env:` 引用的密钥」，实际变量名由你的 `config.toml` 决定（例如 `env:TRUNK_PASSWORD` 对应 `TRUNK_PASSWORD`）；不要把密钥写进镜像或提交到 Git。

CI（`.github/workflows/docker-image.yml`）在 push 到 `main` 且提交信息含 `[latest]` 或手动触发时构建推送多架构社区镜像；商业/批发/CC 镜像由外部发行仓库发布。仓库另有 `.github/workflows/release.yml` 处理发布构建，**但尚无常驻的自动化签名工作流**，分发前建议自行校验 SHA-256。

### 9.5 systemd 部署与 Nginx 反代

```ini
# /etc/systemd/system/rustpbx.service
[Unit]
Description=RustPBX SIP Server
After=network-online.target postgresql.service
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=/opt/rustpbx
ExecStart=/opt/rustpbx/rustpbx --conf /opt/rustpbx/config.toml
Restart=on-failure
RestartSec=3
KillSignal=SIGTERM
TimeoutStopSec=3600
Environment=RUST_LOG=info

[Install]
WantedBy=multi-user.target
```

```bash
./rustpbx --conf config.toml check-config
./rustpbx --conf config.toml --super-username admin --super-password '<强密码>'
systemctl daemon-reload && systemctl enable --now rustpbx
curl -fsS http://127.0.0.1:18080/ami/v1/health
journalctl -u rustpbx -f
```

前置 Nginx 提供 HTTPS 与控制台访问控制（SIP/RTP 仍直连 PBX，不经过 Nginx）：

```nginx
server {
    listen 443 ssl http2;
    server_name pbx.example.com;
    ssl_certificate     /etc/letsencrypt/live/pbx.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/pbx.example.com/privkey.pem;

    # 管理接口只允许内网运维 IP
    location /ami/ {
        allow 10.0.0.0/8;
        deny all;
        proxy_pass http://127.0.0.1:18080;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
    }

    location / {
        proxy_pass http://127.0.0.1:18080;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";   # WebSocket: /ws、/rwi/v1
        proxy_read_timeout 3600s;
    }
}
```

配合 `[console] secure_cookie = true`、`[console.acl]` 与 `[ami] allows = ["127.0.0.1", "::1"]`。内网穿透临时演示可用 `orbien` 之类隧道，但**生产不要公网裸奔管理面**。

### 9.6 TLS / ACME 与证书热加载

社区 addon `addon-acme` 支持 ACME 自动签发与证书热加载；也可使用自有证书配置 SIP TLS / WSS / HTTPS。导出命令 `scripts/tls_drill.sh` 用于证书与 TLS 演练；`demo_mode = true` 时 ACME 会跳过证书校验，**仅限演示，生产必须关闭**。

### 9.7 发布前门禁

```bash
cargo check --no-default-features && cargo check
cargo build --release --bin rustpbx --bin sipflow
RUST_MIN_STACK=33554432 cargo test --workspace --lib
RUST_MIN_STACK=33554432 cargo test --test e2e_core -- --test-threads=4
cargo run -p rustpbx-testkit --bin rustpbx-testkit -- gate --allow-unverified
./target/release/rustpbx --conf config.toml.example check-config
```

---

## 10. 运维、监控、安全与排障

### 10.1 日常命令表

| 目的 | 命令 |
|---|---|
| 启动（自动加载 `config.toml`、初始化数据库/管理员） | `.\target\release\rustpbx.exe` |
| 显式指定配置启动 | `.\target\release\rustpbx.exe --conf .\config.toml` |
| 校验配置/端口 | `.\target\release\rustpbx.exe --conf .\config.toml check-config` |
| 强制创建/重置控制台管理员 | `.\target\release\rustpbx.exe --conf .\config.toml --super-username admin --super-password <新密码>` |
| 打印数据库 DDL | `.\target\release\rustpbx.exe --conf .\config.toml dump`（`--database-url` 可覆盖库连接） |
| 启动（跳过迁移） | `.\target\release\rustpbx.exe --conf .\config.toml --skip-migrate` |
| 健康检查 | `curl.exe http://127.0.0.1:18080/ami/v1/health` |
| 热重载 | `POST /ami/v1/reload/{trunks,routes,acl,app,queues,ivr,console_acl}` |
| 活动对话 / 强制挂断 | `GET /ami/v1/dialogs`、`POST /ami/v1/hangup/{id}` |
| 优雅停机 | `Ctrl+C` / SIGTERM / `POST /ami/v1/shutdown`（进入 drain，等待在途通话结束） |
| 独立采集端（仅 `type="remote"`） | `.\target\release\sipflow.exe --port 3000 --http-port 3001 --root .\data\sipflow` |
| 采集端检查 | `curl.exe http://127.0.0.1:3001/health`、`/flow?callid=...`、`/media?callid=... -o call.wav` |

### 10.2 监控与指标

- **Prometheus**：`GET /metrics`；控制台 [指标页](../docs/screenshots/metrics.png) 展示 Uptime、版本/Edition、Active Calls、Active SIP Dialogs、Call Utilization，以及 `dialogs_active`、`registrations_active`、`registrations_total`、`registrations_succeeded`、`registrations_failed` 等。
- **Grafana**：导入 `docs/grafana/rustpbx-overview.json`。
- **CDR 质量与简化 MOS**：见 `docs/observability_zh.md`。
- **`/ami/v1/health`**：返回 locator、sipserver、trunks、dialogs 计数，适合做存活探针；注意受 `[ami] allows` 保护，Prometheus 抓取应走 `/metrics` 或放行采集机 IP。

![指标页](../docs/screenshots/metrics.png)

![设置页](../docs/screenshots/settings.png)
- **告警建议**：注册失败率突增、活跃对话数长期为 0（但应有话务）、Trunk 并发/CPS 触顶、CDR 写入失败、磁盘剩余低于 20%、Campaign 弃呼率超过阈值。

### 10.3 演练脚本清单

| 主题 | 脚本 |
|---|---|
| 备份与恢复演练 | `scripts/backup_restore_drill.sh` |
| TLS / 证书热加载演练 | `scripts/tls_drill.sh`、`scripts/tls_reload_drill.py` |
| 外部 SIP 互通矩阵 | `scripts/run_interop_matrix.sh` |
| 多节点集群冒烟 | `scripts/cluster_multinode_smoke.sh` |
| 性能基线 / 长稳 soak | `scripts/run_perf_sipp.sh`、`scripts/soak_sipp.py` |
| 对话滚动接管 | `scripts/dialog_takeover_drill.py`、`scripts/rolling_container_smoke.sh` |
| Campaign 外呼回环验收 | `scripts/campaign_outbound_loopback.sh` |
| Redis 定位器/快照/Lua 集成 | `scripts/run_redis_locator_integration.sh`、`run_redis_snapshot_integration.sh`、`run_redis_lua_integration.sh`、`run_redis_matrix.sh` |
| PostgreSQL 集成 | `scripts/run_postgres_integration.sh` |
| Vault 开发集成 | `scripts/run_vault_dev_integration.sh` |
| SIPREC 模拟 | `scripts/siprec_sipp_mock.sh` |
| 中继租约演练 | `scripts/trunk_lease_drill.py` |

生产就绪状态总表见 `docs/production-readiness_zh.md`（明确区分「已验证 / 待复验 / 需外部环境」）。

### 10.4 备份与恢复

1. 备份内容：数据库（SQLite 文件需停机或用在线备份 API；PostgreSQL 用 `pg_dump`）、`config.toml` 与密钥文件、录音与 SipFlow 目录、静态资源/自定义提示音。
2. 恢复演练：`scripts/backup_restore_drill.sh`，验证恢复后分机、Trunk、路由、CDR 与录音引用一致。
3. 升级数据库：启动新版本时自动执行未应用迁移并记入 `seaql_migrations`；**多实例升级先只启一个新版本实例完成迁移，再启动其他实例**；升级前必备份数据库与 TOML。部分迁移的 `down()` 不删列，回退应用镜像不等于数据库自动回滚，需使用升级前备份。

### 10.5 对外暴露前的安全清单（12 条）

1. 删除 `memory` 测试分机 `bob`/`alice`，改掉 `bootstrap_admin_*` 明文密码或改用 `env:`/`file:`，设置 `[console] session_secret`。
2. 控制台不要裸露公网：前置 HTTPS 反代 + `[console] secure_cookie = true` + `[console.acl]`；`[ami] allows` 收紧到本机/内网（在线实例从公网访问 `/ami/v1/health` 返回 `Access denied` 即为正确配置）。
3. 关闭 `demo_mode`，清理 `expose_reset_link_dev=true` 等开发选项。
4. 开启 SIP TLS/SRTP，ACME 自动证书或自有证书 + 热加载。
5. 防火墙最小化：仅放行必要 SIP、HTTP(S)、RTP 端口；云服务器安全组同步收紧。
6. 所有密钥用 `env:`/`file:` 注入并限制文件权限（600），按 `docs/production-secrets-and-rotation_zh.md` 建立轮换机制。
7. Campaign token 用强随机值，生产禁用示例 `bootstrap_tokens`；记录审计日志并定期核查 `/admin/audit`。
8. 外呼主叫报备、DNC、呼叫时段、录音告知与留存清理就位。
9. `[rwi.tokens]` 按最小权限分配 scope（`call.control`、`queue.control`、`supervisor.control`、`media.stream`），生产用 `wss://`。
10. Trunk `inbound_hosts` 白名单 + `header_passthrough` 白名单，避免透传内部敏感头。
11. 定期离线备份并实际演练恢复；录音与 CDR 按 `retention_days` 合规清理。
12. 上游 Provider（AI/LLM/ASR/TTS、SIP 线路）的商业条款、数据出境与隐私合规单独评估。

### 10.6 常见问题排查总表

| 现象 | 原因与处理 |
|---|---|
| `Configuration validation failed: http_addr: Address 0.0.0.0:18080 is unavailable` | 端口占用；`netstat -ano \| findstr :18080` 找 PID 结束或改 `http_addr` |
| `/console/login` 404 | 未找到 `config.toml`（用了内置默认）或缺少 `[console]` 段；检查启动日志 `Loading config from:` |
| 控制台登录失败/忘记密码 | 用 `--super-username admin --super-password <新密码>` 重置；注意 bootstrap 不覆盖已有账号 |
| 注册 401/403 | 密码错、Domain/端口错、分机 `login_disabled`、后端未加载；看日志区分 `missing`/`BadCredentials`/`UnknownUser` |
| 注册 408/超时 | 防火墙未放行 UDP 15060、手机填了 `127.0.0.1`、Wi-Fi AP 隔离 |
| 网页电话 Register 无反应 | 浏览器禁麦（非 localhost 的 HTTP）、WS 地址写错；用 `/static/phone.html` + `ws://127.0.0.1:18080/ws` |
| 接通但无声 / 单向无声 | 未设置 `external_ip`/`sip_external_ip`、RTP 端口未放行、编解码与运营商不一致（不做商业编码转码）、`nat_fix`/`media_proxy` 不当 |
| 拨号立即 403/404 | 路由 `to.user` 正则不匹配、`dest` 与 Trunk 名不一致、Trunk `disabled`；用 Diagnostics → Route Evaluate |
| 运营商 401/403 | Trunk 认证凭据/IP 白名单错、主叫号码未报备 |
| 运营商 404/484 | 被叫号码格式不符，在路由 `rewrite` 补 `0`/`0086`/`+86` |
| 488 Not Acceptable Here | 编解码协商失败，对齐 `codec` |
| AI 外呼接通后无 AI 语音 | `[[realtime]].name` 不在 `[campaign].allowed_presets`、`api_key` 无效、`protocol` 与服务端不匹配、查看 `flow.v1` 的 `preset` |
| Campaign 启动 400 | `engine` 非 `realtime`、缺话术/流程版本、模板变量缺失（不填空串）、`preset` 不在白名单、目标数为 0 |
| Campaign 多实例异常 | 调度器运行态在进程内；按单实例部署或先改造共享运行态 |
| 录音/CDR 缺失 | 检查 `[recording] enabled`、`[callrecord]`、`[sipflow]` 存储配置与磁盘空间 |
| HTTP Router 失败后呼叫中断 | 检查 `fallback_to_static = true`、`timeout_ms` 与业务服务可用性 |
| 数据库错误 | `database_url` 不可达或目录不可写；迁移失败先看启动日志具体 DDL 错误 |
| 外部访问 `/ami/v1/health` 返回 Access denied | `[ami] allows` 白名单生效；从内网/本机访问或按需放行监控机 IP |

**SIP 状态码速查**：`401/407` 鉴权挑战 → 查密码/realm/后端；`403` 禁止 → ACL/主叫未报备；`404` 未找到 → 路由/号码格式；`408` 请求超时 → 网络/防火墙；`480` 暂时不可用 → 分机未注册；`486` 忙 → 分机忙或队列无坐席；`488` 不可接受 → 编码不匹配；`500` 服务器内部错误 → 路由目标/中继配置错误；`603` 拒绝 → 被叫挂断/DNC。

---

## 11. 术语表与仓库延伸阅读索引

### 11.1 术语表

| 术语 | 含义 |
|---|---|
| **B2BUA** | Back-to-Back User Agent，终结 A-leg 并重建 B-leg 的 SIP 实体，RustPBX 的核心工作模式 |
| **A-leg / B-leg** | 主叫腿 / 被叫腿；RustPBX 对两腿独立控制媒体、录音与信令 |
| **Trunk / DID** | 运营商 SIP 中继 / 中继持有的入站号码 |
| **Locator** | 注册绑定表，记录分机当前 Contact、传输与在线状态 |
| **RWI** | Real-time WebSocket Interface，通话内 JSON 命令与事件接口 |
| **AMI** | Administration Management Interface，`/ami/v1/*` 运维接口 |
| **CDR** | Call Detail Record，通话详细记录 |
| **SipFlow** | SIP 信令与 RTP 抓包/梯形时序图 |
| **ACD / IVR / AMD** | 自动呼叫分配 / 交互式语音应答 / 答录机识别 |
| **DNC / CPS / Pacing** | 免打扰名单 / 每秒呼叫数 / 外呼节奏控制 |
| **early media** | 183 带 SDP 的早期媒体（回铃音、振铃段录音） |
| **camp-on** | 忙时等待，分机 486 时保持主叫并周期重拨 |

### 11.2 仓库内延伸阅读

| 主题 | 文档 |
|---|---|
| 总览与快速上手 | `README.md`、`docs/local-trial-manual_zh.md`、`docs/operation-manual_zh.md`、`docs/configuration_zh.md` |
| 系统架构 | `docs/architecture_zh.md` |
| 配置全解 | `docs/config/00-overview_zh.md` ~ `08-sipflow_zh.md`、`config.toml.example`（1187 行） |
| 外呼与 Trunk | `docs/outbound-setup_zh.md`、`docs/trunk-retry.md`、`docs/config/04-routing_zh.md`、`05-trunks-queues_zh.md` |
| AI 外呼 / Campaign | `docs/campaign-ai-outbound-plan_zh.md`（含 §13 业界对标）、`docs/campaign-runtime-semantics_zh.md` |
| IVR / 步模式 | `docs/ivr_editor_step_mode.md`、`docs/ivr_step_protocol_zh.md`、`examples/unified_ivr_provider.py` |
| 控制接口 | `docs/api_integration_guide_zh.md`、`docs/rwi_zh.md`、`docs/rwi_events_reference.md`、`docs/api/openapi.json` |
| 呼叫中心 / 集群 / 安全 | `docs/product_intro_cc.html`、`docs/cluster-multi-node_zh.md`、`docs/production-secrets-and-rotation_zh.md`、`docs/field_cipher.md` |
| 打包与运维 | `docs/packaging-release_zh.md`、`docs/production-readiness_zh.md`、`docs/backup-restore_zh.md`、`docs/tls-deployment_zh.md`、`docs/testing_zh.md` |

---

> 本教程基于 2026-12-31 时点的 `D:\rustpbx` 增强发行版 v1.0.0（fork 基点：RustPBX v0.5.2）工作区核对，并附对在线实例 <http://101.35.214.198:18080/console/> 的实测登录页截图。再创作归属与商标边界见 [NOTICE](../NOTICE)，版本沿革见 [CHANGELOG](../CHANGELOG.md)。商业 addon（Commerce / Wholesale / Contact Center）以对应发行包实际行为为准。

