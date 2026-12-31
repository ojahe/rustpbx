# SaaS 租户与权限体系（租户注册 / 租户管理 / 功能权限 / 数据权限）

> 参考 `K:\hellory`（`sys_company`、`sys_register` 审核、`sys_company_role`、各模块 `tenant_id` 过滤）的租户实现，
> 在 RustPBX Console 中落地的租户闭环与权限模型。平台租户固定为 `1`（`PLATFORM_TENANT_ID`），
> 其余为组织租户（`kind = organisation`）。

## 1. 平台级 vs 租户级划分

“不需要租户”的配置全部归平台租户（`tenant_id = 1`）的超级管理员（平台管理员）：
真实账号需同时满足 `user.is_superuser == true && user.tenant_id == 1`；合成 API token 主体
（负 id）需在平台租户且持有 `*` 或 `system:write` 权限（兼容既有静态/控制面 token 约定）。

| 层级 | 范围 | 判定/入口 |
| --- | --- | --- |
| 平台级（仅平台管理员） | 系统配置（`[proxy]` 网络/代理/存储/安全/RWI/集群/日志，`/api/settings/config/*`、`/api/settings/logs/*`）、Addons、Licenses、Diagnostics、Metrics、全局 IP 封禁（`/security/bans`）、租户管理（`/tenants`、`/api/tenants*`） | `ConsoleState::require_platform_admin`（后端）；侧栏菜单 `isPlatformAdmin()`；Settings 页平台 tab `requiresPlatformAdmin: true` |
| 租户级（租户管理员自管） | 分机、部门、SIP 中继、路由、话单/CDR、队列/IVR、AI 选择、品牌、通知、报表、本租户用户/角色 | `tenant::user_tenant_id(&user)` 过滤；RBAC 资源权限（`extensions:*`、`trunks:*`、`routes:*`、`cdr:*`、`users:manage` 等） |

实现要点：
- `ConsoleState::is_platform_admin` / `require_platform_admin`（`src/console/mod.rs`）。
- 平台级接口全部改用 `require_platform_admin`：`setting.rs` 的 12 处系统配置/日志写入与只读端点、
  `addons.rs`、`metrics.rs`、`diagnostics.rs`、`security.rs`、`licenses.rs`、`call_record.rs` 的脱敏配置、
  `sipflow.rs` 的后端配置写入。
- `page_settings` 对非平台管理员不再序列化平台配置（只返回 `{}`，模板只显示部门/用户/角色 tab），
  避免平台配置经页面内嵌 JSON 泄露给租户。
- 模板 `templates/console/layout.html` 注入 `window.isPlatformAdmin()`（来自
  `current_user.is_platform_admin`），侧栏 Diagnostics/Metrics/Addons/Security bans/Tenants 仅平台管理员可见；
  Settings 链接对 `users:manage` / `departments:*` 也可见。
- `templates/console/settings.html` 的 platform/network_profiles/proxy/recording_storage/security/logs/rwi/cluster
  tab 标记 `requiresPlatformAdmin`，`visibleTabs` 与 `setActiveTab` 双重拦截；租户管理员默认落在 users/departments tab。

## 2. 租户注册（自助申请 + 平台审核）

参考 hellory `sys_register`（提交 → 审核）。

- 开关：`[console] allow_tenant_registration`（默认 `true`，`src/config/core.rs`）。
- 页面：`GET/POST /console/register-tenant`（登录页与注册页有入口链接；受 `[console.acl] registration` 来源限制）。
- 表单字段：租户名称、管理员邮箱、管理员用户名、密码/确认密码、可选 SIP 域名（`sip_domain`）。
- 提交时校验：租户名唯一（忽略大小写）、`sip_domain` 唯一、邮箱/用户名全局唯一（Console 登录标识全局唯一，
  避免多租户同名歧义）、同一邮箱/租户名/SIP 域名的待审核申请不可重复提交；密码用 Argon2 哈希后落库
  `control_tenant_registration`（`status = pending`），审计记录 `tenant.register.request`。
