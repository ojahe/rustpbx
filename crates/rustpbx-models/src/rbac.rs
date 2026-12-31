use sea_orm::Set;
use sea_orm::entity::prelude::*;
use sea_orm_migration::prelude::*;
use sea_orm_migration::schema::{
    big_integer, boolean, string_len, text_null, timestamp_with_time_zone as timestamp,
};
use sea_orm_migration::sea_query::{Alias, ColumnDef, ForeignKeyAction, Index};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "rustpbx_roles")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = true)]
    pub id: i64,
    pub name: String,
    #[sea_orm(nullable)]
    pub description: Option<String>,
    pub is_system: bool,
    /// Owning tenant. System roles live in the platform tenant (`1`) and are
    /// shared read-only with every tenant; custom roles are tenant-private.
    pub tenant_id: i64,
    pub created_at: DateTimeUtc,
    pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(has_many = "role_permission::Entity")]
    RolePermissions,
    #[sea_orm(has_many = "user_role::Entity")]
    UserRoles,
}

impl Related<role_permission::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::RolePermissions.def()
    }
}

impl Related<user_role::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::UserRoles.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}

pub mod role_permission {
    use sea_orm::entity::prelude::*;
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
    #[sea_orm(table_name = "rustpbx_role_permissions")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = true)]
        pub id: i64,
        pub role_id: i64,
        pub resource: String,
        pub action: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::Entity",
            from = "Column::RoleId",
            to = "super::Column::Id"
        )]
        Role,
    }

    impl Related<super::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Role.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub mod user_role {
    use chrono::Utc;
    use sea_orm::ActiveValue::Set;
    use sea_orm::entity::prelude::*;
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
    #[sea_orm(table_name = "rustpbx_user_roles")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = true)]
        pub id: i64,
        pub user_id: i64,
        pub role_id: i64,
        pub created_at: DateTimeUtc,
    }

    impl Model {
        #[allow(clippy::new_ret_no_self)]
        pub fn new(user_id: i64, role_id: i64) -> ActiveModel {
            ActiveModel {
                user_id: Set(user_id),
                role_id: Set(role_id),
                created_at: Set(Utc::now()),
                ..Default::default()
            }
        }
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {
        #[sea_orm(
            belongs_to = "super::Entity",
            from = "Column::RoleId",
            to = "super::Column::Id"
        )]
        Role,
    }

    impl Related<super::Entity> for Entity {
        fn to() -> RelationDef {
            Relation::Role.def()
        }
    }

    impl ActiveModelBehavior for ActiveModel {}
}

pub const SYSTEM_ROLES: &[(&str, &str)] = &[
    ("superadmin", "Super administrator with all permissions"),
    ("admin", "System administrator for day-to-day management"),
    ("supervisor", "Call center supervisor monitoring agents"),
    ("operator", "Operator with view and call control access"),
    ("viewer", "Read-only auditor for compliance"),
    ("ivr_editor", "IVR flow editor"),
    (
        "cc_supervisor",
        "Contact Center Supervisor - can monitor agents and view reports",
    ),
    (
        "cc_manager",
        "Contact Center Manager - can manage agents, skill groups, and monitor",
    ),
    ("wholesale_admin", "Wholesale tenant and billing manager"),
    (
        "wholesale_finance",
        "Wholesale finance role - read all data including costs, no writes",
    ),
    (
        "wholesale_sales",
        "Wholesale sales role - read assigned tenants only",
    ),
    (
        "platform_operator",
        "Platform operator - cross-tenant control-plane operations and call control",
    ),
    (
        "organisation_admin",
        "Organisation (tenant) administrator - manages tenant-scoped console resources",
    ),
];

