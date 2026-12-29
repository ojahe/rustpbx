# RustPBX 操作手册（从启动到打通第一通电话）

> 适用对象：本机已用 `target\release\rustpbx.exe` 与 `sipflow.exe`（v0.5.2，Windows）跑通构建的开发者/运维。
> 目标：第一次启动服务 → 登录控制台 → 用软电话或浏览器注册分机 → 拨打第一通电话 → 查看通话记录。
> Docker 试用环境（`rustpbx-trial` 容器）见 [local-trial-manual_zh.md](local-trial-manual_zh.md)；Linux/Docker 打包见 [packaging-release_zh.md](packaging-release_zh.md)。

## 0. 一页速查

| 项目 | 默认/示例值 | 说明 |
|---|---|---|
| 主程序 | `D:\rustpbx\target\release\rustpbx.exe` | SIP PBX 主服务 |
| 独立采集端（可选） | `D:\rustpbx\target\release\sipflow.exe` | `[sipflow] type="remote"` 时才需要启动 |
| 配置文件 | `D:\rustpbx\config.toml`（已生成默认配置） | 不带 `--conf` 启动会自动查找当前目录/可执行文件附近（含上级目录）的 `config.toml`；找不到才用内置默认（HTTP 8080、SIP 5060、无控制台/无测试分机） |
| Web 控制台 | `http://127.0.0.1:18080/console/login` | 默认配置 `http_addr = "0.0.0.0:18080"`、`[console] base_path="/console"` |
| 管理员账号 | `admin` / `admin123456` | `[console] bootstrap_admin_username/password` 在账号不存在时自动创建；忘记密码用 `--super-username` 重置 |
| SIP 注册地址（软电话用） | `127.0.0.1:15060`，UDP | 默认配置 `[proxy] udp_port = 15060`；不写配置默认 `5060` |
| 内置网页电话（WebRTC） | `http://127.0.0.1:18080/static/phone.html` | 走 WebSocket `ws://127.0.0.1:18080/ws`，不用装软电话 |
| 示例测试分机 | `bob` / `123456`、`alice` / `123456` | 来自默认配置的 memory 用户后端 |
| 独立采集端端口 | UDP 3000 / HTTP 3001 | `sipflow.exe --port 3000 --http-port 3001` |
| 健康检查 | `GET /ami/v1/health` | 返回 JSON，`"status":"running"` |

## 1. 先弄清楚：要不要用软电话？

要。**RustPBX 是 SIP 服务器（PBX），不是电话客户端**：它负责分机注册、呼叫路由、媒体转发/录制、CDR/控制台/API，但不会替你"发出声音"。真正的通话界面是 SIP 客户端，有三类接法：

| 方式 | 客户端 | 连接到 PBX | 适合 |
|---|---|---|---|
| A | 桌面/手机软电话（MicroSIP、Linphone、Zoiper…） | SIP UDP/TCP `服务器IP:15060` | 真实使用、手机测试 |
| B | 浏览器内置 WebRTC 电话 `/static/phone.html` | WebSocket `ws://服务器IP:18080/ws` | 不想装软件、快速验证 |
| C | HTTP Router / RWI WebSocket / `/ami/v1/*` API | HTTP/WebSocket | 程序化外呼、呼叫中心集成 |

A 和 B 注册到同一个 PBX 后可以互相拨号：`bob`（软电话/网页）拨 `alice`（另一个软电话/网页）即可。外线电话则需要配置 SIP Trunk（第 8 节）。

## 2. 第一次启动（本机 exe）

### 2.1 默认配置（已生成）

仓库根目录已生成可直接用的 `config.toml`（`http_addr = "0.0.0.0:18080"`、SQLite、SIP `udp_port = 15060`、`[console]`、测试分机 bob/alice、录音与 sipflow）。按需修改：

