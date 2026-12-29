# 备份与恢复（PostgreSQL / SQLite）与演练

> 更新：2026-12-28。本文给出生产备份/恢复的最低流程、可重复演练脚本
> `scripts/backup_restore_drill.sh` 的用法、最近一次演练证据与边界。
> 备份目标（对象存储/异地副本/保留周期）与凭据由部署方决定；不在仓库中填写真实值。

## 1. 备份

### 1.1 PostgreSQL（推荐生产）

```bash
# 逻辑备份（custom format，支持选择性/并行恢复）
pg_dump -Fc --no-owner -h <host> -p <port> -U <user> -d <db> -f rustpbx-$(date +%F-%H%M).dump
# 恢复（到空库/新库）
createdb -h <host> -p <port> -U <user> <db_new>
pg_restore --no-owner --exit-on-error -h <host> -p <port> -U <user> -d <db_new> rustpbx-2026-12-27-1200.dump
```

- 备份期间保持迁移表（`seaql_migrations`）与业务表一致：应用启动时自动迁移，恢复后新版本可继续迁移。
- 大规模部署可改用物理备份/云快照；但必须定期做一次 **逻辑备份 → 恢复到空库 → 冷启动验证**
  （见 §3 演练脚本），否则无法证明备份可用。
- `pg_dump` 版本应与服务端主版本匹配或更高；本仓库演练使用 PostgreSQL 17（`postgres:17-alpine`）。

### 1.2 SQLite

- 停写或 `PRAGMA wal_checkpoint(TRUNCATE)` 后拷贝主库文件；若使用 WAL 模式，需同时保留
  `-wal`/`-shm` 或在 checkpoint 后只拷主库。
- 恢复后首次启动会重新执行未应用的迁移。

### 1.3 非数据库资产

- 录音、转写/摘要、sipflow 归档：按存储后端（本地目录/对象存储）分别做生命周期备份与
  校验（文件数与总大小、抽样可下载）；与 CDR `recording_url` 的引用保持一致。
- 配置与密钥：配置文件与证书走独立备份；密钥仅通过 `env:`/`file:`/`vault:`/`kms:` 引用，
  备份文件需按密钥等级加密保管（见 `docs/production-secrets-and-rotation_zh.md`）。

## 2. 升级前检查与回滚

1. 新二进制执行 `rustpbx --conf <cfg> --check-config`（校验配置、端口占用与生产加固告警）。
2. 确认 `[cipher]`/数据库迁移与密钥引用可解析；先完成一次 §1 的数据库备份。
3. 保留旧二进制与旧配置一份；回滚时恢复旧二进制、旧配置与升级前备份（若新版本已执行不可逆迁移，
   必须同时回滚数据库到备份）。
4. 滚动升级见 `docs/rolling-handover.md` 与 `docs/cluster-multi-node_zh.md`（先排空节点，
   再替换二进制，健康检查通过后继续下一节点）。

## 3. 备份/恢复演练脚本

```bash
# 宿主执行（需要 Python 3 + Docker CLI；--bin-dir 指向 Linux release 包目录）
scripts/backup_restore_drill.sh \
  --bin-dir E:/rustpbx-build/dist/rustpbx-ubuntu24-x86_64 \
  --image rustpbx-u24-test:local \
  --pg-image postgres:17-alpine \
  --network rustpbx-it-net \
  --workdir E:/rustpbx-build/backup-work/run \
  --report E:/rustpbx-build/backup-work/run/report.json
```

脚本行为（全部使用临时容器与唯一资源名，退出时清理容器；缺 `templates`/`locales`/`static`
自动从 `--bin-dir` 拷贝到工作目录，与发布包布局一致）：

1. 启动临时 PostgreSQL 容器（`postgres:17-alpine`，仅 `rustpbx-it-net` 内可见）与
   `rustpbx` 容器（`--bin-dir` 的 release 二进制，`database_url` 指向该 PG，Console 引导管理员，
   内存用户 `alice`，AMI 允许回环 + RFC1918）。
2. 通过 Console 登录（CSRF Cookie + 表单）调用 `PUT /api/extensions` 创建分机 `1001`
   （`display_name`/`sip_password`/`notes`）；记录 `seaql_migrations` 行数、`public` 表数、
   用户行与该分机行（备份前状态）。
3. `docker exec pg_dump -Fc` 导出到宿主工作目录（`backup.dump`）。
4. 停止 `rustpbx` 容器；`DROP DATABASE ... WITH (FORCE)` → `createdb` 空库；
   `docker exec pg_restore --no-owner --exit-on-error` 从标准输入恢复备份。
5. 断言恢复后表数、迁移数、用户数与分机行与备份前完全一致；冷启动第二个 `rustpbx` 容器
   （全新进程），断言健康检查通过、Console API 能检索到恢复的 `1001`
   （`POST /api/extensions` 查询返回该行），再创建 `1002` 并断言落库、迁移数保持稳定
   （未重复执行迁移）。

## 4. 演练证据（2026-12-28）

- 命令：`python scripts/backup_restore_drill.py --bin-dir ... --report E:\rustpbx-build\backup-work\run3\report.json`
  （宿主 Windows 10，Docker Server 20.10.12，应用镜像 `rustpbx-u24-test:local`，
  PG 镜像 `postgres:17-alpine` / PostgreSQL 17.12）。
- 结果：`passed: true`，12/12 断言 PASS，`stamp=20261228-082715`，备份文件 83261 字节：
  - `pg_ready`、`app_healthy_initial`、`extension_created`（`{"id":1,"status":"ok"}`）；
  - `pre_backup_db_state`：`tables=32, migrations=48, users=1`，分机行
    `1001|Backup Drill A|created-by-backup-drill-20261228-082715`；
  - `backup_dump_created`（83261 字节）、`database_dropped`（`remaining_public_tables=0`）、
    `restore_succeeded`（exit 0）；
  - `restored_data_matches`：`tables=32/32, migrations=48/48, users=1/1`，分机行一致；
  - `app_healthy_after_restore`、`restored_extension_visible_via_api`（status 200 返回 `1001`）、
    `write_after_restore_persisted`（创建 `1002` 成功）、
    `migrations_stable_after_restore_boot`（`48/48`）。
- 证据文件（构建机保留，不入库）：`E:\rustpbx-build\backup-work\run3\{report.json,backup.dump,create_extension.json,pg_restore.log}`。
- 修复记录：首轮演练 Console 登录 GET 返回 500，容器日志显示模板与 locale 缺失
  （`template "console/login.html" does not exist`、`cannot read locales/en.toml`）；脚本改为启动前
  从 `--bin-dir` 拷贝 `templates/`、`locales/`、`static/` 到工作目录，之后全部通过
  （部署发布包时必须把这三个目录放在进程工作目录旁，或通过配置指向它们）。

## 5. 边界与建议

- 本演练验证的是 **逻辑备份可恢复、恢复后数据一致、可冷启动并继续写入/迁移**；不替代
  异地/离线备份、加密保管与定期 RTO/RPO 目标演练。
- SQLite 备份未包含在该脚本中（按 §1.2 方式拷贝文件即可）；对象存储备份/恢复未包含。
- 生产建议：每日全量 `pg_dump -Fc` + 持续 WAL 归档（如需 PITR），每季度至少执行一次本脚本
  等价的恢复演练并记录耗时与结果。
