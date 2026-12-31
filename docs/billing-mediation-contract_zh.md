# 计费 mediation / 对外接口与 webhook 接收契约（2026-12-17）

本文档定义 campaign 计费对外可用的查询/导出接口，以及签名 webhook 接收端的幂等契约。

## 1. 查询与管理接口

所有 `/billing/*` 路由由数据库 token 鉴权：GET 需要 `billing:read`，写操作需要 `billing:write`。租户身份只取自 token 行，请求参数中的 `tenant_id` 一律无效。非 GET 请求按既有中间件写审计日志，不记录明文 token/hash。

| 方法与路径 | 说明 |
|---|---|
| `GET/POST /billing/rate-rules`、`DELETE /billing/rate-rules/{id}` | 费率规则管理；支持 `timezone_offset_minutes`、`time_windows`、`tiers` |
| `GET/PUT /billing/quota` | 配额查询/设置；返回 `used_micros`、`reserved_micros` 与 `remaining` 语义由二者计算 |
| `GET /billing/cdrs?campaign_id&limit` | 最近冻结 CDR 列表 |
| `GET /billing/reports/usage?from_ms&to_ms&group_by=trunk|day` | 租户级用量报表：按中继或 UTC 日聚合 `calls`、`billed_secs`、`amount_micros`，默认最近 30 天；`from_ms > to_ms` 或未知 `group_by` 返回 400 |
| `GET /billing/mediation/export?campaign_id&from_ms&to_ms&limit&format=csv|json` | 对账/mediation 导出；默认 UTF-8 CSV，带 `Content-Disposition` 与 `Cache-Control: no-store`，最多 10000 行；`format=json` 返回 `{ "cdrs": [...] }`；未知格式或时间范围倒置返回 400 |
| `GET /billing/outbox?status=pending|delivered|dead_letter&limit` | 实例级 legacy webhook 发件箱状态 |
| `POST /billing/outbox/{id}/retry` | 将未投递记录重置为 `pending` 立即重试 |
| `GET/POST /billing/webhook-subscriptions` | 租户级 webhook 订阅：列表（不返回密钥）/创建（`url`、`secret`、可选 `event_types` 默认 `["cdr.frozen"]`、可选 `active` 默认 true）；URL 须 `http://` 或 `https://` 且同租户唯一（冲突 409），密钥长度 1..=512，仅支持 `cdr.frozen` |
| `PATCH/DELETE /billing/webhook-subscriptions/{id}` | 修改（部分字段：`url`/`secret`/`event_types`/`active`）或删除订阅；跨租户或不存在返回 404 |
| `GET /billing/webhook-deliveries?status&subscription_id&limit` | 租户级逐订阅投递记录；`status` 非法返回 400 |
| `POST /billing/webhook-deliveries/{id}/retry` | 将未成功投递重置为 `pending`（`attempts=0`、清空 `delivered_at`）立即重试 |

CSV 列顺序固定为：

```text
tenant_id,campaign_id,campaign_call_id,rustpbx_call_id,trunk,called_number,started_at_ms,answered_at_ms,ended_at_ms,duration_secs,billable_secs,rate_rule_id,rate_per_minute_micros,connection_fee_micros,amount_micros,currency,status,source,created_at
```

`source` 标识 CDR 来源：`campaign` 为 campaign 外呼终态结算，`pbx` 为主 PBX 通话记录 hook 汇入（`campaign_id = 'pbx'`、`campaign_call_id = 'pbx:<call_key>'`，未接通呼叫也记录但 `duration_secs/billable_secs/amount_micros` 为 0）。主 PBX CDR 的租户优先取通话元数据 `tenant_id`，缺失时回落配置 `billing.tenant_id`/`campaign.pbx_billing_tenant_id`（默认平台租户 1）；属于 campaign 的呼叫由 campaign 自行结算，PBX hook 通过 `campaign_call_owner` 跳过避免重复计费。`PbxBillingHook` 由独立 `[billing].enabled` 挂载（不要求 `[campaign].enabled`；`billing.database_url` 省略时回退 `[campaign].database_url`；`[campaign].enabled` 且无 `[billing]` 时保持原挂载）。

## 2. webhook 投递与接收端幂等契约

订阅模型包含两层：

