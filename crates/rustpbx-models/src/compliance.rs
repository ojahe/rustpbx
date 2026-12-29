use sea_orm::entity::prelude::*;
use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{
    big_integer, boolean, string_len, string_len_null,
    timestamp_with_time_zone as timestamp,
};
use sea_orm_migration::sea_query::ColumnDef;
use serde::Serialize;

/// Tenant-wide compliance policy: outbound destination/source country
/// restrictions plus CDR retention and legal hold.
///
/// Country lists are stored as comma-separated ISO-3166 alpha-2 codes (as
/// returned by libphonenumber, e.g. `CN,US`). Empty list = no restriction.
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize)]
#[sea_orm(table_name = "rustpbx_compliance_policies")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = true)]
    pub id: i64,
    #[sea_orm(unique)]
    pub tenant_id: i64,
    pub allowed_destination_countries: String,
    pub denied_destination_countries: String,
    pub denied_source_countries: String,
    /// Delete CDRs older than this many days; 0 keeps them forever.
    pub retention_days: i64,
    /// When true, retention purges and manual CDR deletion are blocked for
    /// this tenant until the hold is lifted.
    pub legal_hold: bool,
    pub updated_at: DateTimeUtc,
    pub updated_by: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

/// Parse a comma-separated country-code list into trimmed, upper-cased,
/// deduplicated codes.
pub fn parse_country_list(input: &str) -> Vec<String> {
    let mut out: Vec<String> = input
        .split(',')
        .map(|value| value.trim().to_ascii_uppercase())
        .filter(|value| !value.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Normalized storage form of a country list.
pub fn format_country_list(values: &[String]) -> String {
    let mut normalized: Vec<String> = values
        .iter()
        .map(|value| value.trim().to_ascii_uppercase())
        .filter(|value| !value.is_empty())
        .collect();
    normalized.sort();
    normalized.dedup();
    normalized.join(",")
}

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
                    .col(string_len(Column::AllowedDestinationCountries, 512).not_null().default(""))
                    .col(string_len(Column::DeniedDestinationCountries, 512).not_null().default(""))
                    .col(string_len(Column::DeniedSourceCountries, 512).not_null().default(""))
                    .col(big_integer(Column::RetentionDays).not_null().default(0))
                    .col(boolean(Column::LegalHold).not_null().default(false))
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
