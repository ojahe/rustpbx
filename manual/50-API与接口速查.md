# 50 · API 与接口速查

> 阅读对象：二开对接、运维脚本作者。
> 本册给出 `docs/api/openapi.json`（**279 个路径**）的分类索引与高频端点；协议细节见 [40-二开对接指南.md](40-二开对接指南.md) 与各专题分册。

---

## 50.1 鉴权方式对照（先确认该用哪种）

| 接口域 | 前缀 | 鉴权方式 | 说明 |
|---|---|---|---|
| Console REST API | `/api/*` | 控制台会话 Cookie 或 `[console] api_tokens` 静态 `Bearer` | 受 RBAC 与平台管理员判定约束 |
| 控制面 API | `/api/control/*` | 控制面 token（`control_bootstrap_tokens` / 数据库 token） | 租户管理、token 管理、审计 |
| AMI | `/ami/v1/*` | `[ami] allows` IP 白名单（部分操作需 token） | 健康、对话、挂断、reload、外呼 |
| RWI | `/rwi/v1` | WebSocket 升级阶段 `Authorization: Bearer <ami_token>` 或 `?token=` | `[rwi.tokens]` + scope，异步命令 |
| Campaign | `/campaign/v1/*` | `Authorization: Bearer <token>`（兼容 `X-Campaign-Token`） | 数据库 token + scope，租户只取自 token |
| Billing | `/billing/*` | 数据库 token（`billing:read` / `billing:write`） | 租户只取自 token，请求参数 `tenant_id` 无效 |
| Outbound | `/outbound/*` + SSE | 按 `[outbound]` 配置 | 单条外呼与事件流 |
| HTTP Router / Webhook | 你的服务 URL | 自定义 Header / HMAC-SHA256 签名 | PBX 主动回调 |

> 在线实例从公网访问 `/ami/v1/health` 返回 `Access denied`，是 `[ami] allows` 收紧后的预期行为。

---

## 50.2 OpenAPI 279 路径按域分布

`GET /api/openapi.json` 可在运行实例上直接拉取。

| 路径前缀 | 数量 | 用途 |
|---|---:|---|
| `campaign/v1` | 53 | 话术、流程、任务、名单、观测、质检、DNC、管理面、MCP（详见 31/32 章） |
| `console/settings` | 36 | 控制台设置页相关端点（平台级受 `require_platform_admin`） |
| `api/settings` | 32 | 系统配置、日志、权限组、密钥等 REST 端点 |
| `api/call-records` | 11 | CDR 列表、JSON、录音、SIP Flow、脱敏与查看明文、导出 |
| `api/reports` | 11 | 话务与运营报表 |
| `console/call-records` | 10 | 控制台通话记录页面与详情 |
| `console/login` | 10 | 登录、MFA、注册、找回与重置相关页面 |
| `console/queues` / `api/queues` | 8 / 7 | 队列管理与查询（详见 34 章） |
| `console/diagnostics` / `api/diagnostics` | 7 / 6 | 活动对话、定位器查询/清理、路由评估、Trunk 测试 |
| `console/routing` / `api/routing` / `api/routing-stack` | 6 / 5 / 2 | 路由与路由栈 |
| `api/extensions` / `console/extensions` | 5 / 3 | 分机 CRUD、批量导入、provisioning、SIP 密码 |
| `api/sip-trunk` / `console/sip-trunk` | 5 / 4 | 中继 CRUD（详见 30 章） |
| `api/sipflow` / `console/sipflow` | 5 / 5 | 抓包查询与导出 |
| `console/account` / `console/mfa` / `console/security` / `console/addons` | 5 / 4 / 2 / 3 | 账号、MFA、封禁、addon |
| 其他 | ~50 | 仪表盘、指标、MCP、presence、通知、语言、pending-reloads、copilot 等 |

---

## 50.3 高频端点速查（Console REST）

### 分机

| 方法 | 路径 | 说明 |
|---|---|---|
| `POST` / `PUT` | `/api/extensions` | 创建 / 更新分机 |
| `PATCH` / `DELETE` | `/api/extensions/{id}` | 局部修改 / 删除 |
| `POST` | `/api/extensions/import` | 批量导入 |
| `GET` | `/api/extensions/{id}/provisioning` | 话机自动配置二维码 |
| `GET` | `/api/extensions/{id}/sip-password` | 查看 SIP 密码（受掩码/权限保护） |

```bash
curl -X POST http://127.0.0.1:18080/api/extensions \
  -H 'Authorization: Bearer <console_token>' -H 'Content-Type: application/json' \
  -d '{"extension":"1001","sip_password":"StrongP@ssw0rd!","display_name":"张三","email":"1001@example.com"}'
```

### 通话记录（CDR）

