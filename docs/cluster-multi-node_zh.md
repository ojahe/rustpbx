# 集群多节点、注册漂移与故障切换现状（G-20）

本文记录 G-20（集群与高可用）当前已实现能力、本轮新增的 Trunk 注册漂移巡检，以及仍为
`[待做]` 的项。开发环境按单机运行，多节点部署用于集群场景验证。

## 已实现能力

- **共享 DB 多节点路由 / 会话归属**
  - `ClusterConfig`（`peers` 全互联清单，必须包含本节点条目）+ `instance_id` 标识节点。
  - `src/call/runtime/session_registry.rs`：`DbSessionRegistry`（默认 `db` 后端，跨节点可见）、
    `MemorySessionRegistry`、`NoopSessionRegistry`；节点心跳按 TTL 过期清扫，通话归属随
    `SessionGuard` RAII 写入/清理；home-proxy 路由把请求转到拥有会话的节点。
  - e2e 覆盖：`tests/proxy_e2e/test_cluster_session_registry.rs`（两台节点共享 sqlite 数据库，
    A 上的通话归属对 B 可见、通话结束自动清理）、`test_cluster_home_proxy_e2e.rs` 及系列
    `test_cluster_*` 测试。
- **升级排空 / 新旧并行**
  - `src/shutdown.rs` 全局 draining 状态（健康检查返回 HTTP 500 + `"status": "draining"`，
    SIP 请求按 `drain_reply_5xx` 回复）；`graceful_shutdown` 配置排空超时/启动即排空。
  - `src/rolling.rs` 进程内新旧交接（hello 心跳、监听端口移交、通话/注册迁移）、
    `docs/rolling-handover.md`、`scripts/rolling_container_smoke.sh`、`tests/rolling_handover.rs`。
- **Trunk 注册漂移（本轮新增）**
  - `TrunkRegistrar::detect_drift(&trunks)`（`src/proxy/trunk_registrar.rs`）对比期望注册集合
    与在线状态，输出 `TrunkRegistrationDrift`：
    - `missing`：配置要求注册但当前无注册任务；
    - `stale`：已有任务但 trunk 已删除/禁用；
    - `dead_task`：注册任务意外退出（`JoinHandle::is_finished`）；
    - `config_changed`：在线任务的 dest/凭据/outbound_proxy/profile/expires/extra_headers
      或网络 profile 内容与当前配置不一致；
    - `invalid_profile`：引用了不存在的网络 profile；
    - `unhealthy`：任务在跑但最近一次 REGISTER 失败。
  - `TrunkRegistrar::spawn_drift_watch(...)` 每 30s（builder 启动时拉起）巡检，出现
    `needs_heal()` 的漂移时记录 warn 并调用 `reconcile` 自动修复（重建任务/补注销/发
    Expires: 0 等）；`drift_snapshot()` 保存最近一次结果。
  - AMI `GET /trunk_registrations` 返回新增字段 `"drift"`（无漂移且未巡检时为 `null`），
    原有 `"registrations"` 结构不变，向后兼容。
  - 单元测试：`trunk_registrar::tests::test_detect_drift_*` 3 项。
