# TLS 部署与验证（HTTPS / WSS / SIP over TLS）

> 更新：2026-12-28。本文记录主程序内置 TLS 监听配置、Console 会话 Cookie 的 `Secure`
> 语义、以及可重复演练脚本 `scripts/tls_drill.sh` 的覆盖范围与当前状态。
> 证书与私钥由部署方自行签发/填写，不入库、不在文档中给出真实值。

## 1. 配置要点

```toml
# 主 HTTP/HTTPS 监听（Console、API、/ws 共用同一路由）
http_addr = "0.0.0.0:8080"
https_addr = "0.0.0.0:8443"
ssl_certificate = "/etc/rustpbx/certs/fullchain.pem"   # 服务器证书 + 中间证书
ssl_private_key = "/etc/rustpbx/certs/privkey.pem"

# SIP 传输：UDP + TLS（TLS 监听端口与证书；不写则沿用顶层证书）
[proxy]
udp_port = 5060
tls_port = 5061
ssl_certificate = "/etc/rustpbx/certs/fullchain.pem"
ssl_private_key = "/etc/rustpbx/certs/privkey.pem"
ws_handler = "/ws"   # SIP over WebSocket / WSS 路径（与 HTTP/HTTPS 同端口）
```

- `ssl_certificate` 必须是包含服务器证书与中间证书的 **fullchain**（PEM），`ssl_private_key`
  为对应私钥（PEM）；证书 SAN 必须包含客户端实际访问的主机名/IP（测试脚本使用
  `CN=localhost`、`SAN=DNS:localhost,IP:127.0.0.1`）。
- 未显式配置顶层证书时，程序也会自动探测 `config/certs/` 下的 `.crt` + `.key` 组合。
- WSS 与 HTTPS 共用同一 axum 路由（`https_addr`），握手时携带 `Sec-WebSocket-Protocol: sip`；
  TLS 上的 SIP over WS 帧为文本 SIP 消息，服务端按 WSS 处理（`Transport::Wss`）。
- SIP over TLS（`tls_port`）使用同一证书终止；出站 TLS 对端校验使用
  `[proxy] tls_ca_certificates`（见 `docs/config/02-proxy-core*.md`）。

## 2. Console 会话 Cookie 的 `Secure` 语义

- 直接命中 HTTPS 监听（`https_addr`）时，`/console/login` 下发的 `rustpbx_session` Cookie
  带 `Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=43200`。
- 实现机制：HTTPS 监听中间件为进程内请求打上内部标记 `x-rustpbx-tls: 1`（所有入站请求在
  进入路由前先剥离外部伪造的同名头），`is_secure_request()` 识别该标记即视为 TLS 连接；
  另保留反向代理场景的旧口径——仅当 `trust_forward_headers = true` 且
  `X-Forwarded-Proto: https` 时才信任代理头（`trust_forward_headers` 默认关闭，避免明文
  监听被伪造头欺骗）。
- 因此：直接在 `https_addr` 上访问即可获得 `Secure` Cookie，无需为了 Cookie 标记去开启
  `trust_forward_headers`；若 TLS 由外部反向代理终止，则必须显式开启
  `trust_forward_headers` 并确保代理覆盖/清理客户端传入的 `X-Forwarded-Proto`。
- 生产加固告警（`src/preflight.rs`）：`http_addr` 非 loopback 且未配置 `https_addr` 且
  `console.secure_cookie = false` 时启动告警；详见 `docs/production-secrets-and-rotation_zh.md` §3。

## 3. 可重复演练脚本

```bash
# 容器内（rustpbx 二进制 + 测试镜像 + 挂载脚本目录）
python3 scripts/tls_drill.py --help
# 或宿主包装：在 rustpbx-u24-test:local 容器内执行
scripts/tls_drill.sh
```

`scripts/tls_drill.py` 的行为（宿主 Windows/Linux 均可运行，依赖本机 `openssl` 与 Docker）：

1. 生成自签 CA 与服务器证书（`CN=localhost`，SAN `DNS:localhost,IP:127.0.0.1`；fullchain =
   server + CA），写入临时工作目录的 `certs/`。
