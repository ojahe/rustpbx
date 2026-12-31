# RustPBX 增强发行版 v1.0.0

> **发行版与再创作声明**：本仓库是基于 [RustPBX](https://github.com/restsend/rustpbx)（MIT，`Copyright (c) 2025 Restsend`）v0.5.2 深度二次开发的**独立社区增强发行版**，并非上游官方版本，不构成上游作者或组织的背书。上游 MIT 版权与许可全文原样保留于 [LICENSE](LICENSE)，新增内容归属与商标边界见 [NOTICE](NOTICE)，版本沿革与增量明细见 [CHANGELOG](CHANGELOG.md)。对外分发或再销售时请同时附带 `LICENSE` 与 `NOTICE`。
>
> **中文分角色实战手册**：[manual/README.md](manual/README.md)（20 个文件 / 约 5019 行，覆盖最终用户、搭建运维、二开对接与平台内核开发，含 PBX/SIP 零基础入门）。
>
> **范围边界**：商业 addon（Commerce / Wholesale / Contact Center）属于独立仓库商业授权产品，不包含在本开源代码树内。

![Crates.io License](https://img.shields.io/crates/l/rustpbx)
![GitHub commit activity](https://img.shields.io/github/commit-activity/m/restsend/rustpbx) ![Crates.io Total Downloads](https://img.shields.io/crates/d/rustpbx) ![GitHub Repo stars](https://img.shields.io/github/stars/restsend/rustpbx) [![AtomGitStars](https://atomgit.com/restsend/rustpbx/star/badge.svg)](RustPBX)

**A high-performance, software-defined PBX built in Rust.**

All call control is externalized via HTTP/WebSocket/Webhook — routing, media control, and events are programmable in any language. No C modules, no recompilation.

**[GitHub](https://github.com/restsend/rustpbx)** | **[Website](https://miuda.ai)**

> 中文用户请访问AtomGIT平台  https://atomgit.com/restsend/rustpbx  

---

## Quick Start

### Option 1: Docker (recommended)

```bash
mkdir -p rustpbx && cd rustpbx
curl -O https://raw.githubusercontent.com/restsend/rustpbx/main/config.toml.example

docker run -d --name rustpbx --net host \
  -v $(pwd)/config.toml.example:/app/config.toml \
  docker.cnb.cool/miuda.ai/rustpbx:commerce --conf /app/config.toml

# Create the admin account (first time only)
docker exec rustpbx /app/rustpbx --conf /app/config.toml \
  --super-username admin --super-password changeme
```

#### Editions

RustPBX ships as four Docker images — the same core, with more addons baked in:

| Edition | Image | Highlights |
|---|---|---|
| Community | `ghcr.io/restsend/rustpbx:latest` | Core PBX + queue / archive / transcript / acme addons |
| Commerce | `docker.cnb.cool/miuda.ai/rustpbx:commerce` | + license platform, branded outbound mail |
| Wholesale | `docker.cnb.cool/miuda.ai/rustpbx:wholesale` | + voice wholesale trading (rates, billing, trunks) |
| Contact Center | `docker.cnb.cool/miuda.ai/rustpbx:cc` | + agents, skill groups, ACD, wallboards |

```bash
# e.g. run the Contact Center edition (pin a release with the versioned tag)
docker run -d --name rustpbx --net host \
  -v $(pwd)/config.toml:/app/config.toml \
  docker.cnb.cool/miuda.ai/rustpbx:cc-0.5.2 --conf /app/config.toml
```

> 注：上述 `cc-0.5.2` 是**上游官方镜像 tag**，保留原值以保证拉取命令可用；本增强发行版若自行构建镜像，请使用自有镜像名与 `1.0.0` tag。
> Commercial editions run in trial mode out of the box; set `[licenses]` in
> your config to activate a key. See the [addon guide](src/addons/README.md).

### Option 2: Build from source

```bash
git clone --recurse-submodules https://github.com/restsend/rustpbx
cd rustpbx
cargo run --release -- --conf config.toml.example
```

Cross-compile for Windows 64-bit (from Linux/macOS):

```bash
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
# output: target/x86_64-pc-windows-gnu/release/rustpbx.exe
```

That's it — the example config boots a full PBX out of the box:

| Access | Value |
|---|---|
| Web Console | http://localhost:8080/console/ |
| SIP Proxy | `udp://localhost:15060` |
| Test extensions | `bob` / `alice`, password `123456` |

> No config at all? `cargo run --release` also works — built-in defaults: HTTP `0.0.0.0:8080`, SQLite, SIP UDP `5060`.

### Verify your install

Dial our live probe from any registered extension (e.g. `bob`) or point an outbound trunk at it — no signup:

| Dial | You get |
|---|---|
| `sip:echo@probe.rustpbx.com` | Answers and echoes your audio back |
| `sip:ivr@probe.rustpbx.com` | IVR menu — press 1 / 2 / * |
| `sip:voicemail@probe.rustpbx.com` | Rings 5s, then records a voicemail |
| `sip:reject` / `busy` / `offline` | 486 / 486 / 480 |

Full SIP + bidirectional RTP, end to end. Interactive tester: **[probe.rustpbx.com](https://probe.rustpbx.com)**

### Minimal config

Want your own `config.toml`? This is all you need:

```toml
http_addr = "0.0.0.0:8080"
database_url = "sqlite://rustpbx.sqlite3"

[proxy]
addr = "0.0.0.0"
udp_port = 5060
modules = ["auth", "registrar", "call"]

[[proxy.user_backends]]
type = "memory"
users = [{ username = "1001", password = "password" }]

[console]
base_path = "/console"
```

---

## Features

| | |
|---|---|
| **SIP & Media** | Full SIP stack (UDP/TCP/WS/TLS/WebRTC), 100rel/PRACK, RTP relay & transcoding, NAT traversal, TLS/SRTP with auto ACME certs |
| **Routing & Control** | HTTP Router (webhook routing decisions), RWI WebSocket (real-time call control), Queue/ACD |
| **AI-Native** | AI agents as native call participants — listen, speak, barge, transfer via WebSocket |
| **Encryption at rest** | Field-level encryption for CDR rows and sensitive config values (pluggable cipher backends, zero migration), read-path masking |
| **Zero-downtime upgrades** | Built-in rolling handover — sub-second port handover, in-dialog relaying, registration handoff, ACD-aware eviction |
| **Multi-node** | Cross-node attended transfers & session-id correlation, cluster CDR single-writer, DB-backed locator with serialized registration recovery |
| **Recording & Analytics** | SipFlow unified SIP+RTP capture, offline transcription (SenseVoice), CDR webhooks |
| **Operations** | Built-in Web Console & WebRTC phone, RBAC, Prometheus metrics, OpenTelemetry |

Performance: the bundled benchmark measured up to 800 concurrent calls with 0% packet loss; signaling-only scaling is linear. 5,000 concurrent calls is an extrapolation from that data (see [benchmark details](tests/bench/bench.md)), not a measured run — budget roughly 9.6 cores for 5,000 calls with RTP relay and ~2.6 cores signaling-only.

---

## Programmable Interfaces

### HTTP Router

Every incoming INVITE calls your webhook. Return JSON to decide routing:

```json
// POST to your webhook: { "call_id": "abc-123", "from": "sip:+861390000@trunk", "to": "sip:400800" }
// Your response:       { "action": "forward", "targets": ["sip:1001@internal"], "record": true }
```

Actions: `forward` · `reject` · `abort` · `spam`

### RWI (Real-time WebSocket Interface)

JSON-over-WebSocket for in-call control: `originate`, `answer`, `hangup`, `bridge`, `transfer`, `play`, `record.start`, queue/ACD commands, supervisor `listen`/`whisper`/`barge`, conference commands, and more.

---

## Documentation

| Guide | Description |
|---|---|
| [Configuration Guide](docs/configuration.md) | All config options |
| [API Integration Guide](docs/api_integration_guide.md) | HTTP Router, Webhooks, Call Control |
| [RWI Protocol](docs/rwi.md) | WebSocket Interface |
| [Outbound Dial SSE API](docs/outbound_dial_api.md) | Predictive outbound dialing |
| [Live Transcript SSE API](docs/live_transcript_api.md) | Real-time transcription |
| [操作手册（中文）](docs/operation-manual_zh.md) | 本机启动、控制台、软电话/网页电话接入、拨测与排障、Trunk/外呼、sipflow |
| [系统架构（中文）](docs/architecture_zh.md) | 模块边界、信令/媒体/控制面、集群与扩展机制 |
| [测试与门禁指南（中文）](docs/testing_zh.md) | 单元/E2E 测试、场景门禁、性能基线、CI 任务对照 |
| [打包与发布指南（中文）](docs/packaging-release_zh.md) | 本机/Docker/cross/Windows 构建、镜像发布与上线检查 |
| [剩余待做项实施指南（中文）](docs/remaining-todo-guide_zh.md) | 每个 `[待做]` 项怎么做：前置条件、文件、步骤、验证与验收 |

## Troubleshooting

SIP 401 behind NAT/Docker — set the realm explicitly:

```toml
[proxy]
realms = ["your-public-ip:5060"]
```

Not sure your outbound path works? Dial `sip:echo@probe.rustpbx.com` — if you hear yourself, signaling and RTP are fine.

## Contributors

[@shenjinti](https://github.com/shenjinti) · [@yeoleobun](https://github.com/yeoleobun) · [@dengxiayehu](https://github.com/dengxiayehu) · [@zen2do](https://github.com/zen2do) · [@autopeasant](https://github.com/autopeasant) · [@rgon](https://github.com/rgon) · [@themooer1](https://github.com/themooer1) · [@v0l](https://github.com/v0l) · [@tgeorge06](https://github.com/tgeorge06) · [@umran](https://github.com/umran) · [@davidcforbes](https://github.com/davidcforbes) · [@deweydb](https://github.com/deweydb) · [@zhouhailin](https://github.com/zhouhailin)

## License

Community: MIT · Commercial: [hi@miuda.ai](mailto:hi@miuda.ai) · **https://miuda.ai**
