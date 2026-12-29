# RustPBX 代码解析与 siphon SIP/RTP 实现质量对比

> 日期：2026-12-15  
> 分析对象：`d:/rustpbx`（v0.5.2，commit `abbc8352`）与 `d:/siphon-pbx`（v1.0.14）。  
> 目标：解释两边核心功能的实现边界，并回答“SIP/RTP 实现质量哪个更好”。  
> 本文是只读代码分析，不修改任何项目代码；行号基于当前 checkout，后续提交需复核。

---

## 0. 证据边界

这一点很重要，直接影响结论：

- **RustPBX**：当前仓库能看到 SIP 代理、RTP/媒体、WebRTC、RWI、CDR、Console、IVR 等核心实现源码。
- **siphon**：`siphon-pbx` 仓库是**控制器**，不是 SIP/RTP 服务器本身。真正的 SIP 栈来自外部镜像 `siphon-sip:1.23.3`，媒体来自外部镜像 `siphon-rtp:1.3.0`；本仓库只能看到控制面协议、配置渲染、verb 调用、事件消费和测试约束，不能直接审计 `siphon-sip`/`siphon-rtp` 内部源码。

证据：

```text
README.md:9-13
README.md:26-34
deploy/docker-compose.telephony.yml:293-295
deploy/docker-compose.telephony.yml:353-355
```

所以本文的“质量”分两种：

1. **内核实现质量**：能否直接看到并改造 SIP/RTP 代码。
2. **集成/平台质量**：控制面、租户、路由、AI、CDR、运维和审计是否完整。

另外，本文只做了本机初步实测（见第 8 节），没有做生产基准或双系统横向压测，因此**不判断生产吞吐、延迟和稳定性谁绝对更高**。

---

## 1. 一句话结论

**如果只看 SIP/RTP PBX 内核，RustPBX 更完整、更直接、更适合二次开发；如果看多租户 SaaS 控制面、AI 外呼编排和企业级运营，siphon 更成熟。**

拆开说：

| 维度 | 更胜一筹 | 原因 |
|---|---|---|
| SIP 栈源码可见性 | RustPBX | SIP server、模块链、注册、鉴权、路由、transport 都在仓库内 |
| RTP/媒体源码可见性 | RustPBX | `rustpbx-media`、`rustpbx-sipflow` 在仓库内 |
| PBX 功能广度 | RustPBX | SIP+RTP+RWI+IVR+Queue 执行层+录音+Console+外呼 API 一体化 |
| 多租户/SaaS 控制面 | siphon | operator/organisation、scope、审计、配额、CDR delivery 是主设计 |
| AI 外呼产品化 | siphon | voice bot 是一等公民，flow 里可直接编排 |
| AI 可编程底层 | RustPBX | realtime WebSocket、RWI、webhook、原始 PCM 桥接更底层 |
| 部署复杂度 | RustPBX | 单进程/单容器即可跑完整 PBX |
| 企业运维复杂度 | siphon | 组件多但边界清晰，适合多组织平台化部署 |
| 社区版可审计性 | RustPBX | MIT 核心较完整；siphon 的 sip/rtp 核心不在仓库内 |

---

## 2. 架构对比

### 2.1 RustPBX：内核型单体 PBX

RustPBX 是“一个进程里装了 PBX 全套能力”的形态：

```text
SIP transport / proxy modules
        ↓
routing / registrar / auth / trunk
        ↓
call session
        ↓
rustpbx-media (RTP / WebRTC / 录音 / 混音)
        ↓
RWI / webhook / outbound / realtime AI
```

启动入口非常薄：

```text
d:/rustpbx/src/bin/rustpbx.rs:1-5
```

真正装配在：

```text
d:/rustpbx/src/builder/mod.rs:76-86
d:/rustpbx/src/builder/mod.rs:173-239
d:/rustpbx/src/builder/mod.rs:584-591
```

SIP server 的模块链在 `app.rs` 注册：

```text
d:/rustpbx/src/app.rs:635-710
```

对应模块：

```text
acl / auth / presence / registrar / call
```

媒体侧独立成 workspace crate，并明确“零 SIP 依赖”：

```text
d:/rustpbx/crates/rustpbx-media/src/lib.rs:1-5
```

这是 RustPBX 的优点：**SIP 和媒体在一个产品里闭环，但仍然做了 crate 级边界拆分**。

### 2.2 siphon：控制面 + 外部 SIP/RTP 引擎

