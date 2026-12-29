# RustPBX 本机体验操作手册（Windows + Android）

> 适用日期：2026-12-15  
> 适用范围：当前本机 trial 环境。RustPBX 项目独立放在 `d:/rustpbx`，不要和 `d:/siphon-pbx` 混在一起。  
> 本手册中的账号、密码和 IP 只用于本机/局域网体验，不要直接用于公网。

## 0. 一页速查

| 项目 | 值 |
|---|---|
| RustPBX 项目目录 | `d:/rustpbx` |
| 本地配置文件 | `d:/rustpbx/config.toml.local` |
| 数据目录 | `d:/rustpbx/data` |
| Docker 容器 | `rustpbx-trial` |
| Web 后台登录 | `http://127.0.0.1:18080/console/login` |
| Web 配置页 | `http://127.0.0.1:18080/console/settings` |
| 后台账号 | `admin / admin123456` |
| SIP 分机 | `bob / 123456`、`alice / 123456` |
| SIP 服务器（本机 Windows） | `127.0.0.1:15060` |
| SIP 服务器（手机/局域网） | `192.168.11.170:15060` |
| SIP 传输协议 | `UDP` |
| RTP 端口范围 | `20000-20200/udp` |
| Web 主机端口 | 主机 `18080` → 容器 `8080` |

注意：Web 后台不要用 `/register`。当前配置里注册 intentionally disabled，`/register` 是正常的“注册已禁用”页面。后台账号通过命令行创建，登录页是 `/console/login`。

---

## 1. 当前环境说明

RustPBX 用 Docker 运行，容器名是 `rustpbx-trial`。

- 镜像：`docker.cnb.cool/miuda.ai/rustpbx:commerce`
- 配置文件：`d:/rustpbx/config.toml.local` 挂载到容器 `/app/config.toml`，只读
- 数据库：`d:/rustpbx/data/rustpbx.sqlite3`
- 主机 `18080` 映射到容器 HTTP `8080`
- 主机 `15060` 映射 SIP `udp/tcp`
- 主机 `20000-20200/udp` 映射 RTP/WebRTC

主机 `8080` 已给 `siphon-source-run` 使用，所以 RustPBX 用 `18080`。不要为了 RustPBX 去停 siphon 服务。

---

## 2. 启动与状态检查

### 2.1 查看容器

```bash
docker ps --filter name=rustpbx-trial --format '{{.Names}}\t{{.Status}}\t{{.Ports}}'
```

正常应看到 `rustpbx-trial` 为 `Up`，并包含：

```text
0.0.0.0:18080->8080/tcp
0.0.0.0:15060->15060/udp
0.0.0.0:15060->15060/tcp
0.0.0.0:20000-20200->20000-20200/udp
```

### 2.2 查看日志

```bash
docker logs -f rustpbx-trial
```

正常启动日志里应能看到类似信息：

```text
Creating MemoryUserBackend, users: 2
start proxy, udp port: 15060
starting rustpbx on 0.0.0.0:8080
```

### 2.3 检查 Web 服务

```bash
curl -sS -o /dev/null -w 'login=%{http_code}\n' http://127.0.0.1:18080/console/login
curl -sS -o /dev/null -w 'root=%{http_code}\n' http://127.0.0.1:18080/
```

正常应为：

```text
login=200
root=200
```

### 2.4 重启容器

```bash
docker restart rustpbx-trial
```

或者：

```bash
docker stop rustpbx-trial
docker start rustpbx-trial
```

---

## 3. Web 控制台操作

### 3.1 登录

打开：

```text
http://127.0.0.1:18080/console/login
```

输入：

```text
Email or username: admin
Password:          admin123456
```

登录页的 `identifier` 字段支持邮箱或用户名，所以也可以尝试 `admin@localhost / admin123456`；本机实测 `admin / admin123456` 可登录。

如果浏览器还停在 `/register`，手动把地址改成 `/console/login`。注册功能已按本地配置关闭，不需要也不应该走注册流程。

