use crate::call::user::SipUser;
use crate::models::{department, extension, tenant_management};
use crate::proxy::auth::AuthError;
use anyhow::Result;
use async_trait::async_trait;
use lru::LruCache;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::user::UserBackend;

pub type ExtensionCache = LruCache<(String, Option<String>), (Option<SipUser>, Instant)>;

pub struct ExtensionUserBackend {
    /// Credential-scope cipher for `sip_password`. `None` = passthrough.
    credential_cipher: Option<Arc<dyn rustpbx_crypto::FieldCipher>>,
    db: DatabaseConnection,
    cache: Arc<Mutex<ExtensionCache>>,
    ttl: Duration,
}

impl ExtensionUserBackend {
    pub fn new(
        db: DatabaseConnection,
        ttl_secs: u64,
        credential_cipher: Option<Arc<dyn rustpbx_crypto::FieldCipher>>,
    ) -> Self {
        Self {
            db,
            cache: Arc::new(Mutex::new(LruCache::new(NonZeroUsize::new(10000).unwrap()))),
            credential_cipher,
            ttl: Duration::from_secs(ttl_secs),
        }
    }

    pub async fn connect(
        database_url: &str,
        ttl_secs: u64,
        credential_cipher: Option<Arc<dyn rustpbx_crypto::FieldCipher>>,
    ) -> Result<Self> {
        let db = crate::models::connect_db(database_url, None).await?;
        Ok(Self::new(db, ttl_secs, credential_cipher))
    }

    async fn fetch_extension(
        &self,
        ext: &str,
        tenant_id: Option<i64>,
    ) -> Result<Option<(extension::Model, Vec<department::Model>)>> {
        let mut query = extension::Entity::find()
            .filter(extension::Column::Extension.eq(ext));
        if let Some(tenant_id) = tenant_id {
            query = query.filter(extension::Column::TenantId.eq(tenant_id));
        }
        let mut results = query
            .find_with_related(department::Entity)
            .all(&self.db)
            .await?;

        // Extensions are unique per tenant, so the same number may exist in
        // several tenants. Without a tenant-selecting SIP domain the lookup
        // is only unambiguous when exactly one tenant owns the number; fail
        // closed on duplicates instead of logging a caller into whichever
        // tenant's row happened to come last.
        if tenant_id.is_none() && results.len() > 1 {
            tracing::warn!(
                extension = ext,
                matches = results.len(),
                "ambiguous extension across tenants; configure a per-tenant sip_domain"
            );
            return Ok(None);
        }
        Ok(results.pop())
    }

    /// Resolve the tenant selected by a SIP realm/domain. Tenants advertise an
    /// optional unique `sip_domain` in `control_tenant`; clients registering
    /// as `1001@acme.example` map to that tenant's extensions only.
    async fn resolve_tenant_for_realm(&self, realm: Option<&str>) -> Result<Option<i64>, sea_orm::DbErr> {
        let Some(realm) = realm
            .map(|r| r.trim().trim_end_matches('.').to_ascii_lowercase())
            .filter(|r| !r.is_empty())
        else {
            return Ok(None);
        };
        let host = realm.split(':').next().unwrap_or(realm.as_str()).to_string();
        let tenants = tenant_management::Entity::find().all(&self.db).await?;
        Ok(tenants
            .into_iter()
            .find(|tenant| {
                tenant
                    .sip_domain
                    .as_deref()
                    .is_some_and(|domain| domain.eq_ignore_ascii_case(&host))
            })
            .map(|tenant| tenant.id))
    }

    /// Tenants without an explicit disposition in `control_tenant` (legacy
    /// single-tenant rows / test fixtures) are treated as active.
    async fn tenant_allows_login(&self, tenant_id: i64) -> Result<bool, sea_orm::DbErr> {
        Ok(match tenant_management::Entity::find_by_id(tenant_id)
            .one(&self.db)
            .await?
        {
            Some(tenant) => tenant.is_active(),
            None => true,
        })
    }

