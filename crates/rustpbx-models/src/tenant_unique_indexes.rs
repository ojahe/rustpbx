//! Tenant-scoped uniqueness for console business tables.
//!
//! The original migrations declared global uniqueness on
//! `rustpbx_users.{email,username}`, `rustpbx_departments.name`,
//! `rustpbx_extensions.extension`, `rustpbx_routes.name` and
//! `rustpbx_call_records.call_id`. Once rows carry a `tenant_id`, two tenants
//! must be allowed to use the same email/extension/route name/call id, so the
//! unique constraints become composite `(tenant_id, <column>)` indexes.
//!
//! Fresh databases get the composite indexes from this migration; for
//! PostgreSQL installations created with the earlier inline `UNIQUE`
//! constraints the old named constraints are dropped first. SQLite databases
//! created by the earlier migration keep their inline auto-index (SQLite
//! cannot drop a table constraint in place); fresh SQLite databases (and every
//! test database) start from the updated base migration and only get the
//! composite indexes.

use sea_orm::{ConnectionTrait, DbBackend};
use sea_orm_migration::prelude::*;
use sea_orm_migration::sea_query::{Alias, Index};

/// (table, legacy unique index to drop, new composite unique index)
const COMPOSITE_INDEXES: &[(&str, Option<&str>, &str)] = &[
    (
        "rustpbx_extensions",
        Some("idx_rustpbx_extensions_extension"),
        "uq_rustpbx_extensions_tenant_extension",
    ),
    (
        "rustpbx_routes",
        Some("idx_rustpbx_routes_name"),
        "uq_rustpbx_routes_tenant_name",
    ),
    (
        "rustpbx_call_records",
        Some("idx_rustpbx_call_records_call_id"),
        "uq_rustpbx_call_records_tenant_call_id",
    ),
    (
        "rustpbx_departments",
        None,
        "uq_rustpbx_departments_tenant_name",
    ),
];

/// Composite index name -> (table, second column)
const COMPOSITE_COLUMNS: &[(&str, &str, &str)] = &[
    (
        "uq_rustpbx_extensions_tenant_extension",
        "rustpbx_extensions",
        "extension",
    ),
    (
        "uq_rustpbx_routes_tenant_name",
        "rustpbx_routes",
        "name",
    ),
    (
        "uq_rustpbx_call_records_tenant_call_id",
        "rustpbx_call_records",
        "call_id",
    ),
    (
        "uq_rustpbx_departments_tenant_name",
        "rustpbx_departments",
        "name",
    ),
    (
        "uq_rustpbx_users_tenant_email",
        "rustpbx_users",
        "email",
    ),
    (
        "uq_rustpbx_users_tenant_username",
        "rustpbx_users",
        "username",
    ),
];

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if manager.get_database_backend() == DbBackend::Postgres {
            // Inline UNIQUE constraints created by the original base migration.
            let conn = manager.get_connection();
            for constraint in ["rustpbx_users_email_key", "rustpbx_users_username_key"] {
                conn.execute_unprepared(&format!(
                    "ALTER TABLE rustpbx_users DROP CONSTRAINT IF EXISTS {constraint}"
                ))
                .await?;
            }
        }

        for (table, legacy_index, _) in COMPOSITE_INDEXES {
            if let Some(legacy_index) = legacy_index {
                if manager.has_index(table, legacy_index).await? {
                    manager
                        .drop_index(
                            Index::drop()
                                .name(*legacy_index)
                                .table(Alias::new(*table))
                                .to_owned(),
                        )
                        .await?;
                }
            }
        }

        for (index_name, table, column) in COMPOSITE_COLUMNS {
            if !manager.has_table(*table).await? {
                continue;
            }
            manager
                .create_index(
                    Index::create()
                        .name(*index_name)
                        .table(Alias::new(*table))
                        .col(Alias::new("tenant_id"))
                        .col(Alias::new(*column))
                        .unique()
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        for (index_name, table, _) in COMPOSITE_COLUMNS {
            if manager.has_index(table, index_name).await? {
                manager
                    .drop_index(
                        Index::drop()
                            .name(*index_name)
                            .table(Alias::new(*table))
                            .to_owned(),
                    )
                    .await?;
            }
        }
        // Restore the legacy global unique indexes for tables that had them.
        for (table, column, legacy_index) in [
            (
                "rustpbx_extensions",
                "extension",
                "idx_rustpbx_extensions_extension",
            ),
            ("rustpbx_routes", "name", "idx_rustpbx_routes_name"),
            (
                "rustpbx_call_records",
                "call_id",
                "idx_rustpbx_call_records_call_id",
            ),
        ] {
            if !manager.has_index(table, legacy_index).await? {
                manager
                    .create_index(
                        Index::create()
                            .name(legacy_index)
                            .table(Alias::new(table))
                            .col(Alias::new(column))
                            .unique()
                            .if_not_exists()
                            .to_owned(),
                    )
                    .await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::{ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement};

    trait Must<T> {
        fn must(self) -> T;
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }

    async fn index_exists(db: &DatabaseConnection, table: &str, index: &str) -> bool {
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = ? AND name = ?",
                [table.into(), index.into()],
            ))
            .await
            .must();
        !rows.is_empty()
    }

    #[tokio::test]
    async fn composite_unique_indexes_allow_same_key_per_tenant() {
        let db = Database::connect("sqlite::memory:").await.must();
        crate::migration::Migrator::up(&db, None).await.must();
        assert!(index_exists(&db, "rustpbx_users", "uq_rustpbx_users_tenant_email").await);
        assert!(index_exists(&db, "rustpbx_extensions", "uq_rustpbx_extensions_tenant_extension").await);
        assert!(index_exists(&db, "rustpbx_routes", "uq_rustpbx_routes_tenant_name").await);
        assert!(index_exists(&db, "rustpbx_call_records", "uq_rustpbx_call_records_tenant_call_id").await);
        assert!(index_exists(&db, "rustpbx_departments", "uq_rustpbx_departments_tenant_name").await);
        // The legacy global unique indexes no longer exist.
        assert!(!index_exists(&db, "rustpbx_extensions", "idx_rustpbx_extensions_extension").await);
        assert!(!index_exists(&db, "rustpbx_routes", "idx_rustpbx_routes_name").await);
        assert!(!index_exists(&db, "rustpbx_call_records", "idx_rustpbx_call_records_call_id").await);

        db.execute_unprepared(
            "INSERT INTO rustpbx_users (tenant_id, email, username, password_hash) \
             VALUES (2, 'same@example.com', 'same', 'x'), (3, 'same@example.com', 'same', 'x')",
        )
        .await
        .must();
        let duplicate_same_tenant = db
            .execute_unprepared(
                "INSERT INTO rustpbx_users (tenant_id, email, username, password_hash) \
                 VALUES (2, 'same@example.com', 'other', 'x')",
            )
            .await;
        assert!(duplicate_same_tenant.is_err(), "same tenant email must stay unique");
    }
}
