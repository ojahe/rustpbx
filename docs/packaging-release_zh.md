# RustPBX 打包与发布指南

> 本文给出当前仓库可执行的构建、打包、容器化与发布命令。版本/特性以根 `Cargo.toml`、`Dockerfile`、`Cross.toml`、`.github/workflows/docker-image.yml` 与实际 `src/builder` CLI 为准。

## 1. 构件清单

| 产物 | 来源 | 默认路径 |
|---|---|---|
| 主程序 `rustpbx` | `src/bin/rustpbx.rs` | `target/<profile>/rustpbx`（Windows 为 `.exe`） |
| `sipflow`（SIP/RTP 抓包/上传/回放） | `src/bin/sipflow.rs` | `target/<profile>/sipflow` |
| 控制台静态资源（CSS/第三方 JS） | `frontend/`（npm） | `static/css/console.css`、`static/vendor/*` |
| 运行期资源 | 仓库目录 | `static/`、`templates/`、`locales/`、`config/sounds/`，以及社区 addon 的 `src/addons/{acme,archive,queue,transcript}/{static,templates,locales}` |
| Docker 镜像 | `Dockerfile` | 见 §4 |

当前 `Cargo.toml`：包名 `rustpbx`、版本 `1.0.0`（增强发行版，fork 基点上游 RustPBX `0.5.2`）、edition 2024、默认二进制 `rustpbx`。`build.rs` 在 release 构建时把 Git commit/branch/dirty 与版本写入二进制（`-community` 或启用 `commerce` feature 时 `-commerce`），非 release 构建标记为 `development`。

## 2. 本机构建与打包

### 2.1 控制台静态资源

仓库自带已构建的 `static/css/console.css` 与 `static/vendor/*`；修改 `frontend/` 或模板样式后重建：

```bash
cd frontend
npm ci --ignore-scripts --no-audit --no-fund
npm run build
cd ..
# 产物：static/css/console.css、static/vendor/chart.umd.min.js 等
```

前置：Node 22 + npm（`frontend/package.json` 锁定 `tailwindcss`/`@tailwindcss/cli`/`chart.js`）。

### 2.2 本机 Release 构建

```bash
# 建议先构建控制台资源（见 2.1），然后：
cargo build --release --bin rustpbx --bin sipflow
# 产物：
# target/release/rustpbx
# target/release/sipflow
```

可选校验（提交/发布前）：

```bash
cargo check --no-default-features
cargo check
cargo build --release --bin rustpbx --bin sipflow
./target/release/rustpbx --version
./target/release/rustpbx --conf config.toml.example check-config
```

`--conf ... check-config` 会执行 `preflight::validate_start`（配置/端口可用性）并打印 `production_config_warnings`（弱/占位符密钥等告警），不启动服务。

### 2.3 特性开关与发行版

根 crate features（见 `Cargo.toml`）：

| feature | 说明 |
|---|---|
| `console`（默认） | Web 管理台与 `/api`（依赖 minijinja/toml_edit/totp-rs） |
| `addon-acme` / `addon-archive` / `addon-transcript` / `addon-observability`（默认） | 社区 addon |
| `commerce` | 商业版核心（集群 reload/settings、集群 AMI、SSO broker、license digest；隐含 `console`） |
| `e2e-testing` / `test-support` | 测试辅助 |

```bash
# 最小无控制台构建
cargo build --release --no-default-features --bin rustpbx --bin sipflow
# 商业版核心特性（商业 addon 位于独立仓库，不在本仓库树内）
cargo build --release --features commerce --bin rustpbx --bin sipflow
```

官方 Docker 发行版（见 `README.md`）：社区版 `ghcr.io/restsend/rustpbx:latest`，商业/批发/呼叫中心版发布于 `docker.cnb.cool/miuda.ai/rustpbx:{commerce,wholesale,cc}`（商业 addon 由外部仓库发行，本仓库不包含其源码）。

