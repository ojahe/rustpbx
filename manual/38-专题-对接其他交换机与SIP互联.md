# 38 · 专题：对接其他交换机与 SIP 互联（FreeSWITCH / Asterisk / Kamailio / SBC）

> 阅读对象：系统搭建与运维人员、实施工程师、架构师；二开对接人员可重点看 §3、§5、§9。
> 前置：已按 [20-系统搭建与配置手册.md](20-系统搭建与配置手册.md) 部署，按 [30-专题-外呼配置与使用.md](30-专题-外呼配置与使用.md) 理解 Trunk 与路由基础。
> 零基础概念回顾见 [00-零基础入门与术语.md](00-零基础入门与术语.md)。
>
> **与第 30 册的分工**：第 30 册讲「RustPBX ↔ 运营商 SIP Trunk（打外线/接外线）」；本册讲「RustPBX ↔ 另一台 PBX / 软交换 / SBC（系统互联、迁移、级联、旁路）」，例如把现有 FreeSWITCH 或 Asterisk 逐步替换成 RustPBX 时的并存互通。

---

## 本文包含

1. [零基础：两台交换机互联到底在连什么](#1-零基础两台交换机互联到底在连什么)
2. [互联前的 9 项规划清单](#2-互联前的-9-项规划清单)
3. [场景 A：RustPBX ↔ FreeSWITCH 双向 IP 中继（最常用）](#3-场景-arustpbx--freeswitch-双向-ip-中继最常用)
4. [场景 B：FreeSWITCH / Asterisk 作为分机注册到 RustPBX](#4-场景-bfreeswitch--asterisk-作为分机注册到-rustpbx)
5. [场景 C：RustPBX 注册到上游 FreeSWITCH / 软交换](#5-场景-crustpbx-注册到上游-freeswitch--软交换)
6. [场景 D：Asterisk / Kamailio / OpenSIPS / SBC 对接要点](#6-场景-dasterisk--kamailio--opensips--sbc-对接要点)
7. [场景 E：多上游容灾、双活与媒体路径选择](#7-场景-e多上游容灾双活与媒体路径选择)
8. [安全、号码与合规加固](#8-安全号码与合规加固)
9. [互通验证、测试门禁与当前实测边界](#9-互通验证测试门禁与当前实测边界)
10. [排障速查表](#10-排障速查表)
11. [延伸阅读](#11-延伸阅读)

---

## 1. 零基础：两台交换机互联到底在连什么

如果你不熟悉 PBX/SIP，先用「两个公司总机」类比：

- **PBX（交换机）** = 公司总机，负责分机注册、拨号计划、转接、录音。
- **SIP** = 总机之间约定好的「通话商量语言」，只负责「我要呼叫谁、我支持什么编码、通话结束了」；**声音不走 SIP**。
- **SDP** = 夹在 SIP 消息里的一张「声音参数卡」，写明「我的 RTP 收听地址是 10.0.0.5:12000，支持 PCMU/PCMA」。
- **RTP** = 真正搬运语音包的通道，UDP。

所以「RustPBX 对接 FreeSWITCH」不是把两台机器网线连上就能打电话，而是要让双方在三件事上达成一致：

| 层面 | 要对齐什么 | 不对齐的典型症状 |
|---|---|---|
| **信令（SIP）** | IP/端口、传输（UDP/TCP/TLS）、认证（Digest 或 IP 白名单）、被叫号码格式、Realm/Domain | 401/403 认证失败、404 找不到路由、挂着不响 |
| **媒体（SDP/RTP）** | 双方 RTP 地址可达、编解码交集、NAT 公网地址、DTMF 方式 | 「接通了但没声音」「单通」「按键菜单不灵」 |
| **业务（路由/号码）** | 哪段号码走哪台、主叫号码是否可信、转接/保持/录音怎么传递、话单归谁 | 打错方向、主叫被改、转接后断话、话单重复 |

### 1.1 三种最常见的互联关系

| 模式 | 谁主动 | 适用场景 | RustPBX 侧对应能力 |
|---|---|---|---|
| **IP 中继直连（Peer / Trunking）** | 双方都不注册，按 IP 或 Digest 直接互发 INVITE | 两台 PBX 地位平等、迁移期并存、分公司互联 | `[proxy.trunks.<name>]` + `[[proxy.routes]]` + `inbound_hosts` |
| **注册级联（Registration）** | 一侧向另一侧 REGISTER | 下游 PBX 只有动态公网 IP；或上游统一管理账号 | 主动注册：`register_enabled`；被注册：分机/用户后端 + `realms` |
| **SBC / 路由代理中转** | 由 Kamailio / OpenSIPS / SBC 转发 | 多租户、运营商级 NAT、负载均衡、安全边界 | Trunk 指向 SBC + `header_passthrough` / `PAI` / `session_id_header` |

### 1.2 B2BUA 意味着什么（很多人踩的坑）

RustPBX 是 **B2BUA（背靠背用户代理）**，不是简单的 SIP Proxy。一通「FreeSWITCH → RustPBX → 分机」的电话在 RustPBX 内部其实是**两条独立 SIP 对话**：

```
FreeSWITCH ──(腿 A: INVITE/RTP)──> RustPBX ──(腿 B: INVITE/RTP)──> 分机
                                    │
                                    ├ 鉴权 / 路由 / 号码改写
                                    ├ 两条腿的 SDP 各自重写、RTP 由媒体面桥接
                                    ├ CDR / 录音 / 质检 / 计费都在这里产生
```

因此：
- 两条腿的 `Call-ID`、Contact、SDP 地址可以不同（由 `call_id_mode`、`rewrite_hostport`、`media_mode` 等控制）；
- 自定义头**默认不会跨腿转发**（见 §8.3），要透传必须显式配置 `header_passthrough`；
- 录音、CDR、AI 应用、队列都可以插在中间，这是它比纯 Proxy 更适合做「渐进式替换」的原因；
- 但 B2BUA 必须终结并重新生成媒体，所以 NAT 与编解码配置比纯 SIP 代理更关键。

---

## 2. 互联前的 9 项规划清单

在写任何配置前，把下面这张表填完，能避开 80% 的联调时间：

| # | 项目 | 需要确认的问题 | RustPBX 对应配置 |
|---|---|---|---|
| 1 | 网络可达 | 双方 SIP 端口与 RTP 端口段是否互通？有无 NAT/防火墙？ | `[proxy] udp_port`、`rtp_start_port`/`rtp_end_port`、`external_ip`、`sip_external_ip` |
| 2 | 传输协议 | UDP / TCP / TLS(SIPS)？TLS 证书 SAN 是否匹配？ | `[proxy] tls_port`、`ssl_certificate`、`tls_ca_certificates`；Trunk `transport` |
| 3 | 认证方向 | IP 白名单，还是 Digest 用户名/密码？谁注册谁？ | `inbound_hosts`、`username` / `auth_username` / `password`、`register_enabled` |
| 4 | 域名/Realm | 被叫 URI 的 host 是 IP 还是域名？是否多域？ | `[proxy] realms`、`dest`、`rewrite."to.host"` |
| 5 | 号码规划 | 内线几位？互拨要不要加前缀（如 `9`、`/fs`、`<9000>`）？主叫是否报备？ | `[[proxy.routes]].match` / `rewrite`、`incoming_from_user_prefix`、`send_p_asserted_identity` |
| 6 | 编解码 | 双方共同支持哪些？是否需要 G.729 转码？（**RustPBX 不做 G.729 转码**，常用 `pcma`/`pcmu`/`g722`） | Trunk `codec`、`[[proxy.routes]].codecs` |
| 7 | 媒体路径 | 要让 RTP 直连（省资源）还是强制经过 RustPBX（要录音/质检/NAT）？ | `[proxy] media_proxy`、Trunk `media_mode`、`profile`、`external_ip`/`bind_ip` |
| 8 | DTMF / 早媒体 | RFC 2833 / info / inband？彩铃（183）要不要透传？支持 PRACK 吗？ | `support_prack`、`ringback`、`passthrough_custom_sdp_attrs` |
| 9 | 容量与容灾 | 并发、CPS、备用对端、失败切换条件、健康探测 | `max_calls`、`max_cps`、`backup_dest`、`health_check_*`、`retry_policy` |

> **强烈建议**：先在无 NAT 的同一局域网用两台机器（或一台机器的不同端口）跑通「注册 → 呼出 → 呼入 → 挂断 → 有声音」，再逐步加 NAT、TLS、认证与容灾。

---

## 3. 场景 A：RustPBX ↔ FreeSWITCH 双向 IP 中继（最常用）

### 3.1 拓扑与假设

```
   FreeSWITCH (192.168.10.20:5060)  <--SIP/UDP + RTP-->  RustPBX (192.168.10.30:15060)
   分机 1000-1999                                         分机 2000-2999
   :: 呼出前缀 "9" 送 RustPBX                              :: 呼出前缀 "8" 送 FreeSWITCH
```

- FreeSWITCH 分机 `1001` 拨 `92001` → FreeSWITCH 去掉 `9` → 送 `2001` 给 RustPBX → RustPBX 找到本地分机 `2001`。
- RustPBX 分机 `2001` 拨 `81001` → RustPBX 去掉 `8` → 送 `1001` 给 FreeSWITCH → FreeSWITCH 找到本地分机 `1001`。
- 双方通过 **IP 白名单**互信（也可改用 Digest，见 §3.4）。

### 3.2 RustPBX 侧配置

在 `config.toml` 中（或控制台 **SIP Trunk** 页面，快捷键 `/console/sip-trunk`）：

```toml
# 公网/跨域部署才需要；纯内网可填本机内网 IP
[proxy]
addr = "0.0.0.0"
udp_port = 15060
external_ip = "192.168.10.30"
sip_external_ip = "192.168.10.30"
rtp_start_port = 12000
rtp_end_port = 30000
realms = ["pbx.local"]
media_proxy = "all"          # 互联场景建议桥接媒体，便于录音/排障；纯内网可改 auto

# 指向 FreeSWITCH 的中继
[proxy.trunks.freeswitch]
dest = "sip:192.168.10.20:5060"
transport = "udp"
codec = ["pcma", "pcmu"]     # 必须与 FreeSWITCH 的编解码有交集
direction = "bidirectional"
inbound_hosts = ["192.168.10.20"]   # 只接受来自 FreeSWITCH 的入局呼叫
weight = 10
max_calls = 50
max_cps = 10
# 让呼入的 From 保留原始主叫，便于 FreeSWITCH 侧话单/来电显示
nat_fix = true
# 若需要把 X- 开头随路元数据带到 FreeSWITCH：
# header_passthrough = { mode = "x_only" }
```

**入局路由**（来自 FreeSWITCH 的呼叫，在 RustPBX 本地落分机）：

```toml
[[proxy.routes]]
name = "from-freeswitch-to-local"
priority = 100
direction = "inbound"
source_trunks = ["freeswitch"]

[proxy.routes.match]
"to.user" = "^2[0-9]{3}$"      # 2000-2999 是 RustPBX 的分机段
# 若 FreeSWITCH 送来带前缀的号码，可先剥前缀：
# [proxy.routes.rewrite]
# "to.user" = "{1}"            # 配合 match "to.user" = "^9(2[0-9]{3})$"

# 不写 action = "forward"、不写 dest，即走本地分机处理
```

**出局路由**（RustPBX 分机拨 `8` + 1000 段时送 FreeSWITCH）：

```toml
[[proxy.routes]]
name = "to-freeswitch-8xxx"
priority = 100
direction = "outbound"

[proxy.routes.match]
"to.user" = "^8(1[0-9]{3})$"

[proxy.routes.rewrite]
"to.user" = "{1}"              # 去掉前缀 8，仅把 1001 送给 FreeSWITCH
"from.user" = "2000"           # 按需统一主叫；不写则保留分机号

action = "forward"
dest = "freeswitch"
select = "sequential"
```

> **路由优先级**：`priority` 数值越大越先求值；同优先级按定义顺序。字段与改写语法详见 [30-专题-外呼配置与使用.md](30-专题-外呼配置与使用.md) 与 `docs/config/04-routing_zh.md`。
> 控制台保存后自动热加载，或调用 `POST /ami/v1/reload/trunks` 与 `POST /ami/v1/reload/routes`。

### 3.3 FreeSWITCH 侧参考配置（非 RustPBX 代码）

以下是 FreeSWITCH 侧常见写法，用于对照联调；以你实际 FreeSWITCH 版本与目录为准。

`conf/sip_profiles/external/rustpbx.xml`：

```xml
<gateway name="rustpbx">
  <param name="realm" value="192.168.10.30:15060"/>
  <param name="username" value="fs-to-rustpbx"/>
  <param name="password" value="CHANGE_ME"/>
  <param name="register" value="false"/>
  <param name="caller-id-in-from" value="true"/>
  <param name="ping" value="30"/>
</gateway>
```

`conf/dialplan/public/00_from_rustpbx.xml`（接受来自 RustPBX 的入局）：

```xml
<extension name="from-rustpbx">
  <condition field="network_addr" expression="^192\.168\.10\.30$"/>
  <condition field="destination_number" expression="^(1[0-9]{3})$">
    <action application="bridge" data="user/$1@default"/>
  </condition>
</extension>
```

`conf/dialplan/default/00_to_rustpbx.xml`（分机拨 `9` + 2000 段）：

```xml
<extension name="to-rustpbx">
  <condition field="destination_number" expression="^9(2[0-9]{3})$">
    <action application="set" data="effective_caller_id_number=1001"/>
    <action application="bridge" data="sofia/gateway/rustpbx/$1"/>
  </condition>
</extension>
```

> **注意**：如果 FreeSWITCH 侧按 IP 白名单互信，`username`/`password` 也仍建议填一个固定值用于标识；若启用 Digest，则 RustPBX 侧 Trunk 必须配同样的 `username`/`password`，且 FreeSWITCH 的 `sip_profiles/external.xml` 需 `<param name="accept-blind-auth" value="true"/>` 或对应 acl 放行。

### 3.4 把 IP 白名单换成 Digest 认证

IP 白名单只适合固定 IP、可信内网。跨公网或对方 IP 不固定时改用 Digest：

```toml
[proxy.trunks.freeswitch]
dest = "sip:fs.example.com:5060"
username = "rustpbx-to-fs"              # REGISTER 身份 + 默认 Digest 用户名
auth_username = "rustpbx-to-fs@fs.example.com"  # 独立 Digest 用户名（IMS/带域名场景）
password = "env:FS_TRUNK_PASSWORD"      # 强烈建议 env: / file: 引用，不写明文
register_enabled = false                # IP 直连可不注册；401/407 时照样质询
max_calls = 50
max_cps = 10
```

`password` 支持 `env:` / `file:` 密钥引用（见 [20-系统搭建与配置手册.md](20-系统搭建与配置手册.md)），不要写进 git。

### 3.5 双向拨测与判据

| 方向 | 拨测动作 | 成功判据 |
|---|---|---|
| RustPBX → FreeSWITCH | 分机 `2001` 拨 `81001` | FreeSWITCH 日志出现 `INVITE sip:1001`，`1001` 振铃，双方有声，挂断后两边都有 CDR |
| FreeSWITCH → RustPBX | 分机 `1001` 拨 `92001` 或 `fs_cli -x "originate user/1001 92001"` | RustPBX `/console/call-records` 出现入局 CDR，`2001` 振铃，双方有声 |
| 媒体 | 通话中查看 SIP Flow | 两条腿均有 `200 OK` + RTP 包计数，无单通 |
| 认证 | 抓包或 SIP Flow | 401 → 带 `Authorization` 的 INVITE → 200 OK |
| 挂断 | 任一侧挂机 | 双方 `BYE` 对齐，无残留对话，`/ami/v1/health` 的 `dialogs` 归零 |

可以在 **Web Console → 通话记录 → 详情 → Signalling** 看完整 SIP Flow 与 RTP 计数（见 `../docs/screenshots/call-detail-sipflow.png`）。

---

## 4. 场景 B：FreeSWITCH / Asterisk 作为分机注册到 RustPBX

适用于「RustPBX 做上游总机，FreeSWITCH 只在分支机房做媒体/IVR 网关」的级联结构。

```
   FreeSWITCH (作为 SIP UA) ──REGISTER──> RustPBX ( registrar / registrar_server )
   FS 本地分机 1001 ──> FS ──(以账号 branch01  registration)──> RustPBX ──> 其他分机/Trunk
```

### 4.1 RustPBX 侧

1. 在 Console **Extensions** 建一个普通分机（例如 `branch01` / 密码 `env:BRANCH01_PASSWORD`），或由用户后端统一鉴权。
2. 确认 `[proxy] realms` 包含该 SIP URI 的域名；如果 FreeSWITCH 用 IP 注册，确保 Realm 与 Contact 一致。
3. 若希望分支呼入自动进入某个队列/IVR，配一条 `source_trunks` 或按 `from.user = "branch01"` 匹配的路由。

```toml
[[proxy.routes]]
name = "from-branch-freeswitch"
priority = 90

[proxy.routes.match]
"from.user" = "^branch01$"

action = "queue"
queue = "support_main"
```

### 4.2 FreeSWITCH 侧参考配置

`conf/sip_profiles/external/rustpbx_reg.xml`：

```xml
<gateway name="rustpbx_reg">
  <param name="realm" value="192.168.10.30:15060"/>
  <param name="username" value="branch01"/>
  <param name="password" value="CHANGE_ME"/>
  <param name="register" value="true"/>
  <param name="register-transport" value="udp"/>
  <param name="retry-seconds" value="30"/>
</gateway>
```

拨号计划把 FS 本地分机呼叫经此网关送出：

```xml
<extension name="out-to-rustpbx">
  <condition field="destination_number" expression="^(2[0-9]{3})$">
    <action application="bridge" data="sofia/gateway/rustpbx_reg/$1"/>
  </condition>
</extension>
```

**验证**：RustPBX `/console/locator` 或 `/ami/v1/health` 的 `locator.online_users` / `online_locations` 应 > 0；`fs_cli -x "sofia status gateway rustpbx_reg"` 显示 `REGED`。

---

## 5. 场景 C：RustPBX 注册到上游 FreeSWITCH / 软交换

适用于「RustPBX 在分支、上游 FreeSWITCH 统一分配号码与鉴权」或「对端只接受注册用户呼出」。

```toml
[proxy.trunks.upstream_fs]
dest = "sip:fs-headquarters.example.com:5060"
outbound_proxy = "10.0.0.1:5060"          # 可选：REGISTER 经 outbound proxy 发送，dest 仍为注册商
username = "branch-rustpbx"
password = "env:UPSTREAM_FS_PASSWORD"
register_enabled = true
register_expires = 3600
register_extra_headers = { "X-Client-ID" = "rustpbx-branch-01" }
codec = ["pcma", "pcmu"]
max_calls = 30
max_cps = 5
direction = "bidirectional"
inbound_hosts = ["10.0.0.1"]
```

字段含义（以 `src/proxy/routing/mod.rs` 的 `TrunkConfig` 为准）：
- `dest`：REGISTER 的 Request-URI / From / To 中的注册商地址；
- `outbound_proxy`：REGISTER 实际发送经过的代理（可选，与 `dest` 分离）；
- `username`：REGISTER 身份的 user part，也是默认 Digest 用户名；
- `auth_username`：独立 Digest 用户名（IMS 私有标识等场景）；
- `register_expires`：注册有效期（秒）；
- `register_extra_headers`：附加到 REGISTER 的自定义头。

上游 FreeSWITCH 侧需建一个 `SIP URI` 用户或 gateway 认证项，并允许该账号呼出；入局呼叫要让上游把 INVITE 发到 RustPBX 当前注册的 Contact（含 `nat_fix` 修正后的实际来源地址）。

---

## 6. 场景 D：Asterisk / Kamailio / OpenSIPS / SBC 对接要点

RustPBX 侧的 Trunk + 路由写法与 §3 完全一致，差别主要在**对端配置与常见坑**：

### 6.1 Asterisk（chan_pjsip 为例）

| 对端配置项 | 示例/说明 |
|---|---|
| `endpoint` | `type=endpoint`, `context=from-rustpbx`, `disallow=all`, `allow=ulaw,alaw`, `dtmf_mode=rfc4733` |
| `transport` | `type=transport`, `protocol=udp`, `bind=0.0.0.0:5060` |
| `auth` | `type=auth`, `auth_type=userpass`, `username=...`, `password=...` |
| `aor` | `type=aor`, `contact=sip:192.168.10.30:15060`（IP 直连）或 `remove_existing=yes` + `max_contacts=1`（注册） |
| `identify` | `type=identify`, `endpoint=rustpbx`, `match=192.168.10.30`（IP 白名单识别） |
| `extensions.conf` | `[from-rustpbx]` 里按 `exten => _2XXX,1,Dial(PJSIP/2001)` 路由；`[default]` 拨 `9` 前缀走 `Dial(PJSIP/rustpbx/${EXTEN:1})` |

**易踩坑**：Asterisk 默认 `rtp_symmetric`/`rewrite_contact`/`direct_media` 与 NAT 关系密切；若「接通无声音」，优先核对 `direct_media=no` 与 RustPBX 侧 `external_ip`、`media_proxy="all"`。

### 6.2 Kamailio / OpenSIPS（SIP 路由代理）

Kamailio/OpenSIPS 常作为 SBC/负载均衡放在 RustPBX 前面，此时 RustPBX 的 Trunk 指向 SBC 的 VIP，SBC 按前缀/权重分发到多台 RustPBX：

- **信令**：SBC 转发 INVITE 时保留 `Record-Route` 或做 `t_relay()`；若做拓扑隐藏（topology hiding），注意 `From`/`To`/`Call-ID` 会被改写，RustPBX 侧需要相应放宽 `inbound_hosts` 与 `realms`。
- **媒体**：若 SBC 做 RTP 中继（media relay），RustPBX 的 `external_ip` 应填 SBC 公布的媒体地址，或使用 `[[network_profile]]` 为 SBC 方向单独指定 `external_ip`/`bind_ip`。
- **自定义头**：SBC 转发 `X-` 头时，RustPBX 需按 §8.3 配 `header_passthrough`，否则头会被 B2BUA 丢弃。
- **会话关联**：跨多跳时建议统一 `session_id_header`（Trunk 级或 `[proxy].session_id_default_header`），便于跨系统追踪同一通电话。

### 6.3 运营商 SBC / IMS / Microsoft Teams Direct Routing

- **SIP over TLS + SRTP**：配置 `[proxy] tls_port = 5061`、`ssl_certificate`、`tls_ca_certificates`，Trunk `transport = "tls"`；证书 SAN 必须包含对端校验的主机名。
- **IMS**：`TrunkConfig.auth_username` 可填带域名的私有标识；`register_extra_headers` 可补 IMS 专用头。
- **Teams Direct Routing**：已有 TLS、REGISTER/OPTIONS 健康检查、SRTP/SDES 互通基础（`tests/proxy_flow/test_sdes_interop_e2e.rs`），但 Teams 特定的 503/SRTP 回落、证书 SAN/SNI 与媒体旁路细节**仍属待做能力**，见 `docs/long-tail-protocols_zh.md`。
- **STIR/SHAKEN**：本发行版已含吊销检查（CRL/OCSP）相关实现，涉及主叫身份验证时见 `manual/37-专题-其他配置.md`。

---

## 7. 场景 E：多上游容灾、双活与媒体路径选择

### 7.1 主备 / 负载分担

```toml
[proxy.trunks.fs_primary]
dest = "sip:fs-a.internal:5060"
inbound_hosts = ["10.0.1.10"]
weight = 10
max_calls = 50
max_cps = 10
health_check_enabled = true
health_check_interval_secs = 30
health_check_probe_count = 3
health_check_fallback_trunk = "fs_backup"
max_ring_time = 20
retry_policy = { status_codes = [408, 503] }   # 这些失败码才切到下一候选

[proxy.trunks.fs_backup]
dest = "sip:fs-b.internal:5060"
backup_dest = "sip:fs-c.internal:5060"
inbound_hosts = ["10.0.2.10"]
weight = 5
max_calls = 30
max_cps = 5
```

路由侧支持目标选择策略：`select = "sequential"`（按序）、`"rr"`（轮询）、`"parallel"`（并行分叉）；`dest` 也可写成逗号/多目标列表。演练规则见 `docs/trunk-retry.md`：
- `retry_policy.status_codes` 为 300–699 的最终失败码；空列表表示该 Trunk 不切换；
- `max_ring_time` 在顺序多目标中限制**单次尝试**时长，超时取消并以 `408` 失败，若 `408` 在 `status_codes` 中则继续尝试下一目标；
- 全局/路由的 `max_ring_time` 约束**整条呼叫序列**；已接听、主叫挂断、候选耗尽都会停止重试；
- 并行分叉不走 `retry_policy`。

### 7.2 媒体模式怎么选

| 模式 | 行为 | 何时用 |
|---|---|---|
| `media_proxy = "all"` | 所有呼叫媒体经过 RustPBX 桥接 | 需要录音、AI、质检、NAT 穿越、跨网段互联（**推荐互联场景默认**） |
| `media_proxy = "auto"` | 仅应用/队列流程桥接，普通转发直连 | 内网可信、追求低延迟与省资源 |
| `media_mode = "none"` / `"bypass"` | SDP 透传或仅改写、RTP 直连 | 两端都在同一可信网段且不需要录音 |
| `media_mode = "force_transcode"` | 强制经过 PBX 转码/桥接 | 编码不一致或需要统一媒体处理 |

> 注意：RustPBX 不做 G.729 转码。若 FreeSWITCH 侧只允许 G.729，需要在 FreeSWITCH 侧把它转成 PCMU/PCMA，或在 Trunk `codec` 中协商出双方共同编码。

### 7.3 多出口网络配置档

当 RustPBX 同时面向公网运营商和内网 FreeSWITCH，需要不同的 SDP 公布地址时，用 `[[network_profile]]` 并在 Trunk 上引用 `profile`；也可以直接在 Trunk 上覆盖 `external_ip` / `bind_ip`（例如对端在 Tailscale/WireGuard 覆盖网络中）。详见 `docs/config/01-platform_zh.md` 与 `docs/config/06-media-recording_zh.md`。

---

## 8. 安全、号码与合规加固

### 8.1 别把互联端口裸奔到公网

| 措施 | 配置 |
|---|---|
| SIP 入站 IP 白名单 | Trunk `inbound_hosts = ["<对端IP or CIDR>"]`；`nat_fix` 判断来源 IP 时仅支持 IP/CIDR 字面量 |
| Realm 限定 | `[proxy] realms = ["pbx.local"]`，避免任意域请求被当作本地域 |
| 扫描器过滤 | `[proxy] ua_block_scanners = true`（默认开）、`ua_black_list` / `ua_white_list` |
| 频率限制 | `[proxy] frequency_limiter = "100/60s"` |
| 传输加密 | 跨公网互联用 `transport = "tls"` + `[proxy] tls_port = 5061` + `tls_ca_certificates` |
| 管理面隔离 | `[ami] allows` 仅放行监控/运维机；Console 走 HTTPS 反代，见 `31`/`20` 册 |
| 口令不入库 | `password = "env:XXX"` 或 `"file:/etc/rustpbx/secrets/xxx"`；生产用独立强口令 |

### 8.2 主叫身份与号码规范化

- 入局剥前缀：`incoming_from_user_prefix`、`incoming_to_user_prefix`；或路由 `[proxy.routes.rewrite]` 正则捕获。
- 出站统一主叫：`rewrite."from.user" = "021xxxxxxxx"`；对端要求 P-Asserted-Identity 时设 Trunk `send_p_asserted_identity = true`（仅当主叫已报备/可信）。
- 自定义 SIP 头改写：Trunk `header_rules = [{ action = "add", name = "X-Source", value = "rustpbx" }]`；`header_rules` 在标准化出站头时生效，注意避免泄露内部凭据。
- 号码合规：国内对外呼出仍需企业资质、实名与主叫报备；PBX 互联不豁免电信监管要求。

### 8.3 自定义头透传（跨厂商对接最容易漏）

RustPBX 作为 B2BUA，对**外部中继目标默认不转发原始 INVITE 的自定义头**（内部同 Realm / 已注册 AOR 才全转发）。若 FreeSWITCH 侧依赖 `X-CRM-Ticket-Id`、`X-taskid` 等随路头，必须在对应 Trunk 上显式配置：

```toml
[proxy.trunks.freeswitch]
dest = "sip:192.168.10.20:5060"
header_passthrough = { mode = "whitelist", whitelist = ["X-CRM-Ticket-Id"] }
# header_passthrough = { mode = "x_only" }   # 仅 X- 前缀头，适合坐席随路元数据
# header_passthrough = { mode = "all" }      # 全部自定义头（注意不泄露内部令牌）
```

标准 SIP 头（Via/From/To/Call-ID/CSeq/Contact/PAI 等）始终不通过此规则转发。未配置而原始 INVITE 带自定义头时，会打 warn 日志列出被丢弃的头名，方便排障；也可用 HTTP Router 的 `with_original_headers` 按呼叫覆盖。

---

## 9. 互通验证、测试门禁与当前实测边界

### 9.1 互通矩阵现状（务必如实看待）

依据 `docs/interop-matrix_zh.md`（2026-12-28 更新）与本发行版 `docs/production-readiness_zh.md`：

| 对端 | 状态 | 说明 |
|---|---|---|
| **SIPp 3.8.0**（REGISTER Digest + INVITE/RTP/BYE） | ✅ **已实跑通过（stable）** | `register_success=true`、`invite_bye=true`、`rtp_sent=250`、`rtp_received=250`；`rustpbx-testkit gate` 8/8 协议向量通过，`release_ready=true` |
| **FreeSWITCH** | ⏳ **未执行（beta）** | 规划 Docker 适配器，需真实镜像与配置；不伪造观测 |
| **Asterisk** | ⏳ **未执行（beta）** | 同上 |
| **Kamailio / OpenSIPS / baresip** | ⏳ **未执行（beta/preview）** | 同上 |
| **真实运营商 / Teams / IMS** | ⏳ **需外部环境与凭据** | 见 `docs/long-tail-protocols_zh.md` |

**这意味着**：本册提供的是**基于源码字段与标准 SIP 语义的可执行对接方法**，不是已经替你实测过 FreeSWITCH 的「已验证通过」结论。生产接入前，请在你的环境按 §9.2 逐项验收并留档。

### 9.2 验收演练清单（逐项打勾）

| # | 场景 | 判据 |
|---|---|---|
| 1 | 注册（若采用注册模式） | REGISTER 401 → 认证 → 200 OK；`/ami/v1/health` 的 `locator.online_users` > 0 |
| 2 | RustPBX → FreeSWITCH 呼出 | 被叫振铃、接通、主叫显示正确、CDR 两腿完整 |
| 3 | FreeSWITCH → RustPBX 呼入 | 路由命中预期分机/队列/IVR，主叫号未被意外改写 |
| 4 | 双向媒体 | RTP 双向有包、无单通、无静音；`media_proxy="all"` 下录音可回放 |
| 5 | 编解码 | 抓包确认双方协商出预期编码（PCMU/PCMA/G.722） |
| 6 | DTMF | IVR 菜单按键可识别（RFC 2833/4733） |
| 7 | 早媒体/彩铃 | 183 带 SDP 时主叫听到对端彩铃；无 183 时听到本地 `ringback` |
| 8 | 转接/保持 | REFER / attended transfer 在两边都能完成并正确释放 |
| 9 | 挂断与话单 | 任一方先挂 BYE 对齐，无残留对话；双方 CDR 时长一致 |
| 10 | 失败与容灾 | 断主 Trunk 后按 `health_check_fallback_trunk` / `retry_policy` 切备用 |
| 11 | 并发与 CPS | 按 `max_calls` / `max_cps` 压测，超限按预期拒接或排队 |
| 12 | 自定义头 | 若启用 `header_passthrough`，对端能收到 `X-` 头 |

### 9.3 复现 SIPp 互通门禁

仓库已有可重复脚本（Linux 容器/主机）：

```bash
python3 scripts/run_interop_matrix.py \
  --bin /pkg/rustpbx --sipp /usr/local/bin/sipp \
  --testkit /pkg/testkit \
  --workdir /work/run --manifest /work/run/observations.json

cargo run -p rustpbx-testkit --bin rustpbx-testkit -- \
  gate --manifest /work/run/observations.json --json
```

要新增 FreeSWITCH/Asterisk 适配器，需按 `docs/interop-matrix_zh.md` §1 的 `InteropManifest` 契约产出 `observations.json`，再跑 `gate`（**不使用 `--allow-unverified`**），并把产物留档。详见 `docs/remaining-todo-guide_zh.md` 第 7 项与 `manual/51-上线发布与验收清单.md`。

---

## 10. 排障速查表

| 现象 | 先看哪里 | 常见原因与修法 |
|---|---|---|
| 呼出 `401`/`407` 循环 | 认证头 | `username`/`auth_username`/`password` 与对端不一致；对端 Realm 与 RustPBX 侧不匹配 |
| 呼出 `403 Forbidden` | 对端 ACL / 主叫 | 对端 IP 白名单未放行 RustPBX 出口 IP；主叫号码未报备；`from.user` 改写错 |
| 呼出 `404 Not Found` | 号码格式 / 路由 | 对端要求 `0086`/`+86` 前缀或分机号段不同；`[[proxy.routes]].match` 正则没命中 |
| 入局直接 `403` | `inbound_hosts` / `realms` | 对端来源 IP 不在白名单；`dest` 是域名而 `inbound_hosts` 只写了 IP；SBC 改了来源 IP |
| 接通但**没声音** | SDP / RTP 防火墙 | `external_ip` 填了私网 IP；RTP 端口段未放行；编解码无交集；`media_mode` 与对端直连预期冲突 |
| **单通**（一边听得见） | NAT / symmetric RTP | 一侧 NAT 未映射；用 `media_proxy="all"` 强制桥接，核对 `external_ip`/`bind_ip` 与 `nat_fix` |
| 按键 IVR 不识别 | DTMF | 对端用 inband DTMF；统一为 RFC 2833/4733；检查 `passthrough_custom_sdp_attrs` |
| 彩铃听不到 | 183 早媒体 | 对端不发 183；配置 `[proxy.audio_profile]` 或 Trunk `[proxy.trunks.<name>.ringback]` 的 `ring` |
| 注册反复掉线 | REGISTER / 心跳 | `register_expires` 太短、网络 NAT 超时；开 `health_check_enabled` 与 OPTIONS 保活 |
| 转接后断话 | REFER / Replaces | 对端不支持 REFER-with-Replaces；Trunk 设 `refer_replaces = false` 走服务端转接房间 |
| 通话几十秒自动断 | RTP 超时 / 会话定时器 | 默认 `rtp_timeout = 30` 秒无音频即挂断；核对 `[proxy] rtp_timeout` 与 `session_timer` |
| 自定义头丢失 | `header_passthrough` | 外部 Trunk 未配置转发规则；看 warn 日志中被丢弃的头名 |
| 主备不切换 | `retry_policy` | 失败码不在 `status_codes` 中；`max_ring_time` 全局先超时；`retry_policy` 为空列表 |
| 话单对不上 | 两腿 CDR / 时区 | 两边时钟不同步；确认哪一侧是 B2BUA 计费权威源，避免重复计费 |

**定位工具**：Console 的 `/console/call-records` → 详情 → Signalling（SIP Flow + RTP 包计数）；`/console/diagnostics` 的拨测与路由评估；`/ami/v1/health` 看 dialog/locator 计数；必要时在两端抓 SIP/RTP pcap。

---

## 11. 延伸阅读

- [00-零基础入门与术语.md](00-零基础入门与术语.md) — PBX / SIP / SDP / RTP 大白话
- [30-专题-外呼配置与使用.md](30-专题-外呼配置与使用.md) — 运营商 Trunk、号码改写、API 外呼
- [20-系统搭建与配置手册.md](20-系统搭建与配置手册.md) — NAT、防火墙、HTTPS 反代与密钥引用
- [21-运维监控安全与排障.md](21-运维监控安全与排障.md) — 监控、SIP Flow、排障总表
- [37-专题-其他配置.md](37-专题-其他配置.md) — TLS/ACME、STIR/SHAKEN、SIPREC、集群
- [40-二开对接指南.md](40-二开对接指南.md) — HTTP Router、RWI、AMI、Webhook
- [51-上线发布与验收清单.md](51-上线发布与验收清单.md) — 上线门禁与演练
- 仓库原始文档：`docs/interop-matrix_zh.md`、`docs/config/04-routing_zh.md`、`docs/config/05-trunks-queues_zh.md`、`docs/trunk-retry.md`、`docs/tls-deployment_zh.md`、`docs/long-tail-protocols_zh.md`、`docs/remaining-todo-guide_zh.md`

> **许可提示**：FreeSWITCH（MPL-2.0）、Asterisk（GPL-2.0）、Kamailio（GPL-2.0）等仅作为**互通对端与业务语义参考**，本发行版未复制其源码；上述对端配置片段为联调参考，不进入 RustPBX 的 MIT 许可范围。