### 3.2 配置页面

登录后可直接打开：

```text
http://127.0.0.1:18080/console/settings
```

常用页面：

| 页面 | 地址 |
|---|---|
| 首页 | `http://127.0.0.1:18080/console/` |
| 分机 | `http://127.0.0.1:18080/console/extensions` |
| 路由 | `http://127.0.0.1:18080/console/routing` |
| SIP 中继 | `http://127.0.0.1:18080/console/sip-trunk` |
| 通话记录 | `http://127.0.0.1:18080/console/call-records` |
| 系统设置 | `http://127.0.0.1:18080/console/settings` |

### 3.3 管理员账号丢失或登录失败

重新确保管理员账号：

```bash
MSYS_NO_PATHCONV=1 docker exec rustpbx-trial /app/app --conf /app/config.toml --super-username admin --super-password admin123456
```

成功输出应包含：

```text
Console super user 'admin' ensured with email 'admin@localhost'
```

`MSYS_NO_PATHCONV=1` 必须保留。Git Bash 默认会改写 `/app/config.toml`，不加这个环境变量会导致容器里找不到配置文件。

---

## 4. Windows 软电话：MicroSIP

### 4.1 下载

官网：

```text
https://www.microsip.org/downloads
```

建议下载 **portable zip**。原因是 MicroSIP 一次只能激活一个 SIP 账号；如果要在同一台电脑上做 `bob → alice` 互拨，需要把便携版解压成两份，例如：

```text
C:\softphones\microsip-bob\
C:\softphones\microsip-alice\
```

### 4.2 添加 bob 账号

打开 `bob` 那份 MicroSIP，主菜单选择 `Add Account`，填写：

| 字段 | 值 |
|---|---|
| SIP Server | `127.0.0.1:15060` |
| SIP Proxy | 留空 |
| Username | `bob` |
| Login | `bob` |
| Password | `123456` |
| Domain | `127.0.0.1:15060` |
| Transport | `UDP` |
| Media Encryption | `Disabled` |
| Public Access | `Auto` 或保持默认 |

保存后账号状态应显示 `Online`。

### 4.3 添加 alice 账号

打开 `alice` 那份 MicroSIP，配置同上，只把账号改掉：

| 字段 | 值 |
|---|---|
| Username | `alice` |
| Login | `alice` |
| Password | `123456` |
| Domain | `127.0.0.1:15060` |
| SIP Server | `127.0.0.1:15060` |

### 4.4 端口填写规则

MicroSIP 官方说明：如果不用 SIP Proxy，自定义端口要同时写在 `SIP Server` 和 `Domain` 后面。

所以本机应填：

```text
127.0.0.1:15060
```

不要只在一个字段里写端口，也不要用默认 `5060`。

---

## 5. 安卓软电话：Linphone

### 5.1 下载

Google Play 不方便时，直接用 Linphone 官方 APK。

官方目录：

```text
https://download.linphone.org/releases/android/
```

当前直链示例（以官网目录当前版本为准）：

```text
https://download.linphone.org/releases/android/linphone-android-6.2.9.apk
```

用手机浏览器打开下载，安装时允许“安装未知来源应用”。装完可以把这个权限关掉。

也可以装 F-Droid 客户端后搜索 `Linphone`：

```text
https://f-droid.org/zh_Hans/packages/org.linphone/
```

F-Droid 版本可能比官网旧；单纯体验 RustPBX，优先用官网 APK。

### 5.2 添加 SIP 账号

在 Linphone 中进入：

```text
Settings → Accounts → Add Account → Use a SIP Account
```

填写：

| 字段 | 值 |
|---|---|
| Username | `bob` 或 `alice` |
| Password | `123456` |
| Domain | `192.168.11.170:15060` |
| Transport | `UDP` |
| STUN / TURN | 关闭 |
| Display Name | 随意 |

如果界面把域名和端口分开，就填：

