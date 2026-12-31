# 剩余 `[待做]` 项实施指南（怎么做）

> 本文把当前 `docs/open-source-integration-plan_zh.md`、`docs/campaign-ai-outbound-plan_zh.md`、`docs/cluster-multi-node_zh.md` 中仍标记 `[待做]` 的事项，逐项写成**可执行的做法**：前置条件、涉及文件、关键设计、实施步骤、验证命令与验收标准。
> 状态口径以计划文档（`docs/open-source-integration-plan_zh.md` §8.8/§8.15 与各专项文档）及
> `docs/production-readiness_zh.md` 为准；计划表 §3 早期行已按代码与演练证据同步，仅保留真实
> 外部环境、P3 业务触发与观察项。
>
> 图例：**本机可写** = 代码/脚本可在本仓库完成并单测；**需外部服务** = 需真实 Redis/Valkey、SIP 对端、SRS、coturn、运营商等环境；**按业务触发** = P3 延后，先定边界不写占位代码。
>
> **租户闭环与权限体系（2026-12-30）**：新增 `docs/tenant-saas_zh.md` 并落地——平台级配置/菜单/接口归平台管理员
> （`ConsoleState::is_platform_admin` / `require_platform_admin`，settings 平台 tab + 侧栏 + `/api/settings/config*`、
> logs、addons、diagnostics、metrics、security bans、licenses 全部收口，`page_settings` 对租户不再下发平台配置）；
> 自助租户注册页 `/register-tenant` + 审核队列 + 平台租户管理页 `/tenants` 与 `/api/tenants*`（创建租户同时开通首管理员并授
> `organisation_admin`，审批/拒绝/启停/`sip_domain`）；角色租户化（`rustpbx_roles.tenant_id` + 租户内 `(tenant_id,name)`
> 唯一、平台权限组对租户不可见/不可授、租户管理员不能创建 superuser/staff）；禁用租户即时阻断登录与既有会话；
> 分机 SIP 鉴权按租户隔离（`control_tenant.sip_domain` 选租户、同号跨租户 fail-closed、禁用租户拒鉴权）。
> 测试见文档第 8 节；残余见文档第 7 节（SIP 路由/中继运行时仍全局加载，未按呼入租户过滤）。
> **最新完成（2026-12-27）**：第 1 项（真实 Redis Lua 联调，真实 Redis 3.0.504 通过）、
> 第 5 项（Trunk 跨节点注册归属租约，Redis/DB/内存三种 store + registrar 集成测试）、
> 第 13 项（`[retention]` 按数据类型保留策略 + 统一清理 worker + 单测）、
> 第 2 项（SIP AOR Locator 的 Redis/Valkey 后端 `src/proxy/locator_redis.rs`，单测 4 项 +
> 真实 Redis 集成测试 6 项通过）。
> 第 3 项阶段 A/B/C（2026-12-27）：`src/call/runtime/dialog_snapshot.rs` + `dialog_takeover.rs`
> 实现通话快照（schema v2 含可恢复 Dialog 状态 `recovery`、`tenant_id`、`handover_requested`）、
> 四种存储、后台发布器（300s 接管宽限期）、AMI 查询端点与指标、`evaluate_takeover`/`TakeoverTracker`、
> drain 释放 `handover_requested` 快照、接管 watcher（`live_nodes()` 存活节点集合）与
> `ReinviteTakeoverExecutor`（双腿 Dialog 恢复 + re-INVITE 媒体重锚定 + MediaBridge + 监督任务）、
> 无法接管/失败/超时落 `node_lost` CDR（503 + `{other:"node_lost"}`）并删除共享快照（删除失败
> 5 分钟去重重试）；单测 `dialog_snapshot::tests` 11 passed / 1 ignored、`dialog_takeover::tests`
> 8 passed，真实 Redis 1 项通过；真实多进程 SIP 级 re-INVITE 接管演练与外部环境矩阵未在本机执行。
> 第 15 项（Console 实时通话列表/挂断）：既有 dashboard `active_calls` 与
> `/api/calls/active*`（权限 `callcontrol:read/command`、操作审计、跨租户统一 404）基础上，
> 本轮为实时通话补齐租户标签并开放租户级视图：`ActiveProxyCallEntry` 新增 `tenant_id`
> （来自 DB 路由规则的 `RouteRule.tenant_id`，经 `MatchedRoute`/`OutboundTrunkContext`
> 在会话注册、RWI originate、REFER 转接登记时写入），Console 列表/详情/指令/userdata 按
> 操作者租户过滤（平台租户可见全部；租户只看本租户标签；未打标/平台通话仅平台可见），
> 集群转发带租户约束并在 owner 节点校验；测试覆盖列表/详情/指令/userdata 跨租户 404 与
> 平台可见全部（2 passed）。
> 第 6 项（C-02 真实 SIP 外呼端到端 loopback）：`scripts/campaign_outbound_loopback.sh`
> （Docker/本机 SIPp UAS + 真实 `rustpbx` 进程）连续两次通过（退出码 0，16 项断言全 PASS，
> 报告 `target/campaign-outbound-loopback/report.json`），并修复 loopback 暴露的
> webhook `hangup` 不挂断、originate CDR trunk 归属缺失、`called_number` URI 未归一、
> campaign scheduler 首个 tick 未迁移 4 个真实问题；公网运营商/外部对端验收仍需外部环境（第 7 项）。
> 第 4 项（共享 PG 多实例编排门禁）：新增 `scripts/cluster_multinode_smoke.sh` +
> `scripts/cluster_multinode_smoke.py`（2/3 节点真实 `rustpbx` 进程 + 共享 PostgreSQL/Redis +
> SIPp UAS 真实呼叫 + 优雅排空/强制终止演练），在 Windows 本机以 `--features commerce`
> 二进制实跑通过：`db` 会话后端 2 节点 32/32 断言（87.95s）、`redis` 会话后端 2 节点
> （本机 Redis 3.0.504 `127.0.0.1:6379/15`）32/32（46.0s）、`db` 3 节点 34/34（82.95s），
> 报告 `target/cluster-smoke/report-{db,redis,3nodes}.json`；`.github/workflows/ci.yml` 增加
> 手动触发 `cluster-smoke` job（待在 GitHub runner 实跑验证 Linux 信号路径）。
> 第 14 项（edge SDP 改写）：新增 `crates/rustpbx-edge/src/sdp.rs`（`[sdp_rewrite]` 可选
> 开关，仅改写 `o=`/`c=`/`m=`/`a=rtcp:`/`a=candidate:` 地址与端口映射，保留未知
> attribute 与 `a=crypto` 原样，重算 `Content-Length`，非法/不支持 SDP fail-open 并计入
> `edge_sdp_rewrite_failed_total`，成功计入 `edge_sdp_rewritten_total`），集成
> `proxy.rs::forward_payload`；`cargo test --offline -p rustpbx-edge` 33 passed / 0 failed；
> 仍不是 SBC/SDP answer 引擎。
> 第 17 项（内置 Vault/KMS 密钥引用）：`src/config/secrets.rs` 新增 `vault:`（Vault KV v2/v1）
> 与 `kms:`（通用 HTTP 解密适配器，wire contract `POST {"op":"decrypt","ref":"..."}` →
> `200 {"value":"..."}`）远程引用、`SecretProvider` trait、单次加载去重缓存与错误脱敏；
> `cargo test --offline --lib config::secrets::tests` 9 passed（5 项新增，本地 HTTP mock，零新增 crate），
> 静态纪律与 sleep 门禁通过；真实云 KMS 适配器/凭据仍需部署方提供。
> 本机 Docker 矩阵（2026-12-27，本机 Docker Desktop）：新增三个可重复脚本并全部实跑通过——
> `scripts/run_postgres_integration.sh`（`postgres:17-alpine` / PostgreSQL 17.12；root lib 7 +
> tenant 1 + models 1 + campaign 1 + cluster-forward 1 = 11 passed）、`scripts/run_redis_matrix.sh`
> （`redis:7-alpine` Redis 7.4.12 与 `valkey/valkey:8-alpine` Valkey 8.1.13 各 9 passed：Lua 注册表 1、
> 快照 1、locator 6、trunk 租约 1）、`scripts/run_vault_dev_integration.sh`（`hashicorp/vault:1.18`
> / Vault v1.18.5 dev server + KV v2 `secret/rustpbx`；新增 `#[ignore]` 测试
> `config::secrets::tests::real_vault_dev_resolves_secret_through_config` 通过，`config::secrets::tests`
> 9 passed / 1 ignored）。三个脚本均临时起容器并在退出时自动清理。
> 第 18 项（静态纪律收敛与测试卫生）：10 个 crate 的 `.unwrap()`/`.expect()` 归零——
> `rustpbx-billing`、`rustpbx-record-common`、`rustpbx-testkit`、`rustpbx-storage`、
> `rustpbx-telemetry`、`rustpbx-http-util`、`rustpbx-edge`、`rustpbx-models`、`rustpbx-tenant`、
> `rustpbx-crypto`（测试模块统一 `Must` helper，非测试代码改显式 `match`/`let-else`/错误返回）；
> 根 crate `src/call/runtime/session_registry.rs` 16 项 unwrap/expect 归零并把 2 处固定
> 200ms sleep 改为轮询等待（从 `TEST_SLEEP_BASELINE` 移除）；基线由 `unsafe=7 / unwrap=13280 /
> expect=5096` 下调为 `unsafe=7 / unwrap=13083 / expect=4999`（−197 / −97）；顺带修复
> `rustpbx-models` 因第 3 项新增迁移而失效的 `call_record_created_at_index` 迁移回滚测试
> （改为截断到目标迁移的 migrator）。
> 第 18 项第二轮（2026-12-27，本机）：`src/call/app/` 下 5 个测试文件
> （`ivr_test.rs`、`queue_test.rs`、`queue_recovery_test.rs`、`ivr/executor_test.rs`、
> `app_test.rs`）的 339 处 `.unwrap()` / 268 处 `.expect()` 全部改用模块内 `Must` helper
> （根 crate 基线 `unwrap=5908→5569`、`expect=2203→1935`，总计 `unwrap=13083→12405`、
> `expect=4999→4463`）；`ivr_test.rs` / `queue_test.rs` 的 16 / 27 处固定 sleep 全部消除并
> 从 `TEST_SLEEP_BASELINE` 移除：`expect_and_play` 等待模拟播放任务把 `AudioComplete` 入队
> （事件通道 FIFO，后续 dtmf/timeout 必然排在其后），`MockCallStack` 新增
> `assert_no_cmd_for` / `drain_cmds_for` / `drain_cmds_until` 三个 10ms 轮询 helper（否定断言用
> 观察窗口替代裸 sleep，正期望用谓词等待替代固定等待），`queue_test.rs` 新增 `wait_until` /
> `assert_holds_for` 轮询 registry 状态。验证：`cargo test --offline --lib call::app::` 421 passed /
> 0 failed；三个门禁（静态纪律、sleep、断言质量）全部通过。
> 第 16 项（主程序 Console 业务表租户化收口）：新增迁移 `tenant_unique_indexes.rs` 把 6 个
> 唯一约束改为租户内复合唯一 `(tenant_id, email/username/extension/name/call_id)`（PostgreSQL
> 先删旧内联 unique 约束，SQLite 基础建表迁移去掉内联 UNIQUE）；`callrecord` 的 upsert/落库
> 冲突目标改为 `(tenant_id, call_id)`，`create_call_record_table` 同步复合唯一索引；console
> 用户创建/更新查重改按租户过滤；`src/console/auth.rs` 的注册、联邦开户、忘记密码、改密、
> 登录、MFA 启停全部改为业务写与 `audit_in_tx` 同事务（并对失败回滚）。模型 `rustpbx-models`
> 27 passed + 集成 1 passed；主 crate `console::` 197 passed / 1 既有并行共享配置文件竞态
> （单独重跑通过）/ 2 ignored，`console::tenant::tests` 3 passed（含跨租户同 email 允许 +
> 注册/重置/改密/登录审计行断言），`callrecord::` 163 passed / 5 ignored。
> 第 15 项第二轮（实时通话租户标签，2026-12-27 本机）：
> `ActiveProxyCallEntry.tenant_id: Option<i64>`（`None`=平台/共享通话）；
> `MatchedRoute.tenant_id` 由路由匹配器取自 `RouteRule.tenant_id`（DB 路由），
> `src/call/cookie.rs` 新增 `hint_tenant_id`/`context_tenant_id` 统一解析
> cookie/dialplan 扩展；SipSession 注册（`register_handle_with_tenant`）、RWI originate
> （routed hints / trunk context）与 REFER 转接（沿用原会话标签）均写入租户标签；
> Console `list/show/commands/userdata` 改为按 `operator_tenant_scope` 过滤（平台租户看全部，
> 其他租户只看 `tenant_id` 匹配项，跨租户/未打标 404），userdata 与 call command 的集群
> 转发新增 `ScopedUserdataOp`/`ScopedConsoleCommandOp`，owner 节点 `cluster/*` 处理器校验
> `tenant_id` 后才执行（不匹配 404）。测试：`console::handlers::call_control::tests` 2 passed
> （原归属测试 + 新增跨租户隔离/权限用例），`call::cookie::tests` 1 passed，
> `proxy::active_call_registry::tests` 12 passed；`cargo check --offline --lib --bins` 与
> `--features commerce` 均通过；静态纪律基线当时为 unsafe=7/unwrap=12397/expect=4463
> （现下调至 12379/4459），sleep/断言质量/未使用 crate 门禁通过。
> 第 10 项（SIPREC 会话与 SIPp UAS mock，2026-12-27）：`SiprecConfig` 增加
> `timeout_secs`（默认 5，校验正数）；`src/call/siprec.rs` 新增 `SiprecSession` 与
> `start_siprec_session`（rsipstack 独立 UDP 端向 SRS 发 RFC 7866 multipart INVITE，
> 等待 2xx 并保存应答 SDP，`stop()` 发 BYE，超时/拒绝/配置错误返回 `Err`；支持
> IP 字面量与 DNS 域名、仅 UDP，sips/tcp 拒绝）。测试：`call::siprec::tests` 11 passed /
> 1 ignored（进程内 rsipstack Mock SRS 覆盖 INVITE/200/ACK/BYE、486 拒绝、超时；
> ignored 项走外部 SIPp UAS/SRS）；新增 `scripts/siprec_sipp_mock.sh` +
> `scripts/siprec_sipp_mock.py`（渲染 `tests/sipp-bench/siprec_srs_uas.xml`、启动
> Docker `docker.1ms.run/sipp/sipp:3.8.0` SIPp UAS 并校验 multipart/metadata/ACK/BYE，
> 6 项断言 PASS，报告 `target/siprec-sipp-mock/report.json`）。边界：会话尚未挂入
> 通话生命周期/媒体 RTP 中继（待接 CallSessionHook + 媒体 tap）；真实 `ossrs/srs`
> 端到端录制文件与外部环境未执行。
> 第 11 项（STIR/SHAKEN 证书链与 x5u，2026-12-27）：新增直接依赖
> `x509-parser 0.18.1`（features `verify`，本地缓存已存在）；`StirShakenConfig` 增加
> `trust_anchors`（PEM 文件/目录/内联 PEM/`file:` 引用）、`x5u_fetch`、
> `x5u_allow_hosts`、`x5u_timeout_secs`（5）、`x5u_cache_ttl_secs`（300）、
> `x5u_max_bytes`（65536）及启动校验；实现 `verify_cert_chain_for_origid`（叶证书
> 时效/非 CA/数字签名用途、CN 或 DNS/URI SAN 绑定 origid、中间 CA 时效/CA/
> keyCertSign、逐级签名到信任锚校验）、`verify_identity_header_with_cert_chain`
> 与 `verify_identity_header` 的 x5u 路径（HTTPS only、主机白名单、禁止凭据与重定向、
> 大小/超时限制、独立线程 blocking reqwest + TTL 缓存，失败安全返回 `Err`）；
> 静态 `verify_keys` 路径保持优先。测试用 rcgen 自签根+中间+叶子证书链覆盖
> 有效链（文件/目录/`file:` 信任锚）、过期、未信任、origid 未绑定、有效链下
> 篡改 payload、x5u 主机白名单/关闭、x5u 不可达失败安全与配置校验：
> `call::stir_shaken::tests` 16 passed（新增 8 项）；边界：未解析 SHAKEN
> TNAuthList 扩展、未做 CRL/OCSP 吊销校验，真实运营商证书与互通未联调。
> 跨节点实机 SIP 级接管演练（含真实双进程 SIP 注册互通 e2e）仍需外部
> 环境补测；第 7–12、19–20 项保持待做/按前置条件推进。
>
> **最新完成（2026-12-28，生产级补强与演练批次）**：
> 第 4 项（Linux 容器多节点矩阵）：用 Linux release 二进制（`rustpbx-u24-test:local`，
> `--features commerce`）在 `rustpbx-it-net` 上实跑 `scripts/cluster_multinode_smoke.py`：
> `db` 2 节点 32/32（67.18s）、`db` 3 节点 34/34（68.70s）、Redis 7 2 节点 32/32（20.29s）、
> Redis 7 3 节点 34/34（23.24s）、Valkey 8 2 节点 32/32（26.32s），全部 PASS（报告
> `E:\rustpbx-build\cluster-work\report-{db2,db3,redis2,redis3,valkey2}.json`）；
> `scripts/cluster_multinode_smoke.py` 修复快照发布竞态（等待 `media_path=anchored` 且
> `dialogs>=1` 的快照行，不再把仅元数据行当成功）。
> 第 7 项（互通矩阵）：新增 `scripts/run_interop_matrix.py/.sh` 与 `docs/interop-matrix_zh.md`；
> SIPp 3.8.0 双端实跑（alice mixed UAS + bob UAC，`media_proxy=all`，PCMU 回放）产出
> `observations.json`（`register_success=true`、`invite_bye=true`、`rtp_sent=250`、
> `rtp_received=250`）并经 `rustpbx-testkit gate --manifest ... --json` 判定
> `release_ready=true`（8/8 协议向量通过，EXIT=0，无 `--allow-unverified`）。
> 第 8 项（性能基线标定）：新增 `scripts/run_perf_sipp.py/.sh` 与 `scripts/bench_to_perf_samples.py`；
> 3 轮 × 100 呼叫 @ 50 cps 实测 100% 接通（setup p50 9–13ms / p99 41–597ms，duration p50 7.51s），
> 实测值写入 `regression/scripts/perf_baseline.json` 的 `calibration`，阈值
> `min_cps=50 / min_answer_rate=0.95 / setup p50/p99 ≤ 500/1500ms / duration p50/p99 ≤ 610/660s`。
> 备份/恢复演练：新增 `scripts/backup_restore_drill.py/.sh` 与 `docs/backup-restore_zh.md`；
> PostgreSQL 17.12 上 `pg_dump -Fc` → 删库 → `pg_restore` → 冷启动全流程 12/12 断言 PASS
> （`E:\rustpbx-build\backup-work\run3\report.json`）。
> TLS 演练：新增 `scripts/tls_drill.py/.sh` 与 `docs/tls-deployment_zh.md`（HTTPS 证书链/Secure
> Cookie/Console API、SIP over TLS 与 WSS Digest 注册）；首跑 8/9，唯一失败
> `https_console_login_secure_cookie` 根因是直连内置 HTTPS 监听时 `is_secure_request()` 要求
> `trust_forward_headers` → 已修：`src/app.rs` 注入/剥离内部标记 `x-rustpbx-tls: 1`、
> `src/console/handlers/user.rs` 信任该标记；最终 Linux release 二进制复跑 **9/9 PASS**
> （`E:\rustpbx-build\tls-work\run3\report.json`，前序 `run2` 亦 9/9）。
> 第 3 项联动（跨节点接管演练）：新增 `scripts/dialog_takeover_drill.py/.sh`（双进程真实 SIP
> 通话 + `kill -9`/SIGTERM 后断言节点 B 接管并 re-INVITE 重锚定）；首跑暴露 `dialog state is
> not restorable: wait_ack`：caller 侧 rsipstack 发出 `DialogState::Confirmed` 时未刷新会话快照缓存，
> 已修 `src/proxy/proxy_call/sip_session/session.rs`（caller/callee Confirmed 分支调用
> `update_snapshot_cache()`）；最终二进制复跑 `kill`/`term`/`postgres` 三模式各 **12/12 PASS**
> （`E:\rustpbx-build\takeover-work\final-{kill,term,pg}\report.json`，前序 `run-fix-*` 亦全通过），
> 并修正脚本 term 模式等待窗口 10s→20s（覆盖 2s drain + `media_runtime.shutdown_timeout(10s)`）。
> 第 19 项（有界 soak 门禁）：新增 `scripts/soak_sipp.py/.sh`（RSS/fd 采样、健康检查、分批呼叫
> 成功率与 RSS 增长上限）；修复三处测试夹具/门禁问题（`[proxy] max_registrar_expires = 3600`
> 匹配 `uas_register.xml` 的 `Expires: 3600`；延长注册场景 `pause` 覆盖 900s 窗口；warmup 按
> 前 10% 计算并记录 `rss_timeline`），最终二进制在容器本地 ext4 工作目录复跑 **SOAK OK**
> （900s / 7200 通全成功、0 失败、健康 0 异常、预热后 RSS +41.16 MiB ≤ 128 MiB、fd 峰值 1236，
> 见 `E:\rustpbx-build\soak-work\final\report.json`；前序 `run5` +33.68 MiB 亦通过）。
> 最终交付认证（2026-12-28）：`rustpbx 0.5.2-abbc835-dirty-commerce` 与发布包
> `D:\rustpbx\dist\rustpbx-ubuntu24-x86_64.tar.gz`（59M / 117 项，已剔除 `trunks.generated.toml`
> 与 169 个 `.bak`）通过版本、check-config、PG 迁移与管理员初始化、健康检查、Console 200、
> SIGTERM 优雅退出自检，并直接复跑 TLS / 接管 / soak 三项全过（详见
> `docs/production-readiness_zh.md` §1–2）。
> 环境事件：构建中 Docker 虚拟机磁盘被写满（`/build/target` 写入报 `Read-only file system
> (os error 30)`）；已将 Docker WSL 数据盘迁到 `E:\DockerData\wsl`（C: 盘释放约 14GB），
> 重启机器后 Docker Desktop 恢复；因宿主 9p 挂载单文件打开延迟十几秒，改将源码/工具链/缓存
> 打包进容器本地 ext4 完成 release 重建并缓存镜像 `rustpbx-u24-buildcache:local`。

