# 生产就绪状态总表（2026-12-28）

> 目的：用证据回答「现在能不能上生产」。口径：**已验证** = 有可重复脚本/测试并在本机或
> Linux 容器实跑通过（附报告路径）；**待复验** = 代码已修但受构建机环境阻塞尚未用新二进制
> 重跑；**外部环境** = 需要真实运营商/外部对端/专用测试机；**未做** = 明确未实现或未验证。
> 报告文件位于构建机 `E:\rustpbx-build\`（不入库）。部署/凭据/证书/备份目标由部署方负责。

## 1. 已验证（可重复演练/测试）

| 领域 | 证据 | 结果 |
|---|---|---|
| 多节点集群（共享 PG） | `scripts/cluster_multinode_smoke.py`，Linux release 容器，PG 17.12 | db 2 节点 32/32（67.18s）、3 节点 34/34（68.70s）PASS |
| 多节点集群（Redis/Valkey） | 同上，`redis` 后端 | Redis 7.4.12 2 节点 32/32（20.29s）、3 节点 34/34（23.24s）；Valkey 8.1.13 2 节点 32/32（26.32s）PASS |
| Redis/Valkey Lua 原子脚本 | `scripts/run_redis_matrix.sh` | Redis 7 与 Valkey 8 各 9 passed / 0 failed |
| PostgreSQL 集成测试 | `scripts/run_postgres_integration.sh` | PG 17.12：11 passed / 0 failed |
| Vault 密钥解析 | `scripts/run_vault_dev_integration.sh` | Vault v1.18.5 dev：1 passed；`config::secrets::tests` 9 passed |
| 外部 SIP 互通（SIPp） | `scripts/run_interop_matrix.py` + `rustpbx-testkit gate` | `register_success=true`、`invite_bye=true`、RTP 250/250；`release_ready=true`（8/8 协议向量）；见 `docs/interop-matrix_zh.md` |
| 性能基线标定 | `scripts/run_perf_sipp.py` + `scripts/perf_baseline.py` | 3 轮 ×100 呼叫 @50cps：100% 接通，setup p50 9–13ms / p99 41–597ms，duration p50 7.51s；阈值写入 `regression/scripts/perf_baseline.json` |
| 备份/恢复（PostgreSQL） | `scripts/backup_restore_drill.sh`，PG 17.12 | `pg_dump -Fc` → 删库 → `pg_restore` → 冷启动 → 读写/迁移断言 12/12 PASS；见 `docs/backup-restore_zh.md` |
| C-02 外呼 loopback | `scripts/campaign_outbound_loopback.sh` | 连续两次退出 0，16 项断言全 PASS |
| Trunk 跨节点注册归属租约演练 | `scripts/trunk_lease_drill.py` | 最新 Linux 二进制（含 `stop_registration` 保留 owner/epoch 修复）**12/12 PASS**：单归属、仅 owner 注册、DB 租约、owner kill 后 epoch 1→2 接管、旧 owner 重启不抢租约、SIGTERM 释放交接 epoch 2→3；`E:\rustpbx-build\trunk-lease-work\report.json` |
| TLS 证书热加载（SIGHUP） | `scripts/tls_reload_drill.py --host` | 最新 Linux 二进制 **11/11 PASS**：HTTPS/SIP-TLS 证书指纹同步轮换、PID 不变、日志含重载汇总；`E:\rustpbx-build\tls-reload-work\report.json` |
| 全量 Rust 库单测（`--features commerce`） | `cargo test --offline --lib --features commerce` | **2958 passed / 0 failed / 28 ignored**（宿主 `RUST_MIN_STACK=8388608 --test-threads=4`，含本批 TLS 热加载、SIPREC 生命周期与 RTP 中继、trunk 租约归属与保留策略） |
| 静态纪律/测试卫生门禁 | `scripts/check_static_discipline.py`、`scripts/check_test_sleeps.sh`、`scripts/check_unused_crates.py`、`regression/scripts/check_assertion_quality.py` | 当前 `unsafe=7 / unwrap=12379 / expect=4459`（已完成一轮基线收敛 −20），门禁通过 |
| TLS 演练（HTTPS/WSS/SIP-TLS） | `scripts/tls_drill.py/.sh`、`docs/tls-deployment_zh.md` | 最终 Linux release 二进制 **9/9 PASS**（含 `https_console_login_secure_cookie`），`E:\rustpbx-build\tls-work\run3\report.json`（前序 `run2` 亦 9/9） |
| 跨节点接管演练（真实 SIP re-INVITE） | `scripts/dialog_takeover_drill.py/.sh` | 最终二进制 `kill` / `term` / `postgres` 三模式各 **12/12 PASS**（双腿 `confirmed` 快照、节点 B re-INVITE 重锚定、BYE 与清理），`E:\rustpbx-build\takeover-work\final-{kill,term,pg}\report.json`（前序 `run-fix-{kill,term2,pg}` 亦全通过） |
| 有界 soak 门禁 | `scripts/soak_sipp.py/.sh` | 最终二进制在容器本地 ext4 工作目录 900s / 72 批 × 100 呼叫 @20cps：**7200/7200 成功**、0 失败、健康 0 异常；10% 预热后 RSS +41.16 MiB（阈值 128 MiB）、fd 峰值 1236；`E:\rustpbx-build\soak-work\final\report.json`（前序 `run5` +33.68 MiB 亦通过） |
| 密钥引用/轮换 | `docs/production-secrets-and-rotation_zh.md` | `env:`/`file:`/`literal:`/`vault:`/`kms:`、启动加固告警与轮换表 |

## 2. 待复验

无。2026-12-28 阻塞的三项（TLS、跨节点接管、有界 soak）均已用新 Linux release 二进制复验通过；72h/168h 长稳与外部环境对端仍属 §3。

> 构建环境说明（已解除）：2026-12-28 曾因 Docker 虚拟机磁盘写满（Cargo 报 `Read-only file system
> (os error 30)`）阻塞，WSL 数据盘已迁至 `E:\DockerData\wsl`（原路径以 junction 保留）。
> 机器重启后 Docker Desktop 恢复；宿主 9p 挂载在密集文件 I/O 下出现单文件打开十几秒的延迟，
> 故将源码/工具链/构建缓存打包进容器本地 ext4 完成 release 重建（`--features commerce`，EXIT=0），
> 并将完整构建缓存提交为 `rustpbx-u24-buildcache:local` 供后续增量构建复用。

> 最终交付认证（2026-12-28）：带 Git 元数据的最终二进制 `rustpbx 0.5.2-abbc835-dirty-commerce`
> 已直接复跑上表三项（TLS `run3`、接管 `final-{kill,term,pg}`、soak `final`）并全过。
> 发布包 `D:\rustpbx\dist\rustpbx-ubuntu24-x86_64.tar.gz`（59M，117 项，已剔除测试期
> `trunks.generated.toml` 及 169 个 `.bak`）从 tarball 解压跑 `--version` / `check-config` /
> PG 迁移与管理员初始化 / 健康检查 / Console 200 / SIGTERM 优雅退出自检通过。

## 3. 仍属外部环境 / 未做（上生产前需按场景补齐）

- **外部对端互通**：Asterisk / FreeSWITCH / Kamailio / OpenSIPS / baresip 适配器与实跑、
  真实运营商 trunk/Teams/IMS；需要真实对端与凭据。
- **真实云 KMS 适配器**：已内置 `vault:` 与通用 HTTP `kms:`（wire contract 见
  `docs/production-secrets-and-rotation_zh.md` §4.2），云厂商专用 SDK 与凭据由部署方提供。
- **STIR/SHAKEN**：证书链/x5u 验签已实现并有单测；未解析 TNAuthList 扩展、未做 CRL/OCSP
  吊销校验、未与真实运营商证书联调。
- **SIPREC**：会话层（RFC 7865/7866）与 SIPp mock 已验证；代码层已挂入通话生命周期
  （应答后建会话、清理时 BYE）并经 `rustpbx-media` 非阻塞 RTP tap 复制中继到 SRS；
  `call::siprec::tests` **14 passed / 1 ignored**（含新增 `parses_srs_answer_sdp`、
  `builds_rfc3550_rtp_header`、`relay_forwards_tapped_packets_to_srs`），
  但**真实 `ossrs/srs` 端到端录制与实机通话演练尚未执行**。
- **TLS 证书热加载**：已实现 `TlsReloaderRegistry` 对 HTTPS/SIP-TLS 双重载器及 SIGHUP
  手动触发（`src/tls_reloader.rs`、`src/builder/mod.rs`），`tls_reloader::tests` **3 passed**；
  `scripts/tls_reload_drill.py --host` 在最新 Linux 二进制上 **11/11 PASS**（轮换同 CA 签发的
  证书、HTTPS 与 SIP-TLS 指纹同步变化、PID 不变、日志含重载汇总；
  `E:\rustpbx-build\tls-reload-work\report.json`）。未做 ACME 自动续期端到端联调。
- **Trunk 跨节点注册租约演练**：`scripts/trunk_lease_drill.py` 已实跑 **12/12 PASS**（见 §1）；真实外部 SIP 注册商与 Redis/Valkey 租约后端仍待环境联调。
- **7×24 长稳**：仅有界 soak 脚本，72h/168h 需专用长稳机与监控。
- **真实浏览器经 coturn 的 NAT 穿透端到端**：需外部 coturn 与浏览器实测。
- **高可用边界**：接管仅支持媒体经中继（`media_path="anchored"`）的双腿通话；直连媒体/会议/
  3+ 腿/对端不支持 re-INVITE 时落 `node_lost` CDR，不保证恢复。单机部署时无跨节点接管。
- **CI**：`.github/workflows/ci.yml` 已接入 `cluster-smoke` / `drill-tls` / `drill-takeover-and-lease` /
  `drill-soak` / `drill-interop` 共 5 个 `workflow_dispatch` 手动 job（YAML 校验通过），
  但尚未在 GitHub Actions runner 上实跑；Linux 备份/性能/Redis/Valkey/Vault/PG 等演练目前仍为手动脚本。
- **备份目标**：脚本只验证逻辑备份可恢复；异地副本、加密保管、PITR/WAL 归档与 RTO/RPO
  演练由部署方补齐。

## 4. 上生产建议顺序

1. 取已复验并自检通过的 `D:\rustpbx\dist\rustpbx-ubuntu24-x86_64.tar.gz`（含 `templates/`、
   `locales/`、`static/` 与配置示例，见 `docs/packaging-release_zh.md`），并归档 `E:\rustpbx-build`
   下各演练报告。
2. 用 `--check-config` 检查生产配置（密钥引用、HTTPS、`console.secure_cookie`、告警清零）。
3. 按 `docs/backup-restore_zh.md` 建立每日备份并做完一次恢复演练。
4. 至少用 SIPp/测试软电话在目标环境跑一轮注册/呼叫/录音/挂断，再按需对接真实对端。
5. 高可用部署再启用集群与接管，并按 §3 明确不可接管场景的 CDR 处理预期。