- **Redis/Valkey 会话注册表后端（本轮新增）**
  - `src/call/runtime/redis_session_registry.rs`（`RedisSessionRegistry`）实现
    `SessionRegistry` trait，凭据/前缀开关：
    - `[cluster] session_registry_backend = "redis"`（或 `"valkey"`）
    - `session_registry_redis_url = "redis://[[user]:password@]host:port[/db]"`
      （仅明文 RESP2；`rediss://` 明确报错，需要 TLS 时前置 TLS 终止代理）
    - `session_registry_redis_prefix`（默认 `rustpbx:session:`）
  - 语义与 DB 后端一致：每会话一个字符串键（JSON：`SessionInfo` + `started_at_ms`）；
    `register` 用 Lua 保证别名不覆盖 canonical、canonical 可覆盖别名；`claim` 用
    `SET NX PX` 原子 first-writer-wins；`unregister` 用 Lua 仅删除
    `(node_id, direction, target_session_id)` 匹配行；`heartbeat_node` 按 live call id
    列表管线化执行 Lua（仅 `PEXPIRE` 本节点拥有的行）；新鲜度 TTL 由键过期承担，
    60s 清扫用 `SCAN` + Lua 删除 `started_at` 超过 `session_max_age_secs` 的行。
  - 传输：无新增依赖，直接 `tokio::net::TcpStream` 实现 RESP2（单连接复用 + 互斥；
    连接失败/读失败按操作幂等性重试一次并记录 `RegistryError::Unavailable`，
    `lookup_owner_checked` 区分“无记录 404”与“后端不可用 503”）。RESP2 协议层已抽到
    `src/call/runtime/redis_resp.rs`（`RedisEndpoint`/`Connection`/`Resp`/`cmd`/
    `encode_commands`），会话注册表、Trunk 租约共用同一实现。
  - Builder 在 `backend = "redis"/"valkey"` 且配置 URL 缺失或非法时告警并回退 noop，
    URL 合法时启动 Redis 后端并照常挂载 `NodeHeartbeat`。
  - 单元测试（`call::runtime::redis_session_registry::tests`，内置进程内假 RESP 服务
    端，无需外部 Redis/Valkey）：URL 解析/TLS 拒绝、注册/查询/注销与别名优先级、
    `claim` 原子性及注销后重领、心跳只续活行/幽灵过期、年龄清扫、前缀隔离、AUTH
    密码校验（正确/错误）、后端不可用返回 `Unavailable` 且 `lookup_owner` 为 `None`。
  - **真实 Redis Lua 联调（2026-12-27）**：新增 `#[ignore]` 集成测试
    `real_redis_lua_scripts_roundtrip`（读 `RUSTPBX_TEST_REDIS_URL`，唯一前缀
    `rustpbx:itest:{pid}:{nanos}:`，覆盖注册/查询、别名不覆盖 canonical、注销条件匹配、
    canonical 覆盖、`claim` first-writer-wins 及注销后重领、真实 TTL 过期与心跳续期、
    非属主心跳无法续期、年龄清扫、`SCAN`+`DEL` 清理）与封装脚本
    `scripts/run_redis_lua_integration.sh`。本机真实 Redis（Windows 版
    `redis_version:3.0.504`，`127.0.0.1:6379/15`）执行通过：`1 passed; 0 failed`
    （`real_redis_lua_scripts_roundtrip`）。**Docker 矩阵（2026-12-27）**：Redis 7.4.12
    与 Valkey 8.1.13 上同样通过（见下方「本机 Docker 集成测试矩阵」）。
- **本机 Docker 集成测试矩阵（2026-12-27）**
  - Redis 7 / Valkey 8：`scripts/run_redis_matrix.sh` 拉起
    `docker.1ms.run/library/redis:7-alpine`（Redis server v=7.4.12）与
    `docker.1ms.run/valkey/valkey:8-alpine`（Valkey server v=8.1.13），对每个服务分别运行
    4 组 `#[ignore]` 套件：Lua 注册表 1 passed、dialog snapshot 1 passed、locator 6 passed、
    trunk lease 1 passed（每服务 9 passed / 0 failed，合计 18 项；Lua 2.00s/2.08s、快照
    0.08s/0.22s、locator 0.28s/0.29s、租约 0.02s/0.03s；脚本 EXIT=0）。
  - PostgreSQL 17：`scripts/run_postgres_integration.sh` 拉起
    `docker.1ms.run/library/postgres:17-alpine`（PostgreSQL 17.12），root lib 7 passed
    （api control plane roundtrip、callrecord ×3、voicemail metrics、user_db lookups、
    voicemail report）+ `rustpbx-tenant` `postgres_schema_and_token_roundtrip` 1 +
    `rustpbx-models` `postgres_timestamp_columns_become_timestamptz` 1 +
    `rustpbx-campaign` `postgres_migrations_auth_and_campaign_flow` 1 +
    `proxy::cluster_forward::tests::proxy_stream_forwards_from_owning_peer`（postgres
    backend）1，共 11 passed / 0 failed，脚本 EXIT=0。
  - 两个脚本都用 `trap cleanup EXIT` 临时起停并自动清理容器；`*.sh` 忽略规则已加例外。