## 0. 总览与优先级

| 项 | 类别 | 依赖 | 入口/目标文件 | 验收 |
|---|---|---|---|---|
| 1. 真实 Redis/Valkey Lua 联调 | 需外部服务（最易） | Docker 或本机 Redis/Valkey | `src/call/runtime/redis_session_registry.rs` 测试 + 脚本 | 真实服务上 4 个 Lua 脚本全通过（本机 Redis 3.0.504 + Docker Redis 7.4.12/Valkey 8.1.13 均通过） |
| 2. SIP AOR Locator 的 Redis/Valkey 后端 | 本机可写 | 复用 RESP 客户端 | `src/proxy/locator_redis.rs`、`src/config/core.rs` | 多节点注册/查路/过期清扫 e2e（单测 + Redis 3.0.504/7.4.12/Valkey 8.1.13 集成测试通过；双进程 SIP 注册互通 e2e 待外部） |
| 3. 跨节点故障切换/会话恢复 | 本机可写 + 需多进程演练 | 共享存储/媒体中继 | `src/call/runtime/`、`src/proxy/` | 阶段 A/B/C 已完成（快照/AMI/判定/状态机/drain 移交/watcher+re-INVITE 执行器/`node_lost` CDR，单测 19 passed / 1 ignored）；`scripts/dialog_takeover_drill.py/.sh` 真实双进程接管演练修复 `wait_ack` 缺陷后，kill/term/postgres 三模式各 12/12 PASS（2026-12-28）；剩余外部环境对端矩阵 |
| 4. 共享 PG 多实例编排门禁 | 本机可写 + 需 PG/Docker | Docker/Postgres | `scripts/` + CI | 多实例脚本自动化通过（本机 2/3 节点 db+redis 已通过；2026-12-28 Linux 容器矩阵 db 2/3 节点 + Redis 7 2/3 节点 + Valkey 8 2 节点全部 PASS，CI 手动 job 待实跑） |
| 5. Trunk 跨节点注册归属租约 | 本机可写 | 会话注册表 | `src/proxy/trunk_registrar.rs`、`scripts/trunk_lease_drill.py` | 已完成：租约抢占/续期/释放单测 + 双节点演练 **12/12 PASS**（epoch 1→2→3、kill/SIGTERM 交接，`E:\rustpbx-build\trunk-lease-work\report.json`）；真实外部注册商/Redis 后端待环境 |
| 6. C-02 真实 SIP 外呼端到端 | 本机可写（loopback/SIPp 已完成）；公网对端需环境 | SIPp/sipbot | `scripts/campaign_outbound_loopback.sh`、`tests/sipp-bench/` | loopback 脚本可重复退出 0 + report（已完成）；公网对端验收待环境 |
| 7. 外部 SIP 对端互通矩阵 | 需外部对端 | SIPp/Asterisk/FreeSWITCH/Kamailio/OpenSIPS/baresip | `rustpbx-testkit` manifest + 脚本/CI | SIPp 3.8.0 实跑 `observations.json` + `gate` 通过（`release_ready=true`，8/8 协议向量；`docs/interop-matrix_zh.md`）；其余对端待适配器/环境 |
| 8. RFC 7501/7502 真实压测基线标定 | 需压测环境 | SIPp/bench 环境 | `scripts/perf_baseline.py` + baseline | 3 轮 ×100 呼叫 @50cps 实测并写入 `calibration`（100% 接通，setup p99 ≤597ms），阈值已按实测收紧（2026-12-28） |
| 9. IMS / Teams Direct Routing / XCAP | 按业务触发 | 真实运营商/Teams 需求 | 见 `docs/long-tail-protocols_zh.md` | 按项触发，不写占位 |
| 10. SIPREC 实时对接 SRS | 本机可写（会话+Mock 已完成）；真实 SRS 需外部服务 | SRS | `src/call/siprec.rs` | 真实 SRS 会话建立+RTP |
| 11. STIR/SHAKEN 证书链与运营商互通 | 本机可写（证书链单测已完成）；运营商互通需外部服务 | 运营商/证书 | `src/call/stir_shaken.rs` | 证书链验签 + 互通记录 |
| 12. 浏览器经 coturn NAT 端到端 | 需外部服务 | coturn + 浏览器 | `docs/webrtc-coturn-deployment_zh.md` | relay candidate + 双向音频 |
| 13. 按数据类型保留策略 | 本机可写 | 无 | `src/config/`、清理 worker | 分类型清理单测 |
| 14. edge SDP 改写 | 本机可写 | 无 | `crates/rustpbx-edge/src/sdp.rs` | SDP 重写单测；仍不做 SBC（已完成 opt-in 重写 + fail-open + 指标；33 项测试通过） |
| 15. Console 实时通话列表/强制挂断 | 本机可写 | 无 | `src/console/handlers/` | 鉴权/租户/审计测试（已完成：实时通话租户标签 + Console 按租户过滤/跨租户 404 + 集群转发租户校验，2 passed） |
| 16. 主程序 Console 业务表租户化 | 本机可写（已完成主体 + 本轮收口） | 迁移与权限模型 | `crates/rustpbx-models/`、`src/console/` | 7 表 tenant_id + 租户内复合唯一；console/auth 写审计同事务；跨租户拒绝/同 key 允许测试通过（残余：平台配置文件写入文件系统无 DB 事务、进程全局状态） |
| 17. 内置云 KMS SDK | 本机可写（已完成 Vault KV + HTTP KMS 适配器）；真实云联调需环境 | 无 | `src/config/secrets.rs` | `vault:`/`kms:` 引用 mock 单测（不泄露、缓存/重载、超时/非 2xx fail fast）——已完成，mock 9/9 通过；Vault dev 容器实跑 1 项通过 |
| 18. 静态纪律收敛 / 断言与 sleep 基线清零 | 本机可写 | 无 | 基线 JSON、测试文件 | 基线递减（已完成四轮：10 crate 归零 + 根 crate `src/call/app` 5 个测试文件 339 unwrap/268 expect 归零 + 测试代码统一 `Must` helper，sleep 基线移除 `session_registry.rs`、`ivr_test.rs`、`queue_test.rs`、`test_auth.rs`；当前 unsafe=7/unwrap=340/expect=156，剩余为生产代码，测试代码已无 unwrap/expect；第四轮修复 `rustpbx-media` 两个偶发用例与文档过时 `[待做]` 标记） |
| 19. edge 7×24 长稳压测 | 需测试环境 | 长稳机器/监控 | `scripts/` + 报告 | 72h/168h 报告与指标 |
| 20. 真实测试环境 owner/端口规划 | 运营事项 | 用户/环境 | 文档记录 | 环境清单与验收记录 |

建议顺序：**1 → 6 → 4 → 7 → 8**（先把可验证闭环补齐），再 **2 → 5 → 3**（集群代码增强），其余按环境到位或业务触发推进。

---

## 1. 真实 Redis/Valkey Lua 联调（最优先，最容易闭环）

> **状态（2026-12-27）：本机已完成**。`src/call/runtime/redis_session_registry.rs` 新增
> `#[ignore]` 测试 `real_redis_lua_scripts_roundtrip`（`RUSTPBX_TEST_REDIS_URL`、唯一前缀、
> 覆盖注册/别名/canonical 覆盖/条件注销/claim 原子性/TTL 与心跳/年龄清扫/清理）与脚本
> `scripts/run_redis_lua_integration.sh`；在本机真实 Redis（Windows `redis_version:3.0.504`，
> `127.0.0.1:6379/15`）执行通过 `1 passed; 0 failed`（2.87s）。**Redis 7 / Valkey 8 容器矩阵
> （2026-12-27，本机 Docker）已完成**：`scripts/run_redis_matrix.sh` 拉起
> `docker.1ms.run/library/redis:7-alpine`（Redis 7.4.12）与 `docker.1ms.run/valkey/valkey:8-alpine`
> （Valkey 8.1.13），两服务各跑 4 组 `#[ignore]` 套件（Lua 注册表 1 + dialog snapshot 1 +
> locator 6 + trunk lease 1 = 9 passed / 0 failed），共 18 项全通过、EXIT=0。AUTH/SELECT
> 由已有假服务端单测和连接握手覆盖。