    fn build_sip_user(
        model: extension::Model,
        departments: Vec<department::Model>,
        realm: Option<&str>,
    ) -> SipUser {
        SipUser {
            id: model.id as u64,
            username: model.extension,
            password: model.sip_password,
            enabled: !model.login_disabled,
            realm: realm.map(|r| r.to_string()),
            call_forwarding_mode: model.call_forwarding_mode,
            call_forwarding_destination: model.call_forwarding_destination,
            call_forwarding_timeout: model.call_forwarding_timeout,
            department_ids: departments
                .into_iter()
                .map(|department| department.id)
                .collect(),
            display_name: model.display_name,
            email: model.email,
            note: model.notes,
            allow_guest_calls: model.allow_guest_calls,
            voicemail_disabled: model.voicemail_disabled,
            ..Default::default()
        }
    }
}

#[async_trait]
impl UserBackend for ExtensionUserBackend {
    async fn is_same_realm(&self, realm: &str) -> bool {
        realm.is_empty()
    }

    async fn get_user(
        &self,
        username: &str,
        realm: Option<&str>,
        _request: Option<&rsipstack::sip::Request>,
    ) -> Result<Option<SipUser>, AuthError> {
        if username.trim().is_empty() {
            return Ok(None);
        }

        let cache_key = (username.to_string(), realm.map(|r| r.to_string()));

        // Check cache
        if self.ttl.as_secs() > 0 {
            let mut cache = self.cache.lock().unwrap();
            if let Some((user, timestamp)) = cache.get(&cache_key)
                && timestamp.elapsed() < self.ttl
            {
                return Ok(user.clone());
            }
        }

        let db_err = |err: sea_orm::DbErr| AuthError::from(anyhow::Error::from(err));
        let tenant_hint = self
            .resolve_tenant_for_realm(realm)
            .await
            .map_err(db_err)?;
        if let Some(tenant_id) = tenant_hint
            && !self.tenant_allows_login(tenant_id).await.unwrap_or(false)
        {
            return Ok(None);
        }
        let result = self
            .fetch_extension(username, tenant_hint)
            .await
            .map_err(AuthError::from)?;
        let user = if let Some((mut model, departments)) = result {
            if !self
                .tenant_allows_login(model.tenant_id)
                .await
                .map_err(db_err)?
            {
                if self.ttl.as_secs() > 0
                    && let Ok(mut cache) = self.cache.lock()
                {
                    cache.put(cache_key, (None, Instant::now()));
                }
                return Ok(None);
            }
            // Credential scope is fail-closed: an undecryptable SIP password
            // fails authentication for this extension (no plaintext/garbage
            // credential ever reaches the registrar).
            if let Some(cipher) = self.credential_cipher.as_ref() {
                if let Some(stored) = model.sip_password.as_deref() {
                    if rustpbx_crypto::is_envelope_for(
                        stored,
                        rustpbx_crypto::CipherScope::Credential,
                    ) {
                        let plain = cipher
                            .decode(stored)
                            .await
                            .map_err(|err| {
                                AuthError::Other(anyhow::anyhow!(
                                    "sip_password decrypt failed: {err}"
                                ))
                            })?;
                        if rustpbx_crypto::is_envelope_for(
                            &plain,
                            rustpbx_crypto::CipherScope::Credential,
                        ) {
                            return Err(AuthError::Other(anyhow::anyhow!(
                                "sip_password could not be decrypted by the cipher service"
                            )));
                        }
                        model.sip_password = Some(plain);
                    }
                }
            }
            Some(Self::build_sip_user(model, departments, realm))
        } else {
            None
        };

        // Update cache
        if self.ttl.as_secs() > 0 {
            let mut cache = self.cache.lock().unwrap();
            cache.put(cache_key, (user.clone(), Instant::now()));
        }

        Ok(user)
    }
}

#[cfg(test)]
mod tests {
    trait Must<T> {
        fn must(self) -> T;
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }

