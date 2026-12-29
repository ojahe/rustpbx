# WebRTC 软电话与 coturn（STUN/TURN over TLS 443）部署指南

本文覆盖浏览器软电话（`static/phone.html`）从注册、呼叫到公网 NAT 穿透所需的部署步骤。
TURN 由标准开源实现 coturn 承担，RustPBX 自身不实现 TURN/ICE 中继，只负责：

- `[proxy] ws_handler`（默认 `/ws`）：SIP over WebSocket（`Sec-WebSocket-Protocol: sip`）入口，供浏览器注册/呼叫；
- `[proxy] ice_servers_path`（默认 `/iceservers`）：浏览器 ICE 配置发现端点，按 `[[ice_servers]]` 动态签发 TURN REST 临时凭据（`Cache-Control: no-store`，凭据含有效期）；
- `GET /api/config/phone`：静态软电话页面的公开配置（ws 路径、ICE 路径、Console 前缀等）；
- `crates/rustpbx-edge`：可选的边缘代理（TLS 终止、WebRTC HTTP/WS 反代、`srtp_required` 明文 SDP 拒绝；可选 `[sdp_rewrite]` 对外地址/端口改写，默认关闭），不做 ICE/TURN。

## 1. 组件与端口

| 组件 | 端口/协议 | 说明 |
| --- | --- | --- |
| RustPBX SIP/WS | 配置的 `ws_handler`（经 HTTP/HTTPS 端口） | 浏览器 SIP 信令 |
| RustPBX `/iceservers` | HTTP/HTTPS | 返回 `stun:`/`turn:`/`turns:` URL 与临时凭据 |
| coturn 监听 | 3478/UDP、3478/TCP | STUN/TURN（可选直连） |
| coturn 监听 | 5349/TCP（TLS）或 443/TCP（映射/直绑） | TURN over TLS，用于封禁非 443 端口的网络 |
| coturn relay | `min-port`~`max-port`/UDP | 实际媒体中继端口段，需放行并对公网可达 |

## 2. coturn 示例配置

`/etc/turnserver.conf`（关键项）：

```ini
listening-port=3478
tls-listening-port=5349
min-port=49160
max-port=49200

realm=turn.example.com
server-name=turn.example.com
fingerprint
no-cli
no-multicast-peers
no-tlsv1
no-tlsv1_1
stale-nonce=600

# TURN REST API 共享密钥：必须与 RustPBX [[ice_servers]].secrete 完全一致
use-auth-secret
static-auth-secret=replace-with-a-long-random-secret

# TURN over TLS 证书（建议使用受信任 CA 的完整链）
cert=/etc/coturn/fullchain.pem
pkey=/etc/coturn/privkey.pem

# 仅中继公网地址时显式指定外部 IP（云主机 NAT 场景）
# external-ip=203.0.113.10

log-file=stdout
```

启动（systemd 或容器示例）：

```bash
docker run -d --name coturn --network host \
  -v /etc/coturn/turnserver.conf:/etc/coturn/turnserver.conf:ro \
  -v /etc/coturn/fullchain.pem:/etc/coturn/fullchain.pem:ro \
  -v /etc/coturn/privkey.pem:/etc/coturn/privkey.pem:ro \
  coturn/coturn:4.6.3 -c /etc/coturn/turnserver.conf
```

## 3. TURN over TLS 443（受限网络穿透）

部分企业网络只放行 443/TCP。TURN 标准 TLS 端口是 5349，实践中两种做法：

1. **直接用 443 监听**：将 `tls-listening-port` 改为 `443`（或保留 5349 并将 443/TLS 端口转发到 5349）。要求 coturn 独占该地址的 443，不能与该地址上的 HTTPS 反向代理共存；若共存，需要让 RustPBX HTTPS/Console 走另一地址或由前端四层负载按 SNI 分流。
2. **端口映射**：保留 `tls-listening-port=5349`，在主机防火墙/云安全组/NAT 上将公网 443/TCP 转发到内网 5349/TCP（`iptables -t nat` 或云 LB 四层转发）。

对应的浏览器发现配置（`config.toml`）：