- **Trunk 跨节点注册归属租约（2026-12-27 新增）**
  - `src/proxy/trunk_lease.rs`：`TrunkLeaseStore` trait + `MemoryTrunkLeaseStore`（单机/
    测试）、`RedisTrunkLeaseStore`（`trunk_lease:{trunk}`，Lua CAS 原子 acquire/renew/
    release，键 TTL 兜底）、`DbTrunkLeaseStore`（`cluster_leases` 表，迁移
    `crates/rustpbx-models/src/cluster_lease.rs`；条件 UPDATE 抢占/续期，epoch 递增）。
    默认租约 TTL 90s，续期随 30s 漂移巡检 tick 进行。
  - `TrunkRegistrar` 集成（`src/proxy/trunk_registrar.rs`）：`set_lease_store`/
    `set_node_id`；`reconcile` 对每个 `register_enabled` trunk 先 `acquire`：
    `Acquired` 才启动/保持注册；`HeldByOther` 停止本地注册并把状态写成
    `error="lease held by <owner>"`、`owner_node=<owner>`、`lease_epoch=<epoch>`；
    租约存储异常时停止本地注册并报 `lease store error`（避免脑裂）；trunk 被删除/禁用
    或 `stop_all()` 时先发 un-REGISTER 再按 `(owner, epoch)` 条件释放租约；续期校验
    owner+epoch，非属主无法续期/释放。
  - 漂移：`TrunkRegistrationDrift` 新增 `standby`（租约由其他节点持有的期望 trunk，不算
    missing/unhealthy）；配置租约存储时漂移巡检每 tick 先 `reconcile`（即续期/过期接管），
    原属主在下一次巡检发现 `renew/acquire` 失败后停止注册退让。
  - Builder 按集群会话注册表后端自动选租约后端：`redis|valkey` → `RedisTrunkLeaseStore`
    （前缀 `rustpbx:`）；`db`（默认）→ `DbTrunkLeaseStore`；`memory` →
    `MemoryTrunkLeaseStore`（仅单节点语义）；`noop|disabled` 或无 peers → 不启用租约
    （保持原有单机行为）。
  - AMI `GET /trunk_registrations`：`registrations[*]` 新增可选字段 `owner_node`/
    `lease_epoch`（`skip_serializing_if` 省略时为 `None`，无租约映射时响应与旧版一致）；
    `drift` 新增 `standby`。
  - 测试：`proxy::trunk_lease::tests::{memory_store_lease_lifecycle,
    db_store_lease_lifecycle, redis_lease_store_requires_redis_url}`、
    `proxy::trunk_registrar::tests::test_lease_allows_single_owner_and_failover`（A 获得
    epoch1 并注册成功，B 处于 standby 且 `missing` 为空；A 租约丢失后 B 接管注册；A 下
    次 reconcile 退让并停止注册；`stop_all` 释放租约）；真实 Redis 集成测试
    `real_redis_trunk_lease_lifecycle`（`RUSTPBX_TEST_REDIS_URL`，`#[ignore]`；2026-12-27
    在本机 Redis 3.0.504 `127.0.0.1:6379/15` 实测通过 `1 passed; 0 failed`，EXIT=0；
    Docker 矩阵中 Redis 7.4.12 与 Valkey 8.1.13 亦 `1 passed; 0 failed`）。

- **SIP AOR Locator 的 Redis/Valkey 后端（2026-12-27 新增）**
  - `src/proxy/locator_redis.rs`：`RedisLocator` 实现 `Locator` 全部方法
    （register/lookup/unregister/unregister_with_address*/unregister_user_with_address_now/
    has_active_binding(s)/active_bindings*/unregister_all_for_user/lock_active_registrations*/
    dump_registrations/diagnostic_lookup/sweep_expired/online_stats）。
  - 存储：每个规范身份一个哈希 `{prefix}locator:aor:{identifier}`（identifier 为 `username`
    或 `username@realm`，本机 realm 归并为 `localhost`），字段为 `Location::binding_key()`，
    值为 JSON 投影（与 `DbLocator` 持久化字段一致：AoR、expires、destination/transport、
    last_modified 秒、supports_webrtc、registered username/realm/AoR、instance_id、
    user_agent、home_proxy）；键级安全 TTL 取「最晚绑定截止(last_modified+expires+grace)+120s」
    与 `ttl_secs` 下限的较大值。
  - 原子性：注册、`expires=0` 注销与同 `instance_id` 目的地修复在单个 Lua 脚本
    （`-- rustpbx:locator_register`）内完成；过期清理与跨身份删除用逐条 compare-and-delete
    Lua（`-- rustpbx:locator_cas_hdel`，按原始 JSON 比较），并发刷新不会被误删；lookup 清理
    过期绑定后经 `locations_without_active_bindings` 去重并在事件锁下广播
    `Offline(Expired)`。
  - 语义对齐：`lookup` 顺序 = 精确 AoR/`registered_aor` → `.invalid` 回退（AoR 模式、用户名）→
    身份标识（含本机 realm 回退）→ 跨 realm 用户+realm 扫描；`unregister_with_address` 保留 5s
    重连宽限，`*_now` 与按用户严格注销不影响同连接的 sibling 身份；`sweep_expired` 不发事件
    （由调用方发）。
  - 配置：`[proxy.locator] type = "redis"`（`url`、可选 `prefix` 默认 `rustpbx:`、可选
    `ttl_secs` 键 TTL 下限）；`create_locator_with_migrate` 构造后 `PING` 失败即 fail fast
    （不静默回退 memory）；diagnostics 页面 `locator_type` 显示 `redis`。
  - 测试（2026-12-27，本机 Redis 3.0.504 `127.0.0.1:6379/15`）：非 `#[ignore]` 单测
    `proxy::locator_redis::tests` 4 passed（URL/前缀校验、StoredBinding 字段往返、配置解析、
    Redis 不可达启动失败）；真实 Redis 集成测试 `real_redis_locator_*` 6 passed / 0 failed
    （注册/查路/刷新/expires=0/注销、跨 realm 身份扫描与 instance_id 目的地修复、地址注销宽限
    与用户范围严格注销、过期清理+Offline 事件+清扫+统计+dump、双节点共享读写与 `.invalid`
    回退、锁快照与 diagnostic_lookup 只读）；`proxy::locator::tests` 38 passed 回归；
    `scripts/run_redis_locator_integration.sh`。Docker 矩阵中 Redis 7.4.12 与 Valkey 8.1.13
    上 `real_redis_locator_*` 同样各 6 passed / 0 failed。
  - 限制：跨身份操作为 `SCAN` + 管线化 `HGETALL`（O(注册表键数)，适合 PBX 规模注册表）；
    `lock_active_registrations*` 仅持节点本地事件锁（与内存后端一致，非分布式锁）；真实
    双进程 SIP 注册互通 e2e 未在本机执行。

