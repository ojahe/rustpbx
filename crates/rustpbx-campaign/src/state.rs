use crate::{
    config::CampaignConfig,
    error::{ApiError, ApiResult},
};
use rustpbx_tenant::TenantStore;
use sqlx::{
    AnyPool,
    any::{AnyPoolOptions, install_default_drivers},
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::sync::{OnceCell, mpsc};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct CampaignState {
    pub config: Arc<CampaignConfig>,
    pub pool: AnyPool,
    pub tenant_store: TenantStore,
    pub http_client: reqwest::Client,
    pub runs: Arc<Mutex<HashMap<(i64, String), CancellationToken>>>,
    /// Sends newly originated wire call ids to the RWI ingest task.
    pub rwi_subscribe_tx: Option<mpsc::UnboundedSender<String>>,
    migration: Arc<OnceCell<()>>,
}

impl CampaignState {
    /// Build a state connected to the configured database, including the
    /// background scheduler/RWI/webhook tasks. Use [`Self::connect`] when the
    /// caller only needs the shared billing pool (e.g. the main PBX CDR hook)
    /// and another state already owns the background workers.
    pub fn new(config: CampaignConfig) -> ApiResult<Self> {
        let (state, rwi_subscribe_rx) = Self::build(config)?;

        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                // The scheduled-campaign dispatcher is core functionality and
                // always runs when a runtime is available; with no runtime
                // (e.g. a synchronous unit test) scheduled starts simply won't
                // auto-fire, but manual /start still works.
                handle.spawn(crate::service::run_scheduler(state.clone()));
                if let Some(rx) = rwi_subscribe_rx {
                    handle.spawn(crate::rwi_ingest::run(state.clone(), rx));
                }
                // Webhook worker must also run for tenant-managed subscriptions
                // that do not rely on the instance-level legacy webhook URL.
                handle.spawn(crate::billing::run_webhook_worker(state.clone()));
            }
            Err(_) => {
                if rwi_subscribe_rx.is_some() {
                    tracing::warn!(
                        "campaign.rwi_event_ingest is enabled but no tokio runtime is active; \
                         RWI events will not be ingested"
                    );
                }
            }
        }

        Ok(state)
    }

    /// Connect without spawning background workers. The returned state shares
    /// the same database and exposes migrations/billing helpers; callers must
    /// have another [`CampaignState::new`] instance (or explicitly run the
    /// migration/worker tasks) if they need scheduled campaigns or webhook
    /// delivery.
    pub fn connect(config: CampaignConfig) -> ApiResult<Self> {
        let (state, _) = Self::build(config)?;
        Ok(state)
    }

    fn build(
        config: CampaignConfig,
    ) -> ApiResult<(Self, Option<mpsc::UnboundedReceiver<String>>)> {
        config
            .validate()
            .map_err(|e| ApiError::BadRequest(e.to_string()))?;
        install_default_drivers();
        prepare_database_url(&config.database_url)
            .map_err(|e| ApiError::Internal(e.to_string()))?;

        let in_memory = config.database_url == "sqlite::memory:"
            || config.database_url == ":memory:"
            || config.database_url.starts_with("sqlite::memory:");
        let pool = AnyPoolOptions::new()
            .max_connections(if in_memory { 1 } else { 5 })
            .connect_lazy(&config.database_url)
            .map_err(|e| ApiError::Internal(e.to_string()))?;

        let (rwi_subscribe_tx, rwi_subscribe_rx) = if config.rwi_event_ingest {
            let (tx, rx) = mpsc::unbounded_channel::<String>();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };

        let tenant_store = TenantStore::new(pool.clone());
        let state = Self {
            config: Arc::new(config),
            pool,
            tenant_store,
            http_client: reqwest::Client::new(),
            runs: Arc::new(Mutex::new(HashMap::new())),
            rwi_subscribe_tx,
            migration: Arc::new(OnceCell::new()),
        };
        Ok((state, rwi_subscribe_rx))
    }

    /// Register an outbound call id for RWI event subscription.
    pub fn subscribe_rwi_call(&self, wire_call_id: &str) {
        if let Some(tx) = &self.rwi_subscribe_tx
            && tx.send(wire_call_id.to_string()).is_err()
        {
            tracing::warn!(%wire_call_id, "RWI ingest task is gone; event subscription dropped");
        }
    }

    /// Run embedded migrations once, on first request. This keeps router
    /// construction synchronous while still failing requests loudly if the
    /// schema cannot be prepared.
    pub async fn ensure_migrated(&self) -> ApiResult<()> {
        self.migration
            .get_or_try_init(|| async {
                sqlx::migrate!("./migrations")
                    .run(&self.pool)
                    .await
                    .map_err(|e| ApiError::Internal(e.to_string()))?;
                self.tenant_store.ensure_schema().await?;
                for bootstrap in &self.config.bootstrap_tokens {
                    self.tenant_store
                        .seed_token(
                            bootstrap.tenant_id,
                            &bootstrap.name,
                            &bootstrap.token,
                            &bootstrap.scopes,
                            bootstrap.expires_at,
                        )
                        .await?;
                }
                Ok::<(), ApiError>(())
            })
            .await?;
        Ok(())
    }

    /// Resolve the tenant that owns an in-flight/completed campaign call for
    /// the given main PBX call/session ids, if any. Used by the main CDR
    /// billing hook to avoid double-settling calls that the campaign control
    /// plane settles itself. The identifiers are server-generated call ids.
    pub async fn campaign_call_owner(&self, call_ids: &[&str]) -> ApiResult<Option<i64>> {
        let first = call_ids.first().copied().unwrap_or("");
        let second = call_ids.get(1).copied().unwrap_or("");
        if first.is_empty() && second.is_empty() {
            return Ok(None);
        }
        let tenant_id: Option<i64> = rustpbx_tenant::any_sql::query_scalar(
            &self.pool,
            "SELECT tenant_id FROM campaign_call
             WHERE rustpbx_call_id = ? OR session_id = ? OR rustpbx_call_id = ? OR session_id = ?
             LIMIT 1",
        )
        .bind(first)
        .bind(first)
        .bind(second)
        .bind(second)
        .fetch_optional(&self.pool)
        .await?;
        Ok(tenant_id)
    }
}

fn prepare_database_url(url: &str) -> anyhow::Result<()> {
    if url.starts_with("postgres://") || url.starts_with("postgresql://") {
        return Ok(());
    }
    if url == ":memory:" || url == "sqlite::memory:" {
        return Ok(());
    }
    let Some(raw_path) = url.strip_prefix("sqlite://") else {
        anyhow::bail!("campaign database_url must be a sqlite:// or postgres:// URL");
    };
    let path = raw_path.split('?').next().unwrap_or(raw_path);
    if path == ":memory:" {
        return Ok(());
    }
    if let Some(parent) = Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}
