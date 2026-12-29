use sea_orm::entity::prelude::*;
use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{
    big_integer, string_len, string_len_null, timestamp_with_time_zone as timestamp,
    timestamp_with_time_zone_null as timestamp_null,
};
use sea_orm_migration::sea_query::ColumnDef;
use serde::Serialize;

/// A WebAuthn credential (passkey) bound to a console user.
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize)]
#[sea_orm(table_name = "rustpbx_passkeys")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = true)]
    pub id: i64,
    #[sea_orm(indexed)]
    pub tenant_id: i64,
    #[sea_orm(indexed)]
    pub user_id: i64,
    /// Base64url-encoded raw credential id (unique across all users).
    #[sea_orm(unique)]
    pub credential_id: String,
    /// Base64-encoded COSE public key bytes as registered by the authenticator.
    pub public_key: String,
    /// Signature counter (monotonic per credential when the authenticator provides one).
    pub sign_count: i64,
    pub aaguid: Option<String>,
    /// Comma-separated authenticator transports hint (usb, nfc, ble, internal).
    pub transports: Option<String>,
    pub name: String,
    pub created_at: DateTimeUtc,
    pub last_used_at: Option<DateTimeUtc>,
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
                    .col(
                        ColumnDef::new(Column::Id)
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(big_integer(Column::TenantId).not_null().default(1))
                    .col(big_integer(Column::UserId).not_null())
                    .col(string_len(Column::CredentialId, 512).not_null().unique_key())
                    .col(string_len(Column::PublicKey, 2048).not_null())
                    .col(big_integer(Column::SignCount).not_null().default(0))
                    .col(string_len_null(Column::Aaguid, 64))
                    .col(string_len_null(Column::Transports, 128))
                    .col(string_len(Column::Name, 128).not_null())
                    .col(timestamp(Column::CreatedAt).not_null())
                    .col(timestamp_null(Column::LastUsedAt))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_rustpbx_passkeys_user_id")
                    .table(Entity)
                    .col(Column::UserId)
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_rustpbx_passkeys_tenant_id")
                    .table(Entity)
                    .col(Column::TenantId)
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Entity).to_owned())
            .await
    }
}