**现状**：`RedisSessionRegistry` 8 项单测使用进程内假 RESP 服务端，按脚本注释标记（`-- rustpbx:register` 等）模拟 Lua 语义；真实 Redis/Valkey 上的 `EVAL`/`cjson` 执行未验证。

**做法**：
1. 用 Docker 启动真实服务（任选其一，固定端口避免冲突）：
   ```bash
   docker run --rm -d --name rustpbx-redis-test -p 16379:6379 redis:7-alpine
   # 或 docker run --rm -d --name rustpbx-valkey-test -p 16379:6379 valkey/valkey:8-alpine
   ```
2. 在 `src/call/runtime/redis_session_registry.rs` 的 `tests` 增加 `#[ignore = "requires RUSTPBX_TEST_REDIS_URL"]` 集成测试（或独立 `tests/redis_session_registry_redis.rs` 风格，但保持与模块同一假/真断言）：
   - 读 `RUSTPBX_TEST_REDIS_URL`（如 `redis://127.0.0.1:16379/0`），缺省直接跳过/忽略；
   - 用唯一前缀（如 `test:{uuid}:`）避免污染，测试结束 `SCAN`+`DEL` 清理；
   - 覆盖：别名不覆盖 canonical、canonical 覆盖别名；`unregister` 带 target 匹配与不匹配；`claim` 并发 first-writer-wins；`heartbeat_node` 只续本节点 live 行（用 `PTTL` 或真实 TTL 等待验证）；`sweep` 年龄删除；AUTH 密码与 `SELECT db`；连接断开/重启后的重连（停容器或 `CLIENT KILL`）。
3. 如需暴露原始行为给外部脚本，可用 `redis-cli --eval` 手测四个脚本，或直接通过配置启动服务：
   ```toml
   [cluster]
   peers = [{ addr = "127.0.0.1", sip_port = 15060, ami_port = 8080 }]
   session_registry_backend = "redis"
   session_registry_redis_url = "redis://127.0.0.1:16379/0"
   session_registry_redis_prefix = "verify:session:"
   ```
   启动后发起一通呼叫，用 `redis-cli -p 16379 --scan --pattern 'verify:session:*'` 观察写入/按 TTL 消失；挂断后键应被删除。
4. 记录结果到 `docs/cluster-multi-node_zh.md` 与计划 §8.14，并把「真实 Redis 联调」从未完成项移出（若只在本机 Docker 验证，注明服务版本与命令）。

**验收**：真实 Redis 7 与 Valkey 8 上上述集成测试全通过；若需要 `EVALSHA`/脚本缓存也能工作（当前每次 `EVAL` 发送脚本体，无需改代码，但可验证 `SCRIPT FLUSH` 后仍正常）。
**注意**：不要在没有真实服务时把 `--allow-unverified` 当成通过依据；本机无 Docker/Redis 时保持 `[待做]` 并在验证记录写明原因。

---

## 2. SIP AOR Locator 的 Redis/Valkey 后端

> **状态（2026-12-27）：本机已完成**。新增 `src/proxy/locator_redis.rs`（`RedisLocator`
> 实现 `Locator` 全部方法；每身份哈希 `{prefix}locator:aor:{identifier}` + JSON 投影；
> 注册/expires=0/同 instance_id 目的地修复用 Lua `-- rustpbx:locator_register`，
> 清理用 compare-and-delete Lua `-- rustpbx:locator_cas_hdel`）；`LocatorConfig::Redis
> { url, prefix, ttl_secs }` 接入 `create_locator_with_migrate`（PING 失败 fail fast）、
> diagnostics `locator_type="redis"`、`config.toml.example` 与
> `docs/config/03-auth-users*.md` 已同步。验证：非 `#[ignore]` 单测 4 passed；真实 Redis
> 3.0.504 `127.0.0.1:6379/15` 实测 `real_redis_locator_*` 6 passed / 0 failed；
> `proxy::locator::tests` 38 passed、`config::tests` 77 passed。命令
> `scripts/run_redis_locator_integration.sh`。**Redis 7 / Valkey 8 容器矩阵（2026-12-27）**：
> `scripts/run_redis_matrix.sh` 在 Redis 7.4.12 与 Valkey 8.1.13 上各跑 `real_redis_locator_*`
> 6 passed / 0 failed。限制：`lock_active_registrations*` 仅节点本地
> 事件锁（同内存后端）；真实双进程 SIP 注册互通 e2e 未跑。

**现状**：`Locator` trait 在 `src/proxy/locator.rs`，现有 `MemoryLocator`、`DbLocator`、`WebhookLocator`；`LocatorConfig`（`src/config/core.rs`）目前只有 `Memory`/`Http`（当前 `create_locator_with_migrate` 把 `Http` 落到 Memory，属既有实现）/`Database`。`RedisSessionRegistry` 只覆盖会话归属，不覆盖 SIP 注册绑定。

**做法**：
1. 抽公共 RESP 客户端：把 `redis_session_registry.rs` 的 `Connection`、RESP 编解码、URL 解析、重连/超时抽到 `src/proxy/redis_client.rs`（或 `src/utils/redis.rs`）供两处复用，`redis_session_registry` 改为 use；避免复制第二份协议实现。
2. 配置：`LocatorConfig` 增加 `Redis { url: String, prefix: Option<String>, ttl_secs: Option<u64> }`（serde tag 与现有 variants 一致），样例加入 `config.toml.example` 与 `docs/config/03-auth-users*.md`；`create_locator_with_migrate` 匹配新分支构造 `RedisLocator::new(url, prefix, ttl)`。
3. 实现 `src/proxy/locator_redis.rs` 的 `Locator` trait（全部方法，不能只实现最小集合）：
   - 键设计：`{prefix}aor:{identifier}` 存一个 hash/zset 或 JSON 列表；`identifier` 用 `Locator::get_identifier(user, realm)` 生成的规范形式。每个绑定存 `{binding_key, Location 序列化}`；`Location` 含 `rsipstack::sip::Uri`/`Header` 等，需实现可序列化投影（参考 `DbLocator` 如何把 `Location` 存库/取回，保持字段完整：aor、expires、destination、registered_username/realm/aor、contact_raw/params、path、service_route、instance_id/gruu/temp_gruu/reg_id、transport、user_agent、home_proxy、outbound_trunk、supports_webrtc、credential）。
   - 过期：利用 Redis key `PEXPIRE` 或在读取时按 `expires`/`last_modified` 过滤（与 `MemoryLocator`/`DbLocator` 的 `LOCATOR_EXPIRE_GRACE_SECS` 语义一致）；`sweep_expired` 定时清理。
   - 原子性：`register_serialized`、`lock_active_registrations`/`lock_active_registrations_for_users`、`unregister_with_address_now`、`unregister_user_with_address_now` 需要「读-判定-写」原子化，用 Lua 脚本（或带版本号的 WATCH/MULTI）实现；默认 trait 方法若不支持会 bail，必须补上调用方依赖的能力（先搜索 `lock_active_registrations`、`unregister_with_address_now` 调用点确认哪些是硬需求）。
   - 事件：`set_event_sender`/`set_event_lock` 需要保存；仅在后端主动删除过期绑定时发事件（遵循 trait 文档中不重复发事件的约定）。
   - `dump_registrations`：`SCAN` 前缀读取全部绑定，供 rolling handover；`has_active_bindings`/`has_active_binding_for_user`/`active_bindings_for_user` 按规范标识与 AOR user part 两种键匹配。
4. 注册开关与启动：`SipServerBuilder`/`create_locator` 装配处接新后端；日志打印 backend/prefix；URL 不可连时 fail fast 或按现有 locator 语义报错（不要静默降级到 memory，否则多节点注册状态分裂）。
5. 测试：
   - 单测：复用假 RESP 或真实 Redis `#[ignore]`；覆盖注册/刷新/注销/通配地址注销/过期清扫/多 realm/锁快照/rolling dump；
   - e2e：参照 `tests/proxy_e2e/test_cluster_session_registry.rs` 写共享真实 Redis 的双节点注册互见测试（A 注册后 B 查路命中），或先用共享 sqlite 的 `DbLocator` 对照语义。

**验收**：配置 `locator = "redis"` 后双节点共享注册绑定；`REGISTER`/`INVITE` 查路/注销/过期行为与 DB locator 测试对齐；`cargo check` 与新增测试通过；文档与配置样例同步。

---

## 3. 跨节点故障切换与会话恢复

> **状态（2026-12-27）：阶段 A/B/C 代码已完成，真实多进程 SIP 级接管演练待外部环境**。
> `src/call/runtime/dialog_snapshot.rs` 实现通话快照模型（schema v2：A/B 腿 Dialog 标识 +
> `recovery` 可恢复 Dialog 状态、`tenant_id`、`handover_requested`、SDP 媒体流解析且不落原始
> SDP）、四种存储（Noop/内存/Redis/SQLite-DB `cluster_dialog_snapshots` 表）、后台发布器
> （每 `dialog_snapshot_interval_secs` 秒 upsert、结束清理、300s 宽限过期清扫、指标）、AMI
> 查询 `/cluster/dialog_snapshots[/{call_id}]`、`evaluate_takeover` 资格判定与 `TakeoverTracker`
> 状态机（`Pending→Attempting→Succeeded/Failed/TimedOut`）。`src/call/runtime/dialog_takeover.rs`
> 实现 `DialogTakeoverWatcher`（每 tick 检查 `shutdown::is_draining()`，首次排空调用
> `release_local_snapshots_for_takeover` 发布 `handover_requested` 快照；否则用
> `SessionRegistry::live_nodes()` 与 `TakeoverController::pass` 处理对等节点快照）、
> `ReinviteTakeoverExecutor`（用本机 `default_contact_uri()` 重写 Contact/Route 后恢复双腿
> Dialog、分配新媒体腿并发媒体重锚定 re-INVITE、`MediaBridge` 桥接、登记本机活动通话/
> 会话注册表并 spawn 监督任务处理 BYE/re-INVITE/Console Hangup/取消）、`node_lost_call_record`
> + `ServerNodeLostSink`（503、`hangup_reason={other:"node_lost"}`、`takeover_*` 元数据写入
> callrecord 通道）与 5 分钟 finalized 去重（删除失败后续 tick 只重试清理不重复写 CDR）；
> 配置 `[cluster] dialog_takeover_enabled|dialog_takeover_interval_secs|dialog_takeover_timeout_secs`。
> 测试：`dialog_snapshot::tests` 11 passed / 1 ignored、`dialog_takeover::tests` 8 passed，
> 真实 Redis 1 passed（`scripts/run_redis_snapshot_integration.sh`）、`config::tests` 77 passed，
> `cargo check --offline --lib --bins` 与 `--features commerce` 通过，静态纪律/sleep/断言质量门禁通过。
> **边界**：接管仅支持媒体经中继（`media_path="anchored"`）的 2 腿通话；直连媒体/会议/3+ 腿/
> 无 recovery/对端拒绝/超时落 `node_lost` CDR；真实多进程 SIP 级 re-INVITE 接管演练（SIPp/软电话
> 对端支持 re-INVITE）未在本机执行（快照存储已在 Redis 7.4.12 与 Valkey 8.1.13 Docker 矩阵中
> 通过，见第 1 项），`scripts/cluster_multinode_smoke.sh`
> 覆盖优雅排空/强杀后的存活服务与注册行/快照回收（不含通话接管）。
> **2026-12-28 进展**：新增真实双进程 SIP 级接管演练脚本 `scripts/dialog_takeover_drill.py/.sh`
> （两个真实 `rustpbx` 进程 + SIPp 对端真实通话，`--mode kill|term`、`--db postgres://...`，
> 断言对端 ACK 后双腿快照均为 `confirmed`、被杀后节点 B 接管并 re-INVITE 重锚定、原通话可继续
> 并正常 BYE）。首跑发现真实产品缺陷：caller Dialog 在 ACK 到达后由 rsipstack 推送
> `DialogState::Confirmed`，但会话状态早已是 Active，原代码未刷新快照缓存，导致快照停在
> `wait_ack`、接管执行器 `to_dialog_snapshot` 拒绝恢复（`dialog state is not restorable:
> wait_ack`，探针输出 `recovery_states=wait_ack,confirmed`）。已在
> `src/proxy/proxy_call/sip_session/session.rs` 的 `handle_dialog_state` caller Confirmed 分支与
> `handle_callee_state` Confirmed 分支补 `self.update_snapshot_cache()`，把演练脚本
> `snapshot_ready()` 收紧为要求全部可恢复腿 `state == "confirmed"`。
> **状态**：最终 Linux release 二进制已重建，`kill`/`term`/`postgres` 三模式复跑各 **12/12 PASS**
> （`E:\rustpbx-build\takeover-work\final-{kill,term,pg}\report.json`），双腿快照均为
> `confirmed`，节点 B 接管 re-INVITE 重锚定与原通话 BYE 均通过；仅剩外部环境对端矩阵。

**现状**：已有会话归属查询、节点心跳 TTL 过期检测、home-proxy 转发；节点宕机后其上的通话直接中断，新呼叫按存活节点重新路由（见 `docs/cluster-multi-node_zh.md`）。

**做法（分阶段，不要一次性做“全量无缝切换”）**：
1. **阶段 A：状态复制与可观测（先做）**
   - 在共享存储（`session_registry` 扩展字段或独立 `cluster_dialog_snapshot` 表/Redis hash）保存每个活动通话的可恢复快照：节点、call_id/session_id、A/B 两腿的 dialog 关键信息（Call-ID/From-tag/To-tag/Contact/remote target、CSeq）、SDP 协商结果（媒体 ip:port、codec、SRTP 密钥上下文不可明文落共享存储时要评估加密）、路由/录音/计费上下文、所在节点心跳。
   - 写路径：`SipSession`/`ActiveProxyCall` 在建立/更新（re-INVITE/UPDATE）时写快照（可节流/异步，不阻塞呼叫路径）；结束/正常迁移清理。
   - 提供内部管理/AMI 接口查询快照；加指标（快照写入失败、过期快照数、接管尝试/成功）。
2. **阶段 B：优雅切换（可验证的接管）**
   - 节点进入 drain（SIGTERM/rolling 已有）时，通过集群消息把本节点通话清单交给目标节点；目标节点对仍存活腿发 re-INVITE/更新路由（或按 `docs/rolling-handover.md` 的 relay/迁移机制复用），媒体已在 `media_proxy = "all"` 时用录音/媒体中继重锚点；对端不支持 re-INVITE 时退化为按策略继续 CDR 结算并通知。
   - 先实现「同机双进程滚动」已有能力扩展到「跨节点进程」；失败判定/超时/回滚要有明确状态机。