- **集群通话快照与跨节点接管（故障切换阶段 A/B/C，2026-12-27 新增）**
  - `src/call/runtime/dialog_snapshot.rs`：`CallDialogSnapshot`（`version`/`call_id`/`node_id`/主被叫/
    `direction`/`status`/`state`/`leg_count`/`bridge_active`/`media_path`/`dialogs`/`media`/
    `started_at_ms`/`answered_at_ms`/`updated_at_ms`/`expires_at_ms`）；`DialogLegSnapshot` 记录
    A/B 腿 Dialog 标识（`dialog_call_id`/`local_tag`/`remote_tag`/`side`）；`parse_sdp_media`
    只提取 `m=` 端口/传输、`c=` 地址（媒体级覆盖会话级）、`a=rtpmap` 编码（静态载荷映射
    PCMU/PCMA/G722/G729）与 SRTP 标志（`*SAVP*` 或 `a=crypto:`），**不落原始 SDP**（ICE 凭据/
    SRTP 密钥材料不入共享存储）。共识：`SessionSnapshot` 新增 `#[serde(skip)] caller_dialog`
    以暴露 A 腿 DialogId，Console API 形状不变。
  - 共享存储 `DialogSnapshotStore` trait（`upsert`/`delete_owned`/`get`/`list_for_node`/`list_all`/
    `sweep_expired`）四种实现：`NoopDialogSnapshotStore`、`MemoryDialogSnapshotStore`、
    `RedisDialogSnapshotStore`（键 `{session_registry_redis_prefix}dialog_snapshot:{call_id}`，
    值为 JSON，键 TTL=`expires-updated+120s` 安全余量；owner 校验删除 Lua
    `-- rustpbx:dialog_snapshot_delete`、过期比较删除 Lua `-- rustpbx:dialog_snapshot_expire`、
    `SCAN`+分块 `MGET` 列举）、`DbDialogSnapshotStore`（新表 `cluster_dialog_snapshots`：
    `call_id` 主键、`node_id`、`payload`、`updated_at_ms`、`expires_at_ms`，索引 node/expires；
    迁移 `crates/rustpbx-models/src/cluster_dialog_snapshot.rs` 已注册到 `Migrator`）。
  - 写路径：`DialogSnapshotPublisher` 后台任务（builder 在存在集群 peers 且
    `dialog_snapshot_interval_secs > 0` 时启动，默认 10s，TTL 默认 90s；存储后端跟随
    `session_registry_backend`：`redis`/`valkey` 用 `session_registry_redis_url`，`memory`、
    `db`（默认，需共享库）、`noop`/`disabled` 对应实现）。每 tick 从 `ActiveProxyCallRegistry`
    读取活动通话 + `SipSessionHandle::snapshot()` 缓存（含 `answer_sdp`）构造快照 upsert；对
    本节点已结束通话调用 `delete_owned` 清理；对过期快照调用 `sweep_expired`；发布失败/清理
    失败/过期计数进入 `DialogSnapshotMetrics`（`upsert_ok`/`upsert_failed`/`local_pruned`/
    `expired_swept`/`maintenance_failed`/`takeover_attempts`/`takeover_succeeded`/
    `takeover_failed`/`takeover_timed_out`）。呼叫路径不加锁、不阻塞。
  - 查询接口（commerce 构建，`src/handler/ami.rs`）：
    `GET /ami/v1/cluster/dialog_snapshots[?node=<node>&include_expired=true]` 返回
    `{data:{node,count,snapshots[],metrics{}}}`（默认过滤已过期项，按 `updated_at_ms` 倒序）；
    `GET /ami/v1/cluster/dialog_snapshots/{call_id}` 单条（404 无记录/503 存储不可用）。
  - 阶段 A 扩展（schema v2）：`DialogLegSnapshot` 新增 `recovery: Option<RecoverableDialogState>`
    （序列化已确认 Dialog 的 From/To/路由集/Contact/remote target/CSeq/route-set/Session-ID，
    由 `SessionSnapshot.dialog_states` 在 `update_snapshot_cache` 采集，不含原始 SDP）；
    `CallDialogSnapshot` 新增 `tenant_id`（恢复后保留租户归属）与 `handover_requested`；
    `RecoverableDialogState::to_dialog_snapshot(Some(local_contact))` 恢复时重写本地
    Contact 与指向旧节点的 Route；发布器 `sweep_expired(now - SNAPSHOT_TAKEOVER_GRACE_MS)`
    保留 300s 宽限期交给接管 watcher 处理，避免发布器先删掉待接管快照。
  - 接管判定与状态机：`evaluate_takeover(snapshot, now_ms, live_nodes)` 对
    `handover_requested` 快照跳过存活/新鲜检查，其余仅在节点不在 live 集合且快照已过期时
    继续；均要求 `media_path == "anchored"` 且至少一条 dialog 腿带可恢复 `recovery`，
    否则给出阻塞原因（`NodeAlive`/`SnapshotFresh`/`MediaNotRelayed`/`NoRecoverableDialogs`；
    `adaptive` 视为不保证中继）；`TakeoverTracker` 状态机
    `Pending → Attempting → Succeeded/Failed/TimedOut` 并递增指标。
  - 阶段 B（drain 跨节点移交）：`DialogTakeoverWatcher` 每 tick 检查
    `shutdown::is_draining()`（AMI `/shutdown` 与 SIGTERM 置位），首次进入排空时调用
    `release_local_snapshots_for_takeover` 把本机活动通话以 `handover_requested = true`、
    `expires_at_ms = now`（TTL 0）重新发布，对等节点 watcher 立即视为可接管；
    `SessionRegistry::live_nodes()` 默认 `Ok(vec![])`，Memory/DB（distinct node_id 且
    心跳/年龄在 TTL 内）/Redis（SCAN 会话键）实现节点存活集合查询。
  - 阶段 C（watcher 与执行器，`src/call/runtime/dialog_takeover.rs`）：builder 在集群
    peers + 快照发布启用 + `dialog_takeover_enabled` 时启动 `DialogTakeoverWatcher`
    （周期 `dialog_takeover_interval_secs` 默认 10s，单次上限
    `dialog_takeover_timeout_secs` 默认 30s，`SipServerInner.dialog_takeover_watcher` 持有、
    Drop 取消任务）。`TakeoverController::pass` 跳过自身节点快照；NotEligible
    `NodeAlive`/`SnapshotFresh` 保留，`MediaNotRelayed`/`NoRecoverableDialogs` 直接写
    `node_lost` CDR 并删除快照；可接管调用经 `TakeoverTracker` + `DialogTakeoverExecutor`
    执行（失败/拒绝/超时均写 `node_lost` CDR 并尝试删除快照；删除失败由 finalized 表
    5 分钟去重并在后续 tick 重试清理，不重复写 CDR）。`node_lost_call_record` 落
    `status_code=503`、`hangup_reason={other:"node_lost"}`、`hangup_messages` 单条 503
    原因、`details.status="failed"` 与 `takeover_result/takeover_owner_node/
    takeover_reason/takeover_media_path/takeover_legs` 元数据，`ServerNodeLostSink` 写入
    现有 callrecord 通道（含 overflow handler）。
  - 接管执行器 `ReinviteTakeoverExecutor`：仅处理恰好 2 条带 `recovery` 的腿；用
    `default_contact_uri()` 覆盖本地 Contact 后把双腿恢复进本机 `DialogLayer`，按默认网络
    profile 分配新 `Leg` 并生成 offer，逐腿发媒体重锚定 re-INVITE（单腿 10s 超时），校验
    2xx 与非空 answer SDP 后 `apply_remote_sdp`/`accept`，`MediaBridge` 桥接两腿；登记
    本地 `ActiveProxyCallRegistry`（tenant_id 沿用快照）与 `SessionRegistry`（RAII），刷新
    `SipSessionHandle` 快照缓存，并 spawn 监督任务处理对端 BYE / 会话内 re-INVITE（无
    offer 回本地 SDP、有 offer 交 `leg.answer`） / Console Hangup / 进程取消，结束时挂断
    双腿、关闭桥接并注销身份与注册表。失败路径由 `TakeoverRollbackGuard` 停止新腿并移除
    已恢复 Dialog，已发出 re-INVITE 的路径先 `hangup()` 双腿。
  - 配置：`[cluster] dialog_snapshot_interval_secs`（默认 10，0 关闭发布）、
    `dialog_snapshot_ttl_secs`（默认 90）、`dialog_takeover_enabled`（默认 true）、
    `dialog_takeover_interval_secs`（默认 10）、`dialog_takeover_timeout_secs`（默认 30）；
    `config.toml.example` 与 `docs/config/07-addons-admin-storage*.md` 已补说明。
  - 测试（2026-12-27，测试二进制直跑）：`call::runtime::dialog_snapshot::tests`
    11 passed / 1 ignored（SDP 解析与静态编码/SRTP、快照构造与 serde 往返、内存与 SQLite
    数据库存储全语义（upsert/get/节点列举/owner 校验删除/过期清扫）、Redis URL/前缀校验、
    配置解析默认与自定义（含 `dialog_takeover_*`）、接管资格判定继续覆盖
    `handover_requested` 与无 recovery 阻塞、状态机成功/失败/超时与指标计数、发布周期
    upsert+本地清理+过期清扫、可恢复 Dialog 往返与 Contact/Route 重写、drain 释放
    `handover_requested`）；`call::runtime::dialog_takeover::tests` 8 passed（`node_lost`
    CDR 字段与 `{other:"node_lost"}` 序列化、IP 列表解析、自身/存活/新快照跳过、崩溃与
    drain 快照接管删除、直连媒体/无 recovery 落 `node_lost`、执行器拒绝/错误/超时落
    `node_lost`、删除失败重试与 5 分钟去重不重复写 CDR、保留期过期后重新记账）；真实 Redis
    集成测试 `real_redis_dialog_snapshot_store_lifecycle` 在本机 Redis 3.0.504
    （`127.0.0.1:6379/15`）通过 `1 passed; 0 failed`（0.11s，测试键已 purge）；入口脚本
    `scripts/run_redis_snapshot_integration.sh`；Docker 矩阵中 Redis 7.4.12 与 Valkey 8.1.13
    上也通过（0.08s / 0.22s）；`config::tests` 77 passed 回归；
    `cargo check --offline --lib --bins` EXIT=0；静态纪律（当前 unsafe=7/unwrap=12379/
    expect=4459，基线只递减）、sleep、断言质量门禁通过。
  - 边界：阶段 A/B/C 代码已落地并单测覆盖 controller/watcher 状态机、CDR 构造、drain 移交
    标记与快照恢复转换；**仅支持媒体经中继（`media_path = "anchored"`）的 2 腿通话**，
    直连媒体（`media_proxy = "none"`）、会议/3+ 腿、无已确认 Dialog 状态、对端拒绝
    re-INVITE 或超时的通话明确落 `node_lost` CDR（不宣称无缝）；真实多进程 SIP 级
    re-INVITE 接管演练（需对端支持 re-INVITE 的 SIPp/软电话场景）尚未在本机执行（快照存储
    已在 Redis 7.4.12/Valkey 8.1.13 Docker 矩阵中通过），现有 `scripts/cluster_multinode_smoke.sh`
    覆盖的是优雅排空/
    强杀后存活节点继续服务与注册行/快照回收（不含通话接管）；快照未复制录音/计费上下文
    （按 call_id 留存于 CDR/campaign 表）。