2. 生成配置：`http_addr = 0.0.0.0:<port>`、`https_addr = 0.0.0.0:<tls_port>`、顶层
   `ssl_certificate/ssl_private_key`、`[proxy] udp_port/tls_port/ssl_certificate/ssl_private_key/
   ws_handler = "/ws"`、SQLite 临时库、Console 引导管理员、内存用户 `alice`。
3. 启动容器内 `rustpbx --conf <cfg> check-config` 与真实进程，依次断言：
   - `check_config_ok`：配置与端口校验通过；
   - `https_health_verified`：用 CA 校验服务器证书主机名访问 `https://localhost:<tls>/health` 成功；
   - `http_health_responds`：明文 HTTP 监听仍可用；
   - `https_rejects_untrusted_chain`：不信任该 CA 的客户端校验失败（确认证书确实被使用）；
   - `https_console_login_secure_cookie`：HTTPS 上 Console 登录 303 且 `rustpbx_session`
     Cookie 含 `Secure`、`HttpOnly`、`SameSite=Lax`；
   - `https_console_api_with_csrf`：带 `X-CSRF-Token` 的 Console API 调用成功；
   - `sip_tls_register_authenticated`：对 `tls_port` 发起 TLS 上的 SIP REGISTER，收到 401
     Digest 挑战后携带 `Authorization` 重发，最终 200 OK；
   - `wss_sip_register_authenticated`：TLS 上手工完成 WebSocket 握手
     （`GET /ws`，`Sec-WebSocket-Protocol: sip`），用掩码文本帧承载 SIP，完成同样的
     REGISTER → 401 → 200 流程（处理 ping/pong）。
4. 输出报告 `report.json`（每条断言名称/passed/detail、环境信息、证书目录），失败时保留
   工作目录便于排查；成功后自动清理容器。

## 4. 当前验证状态与证据

- 2026-12-28 首次演练（旧二进制，`E:\rustpbx-build\tls-work\run1\report.json`）：8/9 断言通过，
  唯一失败项 `https_console_login_secure_cookie`（303 登录成功，但 Cookie 缺少 `Secure`）。
  根因：`is_secure_request()` 仅信任 `trust_forward_headers=true` 时的
  `X-Forwarded-Proto: https`，直连内置 HTTPS 监听时该开关默认关闭。
- 修复：`src/app.rs` 增加 `mark_tls_terminated`（HTTPS 监听注入
  `x-rustpbx-tls: 1`）与 `strip_internal_tls_marker`（所有入站请求先剥离该头防伪造）；
  `src/console/handlers/user.rs::is_secure_request` 识别内部标记。
- 新 Linux release 二进制复跑（`E:\rustpbx-build\tls-work\run2\report.json`，
  最终二进制复验 `E:\rustpbx-build\tls-work\run3\report.json`）：**9/9 断言全 PASS**，
  `https_console_login_secure_cookie` 的 `Secure/HttpOnly/SameSite=Lax` 标志已具备。

## 5. 生产注意事项

- 生产建议仅暴露 HTTPS/TLS 端口；如保留明文 `http_addr`，限制在内网/回环或前置强制跳转。
- 私钥文件权限保持 `0600`，使用密钥引用/外部注入（`file:`/`vault:`）避免明文入库。
- 证书续期后发送 `SIGHUP` 触发热重载：`src/tls_reloader.rs::reload_configured_certificates`
  通过 `TlsReloaderRegistry` 同时重载 HTTPS（Axum rustls）与 SIP-TLS（rsipstack）证书，
  不重启进程；未配置显式路径时自动探测 `config/certs/*.crt` 与同名 `.key`。
  ACME 续期成功后亦调用同一重载入口。热重载演练脚本 `scripts/tls_reload_drill.py`
  （`--host` 支持 Linux 宿主直跑）实跑 **11/11 PASS**（`E:\rustpbx-build\tls-reload-work\report.json`）：
  HTTPS 与 SIP-TLS 对端证书指纹均更新且进程 PID 不变；失败仅记错误日志，不中断服务。
- SIP over TLS 对端证书校验依赖 `tls_ca_certificates`；自签对端需显式提供对应 CA。
- 本文覆盖的是传输层加密；SRTP/SDES/DTLS-SRTP 及 coturn 部署见
  `docs/webrtc-coturn-deployment_zh.md`。