### 2.4 打包成可分发目录

最小运行目录（以 `Dockerfile` 为参照）：

```text
rustpbx-pkg/
├── rustpbx                 # 可执行文件（+x）
├── sipflow                 # 可执行文件（+x，可选，按需）
├── config.toml             # 生产配置（不要用示例里的弱口令/明文占位符）
├── static/                 # 仓库 static/（含 console.css、vendor、phone.html 等）
├── templates/              # 仓库 templates/
├── locales/                # 仓库 locales/ + 各 addon/locales/*
├── config/sounds/          # 语音文件（容器中 /app/sounds -> /app/config/sounds）
└── （启用社区 addon 时）
    ├── static/{acme,transcript,queue}/
    └── templates/{acme,archive,queue,transcript}/
```

`src/app.rs` 的静态文件服务优先读取**工作目录**下的 `static/`，找不到时回退到编译期 `CARGO_MANIFEST_DIR/static`——生产包请保证工作目录/资源目录齐全（尤其是 `templates/`、`locales/`、addon 资源），不要依赖构建机路径。

## 3. 交叉编译

### 3.1 Linux amd64/arm64（cross）

`Cross.toml` 指定两个目标的自定义 cross 镜像：

```toml
[target.x86_64-unknown-linux-gnu]
image = "ghcr.io/miuda-ai/rustpbx-cross-x86_64:latest"

[target.aarch64-unknown-linux-gnu]
image = "ghcr.io/miuda-ai/rustpbx-cross-aarch64:latest"
```

镜像定义在 `Dockerfile.cross-x86_64` / `Dockerfile.cross-aarch64`（基于 `ghcr.io/cross-rs/...:main`，安装 `pkg-config` 等）。如本地尚无镜像，可先构建并推送（或改 `Cross.toml` 指向本地已构建的镜像）：

```bash
# 示例：构建并推送 cross 镜像（需要 ghcr 登录权限）
docker buildx build --platform linux/amd64 -f Dockerfile.cross-x86_64 \
  -t ghcr.io/miuda-ai/rustpbx-cross-x86_64:latest --push .
docker buildx build --platform linux/amd64 -f Dockerfile.cross-aarch64 \
  -t ghcr.io/miuda-ai/rustpbx-cross-aarch64:latest --push .
```

交叉编译：

```bash
cargo install cross --git https://github.com/cross-rs/cross   # 或 taiki-e/install-action
cross build --release --target x86_64-unknown-linux-gnu --bin rustpbx --bin sipflow
cross build --release --target aarch64-unknown-linux-gnu --bin rustpbx --bin sipflow
# 产物：target/x86_64-unknown-linux-gnu/release/{rustpbx,sipflow}
#       target/aarch64-unknown-linux-gnu/release/{rustpbx,sipflow}
```

### 3.2 Windows x64（从 Linux/macOS 交叉）

```bash
rustup target add x86_64-pc-windows-gnu
# 前置：mingw-w64 工具链（如 Ubuntu 上 apt install gcc-mingw-w64-x86-64）
cargo build --release --target x86_64-pc-windows-gnu --bin rustpbx --bin sipflow
# 产物：target/x86_64-pc-windows-gnu/release/rustpbx.exe、sipflow.exe
```

说明：`build.rs` 对 `windows-msvc` 目标自动追加 `/STACK:8388608` 链接参数（debug 异步栈较大）；原生 Windows 构建推荐 MSVC 工具链并安装 Visual Studio Build Tools：

```powershell
cargo build --release --bin rustpbx --bin sipflow
# 产物：target\release\rustpbx.exe、target\release\sipflow.exe
```

## 4. Docker 镜像

### 4.1 CI 自动构建（`.github/workflows/docker-image.yml`）

