use sea_orm::entity::prelude::*;
use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{
    big_integer, string_len_null, timestamp_with_time_zone as timestamp,
};
use sea_orm_migration::sea_query::ColumnDef;
use serde::Serialize;

/// Per-tenant AI provider selection. The selectable providers (including their
/// endpoints and API keys) live in the server configuration (`[ai]`); this
/// table only stores which named provider/model/voice the tenant picked. A
/// NULL column means "use the server default".
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize)]
#[sea_orm(table_name = "rustpbx_tenant_ai_settings")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = true)]
    pub id: i64,
    #[sea_orm(unique)]
    pub tenant_id: i64,
    pub llm_provider: Option<String>,
    pub llm_model: Option<String>,
    pub stt_provider: Option<String>,
    pub stt_model: Option<String>,
    pub tts_provider: Option<String>,
    pub tts_voice: Option<String>,
    pub updated_at: DateTimeUtc,
    pub updated_by: Option<String>,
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
                    .col(big_integer(Column::TenantId).not_null().unique_key())
                    .col(string_len_null(Column::LlmProvider, 128))
                    .col(string_len_null(Column::LlmModel, 128))
                    .col(string_len_null(Column::SttProvider, 128))
                    .col(string_len_null(Column::SttModel, 128))
                    .col(string_len_null(Column::TtsProvider, 128))
                    .col(string_len_null(Column::TtsVoice, 128))
                    .col(timestamp(Column::UpdatedAt).not_null())
                    .col(string_len_null(Column::UpdatedBy, 128))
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