/// Fine-grained permission bundles ("permission groups").
///
/// Each group is a named, self-contained set of `(resource, action)` console
/// permissions that can be attached to a role as a unit. Custom roles may
/// specify either individual permissions, group names, or both; groups are
/// expanded and de-duplicated when the role is saved.
///
/// The catalog is also returned by `GET /settings/permission-groups` so the
/// admin UI can render grouped checkboxes without hard-coding the list.
pub const PERMISSION_GROUPS: &[(&str, &str, &[(&str, &str)])] = &[
    (
        "extensions",
        "Extensions and departments",
        &[
            ("extensions", "read"),
            ("extensions", "write"),
            ("extensions", "delete"),
            ("departments", "read"),
            ("departments", "write"),
        ],
    ),
    (
        "trunks",
        "SIP trunks",
        &[("trunks", "read"), ("trunks", "write")],
    ),
    (
        "routing",
        "Routing rules",
        &[("routes", "read"), ("routes", "write")],
    ),
    (
        "call_control",
        "Live calls and call control",
        &[
            ("callcontrol", "read"),
            ("callcontrol", "command"),
            ("dashboard", "read"),
            ("sipflow", "read"),
        ],
    ),
    (
        "cdr",
        "CDR records and reports",
        &[
            ("cdr", "read"),
            ("cdr", "write"),
            ("cdr", "delete"),
            ("call_records", "reveal_phone"),
            ("reports", "read"),
        ],
    ),
    (
        "security",
        "Security and audit settings",
        &[("security", "read"), ("security", "write")],
    ),
    (
        "users",
        "Users, roles and departments",
        &[("users", "manage"), ("departments", "read"), ("departments", "write")],
    ),
    (
        "system",
        "System configuration",
        &[("system", "read"), ("system", "write")],
    ),
    (
        "api_control",
        "Control-plane tenants, tokens, audit, billing and campaign scopes",
        &[
            ("tenant", "read"),
            ("tenant", "write"),
            ("token", "read"),
            ("token", "write"),
            ("audit", "read"),
            ("billing", "read"),
            ("billing", "write"),
            ("campaign", "read"),
            ("campaign", "write"),
            ("campaign", "admin"),
            ("flow", "read"),
            ("flow", "write"),
        ],
    ),
];

/// Look up a permission group by name.
pub fn permission_group(name: &str) -> Option<&'static (&'static str, &'static str, &'static [(&'static str, &'static str)])> {
    PERMISSION_GROUPS.iter().find(|(group, _, _)| *group == name)
}

/// Expand permission group names into individual `(resource, action)` pairs.
///
/// Unknown group names are rejected with an error mentioning the offending
/// name so callers can surface a 400 response.
pub fn expand_permission_groups(names: &[String]) -> Result<Vec<(String, String)>, String> {
    let mut expanded = Vec::new();
    for name in names {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((_, _, permissions)) = permission_group(trimmed) else {
            return Err(format!("unknown permission group: {trimmed}"));
        };
        for (resource, action) in *permissions {
            expanded.push(((*resource).to_string(), (*action).to_string()));
        }
    }
    Ok(expanded)
}

