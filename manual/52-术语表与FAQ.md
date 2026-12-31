# 52 · 术语表、FAQ 与延伸阅读

> 零基础请先读 [00-零基础入门与术语.md](00-零基础入门与术语.md) 的大白话讲解；本册提供中英术语对照、按场景 FAQ 与仓库延伸阅读索引。
> 回到 [分册总索引](README.md)。

---

## 52.1 中英术语对照

| 中文 | 英文 / 缩写 | 含义 |
|---|---|---|
| 背靠背用户代理 | **B2BUA** | 终结 A-leg 并重建 B-leg 的 SIP 实体，RustPBX 的核心工作模式 |
| 主叫腿 / 被叫腿 | **A-leg / B-leg** | RustPBX 对两腿独立控制媒体、录音与信令 |
| 中继 / 入站号码 | **Trunk / DID** | 运营商 SIP 中继 / 中继持有的入站号码 |
| 定位器 | **Locator** | 注册绑定表，记录分机当前 Contact、传输与在线状态 |
| 实时 WebSocket 接口 | **RWI** | Real-time WebSocket Interface，通话内 JSON 命令与事件接口 |
| 管理接口 | **AMI** | `/ami/v1/*` 运维接口（兼容 Asterisk Manager Interface 命名） |
| 通话详单 | **CDR** | Call Detail Record，通话详细记录 |
| 信令抓包 | **SipFlow** | SIP 信令与 RTP 抓包/梯形时序图 |
| 自动呼叫分配 / 语音菜单 / 答录机识别 | **ACD / IVR / AMD** | 排队分机 / 按键菜单 /  answering machine detection |
| 免打扰名单 / 每秒呼叫数 / 外呼节奏 | **DNC / CPS / Pacing** | 合规退订 / 速率限流 / 预测式并发控制 |
| 早期媒体 | **early media** | 183 带 SDP 的早期媒体（回铃音、振铃段录音） |
| 忙时等待 | **camp-on** | 分机 486 时保持主叫并周期重拨 |
| 会话发起协议 / 会话描述 / 实时传输 | **SIP / SDP / RTP** | 信令 / 声音参数 / 音频包 |
| 双音多频 | **DTMF** | 电话按键音 |
| 用户名密码摘要认证 | **Digest Auth** | SIP 401/407 挑战-响应认证 |
| 网络地址转换 | **NAT** | 内外网地址映射，常导致「能通没声」 |
| 浏览器实时通信 | **WebRTC** | 浏览器内直接语音/视频，需 ICE/STUN/TURN |
| 服务端事件推送 | **SSE** | Server-Sent Events，单向事件流 |
| 反向 HTTP 回调 | **Webhook** | PBX 主动 POST 到你的服务 |
| 整数微单位 | **micros** | 计费最小单位，`1 元 = 1,000,000 micros` |
| 租户 / 平台租户 | **Tenant / PLATFORM_TENANT_ID** | 客户公司 / 固定 `tenant_id=1` |
| 计费中介 / 对账 | **Mediation** | CDR 冻结、费率计算、导出对账 |

---

## 52.2 按场景 FAQ

### 安装与启动

| 问题 | 答案与跳转 |
|---|---|
| `check-config` 报端口被占用怎么办？ | `netstat -ano \| findstr :18080` 找 PID，`taskkill /PID <PID> /F`，或改 `http_addr` / `[proxy] udp_port` / RTP 端口范围。见 [20](20-系统搭建与配置手册.md) |
| 启动日志第一行为什么重要？ | 它打印 `Loading config from: ...`，排障先确认加载的是你以为的那份配置 |
| 从公网访问 `/ami/v1/health` 返回 `Access denied`？ | `[ami] allows` IP 白名单收紧的**预期行为**；放行采集机 IP 或走本机/内网访问。见 [21](21-运维监控安全与排障.md) |
| Windows 防火墙要放行哪些端口？ | UDP 15060（SIP）、UDP 20000–20100（RTP 示例范围）、TCP 18080（HTTP/HTTPS 按实际配置）。见 [10](10-常用功能使用手册.md) |

### 分机与通话

| 问题 | 答案与跳转 |
|---|---|
| 软电话注册不上？ | 查 IP/端口（手机不能用 `127.0.0.1`）、账号密码、UDP 15060 防火墙、`login_disabled`、定位器在线数。见 [10](10-常用功能使用手册.md) |
| 能打通但没声音？ | 多半 NAT/RTP 被拦：放行 RTP 端口段，设置 `external_ip` / `sip_external_ip`，查看 CDR SIP Flow 的 SDP `c=`/`m=`。见 [30](30-专题-外呼配置与使用.md) |
| 网页电话不能开麦？ | 浏览器仅允许安全上下文用麦；用 `http://127.0.0.1` 或给页面套 HTTPS。见 [37](37-专题-其他配置.md) |
| CDR 里 `{id}` 为什么不能用 Call-ID？ | `{id}` 是数据库数值主键，不是 SIP Call-ID；可用 `/api/call-records/by-session/{session_id}/artifacts` 按会话查。见 [50](50-API与接口速查.md) |

### 外呼与 AI