- **共享 PG 多实例编排门禁（本轮新增，指南第 4 项）**
  - 新增 `scripts/cluster_multinode_smoke.sh` + `scripts/cluster_multinode_smoke.py`：
    - 参数：`--bin`、`--nodes 2|3`、`--session-backend db|redis`、`--db <postgres URL>`
      （缺省自动启动临时 Docker `postgres:17-alpine` 随机端口）、`--redis-url`
      （缺省优先本机 `127.0.0.1:6379/15`，否则临时 Docker Redis 容器）、`--sipp-mode
      auto|native|docker`、`--report`、`--workdir`、`--keep` 等。
    - 每个节点生成独立 TOML（不同 HTTP/SIP/RTP 端口、各自保留 UAS 端口、共享
      `database_url`、`[cluster].peers` 全量含自身、AMI allowlist 含 `127.0.0.1` 与绑定
      地址、`session_registry_ttl_secs=5`/心跳 2s/快照间隔 2s/TTL 8s），绑定地址取
      Docker SIPp 可达的宿主 LAN IP（原生 SIPp 用 `127.0.0.1`），`node_id` =
      `{addr}:{sip_port}`。
    - 先用 `rustpbx --conf <cfg> check-config` 校验每个节点，再启动真实
      `rustpbx --conf` 进程并轮询 `/ami/v1/health`；需 `--features commerce` 构建（集群
      AMI 路由在该 feature 下）。用 `/ami/v1/outbound/dial` SSE + 每节点专属 SIPp UAS
      （Docker/本机，180/200+SDP+FIFO 回放+等 BYE）+ post-answer webhook 挂住通话。
    - 断言（32 项 / 3 节点 34 项）：配置生成与 check-config、节点健康、集群路由可用；
      c1 在 node-a 接通后 node-b 可见 `/cluster/session_owner` 归属 node-a、
      `/cluster/dialog_snapshots/{call_id}` 快照（`node_id`、`media_path=anchored`、
      `dialogs>=1`），且 node-b 本地 `/dialogs` 与 `/cluster/list_calls` 不越权；
      c1 挂断后注册表与快照清理（404）；node-a 优雅排空停节点（POSIX SIGTERM / Windows
      AMI `POST /ami/v1/shutdown`）期间存活节点健康且新呼叫 c2 正常完成；node-a 重启后
      c3 可见，随后 node-a 进程被强制终止（POSIX SIGKILL / Windows TerminateProcess），
      存活节点继续服务 c4，node-b 仍可读到死节点残留注册行（`c3_registry_stale_row_until_sweep`），
      待 60s SWEA 清扫后注册行与快照均回收为 404（`c3_ghost_registry_reclaimed`/
      `c3_snapshot_expired_reclaimed`），最后 node-a 重启恢复健康。
    - 输出 `target/cluster-smoke/report.json`（环境、各断言、节点事件与日志路径、
      调用 SSE 摘要），失败时保留节点日志与容器；Redis 后端结束时按本次唯一前缀 `SCAN+DEL`
      清理测试键。
  - 实测（2026-12-27，Windows 10 + Git-Bash + Docker Desktop，`rustpbx` 二进制
    `cargo build --offline --bin rustpbx --features commerce` EXIT=0 11m34s，SIPp 镜像
    `docker.1ms.run/sipp/sipp:3.8.0`）：
    - `--session-backend db --nodes 2`：32/32 PASS，`CLUSTER SMOKE OK`（87.95s，
      临时 PG `postgres:17-alpine`，report `target/cluster-smoke/report-db.json`）；
    - `--session-backend redis --nodes 2`：32/32 PASS，`CLUSTER SMOKE OK`（46.0s，
      本机 Redis 3.0.504 `127.0.0.1:6379/15`，report `report-redis.json`）；
    - `--session-backend db --nodes 3`：34/34 PASS（82.95s，report `report-3nodes.json`）。
    - 脚本修的三个坑：SIPp 场景 `[last-Call-ID:]` 关键字拼写（应为 `last_Call-ID`）；
      Windows 上绑定 `127.0.0.1` 的 socket 无法向 LAN 地址发 SIP（`WSAENETUNREACH`），
      统一改为绑定/通告宿主 LAN IP；SSE 事件须边读边写入调用对象（否则流结束前断言取不到
      事件），`HoldHook` 必须 `start()` 且 `stop()` 不在未启动线程上 `shutdown()`。
  - CI：`.github/workflows/ci.yml` 新增手动触发的 `cluster-smoke` job
    （`workflow_dispatch`，`services: postgres:17-alpine`，`cargo build --bin rustpbx
    --features commerce` 后运行脚本，失败上传 `target/cluster-smoke/`）；暂不挂 PR 门禁。
  - 边界：故障场景只验证「优雅排空 / 强制终止后存活节点继续服务 + 共享注册行与快照被
    清扫回收」，不含真实 SIP 级通话接管验证（阶段 B/C 代码与单测见上节；真实多进程
    re-INVITE 接管演练需对端支持 re-INVITE）；Windows 无 POSIX SIGTERM/SIGKILL，优雅停用
    AMI `/shutdown`、强杀用 TerminateProcess（报告中记录 `method`，Linux/CI 上走真实信号）。
    Redis 7 / Valkey 8 容器上的 `cluster_multinode_smoke` 实跑（两服务上的集成测试矩阵已通过
    `scripts/run_redis_matrix.sh`）与真实双进程 SIP 注册互通 e2e 仍需外部环境补测。
  - 2026-12-28 Linux 容器矩阵（全部 PASS，Linux release 二进制 `--features commerce`，
    容器内 `/pkg/rustpbx`）：
    - `db` 2 节点：32/32，67.18s；`db` 3 节点：34/34，68.70s（共享 `postgres:17-alpine`
      `rustpbx-it-pg`）；
    - Redis 7（`redis:7-alpine`，`rustpbx-it-redis7`）2 节点：32/32，20.29s；3 节点：34/34，23.24s
      （`--session-backend redis --redis-url redis://rustpbx-it-redis7:6379/0`）；
    - Valkey 8（`valkey/valkey:8-alpine`，`rustpbx-it-valkey`）2 节点：32/32，26.32s
      （同一 `redis` 后端，`--redis-url redis://rustpbx-it-valkey:6379/0`）。
    - 报告：`E:\rustpbx-build\cluster-work\report-{db2,db3,redis2,redis3,valkey2}.json`。
    - 脚本修复：`cluster_multinode_smoke.py` 的快照断言等待 `media_path=anchored` 且
      `dialogs>=1` 的快照行（发布器 tick 可能先写入只有元数据的同 `call_id` 行）。
    - 跨节点接管演练：新增 `scripts/dialog_takeover_drill.py/.sh`（双进程真实 SIP 通话，kill/SIGTERM
      后断言接管与 re-INVITE 重锚定）；首跑暴露 caller Dialog `Confirmed` 后快照缓存未刷新导致
      `wait_ack` 不可恢复，已修 `src/proxy/proxy_call/sip_session/session.rs`（caller/callee
      `Confirmed` 分支调用 `update_snapshot_cache()`）；新 Linux release 二进制复跑
      kill/term/postgres 三模式各 **12/12 PASS**（最终二进制复验 `E:\rustpbx-build\takeover-work\final-{kill,term,pg}\report.json`；前序 `run-fix-{kill,term2,pg}` 亦全通过）。

