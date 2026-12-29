# RustPBX 测试与门禁指南

> 本文给出当前仓库可直接执行的测试命令、门禁脚本、外部依赖与排障方法。CI 定义见 `.github/workflows/ci.yml`；性能基线/场景门禁的指标口径见 `tests/bench/bench.md` 与 `docs/open-source-integration-plan_zh.md` §8.14。

## 1. 环境准备

| 依赖 | 说明 |
|---|---|
| Rust stable（支持 edition 2024） | 主 crate 与 workspace crates 均用 `cargo` 构建/测试 |
| Python 3（CI 用 3.12，脚本仅用标准库） | 运行 `scripts/*.py`、`regression/scripts/*.py` 门禁 |
| Bash（Linux/macOS 原生；Windows 用 Git Bash） | `scripts/*.sh`、`run_cargo_tests.sh`、`rolling_container_smoke.sh` |
| 可选：Docker、MySQL、PostgreSQL、`sipbot` | 容器冒烟、MySQL 清扫锁测试、PG 租户测试、压测脚本 |

关键环境变量：

- `RUST_MIN_STACK=33554432`（32 MiB）：CI 的 `lib-tests`、`e2e-core`、`module-gates` 均设置；本地跑 lib 测试/深调用栈 E2E 时如遇栈溢出请设置（主 crate debug 栈帧较大）。
- `RUSTPBX_TEST_POSTGRES_URL`：部分 `#[ignore]` 的 PostgreSQL 租户/迁移测试需要；指向隔离测试库（如 `postgres://postgres:123456@127.0.0.1:5433/rustpbx_test`），未设置时对应测试跳过/失败。
- `RUSTPBX_TEST_MYSQL_URL`：`call::runtime::db_session_registry` 的 MySQL 清扫锁测试（`#[ignore]`）需要，指向隔离 MySQL 服务器（不带业务库名）。
- `CARGO_TARGET_DIR`：可选重定向构建产物目录（本地 Windows 可按需把 `target` 放到空间充足的位置）。
- 离线环境可给 cargo 加 `--offline`（依赖已在本地 registry 缓存时）。

## 2. 单元测试（库测试）

全 workspace 库测试（CI `lib-tests`）：

```bash
RUST_MIN_STACK=33554432 cargo test --workspace --lib
```

单独跑主 crate 库测试（可按模块过滤，串行避免端口/临时文件争用）：

```bash
RUST_MIN_STACK=33554432 cargo test --lib -- --test-threads=1
cargo test --lib call::runtime::session_registry -- --test-threads=1
cargo test --lib call::runtime::redis_session_registry -- --test-threads=1
cargo test --lib config::secrets -- --test-threads=1
cargo test --lib preflight::tests -- --test-threads=1
cargo test --lib proxy::trunk_registrar::tests -- --test-threads=1
```

模块 crate 测试（CI `module-gates`，串行）：

```bash
RUST_MIN_STACK=33554432 cargo test -p rustpbx-campaign -p rustpbx-tenant -p rustpbx-authz \
  -p rustpbx-billing -p rustpbx-edge -p rustpbx-testkit -p rustpbx-telemetry -- --test-threads=1
```

**本地单测加速（可选）**：主 crate 测试二进制链接很重。预编译一次后可查看产物路径并直接执行带过滤的测试：

```bash
cargo test --lib --no-run --message-format=json | python -c "import sys,json;[print(m['executable']) for m in map(json.loads,sys.stdin) if m.get('reason')=='compiler-artifact' and m.get('executable') and m.get('profile',{}).get('test')]"
# 之后可直接运行（示例）：
# target/debug/deps/rustpbx-<hash> --test-threads=1 call::runtime::redis_session_registry
```

Windows 下如果构建批处理启用了自定义规则或产物位于 `target/debug/build/rustpbx/<hash>/out/`，以 `cargo test --no-run` 实际输出的可执行路径为准。

## 3. 集成 / E2E 测试

集成测试聚合为显式 target（`Cargo.toml` 设置 `autotests = false`）：