    use super::*;
    use crate::models::{department, extension_department, rbac, tenant_management, tenant_unique_indexes};
    use sea_orm::{ActiveModelTrait, ActiveValue::Set, Database};
    use sea_orm_migration::{MigrationTrait, SchemaManager};

    async fn setup_db() -> DatabaseConnection {
        let db = Database::connect("sqlite::memory:")
            .await
            .must();
        let manager = SchemaManager::new(&db);
        department::Migration
            .up(&manager)
            .await
            .must();
        extension::Migration
            .up(&manager)
            .await
            .must();
        extension_department::Migration
            .up(&manager)
            .await
            .must();
        tenant_unique_indexes::Migration
            .up(&manager)
            .await
            .must();
        rbac::Migration.up(&manager).await.must();
        tenant_management::Migration
            .up(&manager)
            .await
            .must();
        db
    }

    async fn insert_tenant(
        db: &DatabaseConnection,
        id: i64,
        name: &str,
        sip_domain: Option<&str>,
    ) {
        tenant_management::ActiveModel {
            id: Set(id),
            name: Set(name.to_string()),
            kind: Set("organisation".to_string()),
            status: Set("active".to_string()),
            sip_domain: Set(sip_domain.map(|value| value.to_string())),
            created_at: Set(0),
            updated_at: Set(0),
        }
        .insert(db)
        .await
        .must();
    }

    #[tokio::test]
    async fn extension_lookup_is_tenant_scoped() {
        let db = setup_db().await;
        insert_tenant(&db, 2, "Acme", Some("acme.example")).await;
        insert_tenant(&db, 3, "Globex", Some("globex.example")).await;

        extension::ActiveModel {
            tenant_id: Set(2),
            extension: Set("1001".to_string()),
            sip_password: Set(Some("acme-pw".to_string())),
            ..Default::default()
        }
        .insert(&db)
        .await
        .must();
        extension::ActiveModel {
            tenant_id: Set(3),
            extension: Set("1001".to_string()),
            sip_password: Set(Some("globex-pw".to_string())),
            ..Default::default()
        }
        .insert(&db)
        .await
        .must();

        let backend = ExtensionUserBackend::new(db.clone(), 0, None);

        // Ambiguous across tenants without a tenant-selecting realm: fail closed.
        assert!(backend.get_user("1001", None, None).await.must().is_none());

        let acme = backend
            .get_user("1001", Some("acme.example"), None)
            .await
            .must()
            .must();
        assert_eq!(acme.password.as_deref(), Some("acme-pw"));

        let globex = backend
            .get_user("1001", Some("globex.example"), None)
            .await
            .must()
            .must();
        assert_eq!(globex.password.as_deref(), Some("globex-pw"));
    }

    #[tokio::test]
    async fn disabled_tenant_extension_login_is_rejected() {
        let db = setup_db().await;
        insert_tenant(&db, 2, "Acme", Some("acme.example")).await;
        extension::ActiveModel {
            tenant_id: Set(2),
            extension: Set("2002".to_string()),
            sip_password: Set(Some("pw".to_string())),
            ..Default::default()
        }
        .insert(&db)
        .await
        .must();

        let backend = ExtensionUserBackend::new(db.clone(), 0, None);
        assert!(
            backend
                .get_user("2002", Some("acme.example"), None)
                .await
                .must()
                .is_some()
        );

        let mut tenant = tenant_management::Entity::find_by_id(2)
            .one(&db)
            .await
            .must()
            .must();
        tenant.status = "disabled".to_string();
        let mut active: tenant_management::ActiveModel = tenant.into();
        active.status = Set("disabled".to_string());
        active.update(&db).await.must();

        assert!(
            backend
                .get_user("2002", Some("acme.example"), None)
                .await
                .must()
                .is_none()
        );
    }