siphon 的形态是：

```text
browser / API
    ↓
siphon-pbx (control plane / flow engine / API / UI / persistence)
    ↓ siphon-control.v1 WebSocket
siphon-sip (stock release image)
    ↓
siphon-rtp (media engine)
    ↓
Postgres
```

官方 README 明确写了这条链路：

```text
README.md:24-34
```

`siphon-sip` 跑原版镜像，不写路由脚本：

```text
deploy/docker-compose.telephony.yml:293-315
docs/architecture.md:36-38
```

siphon-pbx 自己定位为 controller：

```text
源码解析.md:8-27
crates/siphon-pbx-control/src/lib.rs:1-7
```

这是 siphon 的优点：**控制面和媒体面彻底解耦，PBX 业务不绑死 SIP 实现细节**。代价是必须接受外部镜像版本、控制面协议和更复杂的部署。

---

## 3. SIP 实现质量对比

### 3.1 RustPBX：源码完整、模块化、功能面广

RustPBX 的 SIP server 有完整的 transport 和模块链：

- UDP：`d:/rustpbx/src/proxy/server.rs:865-933`
- TCP：`d:/rustpbx/src/proxy/server.rs:937-946`
- TLS：`d:/rustpbx/src/proxy/server.rs:954-1037`
- WebSocket：`d:/rustpbx/src/proxy/server.rs:1039-1048`

模块 trait 和生命周期：

```text
d:/rustpbx/src/proxy/mod.rs:48-73
d:/rustpbx/src/proxy/server.rs:1588-1645
```

鉴权：

```text
d:/rustpbx/src/proxy/auth.rs:79
d:/rustpbx/src/proxy/auth.rs:210
d:/rustpbx/src/proxy/auth.rs:325-406
```

注册：

```text
d:/rustpbx/src/proxy/registrar.rs:404
d:/rustpbx/src/proxy/registrar.rs:195-349
d:/rustpbx/src/proxy/registrar.rs:489-602
```

路由：

```text
d:/rustpbx/src/proxy/routing/stack.rs:55-61
d:/rustpbx/src/proxy/routing/matcher.rs:142
d:/rustpbx/src/proxy/routing/matcher.rs:257-394
d:/rustpbx/src/proxy/routing/http.rs:258
d:/rustpbx/src/proxy/routing/http.rs:312-420
```

外呼：

```text
d:/rustpbx/src/outbound/mod.rs:1-13
d:/rustpbx/src/outbound/api.rs:60-131
d:/rustpbx/src/handler/ami.rs:60-70
```

RWI 控制命令：

```text
d:/rustpbx/src/rwi/session.rs:60-189
d:/rustpbx/src/rwi/processor.rs:261
d:/rustpbx/src/rwi/processor.rs:345-723
```

质量判断：

- **优点**：SIP 能力全栈可见、配置驱动、路由栈分层、支持 HTTP webhook 路由、注册后端可插拔、外呼/RWI 一体化。
- **优点**：可直接改 SIP 层行为，不需要等上游镜像发布。
- **风险**：几个核心文件非常大，例如 `proxy/proxy_call/sip_session/session.rs` 约 1.9 万行、`proxy/server.rs` 约 3500 行、`config.rs` 约 4900 行，维护成本很高。
- **风险**：reload 依赖端口真正释放，源码注释承认有 lingering transport holder 场景，超时会 `exit(0)` 交 supervisor 处理：`d:/rustpbx/src/builder/mod.rs:756-772`。

### 3.2 siphon：控制面质量高，但 SIP 内核不可直接审计

siphon 的 SIP 栈不在本仓库内。本仓库负责：

1. 连接控制面：

```text
crates/siphon-pbx-control/src/supervisor.rs:65-106
```

2. 接收来话 handover：

```text
crates/siphon-pbx-control/src/incoming.rs:1-5
crates/siphon-pbx-control/src/supervisor.rs:283-301
```

3. 解析 flow 并统一做组织闸门：

```text
crates/siphon-pbx-control/src/resolve.rs:681
crates/siphon-pbx-control/src/resolve.rs:885
crates/siphon-pbx-control/src/resolve.rs:1949-1985
```

4. 把 flow 决策转成 verb：

```text
crates/siphon-pbx-control/src/live.rs:82-98
```

5. REGISTER 通过最小脚本补当前上游缺口：