1. **租户级多订阅（推荐）**：`billing_webhook_subscription` 按 `tenant_id` 管理任意多条订阅（`id/url/secret/event_types_json/active`，同租户 URL 唯一）。每次接通结算在同一事务内，对所有 `active = 1` 且 `event_types` 含 `cdr.frozen` 的订阅各写一行 `billing_webhook_delivery`，唯一键 `(tenant_id, outbox_id, subscription_id)`；每行独立签名（使用该订阅自己的 `secret`）、独立记录 `attempts`/`next_attempt_at`/`last_error`/`delivered_at`。订阅投递由后台 worker 每 5 秒扫描，不受 legacy URL 是否配置影响。
2. **实例级 legacy 单接收端（保留）**：`campaign.billing_webhook_url` + `campaign.billing_webhook_secret`（同时配置才写 `billing_webhook_outbox` 并投递；URL 须为 `http://` 或 `https://`；`campaign.billing_webhook_max_attempts` 默认 8，范围 1..50）。新部署应优先使用租户级订阅。

- legacy 发件箱唯一键 `(tenant_id, event_type, aggregate_id)`，同一 `cdr.frozen` 事件不会产生重复发件箱行。
- 请求体是 `SignedEnvelope` JSON：`{ "payload": "<json string>", "signature": "<hex hmac-sha256>" }`。
- 请求头：
  - `x-rustpbx-event`：事件类型，例如 `cdr.frozen`
  - `x-rustpbx-delivery`：投递行 id（legacy 为 outbox 行 id，订阅投递为 delivery 行 id；即 payload 的 `event_id`，全局唯一，接收端应以它作为幂等键）
  - `x-rustpbx-signature`：与请求体 `signature` 相同的 HMAC-SHA256 十六进制签名
- 验签：对 `payload` 原始字符串用对应 `secret`（legacy 用 `billing_webhook_secret`，订阅用该订阅 `secret`）计算 HMAC-SHA256 并做常量时间比较；校验失败不得落业务副作用。
- 响应语义：任意 2xx 视为成功，记录置 `delivered`；非 2xx 或网络错误按 `5s * 2^(attempts-1)` 指数退避（封顶 3600s）重试，达到 `billing_webhook_max_attempts` 置 `dead_letter`，可通过管理 API 手动重试（重置 `attempts=0`、清理 `delivered_at`）。
- 接收端应满足的幂等契约：先验签，再以 `x-rustpbx-delivery`（或 payload 内 `event_id`）做唯一键去重；重复投递返回 2xx 即可，不要重复入账；处理失败返回非 2xx 并保证自身处理可重入。
- 投递工作线程每 5 秒扫描到期 `pending` 行，不同实例之间未做行锁抢占，多实例部署时需按部署计划评估重复投递（接收端幂等是最终保障）。
- 停用（`active=false`）或删除订阅时，该订阅尚未投递的 `pending` 记录置为 `dead_letter`（`last_error` 为 `subscription deactivated` / `subscription deleted`）并保留历史行，不再继续 POST。
- 订阅列表/创建/修改响应不返回 `secret`；仅 `PATCH` 时可更新密钥，新建或更新后立即用于后续投递签名。

## 3. 测试证据

- `crates/rustpbx-campaign/tests/billing.rs::answered_campaign_call_freezes_cdr_charges_quota_and_delivers_signed_webhook`：真实本地 SSE 接通→冻结 CDR→配额扣减→验签 webhook 投递→用量报表（按中继/按日）→mediation JSON/CSV 导出及参数校验。
- `crates/rustpbx-campaign/tests/billing.rs::webhook_outbox_retries_dead_letters_and_manual_retry_delivers`：legacy 失败重试、dead_letter 与手动重试。
- `crates/rustpbx-campaign/tests/billing.rs::webhook_subscription_crud_validation_and_tenant_isolation`：订阅 CRUD、参数校验、URL 冲突、吊销后 404 与跨租户隔离。
- `crates/rustpbx-campaign/tests/billing.rs::webhook_subscriptions_fanout_sign_retry_and_dead_letter`：多订阅扇出（非 active 不投递）、逐订阅密钥验签、失败退避/dead_letter 与手动重试交付。
- `crates/rustpbx-campaign/tests/billing.rs::disabling_or_deleting_subscription_cancels_pending_deliveries`：停用/删除订阅将未投递 pending 行置为 `dead_letter`。
- `crates/rustpbx-campaign/tests/billing.rs::pbx_cdr_settles_with_source_idempotency_and_owner_lookup`：主 PBX CDR 结算 `source=pbx`、幂等重放不重复扣费、未接通零收费与 campaign 归属查询。
- `src/callrecord/billing_hook.rs::tests::{billing_section_settles_without_campaign,billing_section_validation_and_parse}`：`[billing]` 独立挂载（campaign 缺失/关闭、`database_url` 回退 campaign）、缺 URL/非法租户/非法 webhook 校验与 TOML 默认值解析；`config::tests::tests::billing_and_ocsp_sections_parse_and_validate` 校验启动配置解析与 `validate_proxy_security_sections` 拒绝非法 `[billing]`。
- 迁移 `0005`–`0009` 在 SQLite 与 PostgreSQL 重建测试通过。