3. **阶段 C：崩溃接管（best-effort）**
   - 心跳过期/节点注册表 TTL 到期触发存活节点 watcher；仅当媒体经中继（本机或共享媒体代理）且对端可接受 re-INVITE 时尝试接管；无法接管的通话写 CDR 终止原因 `node_lost` 并清理共享快照。
   - 单机直连媒体（`media_proxy = "none"`）或对端不回包时**明确不保证恢复**，文档写清边界，避免“宣称无缝”。
4. **测试/演练**：
   - `scripts/cluster_failover_smoke.sh`（配合第 4 项编排）：双实例 + 共享 DB/Redis，建立通话后用 `kill -9` 或 SIGTERM 杀节点；断言：存活节点感知、新呼叫恢复正常、尽力接管结果与 CDR 记录、无残留 registry 行（TTL 后清扫）；
   - 单测：快照编解码往返、心跳过期判定、接管状态机（成功/失败/超时）。

**验收**：故障演练脚本可重复通过；正常 drain 接管成功（媒体经中继场景）；崩溃接管在支持条件下成功、不支持条件明确落 CDR 原因；文档补演练报告。

---

## 4. 共享 PG 多实例编排门禁

> **状态（2026-12-27）：本机已完成**。新增 `scripts/cluster_multinode_smoke.sh` +
> `scripts/cluster_multinode_smoke.py`：参数 `--nodes 2|3`、`--session-backend db|redis`、
> `--db <PG URL>`（缺省自动起临时 Docker `postgres:17-alpine`）、`--redis-url`（缺省优先
> 本机 `127.0.0.1:6379/15` 否则临时 Docker Redis）、`--sipp-mode auto|native|docker`、
> `--report/--workdir/--keep`。每个节点生成独立 TOML 并先 `check-config`，启动真实
> `rustpbx --conf` 进程（需 `--features commerce` 才有集群 AMI 路由），轮询
> `/ami/v1/health`；用 `/ami/v1/outbound/dial` SSE + 每节点预留 SIPp UAS 端口 + post-answer
> webhook 挂住通话，断言 32 项（3 节点 34 项）：跨节点会话归属
> `/cluster/session_owner/{call_id}`、跨节点快照 `/cluster/dialog_snapshots/{call_id}`
> （`node_id`/`media_path=anchored`/`dialogs>=1`）、非 owner 节点 `/dialogs` 与
> `/cluster/list_calls` 仅本地；通话结束注册表与快照清理 404；滚动重启（POSIX SIGTERM /
> Windows AMI `/shutdown` 排空）期间存活节点健康且新呼叫 c2 正常完成；强制终止 node-a
> （SIGKILL / TerminateProcess）后存活节点继续服务 c4、node-b 仍能读到残留注册行、60s SWEA
> 清扫回收死节点注册行与过期快照（404）、node-a 重启恢复健康；输出
> `target/cluster-smoke/report.json`（含节点事件/日志路径/断言）。
> 实测（`CARGO_INCREMENTAL=0 cargo build --offline --bin rustpbx --features commerce` EXIT=0
> 11m34s，SIPp `docker.1ms.run/sipp/sipp:3.8.0`，Docker Desktop）：`--session-backend db
> --nodes 2` 32/32 PASS（87.95s，report-db.json）、`--session-backend redis --nodes 2`
> 32/32 PASS（46.0s，本机 Redis 3.0.504，report-redis.json）、`--session-backend db
> --nodes 3` 34/34 PASS（82.95s，report-3nodes.json）。CI：`.github/workflows/ci.yml` 新增
> `workflow_dispatch` 手动 job `cluster-smoke`（services postgres:17-alpine，失败上传
> `target/cluster-smoke/`），尚未在 GitHub runner 实跑、暂不挂 PR 门禁。
> **未做**：本脚本不含真实 SIP 级通话接管验证（只验证故障后存活节点服务与注册/快照回收；
> 阶段 B/C 接管代码与单测见第 3 项，真实多进程 re-INVITE 演练需对端支持 re-INVITE）；Linux
> 真实 SIGTERM/SIGKILL 路径待在 CI runner 验证（Windows 用 AMI `/shutdown` 与
> TerminateProcess 代替）；Redis 7 / Valkey 8 容器上的 `cluster_multinode_smoke` 实跑（两者上的
> 集成测试矩阵已由 `scripts/run_redis_matrix.sh` 通过）；`--db` 外部 PG 在 Linux 上的实跑。
> **2026-12-28 补跑（Linux 容器矩阵，全部 PASS）**：在 `rustpbx-u24-test:local` 容器 + 共享
> 网络 `rustpbx-it-net` 上使用 Linux release 二进制（`--features commerce`）运行
> `scripts/cluster_multinode_smoke.py`：
> - `--session-backend db --nodes 2 --db postgres://rustpbx:rustpbx@rustpbx-it-pg:5432/rustpbx`：
>   32/32 断言 PASS（67.18s）；
> - `--session-backend db --nodes 3`（同一 PG）：34/34 PASS（68.70s）；
> - `--session-backend redis --nodes 2 --redis-url redis://rustpbx-it-redis7:6379/0`：
>   32/32 PASS（20.29s）；`--nodes 3`：34/34 PASS（23.24s）；
> - `--session-backend redis --nodes 2 --redis-url redis://rustpbx-it-valkey:6379/0`
>   （Valkey 8）：32/32 PASS（26.32s）。
> 报告位于 `E:\rustpbx-build\cluster-work\report-{db2,db3,redis2,redis3,valkey2}.json`
> （节点与断言明细见各 JSON；容器 `rustpbx-it-pg`/`rustpbx-it-redis7`/`rustpbx-it-valkey` 为
> 常驻测试服务）。`scripts/cluster_multinode_smoke.py` 顺带修复：快照断言等待
> `media_path=anchored` 且 `dialogs>=1` 的快照行（发布器 tick 可能先写入仅元数据行）。
> 剩余：CI runner 上的 Linux 信号路径实跑、`valkey` 3 节点与 `--db` 外部 PG 的 CI 化。

**现状**：`test_cluster_*` e2e 在单进程内/单测进程模拟共享 sqlite；缺少真实多进程 + 共享 PostgreSQL 的自动化编排脚本。

**做法**：
1. 新增 `scripts/cluster_multinode_smoke.sh`（Linux/CI；本地 Windows 可在 WSL/Docker 跑）：
   - 参数：`--db postgres://...`（或内部起 `docker run postgres:16-alpine` 临时库）、`--nodes 2|3`、`--session-backend db|redis`；
   - 用 Python/模板生成每个节点的 TOML：不同 HTTP/SIP/AMI 端口、`[cluster].peers` 全量含自身、共享 `database_url`、AMI allowlist 含 `127.0.0.1`、临时目录；
   - 先用 `rustpbx --conf <cfg> check-config` 校验每个节点配置，再后台启动（记录 PID/日志），轮询 `/health` 等待全部就绪；
   - 通过 AMI/Console 创建用户或 memory backend；SIPp（或已有 e2e 客户端）向节点 A 发起呼叫/注册，从节点 B 的 `/ami/v1/dialogs`、`/cluster/session_owner/{call_id}`、`/cluster/list_calls` 断言归属可见；
   - 执行滚动重启（kill SIGTERM 一个节点，等待 drain 完成或超时，再启动）与故障情形（kill -9），断言存活节点路由/注册恢复、无残留会话；
   - 输出机器可读报告 `target/cluster-smoke/report.json`（含各断言、耗时、日志路径）。
2. CI：在 `.github/workflows/ci.yml` 增加可选 job `cluster-smoke`（`services: postgres`，`timeout-minutes: 20`），运行脚本；或 self-hosted 标签才跑，避免 PR 成本过高（先手动 `workflow_dispatch`，稳定后加入 PR）。
3. 与第 2/3/5 项联动：该脚本是它们的验收载体（Redis locator、故障切换、trunk 租约）。

**验收**：本地/CI 一条命令拉起 2-3 个进程 + PG/Redis 并全断言通过；失败时保留日志与节点 stderr 便于定位。

---

## 5. Trunk 跨节点注册归属租约

> **状态（2026-12-27）：本机已完成**。实现 `src/proxy/trunk_lease.rs`
> （`TrunkLeaseStore` + `RedisTrunkLeaseStore`/`DbTrunkLeaseStore`/`MemoryTrunkLeaseStore`，
> 键 `trunk_lease:{trunk}`，TTL 90s、30s 巡检续期/接管，锁 owner+epoch）、
> `cluster_leases` 迁移（`crates/rustpbx-models/src/cluster_lease.rs`）、
> `TrunkRegistrar` 租约门控/失败停止/释放与 `standby` 漂移分类、builder 按集群注册表后端
> 自动选后端、AMI 状态 `owner_node`/`lease_epoch`；单测
> `proxy::trunk_lease::tests::{memory_store_lease_lifecycle, db_store_lease_lifecycle}` 与
> `proxy::trunk_registrar::tests::test_lease_allows_single_owner_and_failover`（双 registrar
> 共享 store：仅一人注册、丢失后退让、另一节点接管、`stop_all` 释放）；真实 Redis 测试
> `real_redis_trunk_lease_lifecycle`（本机 Redis 3.0.504 实测 `1 passed; 0 failed`，EXIT=0；
> 2026-12-27 Docker 矩阵在 Redis 7.4.12 与 Valkey 8.1.13 上同样 `1 passed; 0 failed`）。
> 多进程实机演练仍需 Docker/Linux 环境补测。

**现状**：`TrunkRegistrar` 每节点按配置自行注册所有启用注册的 trunk；漂移巡检与 `reconcile` 已实现。多节点同时向运营商注册同一 trunk 账号可能互相顶掉或链路不一致，尚无「谁负责注册」的归属租约。

**做法**：
1. 租约键：在会话注册表/共享存储增加 `trunk_lease:{trunk_name}` 值 `{node_id, epoch, expires_at}`（Redis 用 `SET NX PX` + Lua 续期/释放；DB 用唯一键 upsert + 条件更新）；无需新依赖（复用 Redis 客户端或 `cluster_session` 表结构）。
2. 启动/重载时：对需要注册的 trunk 尝试 `acquire_or_renew(trunk_name, node_id, ttl)`；成功者是「注册 owner」，才生成注册任务；失败者不注册（但可作为备用），把 owner 用于日志与 AMI 查询。
3. 租约续期：`spawn_drift_watch` 或独立 30s tick 续期（`renew` 需校验 epoch/owner，避免误续他人）；续期失败立即停止注册任务并尝试重新竞争，防止脑裂。
4. 故障切换：owner 心跳/TTL 过期后，任意存活节点在巡检时 `acquire` 成功并启动注册任务；原 owner 恢复后竞争失败自动退让（停止自己任务、清理）。
5. 出口路由：发往该 trunk 的出站 INVITE 由带 `home_proxy`/集群路由能力的节点转发到 owner，或按现有 trunk dest 直连；明确写入 `docs/cluster-multi-node_zh.md`。
6. 测试：用假 RESP/内存注册表实现租约单测（抢占、续期、过期接管、旧 owner 恢复退让）；集成测试用共享 Redis/DB 多 registrar 实例；AMI `/trunk_registrations` 增加 `owner_node` 字段（兼容响应）。

**验收**：同一 trunk 多节点只有 1 个注册 owner；owner 宕机 TTL 后自动接管；无重复注册/无永久失主；单测 + 多节点脚本通过。

---

## 6. C-02 真实 SIP 外呼端到端（P0）

> **状态（2026-12-27）：本机 loopback/SIPp 闭环已完成**。新增
> `scripts/campaign_outbound_loopback.sh` + `scripts/campaign_outbound_loopback.py`（随机空闲端口、
> 临时 SQLite、Docker/本机 SIPp UAS 回放 PCMU、真实 `rustpbx --conf` 进程；断言 SSE/事件顺序、
> post-answer webhook、SIPp 场景干净退出、Console CDR、campaign billing 冻结计费），连续两次
> 运行退出码 0、16 项断言全 PASS，报告 `target/campaign-outbound-loopback/report.json`（详见
> `docs/campaign-ai-outbound-plan_zh.md` §19）。修复了 loopback 暴露的真实问题：
> `src/outbound/dispatcher.rs` webhook `hangup` 指令/fallback 改为发送 RWI `call.hangup`（原先
> 解析为 `ExecuteFlow` 不挂断，补单测 3 passed）；`src/rwi/processor.rs::originate_call` 在
> originate CDR 写入 `outbound_trunk_name`/`outbound_trunk_dest`（显式 trunk 也可归属）；
> `src/callrecord/billing_hook.rs::called_number` 归一化 SIP URI 取 user 部分（费率前缀可匹配，
> 单测 2 passed）；`crates/rustpbx-campaign/src/service.rs::run_scheduler` tick 内先
> `ensure_migrated()`；`cargo test --offline -p rustpbx-campaign --lib` 49 passed。
> **未做**：公网运营商 trunk / Asterisk/FreeSWITCH/Kamailio 等外部对端验收（需外网与凭据，属
> 第 7 项互通矩阵与环境项）；脚本加入 CI 可选 job 尚未接线。

**现状**：campaign 外呼控制面、`/ami/v1/outbound/dial` SSE、计费/事件均有测试，但真实 SIP 外呼→接通→事件→计费闭环未在本机验证（环境端口/对端受限）。`tests/sipp-bench/` 已有 `uac_invite.xml`、`uas_register.xml`、`alice_uas.xml`、`g711u_5s.pcap`。

**做法**：
1. **先做不依赖外网的 loopback 闭环脚本**（本机即可开发）：
   - 新增 `scripts/campaign_outbound_loopback.sh`（Linux/macOS/CI 或 Windows WSL/Docker）：用 Python 选空闲端口（UDP SIP + TCP HTTP/AMI + RTP 范围），生成临时 rustpbx 配置（SQLite 临时文件、`[proxy]` UDP 端口、`[outbound]`、`[campaign] enabled=true` + 临时 sqlite 库、AMI 鉴权允许 127.0.0.1、一条指向本地 SIPp UAS 端口的 outbound trunk）；
   - 启动 SIPp UAS 回放端：`sipp -sf tests/sipp-bench/alice_uas.xml -i 127.0.0.10 -p <uas_port> -m 1 -trace_err ...`（按现有 XML 需要注册/可达 alice；也可直接用 `sipp -sn uas -p <port>` 最小应答验证 200 OK + SDP + RTP 回放）；
   - 启动 `rustpbx --conf <gen.toml>`，轮询 `/health`；
   - 触发外呼：优先走 campaign API（创建活动/目标/启动），或先用 `/ami/v1/outbound/dial`（`destination: "sip:<uas_port>@127.0.0.1"`, `trunk: "loopback"`）验证 SIP 信令+SSE；断言 SSE 收到 `call_answered`、挂断事件、`/call-records` 生成 CDR、billing 记录（campaign 场景）；
   - 收尾：停止进程、输出报告 `target/campaign-outbound-loopback/report.json` 与日志。