| 方法 | 路径 | 说明 |
|---|---|---|
| `GET` / `POST` | `/api/call-records` | 列表 / 操作 |
| `GET` | `/api/call-records/export` | 导出 |
| `GET` | `/api/call-records/{id}/cdr-json` | CDR JSON（`{id}` 为数据库数值主键） |
| `GET` | `/api/call-records/{id}/sip-flow?detail=true` | SIP Flow 信令时序 |
| `GET` | `/api/call-records/{id}/recording` | 录音文件 |
| `GET` | `/api/call-records/{id}/media-quality` | 媒体质量 |
| `GET` | `/api/call-records/{id}/siprec-metadata` | SIPREC 元数据 |
| `GET` / `PUT` | `/api/call-records/masking` | 号码脱敏策略 |
| `POST` | `/api/call-records/{id}/reveal-phone` | 查看明文（受 `reveal_rate_limit_per_min` 限制） |
| `GET` | `/api/call-records/by-session/{session_id}/artifacts` | 按会话取产物 |

### 诊断与路由评估

| 方法 | 路径 | 说明 |
|---|---|---|
| `GET` | `/api/diagnostics/dialogs` | 活动对话 |
| `POST` | `/api/diagnostics/routes/evaluate` | 路由评估（不真的起呼） |
| `POST` | `/api/diagnostics/trunks/test` | Trunk 测试 |
| `POST` | `/api/diagnostics/trunks/options` | Trunk 选项 |
| `POST` | `/api/diagnostics/locator/lookup` | 定位器查询 |
| `POST` | `/api/diagnostics/locator/clear` | 清理定位器 |

### 控制面与运行态

| 方法 | 路径 | 说明 |
|---|---|---|
| `GET` | `/api/control/me` | 当前 token 身份与 scope |
| `GET` / `POST` | `/api/control/tenants` | 租户列表 / 创建（平台级） |
| `PATCH` | `/api/control/tenants/{tenant_id}` | 修改租户 |
| `GET` / `POST` | `/api/control/tenants/{tenant_id}/tokens` | token 列表 / 签发 |
| `DELETE` | `/api/control/tenants/{tenant_id}/tokens/{token_id}` | 吊销 token |
| `GET` | `/api/control/audit` | 审计日志 |
| `GET` | `/api/dashboard/data` | 仪表盘数据 |
| `GET` | `/api/metrics/runtime/data` | 运行指标 |
| `GET` | `/api/pending-reloads` | 待重载项 |
| `GET` | `/api/presence/{extension}` | 分机在线状态 |
| `POST` | `/api/mcp` | MCP 端点 |

---

## 50.4 非 OpenAPI 的核心接口（同样重要）

| 接口 | 协议 | 速查位置 |
|---|---|---|
| `/ami/v1/health`、`/ami/v1/dialogs`、`/ami/v1/outbound/dial`、`/ami/v1/shutdown`、`/ami/v1/reload/*` | HTTP | [30-专题-外呼配置与使用.md](30-专题-外呼配置与使用.md)、[21-运维监控安全与排障.md](21-运维监控安全与排障.md) |
| `/rwi/v1` 命令与事件 | WebSocket JSON | [40-二开对接指南.md](40-二开对接指南.md) §40.3、`docs/rwi_events_reference.md` |
| `/campaign/v1/*` 53 路径 + MCP | HTTP / SSE / JSON-RPC | [31-专题-AI外呼配置与使用.md](31-专题-AI外呼配置与使用.md)、[32-专题-话术与流程配置.md](32-专题-话术与流程配置.md) |
| `/billing/*` 费率、配额、用量、mediation、webhook 订阅 | HTTP | [35-专题-租户与计费.md](35-专题-租户与计费.md)、[36-专题-预算与配额.md](36-专题-预算与配额.md) |
| HTTP Router / 用户后端 / Locator / CDR Webhook | 出站 HTTP POST/GET | [40-二开对接指南.md](40-二开对接指南.md) §40.2 |
| `/health`、`/iceservers`、`/api/config/phone`、`/ws`、`/metrics` | HTTP / WS | [37-专题-其他配置.md](37-专题-其他配置.md) |

---

## 50.5 常用 curl 模板

```bash
# 1) 健康检查
curl -s http://127.0.0.1:18080/ami/v1/health

# 2) 控制台登录取 Cookie（再用 -b cookies.txt 调 /api/*）
curl -s -c cookies.txt -X POST http://127.0.0.1:18080/console/login \
  -H 'Content-Type: application/x-www-form-urlencoded' \
  -d 'username=admin&password=<实际口令>'

# 3) 单条外呼
curl -s -X POST http://127.0.0.1:18080/ami/v1/outbound/dial \
  -H 'Content-Type: application/json' \
  -d '{"caller":"sip:1001@pbx.local","callee":"sip:13800138000@pbx.local","trunk":"operator"}'

# 4) Campaign 创建话术（token 只从数据库/管理面获取）
curl -s -X POST http://127.0.0.1:18080/campaign/v1/scripts \
  -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"name":"电销开场","content":{"schema":"script.v1","language":"zh-CN","sections":{"greeting":"您好。"},"variables":[]}}'

# 5) 计费用量报表
curl -s "http://127.0.0.1:18080/billing/reports/usage?group_by=trunk" \
  -H "Authorization: Bearer $BILLING_TOKEN"
```

> 所有示例中的口令/token 均用占位符；不要硬编码进脚本或仓库。