- `build-amd64` / `build-arm64`：`cross build --release --target {x86_64,aarch64}-unknown-linux-gnu --bin rustpbx --bin sipflow`，把二进制分别放到 `bin/amd64/`、`bin/arm64/` 作为 artifact。
- `docker-image`：下载两个 artifact 后使用 `docker/build-push-action@v7` 构建并推送多架构镜像 `linux/amd64,linux/arm64`，镜像名 `ghcr.io/restsend/rustpbx:latest`；
  - `push` 条件：`workflow_dispatch` 或（push 到 `main` 且提交信息包含 `[latest]`）。
  - `Dockerfile` 多阶段：
    1. `console-assets`（`node:22-bookworm-slim`）执行 `npm ci` + `npm run build` 生成 `static/css`、`static/vendor`；
    2. 运行阶段 `debian:trixie-slim`（安装 `ca-certificates`、`tzdata`），复制 `static/`、控制台产物、`templates/`、`locales/`、`config/sounds`（并建 `/app/sounds` 软链）、社区 addon 静态/模板/语言文件；
    3. 按 `TARGETARCH` 复制 `bin/<arch>/rustpbx` 与 `bin/<arch>/sipflow` 到 `/app/`，`ENTRYPOINT ["/app/rustpbx"]`。

### 4.2 本地构建镜像

```bash
# 先为当前架构准备二进制（Dockerfile 使用 TARGETARCH 对应的 bin/${TARGETARCH}/）
# 例：本机 linux/amd64
cross build --release --target x86_64-unknown-linux-gnu --bin rustpbx --bin sipflow
mkdir -p bin/amd64
cp target/x86_64-unknown-linux-gnu/release/{rustpbx,sipflow} bin/amd64/

docker build -t rustpbx:local .

# 多架构 buildx（本机需已 buildx + QEMU/cross artifact）
docker buildx build --platform linux/amd64,linux/arm64 \
  --tag <registry>/rustpbx:<tag> --push .
```

注意：`Dockerfile` 中镜像的 `bin/amd64/`（以及 `linux/arm64` 构建时的 `bin/arm64/`）来自外部准备；纯 Docker 内不会编译 Rust 二进制。

### 4.3 运行镜像与首次初始化

```bash
mkdir -p /srv/rustpbx && cd /srv/rustpbx
curl -O https://raw.githubusercontent.com/restsend/rustpbx/main/config.toml.example
# 生产请复制并修改为 config.toml（数据库/密钥/端口/ACL/HTTPS 等）

docker run -d --name rustpbx --net host \
  -v "$(pwd)/config.toml:/app/config.toml" \
  ghcr.io/restsend/rustpbx:latest --conf /app/config.toml

# 首次创建/更新 Console 超级管理员（该命令执行后直接退出，不启动服务）
docker exec rustpbx /app/rustpbx --conf /app/config.toml \
  --super-username admin --super-password '<strong-password>'
```

> 旧版 README 中的 `/app/app` 示例已过时；当前镜像入口与二进制路径均为 `/app/rustpbx`。`--super-username` 要求同时提供 `--super-password`，执行后会连接数据库（自动迁移）并退出。

## 5. 非容器部署（systemd 示例）

```ini
# /etc/systemd/system/rustpbx.service
[Unit]
Description=RustPBX SIP Server
After=network-online.target mysql.service postgresql.service
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=/opt/rustpbx
ExecStart=/opt/rustpbx/rustpbx --conf /opt/rustpbx/config.toml
Restart=on-failure
RestartSec=3
# 密钥建议用 EnvironmentFile 或 file: 引用注入，不要写进单元文件明文
Environment=RUST_LOG=info
# 停止发 SIGTERM：进入 drain，等待活动通话结束后退出（[graceful_shutdown]）
KillSignal=SIGTERM
TimeoutStopSec=3600

[Install]
WantedBy=multi-user.target
```

准备步骤：