```text
deploy/siphon-sip/pbx_register.py:1-23
crates/siphon-pbx-core/src/siphon_sip.rs:24-32
crates/siphon-pbx-control/src/registration_sync.rs:1-29
```

质量判断：

- **优点**：控制面 seam 非常清晰。`control.rs` 明说 verb 是 trait，actor 用 fake 测试，只有 `live.rs` 与真实 SDK 对话：`crates/siphon-pbx-control/src/control.rs:1-5`。
- **优点**：租户闸门集中在 `resolve()`，避免不同组织规则互相污染：`crates/siphon-pbx-control/src/resolve.rs:1963-1984`。
- **优点**：对不可信头的处理是“读取但不盲信”，按来源、签名和数据库重新判定：`crates/siphon-pbx-control/src/incoming.rs:42-45`、`67-81`。
- **风险**：SIP 传输、事务、传输层 robustness 只能信任外部 `siphon-sip` 镜像；本仓库无法审计。
- **风险**：REGISTER 仍依赖脚本，属于上游能力缺口；文档中也明确是临时例外。
- **风险**：重启语义更脆弱。普通重启只保留自己发起的呼叫和 SIPREC，flow 呼叫会以 500 结束，需要滚动排空：`docs/architecture.md:29-35`。

### 3.3 SIP 结论

- **要改 SIP 协议、事务、注册、传输层：RustPBX 明显更好**，因为源码在你手里。
- **要搭建多租户、可审计、flow 驱动的电话平台：siphon 的控制面更成熟**。
- **纯 SIP 栈内部质量：不能直接判定**，因为 siphon 的 SIP 内核源码不在该仓库，且未做压测。

---

## 4. RTP/媒体实现质量对比

### 4.1 RustPBX：媒体内核完整、边界干净

`rustpbx-media` 明确是零 SIP 依赖的媒体引擎：

```text
d:/rustpbx/crates/rustpbx-media/src/lib.rs:1-5
```

媒体 runtime 与 SIP runtime 分离：

```text
d:/rustpbx/crates/rustpbx-media/src/runtime.rs:10
d:/rustpbx/src/builder/mod.rs:186-193
```

RTP/WebRTC 端口配置：

```text
d:/rustpbx/src/config.rs:798-805
d:/rustpbx/src/proxy/server.rs:2365-2391
d:/rustpbx/crates/rustpbx-media/src/rtp_track_builder.rs:67
```

ICE / TURN / WebRTC：

```text
d:/rustpbx/crates/rustpbx-media/src/rtp_track_builder.rs:122-181
d:/rustpbx/crates/rustpbx-media/src/rtc_track.rs:10-140
d:/rustpbx/src/app.rs:1618-1642
```

录音与 SipFlow：

```text
d:/rustpbx/crates/rustpbx-sipflow/src/lib.rs:22-42
d:/rustpbx/src/callrecord/sipflow.rs:72-140
d:/rustpbx/crates/rustpbx-media/src/media_recorder.rs:1-6
```

AI realtime 音频桥：

```text
d:/rustpbx/src/call/realtime/mod.rs:1-17
d:/rustpbx/src/call/realtime/bridge.rs:84-236
```

质量判断：

- **优点**：RTP、WebRTC、ICE、录音、混音、DTMF、SipFlow、realtime AI 音频桥都在源码内，边界清楚，适合做深度定制。
- **优点**：媒体 runtime 独立，避免 SIP 线程阻塞媒体。
- **风险**：功能面非常宽，配置面巨大，理解和调参成本高。
- **风险**：部分高级能力在商业 addon/镜像，源码树只有扩展点。

### 4.2 siphon：媒体引擎外部化，AI 语音链路产品化更强

媒体由外部 `siphon-rtp:1.3.0` 承担：

```text
deploy/docker-compose.telephony.yml:353-355
```

本仓库负责媒体“锚定、施令、消费”：

```text
crates/siphon-pbx-core/src/siphon_sip.rs:88-91
crates/siphon-pbx-core/src/siphon_sip.rs:279-320
```

voice bot 的 PCM WebSocket 边界：

```text
crates/siphon-pbx-core/src/voice_bots.rs:1-37
crates/siphon-pbx-control/src/live.rs:354-394
deploy/voice-runtime/runtime.py:1-20
```

录音：

```text
crates/siphon-pbx-control/src/control.rs:24-42
crates/siphon-pbx-control/src/live.rs:31-50
crates/siphon-pbx-control/src/media_intent.rs:1-60
crates/siphon-pbx-core/src/call_recordings.rs
```

