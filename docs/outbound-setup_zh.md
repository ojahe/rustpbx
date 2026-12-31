# 外呼配置指南（SIP 中继 + 外呼路由）

> 适用版本：`rustpbx 0.5.2`（Ubuntu 24.04 x86_64 发布包，`--features commerce`）
> 目标：让内部分机/客户端通过 RustPBX 向 PSTN（手机/固话）发起外呼。

## 0. 整体链路

```
软电话/分机 ──SIP REGISTER/INVITE──▶ RustPBX(15060/udp)
                                      │ 鉴权（分机后端）
                                      │ 路由（[[proxy.routes]]）
                                      ▼
                               SIP 中继 trunk ──INVITE──▶ 运营商/线路商 SIP 服务器
                                      ▲
                            RTP 媒体（12000-42000/udp，双向）
```

外呼成功需要同时满足 4 件事：

1. 有可用的运营商 SIP 中继（账号、密码或 IP 白名单、主叫号码、编码）；
2. 服务器网络/NAT 配置正确（`external_ip`、RTP 端口、防火墙）；
3. 分机鉴权后端可用（`extension` 后端，或 memory 测试账号）；
4. 有路由把被叫号码转发到该中继，且主叫号码符合线路商要求。

---

## 1. 准备运营商线路（外部依赖）

向运营商/语音线路商申请 SIP Trunk，记录以下参数（后面配置要用）：

| 参数 | 示例 | 说明 |
|---|---|---|
| SIP 服务器地址/端口 | `sip:203.0.113.50:5060` | 填到 trunk 的 `dest` |
| 认证账号/密码 | `user` / `pass` | Digest 认证；部分线路是 IP 白名单免注册 |
| 是否需要 REGISTER | 是/否 | 需要则 `register_enabled = true` |
| 主叫号码（DID） | `021xxxxxxxx` 或 `+8621xxxxxxxx` | 运营商要求的主叫，需报备 |
| 并发路数 | 10 | 填 `max_calls` |
| 每秒呼叫数上限 | 5 | 填 `max_cps`（可选） |
| 编解码 | `pcma`/`pcmu`/`g729` | 与 server 端保持一致（无转码） |
| 号码格式 | 手机 11 位 / 带 `0086` / 带 `+86` | 决定路由 `rewrite` |

国内开通通常需要企业资质、实名与主叫号码报备；营销类外呼号码需按运营商要求开通。

---

## 2. 服务器基础配置（`config.toml`）

### 2.1 对外地址（NAT/云主机必填）

```toml
[proxy]
addr = "0.0.0.0"
udp_port = 15060            # 默认 SIP UDP 端口，不是 5060
external_ip = "203.0.113.10"     # 你的公网 IP
sip_external_ip = "203.0.113.10" # 如 SIP 与 RTP 公网 IP 不同可分别设置

# 媒体端口范围（默认 12000-42000；需在防火墙放行 UDP）
rtp_start_port = 12000
rtp_end_port = 42000
```

`http_addr`（控制台/HTTP API）按需设置，例如默认 `0.0.0.0:8080`，本指南示例中按 `18080` 说明。

> 不配置 `external_ip` 时，SDP 通告的是 `0.0.0.0`/内网地址，外呼会接通但**没有声音**。

### 2.2 防火墙/安全组放行

| 端口 | 协议 | 用途 |
|---|---|---|
| `15060` | UDP | SIP 信令（客户端注册、运营商交互） |
| `12000-42000` | UDP | RTP 媒体流（可按实际缩小范围，但要与 `rtp_start_port/rtp_end_port` 一致） |
| `8080`（或你改的 `http_addr` 端口） | TCP | 控制台、HTTP API、`/ami/v1/health`（建议限制来源 IP 或前置 HTTPS） |

Ubuntu 本机 ufw 与云厂商安全组是两层，都要放行。

### 2.3 分机鉴权后端（Console 创建的分机必须开启）

```toml
# 注意：[[proxy.user_backends]] 是完整替换，不是追加；默认只有 memory 空列表。
[[proxy.user_backends]]
type = "extension"       # 读取数据库 rustpbx_extensions 表（Console Extensions 页面创建的分机）
```

可选叠加内存测试账号（不依赖数据库，便于排障）：