| 配置项 | 默认配置值 | 说明 |
|---|---|---|
| `http_addr` | `"0.0.0.0:18080"` | HTTP 控制台/API 端口；本机 8080 常被其他服务占用，所以默认用 18080 |
| `database_url` | `"sqlite://rustpbx.sqlite3"` | 相对当前工作目录；也可换 PostgreSQL/MySQL |
| `[console] bootstrap_admin_*` | `admin` / `admin123456` | 首次启动自动创建控制台管理员（账号已存在时不覆盖）；生产请改密码或用 `env:`/`file:` 引用，或删掉该字段 |
| `[proxy] udp_port` | `15060` | 软电话注册端口；不配置时默认 5060 |
| `[[proxy.user_backends]]` | `memory`：`bob/alice` 密码 `123456` + `extension` | 测试分机 + 控制台新建的正式分机（见第 4 节） |
| `[recording]` | `enabled = true`，`type = "local"` | 录音开关，默认落到 `./config/recorders` |
| `[sipflow]` | `type="local"`，`root="./config/sipflow"` | 信令/RTP 采集，默认内嵌在 `rustpbx.exe` |

如果想从零配置，也可以 `copy config.toml.example config.toml` 后按需删改（示例配置默认端口是 8080/15060，且没有 `bootstrap_admin_*`）。

手机/局域网软电话测试时，在 `config.toml` 顶部取消注释并改成运行本机的局域网 IP（默认配置已预留注释）：

```toml
external_ip = "192.168.x.x"       # 本机局域网 IP，写进 SDP 的 RTP 地址
sip_external_ip = "192.168.x.x"   # 写进 SIP Contact 地址
```

### 2.2 启动服务（自动初始化数据库与管理员）

```powershell
cd D:\rustpbx
.\target\release\rustpbx.exe
```

- 不传 `--conf` 时，程序会自动查找 `config.toml`：先当前目录，再可执行文件所在目录及其上级目录（所以双击 `target\release\rustpbx.exe` 也能找到仓库根目录的 `config.toml`）；找到哪个会打印 `Loading config from: ...`。一个都找不到时才回退到内置默认配置（无控制台、无测试分机）。
- 启动时自动连接/创建数据库并执行迁移；如果 `[console]` 配置了 `bootstrap_admin_username` / `bootstrap_admin_password`，且数据库里还没有该用户名或邮箱的账号，会自动创建超级管理员（`admin123456`）。账号已存在则原样保留，不会重置你在控制台改过的密码。
- 也可以显式指定配置：`.\target\release\rustpbx.exe --conf .\config.toml`。
- 需要强制创建/重置管理员密码（并初始化数据库）时执行（执行完直接退出，不启动服务）：

```powershell
.\target\release\rustpbx.exe --conf .\config.toml --super-username admin --super-password ChangeMe123456
```

成功输出 `Console super user 'admin' ensured with email 'admin@localhost'`。

### 2.3 验证启动

前台运行，`Ctrl+C` 优雅退出。开第二个 PowerShell 窗口检查：

```powershell
curl.exe http://127.0.0.1:18080/ami/v1/health
curl.exe -I http://127.0.0.1:18080/console/login
```

健康检查返回 JSON 且 `"status":"running"`，登录页返回 `HTTP/1.1 200 OK` 即正常（端口按 `http_addr` 换成你改的值）。
若 18080/15060 被占用，先释放端口或修改 `config.toml`。

### 2.4 可选：先校验配置

```powershell
.\target\release\rustpbx.exe --conf .\config.toml check-config
```

它会校验配置并检查所需端口是否可用，成功输出 `Configuration is valid; all required sockets are available.`；会顺带打印生产配置警告（`warning - 字段: 说明`）。其它一次性命令：`dump` 打印数据库 DDL 到标准输出（`--database-url` 可覆盖连接串），`--skip-migrate` 跳过启动迁移。

## 3. Web 控制台

浏览器打开 `http://127.0.0.1:18080/console/login`，默认账号 `admin` / `admin123456`（由 `config.toml` 的 `bootstrap_admin_*` 首次启动自动创建；登录页标识符支持用户名或邮箱，默认邮箱是 `admin@localhost`）。

