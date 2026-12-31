//! Idempotent role-model hardening migration.
//!
//! Adds the `platform_operator` / `organisation_admin` system roles and the
//! extended `operator` permissions introduced with the G-03 permission model,
//! and backfills any missing permissions for existing system roles. Safe to
//! run on databases that already seeded roles via the original `rbac`
//! migration: roles and permissions are only inserted when absent.

use sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter};
use sea_orm_migration::prelude::*;
use std::collections::HashSet;

use crate::rbac::{self, ROLE_PERMISSIONS, SYSTEM_ROLES, role_permission, user_role};

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        let now = chrono::Utc::now();

        for (name, description) in SYSTEM_ROLES {
            let existing = rbac::Entity::find()
                .filter(rbac::Column::TenantId.eq(crate::tenant_management::PLATFORM_TENANT_ID))
                .filter(rbac::Column::Name.eq(*name))
                .one(conn)
                .await?;
            let role_id = match existing {
                Some(role) => role.id,
                None => {
                    let role = rbac::ActiveModel {
                        name: Set((*name).to_string()),
                        description: Set(Some((*description).to_string())),
                        is_system: Set(true),
                        tenant_id: Set(crate::tenant_management::PLATFORM_TENANT_ID),
                        created_at: Set(now),
                        updated_at: Set(now),
                        ..Default::default()
                    };
                    rbac::Entity::insert(role)
                        .exec_with_returning(conn)
                        .await
                        .map_err(|e| DbErr::Custom(format!("failed to insert role {name}: {e}")))?
                        .id
                }
            };

            let existing_perms: HashSet<(String, String)> =
                role_permission::Entity::find()
                    .filter(role_permission::Column::RoleId.eq(role_id))
                    .all(conn)
                    .await?
                    .into_iter()
                    .map(|p| (p.resource, p.action))
                    .collect();

            let perms = ROLE_PERMISSIONS
                .iter()
                .find(|(rname, _)| *rname == *name)
                .map(|(_, perms)| *perms)
                .unwrap_or(&[]);
            for (resource, action) in perms {
                let key = ((*resource).to_string(), (*action).to_string());
                if existing_perms.contains(&key) {
                    continue;
                }
                role_permission::Entity::insert(role_permission::ActiveModel {
                    role_id: Set(role_id),
                    resource: Set(key.0),
                    action: Set(key.1),
                    ..Default::default()
                })
                .exec(conn)
                .await
                .map_err(|e| {
                    DbErr::Custom(format!(
                        "failed to backfill permission {resource}:{action} for role {name}: {e}"
                    ))
                })?;
            }
        }
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        for name in ["platform_operator", "organisation_admin"] {
            if let Some(role) = rbac::Entity::find()
                .filter(rbac::Column::TenantId.eq(crate::tenant_management::PLATFORM_TENANT_ID))
                .filter(rbac::Column::Name.eq(name))
                .one(conn)
                .await?
            {
                user_role::Entity::delete_many()
                    .filter(user_role::Column::RoleId.eq(role.id))
                    .exec(conn)
                    .await?;
                role_permission::Entity::delete_many()
                    .filter(role_permission::Column::RoleId.eq(role.id))
                    .exec(conn)
                    .await?;
                rbac::Entity::delete_many()
                    .filter(rbac::Column::Id.eq(role.id))
                    .exec(conn)
                    .await?;
            }
        }
        if let Some(role) = rbac::Entity::find()
            .filter(rbac::Column::TenantId.eq(crate::tenant_management::PLATFORM_TENANT_ID))
            .filter(rbac::Column::Name.eq("operator"))
            .one(conn)
            .await?
        {
            for (resource, action) in [
                ("callcontrol", "read"),
                ("callcontrol", "command"),
                ("dashboard", "read"),
                ("cdr", "read"),
                ("sipflow", "read"),
                ("presence", "read"),
            ] {
                role_permission::Entity::delete_many()
                    .filter(role_permission::Column::RoleId.eq(role.id))
                    .filter(role_permission::Column::Resource.eq(resource))
                    .filter(role_permission::Column::Action.eq(action))
                    .exec(conn)
                    .await?;
            }
        }
        Ok(())
    }
}