```toml
[[proxy.user_backends]]
type = "memory"
users = [
    { username = "bob", password = "123456" },
    { username = "alice", password = "123456" },
]
```

后端按书写顺序查找，先命中生效。正式环境不要保留弱密码测试账号。

---

## 3. 配置 SIP 中继（Trunk）

中继有两种配置方式，任选其一。

### 方式 A：Console 页面（推荐，热加载）

1. 登录 `http://<服务器IP>:18080/console/`（端口按你的 `http_addr`）。
2. 左侧 **SIP Trunk（中继）** → 新建。
3. 填写：
   - **名称 / Name**：例如 `operator`（路由的 `dest` 会引用这个名字）
   - **SIP 服务器 / SIP Server**：`sip:203.0.113.50:5060`，传输 `udp`（或 `tcp`）
   - **注册用户名 / Register Username**：线路商给的账号
   - **认证用户名 / Auth Username**（如与注册账号不同才填）
   - **认证密码 / Auth Password**：线路商给的密码
   - **最大并发 / Max Concurrent**：按购买的并发路数
   - **方向 / Direction**：`outbound`（仅外呼）或 `bidirectional`
4. 保存后标记中继配置热加载（无需重启即可生效；若异常则重启一次确认）。

### 方式 B：写在 `config.toml`（`[proxy.trunks.<名称>]`）

```toml
[proxy.trunks.operator]
dest = "sip:203.0.113.50:5060"
# backup_dest = "sip:203.0.113.51:5060"   # 可选故障切换
username = "你的线路账号"
password = "你的线路密码"
# auth_username = "可选：独立Digest用户名"  # 例如 IMS 私有标识
# register_enabled = true                 # 线路要求注册时开启
# register_expires = 3600
# transport = "udp"                       # 需要时改为 "tcp"/"tls"
codec = ["pcma", "pcmu"]                  # 与线路商协商一致的编码
max_calls = 10                            # 并发上限
max_cps = 5                               # 每秒呼叫上限（可选）
direction = "outbound"                    # 仅外呼；双向填 bidirectional
# send_p_asserted_identity = true         # 出站自动携带原主叫身份 PAI
# external_ip = "203.0.113.10"            # 可选：按中继覆盖 SDP 公布 IP
# disabled = false
```

> 也可放在独立文件 `config/trunks/<名称>.toml`，文件格式顶层是 `[trunks.<名称>]`，
> 且 `config.toml` 的 `[proxy]` 需要配置 `trunks_files = ["config/trunks/*.toml"]`
> 才会被加载（Console 生成的 `trunks.generated.toml` 走数据库配置存储，不依赖该行）。

### 中继常用字段速查

| 字段 | 说明 |
|---|---|
| `dest` | 必填，运营商 SIP 服务器 URI |
| `backup_dest` | 备用服务器 |
| `username` / `password` / `auth_username` | Digest 认证凭据 |
| `register_enabled` / `register_expires` | 向运营商发起 REGISTER |
| `codec` | 允许编码列表（别名 `allow_codecs`、`audio_codecs`） |
| `max_calls` / `max_cps` | 并发 / 每秒呼叫数限制 |
| `direction` | `outbound`、`inbound`、`bidirectional` |
| `inbound_hosts` | 入站来源 IP 白名单（双向/入站时用） |
| `send_p_asserted_identity` | 出站 INVITE 自动加 PAI，使用原主叫 URI |
| `external_ip` / `bind_ip` / `profile` | 按中继覆盖 SDP 公布 IP / RTP 绑定 IP / 网络配置档 |
| `header_passthrough` | 自定义 SIP 头透传（默认不向外部中继转发） |
| `disabled` | 临时禁用中继 |

---

## 4. 配置外呼路由

路由决定“什么被叫号码走哪个中继”。可写在 `config.toml` 的 `[[proxy.routes]]`，或在 Console **Routing（路由）** 页面创建。

### 4.1 规则示例（`config.toml`）