```bash
# 核心套件（call/rwi/ivr_e2e/proxy_e2e/proxy_flow/proxy_routing/proxy_rwi/proxy_session/
# proxy_trunk_b2bua/queue_e2e/realtime_bridge/common_selftest）
RUST_MIN_STACK=33554432 cargo test --test e2e_core -- --test-threads=4

# 单个套件 / 单条测试（示例）
cargo test --test e2e_core -- proxy_e2e::test_media_e2e --test-threads=1 --nocapture
cargo test --test e2e_core -- ringback_mode
cargo test --test e2e_core -- rwi:: --nocapture
```

测试代码约定（详见 `tests/README.md`，其中部分旧命令/旧 addon 名称仅作历史参考，以本仓库实际 `Cargo.toml` 与目录为准）：

- 端口通过 `portpicker` 随机化，避免固定端口冲突；
- 等待事件优先用 `tests/common/wait.rs` 的 `wait_until` / `wait_for_value`，不要新增 ≥100ms 的固定 sleep（`scripts/check_test_sleeps.sh` 守护，旧有豁免在 `TEST_SLEEP_BASELINE`）；
- `TestUa` 对话框事件为 drain-on-read：用 `next_incoming_call(&mut ua, timeout_ms)` 并立即处理返回的 dialog id。

全部测试二进制（并行/串行、日志落 `target/test-logs/<run_id>/`）：

```bash
scripts/run_cargo_tests.sh --list
scripts/run_cargo_tests.sh --parallel        # 并发度默认 nproc/2
scripts/run_cargo_tests.sh --parallel 3
scripts/run_cargo_tests.sh --serial
scripts/run_cargo_tests.sh --serial --features commerce
```

脚本先 `cargo test --workspace --no-run` 编译一次，再从 `target/debug/deps/` 直接运行各测试可执行文件；结果摘要见 `target/test-logs/<run_id>/summary.txt`。

## 4. Release Gate 与场景门禁

### 4.1 rustpbx-testkit（协议向量 + 互通清单）

`crates/rustpbx-testkit` 是独立门禁 CLI：

```bash
cargo test -p rustpbx-testkit -- --test-threads=1
cargo run -p rustpbx-testkit --bin rustpbx-testkit -- list [--json]
cargo run -p rustpbx-testkit --bin rustpbx-testkit -- vectors [--json]
cargo run -p rustpbx-testkit --bin rustpbx-testkit -- maturity [--manifest <observations.json>] [--json]
cargo run -p rustpbx-testkit --bin rustpbx-testkit -- gate [--manifest <observations.json>] [--allow-unverified] [--json]
```

退出码：`gate` 仅当 8 条 RFC 4475/3261 协议向量（由真实 `rsipstack` parser 执行）全部通过、所有 stable 互通 case 都有通过观测、且所有已观测 case 通过时返回 0；无 manifest 时 stable case 为未验证，除非加 `--allow-unverified`（本地仅跑协议向量），否则失败。CI `module-gates` 执行 `gate --allow-unverified`。

### 4.2 场景门禁（`scripts/run_scenario_gates.py`）

清单 `regression/scripts/scenario_gates.json` 定义 8 个场景/16 个用例（DTMF、录音、转接、并发 RTP、re-encode/INVITE、队列、长通话上限、集群会话归属），并校验测试真实存在、模块已挂载到 `tests/e2e_core.rs`：

```bash
python3 scripts/run_scenario_gates.py --self-test        # 合成负例验证校验器
python3 scripts/run_scenario_gates.py --check-manifest   # 校验清单与测试源码一致
python3 scripts/run_scenario_gates.py --run              # 通过 cargo test 逐条执行
python3 scripts/run_scenario_gates.py --run --scenario dtmf
# 已有 e2e_core 测试二进制时（更快）：
python3 scripts/run_scenario_gates.py --run --binary target/debug/deps/e2e_core-<hash> --scenario recording --json
```

### 4.3 性能基线（`scripts/perf_baseline.py`）

输入为呼叫级 JSONL（每行一个呼叫尝试）：`{"start_ms":..., "answered_ms":...|null, "ended_ms":...}`；按 RFC 7501/7502 口径计算 CPS、接通率、建立时延与通话时长分位数（nearest-rank p50/p95/p99），对照 `regression/scripts/perf_baseline.json` 阈值（默认 `min_cps=50`、`min_answer_rate=0.95`、setup p50/p99 ≤ 500/1500 ms、duration p50/p99 ≤ 610/660 s）：