| 页面 | 地址 | 用途 |
|---|---|---|
| 概览 | `/console/` | 仪表盘 |
| 分机 | `/console/extensions` | 新建/查询/编辑分机、查看注册状态、查看 SIP 密码/配置二维码 |
| 路由 | `/console/routing` | 呼入/呼出路由规则 |
| SIP 中继 | `/console/sip-trunk` | 对接运营商/上游 SIP 服务器 |
| 通话记录 | `/console/call-records` | CDR 列表与详情（含录音、SIP 时序） |
| 诊断 | `/console/diagnostics` | 活动对话、trunk 测试、路由评估、WebRTC 探测 |
| 设置 | `/console/settings` | 平台/代理/存储/安全等内容 |
| 指标/报表 | `/console/metrics/runtime`、`/console/reports` | 运行指标与报表 |

`[console] allow_registration = false` 控制的是**控制台管理员自助注册**（`/console/register`），与 SIP 分机注册无关。

## 4. 分机：测试分机与正式分机

- **内置测试分机**：示例配置的 memory 后端已带 `bob / 123456`、`alice / 123456`，启动后可直接注册，不需要在控制台建任何东西。
- **正式分机**：控制台 → Extensions → New Extension，填写：
  - `extension`：分机号（也就是软电话的 Username/Login，例如 `1001`）；
  - `sip_password`：SIP 密码（软电话的 Password）；
  - `display_name`、`email`、`notes` 等可选；
  - `login_disabled`（禁止登录）、`allow_guest_calls`（允许未注册直接呼叫）、呼叫转移等按需设置。
- 保存后，该分机由 `[[proxy.user_backends]] type = "extension"`（示例配置第二个后端）从数据库读取，立刻可用于注册/呼叫，可与 memory 的 bob/alice 共存。
- 分机详情页可查看/复制 SIP 密码、生成 provisioning（配置/二维码，供支持自动配置的话机使用）。

## 5. 桌面/手机软电话接入（SIP 方式）

通用参数：

| 字段 | 值 |
|---|---|
| SIP Server / Proxy | `PBX_IP:15060`（示例配置；未配置 `udp_port` 时是 `5060`） |
| Transport | `UDP`（或 `TCP`，取决于你启用的传输） |
| Username / Login | 分机号（`bob`、`alice` 或第 4 节新建的分机） |
| Password | 该分机的 `sip_password`（示例账号是 `123456`） |
| Domain / Realm | `PBX_IP:15060`（或 PBX 的 realm） |
| STUN/TURN | 局域网/本机测试关闭 |
| Media Encryption | Disabled（先跑通明文 RTP，再启用 SRTP/TLS） |

本机测试用 `127.0.0.1:15060`；手机/另一台电脑测试必须用运行 PBX 的电脑的**局域网 IP**（手机上的 `127.0.0.1` 是手机自己），并确保同一网段、Windows 防火墙放行 UDP 15060 与 RTP 端口范围（示例 `20000-20200`）。

### 5.1 MicroSIP（Windows）

官网 <https://www.microsip.org/downloads> 下载 portable zip。同一台电脑要同时注册 `bob` 和 `alice`，解压成两份分别配置；MicroSIP 一次只激活一个账号。

| 字段 | bob 配置 |
|---|---|
| SIP Server | `127.0.0.1:15060` |
| SIP Proxy | 留空 |
| Username / Login | `bob` |
| Password | `123456` |
| Domain | `127.0.0.1:15060` |
| Transport | `UDP` |
| Media Encryption | `Disabled` |

保存后账号状态应显示 `Online`。alice 那份同理，只把 `bob` 换成 `alice`。不用 SIP Proxy 时端口要**同时**写在 SIP Server 和 Domain 后面。

### 5.2 Linphone（Android/iOS）

进入 `Settings → Accounts → Add Account → Use a SIP Account`：

