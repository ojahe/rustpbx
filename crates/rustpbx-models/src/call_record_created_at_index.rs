use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let table = super::call_record::Entity;
        let col_created_at = super::call_record::Column::CreatedAt;

        // Bare index on created_at. The other time index on this table is
        // (started_at, direction); queries that filter on created_at alone
        // (the per-agent status fallback scan and any retention/archive
        // sweeps) could not use it and degenerated into full table scans —
        // 12s+ wall time once the table holds more than a few thousand
        // wide (TEXT-column) rows.
        if !manager
            .has_index(
                "rustpbx_call_records",
                "idx_rustpbx_call_records_created_at",
            )
            .await?
        {
            manager
                .create_index(
                    Index::create()
                        .name("idx_rustpbx_call_records_created_at")
                        .table(table)
                        .col(col_created_at)
                        .if_not_exists()
                        .to_owned(),
                )
                .await?;
        }

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let table = super::call_record::Entity;

        if manager
            .has_index(
                "rustpbx_call_records",
                "idx_rustpbx_call_records_created_at",
            )
            .await?
        {
            manager
                .drop_index(
                    Index::drop()
                        .name("idx_rustpbx_call_records_created_at")
                        .table(table)
                        .to_owned(),
                )
                .await?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {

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
    use crate::migration::Migrator;
    use sea_orm::{ConnectionTrait, Database};
    use sea_orm_migration::{MigrationTrait, MigratorTrait, SchemaManager};

    const TABLE: &str = "rustpbx_call_records";
    const INDEX: &str = "idx_rustpbx_call_records_created_at";
    const MIGRATION: &str = "call_record_created_at_index";
    const PREVIOUS_MIGRATION: &str = "ai_settings";

    /// Migrations registered up to this one (inclusive or exclusive). Newer
    /// migrations keep being appended to `Migrator::migrations()`; these tests
    /// only exercise this migration as the tail of the chain.
    fn migrations_up_to(include_target: bool) -> Vec<Box<dyn MigrationTrait>> {
        let all = Migrator::migrations();
        let position = match all.iter().position(|migration| migration.name() == MIGRATION) {
            Some(position) => position,
            None => panic!("migration {MIGRATION} is not registered"),
        };
        let end = if include_target { position + 1 } else { position };
        all.into_iter().take(end).collect()
    }

    struct LegacyMigrator;

    #[async_trait::async_trait]
    impl MigratorTrait for LegacyMigrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            migrations_up_to(false)
        }
    }

    struct UpToTargetMigrator;

    #[async_trait::async_trait]
    impl MigratorTrait for UpToTargetMigrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            migrations_up_to(true)
        }
    }

    #[tokio::test]
    async fn rolls_back_only_the_created_at_index_after_manual_creation() {
        let db = Database::connect("sqlite::memory:").await.must();
        let manager = SchemaManager::new(&db);
        LegacyMigrator::up(&db, None).await.must();
        db.execute_unprepared(
            "CREATE INDEX idx_rustpbx_call_records_created_at ON rustpbx_call_records (created_at)",
        )
        .await
        .must();
        UpToTargetMigrator::up(&db, Some(1)).await.must();
        assert!(
            UpToTargetMigrator::get_pending_migrations(&db)
                .await
                .must()
                .is_empty()
        );

        UpToTargetMigrator::down(&db, Some(1)).await.must();
        let pending = UpToTargetMigrator::get_pending_migrations(&db)
            .await
            .must();
        let pending_names: Vec<_> = pending.iter().map(|migration| migration.name()).collect();
        assert_eq!(pending_names, [MIGRATION]);
        assert!(
            UpToTargetMigrator::get_migration_models(&db)
                .await
                .must()
                .iter()
                .any(|migration| migration.version == PREVIOUS_MIGRATION)
        );
        assert!(!manager.has_index(TABLE, INDEX).await.must());

        UpToTargetMigrator::up(&db, Some(1)).await.must();
        assert!(manager.has_index(TABLE, INDEX).await.must());
        assert!(
            UpToTargetMigrator::get_pending_migrations(&db)
                .await
                .must()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn rolls_back_the_created_at_migration_when_the_index_is_already_absent() {
        let db = Database::connect("sqlite::memory:").await.must();
        UpToTargetMigrator::up(&db, None).await.must();
        db.execute_unprepared("DROP INDEX idx_rustpbx_call_records_created_at")
            .await
            .must();

        UpToTargetMigrator::down(&db, Some(1)).await.must();
        let pending = UpToTargetMigrator::get_pending_migrations(&db)
            .await
            .must();
        let pending_names: Vec<_> = pending.iter().map(|migration| migration.name()).collect();
        assert_eq!(pending_names, [MIGRATION]);
    }
}