pub(crate) const ROLE_PERMISSIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "superadmin",
        &[
            ("system", "read"),
            ("system", "write"),
            ("users", "manage"),
            ("departments", "write"),
            ("extensions", "read"),
            ("extensions", "write"),
            ("extensions", "delete"),
            ("trunks", "read"),
            ("trunks", "write"),
            ("routes", "read"),
            ("routes", "write"),
            ("queues", "read"),
            ("queues", "write"),
            ("queues", "realtime"),
            ("ivr", "read"),
            ("ivr", "write"),
            ("ivr", "publish"),
            ("cdr", "read"),
            ("cdr", "read:recording"),
            ("cdr", "delete"),
            ("cdr", "export"),
            ("calls", "read"),
            ("calls", "control"),
            ("ami", "access"),
            ("voicemail", "read"),
            ("voicemail", "write"),
            ("voicemail", "settings"),
            ("endpoints", "read"),
            ("endpoints", "write"),
            ("endpoints", "reboot"),
            ("wholesale", "read"),
            ("wholesale", "write"),
            ("wholesale", "billing"),
            ("wholesale", "settings"),
            ("metrics", "read"),
            ("diagnostics", "read"),
        ],
    ),
    (
        "admin",
        &[
            ("system", "read"),
            ("users", "manage"),
            ("departments", "write"),
            ("extensions", "read"),
            ("extensions", "write"),
            ("extensions", "delete"),
            ("trunks", "read"),
            ("trunks", "write"),
            ("routes", "read"),
            ("routes", "write"),
            ("queues", "read"),
            ("queues", "write"),
            ("queues", "realtime"),
            ("ivr", "read"),
            ("ivr", "write"),
            ("ivr", "publish"),
            ("cdr", "read"),
            ("cdr", "read:recording"),
            ("cdr", "delete"),
            ("cdr", "export"),
            ("calls", "read"),
            ("calls", "control"),
            ("ami", "access"),
            ("voicemail", "read"),
            ("voicemail", "write"),
            ("voicemail", "settings"),
            ("endpoints", "read"),
            ("endpoints", "write"),
            ("endpoints", "reboot"),
            ("wholesale", "read"),
            ("wholesale", "write"),
            ("wholesale", "billing"),
            ("metrics", "read"),
            ("diagnostics", "read"),
        ],
    ),
    (
        "supervisor",
        &[
            ("extensions", "read"),
            ("queues", "read"),
            ("queues", "write"),
            ("queues", "realtime"),
            ("cdr", "read"),
            ("cdr", "read:recording"),
            ("cdr", "export"),
            ("calls", "read"),
            ("calls", "control"),
            ("voicemail", "read"),
        ],
    ),
    (
        "operator",
        &[
            ("extensions", "read"),
            ("queues", "read"),
            ("queues", "realtime"),
            ("calls", "read"),
            ("calls", "control"),
            ("callcontrol", "read"),
            ("callcontrol", "command"),
            ("dashboard", "read"),
            ("cdr", "read"),
            ("sipflow", "read"),
            ("presence", "read"),
        ],
    ),
    (
        "viewer",
        &[
            ("extensions", "read"),
            ("trunks", "read"),
            ("routes", "read"),
            ("queues", "read"),
            ("ivr", "read"),
            ("cdr", "read"),
            ("cdr", "export"),
            ("voicemail", "read"),
            ("endpoints", "read"),
            ("wholesale", "read"),
        ],
    ),
    ("ivr_editor", &[("ivr", "read"), ("ivr", "write")]),
    (
        "cc_supervisor",
        &[
            ("cc_agent", "read"),
            ("cc_skill_group", "read"),
            ("cc_supervisor", "monitor"),
            ("cc_queue", "realtime"),
            ("cc_reports", "read"),
            ("cc_conference", "read"),
        ],
    ),
    (
        "cc_manager",
        &[
            ("cc_agent", "read"),
            ("cc_agent", "write"),
            ("cc_skill_group", "read"),
            ("cc_skill_group", "write"),
            ("cc_supervisor", "monitor"),
            ("cc_supervisor", "takeover"),
            ("cc_queue", "realtime"),
            ("cc_reports", "read"),
            ("cc_transfer", "settings"),
            ("cc_conference", "read"),
            ("cc_conference", "write"),
        ],
    ),
    (
        "wholesale_admin",
        &[
            ("wholesale", "read"),
            ("wholesale", "write"),
            ("wholesale", "billing"),
            ("wholesale", "settings"),
        ],
    ),
    (
        "wholesale_finance",
        &[("wholesale", "read"), ("wholesale", "billing")],
    ),
    ("wholesale_sales", &[("wholesale", "read")]),
    (
        "platform_operator",
        &[
            ("system", "read"),
            ("tenant", "read"),
            ("tenant", "write"),
            ("token", "read"),
            ("token", "write"),
            ("audit", "read"),
            ("billing", "read"),
            ("campaign", "read"),
            ("campaign", "write"),
            ("flow", "read"),
            ("flow", "write"),
            ("dashboard", "read"),
            ("callcontrol", "read"),
            ("callcontrol", "command"),
            ("cdr", "read"),
            ("reports", "read"),
            ("sipflow", "read"),
            ("extensions", "read"),
            ("trunks", "read"),
            ("routes", "read"),
            ("presence", "read"),
        ],
    ),
    (
        "organisation_admin",
        &[
            ("users", "manage"),
            ("departments", "read"),
            ("departments", "write"),
            ("extensions", "read"),
            ("extensions", "write"),
            ("extensions", "delete"),
            ("trunks", "read"),
            ("trunks", "write"),
            ("routes", "read"),
            ("routes", "write"),
            ("queues", "read"),
            ("queues", "write"),
            ("queues", "realtime"),
            ("ivr", "read"),
            ("ivr", "write"),
            ("ivr", "publish"),
            ("cdr", "read"),
            ("cdr", "write"),
            ("cdr", "delete"),
            ("cdr", "export"),
            ("call_records", "reveal_phone"),
            ("callcontrol", "read"),
            ("callcontrol", "command"),
            ("calls", "read"),
            ("calls", "control"),
            ("dashboard", "read"),
            ("reports", "read"),
            ("sipflow", "read"),
            ("presence", "read"),
            ("security", "read"),
            ("security", "write"),
            ("system", "read"),
        ],
    ),
];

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
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(Column::Name)
                            .string_len(100)
                            .not_null(),
                    )
                    .col(text_null(Column::Description))
                    .col(boolean(Column::IsSystem).default(false))
                    .col(big_integer(Column::TenantId).not_null().default(1))
                    .col(timestamp(Column::CreatedAt).default(Expr::current_timestamp()))
                    .col(timestamp(Column::UpdatedAt).default(Expr::current_timestamp()))
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table(role_permission::Entity)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(role_permission::Column::Id)
                            .big_integer()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(big_integer(role_permission::Column::RoleId))
                    .col(string_len(role_permission::Column::Resource, 100))
                    .col(string_len(role_permission::Column::Action, 100))
                    .foreign_key(
                        ForeignKey::create()
                            .from(role_permission::Entity, role_permission::Column::RoleId)
                            .to(Entity, Column::Id)
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_table(
                Table::create()
                    .table(user_role::Entity)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(user_role::Column::Id)
                            .big_integer()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(big_integer(user_role::Column::UserId))
                    .col(big_integer(user_role::Column::RoleId))
                    .col(timestamp(user_role::Column::CreatedAt).default(Expr::current_timestamp()))
                    .foreign_key(
                        ForeignKey::create()
                            .from(user_role::Entity, user_role::Column::RoleId)
                            .to(Entity, Column::Id)
                            .on_delete(ForeignKeyAction::Cascade),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .name("uq_rustpbx_roles_tenant_name")
                    .table(Alias::new("rustpbx_roles"))
                    .col(Column::TenantId)
                    .col(Column::Name)
                    .unique()
                    .if_not_exists()
                    .to_owned(),
            )
            .await?;

        let db = manager.get_connection();
        let now = chrono::Utc::now();

        for (name, description) in SYSTEM_ROLES {
            let role = ActiveModel {
                name: Set(ToString::to_string(name)),
                description: Set(Some(ToString::to_string(description))),
                is_system: Set(true),
                tenant_id: Set(super::tenant_management::PLATFORM_TENANT_ID),
                created_at: Set(now),
                updated_at: Set(now),
                ..Default::default()
            };
            let inserted = Entity::insert(role)
                .exec_with_returning(db)
                .await
                .map_err(|e| DbErr::Custom(format!("failed to seed role {}: {}", name, e)))?;

            for (resource, action) in ROLE_PERMISSIONS
                .iter()
                .find(|(rname, _)| *rname == *name)
                .map(|(_, perms)| *perms)
                .unwrap_or(&[])
            {
                let perm = role_permission::ActiveModel {
                    role_id: Set(inserted.id),
                    resource: Set(ToString::to_string(resource)),
                    action: Set(ToString::to_string(action)),
                    ..Default::default()
                };
                role_permission::Entity::insert(perm)
                    .exec(db)
                    .await
                    .map_err(|e| {
                        DbErr::Custom(format!(
                            "failed to seed permission {}:{} for role {}: {}",
                            resource, action, name, e
                        ))
                    })?;
            }
        }

        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(user_role::Entity).to_owned())
            .await?;
        manager
            .drop_table(Table::drop().table(role_permission::Entity).to_owned())
            .await?;
        manager
            .drop_table(Table::drop().table(Entity).to_owned())
            .await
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
    use super::*;

    #[test]
    fn permission_groups_expand_and_reject_unknown_names() {
        let expanded = expand_permission_groups(&["extensions".to_string()]).must();
        assert!(expanded.contains(&("extensions".to_string(), "delete".to_string())));
        let err = expand_permission_groups(&["missing".to_string()]).unwrap_err();
        assert!(err.contains("missing"));
        // Every group permission is non-empty and groups have unique names.
        let mut names = std::collections::HashSet::new();
        for (name, _, perms) in PERMISSION_GROUPS {
            assert!(names.insert(*name), "duplicate permission group {name}");
            assert!(!perms.is_empty());
            for (resource, action) in *perms {
                assert!(!resource.is_empty() && !action.is_empty());
            }
        }
    }

    #[test]
    fn operator_and_organisation_roles_are_declared() {
        for role in ["operator", "platform_operator", "organisation_admin"] {
            assert!(SYSTEM_ROLES.iter().any(|(name, _)| *name == role));
            assert!(ROLE_PERMISSIONS.iter().any(|(name, _)| *name == role));
        }
        let org = ROLE_PERMISSIONS
            .iter()
            .find(|(name, _)| *name == "organisation_admin")
            .must()
            .1;
        assert!(org.contains(&("extensions", "write")));
        assert!(!org.contains(&("system", "write")));
    }
}