```toml
# 把 11 位手机号路由到 operator 中继
[[proxy.routes]]
name = "outbound-mobile"
priority = 10                 # 数值越大越先匹配
action = "forward"
dest = "operator"             # 引用第 3 节的中继名称
select = "sequential"         # sequential / rr / parallel

[proxy.routes.match]
"to.user" = "^1[3-9][0-9]{9}$"    # 正则匹配被叫号码

# 可选：改写被叫/主叫
[proxy.routes.rewrite]
# 运营商要求带国际前缀时（{1} 为第一个捕获组，{0} 为原始被叫）：
# "to.user" = "0086{1}"
# 改写主叫（主叫号码需是线路商报备号码）：
# "from.user" = "021xxxxxxxx"
```

### 4.2 常见号码规则

| 业务 | match `to.user` | rewrite `to.user` |
|---|---|---|
| 国内手机（11 位如 `13800138000`） | `^1[3-9][0-9]{9}$` | 不改写 |
| 国内固话（如 `02112345678`） | `^0[0-9]{9,11}$` | 不改写 |
| 运营商要求 `0086` 前缀 | `^1([3-9][0-9]{9})$` | `0086{1}` |
| 运营商要求 `+86` 前缀 | `^1([3-9][0-9]{9})$` | `+86{1}` |
| 国际号码 | `^00[0-9]+$` | 按线路商要求 |

### 4.3 主叫号码

运营商通常要求出站 INVITE 的 From/PAI 是报备过的主叫号码，二选一：

- 在路由里 `[proxy.routes.rewrite] "from.user" = "主叫号码"`；
- 或在中继上开 `send_p_asserted_identity = true`（保留客户端原始主叫），但要求客户端的主叫已报备。

### 4.4 路由字段速查

| 字段 | 说明 |
|---|---|
| `name` | 规则名（唯一） |
| `priority` | 求值顺序，大者优先 |
| `match` | 匹配条件，如 `"to.user"`、`"from.user"`、`"header.X-..."`（正则） |
| `action` | `forward`（转发到中继）、`reject`、`queue`、`app` |
| `dest` | `action="forward"` 时的中继名称或 SIP URI |
| `select` | 多目标选择：`sequential`、`rr`、`parallel` |
| `rewrite` | 改写 `from.user`、`from.host`、`to.user`、`to.host`、`request_uri.user` 或 `header.*` |
| `disabled` | 停用规则但保留配置 |

---

## 5. 完整最小配置片段

```toml
http_addr = "0.0.0.0:18080"
database_url = "postgres://rustpbx:数据库密码@127.0.0.1:5432/rustpbx"

[console]
session_secret = "替换成随机串"

[proxy]
addr = "0.0.0.0"
udp_port = 15060
external_ip = "203.0.113.10"
sip_external_ip = "203.0.113.10"
rtp_start_port = 12000
rtp_end_port = 42000

[[proxy.user_backends]]
type = "extension"

[proxy.trunks.operator]
dest = "sip:203.0.113.50:5060"
username = "线路账号"
password = "线路密码"
register_enabled = true
codec = ["pcma", "pcmu"]
max_calls = 10
direction = "outbound"

[[proxy.routes]]
name = "outbound-mobile"
priority = 10
action = "forward"
dest = "operator"
select = "sequential"

[proxy.routes.match]
"to.user" = "^1[3-9][0-9]{9}$"

[proxy.routes.rewrite]
"from.user" = "021xxxxxxxx"
```

> 如还要保留内存测试账号，在 `[[proxy.user_backends]]` 里再加一段 `type = "memory"`（见 2.3 节）。

---

## 6. 验证与外呼测试

### 6.1 配置与启动

```bash
cd /home/ubuntu/rustpbx-ubuntu24-x86_64
./rustpbx --conf ./config.toml check-config
# 重启服务（systemd 或 pkill + nohup，见运维手册）
curl -fsS http://127.0.0.1:18080/ami/v1/health
```

健康检查返回中确认 `"sipserver":{"dashmaps":{"trunks":N,...}}` 的 `trunks` 数量 ≥ 1，说明中继已加载。

### 6.2 分机注册

1. Console → **Extensions** 新建分机（如 `1001`），进入详情页复制 SIP 密码。
2. 软电话配置：服务器 `101.35.214.198`、Domain 同服务器 IP、端口 `15060`、UDP、用户名/认证名 `1001`、密码为 SIP 密码。
3. 注册成功：分机详情页注册状态为 active；日志可见认证成功。

### 6.3 发起外呼

软电话拨打一个真实手机号（按你的路由规则格式，如 `13800138000`）。