WebRTC/TURN：

```text
crates/siphon-pbx-core/src/turn_config.rs:18-45
crates/siphon-pbx-api/src/routes/webrtc.rs:1-9
docs/architecture.md:969-973
```

质量判断：

- **优点**：voice bot 不碰 RTP/codec/SIP，只拿 linear PCM，边界干净，AI 侧接入简单。
- **优点**：有很细的媒体意图重挂逻辑，针对上游 bridge 重建引擎会话导致录音/tee 丢失的问题做了显式修复：`crates/siphon-pbx-control/src/media_intent.rs:11-42`。
- **优点**：录音、SIPREC、CDR、AI bot 报告回流形成完整业务闭环。
- **风险**：媒体核心仍不可在本仓库审计；升级 `siphon-sip`/`siphon-rtp` 可能破坏这类基于上游内部行为的补偿逻辑。
- **风险**：README 明确列出浏览器电话与加密媒体、bot 互通、arm64 镜像等边界：`README.md:114-127`。

### 4.3 RTP 结论

- **要自己控制 RTP/WebRTC/编解码/录音实现：RustPBX 更好**。
- **要快速做成熟 AI 语音机器人、PCM bot 接入和媒体业务编排：siphon 更省事**。
- **纯媒体引擎内部质量：不能直接判定 siphon 的 `siphon-rtp`**，因为源码不在仓库；只能说 siphon 的媒体控制面设计较成熟。

---

## 5. 核心功能对比

| 能力 | RustPBX | siphon |
|---|---|---|
| SIP 注册/鉴权/路由/trunk | 核心源码完整 | 控制面完整，SIP 内核外部 |
| RTP/WebRTC/录音 | 核心源码完整 | 外部 `siphon-rtp`，控制面完整 |
| Web Console | 有 | 有，且分 operator/organisation |
| 多租户 | 有扩展点和商业版接口，当前 trial 非完整 SaaS | 一等公民，租户贯穿数据、权限、CDR |
| Flow/IVR | step-mode IVR + hook + HTTP router | versioned flow + simulator + queue，产品化更强 |
| AI 语音 | realtime PCM/OpenAI 桥接，可编程 | voice bot 一等公民，flow 可直接编排 |
| 外呼 | `POST /ami/v1/outbound/dial` SSE，能力已实现但 trial 未启用 | API 外呼走组织 outbound flow，带 scope/配额/CDR |
| CDR/报表 | 有，支持 SipFlow、每日 rollup、Console 报表 | 冻结 CDR + 签名 webhook，明确面向 billing/mediation |
| 权限模型 | RBAC + console/api token + commerce 扩展 | API token scope、operator token、组织权限，粒度更细 |
| 计费闭环 | 社区版没有；Wholesale 镜像宣称有 | 没有内置闭环，只输出计费输入数据 |
| 商业边界 | addon/feature gate，部分商业仓库不可审计 | 商业功能主要在外部 sip/rtp/voice runtime 版本 |

---

## 6. 工程质量和测试

### 6.1 RustPBX

- workspace 拆成 7 个子 crate：`d:/rustpbx/Cargo.toml:3-12`
- 错误码体系完整：`d:/rustpbx/src/call_errors.rs:26-132`
- Prometheus 指标：`d:/rustpbx/src/metrics.rs:14-135`
- 静态测试标注约 4.1k 量级，含 proxy/call/console/rwi/media 等多个测试目录。
- 有 hot reload 和 rolling handover 设计：`d:/rustpbx/src/builder/mod.rs:711-782`。

问题：

- 巨型文件较多，review 和重构成本高。
- README 引用的 `docs/outbound_dial_api.md`、`docs/live_transcript_api.md` 在当前仓库不存在：`d:/rustpbx/README.md:159-160`。
- OTel/OTLP 属于商业 addon，社区源码没有：`docs/observability.md`。
- CC/Wholesale/Telemetry 商业 addon 不在本仓库：`d:/rustpbx/src/addons/README.md:7-8`。

### 6.2 siphon

- workspace 5 个 crate，职责清晰：core/control/api/flow/bin。
- lint 纪律严格：`Cargo.toml:100-108` 禁止 `unsafe_code`，`unwrap_used/expect_used = deny`。
- 静态测试标注约 4.2k 量级；数据库迁移 156 个；SIPp 场景约 80 个。
- 审计写入和业务写入同事务：`crates/siphon-pbx-core/src/audit.rs:1-3`。
- token 只存 SHA-256 和后四位：`crates/siphon-pbx-core/src/api_tokens.rs:1-4`、`17-26`。

