# Campaign 运行态多实例语义（C-11）

> 适用范围：`crates/rustpbx-campaign`（campaign sidecar）。当前部署形态为**单实例**（dev 单机、prod 由部署方按单实例运行）。
> 本文记录进程内运行态的具体语义，以及升级为多实例前必须改造的边界，避免误以为当前实现天然可横向扩展。

## 1. 进程内运行态清单

| 运行态 | 位置 | 语义 | 多实例风险 |
|---|---|---|---|
| 活动运行取消令牌 `runs` | `CampaignState.runs: Arc<Mutex<HashMap<(i64, String), CancellationToken>>>`（`state.rs`） | `(tenant_id, campaign_id) → CancellationToken`，仅在本进程内有效 | pause/cancel/preview 手动拨号只在本实例生效；另一实例上的运行无法被取消 |
| 调度器 `run_scheduler` | `service.rs`，`CampaignState::new` 时 spawn，每秒 tick | 扫描 `campaign.status='scheduled'` 且 `start_at <= now` 的行并调用 `start()`；每 60 tick 执行一次保留期清理（`purge_expired_calls` + `purge_expired_recordings`） | 多实例会同时扫描并争抢 `start()`；内存 `runs` 互不可见，仅靠 DB `status='running'` 检查存在竞态 |
| 运行循环 `run_loop` | `service.rs` | 每次 `start()` spawn 一个任务；进程退出即丢失；`runs` 条目直到运行循环结束才移除（保证 pause/cancel 在拨号期间仍可查到令牌） | 令牌丢失后运行变成“孤儿”：无 API 能取消它，只能等其自然结束 |
| RWI 事件订阅 `rwi_ingest::run` | `state.rs` 在 `rwi_event_ingest=true` 时 spawn，进程内一个 WS 客户端 | 连接 `rwi_ws_url`，`subscriptions: HashSet<String>` 仅存在内存，重连后重放 | 每个实例各自维护订阅集合；事件可能重复落库（`insert_event` 按 `(tenant_id, call, seq)` 幂等，seq 由 DB 分配） |
| Webhook 投递 `billing::run_webhook_worker` | `state.rs` spawn | 轮询 `billing_webhook_delivery` outbox 并按租户订阅投递 | 依赖 DB 领取/重试语义；多实例下需确认行级抢占或幂等投递 |
| SSE 订阅、事件轮询 | `routes.rs::stream_events` / `list_events_after` | 基于数据库游标 `(created_at, seq)` 轮询，不依赖进程内广播 | 事件本身在 DB，跨实例可见；但 live 推送只覆盖本实例正在轮询的连接 |
| 校准基线 / 质检规则 / 保留期清理 | DB 表（`qa_rules_json`、`campaign_pacing_calibration`、`campaign_recording` 等） | 状态全部在数据库；清理为幂等 DELETE | 多实例重复清理无副作用（结果相同） |

## 2. 单机语义保证（当前验收基线）

- 同一 `(tenant_id, campaign_id)` 在本进程内同时只允许一个运行循环：`start()` 在内存登记时发现已有条目返回 `409 Conflict`；`status='running'` 时同样返回 `409`。
- `pause` / `cancel` 通过 `runs` 中的令牌通知运行循环；令牌只在运行循环 **等待所有 in-flight 拨号任务结束之后** 才被移除，因此取消/暂停不会遗漏正在进行的外呼。
- `preview` 模式的手动拨号要求本进程 `runs` 中存在对应令牌（没有活动运行返回 `400 campaign has no active run`）。
- 服务重启：内存 `runs` 清空，数据库 `campaign.status` 保持原值；处于 `running` 的活动不会自动恢复，需运维显式重新 `resume`（若状态仍为 `running`，先通过管理 API 修正状态）。`scheduled` 的活动会由新实例调度器接管。
- `CampaignState::connect`（供主程序计费钩子共享连接池使用）不 spawn 任何后台任务；只有调用 `CampaignState::new` 的实例负责调度器/RWI/webhook 后台任务。

## 3. 启用多实例前必须完成的改造（契约）

1. **共享运行态**：把 `runs` 从进程内 `Mutex<HashMap>` 迁移到共享存储（数据库表 `campaign_run` 或 Redis），至少包含 `(tenant_id, campaign_id, run_id, cancel_requested, started_at, heartbeat_at, owner_instance)`。
2. **调度器单活**：调度器使用数据库 advisory lock（或 leader election）保证每个 tick 只有一个实例执行；`start()` 通过 `INSERT` 唯一约束保证单活，而不是“读 status 再写”。
3. **取消传播**：`pause` / `cancel` 写入 `cancel_requested=true`，运行循环按心跳/轮询（≤1s）观察；`signals` 支持跨实例通知可选，但数据库轮询必须作为兜底。
4. **运行租约与故障恢复**：运行循环定期更新 `heartbeat_at`；超过租约的 `running` 运行由调度器接管或标记失败，避免孤儿运行。
5. **预览拨号归属**：`dial_preview_target` 不再依赖本地 `runs`，改为校验 DB 中活动运行的租约并由持有人执行，或允许任意实例直接发起一次性的拨号任务。
6. **Webhook outbox 抢占**：`billing_webhook_delivery` 的领取改为 `FOR UPDATE SKIP LOCKED`（PG）或等价租约，防止多实例重复投递。
7. **RWI 订阅**：允许每实例各自订阅（事件落库幂等），或由 leader 订阅后再分发；两者择一并在文档中固定。

## 4. 测试与验证

- 单机语义由现有集成测试覆盖：`crates/rustpbx-campaign/tests/campaign.rs` 中 `dial_modes_require_enablement_and_preview_uses_manual_dial_state`（preview 必须存在活动运行、手动拨号一次后不可重复）、`crates/rustpbx-campaign/tests/billing.rs` 的配额预占/释放与 webhook outbox 重试/死信用例。
- 多实例共享取消/调度测试属于改造项，当前未实现；按 §3 落地后应新增“两实例并发 `start` 仅一个成功”“实例 A `cancel` 后实例 B 上的运行在 2s 内停止”“实例崩溃后租约过期可被接管”三组测试。
- 本文档已登记至 `docs/campaign-ai-outbound-plan_zh.md` §17.2（C-11）。