- Console → **Call Records（通话记录）** 应生成 CDR；
- 日志（`/home/ubuntu/rustpbx.log` 或 `journalctl -u rustpbx`）可看到路由匹配、INVITE 发送、运营商响应码；
- SIP 抓包：Console → **SIP Flow** 可查看 SIP 信令梯形图（ladder）。

### 6.4 通过 HTTP API 外呼（可选）

`/ami/v1/outbound/dial` 默认开启（`[outbound] enabled = true`），来源 IP 由 `[ami] allows` 白名单控制（默认仅 `127.0.0.1`、`::1`）。本机调用示例：

```bash
curl -N -X POST http://127.0.0.1:18080/ami/v1/outbound/dial \
  -H 'Content-Type: application/json' \
  -d '{"caller_id":"sip:1001@pbx.local","destination":"13800138000","trunk":"operator"}'
```

接口返回 SSE 事件流（`call_answered`、`hangup` 等），请求字段还支持 `call_id`、`session_id`、`extra_headers`、`ring_timeout` 等，完整约定以 `src/outbound/request.rs` 与 `docs/api_integration_guide_zh.md` 为准。

---

## 7. 常见问题排查

| 现象 | 排查方向 |
|---|---|
| 软电话注册报密码不正确 | 看日志是 `authenticate_request missing`（客户端没发凭据/Domain 填错内网 IP）还是 `BadCredentials`（SIP 密码错）还是 `UnknownUser`（`type = "extension"` 未配置或分机号不存在） |
| 拨号后立即 403/404 | 路由未匹配（`to.user` 正则与拨号格式不符）；或路由 `dest` 与中继名称不一致；或中继 `disabled` |
| 拨通但对方/自己听不到声音 | `external_ip`/`sip_external_ip` 未设为公网 IP；防火墙未放行 RTP UDP 端口；编解码不匹配（`codec` 与运营商不一致，系统不做转码） |
| 运营商回 401/403 | 中继的 `username`/`password` 或 IP 白名单不对；主叫号码未报备/格式不对 |
| 运营商回 404/484 号码不存在 | 被叫号码格式不符（缺 `0`/`0086`/`+86` 前缀），在路由 `rewrite` 里按线路商要求改写 |
| 呼叫被限流/拒绝 | 达到 `max_calls` 或 `max_cps`；或线路商侧并发/频次限制 |
| 并发大时丢呼叫 | 检查 `[outbound] max_concurrent` 与中继 `max_calls` 配置 |

排查顺序：先看健康检查 `trunks` 数 → 看启动日志是否有中继解析错误 → 看拨号时日志的路由匹配和上游响应 → 必要时看 SIP Flow 抓包。

---

## 8. 批量 / AI 外呼（可选）

单条外呼跑通后，如需活动式批量外呼/AI 语音外呼，再增加：

```toml
[campaign]
enabled = true
database_url = "postgres://rustpbx:数据库密码@127.0.0.1:5432/rustpbx"  # 或独立库
outbound_url = "http://127.0.0.1:18080/ami/v1/outbound/dial"
rwi_ws_url = "ws://127.0.0.1:18080/rwi/v1"
default_caller_id = "sip:021xxxxxxxx@pbx.local"
max_concurrent_calls = 10
[[campaign.bootstrap_tokens]]
token = "替换成强随机令牌"
tenant_id = 1
name = "platform-admin"
scopes = ["campaign:read", "campaign:write", "campaign:admin"]

[billing]
enabled = true
database_url = "postgres://rustpbx:数据库密码@127.0.0.1:5432/rustpbx"
```

AI 语音对话另需 `[[realtime]]` 配置 LLM/TTS/ASR 的 WebSocket 地址与 key。详见
`docs/campaign-ai-outbound-plan_zh.md` 与 `docs/config/04-routing_zh.md`。

---

## 9. 安全与合规提醒

- 控制台不要以明文 HTTP 对全部公网开放；前置 HTTPS 反向代理后把 `[console] secure_cookie` 设为 `true`。
- `config.toml` 中的数据库密码、线路密码、令牌用 `env:` / `file:` 引用并限制文件权限。
- 删除或修改默认弱密码 memory 测试账号。
- 外呼主叫号码必须与报备一致；遵守运营商及监管对营销外呼时段、频次、退订的要求。