    #[tokio::test]
    async fn get_user_returns_extension() {
        let db = setup_db().await;

        let extension = extension::ActiveModel {
            tenant_id: Set(1),
            extension: Set("1001".to_string()),
            sip_password: Set(Some("secret".to_string())),
            allow_guest_calls: Set(true),
            ..Default::default()
        }
        .insert(&db)
        .await
        .must();

        let sales = department::ActiveModel {
            tenant_id: Set(1),
            name: Set("Sales".to_string()),
            ..Default::default()
        }
        .insert(&db)
        .await
        .must();
        let numeric_name = department::ActiveModel {
            tenant_id: Set(1),
            name: Set("999999".to_string()),
            ..Default::default()
        }
        .insert(&db)
        .await
        .must();
        extension::Entity::replace_departments(&db, extension.id, 1, &[numeric_name.id, sales.id])
            .await
            .must();

        let backend = ExtensionUserBackend::new(db.clone(), 30, None);

        let user = backend
            .get_user("1001", Some("rustpbx.com"), None)
            .await
            .must()
            .must();

        let mut ids = user.department_ids.clone();
        ids.sort_unstable();
        assert_eq!(ids, vec![sales.id, numeric_name.id]);
        assert_eq!(user.username, "1001");
        assert_eq!(user.password.as_deref(), Some("secret"));
        assert!(user.allow_guest_calls);
        assert_eq!(user.realm.as_deref(), Some("rustpbx.com"));
        assert!(user.enabled);
    }

    #[tokio::test]
    async fn missing_user_returns_none() {
        let db = setup_db().await;
        let backend = ExtensionUserBackend::new(db, 30, None);
        assert!(
            backend
                .get_user("2001", None, None)
                .await
                .must()
                .is_none()
        );
    }

    // ── voicemail_disabled mapping ─────────────────────────────────────────

    #[tokio::test]
    async fn voicemail_disabled_true_by_default() {
        // Voicemail is opt-in: an extension whose voicemail_disabled column was
        // never set produces a SipUser with voicemail off.
        let db = setup_db().await;

        extension::ActiveModel {
            extension: Set("2001".to_string()),
            sip_password: Set(Some("pw".to_string())),
            // voicemail_disabled defaults to true in the schema
            ..Default::default()
        }
        .insert(&db)
        .await
        .must();

        let backend = ExtensionUserBackend::new(db, 30, None);
        let user = backend
            .get_user("2001", None, None)
            .await
            .must()
            .must();

        assert!(
            user.voicemail_disabled,
            "voicemail_disabled should be true when not explicitly set"
        );
    }

    #[tokio::test]
    async fn voicemail_disabled_true_is_mapped_from_db() {
        // An extension with voicemail_disabled = true must flow through to the
        // SipUser so that the routing layer can skip voicemail chaining.
        let db = setup_db().await;

        extension::ActiveModel {
            extension: Set("3001".to_string()),
            sip_password: Set(Some("pw".to_string())),
            voicemail_disabled: Set(true),
            ..Default::default()
        }
        .insert(&db)
        .await
        .must();

        let backend = ExtensionUserBackend::new(db, 30, None);
        let user = backend
            .get_user("3001", None, None)
            .await
            .must()
            .must();

        assert!(
            user.voicemail_disabled,
            "voicemail_disabled = true in DB must be reflected in SipUser"
        );
    }

    #[tokio::test]
    async fn voicemail_enabled_extension_returns_false_disabled() {
        // Explicitly verify the positive path: voicemail_disabled = false
        // means voicemail IS enabled (i.e. !voicemail_disabled == true).
        let db = setup_db().await;

        extension::ActiveModel {
            extension: Set("4001".to_string()),
            sip_password: Set(Some("pw".to_string())),
            voicemail_disabled: Set(false),
            ..Default::default()
        }
        .insert(&db)
        .await
        .must();

        let backend = ExtensionUserBackend::new(db, 30, None);
        let user = backend
            .get_user("4001", None, None)
            .await
            .must()
            .must();

        assert!(
            !user.voicemail_disabled,
            "voicemail_disabled = false means voicemail is enabled"
        );
        // Invariant used by call.rs: dialplan.voicemail_enabled = !callee.voicemail_disabled
        assert!(!user.voicemail_disabled);
    }
}