| 字段 | 值 |
|---|---|
| Username | `bob` 或 `alice`（或新建分机号） |
| Password | `123456` |
| Domain | `192.168.x.x:15060`（运行 PBX 的电脑局域网 IP） |
| Transport | `UDP` |
| STUN / TURN | 关闭 |

如果界面把域名和端口分开填：Domain 填 IP、Port 填 `15060`、Transport 选 `UDP`。设置里的 `external_ip`/`sip_external_ip` 必须填同一个局域网 IP，否则会出现能响铃但无声（SDP 里写了错误的可达地址）。

### 5.3 注册成功的判据

- 软电话界面显示 `Online`/`Registered`；
- 控制台 Extensions 页能看到该分机已注册/在线；
- `GET /ami/v1/health` 返回的 `locator.online_users` / `locator.online_locations` 大于 0（或至少 `sipserver` 计数有变化）。

## 6. 不装软电话：浏览器内置 WebRTC 电话

1. 打开 `http://127.0.0.1:18080/static/phone.html`（端口改了就用新端口）。
2. 注册框填写（默认值即默认配置）：
   - SIP Server：`ws://127.0.0.1:18080/ws`（对应 `[proxy] ws_handler = "/ws"`）
   - Username：`bob`，Password：`123456`，Display Name：随意
   - 勾选 Enable ICE（默认 STUN；纯本机可保留默认），点 **Register**，状态变为已连接。
3. 再开一个**无痕/隐私窗口**打开同一页面，注册 `alice / 123456`。
4. bob 窗口在拨号框输入 `alice`，点拨号；alice 窗口点接听，即可双向通话、挂断。

说明：浏览器麦克风要求安全上下文，`http://127.0.0.1` / `localhost` 可直接用；用局域网 IP 从另一台电脑访问 HTTP 页面时浏览器会禁麦，此时改用第 5 节的 SIP 软电话，或给控制台套 HTTPS。页面会自动读取 `/api/config/phone` 获取 WS/ICE 路径，用 `?ws=` 可临时覆盖。

## 7. 第一通电话验证（bob → alice）

1. bob 与 alice 都注册在线（软电话或网页电话均可，可混用）。
2. bob 拨 `alice`，alice 接听，双方说话确认双向音频，挂断。
3. 打开控制台 `/console/call-records`：应新增一条通话记录（主叫 bob、被叫 alice、时长、状态）。
4. 点开记录详情：可看到呼入/呼出腿信息；启用了对应功能时可回放录音、查看 SIP 信令时序/抓包。
5. 控制台 `/console/diagnostics` 可看活动对话、路由评估等；`/ami/v1/health` 的 `sipserver.calls`/`dialogs` 在通话期间会变化。
6. 想快速确认外呼媒体通路，可在注册分机上拨 `sip:echo@probe.rustpbx.com`（公网回显测试，能听到自己的声音说明信令+RTP 都通；需要 PBX 有可用的公网出口）。

## 8. 对接外线：SIP Trunk 与路由

- 控制台 → SIP Trunk：新建/编辑中继（SIP 服务器地址、认证用户名/密码、是否向对方注册 `register_enabled`、允许 IP、DID、最大并发/速率等）。
- 控制台 → Routing：配置呼入与呼出路由（把被叫号码/主叫号码前缀映射到中继或分机）。
- 诊断页：Trunk Test、Route Evaluate 可直接验证中继连通和路由结果；保存后部分配置通过 `POST /ami/v1/reload/trunks`、`/reload/routes` 或控制台自动重载生效。
- 文件方式：`[proxy.trunks.*]`、`[[proxy.routes]]`，详见 `docs/config/04-routing_zh.md`、`docs/config/05-trunks-queues_zh.md`。
- 程序化控制：HTTP Router webhook、RWI WebSocket（`/rwi/v1`）、`/ami/v1/*`（`/health`、`/dialogs`、`/hangup/{id}`、`/sipflow/flow/{call_id}`、`/sipflow/media/{call_id}` 等）；详见 `docs/api_integration_guide_zh.md`、`docs/rwi_zh.md`、`docs/rwi_events_reference.md`。

