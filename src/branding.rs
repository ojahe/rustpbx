use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

pub const DEFAULT_SITE_NAME: &str = "RustPBX";
pub const DEFAULT_PRIMARY_COLOR: &str = "#0284c7";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrandContext {
    pub site_name: String,
    pub logo_url: String,
    pub logo_mini_url: String,
    pub favicon_url: String,
    pub primary_color: String,
    pub footer_text: String,
    pub login_background_url: String,
    /// Heading on the login page; empty shows the site name.
    #[serde(default)]
    pub login_title: String,
    pub custom_css: String,
}

impl Default for BrandContext {
    fn default() -> Self {
        Self {
            site_name: DEFAULT_SITE_NAME.to_string(),
            logo_url: String::new(),
            logo_mini_url: String::new(),
            favicon_url: String::new(),
            primary_color: DEFAULT_PRIMARY_COLOR.to_string(),
            footer_text: String::new(),
            login_background_url: String::new(),
            login_title: String::new(),
            custom_css: String::new(),
        }
    }
}

pub trait BrandingProvider: Send + Sync {
    fn brand(&self) -> BrandContext;

    fn brand_for_host(&self, _host: &str) -> Option<BrandContext> {
        None
    }

    fn email_from_name(&self) -> Option<String> {
        None
    }

    fn email_footer(&self) -> Option<String> {
        None
    }

    fn email_template(&self) -> Option<crate::mail::EmailTemplate> {
        None
    }
}

pub struct DefaultBranding;

impl BrandingProvider for DefaultBranding {
    fn brand(&self) -> BrandContext {
        BrandContext::default()
    }
}

pub fn resolve(provider: Option<&Arc<dyn BrandingProvider>>) -> BrandContext {
    provider.map(|p| p.brand()).unwrap_or_default()
}

pub fn resolve_for_host(
    provider: Option<&Arc<dyn BrandingProvider>>,
    host: Option<&str>,
) -> BrandContext {
    if let (Some(provider), Some(host)) = (provider, host) {
        if let Some(brand) = provider.brand_for_host(host) {
            return brand;
        }
    }
    resolve(provider)
}

/// Cookie carrying the last successfully authenticated tenant id. It is
/// display-only (so the login page can show the most recent tenant's brand)
/// and never participates in authentication or authorization.
pub const LAST_TENANT_COOKIE: &str = "rustpbx_last_tenant";

/// Normalize a host or `host:port` value into a lowercase hostname without
/// port or trailing dot.
pub fn normalize_host(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    let host = trimmed.split('/').next().unwrap_or("");
    if let Some(rest) = host.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            return rest[..end].to_string();
        }
        return host.to_string();
    }
    host.split(':')
        .next()
        .unwrap_or(host)
        .trim_end_matches('.')
        .to_string()
}