2. **修复 loopback 暴露的真实问题**：媒体协商（`media_proxy` 模式/编码）、SIPp 认证/注册差异、campaign 对 outbound SSE 事件的解析、事件顺序、计费入账时点；把问题按根因修，不写特殊兼容分支。
3. **真实/容器环境验收**（环境可用后）：
   - 准备无端口冲突的 Linux 主机/容器；配置真实 trunk（或本地 Asterisk/FreeSWITCH/SIPp 作为对端）；
   - 记录：完整 SIP ladder（`/sipflow/ladder/{call_id}` 或抓包）、SSE 事件序列、CDR 与 billing 行、speech/record（若启用）；
   - 把复现命令与结果写入 `docs/campaign-ai-outbound-plan_zh.md` 新验收小节（含日期/环境/commit/trunk 类型），满足验收标准后将 C-02 改为 `[已接入]`。
4. 可选自动化：把 loopback 脚本加入 `scripts/run_scenario_gates.py` 或 CI 可选 job（需 SIPp 二进制；`cargo install sipbot` 或下载 SIPp）。

**验收**：`scripts/campaign_outbound_loopback.sh` 可重复跑通（退出码 0 + report）；真实环境一次完整外呼记录归档；不依赖本机被占用的 5060/常用端口。

---

## 7. 外部 SIP 对端互通矩阵自动门禁

> **状态（2026-12-28）：SIPp 对端已实跑并通过门禁**。新增 `scripts/run_interop_matrix.py/.sh`
> （单进程真实 `rustpbx` + SIPp mixed UAS(alice)/UAC(bob)，`media_proxy=all`，PCMU 回放，
> 不同 127/8 回环地址避免 RTP 回声）与 `docs/interop-matrix_zh.md`；实跑观测
> `register_success=true`、`invite_bye=true`、`rtp_sent=250`、`rtp_received=250`（SIPp
> `SuccessfulCall=1`、`FailedCall=0`），`rustpbx-testkit gate --manifest observations.json
> --json` 输出 `release_ready=true`（8/8 协议向量通过，EXIT=0，未使用 `--allow-unverified`）；
> 证据 `E:\rustpbx-build\interop-work\run2\{observations.json,report.json,gate.json}`。
> 剩余：Asterisk/FreeSWITCH/Kamailio/OpenSIPS/baresip 适配器脚本与实跑、CI 手动 job（需外部镜像/环境）。

**现状**：`crates/rustpbx-testkit` 已有 8 条 RFC 4475/3261 协议向量、8 个默认互通 case（`sipp-digest-register`、`sipp-rtp-g711u` stable；`asterisk`、`freeswitch`、`kamailio`、`opensips`、`baresip` beta/preview），`gate --manifest <observations.json>` 可评估；缺外部对端实际执行与产物生成。

**做法**：
1. 明确观测文件格式（按 `InteropManifest`）：`{"cases":{"sipp-digest-register":{"register_success":true,"invite_bye":true,"rtp_sent":0,"rtp_received":0}, ...}}`；各字段语义见 `crates/rustpbx-testkit/src/lib.rs` 的 `Observed`/`CaseExpect`。
2. 逐对端写采集脚本（`scripts/interop/` 或 `scripts/run_interop_matrix.sh`，按可用二进制检测执行，缺失则输出 skipped 不伪造 passed）：
   - **SIPp**：用现有 `tests/sipp-bench/uas_register.xml`（Stable REGISTER）+ `alice_uas.xml`/`uac_invite.xml`/`g711u_5s.pcap`（RTP 250 包）跑一次真实注册+INVITE+BYE+RTP，统计 `rtp_sent/rtp_received`；跑通后写 `sipp-*.json` 片段。
   - **Asterisk/FreeSWITCH/Kamailio/OpenSIPS/baresip**：优先用 Docker Compose 起对端容器 + 与 rustpbx 同一网络；脚本只做「配置对端 ↔ 向 rustpbx 发 REGISTER/INVITE 或让 rustpbx 向对端发起」→ 抓 SIPp/对端日志/pcap 判定 `register_success`/`invite_bye`/RTP；每个对端一个适配器脚本并把结果写成 manifest。
   - 汇总 `target/interop/observations.json`（可合并多对端），运行：
     ```bash
     cargo run -p rustpbx-testkit --bin rustpbx-testkit -- gate --manifest target/interop/observations.json --json
     ```
3. CI 策略：外部对端依赖 Docker 镜像较大，先加手动触发 job（self-hosted 或 `workflow_dispatch`）跑 SIPp 矩阵并把 `observations.json` 作为 artifact；稳定后按需升级 stable case。maturity 变更必须由实测观测驱动（更新 `default_cases` + 文档 + 记录日期/版本）。
4. 文档：把每个对端的版本、配置、已知差异（编解码/认证/传输）写入 `docs/interop-matrix_zh.md`（新建或并入测试文档），并在计划表把「外部互通场景」从 `[待做]` 改为有证据的 `[已接入]`。

**验收**：至少 SIPp 两个 stable case 由真实执行产出 manifest 并通过 `gate`（无 `--allow-unverified`）；其他对端有脚本与一次可复现记录；缺失二进制时明确 skipped，不伪造通过。

---

## 8. RFC 7501/7502 真实压测基线标定

> **状态（2026-12-28）：已完成标定**。新增 `scripts/run_perf_sipp.py/.sh`（每轮 SIPp UAC `-m`
> 真实呼叫，采集 UAC CSV → `scripts/bench_to_perf_samples.py` 转 JSONL → `perf_baseline.py`
> 门禁）与 `scripts/bench_to_perf_samples.py`。实测（Linux 容器，4 vCPU / 9961 MB，release
> 二进制，3 轮 × 100 呼叫 @ 50 cps，5s 保持，`media_proxy=all`，PCMU 回放）：
> 每轮 100/100 接通（answer_rate 1.0），实测 CPS 50.53/50.53/50.48，setup p50 13/9/9 ms、
> p99 597/71/41 ms，duration p50 7.519/7.514/7.515 s；结果与阈值写入
> `regression/scripts/perf_baseline.json` 的 `calibration`（`min_cps=50`、`min_answer_rate=0.95`、
> `max_p50_setup_ms=500`、`max_p99_setup_ms=1500`、duration 610/660 s），实测报告
> `E:\rustpbx-build\perf-work\run2\report.json`（passed=true，44.14s）。剩余：更大规模/更长时间
> 与转码/录音场景的独立基线需在专用压测机标定。

**现状**：`scripts/perf_baseline.py` 与默认阈值已就绪（`regression/scripts/perf_baseline.json`，当前为保守参考阈值），缺少真实压测样本与标定记录。

**做法**：
1. 压测准备：按 `scripts/run_bench_report.sh`（需 `sipbot`、MySQL `127.0.0.1:13306`、`tests/bench/config_bench.toml`）或 SIPp 压测模式在独立 Linux 测试机跑；明确记录 CPU/内存/内核/编译版本（release commit）、媒体模式（RTP 中继/转码）、编码、呼叫时长、并发/CPS。
2. 产出呼叫级 JSONL：每通一行 `{"start_ms":<epoch ms>,"answered_ms":<epoch ms 或 null>,"ended_ms":<epoch ms>}`（可从 bench/压测日志生成；建议加转换脚本 `scripts/bench_to_perf_samples.py` 并对齐 RFC 7501 统计窗口口径）。
3. 运行并分析：
   ```bash
   python3 scripts/perf_baseline.py --input samples.jsonl --baseline regression/scripts/perf_baseline.json --json
   ```
   至少跑 3 轮取稳定值；按场景（中继/转码/录音）分别定阈值，写入 baseline JSON 字段（`min_cps`、`min_answer_rate`、`max_p50_setup_ms`、`max_p99_setup_ms`、`max_p50_duration_secs`、`max_p99_duration_secs`），并在 `tests/bench/bench.md` 记录原始数据、机器规格、脚本与日期。
4. 接入回归：把基线门禁作为性能 job（手动/夜间）运行；不要把未标定的默认值写成“生产 SLO”。

**验收**：真实样本 JSONL 由脚本转换生成；基线阈值由实测数据支持并附记录；`perf_baseline.py` 对样本退出 0，人为构造回归样本退出 1。

---

## 9. IMS / Microsoft Teams Direct Routing / XCAP（P3，按业务触发）

**先读**：`docs/long-tail-protocols_zh.md`（已核对现状、边界、触发条件）。

- **XCAP**：新增 `src/xcap/` HTTP 模块 + 存储（模型表或对象存储），路由挂载在 `create_router`（鉴权复用 Console/Trunk/租户）；按业务只实现所需 XSD 子集（`resource-lists`、`rules` 等）；实现 `GET/PUT/DELETE /xcap/{auid}/users/{xui}/{doc}`，XML 校验与 ETag 条件更新；测试用样例 XML 与越权拒绝。触发：真实 IMS/运营商或客户端要求修改补充业务配置。
- **Teams Direct Routing**：优先做 trunk 模板 + 参数/互操作测试，不新增协议栈：TLS 传输（证书 SAN/SNI 兼容、443）、`OPTIONS` 保活/健康探测、Teams 要求的 SRTP/SDES 回落策略（现有 `tests/proxy_flow/test_sdes_interop_e2e.rs`）、`X-Microsoft-*`/`PAI` 头透传、503/SRTP 协商失败处理；新增 `docs/tele-...` 互操作说明与真实 Teams 测试租户验收。触发：确需 Teams 直连。
- **IMS transfer/conference/queue**：在现有 `transfer`/`ConferenceServer`/队列基础上按 3GPP/MMTel 业务触发补语义：Digest 私有标识与 `P-Access-Network-Info`/ICSI 等头、SDP/Contact 地址族选择（复用 network profile）、应用服务器触发的 REFER/会话转移、集中式会议桥衔接；每项拆成独立 e2e（SIPp 模拟 AS + 真实配置）并补对应 `rustpbx-testkit` 场景。触发：对端按规范要求特定业务或增强语义。

**验收**：每项在触发后单独实现、有对应单测/e2e 与文档，状态按证据更新；未触发时保持 `[待做]`，不写占位代码。

---

## 10. SIPREC 实时对接外部 SRS

> **状态（2026-12-27）：本机会话层与 SIPp UAS mock 已完成；通话生命周期/媒体中继与真实 SRS 未做**。
> `SiprecConfig` 增加 `timeout_secs`（默认 5）；`src/call/siprec.rs` 新增 `SiprecSession` /
> `start_siprec_session`：向 `recording_server`（UDP，IP 字面量或 DNS 域名）发 RFC 7866
> `multipart/mixed` INVITE（SDP offer + RFC 7865 metadata XML），等待 2xx（ACK 由对话框层处理）
> 并保存应答 SDP，`stop()` 发 BYE；非 UDP/sips、SRS 拒绝（非 2xx）、超时、配置错误均返回 `Err`
> 而不 panic。测试：`call::siprec::tests` 11 passed / 1 ignored——进程内 rsipstack Mock SRS
> 覆盖 INVITE/200/ACK/BYE + multipart 内容断言、486 拒绝、1s 超时；ignored 用例
> `siprec_session_against_external_sipp_uas` 由 `scripts/siprec_sipp_mock.sh`（实现
> `scripts/siprec_sipp_mock.py`，渲染 `tests/sipp-bench/siprec_srs_uas.xml` 并以 Docker
> `docker.1ms.run/sipp/sipp:3.8.0` 启动 SIPp UAS，测试通过后校验 SIPp 消息日志中的
> `multipart/mixed`/`application/rs-metadata+xml`/`recording` 命名空间/ACK/BYE，6 项断言全 PASS，
> 报告 `target/siprec-sipp-mock/report.json`）。仍未做：在通话接通/挂断钩子中挂载 `SiprecSession`
> 生命周期（`CallSessionHook`）、把双方 RTP 复制/混音到 SRS 腿（媒体 tap）、真实 `ossrs/srs`
> 收到元数据与 RTP 产出录制文件的端到端验证（需外部 SRS 环境）。

**现状**：`src/call/siprec.rs` 生成 RFC 7865 XML + RFC 7866 multipart 元数据，`GET /call-records/{id}/siprec-metadata` 可查；配置见 `config.toml.example` `[proxy.siprec]`。会话层已实现（见上），缺通话生命周期挂载与 RTP 中继、真实 SRS 验证。

**做法**：
1. 在 `[proxy.siprec]` 增加 `srs_uri`/`enabled`/`timeout_secs`（若尚未有），实现 `SiprecSession`：通话接通（或 re-INVITE 更新）后由服务端向 SRS 发 INVITE（带 `multipart/mixed` 的 SDP + metadata XML），处理 200/ACK/BYE/超时报错；录音会话失败不影响主通话（仅记录告警/指标）。
2. 媒体：两种实现择一——复用媒体引擎把双方 RTP 复制/混音到 SRS 腿（推荐，已有录音 tap/混音设施，见 `docs/config/06-media-recording_zh.md` 的媒体 tap 描述）；或使用 SRS 的 `fork`/relay 能力由代理转发 SDP 连接信息（仅当 SRS 支持且主叫/被叫媒体经中继）。
3. 生命周期：通话挂断/转接/hold 时更新/终止 SIPREC 会话；元数据包含 participant、recording session id、时间戳；与 CDR/录音清单关联（避免重复上传，若同时启用本地录音）。
4. 测试：先用 SIPp UAS 模拟 SRS 验证 INVITE/200/BYE 与 multipart 格式（本机可写）；再用真实 SRS（`ossrs/srs` Docker，按 SRS SIPREC 文档配置）跑一通通话，确认 SRS 收到元数据与 RTP 并产出录制文件；记录命令到文档。

**验收**：真实 SRS 上录制文件与元数据生成；主通话不受 SIPREC 失败影响；e2e 脚本/文档归档。

---

## 11. STIR/SHAKEN 证书链校验与运营商互通