| 字段 | 值 |
|---|---|
| Domain | `192.168.11.170` |
| Port | `15060` |
| Transport | `UDP` |

手机不能填 `127.0.0.1`，那代表手机自己。手机必须填运行 Docker 的 Windows 主机局域网 IP，本手册示例是 `192.168.11.170`。

如果电脑 IP 变了，先在 Windows 查：

```bash
ipconfig
```

找到当前 Wi-Fi/以太网 IPv4 地址，再替换掉 `192.168.11.170`。

---

## 6. 通话测试

### 6.1 PC 到 PC

1. 打开 `microsip-bob`，确认 `bob` 为 `Online`。
2. 打开 `microsip-alice`，确认 `alice` 为 `Online`。
3. 在 `bob` 窗口拨打：`alice`
4. `alice` 窗口响铃，接听。
5. 双方说话，确认有声音。
6. 打开通话记录页检查 CDR：

```text
http://127.0.0.1:18080/console/call-records
```

### 6.2 手机到 PC

1. 安卓 Linphone 注册 `bob / 123456`。
2. Windows MicroSIP 注册 `alice / 123456`。
3. 手机拨打：`alice`
4. PC 接听。
5. 双向说话验证音频。

### 6.3 PC 到手机

1. Windows MicroSIP 注册 `bob / 123456`。
2. 安卓 Linphone 注册 `alice / 123456`。
3. PC 拨打：`alice`
4. 手机接听。

---

## 7. 常见问题

| 现象 | 原因 | 处理 |
|---|---|---|
| 打开 `/register` 显示注册已禁用 | 正常，本地配置 `allow_registration = false` | 改去 `/console/login` |
| 后台登录失败 | 管理员账号未创建或密码不对 | 执行第 3.3 节重建账号命令 |
| 容器命令报 `C:/Program Files/Git/app/config.toml` | Git Bash 路径改写 | 命令前加 `MSYS_NO_PATHCONV=1` |
| 软电话注册不上 | IP/端口/协议错 | 本机用 `127.0.0.1:15060`，手机用 `192.168.11.170:15060`，协议 `UDP` |
| 手机注册不上 | 手机和电脑不在同一网络，或 Wi-Fi 开了 AP 隔离 | 关掉访客网络/AP 隔离，确认电脑 IP |
| 能响铃但没声音 | Windows 防火墙或 RTP 端口未放行 | 放行 UDP `20000-20200`，允许软电话访问专用网络 |
| Web 后台打不开 | 容器没起来或端口映射丢失 | 执行第 2 节检查命令 |
| 访问 `8080` 看到 siphon | `8080` 本来就是 siphon 的端口 | RustPBX 固定用 `18080` |

---

## 8. 安全与边界

- 这套配置只用于本机/局域网体验。
- `config.toml.local` 里的 `session_secret`、admin 密码、SIP 密码都不要用于公网。
- 不要停止 `siphon-source-run`。
- 不要在 `d:/siphon-pbx/rustpbx` 下再放一份 RustPBX；当前唯一项目位置是 `d:/rustpbx`。
- 如果需要公网或长期运行，先改密码、收紧 `ami.allows`、配置 TLS/SRTP 和防火墙，再考虑暴露服务。

---

## 9. 可选：容器丢失后重建

只有当 `rustpbx-trial` 容器损坏或不存在时才执行；正常体验不需要。

```bash
MSYS_NO_PATHCONV=1 docker run -d \
  --name rustpbx-trial \
  -p 18080:8080/tcp \
  -p 15060:15060/udp \
  -p 15060:15060/tcp \
  -p 20000-20200:20000-20200/udp \
  -v d:/rustpbx/config.toml.local:/app/config.toml:ro \
  -v d:/rustpbx/data:/data \
  docker.cnb.cool/miuda.ai/rustpbx:commerce
```

重建后再执行第 3.3 节确保管理员账号，然后用第 2 节检查服务状态。