```bash
python3 scripts/perf_baseline.py --self-test
python3 scripts/perf_baseline.py --input samples.jsonl --baseline regression/scripts/perf_baseline.json
python3 scripts/perf_baseline.py --input samples.jsonl --json
```

### 4.4 静态纪律与代码卫生

CI `lint` job 执行：

```bash
bash scripts/check_test_sleeps.sh
python3 scripts/check_unused_crates.py
python3 regression/scripts/check_assertion_quality.py
python3 scripts/check_static_discipline.py
python3 scripts/perf_baseline.py --self-test
python3 scripts/run_scenario_gates.py --self-test
```

- `check_static_discipline.py`：扫描根 `src/` 与 workspace 成员，禁止新增 `unsafe`（`#[forbid(unsafe_code)]` 列表见基线），`unwrap`/`expect` 计数只降不升；基线 `regression/scripts/static_discipline_baseline.json`。仅在确实需要调整基线时（如新增测试）才运行 `python3 scripts/check_static_discipline.py --write-baseline` 并审阅 diff。
- `check_unused_crates.py`：检查 workspace 成员与依赖可达性，发现零引用 crate 失败。
- `check_test_sleeps.sh`：禁止测试新增固定长 sleep（旧有豁免基线外失败）。

## 5. CI 任务对照（`.github/workflows/ci.yml`）

| Job | 命令 |
|---|---|
| `lint` | 上节 6 条脚本 |
| `lib-tests` | `RUST_MIN_STACK=33554432 cargo test --workspace --lib` |
| `e2e-core` | `RUST_MIN_STACK=33554432 cargo test --test e2e_core -- --test-threads=4` |
| `build` | `cargo check --no-default-features`、`cargo check` |
| `module-gates` | 7 个 crate 串行测试 + `cargo run -p rustpbx-testkit --bin rustpbx-testkit -- gate --allow-unverified` |

## 6. 可选集成测试与冒烟

- **PostgreSQL / MySQL 测试**：设置 `RUSTPBX_TEST_POSTGRES_URL` / `RUSTPBX_TEST_MYSQL_URL` 后带 `--ignored` 运行相关测试，例如：
  ```bash
  RUSTPBX_TEST_MYSQL_URL=mysql://root:pass@127.0.0.1:3306 \
    cargo test --lib call::runtime::db_session_registry -- --ignored --test-threads=1
  ```
- **容器滚动交接冒烟**（需 Docker 与本地 Debian 系基础镜像）：
  ```bash
  scripts/rolling_container_smoke.sh [path/to/rustpbx]
  ```
- **压测报告**（需 `sipbot`、Python、MySQL `127.0.0.1:13306` 及 `tests/bench/config_bench.toml`）：
  ```bash
  scripts/run_bench_report.sh --help
  BENCH_TOTAL=200 BENCH_CPS=100 scripts/run_bench_report.sh --skip-build
  ```