> **状态（2026-12-27）：证书链/x5u 验签与自签证书链单测已完成；运营商互通未做**。
> 直接依赖新增 `x509-parser 0.18.1`（`features=["verify"]`，本地缓存已有）。`StirShakenConfig`
> 新增 `trust_anchors`（PEM 文件/目录/内联 PEM/`file:` 引用）、`x5u_fetch`、`x5u_allow_hosts`、
> `x5u_timeout_secs`（5）、`x5u_cache_ttl_secs`（300）、`x5u_max_bytes`（65536），`validate()`
> 校验 x5u 开关/白名单/超时/大小/信任锚可加载；新增 `verify_identity_header_with_cert_chain`
> 与 `verify_identity_header` 的 x5u 路径：x5u/info URL 必须 HTTPS + 主机在白名单 + 无凭据 +
> 不跟随重定向 + 限制响应大小/超时（独立线程 blocking reqwest，避免 Tokio runtime 冲突）、
> 链缓存 TTL；证书链逐级验签到信任锚（叶证书时效/非 CA/DigitalSignature、CN 或 DNS/URI SAN
> 绑定 PASSporT `origid`、中间 CA 时效/CA/keyCertSign、锚证书 CA/keyCertSign），再用叶子证书
> P-256 公钥校验 PASSporT 签名；静态 `verify_keys` 保持优先且语义不变。测试：rcgen 生成
> 自签根+中间+叶子链，`call::stir_shaken::tests` 16 passed（新增 8 项：有效链通过（含目录与
> `file:` 信任锚）、叶证书过期拒绝、未信任根拒绝、origid 未绑定拒绝、有效链下篡改 payload
> 拒绝、x5u 白名单/关闭拒绝、x5u 不可达失败安全不 panic、x5u/信任锚配置校验）。边界：未解析
> SHAKEN TNAuthList 扩展（绑定采用 CN 或 DNS/URI SAN 等于 `origid`）、未做 CRL/OCSP 吊销、
> `apply_inbound_stir_shaken` 仍在会话构造时同步调用（配置启用 x5u 时首次拉取会阻塞当前线程
> 至多 `x5u_timeout_secs`），真实运营商证书与互通端到端未联调。
>
> **状态（2026-12-30）**：本轮补齐 TNAuthList 与 CRL 吊销校验。`StirShakenConfig` 新增
> `require_tnauthlist`、`revocation_check`（`"off"`/`"crl"`）、`crl_allow_hosts`、
> `crl_timeout_secs`/`crl_cache_ttl_secs`/`crl_max_bytes`（配置校验覆盖非法模式、空白名单、
> 缺信任锚与 0 值）。`certificate_tnauthlist` 解析 RFC 8226 `id-pe-TNAuthList`
> （1.3.6.1.5.5.7.1.26，EXPLICIT DER `SEQUENCE OF TNEntry`：`spc [0]`、`range [1] {start,count}`、
> `one [2]`，容忍 implicit 编码，非法 DER/超限条目/非法号码字符拒绝）；叶证书带扩展时始终校验
> PASSporT `orig.tn` 覆盖（`one`/`range` 命中，仅 SPC 列表时要求 SPC 等于 `origid`），
> `require_tnauthlist = true` 时缺失扩展或走静态 `verify_keys` 一律拒绝。
> `revocation_check = "crl"` 时对叶证书与各级中间证书按 CRL Distribution Points（仅 http/https、
> 主机在 `crl_allow_hosts`、无凭据、限制超时与大小、TTL 缓存）拉取 CRL，校验 CRL 签发者与
> 证书签发者一致、CRL 签名、`thisUpdate`/`nextUpdate` 时效与序列号未吊销；缺 CDP/不可达/
> 过期/被吊销一律失败关闭。复用既有 `x509-parser 0.18.1`（无新增 crate）。
> 测试：`call::stir_shaken::tests` **22 passed**（新增 6 项：one/range/spc 授权与越界拒绝、
> `require_tnauthlist` 与畸形扩展拒绝、有效链 CRL 通过、吊销证书拒绝、过期 CRL/未授权主机/
> 缺失 CDP 拒绝、吊销配置校验）；静态纪律（`unsafe=7 / unwrap=12379 / expect=4457`）、
> sleep 与未使用 crate 门禁通过。边界：本轮未实现 OCSP（下一轮已补齐，见下），
> 真实运营商证书与生产 CRL/OCSP 响应器未联调。
>
> **状态（2026-12-30 第二轮）**：补齐 OCSP 与计费独立挂载。`StirShakenConfig` 新增
> `revocation_check = "ocsp"` 与 `ocsp_allow_hosts`/`ocsp_timeout_secs`/`ocsp_cache_ttl_secs`/
> `ocsp_max_bytes`（配置校验覆盖非法模式、空白名单、缺信任锚与 0 值）；从证书 AIA
> （`id-ad-ocsp` 1.3.6.1.5.5.7.48.1）取 responder URI，POST `application/ocsp-request`
> （http/https、主机白名单、无凭据、不跟随重定向、超时/大小限制、TTL 缓存），手写 DER 解析
> `OCSPResponse`/`BasicOCSPResponse`/`ResponseData`/`SingleResponse`（支持 SHA-1/SHA-256
> CertID），校验响应签名（issuer 直接签名，或由同一 issuer 签发且带 OCSPSigning EKU 的非 CA
> 委托证书）、responderID byName/byKey、CertID 签发者名称/公钥哈希与序列号、
> `producedAt`/`thisUpdate`/`nextUpdate` 时效；good 通过，revoked/unknown/过期/缺 nextUpdate/
> 无匹配条目/缺 AIA/未授权主机/篡改签名一律失败关闭。`call::stir_shaken::tests`
> **27 passed**（新增 5 项：有效链 OCSP 通过、委托 OCSPSigning 证书与无 EKU 拒绝、
> revoked/unknown/过期/缺 nextUpdate/未来 producedAt 拒绝、未授权主机/缺 AIA/篡改/无条目拒绝、
> OCSP/TNAuthList/PASSporT 截断与单字节变异不 panic）。`[billing]` 独立配置
> （`PbxBillingConfig`：`enabled`/`database_url` 回退 `[campaign].database_url`/`tenant_id`/
> webhook 覆盖）使 `PbxBillingHook` 在 `[campaign].enabled=false` 时也能挂载，
> `Config::validate_proxy_security_sections` 启动即校验；`callrecord::billing_hook::tests`
> **4 passed**（新增独立挂载/回退、校验与 TOML 解析 2 项）、
> `config::tests::tests::billing_and_ocsp_sections_parse_and_validate` 1 passed。静态纪律
> （`unsafe=7 / unwrap=12379 / expect=4457`）、sleep、断言质量与未使用 crate 门禁通过。
> 边界：真实运营商证书与生产 CRL/OCSP 响应器未联调（OpenSSL 生成的真实 OCSP 响应 DER
> 结构已核对与本解析器一致，但未做端到端网络联调）。
>
> **状态（2026-12-30 第三轮）**：补齐租户隔离负向测试、保留策略 worker 生命周期测试与
> 可观测性告警文档。`crates/rustpbx-campaign/src/routes.rs` 拆出
> `router_with_state(CampaignState)`（`lib.rs` 同步导出，无行为变化）以便测试共享内存库；
> 新增 `billing_admin_apis_isolate_tenants_and_ignore_spoofed_tenant` 验证 tenant 3 无法
> 读取/删除 tenant 2 的费率规则、配额、CDR、用量报表、调解导出（JSON/CSV）、outbox 与
> webhook 订阅/投递（404 或空集），查询串 `tenant_id` 伪造无效，请求体带 `tenant_id`
> 被 `JsonBody` 拒绝为 400；`cargo test --offline -p rustpbx-campaign --test billing`
> **11 passed / 0 failed**。`retention::tests` 新增
> `worker_sweeps_periodically_and_stops_on_cancel` 与
> `worker_is_noop_when_disabled_or_interval_zero`，覆盖周期清理、取消后停止与禁用/0 间隔不启动；
> `cargo test --offline --lib -- retention::tests` **6 passed / 0 failed**。
> `docs/observability_zh.md` 与 `docs/observability.md` 新增“告警规则示例与运行手册”
> （Prometheus 规则示例 + 处置顺序，仅文档，不含告警引擎实现；阈值与 Alertmanager
> 部署由部署方负责）。静态纪律（`unsafe=7 / unwrap=12379 / expect=4457`）、sleep、
> 断言质量与未使用 crate 门禁通过。

**现状**：`src/call/stir_shaken.rs` 已实现 ES256 PASSporT 签发与入站验签（`verify_keys`/`[proxy.stir_shaken]`），并新增 x5u 证书链拉取/信任锚校验（见上）；`Identity` 出站附加与 CDR `stir_*` 元数据已接入；缺真实运营商证书互通实测。

**做法**：
1. 配置扩展：`[proxy.stir_shaken]` 增加信任锚（PEM 文件/目录，`file:` 密钥引用可用）、`x5u_fetch` 开关、`x5u_allow_hosts`、缓存 TTL；不信任任意外部 URL。
2. 证书链验证：解析 JWT `x5u`（HTTPS GET，限制大小/超时/重定向次数）或本地证书；验证签名链到信任锚（SAN/日期/用途/吊销策略按运营要求）、证书与 `iat`/`origid` 绑定；失败时按配置策略拒签/标记 CDR 而不崩溃。优先复用已有依赖（`rustls`/`webpki`/`x509-parser` 先检查 `Cargo.lock` 是否已缓存；离线环境不得随意新增无法获取的 crate，若需新增须先确认依赖可用并评审）。
3. 测试：内置/生成测试证书链（自签根+中间+叶子，fixtures）覆盖：有效链通过、过期/未信任/主机不匹配/篡改 payload 拒绝、x5u 不可达失败安全；配置 `verify_keys` 静态密钥路径保持兼容（注意本仓库未上线原则，无需兼容旧部署数据但保留现有配置字段语义）。
4. 运营商互通：接入实际运营商的 `Identity` 头做端到端呼叫；记录国内外运营要求差异（A/B/C attestation、证书签发方）、抓包与结果。

**验收**：证书链校验单测全通过（含负例）；真实互通至少一次记录；文档更新 `docs/open-source-integration-plan_zh.md` G-14/§8.14。

---

## 12. 真实浏览器经 coturn 的 NAT 穿透端到端

**现状**：软电话（`static/phone.html`）、`/api/config/phone`、`/iceservers` 与 `mint_ice_servers` 已实现；部署说明见 `docs/webrtc-coturn-deployment_zh.md`。缺真实浏览器 + coturn 的 relay 验证。

**做法**：
1. 启动 coturn（按现有文档，Docker 或本机安装）：配置 `realm`、`listening-port=3478`、`tls-listening-port=443`（配证书）、`fingerprint`、`lt-cred-mech` + 共享密钥（与 rustpbx TURN REST 凭据一致）、`external-ip`、端口范围；确保防火墙放行。
2. 配置 rustpbx `[ice_servers]`/`[proxy]` 的 TURN REST 参数与 `https_addr`/WS。
3. 浏览器测试（Chrome/Chromium；本地/远程各一次）：
   - 打开控制台软电话页（或 Playwright 脚本驱动），注册分机（WSS），拨打通话；
   - 在浏览器 `chrome://webrtc-internals` 或页面日志确认选中 `relay` candidate、SRTP 音频双向、挂断正常；
   - 记录 coturn 日志中的 allocation/relay 证据与抓包；用 Playwright 脚本（若引入）或手工步骤写入验收文档。
4. 失败排查优先检查：证书 TLS、TURN 凭据时间戳算法、`external-ip`、UDP 端口范围、SIP WS 路径/代理头。

**验收**：至少一次从 NAT 后浏览器经 coturn relay 成功双向通话（含 TURN over TLS 443 若目标包含该能力）；证据与配置入库文档。

---

## 13. 按数据类型配置保留策略

> **状态（2026-12-27）：本机已完成**。`src/config/core.rs` 新增 `RetentionConfig`
> （`[retention]`：`cdr_days`/`recording_days`/`transcript_days`/`summary_days`/
> `voicemail_days`/`sweep_interval_secs`，默认 3600；预检 `validate_start`/`validate_reload`
> 拦截“有天数但间隔为 0”，负数解析报错），`src/compliance.rs` 新增
> `purge_expired_call_records_with_default`（合规策略优先、默认天数仅覆盖无策略租户、法律保留
> 豁免），`src/retention.rs` 提供 `sweep_retention`/`spawn_retention_worker`（按文件名定义
> 类型、按 mtime 删除、跳过 `.upload_failed.*` 待上传文件、法律保留租户 CDR 引用的本地文件
> 受保护），`src/app.rs` 挂载 worker；`config.toml.example` 与
> `docs/config/07-addons-admin-storage*.md` 已加示例与说明。单测：
> `retention::tests::{config_parses_validates_and_defaults_interval,
> classifies_artifacts_by_name, sweep_deletes_expired_files_by_type_and_skips_pending_uploads,
> cdr_retention_prefers_policy_then_default_and_protects_legal_hold_files}`。S3/HTTP 对象存储
> 与 campaign 表的清理仍由各自既有机制（campaign 留存清理/上传保留策略）负责。

**现状**：CDR 保留 + 法律保留（G-06）、录音 `keep_local_days`（`[recording]`）与 campaign 活动留存/清理已有；缺录音/转写/摘要等**统一按类型**的策略。

**做法**：
1. 配置：新增 `[retention]`（或在现有各节扩展统一规则），例如：
   ```toml
   [retention]
   cdr_days = 365
   recording_days = 90
   transcript_days = 30
   summary_days = 30
   voicemail_days = 180
   sweep_interval_secs = 3600
   ```
   明确 legal hold/合规保留优先级高于普通策略（沿用 `src/compliance.rs` 的 hold 判定）。
2. 实现统一清理 worker（可复用现有 `CallRecordManager`/campaign purge 定时任务），按类型分别删除：CDR 文件/行、录音对象（本地/S3/HTTP）、转写/摘要表；删除需幂等、分批限流、记录指标与审计。
3. 测试：临时 SQLite/目录造多类型带时间戳数据，验证按天删除、legal hold 豁免、非法配置校验（负值/缺失）；更新 `config.toml.example` 与配置文档。

**验收**：单测覆盖（含不服刑/保留优先级）、启动时校验配置；文档明确默认值。

---

## 14. edge SDP 改写

> **状态（2026-12-27）：已完成**。新增 `crates/rustpbx-edge/src/sdp.rs`：
> `SdpRewrite::from_config` 解析 `[sdp_rewrite]`（`enabled` 默认 false、
> `external_ip`、可选线性 `port_map { internal_start, internal_end, external_start }`、
> `rewrite_candidates` 默认 true）；只改写 `o=`/`c=` 地址、`m=` 端口、`a=rtcp:` 端口/地址、
> `a=candidate:` 地址/端口（mDNS/主机名候选与非映射端口原样保留），其余行（编解码、
> `a=crypto:` 密钥、`a=fingerprint:`、未知 attribute）逐字节保留；`Content-Length` 重算，
> 校验声明长度与 body 一致；`0.0.0.0`/`::`（hold）地址不改写；地址族不匹配/非法 SDP
> 返回错误，由 `proxy.rs::forward_payload` **fail-open** 透传原报文并计数
> （`edge_sdp_rewrite_failed_total`，成功计数 `edge_sdp_rewritten_total`），关闭时行为与
> 既有透明代理完全一致。配置样例 `config/edge.toml` 增加注释 `[sdp_rewrite]` 段，边界文档
> 注明仍不是 SBC/不是 SDP answer 引擎。测试 `cargo test --offline -p rustpbx-edge`：
> **33 passed / 0 failed**（原 23 项 + 新增 10 项：PCMU 明文 RTP 往返、WebRTC ICE/SRTP
> 往返且 crypto/fingerprint 未改、candidates 开关、无 SDP/noop、非法 SDP/长度不符报错、
> 地址族不匹配与 hold 保留、端口映射越界/范围外、配置校验、`forward_payload` 开关与指标）。
> **未做**：完整 SDP offer/answer、转码/ICE-TURN、`a=candidate` 的 `raddr/rport` 改写、
> 长连接容量评估（仍按计划以 Kamailio/OpenSIPS/rtpengine 对照）。

