use sea_orm::entity::prelude::*;
use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{
    big_integer, string_len, string_len_null, text, timestamp_with_time_zone as timestamp,
};
use sea_orm_migration::sea_query::ColumnDef;
use serde::Serialize;

/// Per-tenant console branding: site name, login title, logo/icon URLs,
/// theme color, footer, login background and custom CSS. `domains` is an
/// optional comma-separated list of display hostnames (never used for
/// authentication).
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize)]
#[sea_orm(table_name = "rustpbx_tenant_branding")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = true)]
    pub id: i64,
    #[sea_orm(unique)]
    pub tenant_id: i64,
    pub site_name: String,
    pub login_title: String,
    pub logo_url: String,
    pub logo_mini_url: String,
    pub favicon_url: String,
    pub primary_color: String,
    pub footer_text: String,
    pub login_background_url: String,
    pub custom_css: String,
    pub domains: String,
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
                    .col(string_len(Column::SiteName, 128).not_null().default(""))
                    .col(string_len(Column::LoginTitle, 256).not_null().default(""))
                    .col(string_len(Column::LogoUrl, 512).not_null().default(""))
                    .col(string_len(Column::LogoMiniUrl, 512).not_null().default(""))
                    .col(string_len(Column::FaviconUrl, 512).not_null().default(""))
                    .col(string_len(Column::PrimaryColor, 64).not_null().default(""))
                    .col(string_len(Column::FooterText, 512).not_null().default(""))
                    .col(string_len(Column::LoginBackgroundUrl, 512).not_null().default(""))
                    .col(text(Column::CustomCss).not_null().default(""))
                    .col(string_len(Column::Domains, 1024).not_null().default(""))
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