- **Python E2E（sipbot）**：`tests/README.md` 记录了完整的 `e2e/` pytest 套件用法；当前仓库树未包含 `e2e/` 目录与 `scripts/run_full_regression.sh`，如使用发行版/外部目录请以该目录内 README 与脚本为准。
- **生产级演练脚本（2026-12-28 新增，Linux Rust 发布二进制 + 本机 SIPp/Docker）**：
  ```bash
  # Linux 容器内的多节点集群 smoke 矩阵（db / redis / valkey，2/3 节点）
  scripts/cluster_multinode_smoke.sh --bin <linux-rustpbx> --session-backend db --nodes 2
  scripts/cluster_multinode_smoke.sh --bin <linux-rustpbx> --session-backend db --nodes 3
  scripts/cluster_multinode_smoke.sh --bin <linux-rustpbx> --session-backend redis --nodes 2
  scripts/cluster_multinode_smoke.sh --bin <linux-rustpbx> --session-backend redis --nodes 3
  # Valkey 8 用同一 redis 后端，指定 --redis-url 指向 Valkey 服务即可
  scripts/cluster_multinode_smoke.sh --bin <linux-rustpbx> --session-backend redis --nodes 2 \
    --redis-url redis://rustpbx-it-valkey:6379/0
  # 3 节点版本同理加 --nodes 3
  # 外部 SIP 对端互通观测 + testkit gate（SIPp stable 两 case；见 docs/interop-matrix_zh.md）
  python3 scripts/run_interop_matrix.py --bin /pkg/rustpbx --sipp /usr/local/bin/sipp \
    --testkit /pkg/testkit --workdir /work/run --manifest /work/run/observations.json
  cargo run -p rustpbx-testkit --bin rustpbx-testkit -- gate --manifest observations.json --json
  # RFC 7501/7502 压测 → 基线门禁（3 轮 × 100 呼叫 @ 50 cps；标定结果写入 baseline）
  python3 scripts/run_perf_sipp.py --bin /pkg/rustpbx --sipp /usr/local/bin/sipp \
    --rounds 3 --total 100 --cps 50 --baseline regression/scripts/perf_baseline.json
  python3 scripts/bench_to_perf_samples.py --help   # bench 日志 → 呼叫级 JSONL
  # 有限时长 soak 门禁（RSS/fd 采样 + 健康检查 + 通话成功率；默认 900s）
  python3 scripts/soak_sipp.py --bin /pkg/rustpbx --sipp /usr/local/bin/sipp \
    --duration-secs 900 --batch-total 100 --cps 20 --report /work/soak/report.json
  # 备份/恢复演练（pg_dump -Fc → drop → pg_restore → 冷启动；见 docs/backup-restore_zh.md）
  scripts/backup_restore_drill.sh --bin-dir <release-dir> --report <work>/report.json
  # TLS 演练（HTTPS/Secure Cookie/SIP-TLS/WSS；见 docs/tls-deployment_zh.md）
  scripts/tls_drill.sh
  # 跨节点接管演练（双进程 + 真实双卡通话 + kill/SIGTERM 后 re-INVITE 接管）
  scripts/dialog_takeover_drill.sh --bin <linux-rustpbx> --mode kill --report <work>/report.json
  ```
  各脚本输出机器可读 `report.json` 并在失败时保留工作目录/容器日志；`--help` 查看参数。
  2026-12-28 已实跑通过：集群矩阵 5 组（db 2/3 节点、redis 2/3 节点、valkey 2 节点，32/34 断言全 PASS）、
  互通矩阵（`release_ready: true`，8/8 协议向量）、性能基线标定（3 轮均 100% 接通）、备份恢复演练
  （12/12）、TLS 演练（9/9）、跨节点接管演练（kill/term/postgres 三模式各 12/12）、
  有界 soak 门禁（900s / 7200 通全成功，预热后 RSS +33.68 MiB）；
  证据路径与残留项见 `docs/remaining-todo-guide_zh.md` 与对应文档的「当前状态」。
- **OpenAPI 生成**：`python3 scripts/generate_openapi.py`（配套 `docs/api/openapi.json`）。

> 尚未覆盖的外部服务联调与门禁补充做法见 `docs/remaining-todo-guide_zh.md`（如真实 Redis/Valkey 联调、互通矩阵采集脚本、性能基线标定）。

## 7. 排障

| 现象 | 处理 |
|---|---|
| `thread ... has overflowed its stack` / 测试进程崩溃 | 设置 `RUST_MIN_STACK=33554432`（所有 e2e/lib 测试建议统一设置） |
| 端口占用/连接失败 | 测试默认 portpicker 随机端口；确认没有残留旧的 rustpbx/sipp 进程；`e2e_core` 用 `--test-threads=1` 排查疑似干扰 |
| SQLite 临时库冲突 | 测试生成带进程/时间戳的唯一库名；清理 `%TEMP%` 下旧 `rustpbx-*` 临时文件 |
| 主 crate 单测重编很慢 | 用 `cargo test --lib --no-run` 一次编译后直接运行可执行文件加 `--exact/--test-threads=1` 过滤（见 §2）；日常开发可用 `CARGO_INCREMENTAL=0` 与稳定磁盘的 `CARGO_TARGET_DIR` |
| `cargo` 需要联网 | 依赖变更才需要；已缓存时加 `--offline` |
| 静态门禁因新测试报 unwrap/expect 增长 | 优先改写测试减少 `unwrap`/`expect`；确有需要再 `--write-baseline` 并在提交说明中解释 |
| 新增/修改 crates 依赖后门禁失败 | 跑 `cargo test --workspace --lib` 与 `scripts/check_unused_crates.py`，确认 workspace 成员被实际引用 |