问题：

- 部署栈复杂：Postgres、siphon-sip、siphon-rtp、valkey、24 个 compose overlay。
- 部分能力受外部镜像版本约束。
- 根目录 `源码解析.md` 中个别运行态数字已过时，如旧迁移数 148；本文以当前 checkout 为准。
- IMS transfer/conference/queue、arm64 镜像等仍有公开边界：`README.md:114-127`。

工程纪律上，siphon 的 lint 和租户/审计约束更强；RustPBX 的功能密度和底层可控性更强。

---

## 7. 最终选择建议

### 选 RustPBX，如果你要：

- 自己掌握 SIP/RTP 内核；
- 做一个可嵌入的 PBX 引擎；
- 深度改路由、媒体、WebRTC、AI realtime；
- 单容器、少组件、快速跑起来；
- 后续接商业 Wholesale/CC 镜像做平台化。

### 选 siphon，如果你要：

- 多租户 SaaS PBX；
- operator/organisation 管理模型；
- 强权限、审计、配额、CDR delivery；
- voice bot 作为一等公民的 AI 外呼；
- 接受外部 `siphon-sip`/`siphon-rtp` 镜像和更复杂的部署。

### 不要这样判断

不要简单说“谁的代码更好”。更准确的说法是：

> **RustPBX 是更好的 PBX 内核；siphon 是更好的 SaaS 电话控制平台。**  
> **RustPBX 的 SIP/RTP 实现可直接审查和改造；siphon 的 SIP/RTP 实现不在仓库内，只能审查其控制面和集成质量。**

如果后续要严肃选型，建议补三项实测：

1. 在同等硬件上补 INVITE 并发、长时注册保持和多路并发 RTP 压测。
2. 做 `bob → alice`、AI bot、录音、FXO 网关四条链路的 MOS/丢包/延迟对比。
3. 分别跑一次滚动重启，验证现有呼叫存活、CDR 完整性、注册恢复时间。

本机初步数据只说明 RustPBX 在当前环境下的可运行性和数量级，不构成双系统性能胜负结论。

---

## 8. 本机初步实测记录（2026-12-15）

### 8.1 测试环境

| 项目 | 状态 |
|---|---|
| RustPBX | `rustpbx-trial` 容器，镜像 `docker.cnb.cool/miuda.ai/rustpbx:commerce` |
| RustPBX SIP | 主机 `127.0.0.1:15060/udp`，容器内 `15060` |
| siphon | 只有 `siphon-source-run` 容器在 `8080/tcp` 提供 Web 服务 |
| siphon SIP/RTP | **未运行**；当前没有 `siphon-sip` / `siphon-rtp` 容器 |
| `sipp` | 已通过镜像 `docker.1ms.run/sipp/sipp:3.8.0` 安装，版本 `SIPp v3.8.0-TLS-PCAP` |
| SIPp 拓扑 | Docker 网络 `sipp-bench`：`rustpbx-trial=172.28.0.2`、`sipp-alice=172.28.0.10`、`sipp-bob=172.28.0.11` |
| Python | 3.13，早期并发 REGISTER 用标准库 UDP socket 实现 |

这轮测试没有停止 `siphon-source-run`，也没有改动任何服务配置。

### 8.2 SIP 注册并发结果

方法：每个线程各自创建 UDP socket，向 `127.0.0.1:15060` 发送 `REGISTER bob`；收到 `401 WWW-Authenticate` 后，用 MD5 Digest 计算 `Authorization`，换新 branch 和 CSeq=2 重发，直到收到最终响应。超时设为 6 秒。每个并发级别跑两轮。

说明：`OPTIONS` 探针没有响应，RustPBX 对该请求没有给出可用 reply，因此本轮不把 `OPTIONS` 当作有效压测口径；这里压的是真实 REGISTER Digest 事务。

| 并发 | 成功数 | 失败 | wall time | p50 时延 | p95 时延 | 最大时延 |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 1 / 1 | 0 | 10-163 ms | 8-9 ms | 8-9 ms | 9 ms |
| 10 | 10 / 10 | 0 | 39-46 ms | 30-35 ms | 33-41 ms | 41 ms |
| 50 | 50 / 50 | 0 | 206-300 ms | 127-250 ms | 164-273 ms | 276 ms |
| 100 | 100 / 100 | 0 | 338-389 ms | 243-296 ms | 269-343 ms | 344 ms |
| 200 | 176-185 / 200 | 15-24 超时 | 约 6.55 s | 475-655 ms | 约 6270 ms | 约 6435 ms |