**现状**：`rustpbx-edge` 只做最小边界代理（限频/扫描/拓扑隐藏/RTP 中继/TLS 终止/`/healthz`/指标/WebRTC 反代），不改写 SDP；明确 non-goals 不做完整 SBC/转码/ICE-TURN。

**做法**：
1. 在 `crates/rustpbx-edge/src/` 新增 `sdp.rs`：仅解析/重写必要字段（`c=`/`o=`/`m=` 端口与地址、`a=candidate` 可选、`a=rtcp`），保留未知 attribute；先做**有配置开关、白名单场景**（如对外公布 `external_ip` 与 RTP 端口映射），不写通用 SDP 协议栈。
2. 集成到 `sip.rs` 的 INVITE/200 SDP 转发路径：改写后修正 `Content-Length`；对非法/不支持 SDP 默认透传并计数告警（fail-open，避免破坏既有透明代理）。
3. 测试：真实 SDP fixture（PCMU/Opus、WebRTC ICE/SRTP）往返改写断言；确保不触碰不透明 SRTP 媒体负载；边界文档注明仍不是 SBC；`cargo test -p rustpbx-edge`。
4. 若长连接容量/转码需求出现，按计划文档先评估 Kamailio/OpenSIPS/rtpengine 对照，不无限扩 edge。

**验收**：开关开启时 SDP 地址/端口按配置重写且单测通过；关闭时行为与现有一致；文档写清限制。

---

## 15. Console 实时通话列表与强制挂断

> **状态（2026-12-27 核对 + 租户标签收口）**：后端 `src/console/handlers/call_control.rs`
> （`GET /calls/active`、`GET /calls/active/{session_id}`、`POST /calls/active/{session_id}/commands`
> 含 `hangup`、`PUT/GET userdata`；`callcontrol:read` / `callcontrol:command` 权限；操作审计
> 事件 `call_command`/`call_userdata_update`（指令接收日志带操作者租户 `tenant_id`）；
> 跨租户统一 404），Console dashboard 模板 `templates/console/dashboard.html` 已展示活跃通话
> 并调用 commands 挂断。**实时通话租户标签已贯通**：`ActiveProxyCallEntry.tenant_id`
> （`None` = 平台/共享通话）在注册时从 `MatchedRoute.tenant_id`（路由匹配器取自
> `RouteRule.tenant_id`，DB 路由）或 `OutboundTrunkContext.tenant_id` 解析，覆盖 SipSession
> 注册（`register_handle_with_tenant`）、RWI originate（routed hints/trunk context）、
> REFER 转接（沿用原会话标签）；Console 列表/详情/指令/userdata 按 `operator_tenant_scope`
> 过滤——平台租户可见全部，其他租户仅可见 `tenant_id` 等于本租户的通话，跨租户与未打标通话
> 统一 404；集群转发（`ScopedConsoleCommandOp`/`ScopedUserdataOp`）携带 `tenant_id`，owner
> 节点 `cluster/dispatch_command`、`cluster/set_userdata`、`cluster/get_userdata` 校验后才执行，
> 列表/详情对 peer 结果同样按租户过滤。测试：`console::handlers::call_control::tests`
> 2 passed（`active_call_read_identifies_the_node_that_holds_the_call` +
> `active_call_tenant_isolation_scopes_list_show_command_and_userdata`：平台看全部/标签下发、
> 租户 2 只列本租户、跨租户与平台通话 404、跨租户指令 404/本租户指令 200、userdata 跨租户 404、
> 无权限 403），`call::cookie::tests` 1 passed，`proxy::active_call_registry::tests` 12 passed；
> `cargo check --offline --lib --bins` 与 `--features commerce` 通过。
> 边界：config-only 路由或无租户归属的通话仍为平台/共享（`tenant_id: None`），仅平台租户可见；
> 集群 owner 节点对非平台租户的拦截依赖转发方传入 `tenant_id`，终端集群端点本身不鉴权（沿用
> 既有内网可信边界）。

**现状**：AMI 具备 `GET /dialogs`、`GET /hangup/{id}`、`/cluster/list_calls` 等（`src/handler/ami.rs`），Console 侧（`src/console/`）缺面向运营台的实时通话页/接口封装。

**做法**：
1. 后端：在 `src/console/handlers/call_control.rs`（已有该文件，先读现状）或新建 handler，暴露 `GET /console/api/calls/active`（或按现有 API 前缀规范）聚合：本地 dialogs + 若配置集群则查询各节点 AMI/会话注册表归属；提供 `POST /console/api/calls/{id}/hangup` 调用既有挂断逻辑（本地或跨节点转发），记录操作审计（操作者、租户、call_id、结果）。
2. 鉴权/租户边界：按 Console 现有 RBAC/租户中间件放行并限制可操作会话范围（至少要求管理员/对应权限）；避免直接暴露 AMI allowlist 给浏览器。
3. 前端：在 Console 模板/静态页加实时通话表（轮询或 SSE，复用现有页面风格与 i18n），显示主被叫、时长、节点/归属、挂断按钮；仅在有权限时显示。
4. 测试：router 级测试覆盖未登录 401、无权限 403、跨租户/不可见会话拒绝、挂断调用与审计记录（参考现有 console handler 测试）。

**验收**：页面可看到真实通话并强制挂断成功；跨租户拒绝与审计断言通过。

---

## 16. 主程序既有 Console 业务表租户化

> **状态：主体 2026-12-26 已完成；剩余项 2026-12-27 收口（本机）**。7 张 console 业务表已带
> `tenant_id` 且查询/写入/返回按租户；本轮补齐：
> ① `crates/rustpbx-models/src/tenant_unique_indexes.rs` 迁移——6 个唯一约束改为租户内复合唯一
> `(tenant_id, email)`、`(tenant_id, username)`、`(tenant_id, extension)`、`(tenant_id, name)`
> （routes）、`(tenant_id, name)`（departments）、`(tenant_id, call_id)`；`user.rs` 基础迁移
> 移除内联 UNIQUE（SQLite 新库直接是复合唯一），PostgreSQL 额外 DROP 旧 `*_email_key`/
> `*_username_key` 约束；
> ② `src/callrecord/database.rs` 的 `ON CONFLICT` 目标改为 `[TenantId, CallId]`
> （`persist_owned_episodes` / `upsert_call_record_models`），`create_call_record_table` 同步建
> `(tenant_id, call_id)` 复合唯一索引；
> ③ `src/console/handlers/setting.rs` 用户创建/更新的 email/username 查重改为按登录主体租户过滤
> （跨租户可复用同一 email/username，同租户重复仍 400）；
> ④ `src/console/auth.rs` 自服务认证流全部改为业务写与 `audit_in_tx` 同事务：注册 `auth.register`、
> 联邦开户 `auth.federated_provision`、忘记密码 `auth.password_reset_request`、改密
> `auth.password_change`、登录 `auth.login`、MFA 启用/禁用 `auth.mfa_enable`/`auth.mfa_disable`
> （重置 token 等凭据不写入审计详情）。
> 测试：`rustpbx-models` 27 passed + 集成 1 passed + 1 ignored（含新迁移测试
> `composite_unique_indexes_allow_same_key_per_tenant`：跨租户同 email/username 成功、同租户重复失败）；
> 主 crate `console::` 197 passed / 2 ignored（1 项既有并行共享 `config/trunks/trunks.generated.toml`
> 竞态失败、单测重跑通过）；`console::tenant::tests` 3 passed（`console_api_isolates_tenant_rows_and_audits_mutations`
> 新增跨租户同 email/username 允许 + 同租户重复 400 断言、`self_service_auth_flows_write_audit_rows`
> 断言注册/重置/改密/登录审计行且详情无 token、`audit_failure_rolls_back_business_write`）；
> `callrecord::` 163 passed / 5 ignored。仍保留的边界：平台配置文件（TOML）写入文件系统无数据库
> 事务（由中间件兜底审计）；进程全局注册表（实时通话/metrics/通知发布）按平台租户限制或按租户过滤，
> 未做进程级分片；`src/console/auth.rs` 登录/注册路径仍在中间件豁免名单（已由上述同事务审计覆盖）。

**现状（原指南）**：campaign 控制面与 `/api/control/*` 已租户化；Console 既有业务表（按 siphon 对照清单）尚未逐表做行级租户隔离与写审计，属于较大范围改造。

**做法**：
1. 盘点清单：列出 `crates/rustpbx-models` 中 Console 业务实体（用户/分机/中继/路由/队列/CDR/录音/配置等），逐表标记归属：租户自有 / 平台共享 / 只读。
2. 迁移：为需要隔离的表加 `tenant_id`（NOT NULL，按显式规则回填；本仓库未上线，不做复杂历史兼容，但生产已有部署时按运维计划迁移）；建立复合索引 `(tenant_id, id)`；更新实体模型。
3. 查询/写入：在 Console handler 统一从登录会话取 tenant_id（禁止前端传参覆盖），读路径强制 `WHERE tenant_id = ?`，写路径显式赋值并审计；平台管理员按明确规则跨租户只读/管理。先做核心表（分机/中继/路由/CDR/录音），再覆盖配置/审计等。
4. 测试：每表至少「租户 A 读不到 B 的数据、A 无法改 B、列表只含本租户」集成测试；平台角色用例；CI 跑 Console 相关测试。

**验收**：清单内表全部有租户列与强制过滤，跨租户拒绝测试覆盖；计划表 siphon 行更新为 `[已接入]`。

---

## 17. 内置云 KMS SDK

> **状态：已完成（2026-12-27，本机）**。`src/config/secrets.rs` 新增 `vault:<mount>/<path>#<field>`
> （Vault KV v2 `data.data` / 扁平 `data`）与 `kms:<reference>`（通用 HTTP 解密适配器，不链接云 SDK）
> 两种远程引用，统一 `SecretProvider` trait（`VaultKvProvider` / `HttpKmsProvider`）与
> `SecretResolver`（单次加载内按原始引用去重缓存，重载重新拉取）。环境变量：
> `VAULT_ADDR`/`VAULT_TOKEN`（或 `RUSTPBX_VAULT_*`）+ `VAULT_TIMEOUT_MS`；
> `RUSTPBX_KMS_ENDPOINT` + 可选 `RUSTPBX_KMS_TOKEN`/`RUSTPBX_KMS_TIMEOUT_MS`。
> KMS wire contract：`POST {"op":"decrypt","ref":"..."}` → `200 {"value":"<plain>"}`；
> 错误只报提供者/HTTP 状态码/通用原因，不含 token/明文；远程调用在独立线程执行（Tokio 内安全）。
> 单测 5 项（本地 HTTP mock，零新增 crate）：
> `cargo test --offline --lib config::secrets::tests` → 9 passed（含既有 4 项）；
> 静态纪律门禁通过（unsafe=7, unwrap=13280, expect=5096）。文档已更新
> `docs/production-secrets-and-rotation_zh.md`。**Vault dev 实跑（2026-12-27，本机 Docker）**：
> 新增 `#[ignore]` 测试 `config::secrets::tests::real_vault_dev_resolves_secret_through_config`
> 与 `scripts/run_vault_dev_integration.sh`（`hashicorp/vault:1.18` / Vault v1.18.5
> `vault server -dev`，`docker exec … vault kv put secret/rustpbx` 写入 KV v2）：
> `resolve_secret` / `resolve_config_secrets` 经真实 Vault HTTP API 解析成功、缺字段报
> `secret field 'missing_field' not found`、错误 token 返回 HTTP 403 且不泄露 token；
> 脚本 EXIT=0，`config::secrets::tests` 9 passed / 1 ignored（新增 1 项 ignored）。
> 真实云 KMS 适配器/凭据仍需部署方提供（见文档 §4.2/§7）。

**现状（完成前）**：`src/config/secrets.rs` 已支持 `env:VAR` / `file:/path` / `literal:`，生产推荐外部 KMS/Vault agent 落盘或注入 env；内置云 KMS SDK 未实现（见 `docs/production-secrets-and-rotation_zh.md`）。

**做法**：
1. 先评审目标云/KMS 与离线依赖可用性（新增 crate 必须确认能获取并评审；若不可，保留外部 agent 方案并明确文档）。
2. 抽象：在 `secrets.rs` 增加 `SecretProvider`/异步解析接口（现有 `resolve_config_secrets_with` 设计已支持注入），增加 `kms:` / `vault:` 前缀引用；启动时按配置创建 provider（如 AWS KMS/GCP KMS/Azure Key Vault/HTTP Vault），解析结果只在内存使用，不写日志。
3. 实现与测试：用 HTTP mock/local fake KMS server 做单测（成功解密、超时/失败 fail fast、错误信息不含明文密钥、缓存与轮换）；真实云测试可选/需环境 `#[ignore]`。
4. 文档更新轮换与启动顺序说明；保持 `env:`/`file:` 为无额外依赖路径。

**验收**：至少一个 provider 有 mock 单测与配置样例；不泄露密钥断言；离线构建通过。

---

## 18. 静态纪律收敛与测试卫生