外呼 API（`POST /ami/v1/outbound/dial`、campaign 外呼）需要配置 `[outbound]`/`[campaign]` 启用，见 `docs/campaign-ai-outbound-plan_zh.md`。

## 9. 独立 `sipflow.exe` 什么时候用

示例配置 `[sipflow] type = "local"` 时，采集和存储在 `rustpbx.exe` 进程内完成，**不需要启动 `sipflow.exe`**。

只有把采集拆到独立进程/机器时才启动它，并把主服务改成远端模式：

```toml
[sipflow]
type = "remote"
nodes = [
  { udp = "127.0.0.1:3000", http = "http://127.0.0.1:3001" },
]
```

```powershell
.\target\release\sipflow.exe --port 3000 --http-port 3001 --root .\data\sipflow --log-file .\sipflow.log
curl.exe "http://127.0.0.1:3001/health"
curl.exe "http://127.0.0.1:3001/flow?callid=<call-id>"
curl.exe "http://127.0.0.1:3001/media?callid=<call-id>" -o call.wav
curl.exe "http://127.0.0.1:3001/diag?callid=<call-id>"
```

参数列表以 `sipflow.exe --help` 为准；`--root` 下默认按日分目录（`--subdirs daily|hourly|none`）。

## 10. 日常运维命令

| 目的 | 命令 |
|---|---|
| 启动（自动加载 `config.toml`、初始化数据库/管理员） | `.\target\release\rustpbx.exe` |
| 显式指定配置启动 | `.\target\release\rustpbx.exe --conf .\config.toml` |
| 校验配置/端口 | `.\target\release\rustpbx.exe --conf .\config.toml check-config` |
| 强制创建/重置控制台管理员 | `.\target\release\rustpbx.exe --conf .\config.toml --super-username admin --super-password 新密码` |
| 打印数据库 DDL | `.\target\release\rustpbx.exe --conf .\config.toml dump`（`--database-url` 可覆盖库连接） |
| 启动（跳过迁移） | `.\target\release\rustpbx.exe --conf .\config.toml --skip-migrate` |
| 健康检查 | `curl.exe http://127.0.0.1:18080/ami/v1/health`（改端口换端口） |
| 热重载 | `POST /ami/v1/reload/trunks`、`/reload/routes`、`/reload/acl`、`/reload/app`、`/reload/queues`、`/reload/ivr`、`/reload/console_acl`（或控制台保存后重载） |
| 日志 | 前台直接看；或在 `config.toml` 设置 `log_level`、`log_file` |
| 优雅停机 | 前台 `Ctrl+C`（容器/服务用 SIGTERM） |

## 11. 常见问题排查