- 审核：平台管理员在 `/console/tenants` 页面的 “Registration requests” 列表 Approve / Reject。
  - Approve：同一事务内创建 `control_tenant`（`organisation`/`active`）、创建该租户首个管理员账号
    （`is_superuser = false`、`is_staff = false`、`tenant_id = 新租户`）、分配系统角色
    `organisation_admin`；申请单标记 `approved`、记录 `reviewed_by/at`、`tenant_id`、清空 `password_hash`。
    失败（如邮箱已被占用）回滚，申请保持 `pending`。
  - Reject：标记 `rejected` + 审核备注，清空 `password_hash`。

## 3. 租户管理（平台管理员）

页面 `GET /console/tenants`（`src/console/handlers/tenants.rs` + `templates/console/tenants.html`），
API（`/api` 前缀，均 `require_platform_admin` + 审计）：

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/tenants` | 租户列表（id/name/kind/status/sip_domain/用户数/分机数/中继数/is_platform） |
| POST | `/tenants` | 直接创建租户 + 首管理员（字段同注册表单） |
| PATCH | `/tenants/{id}` | 修改名称、启停（`active`/`disabled`）、SIP 域名（空串清除）；平台租户 1 禁止禁用 |
| GET | `/tenants/registrations` | 注册申请列表（不返回 `password_hash`） |
| POST | `/tenants/registrations/{id}/approve` | 审核通过（可选 `{ "note": "..." }`） |
| POST | `/tenants/registrations/{id}/reject` | 审核拒绝（可选备注） |

租户禁用即时生效：
- `ConsoleState::authenticate` 在密码校验通过后检查 `control_tenant.status`，禁用租户返回登录失败（不暴露租户状态）；
- `ConsoleState::current_user` 每次请求校验租户状态，禁用后既有会话立即失效；
- 控制面 API token 已由 `rustpbx-tenant` 在鉴权时校验租户状态（既有行为）。
- 无 `control_tenant` 行的租户（历史单租户/测试夹具）按 active 处理；显式 `disabled` 才拒绝。

## 4. 功能权限（RBAC）

- 角色表 `rustpbx_roles` 新增 `tenant_id`（默认 1）。系统角色 `is_system = true` 属于平台租户（1）且只读共享；
  自定义角色归属创建者租户（`tenant_id = user.tenant_id`），角色名唯一约束由全局改为租户内
  `(tenant_id, name)` 复合唯一索引 `uq_rustpbx_roles_tenant_name`（新库由基础迁移直接建复合唯一；
  PostgreSQL 旧库由 `tenant_management` 迁移删除旧的 `rustpbx_roles_name_key` 约束；SQLite 旧库的内联
  UNIQUE 无法原地删除，与 `tenant_unique_indexes` 同限制，需重建库）。`create_role`/`update_role` 在应用层
  还会拒绝同名冲突（本租户自定义角色 + 共享系统角色，返回 409），不依赖数据库报错。
- 角色列表/详情/更新/删除均按租户隔离：租户管理员只看到本租户自定义角色 + 可分配的共享系统角色
  （`admin/supervisor/operator/viewer/ivr_editor/cc_supervisor/cc_manager/organisation_admin`），
  看不到也不可分配 `superadmin/platform_operator/wholesale_*`。
- 租户管理员创建/修改角色时拒绝平台级权限组（`system`、`api_control`）及平台资源权限
  （`system:*`、`tenant:*`、`token:*`、`audit:*`）；`GET /settings/permission-groups` 对租户隐藏这两个权限组。
- 用户角色分配校验：角色必须存在且对操作者可见（本租户或可分配系统角色），否则 403/400。
- 提权防护：非平台管理员创建/修改用户时 `is_superuser`、`is_staff` 强制为 `false`，且不能修改 superuser 账号；
  平台级接口另由 `require_platform_admin` 兜底，即使角色误配 `system:write` 也无法越权。

## 5. 数据权限

- Console 业务表全部带 `tenant_id`，处理器按 `tenant::user_tenant_id(&user)` 过滤/写入（既有行为，见
  `crates/rustpbx-models/src/tenant_isolation.rs`、`tenant_unique_indexes.rs`）。
- 邮箱/用户名在**全局**唯一（`email_exists`/`username_exists` 不再按租户过滤），因为 Console 登录标识为单一
  email/username，跨租户同名会导致登录归属歧义。
- SIP 分机鉴权按租户隔离（`src/proxy/user_extension.rs`）：
  - `control_tenant.sip_domain`（唯一，可空）用于按 SIP realm/域名选定租户：`1001@acme.example` 只会在
    `acme.example` 对应租户内查分机；解析到租户后还会校验租户状态（禁用租户的分机鉴权失败）。
  - 未配置域名（无 realm 匹配）时：分机号在库中**唯一**则仍可登录（兼容单租户既有部署）；若同一分机号
    出现在多个租户，则 fail-closed 拒绝认证并 warn 日志（要求配置 sip_domain 或使用带租户域名的登录）。
- 审计：租户创建/更新/审核与申请提交均写入 `control_audit_log`（平台级操作在业务事务内写审计，见
  `tenant::audit_in_tx`；公开申请写入 `tenant.register.request`）。

## 6. 数据库迁移

`crates/rustpbx-models/src/tenant_management.rs`（在 `migration.rs` 中排在 `tenant_unique_indexes` 之后、
`rbac_role_hardening` 之前）：
- 创建/补齐 `control_tenant`（含 `sip_domain` 列与唯一索引）并种子平台租户 1；
- 创建 `control_id_seq`（`audit_log`/`tenant`）；
- 创建 `control_tenant_registration`（状态索引）；
- `rustpbx_roles` 增加 `tenant_id`（默认 1）与索引；
- `rbac.rs` 基础迁移同步增加 `tenant_id` 列，去掉 `name` 内联唯一并建 `uq_rustpbx_roles_tenant_name`
  `(tenant_id, name)`；`tenant_management` 迁移为旧库补建同一索引并在 PostgreSQL 删除旧唯一约束。

## 7. 已知边界（后续项）

- SIP 运行时路由/中继仍为全局加载：`load_routes_from_db` 加载全部租户路由，入局呼叫尚未按主叫分机租户过滤
  路由/中继归属（`RouteRule.tenant_id` 已用于通话租户标签与 Console 数据过滤；实时通话可见性已按租户隔离）。
  多租户反向外呼/入局精细隔离需在路由匹配与中继选择阶段引入呼入租户上下文，当前以租户 SIP 域名分机鉴权 +
  Console 数据隔离为基础，建议一个租户独立域名/中继进一步隔离。
- 租户级配额/计费、租户自助注销/删除、租户管理员用户名下的通知/公告拆分尚未实现。

## 8. 测试与验证

- `cargo test --offline --lib console::handlers::tenants::tests`：平台管理员判定与平台接口 403、创建租户+管理员+
  `organisation_admin` 角色、注册申请提交/重复提交拒绝/审核通过建租户/重复审核 400、禁用租户登录拒绝与启用恢复。
- `cargo test --offline --lib console::handlers::setting::tests::tenant_admin_role_isolation_and_no_privilege_escalation`：
  租户管理员无法创建 superuser/staff、无法使用 `system` 权限组、自定义角色归属租户、角色列表不含 `superadmin`、
  无法分配 `superadmin` 角色。
- `cargo test --offline --lib proxy::user_extension::tests`：同分机号跨租户 fail-closed、sip_domain 选定租户、
  禁用租户分机登录拒绝。
- 既有 console/role/model 测试全量回归；`scripts/check_static_discipline.py` 等静态门禁保持不变通过。