| 问题 | 答案与跳转 |
|---|---|
| 呼外线要配哪几样？ | SIP Trunk + 呼出路由 + 主叫改写 + NAT/RTP 防火墙。见 [30](30-专题-外呼配置与使用.md) |
| 怎么和 FreeSWITCH / Asterisk 等其他交换机对接？ | 用双向 IP 中继或注册级联：两边各建 Trunk + 入/出局路由，对齐号码前缀、编码、NAT 与 IP 白名单，自定义头需显式 `header_passthrough`。见 [38](38-专题-对接其他交换机与SIP互联.md) |
| HTTP Router 超时会怎样？ | `fallback_to_static = true` 时回退静态路由；否则按 SIP 500 失败。见 [40](40-二开对接指南.md) |
| AI 外呼接通后没声音？ | 查 `preset` 是否在 `[[realtime]].name` 与 `[campaign].allowed_presets`、上游 URL/凭据、网络。见 [31](31-专题-AI外呼配置与使用.md) |
| 话术编译报变量缺失？ | 名单 `vars_json` 缺 `{{变量}}` 对应键；编译器**不填空串**，直接报错。见 [32](32-专题-话术与流程配置.md) |
| 能不能起多个 Campaign 实例？ | 当前按**单实例**部署，调度器运行态在进程内；多实例需按 `docs/campaign-runtime-semantics_zh.md` §3 改造。见 [31](31-专题-AI外呼配置与使用.md) |

### 呼叫中心、IVR、租户计费

| 问题 | 答案与跳转 |
|---|---|
| 社区版有没有呼叫中心？ | 有 `[proxy.queues]` ACD 队列 + 步模式 IVR；坐席/技能组/监听强插/CSAT 等完整 CC 在商业版 `rustpbx:cc`。见 [34](34-专题-呼叫中心配置与使用.md) |
| IVR 播完欢迎语按键无反应？ | 前一步是不可打断 `prompt`，DTMF 被过滤；改用 `dtmf_menu` 或 `collect_dtmf`。见 [33](33-专题-IVR配置与使用.md) |
| 两个租户能用同一个分机号吗？ | 配 `sip_domain` 后可以（`1001@acme.example`）；同号跨租户且无域名时 **fail-closed 拒绝**。见 [35](35-专题-租户与计费.md) |
| 计费 webhook 收到重复投递怎么办？ | 正常现象：先 HMAC-SHA256 验签，再以 `x-rustpbx-delivery` 幂等去重并返回 2xx。见 [35](35-专题-租户与计费.md) §35.7 |
| 请求体里传 `tenant_id` 有效吗？ | Campaign / Billing 接口的租户身份只来自 token，请求参数 `tenant_id` 一律无效或被拒绝。见 [35](35-专题-租户与计费.md) |

---

## 52.3 仓库内延伸阅读

| 主题 | 文档 |
|---|---|
| 总览与快速上手 | `README.md`、`docs/local-trial-manual_zh.md`、`docs/operation-manual_zh.md`、`docs/configuration_zh.md` |
| 系统架构 | `docs/architecture_zh.md` |
| 配置全解 | `docs/config/00-overview_zh.md` ~ `08-sipflow_zh.md`、`config.toml.example`（1187 行） |
| 外呼与 Trunk | `docs/outbound-setup_zh.md`、`docs/trunk-retry.md`、`docs/config/04-routing_zh.md`、`05-trunks-queues_zh.md` |
| 交换机互联与互通矩阵 | `docs/interop-matrix_zh.md`、`docs/long-tail-protocols_zh.md`、`docs/remaining-todo-guide_zh.md`（第 7 项）、`docs/open-source-integration-plan_zh.md` |
| AI 外呼 / Campaign | `docs/campaign-ai-outbound-plan_zh.md`（含 §13 业界对标）、`docs/campaign-runtime-semantics_zh.md` |
| IVR / 步模式 | `docs/ivr_editor_step_mode.md`、`docs/ivr_step_protocol_zh.md`、`examples/unified_ivr_provider.py` |
| 控制接口 | `docs/api_integration_guide_zh.md`、`docs/rwi_zh.md`、`docs/rwi_events_reference.md`、`docs/api/openapi.json` |
| 租户 / 计费 / 安全 | `docs/tenant-saas_zh.md`、`docs/billing-mediation-contract_zh.md`、`docs/production-secrets-and-rotation_zh.md`、`docs/field_cipher.md` |
| 呼叫中心 / 集群 | `docs/product_intro_cc.html`、`docs/cluster-multi-node_zh.md`、`docs/rolling-handover.md` |
| 打包、测试与运维 | `docs/packaging-release_zh.md`、`docs/production-readiness_zh.md`、`docs/backup-restore_zh.md`、`docs/tls-deployment_zh.md`、`docs/testing_zh.md`、`docs/observability_zh.md` |
| 单卷原版教程 | [RustPBX完整教程_zh.md](RustPBX完整教程_zh.md) |

---

> 本套手册基于 2026-12-31 时点的 `D:\rustpbx` 增强发行版 v1.0.0（fork 基点：RustPBX v0.5.2）工作区核对，并附对在线实例 <http://101.35.214.198:18080/console/> 的实测登录页截图。再创作声明见 [NOTICE](../NOTICE)。商业 addon（Commerce / Wholesale / Contact Center）以对应发行包实际行为为准。
