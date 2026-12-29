//! Cluster-wide ownership leases (`cluster_leases`).
//!
//! Generic key → owner lease rows with an expiry timestamp, used for
//! cross-node ownership such as trunk registration (`trunk_lease:{trunk}`).
//! Owning nodes renew the row while alive; other nodes take over once
//! `expires_at_ms` has passed.

use sea_orm::entity::prelude::*;
use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "cluster_leases")]
pub struct Model {
    /// Lease key, e.g. `trunk_lease:{trunk_name}`.
    #[sea_orm(primary_key, auto_increment = false)]
    pub lease_key: String,
    /// Node that currently owns the lease.
    pub owner_node: String,
    /// Fencing token bumped on every ownership change.
    pub epoch: i64,
    /// Unix epoch milliseconds after which the lease may be taken over.
    pub expires_at_ms: i64,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Entity)
                    .if_not_exists()
                    .col(string(Column::LeaseKey).string_len(191).primary_key())
                    .col(string(Column::OwnerNode).string_len(128))
                    .col(big_integer(Column::Epoch))
                    .col(big_integer(Column::ExpiresAtMs))
                    .col(
                        timestamp_with_time_zone(Column::UpdatedAt)
                            .default(Expr::current_timestamp()),
                    )
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .table(Entity)
                    .name("idx_cluster_leases_expires")
                    .col(Column::ExpiresAtMs)
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Entity).to_owned())
            .await
    }
}