/// Parse a comma/whitespace separated list of display hostnames.
pub fn parse_domain_list(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = raw
        .split([',', ' ', ';', '\n'])
        .map(normalize_host)
        .filter(|host| !host.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

pub fn format_domain_list(domains: &[String]) -> String {
    let mut out = parse_domain_list(&domains.join(","));
    out.sort();
    out.dedup();
    out.join(",")
}

pub fn brand_from_model(model: &crate::models::branding::Model) -> BrandContext {
    BrandContext {
        site_name: model.site_name.clone(),
        logo_url: model.logo_url.clone(),
        logo_mini_url: model.logo_mini_url.clone(),
        favicon_url: model.favicon_url.clone(),
        primary_color: if model.primary_color.trim().is_empty() {
            DEFAULT_PRIMARY_COLOR.to_string()
        } else {
            model.primary_color.clone()
        },
        footer_text: model.footer_text.clone(),
        login_background_url: model.login_background_url.clone(),
        login_title: model.login_title.clone(),
        custom_css: model.custom_css.clone(),
    }
}

#[derive(Debug, Default)]
struct BrandingCacheInner {
    brands: HashMap<i64, BrandContext>,
    hosts: HashMap<String, i64>,
    user_tenant: HashMap<i64, i64>,
}

/// In-memory snapshot of per-tenant branding used during template rendering
/// (synchronous read lock, no DB query per request). `hosts` and
/// `user_tenant` are display-routing helpers only; authentication always
/// resolves the caller's tenant from the session.
#[derive(Clone, Debug, Default)]
pub struct TenantBrandingCache {
    inner: Arc<RwLock<BrandingCacheInner>>,
}

impl TenantBrandingCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn brand_for_tenant(&self, tenant_id: i64) -> Option<BrandContext> {
        self.inner
            .read()
            .ok()
            .and_then(|inner| inner.brands.get(&tenant_id).cloned())
    }

    pub fn tenant_for_host(&self, host: &str) -> Option<i64> {
        let host = normalize_host(host);
        if host.is_empty() {
            return None;
        }
        self.inner
            .read()
            .ok()
            .and_then(|inner| inner.hosts.get(&host).copied())
    }

    pub fn tenant_for_user(&self, user_id: i64) -> Option<i64> {
        self.inner
            .read()
            .ok()
            .and_then(|inner| inner.user_tenant.get(&user_id).copied())
    }

    pub fn upsert(&self, tenant_id: i64, brand: BrandContext, domains: &[String]) {
        if let Ok(mut inner) = self.inner.write() {
            inner.brands.insert(tenant_id, brand);
            inner.hosts.retain(|_, mapped| *mapped != tenant_id);
            for host in parse_domain_list(&domains.join(",")) {
                inner.hosts.insert(host, tenant_id);
            }
        }
    }

    pub fn replace_all(
        &self,
        entries: Vec<(i64, BrandContext, Vec<String>)>,
        user_tenant: HashMap<i64, i64>,
    ) {
        if let Ok(mut inner) = self.inner.write() {
            inner.brands.clear();
            inner.hosts.clear();
            for (tenant_id, brand, domains) in entries {
                inner.brands.insert(tenant_id, brand);
                for host in parse_domain_list(&domains.join(",")) {
                    inner.hosts.insert(host, tenant_id);
                }
            }
            inner.user_tenant = user_tenant;
        }
    }
}

pub struct TenantBrandingSnapshot {
    pub entries: Vec<(i64, BrandContext, Vec<String>)>,
    pub user_tenant: HashMap<i64, i64>,
}

pub async fn load_all_branding(
    db: &DatabaseConnection,
) -> Result<TenantBrandingSnapshot, sea_orm::DbErr> {
    use crate::models::branding::Entity as BrandingEntity;
    use crate::models::user::{Column as UserColumn, Entity as UserEntity};
    use sea_orm::{EntityTrait, QuerySelect};

    let rows = BrandingEntity::find().all(db).await?;
    let entries = rows
        .into_iter()
        .map(|row| {
            let brand = brand_from_model(&row);
            let domains = parse_domain_list(&row.domains);
            (row.tenant_id, brand, domains)
        })
        .collect();
    // Only (id, tenant_id) pairs are needed to resolve a signed-in user's
    // display brand.
    let users = UserEntity::find()
        .select_only()
        .column(UserColumn::Id)
        .column(UserColumn::TenantId)
        .into_tuple::<(i64, i64)>()
        .all(db)
        .await?;
    let user_tenant = users.into_iter().collect::<HashMap<i64, i64>>();
    Ok(TenantBrandingSnapshot {
        entries,
        user_tenant,
    })
}

pub async fn refresh_branding_cache(db: &DatabaseConnection, cache: &TenantBrandingCache) {
    match load_all_branding(db).await {
        Ok(snapshot) => cache.replace_all(snapshot.entries, snapshot.user_tenant),
        Err(err) => tracing::warn!(error = %err, "failed to refresh tenant branding cache"),
    }
}

pub async fn run_branding_loader(
    db: DatabaseConnection,
    cache: TenantBrandingCache,
    token: tokio_util::sync::CancellationToken,
) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = token.cancelled() => break,
            _ = tick.tick() => {}
        }
        refresh_branding_cache(&db, &cache).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestBrand;

    impl BrandingProvider for TestBrand {
        fn brand(&self) -> BrandContext {
            BrandContext {
                site_name: "Acme PBX".to_string(),
                primary_color: "#ff0000".to_string(),
                ..Default::default()
            }
        }
    }

    struct HostBrand;

    impl BrandingProvider for HostBrand {
        fn brand(&self) -> BrandContext {
            BrandContext {
                site_name: "Global".to_string(),
                ..Default::default()
            }
        }

        fn brand_for_host(&self, host: &str) -> Option<BrandContext> {
            if host == "pbx.example.com" {
                Some(BrandContext {
                    site_name: "Tenant".to_string(),
                    ..Default::default()
                })
            } else {
                None
            }
        }
    }

    #[test]
    fn default_context_is_the_community_brand() {
        let brand = BrandContext::default();
        assert_eq!(brand.site_name, DEFAULT_SITE_NAME);
        assert!(brand.logo_url.is_empty());
        assert!(!brand.primary_color.is_empty());
    }

    #[test]
    fn provider_overrides_and_none_falls_back() {
        let provider: Arc<dyn BrandingProvider> = Arc::new(TestBrand);
        let overridden = resolve(Some(&provider));
        assert_eq!(overridden.site_name, "Acme PBX");
        assert_eq!(overridden.primary_color, "#ff0000");
        assert_eq!(overridden.logo_url, BrandContext::default().logo_url);

        let fallback = resolve(None);
        assert_eq!(fallback.site_name, DEFAULT_SITE_NAME);
    }

    #[test]
    fn host_resolution_prefers_matching_host_then_falls_back() {
        let provider: Arc<dyn BrandingProvider> = Arc::new(HostBrand);
        assert_eq!(
            resolve_for_host(Some(&provider), Some("pbx.example.com")).site_name,
            "Tenant"
        );
        assert_eq!(
            resolve_for_host(Some(&provider), Some("other.example.com")).site_name,
            "Global"
        );
        assert_eq!(resolve_for_host(Some(&provider), None).site_name, "Global");
        assert_eq!(
            resolve_for_host(None, Some("pbx.example.com")).site_name,
            DEFAULT_SITE_NAME
        );
    }
}