## 仍为 `[待做]` 的项

> 各项的具体实施步骤、涉及文件、验证命令与验收标准见 `docs/remaining-todo-guide_zh.md`。

1. **跨节点故障切换与会话恢复**：阶段 A/B/C 代码已完成（2026-12-27：通话快照共享存储/
   后台发布/AMI 查询/指标、可恢复 Dialog 状态与 Contact/Route 重写、接管判定与状态机、
   drain 释放 `handover_requested` 快照、接管 watcher 与 `ReinviteTakeoverExecutor`
   re-INVITE/媒体重锚点/监督任务、`node_lost` CDR 与清理去重，见上节）；剩余：真实多进程
   SIP 级 re-INVITE 接管演练报告（本机仅完成 controller/watcher 单元测试；现有
   `scripts/cluster_multinode_smoke.sh` 不含通话接管）与外部环境矩阵。2026-12-28：新增
   `scripts/dialog_takeover_drill.py/.sh` 接管演练并修复 `wait_ack` 快照缓存缺陷，新二进制
   kill/term/postgres 三模式各 12/12 PASS 并已归档报告；剩余真实外部对端矩阵。
2. **共享 DB 多节点部署的自动化端到端验证**：本地已完成（本节「共享 PG 多实例编排门禁」：
   `scripts/cluster_multinode_smoke.sh` 2/3 节点 + 共享 PostgreSQL + `db`/Redis 会话后端
   全部通过，`target/cluster-smoke/report*.json`）；2026-12-28 又在 Linux 容器补齐 db 2/3 节点、
   Redis 7 2/3 节点与 Valkey 8 2 节点实跑（全部 PASS，报告
   `E:\rustpbx-build\cluster-work\report-*.json`）；CI 手动 job 已接线但尚未在 GitHub
   runner 上实际跑过一次（GitHub runner 走 Linux 信号路径）。
3. **真实 Redis/Valkey 服务矩阵与多节点演练**：本机已验证真实 Redis 3.0.504 上的会话注册表
   Lua、trunk 租约与 SIP AOR Redis Locator（双 locator 实例共享读写），多节点 smoke 的
   Redis 会话后端也在本机 Redis 3.0.504 上通过；Redis 7.4.12 与 Valkey 8.1.13 Docker 矩阵的
   4 组集成测试（Lua/快照/locator/trunk 租约）各 9 passed 已通过；2026-12-28 容器内多节点
   smoke 已在 Redis 7（2/3 节点）与 Valkey 8（2 节点）上通过；剩余真实双进程 SIP 注册互通 e2e
   与跨节点接管演练复验（`dialog_takeover_drill.py`）需在具备 Docker/Linux 环境的测试机补做
   并回填报告。