```toml
[[ice_servers]]
urls = [
  "stun:turn.example.com:3478",
  "turn:turn.example.com:3478?transport=udp",
  "turn:turn.example.com:3478?transport=tcp",
  "turns:turn.example.com:443?transport=tcp",
]
secrete = "replace-with-a-long-random-secret"
username = "rustpbx"   # user-id 后缀，不能含 ':'；默认 rustpbx
lifetime = 3600        # 临时凭据有效期（秒）
# encoding = "base64"  # coturn 使用 TURN REST API 默认 base64；miuturn 用 hex
```

RustPBX 在 `/iceservers` 按 `Base64(HMAC-SHA1(secrete, "<expiry>:<username>"))`（coturn REST API）
签发凭据，浏览器每次取配置都是短期凭据；`secrete` 与 `static-auth-secret` 必须一致。

## 4. 证书与可信链路

- coturn `cert` 需包含完整链（`fullchain.pem` 顺序：服务器证书 + 中间证书），`pkey` 与证书匹配；`tls-listening-port` 仅接受 TLS 1.2+（`no-tlsv1`/`no-tlsv1_1`）。
- 浏览器通过 HTTPS 页面加载软电话时，`wss://` 与 `turns:` 同样要求有效证书（自签证书会被 Chrome/Edge 拒绝或需要手动信任）。
- 若使用 `crates/rustpbx-edge` 做 TLS 终止与 WebRTC HTTP/WS 反代，TLS 在 edge 终结后转发到内网 RustPBX 的 `ws_handler`；TURN 仍由 coturn 承担（见 `config/edge.toml`）。

## 5. 防火墙与安全组清单

- 放行 3478/UDP、3478/TCP（如不需要 UDP 可只留 TCP/TLS）。
- 放行 443/TCP（TURN over TLS 映射）或 5349/TCP。
- 放行 coturn relay 端口段 `min-port`~`max-port` 的 UDP（默认示例 `49160-49200/UDP`）。
- 放行 RustPBX SIP/WS 入口对应的 TCP/HTTP(S) 端口；`/iceservers` 与静态页面同源暴露。
- 云主机位于 NAT 后时配置 `external-ip`，并确保安全组放行 relay 端口到公网。

## 6. 验证步骤

1. 配置校验：`GET /iceservers` 返回 JSON 数组，含配置的 `urls` 与 `username`/`credential`；`config.toml` 中 `secrete` 非空、`username` 不含冒号。
2. 证书：`openssl s_client -connect turn.example.com:443 -servername turn.example.com` 应返回完整链且校验通过。
3. Trickle ICE：浏览器打开 `https://<pbx>/trickle-ice/`（外部工具）或直接使用软电话页面，填入 `/iceservers` 返回的 `urls` 与临时凭据，确认 `relay` 候选出现。
4. 软电话：访问 `https://<pbx>/static/phone.html`（静态目录以 `[proxy].static_path` 为准），使用分机凭据注册，状态显示已注册；拨打内部分机或 PSTN 号码，双向音频通过 coturn relay。
5. 强制 SRTP 场景可在边缘（edge）启用 `srtp_required`：对明文 SDP 的 INVITE 返回 488；主 PBX 侧对 SDES-SRTP（`RTP/SAVP`+`a=crypto`）与 DTLS-SRTP（WebRTC）均按协商结果建立对应媒体腿。

## 7. 常见问题

- 注册成功但无声音：多为 relay 端口段未放行或 `external-ip` 未配置；检查 coturn 日志中 `relay` 分配地址。
- 仅 `turn:` 可用而 `turns:` 超时：443 被 HTTPS 服务占用或防火墙未放行；改用独立 IP 或四层转发。
- 凭据被拒（401/438）：`secrete` 与 `static-auth-secret` 不一致，或浏览器缓存了过期凭据（`lifetime` 到期需重新请求 `/iceservers`）。
- 跨 NAT 单通：检查 `[proxy]` 的 `external_ip` / `sip_external_ip` 与 `media_proxy`（锚定媒体时 RTP 端口段也需放行）。
