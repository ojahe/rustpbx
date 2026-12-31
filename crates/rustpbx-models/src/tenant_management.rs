//! Tenant registry and tenant registration requests.
//!
//! `control_tenant` is shared with `rustpbx-tenant`'s control-plane store
//! (SQL via `sqlx::AnyPool`): the console manages tenants through SeaORM while
//! the control plane issues tokens for them. Both sides agree on the same
//! columns; `control_id_seq` serialises tenant ids.
//!
//! `control_tenant_registration` holds public self-service tenant signup
//! requests (modeled after hellory's `sys_register` review flow). A request
//! stays `pending` until a platform administrator approves or rejects it. On
//! approval the tenant, its first administrator account and the
//! `organisation_admin` role assignment are created atomically and the
//! request is linked to the created tenant (`tenant_id`).

use sea_orm::entity::prelude::*;
use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{
    big_integer, big_integer_null, string_len, string_len_null,
    timestamp_with_time_zone as timestamp, timestamp_with_time_zone_null as timestamp_null,
};
use sea_orm_migration::sea_query::{Alias, ColumnDef, Index};
use serde::{Deserialize, Serialize};

pub const PLATFORM_TENANT_ID: i64 = 1;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "control_tenant")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i64,
    pub name: String,
    /// `platform` or `organisation`.
    pub kind: String,
    /// `active` or `disabled`.
    pub status: String,
    /// Optional SIP domain that selects this tenant during SIP
    /// authentication (e.g. `acme.rustpbx.com`). Unique when present.
    pub sip_domain: Option<String>,
    /// Milliseconds since the Unix epoch (control-plane convention).
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl Model {
    pub fn is_platform(&self) -> bool {
        self.id == PLATFORM_TENANT_ID || self.kind == "platform"
    }

    pub fn is_active(&self) -> bool {
        self.status != "disabled"
    }
}

/// Self-service tenant registration request awaiting review.
pub mod registration {
    use sea_orm::entity::prelude::*;
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
    #[sea_orm(table_name = "control_tenant_registration")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = true)]
        pub id: i64,
        /// Requested tenant / organisation name.
        pub name: String,
        pub admin_username: String,
        pub admin_email: String,
        /// Argon2 hash of the requested administrator password. Cleared once
        /// the request is approved or rejected.
        pub password_hash: String,
        pub sip_domain: Option<String>,
        /// `pending`, `approved` or `rejected`.
        pub status: String,
        pub review_note: Option<String>,
        pub reviewed_by: Option<String>,
        pub reviewed_at: Option<DateTimeUtc>,
        /// Tenant created on approval.
        pub tenant_id: Option<i64>,
        pub created_at: DateTimeUtc,
        pub updated_at: DateTimeUtc,
    }

    impl Model {
        pub fn is_pending(&self) -> bool {
            self.status == "pending"
        }
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("control_tenant"))
                    .if_not_exists()
                    .col(
                        ColumnDef::new(Alias::new("id"))
                            .big_integer()
                            .not_null()
                            .primary_key(),
                    )
                    .col(string_len(Alias::new("name"), 200).not_null())
                    .col(string_len(Alias::new("kind"), 32).not_null())
                    .col(
                        string_len(Alias::new("status"), 32)
                            .not_null()
                            .default("active"),
                    )
                    .col(string_len_null(Alias::new("sip_domain"), 200))
                    .col(big_integer(Alias::new("created_at")).not_null().default(0))
                    .col(big_integer(Alias::new("updated_at")).not_null().default(0))
                    .to_owned(),
            )
            .await?;

        if !manager.has_column("control_tenant", "sip_domain").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(Alias::new("control_tenant"))
                        .add_column(string_len_null(Alias::new("sip_domain"), 200))
                        .to_owned(),
                )
                .await?;
        }

        manager
            .create_index(
                Index::create()
                    .name("uq_control_tenant_sip_domain")
                    .table(Alias::new("control_tenant"))
                    .col(Alias::new("sip_domain"))
                    .unique()
                    .if_not_exists()
                    .to_owned(),
            )
            .await?;

        let conn = manager.get_connection();
        conn.execute_unprepared(
            "INSERT INTO control_tenant (id, name, kind, status, created_at, updated_at)
             SELECT 1, 'platform', 'platform', 'active', 0, 0
             WHERE NOT EXISTS (SELECT 1 FROM control_tenant WHERE id = 1)",
        )
        .await?;

        conn.execute_unprepared(
            "CREATE TABLE IF NOT EXISTS control_id_seq (
                name TEXT PRIMARY KEY,
                value BIGINT NOT NULL
            )",
        )
        .await?;
        for (name, initial) in [("audit_log", 0_i64), ("tenant", 1_i64)] {
            conn.execute_unprepared(&format!(
                "INSERT INTO control_id_seq (name, value)
                 SELECT '{name}', {initial}
                 WHERE NOT EXISTS (SELECT 1 FROM control_id_seq WHERE name = '{name}')"
            ))
            .await?;
        }

        manager
            .create_table(
                Table::create()
                    .table(registration::Entity)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(Alias::new("id"))
                            .big_integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(string_len(Alias::new("name"), 200).not_null())
                    .col(string_len(Alias::new("admin_username"), 150).not_null())
                    .col(string_len(Alias::new("admin_email"), 320).not_null())
                    .col(string_len(Alias::new("password_hash"), 512).not_null())
                    .col(string_len_null(Alias::new("sip_domain"), 200))
                    .col(
                        string_len(Alias::new("status"), 32)
                            .not_null()
                            .default("pending"),
                    )
                    .col(string_len_null(Alias::new("review_note"), 512))
                    .col(string_len_null(Alias::new("reviewed_by"), 150))
                    .col(timestamp_null(Alias::new("reviewed_at")))
                    .col(big_integer_null(Alias::new("tenant_id")))
                    .col(timestamp(Alias::new("created_at")))
                    .col(timestamp(Alias::new("updated_at")))
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .name("idx_control_tenant_registration_status")
                    .table(registration::Entity)
                    .col(Alias::new("status"))
                    .if_not_exists()
                    .to_owned(),
            )
            .await?;

        // Tenant ownership for custom roles (system roles keep tenant 1).
        if !manager.has_column("rustpbx_roles", "tenant_id").await? {
            manager
                .alter_table(
                    Table::alter()
                        .table(Alias::new("rustpbx_roles"))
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
        // Role names are unique per tenant. Fresh databases create the
        // composite index in the base rbac migration; PostgreSQL databases
        // created earlier carry an inline UNIQUE constraint on the name column
        // that must be dropped. SQLite cannot drop an inline table constraint
        // in place (same limitation as tenant_unique_indexes).
        if manager.get_database_backend() == sea_orm::DbBackend::Postgres {
            manager
                .get_connection()
                .execute_unprepared(
                    "ALTER TABLE rustpbx_roles DROP CONSTRAINT IF EXISTS rustpbx_roles_name_key",
                )
                .await?;
        }
        manager
            .create_index(
                Index::create()
                    .name("uq_rustpbx_roles_tenant_name")
                    .table(Alias::new("rustpbx_roles"))
                    .col(Alias::new("tenant_id"))
                    .col(Alias::new("name"))
                    .unique()
                    .if_not_exists()
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("idx_rustpbx_roles_tenant_id")
                    .table(Alias::new("rustpbx_roles"))
                    .col(Alias::new("tenant_id"))
                    .if_not_exists()
                    .to_owned(),
            )
            .await?;

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(registration::Entity).to_owned())
            .await?;
        Ok(())
    }
}
