//! Row-level tenant isolation for the pre-existing console business tables.
//!
//! Every tenant-owned console business row carries an explicit `tenant_id`
//! (BIGINT, NOT NULL, default 1 = platform tenant for rows written before tenancy
//! existed). Runtime / derived / platform-global tables are intentionally left
//! untouched and are documented in `docs/open-source-integration-plan_zh.md`
//! §8.8:
//!
//! - `presence_states`, `rustpbx_frequency_limits`, `rustpbx_banned_ips`,
//!   `cluster_sessions`, `rustpbx_runtime_snapshots`, `rustpbx_cdr_daily` are
//!   process/runtime state or derived aggregates, not tenant-owned rows;
//! - `config_entries` and `system_notifications` are platform configuration /
//!   announcements written by the server runtime without a tenant context;
//! - `rustpbx_roles` / `rustpbx_role_permissions` / `rustpbx_user_roles` are
//!   global RBAC definitions linked to tenant-scoped users.
//!
//! The same migration makes sure the control-plane audit tables exist
//! (`IF NOT EXISTS`; `rustpbx-tenant`'s `ensure_schema` is idempotent and
//! shares these tables), so console mutations can write their audit row in the
//! same database transaction as the business write even when the control-plane
//! store was not attached (e.g. unit tests).

use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, ColumnDef, Index};

/// Platform tenant id. Rows that predate row-level tenancy belong to it.
pub const PLATFORM_TENANT_ID: i64 = 1;

/// Console business tables that receive row-level tenant ownership.
pub const TENANT_SCOPED_TABLES: &[&str] = &[
    "rustpbx_users",
    "rustpbx_departments",
    "rustpbx_extensions",
    "rustpbx_extension_departments",
    "rustpbx_sip_trunks",
    "rustpbx_routes",
    "rustpbx_call_records",
];

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in TENANT_SCOPED_TABLES {
            if !manager.has_column(table, "tenant_id").await? {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new(*table))
                            .add_column(
                                ColumnDef::new(Alias::new("tenant_id"))
                                    .big_integer()
                                    .not_null()
                                    .default(PLATFORM_TENANT_ID),
                            )
                            .to_owned(),
                    )
                    .await?;
            }
            manager
                .create_index(
                    Index::create()
                        .name(format!("idx_{}_tenant_id", table.replace('-', "_")))
                        .table(Alias::new(*table))
                        .col(Alias::new("tenant_id"))
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
        }

        // Control-plane audit tables (mirrors `rustpbx-tenant`'s schema).
        let conn = manager.get_connection();
        conn.execute_unprepared(
            "CREATE TABLE IF NOT EXISTS control_audit_log (
                id BIGINT PRIMARY KEY,
                tenant_id BIGINT NOT NULL,
                actor TEXT NOT NULL,
                action TEXT NOT NULL,
                resource TEXT NOT NULL,
                detail TEXT NOT NULL,
                created_at BIGINT NOT NULL
            )",
        )
        .await?;
        conn.execute_unprepared(
            "CREATE INDEX IF NOT EXISTS idx_control_audit_tenant_created
             ON control_audit_log (tenant_id, created_at)",
        )
        .await?;
        conn.execute_unprepared(
            "CREATE TABLE IF NOT EXISTS control_id_seq (
                name TEXT PRIMARY KEY,
                value BIGINT NOT NULL
            )",
        )
        .await?;
        conn.execute_unprepared(
            "INSERT INTO control_id_seq (name, value)
             SELECT 'audit_log', 0
             WHERE NOT EXISTS (SELECT 1 FROM control_id_seq WHERE name = 'audit_log')",
        )
        .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for table in TENANT_SCOPED_TABLES {
            let index_name = format!("idx_{}_tenant_id", table.replace('-', "_"));
            if manager.has_index(table, &index_name).await? {
                manager
                    .drop_index(
                        Index::drop()
                            .name(index_name)
                            .table(Alias::new(*table))
                            .to_owned(),
                    )
                    .await?;
            }
            if manager.has_column(table, "tenant_id").await? {
                manager
                    .alter_table(
                        Table::alter()
                            .table(Alias::new(*table))
                            .drop_column(Alias::new("tenant_id"))
                            .to_owned(),
                    )
                    .await?;
            }
        }
        Ok(())
    }
}