```bash
# 1) 放置二进制与资源目录（static/ templates/ locales/ config/sounds/ 等，见 §2.4）
# 2) 校验配置与端口
./rustpbx --conf config.toml check-config
# 3) 初始化管理员（同样执行后退出）
./rustpbx --conf config.toml --super-username admin --super-password '<strong-password>'
# 4) 启动
systemctl daemon-reload && systemctl enable --now rustpbx
curl -fsS http://127.0.0.1:8080/health
```

## 6. 配置、密钥与运行时须知

- 配置文件：默认读取 `--conf` 指定路径；不传 `--conf` 使用内置默认配置（HTTP `0.0.0.0:8080`、SQLite、SIP `5060`）——生产必须显式 `--conf`。
- 密钥引用：`database_url`、`console.session_secret`、Console/控制面 token、OIDC client secret、AI/realtime api_key、TURN 凭据、trunk 密码、RWI token、mail 密码等支持 `env:VAR`、`file:/path`、`literal:`；加载时解析，缺失/空值 fail fast。详见 `docs/production-secrets-and-rotation_zh.md`。
- 启动加固告警：`preflight::production_config_warnings` 对弱口令/占位符密钥、`expose_reset_link_dev=true`、非回环 `http_addr` 未配 HTTPS 且 `secure_cookie=false` 等打印 WARN（`check-config` 与启动均输出，不阻断启动）。
- 数据库：SQLite（默认，文件路径相对 CWD）、PostgreSQL、MySQL；`--skip-migrate` 可跳过启动迁移（需自行执行 DDL：`rustpbx dump --database-url <url>`）。
- 优雅停止/升级：SIGTERM 或 `POST {ami_path}/shutdown` 进入 drain（健康检查返回 HTTP 500 且带 draining 状态），等待活动通话结束；滚动交接见 `docs/rolling-handover.md`（`[rolling]` 配置）。
- 集群：`[cluster]` 的 `session_registry_backend` 可选 `db`（默认）、`memory`、`redis`/`valkey`（需 `session_registry_redis_url`，前缀 `session_registry_redis_prefix`，默认 `rustpbx:session:`）、`noop`/`disabled`；详见 `docs/cluster-multi-node_zh.md`。

## 7. 发布前检查清单（建议门禁顺序）

```bash
# 1) 配置与编译
cargo check --no-default-features
cargo check
cargo build --release --bin rustpbx --bin sipflow

# 2) 测试与门禁（详见 docs/testing_zh.md）
RUST_MIN_STACK=33554432 cargo test --workspace --lib
RUST_MIN_STACK=33554432 cargo test --test e2e_core -- --test-threads=4
cargo test -p rustpbx-testkit -- --test-threads=1
cargo run -p rustpbx-testkit --bin rustpbx-testkit -- gate --allow-unverified
bash scripts/check_test_sleeps.sh
python3 scripts/check_unused_crates.py
python3 regression/scripts/check_assertion_quality.py
python3 scripts/check_static_discipline.py
python3 scripts/perf_baseline.py --self-test
python3 scripts/run_scenario_gates.py --self-test

# 3) 产物与运行时自检
./target/release/rustpbx --version
./target/release/rustpbx --conf config.toml.example check-config
# 容器：docker run --rm <image> --conf /app/config.toml check-config
# 启动后：curl -fsS http://127.0.0.1:8080/health

# 4) 发布（按仓库现有工作流）
# - 社区 Docker 镜像：push 到 main 且提交信息含 "[latest]"（或手动 workflow_dispatch）触发 docker-image.yml
# - 商业/批发/CC 镜像：由对应外部发行仓库按其流程构建发布（本仓库不含其源码）
# - 二进制/压缩包：直接分发 target/<target>/release/{rustpbx,sipflow} 与 §2.4 运行目录
```

仓库当前没有自动化的 GitHub Release 创建/签名工作流；版本号变更请更新 `Cargo.toml` 的 `version`（并同步相关文档/包版本），release 构建会自动嵌入 Git 版本信息。
