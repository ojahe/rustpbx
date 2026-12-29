//! Cluster dialog snapshots (`cluster_dialog_snapshots`).
//!
//! Cross-node failover Stage A storage: each node periodically publishes a
//! recoverable snapshot of every active call it hosts (dialog identities,
//! negotiated media endpoints, call metadata, expiry).  Rows are keyed by the
//! canonical call/session id; the owning node refreshes them while the call
//! is alive and removes them when it ends.  If a node dies without cleaning
//! up, `expires_at_ms` marks the row reclaimable and other nodes can sweep it.

use sea_orm::entity::prelude::*;
use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "cluster_dialog_snapshots")]
pub struct Model {
    /// Canonical proxy session id / SIP Call-ID.
    #[sea_orm(primary_key, auto_increment = false)]
    pub call_id: String,
    /// Owning node id (`addr:sip_port` or `local`).
    pub node_id: String,
    /// JSON-encoded dialog snapshot payload.
    pub payload: String,
    /// Unix epoch milliseconds when the snapshot was last refreshed.
    pub updated_at_ms: i64,
    /// Unix epoch milliseconds after which the snapshot is considered stale.
    pub expires_at_ms: i64,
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
                    .col(string(Column::CallId).string_len(191).primary_key())
                    .col(string(Column::NodeId).string_len(128))
                    .col(text(Column::Payload))
                    .col(big_integer(Column::UpdatedAtMs))
                    .col(big_integer(Column::ExpiresAtMs))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .table(Entity)
                    .name("idx_cluster_dialog_snapshots_node")
                    .col(Column::NodeId)
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .table(Entity)
                    .name("idx_cluster_dialog_snapshots_expires")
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