初步解读：

- 100 并发内，RustPBX 对所有 Digest REGISTER 请求都返回 `200 OK`。
- 200 并发开始出现明显尾部延迟和超时，成功率约 88%-92.5%。
- 这是客户端单机 Python 线程 + Docker UDP 端口映射下的结果，包含客户端调度和 NAT 开销，不等同于专业 SIPp 压测；只能作为本机数量级参考。
- 不能由此推出生产环境容量上限，也不能与 siphon 做横向对比，因为 siphon SIP 服务未运行。

### 8.3 INVITE 建立与 RTP 单路验证（SIPp）

方法：

- 场景文件位于 `tests/sipp-bench/`：`uas_register.xml`（alice Digest REGISTER 并保持注册）、`alice_uas.xml`（alice 接收 INVITE 并回放 PCMU）、`uac_invite.xml`（bob 发起 Digest INVITE）、`g711u_5s.pcap`（250 包，20 ms/160 B，PCMU）。
- alice 在 `172.28.0.10:5060` 运行 SIPp 混合模式：`-sf uas_register.xml -rxsf alice_uas.xml`；bob 在 `172.28.0.11:5060` 运行 `uac_invite.xml`。两端都指向 RustPBX `172.28.0.2:15060`。
- SIPp 3.8 的 Digest 参数是 `-au/-ap`；`auth="true"` 只解析 challenge，重发必须显式 `<send>` 并带 `[authentication]`。
- Git Bash 下需 `MSYS_NO_PATHCONV=1`，否则 `/scenarios/...` 会被改写成 `C:/Program Files/Git/scenarios/...`。
- PCAP 回放动作必须写在 `<recv>` 的 `<action>` 内；直接写 `<exec>` 会被 SIPp 3.8 报 `Unknown element 'exec'`。
- 不能双端同时 `-rtp_echo`：那会形成 RTP 回环风暴（曾观测 896419 个 echo 包，该口径已废弃）。最终只用 alice 回放、bob 回声计数。

结果：

| 项目 | 结果 |
|---|---|
| 呼叫建立 | 1 / 1 成功；0 重传、0 超时、0 unexpected message |
| 信令序列 | `407 → 带认证 INVITE → 100 → 180 → 200 OK → ACK → 5 s → BYE → 200 OK` |
| 呼叫时长 | 7.5 s（5 s 媒体 + 信令开销） |
| RTP 发送 | alice 发出 250 个 PCMU 包（5 s，20 ms/包） |
| RTP 接收 | bob 收到并回声 250 个包 |
| 计数丢包 | 0 / 250（计数器口径无差异） |
| 抖动 / 单程延迟 / MOS | 未测量 |
| siphon 对照 | 无；`siphon-sip` / `siphon-rtp` 未运行 |

补充说明：

- RustPBX 配置 `media_proxy = "auto"`，本轮 SDP 与 RTP 经 RustPBX 中继成功，媒体路径可用。
- alice 的注册保持调用在取证后由 `SIGUSR1` 主动结束，所以 alice 统计屏显示 1 个 aborted 注册调用；这不影响 bob 侧 `1/1` 呼叫成功和 RTP 包数。
- 这是单路、本机 Docker 网络下的功能与包数验证，不是并发容量、抖动或 MOS 结论。

### 8.4 本轮能下的结论

- RustPBX 在这台机器上，100 并发 REGISTER Digest 事务没有失败，200 并发开始出现尾部超时。
- SIPp 单路 `bob → alice` 呼叫在 RustPBX 上完整建立：407 Digest、180/200、ACK、BYE 均正常，0 重传/0 超时/0 unexpected。
- 单路 RTP：alice 发 250、bob 收/回声 250，计数无差异，证明 RustPBX 媒体中继链路可用。
- 未测抖动、单程延迟、MOS 和并发 RTP；siphon SIP/RTP 未运行，不能做双系统横向排名。
- 代码架构结论仍然成立：RustPBX 的 SIP/RTP 内核可审计、可改造；siphon 的 SIP/RTP 引擎在当前仓库不可审计，且当前未运行。