| 现象 | 可能原因 | 处理 |
|---|---|---|
| `Configuration validation failed: http_addr: Address 0.0.0.0:18080 is unavailable` | 端口被其他程序（siphon / 旧 rustpbx 进程等）占用 | `netstat -ano \| findstr :18080` 找到 PID，结束旧进程，或修改 `config.toml` 的 `http_addr` |
| `/console/login` 404 | 没有找到 `config.toml`（用了内置默认配置，不含控制台）或配置里没有 `[console]` 段 | 在仓库根目录运行，或用 `--conf .\config.toml`；确认启动日志打印了 `Loading config from: ...` 且包含 `[console]` |
| 控制台登录失败/忘记密码 | 管理员未创建或密码不对 | 默认配置首次启动会按 `bootstrap_admin_*` 创建；重置用 `--super-username admin --super-password 新密码`（已存在的账号不会被 bootstrap 覆盖） |
| 软电话注册失败 401/403 | 用户名/密码错、端口错、分机被 `login_disabled`、认证后端没加载 | 核对 `bob/123456`、传输 UDP、端口 15060；在控制台查看分机状态；确认日志中已加载 memory/extension 后端 |
| 注册返回 408/超时 | 连错端口/地址、防火墙拦截 UDP 15060 | 本机用 `127.0.0.1:15060`，手机用局域网 IP；放行防火墙 |
| 能响铃但双方/单向没声音 | SDP 里地址不可达（缺 `external_ip`/`sip_external_ip`）或 RTP 端口未放行 | 设置局域网 IP 作为 `external_ip` 与 `sip_external_ip`；放行 `rtp_start_port..rtp_end_port/udp` |
| 网页电话点 Register 无反应 | 浏览器禁麦（非 localhost 的 HTTP 页面）、WS 地址写错 | 改用 `http://127.0.0.1:18080/static/phone.html` + `ws://127.0.0.1:18080/ws`，允许麦克风权限 |
| 手机注册不上 | 手机与电脑不在同一网段、Wi-Fi 开了访客隔离 | 关闭 AP 隔离/切同一 Wi-Fi，用 `ipconfig` 确认电脑当前 IP 并同步修改配置与软电话 |
| 启动报数据库错误 | `database_url` 指向不可达的库，或目录不可写 | 本机测试用 `sqlite://rustpbx.sqlite3`（相对当前工作目录）；确保运行目录可写 |
| 收不到录音/CDR | `[recording] enabled=false`、`[sipflow]` 未配置、`[callrecord]` 存储后端未启用 | 检查 `config.toml` 的 `[recording]`、`[sipflow]`、`[callrecord]` 段；控制台查看对应页面 |

## 12. 对外暴露前的安全清单

- 改掉示例账号 `bob`/`alice` 与默认密码，删除或替换 memory 用户后端为正式分机/数据库/HTTP 认证后端。
- 改掉默认管理员密码 `admin123456`，并删除 `config.toml` 里的 `bootstrap_admin_username/password` 或改用 `env:`/`file:` 密钥引用；设置 `[console] session_secret`。
- 控制台不要直接裸露公网：加反向代理 + HTTPS，配置 `[console.acl]` 与 `secure_cookie`。
- 开启 SIP TLS/SRTP，收紧 `[ami] allows`（默认只允许本机，示例放宽到局域网网段）。
- 防火墙最小化端口：SIP 端口、HTTP(S) 端口、RTP 端口范围。
- 生产配置/凭据示例与轮换见 `docs/production-secrets-and-rotation_zh.md`、`docs/config/07-addons-admin-storage_zh.md`。

## 13. 生产运维文档与演练脚本

| 主题 | 文档 | 脚本 |
|---|---|---|
| 生产就绪状态总表（已验证/待复验/外部环境） | `docs/production-readiness_zh.md` | — |
| 备份/恢复与恢复演练 | `docs/backup-restore_zh.md` | `scripts/backup_restore_drill.sh` |
| HTTPS / WSS / SIP over TLS | `docs/tls-deployment_zh.md` | `scripts/tls_drill.sh` |
| 外部 SIP 对端互通矩阵 | `docs/interop-matrix_zh.md` | `scripts/run_interop_matrix.sh` |
| 多节点集群（PG/Redis/Valkey） | `docs/cluster-multi-node_zh.md` | `scripts/cluster_multinode_smoke.sh` |
| 性能基线标定 / 有界 soak | `docs/testing_zh.md` | `scripts/run_perf_sipp.sh`、`scripts/soak_sipp.sh` |
| 跨节点通话接管演练 | `docs/cluster-multi-node_zh.md` | `scripts/dialog_takeover_drill.sh` |

> 2026-12-28：备份/恢复演练 12/12 PASS；集群矩阵（db/redis/valkey 2/3 节点）、互通矩阵、性能基线
> 标定均已实跑通过；TLS 演练（Secure Cookie 修复）与接管演练（`wait_ack` 快照缓存修复）需用
> 重编后的 Linux 二进制复验，详见 `docs/production-readiness_zh.md`。