> **状态：第一、二轮已完成（2026-12-27，本机）**。首轮 10 个 workspace crate 的 unwrap/expect
> 归零（`rustpbx-billing` / `rustpbx-record-common` / `rustpbx-testkit` / `rustpbx-storage` /
> `rustpbx-telemetry` / `rustpbx-http-util` / `rustpbx-edge` / `rustpbx-models` /
> `rustpbx-tenant` / `rustpbx-crypto`），测试代码统一用模块内 `Must` helper，非测试代码改
> `match` / `let-else` / 返回错误；`src/call/runtime/session_registry.rs` 自身 16 处归零，
> 2 处 200ms 固定 sleep 改轮询并移出 `TEST_SLEEP_BASELINE`。第二轮把根 crate `src/call/app/`
> 下 5 个测试文件（`ivr_test.rs` 41、`queue_test.rs` 287、`queue_recovery_test.rs` 66、
> `ivr/executor_test.rs` 198、`app_test.rs` 15）共 339 unwrap / 268 expect 全部改用 `Must`；
> `ivr_test.rs`（16 处）与 `queue_test.rs`（27 处）的固定 sleep 全部改为事件/轮询等待并移出
> `TEST_SLEEP_BASELINE`——`MockCallStack` 新增 `assert_no_cmd_for`（10ms 轮询的静默窗口断言）、
> `drain_cmds_for`、`drain_cmds_until`（谓词等待命令），`expect_and_play` 等模拟播放任务把
> `AudioComplete` 入队后再返回（FIFO 保证后续 dtmf/timeout 排在其后）。
> `static_discipline_baseline.json` 当前为 `unsafe=7, unwrap=12405, expect=4463`（根 crate
> `unwrap 5908→5569`、`expect 2203→1935`）。根 crate 其余文件仍有基线内 unwrap/expect，
> sleep 基线清单缩减 2 项，按下一轮继续递减；未使用 `--write-baseline` 放松。
> 验证：`cargo test --offline -p rustpbx-{billing,record-common,testkit,storage,telemetry,http-util,edge,models,tenant,crypto}`
> 全通过（edge 33、models 27+1、crypto 35、tenant 7+1 ignored、testkit 5+2 等）；
> `cargo test --offline --lib call::runtime::session_registry::tests` 13 passed；
> `cargo test --offline --lib call::app::` 421 passed / 0 failed；
> `python scripts/check_static_discipline.py` OK、`bash scripts/check_test_sleeps.sh` OK、
> `python regression/scripts/check_assertion_quality.py` OK。
>
> **第三轮（2026-12-30，本机）**：把测试代码里的 `.unwrap()` / 单字面量 `.expect("...")`
> 全面收敛到各测试模块内的 `Must` helper（`Option`/`Result` 两个 impl，失败时 panic
> `unexpected None` / `unexpected error: {error:?}`），覆盖根 crate 约 200 个测试模块与
> 3 个 workspace crate 的全部测试文件（含 `#[cfg(test)] mod` 内联块、`tests/*.rs` 集成测试、
> 以及 `#[cfg(test)] mod e2e;` 这类外部测试模块文件）。`static_discipline_baseline.json`
> 由 `unsafe=7, unwrap=12379, expect=4459` 下调为 `unsafe=7, unwrap=340, expect=156`
> （−12039 / −4303）：根 crate `unwrap 5556→168 / expect 1933→63`、`rustpbx-campaign`
> `140/25→0/14`、`rustpbx-media` `1048/446→2/12`、`rustpbx-sipflow` `79/122→2/4`；
> 剩余全部是生产代码（锁 `.lock().expect(...)`、`RwLock::read().unwrap()`、不变量断言等），
> 测试代码已无新增 unwrap/expect。顺带修复 `consult_media_preserves_peers_across_bridge_and_explicit_mixer`
> 的固定 600ms 观察窗口导致的偶发失败（改为循环音源 + 事件驱动等待：非自身目的地等到收到可听帧
> 即止、自身目的地以“其余目的地均已收到”为窗口终点，上限 5s；单独连跑 12/12 通过），并把
> `test_http_token_auth_cache_ttl_expiry` 的 100ms TTL + 150ms sleep 改为 10ms TTL + 30ms sleep，
> `src/proxy/tests/test_auth.rs` 移出 `TEST_SLEEP_BASELINE`。修复 `crates/rustpbx-media/tests/rtp_transport_tests.rs`
> 的 paced 转码时长用例在 Windows 粗定时器下被拉长导致的 4 个假失败（`transcode_voiced_duration`
> 的逐帧 `sleep(20ms)` 改为 `sleep_until` 绝对时间轴，与既有 `media_bridge.rs` 测试修法一致），
> 该测试文件 **60 passed / 0 failed**。验证：根 crate 默认 feature 全量 lib 单测
> **2939 passed / 0 failed / 28 ignored**；workspace crate：
> `rustpbx-campaign` lib 49 + billing 11 + campaign 13 + mcp 2 + scripts_flows 12 + tenant_security 5（1 ignored），
> `rustpbx-media` lib 477（9 ignored）+ 集成测试 5/1/4/40/1/1/60 全通过，
> `rustpbx-sipflow` lib 82 全通过；四个门禁（静态纪律、sleep、断言质量、未使用 crate）全部通过。
> 已知偶发：`rustpbx-media` 的 `audio_source::tests::test_audio_download_retries_transport_failure_on_fresh_connection`
> 在并发全量运行时偶发本地 mock 服务器连接失败（单独/复跑通过，未改动该用例）。
>
> **第四轮（2026-12-30，本机）**：消除 `rustpbx-media` 剩余偶发与过期文档状态。①
> `audio_source.rs` 的三个本地 mock HTTP 服务器（`serve_stale_keepalive_then_fresh` /
> `serve_partial_body_then_fresh` / `serve_silent_then_fresh`）原先串行等待 pooled 连接后
> 仅用 1s accept 窗口，高并发负载下 fresh 重试可能错过窗口导致偶发 `error sending request`；
> 现改为 pooled 连接由独立线程处理、主线程并发 accept fresh 连接，窗口放宽到 10s，silent 用例用
> channel 保持 pooled 静默直至 fresh 完成。② `leg::tests::leg_create_and_close_rtp` 原先靠
> 600ms/80ms/40ms/2100ms 固定 sleep 等 PCM 窗发布与 live 窗过期，现改为 `wait_for` 轮询真实状态
> （`quality_report().pcm_egress` / `volume_summary`），采样间隔调为 20ms 以可观测首个 live bucket，
> 日志间隔仍 500ms。验证：`cargo test --offline -p rustpbx-media --lib` **477 passed / 0 failed /
> 9 ignored**（连续两次）；两个原偶发用例单独连跑各 **5/5 通过**。③ 同步修正计划文档中已过时的
> `[待做]` 标记（`docs/open-source-integration-plan_zh.md`：coturn 部署文档、console 业务表租户化
> G-01/G-02 主体收口、五种拨号模式、录音合规后处理、签名 webhook 回调重试/DLQ、场景门禁、运营看板、
> barge-in/handoff、ICE/TURN 发现与凭据、FreeSBC SDP 改写、录音列表/播放/投递、RTP 质量遥测、
> 静态纪律基线 340/156；`docs/campaign-ai-outbound-plan_zh.md`：P0 SIPp 互通/性能基线实测、
> P2 `compile_runtime` 运行后端、P3 Console SIP ladder/pcap 集成）。

**现状（完成前）**：`scripts/check_static_discipline.py` 基线 `unsafe=7, unwrap=13280, expect=5096`，13 个 workspace crate 已 `#![forbid(unsafe_code)]`；`check_test_sleeps.sh` 有基线清单；`check_assertion_quality.py` 已有基线。目标是把基线**递减**，不是靠刷新基线放行。

**做法**：
1. 禁止再 `--write-baseline` 放松；每次只能降低数值或解释必要新增（如新测试用 helper 避免增加 expect/unwrap，参考 `redis_session_registry` 测试的 `TestExpect`）。
2. 新 crate 必须先加 `#![forbid(unsafe_code)]`；对根 crate 按模块收敛：从高危文件（`unsafe` 7 处先逐条替换/封装安全接口）开始；`unwrap/expect` 优先改 `?`/`anyhow`/显式 match，测试用 helper。
3. 阶段性把 `clippy::unwrap_used`/`expect_used` 在指定模块/新代码启用（需先确认 CI 工具链与 clippy 可用），或继续用脚本按模块统计并逐步降低基线。
4. 测试 sleep：将 `TEST_SLEEP_BASELINE` 清单里的固定 sleep 逐文件改为 `wait_until`/通道事件；每迁移一个文件从基线删除；不要新增文件到基线。
5. 依赖/断言质量：`check_unused_crates.py` 保持 0 失败；`check_assertion_quality.py` 新增测试不得引入违规模式。

**验收**：基线数值单调下降；`bash scripts/check_test_sleeps.sh`、`python3 scripts/check_static_discipline.py`、`python3 regression/scripts/check_assertion_quality.py` 均通过且有 diff。

---

## 19. edge 7×24 长稳与容量测试

> **状态（2026-12-28）：有界 soak 门禁脚本已就绪，72h/168h 长稳未执行**。新增
> `scripts/soak_sipp.py/.sh`：启动真实 `rustpbx` + alice mixed UAS，分批发起呼叫（默认
> `--duration-secs 900 --batch-total 100 --cps 20`），每 `--sample-interval` 采样
> `/proc/<pid>/status`（VmRSS/Threads）与 fd 数，定期探测 `/ami/v1/health`，断言批次成功率与
> 预热后 RSS 增长不超过 `--max-rss-growth-mb`（默认 128MB）、进程存活无健康失败，输出
> `report.json`。尚未在本机实跑；72h/168h 需专用 Linux 长稳机与 Prometheus 监控补做。

**现状**：`rustpbx-edge` 有基础测试与功能实现，长稳/7×24 报告列为待做（已移出 Phase 1）。

**做法**：
1. 测试环境：独立 Linux 主机/容器（记录规格、网络、对端 SIPp 数量），部署 edge 代理 + rustpbx 后端；配置监控（Prometheus 抓 edge 指标、系统 CPU/内存/fd/连接数、日志轮转）。
2. 场景脚本：非会议并发注册/通话/挂断、RTP 中继（SRTP 开启/关闭）、扫描/限频攻击流量、WebRTC 反代长连接；分档递增并发找边界（记录 CPS、并发通话、包丢失/抖动、fd/内存增长曲线）。
3. 运行 72h（阶段）→ 168h（7×24）并输出报告（沿用 `scripts/run_bench_report.sh` 思路或新 `scripts/edge_soak.sh`）：泄漏判定（RSS/fd 无单调增长）、错误率、重连恢复、指标截图/CSV；报告落 `docs/` 并更新计划表。

**验收**：达到目标时长无崩溃/泄漏超标，有原始监控数据与结论；性能边界数字写入文档。

---

## 20. 真实测试环境 owner / 端口与运营事项

- 明确测试环境负责人、可用主机/容器、公网/内网地址、域名与 TLS 证书、运营商/Teams/SRS 账号与对接人；写入 `docs/production-secrets-and-rotation_zh.md` 或独立环境清单（**凭据由用户/负责人填写，不代填、不入库**）。
- 为各自动化脚本统一「随机空闲端口 + 临时目录 + 唯一资源名」约定（参考 `scripts/rolling_container_smoke.sh` 的端口选择与清理 trap），避免固定端口占用。
- 本开发环境按单机使用；需要多机/外部对端的验证在测试环境由负责人执行并按本文验收标准回填证据。
- 运维演练文档与脚本（2026-12-28）：备份/恢复 `scripts/backup_restore_drill.sh` +
  `docs/backup-restore_zh.md`（PG 17 12/12 PASS）；TLS `scripts/tls_drill.sh` +
  `docs/tls-deployment_zh.md`（9/9 PASS）；互通
  `scripts/run_interop_matrix.sh` + `docs/interop-matrix_zh.md`；性能
  `scripts/run_perf_sipp.sh`（已标定）；有界长稳 `scripts/soak_sipp.sh`；接管
  `scripts/dialog_takeover_drill.sh`（kill/term/postgres 三模式各 12/12 PASS）。

---

## 附录 A：验证命令速查

```bash
# 通用构建/门禁
cargo check --no-default-features && cargo check
RUST_MIN_STACK=33554432 cargo test --workspace --lib
RUST_MIN_STACK=33554432 cargo test --test e2e_core -- --test-threads=4
cargo test -p rustpbx-testkit -- --test-threads=1
cargo run -p rustpbx-testkit --bin rustpbx-testkit -- gate --allow-unverified

# 脚本门禁
bash scripts/check_test_sleeps.sh
python3 scripts/check_static_discipline.py
python3 scripts/check_unused_crates.py
python3 regression/scripts/check_assertion_quality.py
python3 scripts/perf_baseline.py --self-test
python3 scripts/run_scenario_gates.py --self-test
python3 scripts/run_scenario_gates.py --check-manifest

# Redis/Valkey 联调（第 1 项）
docker run --rm -d --name rustpbx-redis-test -p 16379:6379 redis:7-alpine
RUSTPBX_TEST_REDIS_URL=redis://127.0.0.1:16379/0 \
  cargo test --lib call::runtime::redis_session_registry -- --ignored --test-threads=1 --nocapture
# Redis Locator 联调（第 2 项）
RUSTPBX_TEST_REDIS_URL=redis://127.0.0.1:16379/0 \
  cargo test --lib proxy::locator_redis::tests -- --ignored --test-threads=1 --nocapture
# Redis 7 + Valkey 8 完整矩阵（Docker 起停，Lua/快照/locator/trunk 租约 4 组；已实跑 18 项通过）
REDIS_IMAGE=docker.1ms.run/library/redis:7-alpine \
VALKEY_IMAGE=docker.1ms.run/valkey/valkey:8-alpine scripts/run_redis_matrix.sh
# PostgreSQL 17 集成测试（Docker 起停，root lib 7 + 4 个跨 crate 用例 = 11 项；已实跑通过）
POSTGRES_IMAGE=docker.1ms.run/library/postgres:17-alpine scripts/run_postgres_integration.sh
# Vault dev 联调（Docker 起停，KV v2 secret/rustpbx + resolve_secret/resolve_config_secrets；已实跑通过）
VAULT_IMAGE=docker.1ms.run/hashicorp/vault:1.18 scripts/run_vault_dev_integration.sh

# C-02 外呼 loopback（已落地，需 rustpbx 二进制 + 本机 SIPp 或 Docker 镜像）
scripts/campaign_outbound_loopback.sh --bin target/debug/rustpbx.exe

# 共享 PG 多实例编排（第 4 项，需 --features commerce 二进制 + Docker/本机 SIPp）
CARGO_INCREMENTAL=0 cargo build --offline --bin rustpbx --features commerce
scripts/cluster_multinode_smoke.sh --bin target/debug/rustpbx.exe --session-backend db
scripts/cluster_multinode_smoke.sh --bin target/debug/rustpbx.exe --session-backend redis
scripts/cluster_multinode_smoke.sh --bin target/debug/rustpbx.exe --session-backend db --nodes 3
# 互通 manifest 门禁（脚本产出后）
cargo run -p rustpbx-testkit --bin rustpbx-testkit -- gate --manifest target/interop/observations.json
# 互通矩阵 / 压测标定 / 备份恢复 / TLS / 有界 soak / 接管演练（2026-12-28 新增）
python3 scripts/run_interop_matrix.py --bin /pkg/rustpbx --sipp /usr/local/bin/sipp \
  --testkit /pkg/testkit --workdir /work/run --manifest /work/run/observations.json
python3 scripts/run_perf_sipp.py --bin /pkg/rustpbx --sipp /usr/local/bin/sipp \
  --rounds 3 --total 100 --cps 50 --baseline regression/scripts/perf_baseline.json
scripts/backup_restore_drill.sh --bin-dir <release-dir> --report <work>/report.json
scripts/tls_drill.sh
python3 scripts/soak_sipp.py --bin /pkg/rustpbx --sipp /usr/local/bin/sipp --duration-secs 900
scripts/dialog_takeover_drill.sh --bin <linux-rustpbx> --mode kill --report <work>/report.json
# 集群矩阵（Linux 容器/网络活着时；Valkey 用 --session-backend redis --redis-url 指向 Valkey）
python3 scripts/cluster_multinode_smoke.py --bin /pkg/rustpbx --session-backend db --nodes 3 \
  --db postgres://rustpbx:rustpbx@rustpbx-it-pg:5432/rustpbx --report /work/report-db3.json

# 容器滚动交接冒烟（已有）
scripts/rolling_container_smoke.sh
# 压测（已有脚本，需 sipbot + MySQL 13306）
scripts/run_bench_report.sh --help
```

## 附录 B：文档联动规则

每完成一项：①代码/脚本 + 自动化测试；②在对应计划文档（`docs/open-source-integration-plan_zh.md` / `docs/campaign-ai-outbound-plan_zh.md` / `docs/cluster-multi-node_zh.md` 等）更新状态与证据（文件/命令/结果/日期/环境）；③更新本文对应项为已完成或缩小剩余范围；④涉及配置的同步 `config.toml.example` 与 `docs/config/`；⑤提交前跑附录 A 门禁。
