/// Outbound SIP REGISTER client for trunk registration.
///
/// When a trunk has `register_enabled = true`, this module will periodically
/// send REGISTER requests to the trunk's SIP server via rsipstack's
/// `Registration` client, handle digest authentication challenges, and
/// refresh the registration before it expires.
///
/// On reload, registrations for removed trunks are cancelled (un-REGISTER with
/// Expires: 0) and new/changed trunks with registration enabled are started.
use crate::proxy::routing::{TrunkConfig, parse_trunk_uri};
use crate::proxy::trunk_lease::{DEFAULT_LEASE_TTL_MS, LeaseOutcome, TrunkLeaseStore};
use crate::config::{NetworkProfile, ProxyConfig};
use anyhow::Result;
use chrono::{DateTime, Utc};
use dashmap::DashMap;
use rsipstack::sip::StatusCode;
use rsipstack::{
    dialog::{authenticate::Credential, registration::Registration},
    transaction::endpoint::EndpointInnerRef,
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{sync::Mutex, task::JoinHandle, time::{sleep, timeout}};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

/// Default REGISTER expiry in seconds.
const DEFAULT_REGISTER_EXPIRES: u32 = 300;
/// Safety margin: refresh the registration this many seconds before it expires.
const REFRESH_MARGIN_SECS: u32 = 30;

/// Difference between the configured trunk set and the registrar's live state.
///
/// Produced by [`TrunkRegistrar::detect_drift`] and refreshed by the periodic
/// drift watcher ([`TrunkRegistrar::spawn_drift_watch`]). Used to catch
/// registrations that silently stopped, trunks changed without a reconciling
/// reload, and misconfigured profile references.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TrunkRegistrationDrift {
    /// Desired trunks (register_enabled + not disabled) with no active task.
    pub missing: Vec<String>,
    /// Active registrations whose trunk was removed or disabled.
    pub stale: Vec<String>,
    /// Desired trunks whose registration task already finished unexpectedly.
    pub dead_task: Vec<String>,
    /// Desired trunks whose live registration config differs from the config.
    pub config_changed: Vec<String>,
    /// Desired trunks referencing an unknown network profile.
    pub invalid_profile: Vec<String>,
    /// Desired, running registrations whose last REGISTER attempt failed.
    pub unhealthy: Vec<String>,
    /// Desired trunks another node currently owns the registration lease for
    /// (this node is standing by). Empty when no lease store is configured.
    pub standby: Vec<String>,
}

impl TrunkRegistrationDrift {
    /// True when nothing deviates from the desired registration set.
    pub fn is_clean(&self) -> bool {
        self.missing.is_empty()
            && self.stale.is_empty()
            && self.dead_task.is_empty()
            && self.config_changed.is_empty()
            && self.invalid_profile.is_empty()
            && self.unhealthy.is_empty()
            && self.standby.is_empty()
    }

    /// True when a reconcile pass can repair the drift. `unhealthy` is retried
    /// by the registration loop itself; `invalid_profile` needs a config fix.
    pub fn needs_heal(&self) -> bool {
        !self.missing.is_empty()
            || !self.stale.is_empty()
            || !self.dead_task.is_empty()
            || !self.config_changed.is_empty()
    }

    fn sort(&mut self) {
        self.missing.sort();
        self.stale.sort();
        self.dead_task.sort();
        self.config_changed.sort();
        self.invalid_profile.sort();
        self.unhealthy.sort();
        self.standby.sort();
    }
}

/// Returns the contact-policy fingerprint used to detect network-profile
/// changes, or `Err(profile_id)` when the referenced profile does not exist.
fn desired_contact_policy(
    config: &TrunkConfig,
    network: &Option<(Vec<NetworkProfile>, NetworkProfile, ProxyConfig)>,
) -> Result<String, String> {
    match network {
        Some((profiles, default_profile, proxy)) => {
            let profile = match config
                .profile
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
            {
                Some(id) => profiles
                    .iter()
                    .find(|profile| profile.id == id)
                    .ok_or_else(|| id.to_string())?,
                None => default_profile,
            };
            Ok(serde_json::to_string(&(
                profile,
                &proxy.addr,
                proxy.all_udp_ports(),
                proxy.tcp_port,
                proxy.tls_port,
            ))
            .expect("serializable network profile"))
        }
        None => Ok(String::new()),
    }
}

/// Fields that must match for an active registration task to be kept as-is.
fn registration_matches(
    active: &ActiveRegistration,
    config: &TrunkConfig,
    contact_policy: &str,
) -> bool {
    !active.task.is_finished()
        && active.contact_policy == contact_policy
        && active.config.profile == config.profile
        && active.config.dest == config.dest
        && active.config.outbound_proxy == config.outbound_proxy
        && active.config.username == config.username
        && active.config.auth_username == config.auth_username
        && active.config.password == config.password
        && active.config.register_expires.unwrap_or(DEFAULT_REGISTER_EXPIRES)
            == config.register_expires.unwrap_or(DEFAULT_REGISTER_EXPIRES)
        && active.config.register_extra_headers == config.register_extra_headers
}

/// Runtime status for a single trunk registration.
#[derive(Debug, Clone, Serialize)]
pub struct TrunkRegistrationStatus {
    pub trunk_name: String,
    pub registered: bool,
    pub last_register_at: Option<DateTime<Utc>>,
    pub expires: Option<u32>,
    pub error: Option<String>,
    pub remote_addr: Option<String>,
    /// Node that owns the registration lease for this trunk (present only
    /// when trunk lease coordination is configured).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_node: Option<String>,
    /// Fencing epoch of the current registration lease.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease_epoch: Option<i64>,
}

struct ActiveRegistration {
    config: TrunkConfig,
    contact_policy: String,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

/// Manages outbound trunk registrations.
pub struct TrunkRegistrar {
    statuses: Arc<DashMap<String, TrunkRegistrationStatus>>,
    registrations: DashMap<String, ActiveRegistration>,
    /// Serialize reloads and shutdown while old tasks are being stopped.
    lifecycle: Mutex<()>,
    /// Global cancel token for the registrar (parent for all per-trunk tokens).
    parent_cancel: CancellationToken,
    /// SIP endpoint reference for creating transactions (set after server build).
    endpoint: RwLock<Option<EndpointInnerRef>>,
    network: RwLock<Option<(Vec<NetworkProfile>, NetworkProfile, ProxyConfig)>>,
    /// Most recent drift report (updated by reconcile and the drift watcher).
    last_drift: RwLock<Option<TrunkRegistrationDrift>>,
    /// Optional cross-node registration lease store (Redis/Valkey or DB).
    lease_store: RwLock<Option<Arc<dyn TrunkLeaseStore>>>,
    /// Identity of this node in lease ownership records.
    node_id: RwLock<String>,
    /// Leases currently held by this node: trunk name → fencing epoch.
    held_leases: DashMap<String, i64>,
}

impl Drop for TrunkRegistrar {
    fn drop(&mut self) {
        self.parent_cancel.cancel();
    }
}

impl Default for TrunkRegistrar {
    fn default() -> Self {
        Self::new()
    }
}

impl TrunkRegistrar {
    pub fn new() -> Self {
        Self {
            statuses: Arc::new(DashMap::new()),
            registrations: DashMap::new(),
            lifecycle: Mutex::new(()),
            parent_cancel: CancellationToken::new(),
            endpoint: RwLock::new(None),
            network: RwLock::new(None),
            last_drift: RwLock::new(None),
            lease_store: RwLock::new(None),
            node_id: RwLock::new("local".to_string()),
            held_leases: DashMap::new(),
        }
    }

    /// Set the node identity used in cross-node registration lease records.
    pub fn set_node_id(&self, node_id: impl Into<String>) {
        *self.node_id.write().unwrap_or_else(|e| e.into_inner()) = node_id.into();
    }

    /// Enable cross-node registration ownership leases.
    pub fn set_lease_store(&self, store: Arc<dyn TrunkLeaseStore>) {
        *self.lease_store.write().unwrap_or_else(|e| e.into_inner()) = Some(store);
    }

    /// True when registration ownership is coordinated via a lease store.
    pub fn has_lease_store(&self) -> bool {
        self.lease_store
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Fencing epoch of the lease this node currently holds for `trunk`.
    pub fn lease_epoch(&self, trunk: &str) -> Option<i64> {
        self.held_leases.get(trunk).map(|entry| *entry.value())
    }

    /// Set the SIP endpoint reference.  Must be called after the SipServer is
    /// built, before the first `reconcile`.
    pub fn set_endpoint(&self, endpoint: EndpointInnerRef) {
        *self.endpoint.write().unwrap() = Some(endpoint);
    }

    /// Supply the same network profiles used by calls, before reconciling trunks.
    pub fn set_network_profiles(
        &self,
        profiles: Vec<NetworkProfile>,
        default_profile: NetworkProfile,
        proxy: ProxyConfig,
    ) {
        *self.network.write().unwrap() = Some((profiles, default_profile, proxy));
    }

    /// The named network profiles, resolved default profile, and proxy config
    /// as supplied to [`Self::set_network_profiles`] — the same live view
    /// calls use, kept fresh on every reload. Callers without a server handle
    /// (e.g. the HTTP call router) resolve profiles through this instead of
    /// their own stale copies.
    pub fn network_state(&self) -> Option<(Vec<NetworkProfile>, NetworkProfile, ProxyConfig)> {
        self.network.read().unwrap().clone()
    }

    /// Get the registration status of all trunks.
    pub fn get_statuses(&self) -> HashMap<String, TrunkRegistrationStatus> {
        self.statuses
            .iter()
            .map(|r| (r.key().clone(), r.value().clone()))
            .collect()
    }

    /// Get the registration status of a specific trunk.
    pub fn get_status(&self, trunk_name: &str) -> Option<TrunkRegistrationStatus> {
        self.statuses.get(trunk_name).map(|r| r.value().clone())
    }

    /// Reconcile registrations with the current set of trunks.
    ///
    /// - Starts registration for new trunks with `register_enabled`.
    /// - Sends un-REGISTER for trunks that were removed or had registration disabled.
    /// - Re-starts registration for trunks whose config changed.
    pub async fn reconcile(&self, trunks: &HashMap<String, TrunkConfig>) {
        let _guard = self.lifecycle.lock().await;
        if self.parent_cancel.is_cancelled() {
            return;
        }
        let endpoint = { self.endpoint.read().unwrap().clone() };
        let Some(endpoint) = endpoint else {
            debug!("trunk registrar: no endpoint set yet, skipping reconcile");
            return;
        };

        let lease_store = {
            self.lease_store
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        };
        let node_id = {
            self.node_id
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        };

        let current_names: Vec<String> =
            { self.registrations.iter().map(|r| r.key().clone()).collect() };

        // Determine which trunks need registration.
        let mut desired: HashMap<String, &TrunkConfig> = HashMap::new();
        for (name, config) in trunks.iter() {
            if config.register_enabled.unwrap_or(false)
                && config.disabled.map(|d| !d).unwrap_or(true)
            {
                desired.insert(name.clone(), config);
            }
        }

        // Cancel registrations for removed / disabled trunks and release any
        // lease this node holds for them (un-REGISTER first, then release).
        let held_not_desired: Vec<String> = self
            .held_leases
            .iter()
            .filter(|entry| !desired.contains_key(entry.key()))
            .map(|entry| entry.key().clone())
            .collect();
        let mut to_stop: HashSet<String> = current_names
            .iter()
            .filter(|name| !desired.contains_key(*name))
            .cloned()
            .collect();
        to_stop.extend(held_not_desired);
        for name in to_stop {
            if current_names.contains(&name) {
                info!(trunk = %name, "cancelling trunk registration (removed or disabled)");
                self.stop_registration(&name).await;
            }
            self.release_lease(&lease_store, &node_id, &name).await;
        }

        let network = self.network.read().unwrap().clone();

        // Start / restart registrations for desired trunks.
        for (name, config) in &desired {
            if let Some(store) = lease_store.as_ref() {
                let now_ms = Utc::now().timestamp_millis();
                match store
                    .acquire(name, &node_id, DEFAULT_LEASE_TTL_MS, now_ms)
                    .await
                {
                    Ok(LeaseOutcome::Acquired(grant)) => {
                        let previous = self.held_leases.insert(name.clone(), grant.epoch);
                        if previous != Some(grant.epoch) {
                            update_status(&self.statuses, name, false, None, None, None);
                            set_status_owner(
                                &self.statuses,
                                name,
                                Some(node_id.clone()),
                                Some(grant.epoch),
                            );
                            info!(
                                trunk = %name,
                                epoch = grant.epoch,
                                node = %node_id,
                                "acquired trunk registration lease"
                            );
                        }
                    }
                    Ok(LeaseOutcome::HeldByOther(info)) => {
                        let was_owner = self.held_leases.remove(name).is_some();
                        if was_owner || self.registrations.contains_key(name.as_str()) {
                            warn!(
                                trunk = %name,
                                owner = %info.owner,
                                epoch = info.epoch,
                                "trunk registration lease held by another node; stopping local registration"
                            );
                            self.stop_registration(name).await;
                        }
                        update_status(
                            &self.statuses,
                            name,
                            false,
                            None,
                            Some(format!("lease held by {}", info.owner)),
                            None,
                        );
                        set_status_owner(
                            &self.statuses,
                            name,
                            Some(info.owner),
                            Some(info.epoch),
                        );
                        continue;
                    }
                    Err(err) => {
                        warn!(
                            trunk = %name,
                            error = %err,
                            "trunk registration lease store failed; stopping local registration"
                        );
                        self.held_leases.remove(name);
                        self.stop_registration(name).await;
                        update_status(
                            &self.statuses,
                            name,
                            false,
                            None,
                            Some(format!("lease store error: {err}")),
                            None,
                        );
                        set_status_owner(&self.statuses, name, None, None);
                        continue;
                    }
                }
            }
            let selected_network = if let Some((profiles, default_profile, proxy)) = &network {
                let profile = match config
                    .profile
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                {
                    Some(id) => match profiles.iter().find(|profile| profile.id == id) {
                        Some(profile) => profile,
                        None => {
                            self.stop_registration(name).await;
                            update_status(
                                &self.statuses,
                                name,
                                false,
                                None,
                                Some(format!("unknown registration network profile '{id}'")),
                                None,
                            );
                            continue;
                        }
                    },
                    None => default_profile,
                };
                Some((profile.clone(), proxy.clone()))
            } else {
                None
            };
            // Compare resolved profile contents too: editing an existing profile
            // must restart registration even when its id has not changed.
            let contact_policy = selected_network.as_ref().map(|(profile, proxy)| {
                serde_json::to_string(&(profile, &proxy.addr, proxy.all_udp_ports(),
                    proxy.tcp_port, proxy.tls_port)).expect("serializable network profile")
            }).unwrap_or_default();
            let unchanged = self.registrations.get(name.as_str()).is_some_and(|active| {
                registration_matches(&active, config, &contact_policy)
            });
            if !unchanged {
                self.stop_registration(name).await;
                info!(trunk = %name, dest = %config.dest, "starting trunk registration");
                self.start_registration(name.clone(), (*config).clone(), endpoint.clone(), selected_network, contact_policy);
            }
        }
        let drift = self.detect_drift(trunks);
        *self.last_drift.write().unwrap() = Some(drift);
    }

    /// Release the registration lease this node holds for `trunk`, if any.
    async fn release_lease(
        &self,
        store: &Option<Arc<dyn TrunkLeaseStore>>,
        node_id: &str,
        name: &str,
    ) {
        let Some(store) = store.as_ref() else {
            return;
        };
        let Some((_, epoch)) = self.held_leases.remove(name) else {
            return;
        };
        if let Err(err) = store.release(name, node_id, epoch).await {
            warn!(
                trunk = %name,
                epoch,
                error = %err,
                "failed to release trunk registration lease"
            );
        }
    }

    /// Compare the configured trunk set against the live registration tasks.
    ///
    /// Pure inspection: does not mutate tasks or statuses. `reconcile` repairs
    /// any drift reported here.
    pub fn detect_drift(&self, trunks: &HashMap<String, TrunkConfig>) -> TrunkRegistrationDrift {
        let mut drift = TrunkRegistrationDrift::default();
        let network = self.network.read().unwrap().clone();

        let desired: Vec<(&String, &TrunkConfig)> = trunks
            .iter()
            .filter(|(_, config)| {
                config.register_enabled.unwrap_or(false)
                    && config.disabled.map(|disabled| !disabled).unwrap_or(true)
            })
            .collect();
        let desired_names: HashSet<&str> = desired.iter().map(|(name, _)| name.as_str()).collect();

        for active in self.registrations.iter() {
            if !desired_names.contains(active.key().as_str()) {
                drift.stale.push(active.key().clone());
            }
        }

        let has_lease_store = self.has_lease_store();
        for (name, config) in desired {
            let contact_policy = match desired_contact_policy(config, &network) {
                Ok(policy) => policy,
                Err(_) => {
                    drift.invalid_profile.push(name.clone());
                    continue;
                }
            };
            if has_lease_store && !self.held_leases.contains_key(name.as_str()) {
                // Another node owns the registration lease for this trunk.
                drift.standby.push(name.clone());
                continue;
            }
            match self.registrations.get(name.as_str()) {
                None => drift.missing.push(name.clone()),
                Some(active) => {
                    if active.task.is_finished() {
                        drift.dead_task.push(name.clone());
                    } else if !registration_matches(&active, config, &contact_policy) {
                        drift.config_changed.push(name.clone());
                    } else if self
                        .statuses
                        .get(name.as_str())
                        .is_some_and(|status| !status.registered)
                    {
                        drift.unhealthy.push(name.clone());
                    }
                }
            }
        }

        drift.sort();
        drift
    }

    /// Most recent drift report (from reconcile or the drift watcher).
    pub fn drift_snapshot(&self) -> Option<TrunkRegistrationDrift> {
        self.last_drift.read().unwrap().clone()
    }

    /// Spawn a periodic drift watcher: every `interval` it compares the live
    /// registration state with `trunks_fn()` and reconciles when a repair is
    /// needed (missing/stale/dead/config-changed registrations). Exits when
    /// `cancel` fires or the registrar shuts down.
    pub fn spawn_drift_watch<F>(
        self: &Arc<Self>,
        trunks_fn: F,
        interval: Duration,
        cancel: CancellationToken,
    ) where
        F: Fn() -> HashMap<String, TrunkConfig> + Send + 'static,
    {
        let registrar = Arc::clone(self);
        let parent = self.parent_cancel.clone();
        let _ = crate::utils::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = parent.cancelled() => break,
                    _ = ticker.tick() => {
                        let trunks = trunks_fn();
                        if registrar.has_lease_store() {
                            // Lease ownership is renewed (or acquired after
                            // expiry) on every tick; reconcile is idempotent
                            // for unchanged registrations.
                            registrar.reconcile(&trunks).await;
                        }
                        let drift = registrar.detect_drift(&trunks);
                        *registrar.last_drift.write().unwrap() = Some(drift.clone());
                        if drift.needs_heal() {
                            if registrar.has_lease_store() {
                                debug!(
                                    missing = ?drift.missing,
                                    stale = ?drift.stale,
                                    dead_task = ?drift.dead_task,
                                    config_changed = ?drift.config_changed,
                                    "trunk registration drift persists after lease-aware reconcile"
                                );
                            } else {
                                warn!(
                                    missing = ?drift.missing,
                                    stale = ?drift.stale,
                                    dead_task = ?drift.dead_task,
                                    config_changed = ?drift.config_changed,
                                    "trunk registration drift detected; reconciling"
                                );
                                registrar.reconcile(&trunks).await;
                            }
                        } else if !drift.is_clean() {
                            debug!(
                                unhealthy = ?drift.unhealthy,
                                standby = ?drift.standby,
                                invalid_profile = ?drift.invalid_profile,
                                "trunk registration drift check: needs attention"
                            );
                        }
                    }
                }
            }
        });
    }

    /// Stop all registrations (used on shutdown) and release held leases.
    pub async fn stop_all(&self) {
        self.parent_cancel.cancel();
        let _guard = self.lifecycle.lock().await;
        let lease_store = {
            self.lease_store
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        };
        let node_id = {
            self.node_id
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        };
        let names: Vec<String> = self.registrations.iter().map(|r| r.key().clone()).collect();
        for name in &names {
            self.stop_registration(name).await;
        }
        let held: Vec<String> = self.held_leases.iter().map(|r| r.key().clone()).collect();
        for name in held {
            self.release_lease(&lease_store, &node_id, &name).await;
        }
    }

    /// Stop registration for a single trunk, sending un-REGISTER.
    async fn stop_registration(&self, name: &str) {
        if let Some((_, mut active)) = self.registrations.remove(name) {
            active.cancel.cancel();
            // Allow a best-effort un-REGISTER, but do not block reload indefinitely
            // when the previous registrar is unreachable. Join before replacing it
            // so the old task cannot overwrite the new registration's status.
            if timeout(Duration::from_secs(3), &mut active.task).await.is_err() {
                active.task.abort();
                let _ = active.task.await;
            }
        }
        // Preserve the lease owner/epoch stamp across a registration restart:
        // `reconcile` stamps ownership BEFORE calling `stop_registration`, so
        // removing the entire row would hide the active lease from
        // `/ami/v1/trunk_registrations`. Without a lease, clear the row as usual.
        if let Some((_, mut status)) = self.statuses.remove(name)
            && (status.owner_node.is_some() || status.lease_epoch.is_some())
        {
            status.registered = false;
            status.last_register_at = None;
            status.expires = None;
            status.error = None;
            status.remote_addr = None;
            self.statuses.insert(name.to_string(), status);
        }
    }

    /// Spawn a background task for trunk registration.
    fn start_registration(&self, name: String, config: TrunkConfig, endpoint: EndpointInnerRef,
        network: Option<(NetworkProfile, ProxyConfig)>, contact_policy: String) {
        let child_token = self.parent_cancel.child_token();
        let task_config = config.clone();
        let task_name = name.clone();
        let task_cancel = child_token.clone();
        let statuses = self.statuses.clone();

        let task = crate::utils::spawn(async move {
            registration_loop(task_name, task_config, task_cancel, statuses, endpoint, network).await;
        });
        self.registrations.insert(name, ActiveRegistration {
            config,
            contact_policy,
            cancel: child_token,
            task,
        });
    }
}

/// Resolve the trunk's outbound proxy (`host[:port]` or SIP URI) to the
/// address REGISTERs are sent to. `None` when no proxy is configured.
async fn resolve_outbound_proxy(proxy: Option<&str>) -> Result<Option<SocketAddr>> {
    let Some(proxy) = proxy.map(str::trim).filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    let uri = parse_trunk_uri(proxy)?;
    let port = uri.host_with_port.port.map(|p| p.0).unwrap_or(5060);
    let host = uri.host().to_string();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| anyhow::anyhow!("cannot resolve outbound proxy '{proxy}': {e}"))?
        .next()
        .map(Some)
        .ok_or_else(|| anyhow::anyhow!("outbound proxy '{proxy}' resolved to no address"))
}

/// Long-running loop that maintains registration for a single trunk.
async fn registration_loop(
    name: String,
    config: TrunkConfig,
    cancel: CancellationToken,
    statuses: Arc<DashMap<String, TrunkRegistrationStatus>>,
    endpoint: EndpointInnerRef,
    network: Option<(NetworkProfile, ProxyConfig)>,
) {
    let expires = config.register_expires.unwrap_or(DEFAULT_REGISTER_EXPIRES);
    // Initial guess from the requested expires; recomputed from the
    // server-granted lifetime after every successful REGISTER.
    let mut refresh_after = if expires > REFRESH_MARGIN_SECS {
        Duration::from_secs((expires - REFRESH_MARGIN_SECS) as u64)
    } else {
        Duration::from_secs(expires as u64 / 2)
    };

    // Build server URI.
    let server_uri = match parse_trunk_uri(&config.dest) {
        Ok(uri) => uri,
        Err(err) => {
            error!(trunk = %name, error = %err, "failed to parse trunk destination for registration");
            update_status(
                &statuses,
                &name,
                false,
                None,
                Some(format!("URI parse error: {err}")),
                None,
            );
            return;
        }
    };

    // Build credential if the trunk has auth configured.
    let credential = match (&config.username, &config.password) {
        (Some(user), Some(pass)) => Some(Credential {
            username: user.clone(),
            auth_username: config.auth_username.clone(),
            password: pass.clone(),
            realm: None, // extracted from server challenge
        }),
        (Some(user), None) => Some(Credential {
            username: user.clone(),
            auth_username: config.auth_username.clone(),
            password: String::new(),
            realm: None,
        }),
        _ => None,
    };

    let mut registration = Registration::new(endpoint, credential);
    let mut extra_headers: Vec<_> = config.register_extra_headers.iter().flatten()
        .filter(|(name, _)| !name.trim().is_empty())
        .map(|(name, value)| (name.trim(), value.trim()))
        .collect();
    extra_headers.sort();
    registration.extra_headers = extra_headers.into_iter()
        .map(|(name, value)| rsipstack::sip::headers::make_header(name, value.to_string()))
        .collect();

    let remote_str = server_uri.to_string();

    loop {
        // Send through the outbound proxy (re-resolved each round); the
        // registrar in `dest` stays in Request-URI/From/To, unresolved.
        let result = match resolve_outbound_proxy(config.outbound_proxy.as_deref()).await {
            Ok(proxy) => {
                registration.outbound_proxy = proxy;
                async {
                    if let Some((profile, proxy_config)) = &network {
                        let destination = match proxy {
                            Some(addr) => Some(addr),
                            None => resolve_outbound_proxy(Some(&server_uri.to_string())).await?,
                        };
                        let transport = server_uri.params.iter().find_map(|p| match p {
                            rsipstack::sip::Param::Transport(t) => Some(*t),
                            _ => None,
                        }).unwrap_or(if server_uri.scheme == Some(rsipstack::sip::Scheme::Sips) {
                            rsipstack::sip::Transport::Tls
                        } else {
                            rsipstack::sip::Transport::Udp
                        });
                        let mut profile = profile.clone();
                        if profile.sip_external_ip.is_none() {
                            if let Some(url) = &profile.auto_sip_external_ip {
                                profile.sip_external_ip = Some(crate::auto_external_ip::detect_external_ip(url).await?.to_string());
                            }
                        }
                        if profile.external_ip.is_none() && profile.sip_external_ip.is_none() {
                            if let Some(url) = &profile.auto_external_ip {
                                profile.external_ip = Some(crate::auto_external_ip::detect_external_ip(url).await?.to_string());
                            }
                        }
                        let mut proxy_config = proxy_config.clone();
                        proxy_config.addr = profile.effective_bind_ip(&proxy_config.addr, None).to_string();
                        let addr = super::sip_contact::build_contact_sip_addr(
                            &proxy_config, &profile.sip_contact_config(), profile.external_ip.as_deref(),
                            transport, destination.map(|addr| addr.ip()),
                        ).ok_or_else(|| anyhow::anyhow!("no {transport} listener for registration profile '{}'", profile.id))?;
                        registration.contact = Some(rsipstack::sip::typed::Contact {
                            display_name: None,
                            uri: rsipstack::sip::Uri {
                                scheme: Some(rsipstack::sip::Scheme::Sip),
                                auth: config.username.as_ref().map(|user| rsipstack::sip::Auth {
                                    user: user.clone(), password: None,
                                }).or_else(|| server_uri.auth.clone()),
                                host_with_port: addr.addr,
                                params: vec![rsipstack::sip::Param::Transport(transport)],
                                headers: vec![],
                            },
                            params: vec![],
                        });
                    }
                    do_register(&name, &mut registration, &server_uri, expires).await
                }.await
            }
            Err(err) => Err(err),
        };

        match result {
            Ok(actual_expires) => {
                update_status(
                    &statuses,
                    &name,
                    true,
                    Some(actual_expires),
                    None,
                    Some(remote_str.clone()),
                );
                refresh_after = if actual_expires > REFRESH_MARGIN_SECS {
                    Duration::from_secs((actual_expires - REFRESH_MARGIN_SECS) as u64)
                } else {
                    Duration::from_secs((actual_expires.max(2) / 2) as u64)
                };
                info!(
                    trunk = %name,
                    expires = actual_expires,
                    refresh_secs = refresh_after.as_secs(),
                    "trunk registration successful"
                );
            }
            Err(err) => {
                update_status(
                    &statuses,
                    &name,
                    false,
                    None,
                    Some(err.to_string()),
                    Some(remote_str.clone()),
                );
                warn!(trunk = %name, error = %err, "trunk registration failed");
            }
        }

        tokio::select! {
            _ = cancel.cancelled() => {
                // Send un-REGISTER on cancellation.
                info!(trunk = %name, "sending un-REGISTER before shutdown");
                let _ = do_register(&name, &mut registration, &server_uri, 0).await;
                update_status(&statuses, &name, false, None, Some("cancelled".to_string()), None);
                return;
            }
            _ = sleep(refresh_after) => {
                debug!(trunk = %name, refresh_secs = refresh_after.as_secs(), "refreshing trunk registration");
            }
        }
    }
}

/// Perform a single REGISTER transaction via rsipstack's `Registration`.
///
/// Returns the effective expires value from the server response on success.
async fn do_register(
    trunk_name: &str,
    registration: &mut Registration,
    server_uri: &rsipstack::sip::Uri,
    expires: u32,
) -> Result<u32> {
    let response = registration
        .register(server_uri.clone(), Some(expires))
        .await
        .map_err(|e| anyhow::anyhow!("REGISTER transaction error: {e}"))?;

    match response.status_code {
        StatusCode::OK => {
            let actual_expires = registration.expires();
            debug!(trunk = %trunk_name, actual_expires, "REGISTER 200 OK");
            Ok(actual_expires)
        }
        code => Err(anyhow::anyhow!("REGISTER rejected: {}", code)),
    }
}

fn update_status(
    statuses: &Arc<DashMap<String, TrunkRegistrationStatus>>,
    name: &str,
    registered: bool,
    expires: Option<u32>,
    error: Option<String>,
    remote_addr: Option<String>,
) {
    let mut entry = statuses
        .entry(name.to_string())
        .or_insert_with(|| TrunkRegistrationStatus {
            trunk_name: name.to_string(),
            registered: false,
            last_register_at: None,
            expires: None,
            error: None,
            remote_addr: None,
            owner_node: None,
            lease_epoch: None,
        });
    entry.registered = registered;
    entry.last_register_at = Some(Utc::now());
    entry.expires = expires;
    entry.error = error;
    if let Some(addr) = remote_addr {
        entry.remote_addr = Some(addr);
    }
}

/// Stamp the lease owner/epoch on a status row (creating a placeholder row
/// when needed so operators can see which node holds a standby trunk).
fn set_status_owner(
    statuses: &Arc<DashMap<String, TrunkRegistrationStatus>>,
    name: &str,
    owner: Option<String>,
    epoch: Option<i64>,
) {
    let mut entry = statuses
        .entry(name.to_string())
        .or_insert_with(|| TrunkRegistrationStatus {
            trunk_name: name.to_string(),
            registered: false,
            last_register_at: None,
            expires: None,
            error: None,
            remote_addr: None,
            owner_node: None,
            lease_epoch: None,
        });
    entry.owner_node = owner;
    entry.lease_epoch = epoch;
}

// ---------- Tests ----------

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

    #[tokio::test]
    async fn test_reconcile_restarts_changed_registration() {
        use rsipstack::transport::{TransportLayer, udp::UdpConnection};
        use rsipstack::transaction::endpoint::EndpointBuilder;
        use tokio::net::UdpSocket;

        let cancel = CancellationToken::new();
        let transports = TransportLayer::new(cancel.clone());
        let connection = UdpConnection::create_connection(
            "127.0.0.1:0".parse().must(), None, Some(cancel.clone()),
        ).await.must();
        let local_port = connection.get_addr().addr.port.must().0;
        transports.add_transport(connection.into());
        let endpoint = EndpointBuilder::new()
            .with_cancel_token(cancel.clone())
            .with_transport_layer(transports)
            .build();
        let _incoming = endpoint.incoming_transactions().must();
        let registrar = TrunkRegistrar::new();
        registrar.set_endpoint(endpoint.inner.clone());
        let endpoint_task = tokio::spawn(async move { endpoint.serve().await });
        let (sent, mut received) = tokio::sync::mpsc::unbounded_channel();
        let mut addresses = Vec::new();
        let mut servers = Vec::new();
        for index in 0..2 {
            let socket = UdpSocket::bind("127.0.0.1:0").await.must();
            addresses.push(socket.local_addr().must());
            let sent = sent.clone();
            servers.push(tokio::spawn(async move {
                let mut buffer = [0u8; 8192];
                loop {
                    let (size, peer) = socket.recv_from(&mut buffer).await.must();
                    let request = String::from_utf8(buffer[..size].to_vec()).must();
                    if request.contains("X-Challenge: yes") {
                        if let Some(value) = request.lines().find_map(|line| line.strip_prefix("Authorization: ")) {
                            let auth = rsipstack::sip::typed::Authorization::parse(value).must();
                            assert!(rsipstack::dialog::authenticate::verify_digest(
                                &auth, "ims-test-password", &rsipstack::sip::Method::Register, value,
                            ), "invalid Digest response: {request}");
                        }
                    }
                    let challenge = request.contains("X-Challenge: yes")
                        && !request.contains("Authorization:") && !request.contains("Expires: 0\r\n");
                    let mut response = String::from(if challenge {
                        "SIP/2.0 401 Unauthorized\r\n"
                    } else {
                        "SIP/2.0 200 OK\r\n"
                    });
                    for line in request.lines().skip(1) {
                        let Some((name, _)) = line.split_once(':') else { continue };
                        if ["via", "from", "to", "call-id", "cseq", "contact", "expires"]
                            .contains(&name.to_ascii_lowercase().as_str())
                        {
                            if name.eq_ignore_ascii_case("via") && request.contains("X-Challenge: yes") {
                                let contact = request.lines().find(|line| line.starts_with("Contact:")).must();
                                let address = contact.split('@').nth(1).must().split([';', '>']).next().must();
                                let (host, port) = address.rsplit_once(':').must();
                                response.push_str(&line.replace(";rport", &format!(";received={host};rport={port}")));
                            } else {
                                response.push_str(line);
                            }
                            response.push_str("\r\n");
                        }
                    }
                    if challenge {
                        response.push_str("WWW-Authenticate: Digest realm=\"ims.test\", nonce=\"test-nonce\", algorithm=MD5, qop=\"auth\"\r\n");
                    }
                    response.push_str("Content-Length: 0\r\n\r\n");
                    socket.send_to(response.as_bytes(), peer).await.must();
                    if sent.send((index, request)).is_err() { break; }
                }
            }));
        }
        let mut trunks = HashMap::from([("trunk".to_string(), TrunkConfig {
            dest: addresses[0].to_string(),
            username: Some("alice".into()),
            register_enabled: Some(true),
            register_expires: Some(300),
            register_extra_headers: Some(HashMap::from([
                (" X-Tenant-Id ".into(), " tenant-42 ".into()),
                ("User-Agent".into(), "Carrier UA".into()),
                (" ".into(), "ignored".into()),
            ])),
            ..Default::default()
        })]);
        registrar.reconcile(&trunks).await;
        let (server, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
        assert_eq!(server, 0);
        assert!(request.starts_with(&format!("REGISTER sip:{} ", addresses[0])));
        assert!(request.contains("X-Tenant-Id: tenant-42\r\n"));
        assert!(request.contains("User-Agent: Carrier UA\r\n"));
        assert_eq!(request.matches("User-Agent:").count(), 1);
        assert!(!request.contains("ignored"));
        // Unrelated call-routing changes must not churn registrations.
        trunks.get_mut("trunk").must().max_calls = Some(10);
        registrar.reconcile(&trunks).await;
        assert!(timeout(Duration::from_millis(100), received.recv()).await.is_err());

        trunks.get_mut("trunk").must().dest = addresses[1].to_string();
        registrar.reconcile(&trunks).await;
        let (server, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
        assert_eq!(server, 0);
        assert!(request.contains("Expires: 0\r\n"));
        assert!(request.contains("X-Tenant-Id: tenant-42\r\n"));
        let (server, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
        assert_eq!(server, 1);
        assert!(request.starts_with(&format!("REGISTER sip:{} ", addresses[1])));
        timeout(Duration::from_secs(2), async {
            loop {
                if registrar.get_status("trunk").is_some_and(|status| {
                    status.registered && status.remote_addr == Some(format!("sip:{}", addresses[1]))
                }) { break; }
                tokio::task::yield_now().await;
            }
        }).await.must();
        // Credentials also belong to the registration task's configuration.
        trunks.get_mut("trunk").must().username = Some("bob".into());
        registrar.reconcile(&trunks).await;
        let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
        assert!(request.contains("Expires: 0\r\n"));
        let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
        assert!(request.contains("sip:bob@"));

        // Reloading only the custom headers must replace the registration too.
        trunks.get_mut("trunk").must().register_extra_headers = Some(HashMap::from([
            ("X-Tenant-Id".into(), "tenant-43".into()),
        ]));
        registrar.reconcile(&trunks).await;
        let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
        assert!(request.contains("Expires: 0\r\n"));
        assert!(request.contains("X-Tenant-Id: tenant-42\r\n"));
        let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
        assert!(request.contains("X-Tenant-Id: tenant-43\r\n"));
        assert!(!request.contains("User-Agent: Carrier UA\r\n"));

        // The first REGISTER must use the selected IMS profile, even though
        // the shared socket and default profile belong to another network.
        let wan: NetworkProfile = toml::from_str("id = 'wan'\nbind_ip = '192.168.10.252'").must();
        let mut ims: NetworkProfile = toml::from_str("id = 'ims'\nbind_ip = '10.20.30.10'").must();
        let proxy = ProxyConfig {
            addr: "192.168.10.252".into(), udp_port: Some(local_port), ..Default::default()
        };
        registrar.set_network_profiles(vec![wan.clone(), ims.clone()], wan.clone(), proxy.clone());
        trunks.get_mut("trunk").must().profile = Some("ims".into());
        trunks.get_mut("trunk").must().auth_username = Some("bob@ims.test".into());
        trunks.get_mut("trunk").must().password = Some("ims-test-password".into());
        trunks.get_mut("trunk").must().dest = "sip:ims.invalid".into();
        trunks.get_mut("trunk").must().outbound_proxy = Some(addresses[1].to_string());
        trunks.get_mut("trunk").must().register_extra_headers = Some(HashMap::from([
            ("X-Challenge".into(), "yes".into()),
        ]));
        registrar.reconcile(&trunks).await;
        let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
        assert!(request.contains("Expires: 0\r\n"));
        for authenticated in [false, true] {
            let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
            assert!(request.contains(&format!("Contact: <sip:bob@10.20.30.10:{local_port};transport=UDP>")), "{request}");
            assert_eq!(request.contains("Authorization:"), authenticated, "{request}");
            assert!(request.starts_with("REGISTER sip:ims.invalid SIP/2.0"), "{request}");
            assert!(request.contains("From: <sip:bob@ims.invalid>"), "{request}");
            assert!(request.contains("To: <sip:bob@ims.invalid>"), "{request}");
            if authenticated {
                assert!(request.contains("username=\"bob@ims.test\""), "{request}");
            }
        }
        registrar.reconcile(&trunks).await;
        assert!(timeout(Duration::from_millis(100), received.recv()).await.is_err());

        // Changing only the Digest identity must restart the task without
        // changing From/To or Contact. Clearing it restores the legacy fallback.
        for auth_username in [Some("private-bob@ims.test"), None] {
            trunks.get_mut("trunk").must().auth_username = auth_username.map(str::to_string);
            registrar.reconcile(&trunks).await;
            let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
            assert!(request.contains("Expires: 0\r\n"));
            for authenticated in [false, true] {
                let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
                assert!(request.contains("From: <sip:bob@ims.invalid>"), "{request}");
                assert!(request.contains("To: <sip:bob@ims.invalid>"), "{request}");
                assert!(request.contains(&format!("Contact: <sip:bob@10.20.30.10:{local_port};transport=UDP>")), "{request}");
                if authenticated {
                    assert!(request.contains(&format!("username=\"{}\"", auth_username.unwrap_or("bob"))), "{request}");
                }
            }
        }

        // Editing the same profile id must update the first Contact too.
        ims.sip_external_ip = Some("10.20.30.11".into());
        ims.contact_lan_use_bind = false;
        registrar.set_network_profiles(vec![wan.clone(), ims], wan, proxy);
        registrar.reconcile(&trunks).await;
        let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
        assert!(request.contains("Expires: 0\r\n"));
        for _ in 0..2 {
            let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
            assert!(request.contains(&format!("Contact: <sip:bob@10.20.30.11:{local_port};transport=UDP>")), "{request}");
        }

        // Falling back to the default profile must not retain the IMS address.
        trunks.get_mut("trunk").must().profile = None;
        registrar.reconcile(&trunks).await;
        let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
        assert!(request.contains("Expires: 0\r\n"));
        for _ in 0..2 {
            let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
            assert!(request.contains(&format!("Contact: <sip:bob@192.168.10.252:{local_port};transport=UDP>")), "{request}");
        }

        trunks.get_mut("trunk").must().disabled = Some(true);
        registrar.reconcile(&trunks).await;
        let (_, request) = timeout(Duration::from_secs(2), received.recv()).await.must().must();
        assert!(request.contains("Expires: 0\r\n"));
        assert!(registrar.get_status("trunk").is_none());
        assert!(registrar.registrations.is_empty());
        registrar.stop_all().await;
        cancel.cancel();
        endpoint_task.abort();
        for server in servers { server.abort(); }
    }

    #[tokio::test]
    async fn test_resolve_outbound_proxy() {
        assert_eq!(resolve_outbound_proxy(None).await.must(), None);
        assert_eq!(resolve_outbound_proxy(Some("  ")).await.must(), None);
        assert_eq!(
            resolve_outbound_proxy(Some("10.0.0.1:5080")).await.must(),
            Some("10.0.0.1:5080".parse().must())
        );
        assert_eq!(
            resolve_outbound_proxy(Some("sip:10.0.0.1;lr")).await.must(),
            Some("10.0.0.1:5060".parse().must())
        );
        let local = resolve_outbound_proxy(Some("localhost:5070")).await.must().must();
        assert!(local.ip().is_loopback() && local.port() == 5070);
    }

    #[test]
    fn test_parse_trunk_uri() {
        let uri = parse_trunk_uri("sip:provider.com").must();
        assert_eq!(uri.to_string(), "sip:provider.com");

        let uri = parse_trunk_uri("sip:provider.com:5060").must();
        assert_eq!(uri.to_string(), "sip:provider.com:5060");

        let uri = parse_trunk_uri("sip:user@provider.com").must();
        assert_eq!(uri.to_string(), "sip:user@provider.com");

        let uri = parse_trunk_uri("10.0.0.1:5060").must();
        assert_eq!(uri.to_string(), "sip:10.0.0.1:5060");

        let uri = parse_trunk_uri("provider.com").must();
        assert_eq!(uri.to_string(), "sip:provider.com");

        let uri = parse_trunk_uri("<SIPS:user@provider.com:5061>").must();
        assert_eq!(uri.to_string(), "sips:user@provider.com:5061");
    }

    #[test]
    fn test_trunk_registrar_creation() {
        let registrar = TrunkRegistrar::new();
        let statuses = registrar.get_statuses();
        assert!(statuses.is_empty());
        assert!(registrar.get_status("nonexistent").is_none());
    }

    #[test]
    fn test_update_status() {
        let statuses = Arc::new(DashMap::new());

        update_status(
            &statuses,
            "trunk1",
            true,
            Some(300),
            None,
            Some("sip:1.2.3.4:5060".to_string()),
        );

        let s = statuses.get("trunk1").map(|r| r.value().clone()).must();
        assert!(s.registered);
        assert_eq!(s.expires, Some(300));
        assert!(s.error.is_none());
        assert_eq!(s.remote_addr.as_deref(), Some("sip:1.2.3.4:5060"));
        assert!(s.last_register_at.is_some());
    }

    #[test]
    fn test_update_status_error() {
        let statuses = Arc::new(DashMap::new());

        update_status(
            &statuses,
            "trunk2",
            false,
            None,
            Some("timeout".to_string()),
            Some("sip:1.2.3.4:5060".to_string()),
        );

        let s = statuses.get("trunk2").map(|r| r.value().clone()).must();
        assert!(!s.registered);
        assert_eq!(s.error.as_deref(), Some("timeout"));
    }

    #[tokio::test]
    async fn test_reconcile_without_endpoint_is_noop() {
        let registrar = TrunkRegistrar::new();

        let mut trunks = HashMap::new();
        trunks.insert(
            "test-trunk".to_string(),
            TrunkConfig {
                dest: "sip:192.0.2.1:5060".to_string(),
                username: Some("user".to_string()),
                password: Some("pass".to_string()),
                register_enabled: Some(true),
                register_expires: Some(60),
                ..Default::default()
            },
        );

        // Without endpoint set, reconcile should be a no-op.
        registrar.reconcile(&trunks).await;
        {
            assert!(registrar.registrations.is_empty());
        }
    }

    #[tokio::test]
    async fn test_reconcile_before_set_endpoint_then_after() {
        let registrar = TrunkRegistrar::new();

        let mut trunks = HashMap::new();
        trunks.insert(
            "trunk-a".to_string(),
            TrunkConfig {
                dest: "sip:192.0.2.1:5060".to_string(),
                username: Some("user".to_string()),
                password: Some("pass".to_string()),
                register_enabled: Some(true),
                register_expires: Some(60),
                ..Default::default()
            },
        );

        // First call without endpoint — must be silent no-op.
        registrar.reconcile(&trunks).await;
        assert!(
            registrar.registrations.is_empty(),
            "no token should be created before set_endpoint"
        );

        // Status should also be absent.
        assert!(registrar.get_status("trunk-a").is_none());
    }

    /// A disabled trunk must not be registered even when register_enabled=true.
    #[tokio::test]
    async fn test_reconcile_disabled_trunk_is_skipped() {
        let registrar = TrunkRegistrar::new();

        let mut trunks = HashMap::new();
        trunks.insert(
            "disabled-trunk".to_string(),
            TrunkConfig {
                dest: "sip:192.0.2.1:5060".to_string(),
                username: Some("u".to_string()),
                password: Some("p".to_string()),
                register_enabled: Some(true),
                disabled: Some(true),
                ..Default::default()
            },
        );

        registrar.reconcile(&trunks).await;
        assert!(
            registrar.registrations.is_empty(),
            "disabled trunk must not spawn a registration task"
        );
    }

    #[test]
    fn test_detect_drift_reports_missing_trunks() {
        let registrar = TrunkRegistrar::new();
        let trunks = HashMap::from([
            (
                "enabled".to_string(),
                TrunkConfig {
                    dest: "sip:192.0.2.1:5060".to_string(),
                    register_enabled: Some(true),
                    ..Default::default()
                },
            ),
            (
                "disabled".to_string(),
                TrunkConfig {
                    dest: "sip:192.0.2.2:5060".to_string(),
                    register_enabled: Some(true),
                    disabled: Some(true),
                    ..Default::default()
                },
            ),
            (
                "no-register".to_string(),
                TrunkConfig {
                    dest: "sip:192.0.2.3:5060".to_string(),
                    ..Default::default()
                },
            ),
        ]);
        let drift = registrar.detect_drift(&trunks);
        assert_eq!(drift.missing, vec!["enabled".to_string()]);
        assert!(drift.stale.is_empty());
        assert!(drift.dead_task.is_empty());
        assert!(drift.needs_heal());
        assert!(!drift.is_clean());
        assert!(registrar.detect_drift(&HashMap::new()).is_clean());
    }

    #[tokio::test]
    async fn test_detect_drift_reports_dead_task_and_stale_registration() {
        let registrar = TrunkRegistrar::new();
        let mut finished = tokio::spawn(async {});
        while !finished.is_finished() {
            tokio::task::yield_now().await;
        }
        // Poll the completed handle so its inner state is settled before moving.
        let _ = (&mut finished).await;
        let pending = tokio::spawn(std::future::pending::<()>());
        let trunk_cfg = TrunkConfig {
            dest: "sip:192.0.2.1:5060".to_string(),
            register_enabled: Some(true),
            ..Default::default()
        };
        registrar.registrations.insert(
            "dead".to_string(),
            ActiveRegistration {
                config: trunk_cfg.clone(),
                contact_policy: String::new(),
                cancel: CancellationToken::new(),
                task: finished,
            },
        );
        registrar.registrations.insert(
            "stale".to_string(),
            ActiveRegistration {
                config: TrunkConfig::default(),
                contact_policy: String::new(),
                cancel: CancellationToken::new(),
                task: pending,
            },
        );
        let trunks = HashMap::from([
            ("dead".to_string(), trunk_cfg),
            (
                "missing".to_string(),
                TrunkConfig {
                    dest: "sip:192.0.2.9:5060".to_string(),
                    register_enabled: Some(true),
                    ..Default::default()
                },
            ),
        ]);
        let drift = registrar.detect_drift(&trunks);
        assert_eq!(drift.dead_task, vec!["dead".to_string()]);
        assert_eq!(drift.missing, vec!["missing".to_string()]);
        assert_eq!(drift.stale, vec!["stale".to_string()]);
        assert!(drift.needs_heal());

        if let Some((_, active)) = registrar.registrations.remove("stale") {
            active.cancel.cancel();
            active.task.abort();
        }
    }

    #[tokio::test]
    async fn test_detect_drift_reports_config_change_and_invalid_profile() {
        let registrar = TrunkRegistrar::new();
        let old = TrunkConfig {
            dest: "sip:192.0.2.1:5060".to_string(),
            register_enabled: Some(true),
            register_expires: Some(60),
            ..Default::default()
        };
        let new = TrunkConfig {
            dest: "sip:192.0.2.2:5060".to_string(),
            register_enabled: Some(true),
            register_expires: Some(60),
            ..Default::default()
        };
        let pending = tokio::spawn(std::future::pending::<()>());
        registrar.registrations.insert(
            "changed".to_string(),
            ActiveRegistration {
                config: old,
                contact_policy: String::new(),
                cancel: CancellationToken::new(),
                task: pending,
            },
        );
        let wan: NetworkProfile = toml::from_str("id = 'wan'").must();
        let proxy = ProxyConfig::default();
        registrar.set_network_profiles(vec![wan.clone()], wan, proxy);
        let trunks = HashMap::from([
            ("changed".to_string(), new),
            (
                "bad-profile".to_string(),
                TrunkConfig {
                    dest: "sip:192.0.2.3:5060".to_string(),
                    register_enabled: Some(true),
                    profile: Some("unknown".to_string()),
                    ..Default::default()
                },
            ),
        ]);
        let drift = registrar.detect_drift(&trunks);
        assert_eq!(drift.config_changed, vec!["changed".to_string()]);
        assert_eq!(drift.invalid_profile, vec!["bad-profile".to_string()]);
        assert!(drift.missing.is_empty());
        assert!(drift.needs_heal());

        if let Some((_, active)) = registrar.registrations.remove("changed") {
            active.cancel.cancel();
            active.task.abort();
        }
    }

    #[tokio::test]
    async fn test_lease_allows_single_owner_and_failover() -> anyhow::Result<()> {
        use crate::proxy::trunk_lease::MemoryTrunkLeaseStore;
        use rsipstack::transport::{TransportLayer, udp::UdpConnection};
        use rsipstack::transaction::endpoint::EndpointBuilder;
        use tokio::net::UdpSocket;

        let cancel = CancellationToken::new();
        let transports = TransportLayer::new(cancel.clone());
        let connection =
            UdpConnection::create_connection("127.0.0.1:0".parse()?, None, Some(cancel.clone()))
                .await?;
        transports.add_transport(connection.into());
        let endpoint = EndpointBuilder::new()
            .with_cancel_token(cancel.clone())
            .with_transport_layer(transports)
            .build();
        let _incoming = endpoint
            .incoming_transactions()
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let inner = endpoint.inner.clone();
        let endpoint_task = tokio::spawn(async move { endpoint.serve().await });

        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = socket.local_addr()?;
        let server = tokio::spawn(async move {
            let mut buffer = [0u8; 8192];
            loop {
                let Ok((size, peer)) = socket.recv_from(&mut buffer).await else {
                    break;
                };
                let request = String::from_utf8_lossy(&buffer[..size]).into_owned();
                if !request.starts_with("REGISTER ") {
                    continue;
                }
                let mut response = String::from("SIP/2.0 200 OK\r\n");
                for line in request.lines().skip(1) {
                    let Some((name, _)) = line.split_once(':') else {
                        continue;
                    };
                    if ["via", "from", "to", "call-id", "cseq", "contact", "expires"]
                        .contains(&name.trim().to_ascii_lowercase().as_str())
                    {
                        response.push_str(line);
                        response.push_str("\r\n");
                    }
                }
                response.push_str("Content-Length: 0\r\n\r\n");
                let _ = socket.send_to(response.as_bytes(), peer).await;
            }
        });

        let store: Arc<dyn TrunkLeaseStore> = Arc::new(MemoryTrunkLeaseStore::new());
        let reg_a = Arc::new(TrunkRegistrar::new());
        reg_a.set_node_id("node-a");
        reg_a.set_lease_store(store.clone());
        reg_a.set_endpoint(inner.clone());
        let reg_b = Arc::new(TrunkRegistrar::new());
        reg_b.set_node_id("node-b");
        reg_b.set_lease_store(store.clone());
        reg_b.set_endpoint(inner.clone());
        let trunks = HashMap::from([(
            "trunk".to_string(),
            TrunkConfig {
                dest: addr.to_string(),
                register_enabled: Some(true),
                ..Default::default()
            },
        )]);

        reg_a.reconcile(&trunks).await;
        reg_b.reconcile(&trunks).await;
        assert_eq!(reg_a.lease_epoch("trunk"), Some(1));
        assert_eq!(reg_b.lease_epoch("trunk"), None);
        assert!(reg_a.get_status("trunk").is_some_and(|s| {
            s.owner_node.as_deref() == Some("node-a") && s.lease_epoch == Some(1)
        }), "owner status must retain lease owner/epoch across registration restart");
        assert!(reg_b.get_status("trunk").is_some_and(|s| {
            !s.registered
                && s.owner_node.as_deref() == Some("node-a")
                && s.lease_epoch == Some(1)
        }));
        let drift_b = reg_b.detect_drift(&trunks);
        assert_eq!(drift_b.standby, vec!["trunk".to_string()]);
        assert!(drift_b.missing.is_empty());

        timeout(Duration::from_secs(2), async {
            loop {
                if reg_a.get_status("trunk").is_some_and(|s| s.registered) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("node-a registration did not complete"))?;

        // Simulate node-a losing its lease (crash/expiry): node-b takes over.
        assert!(
            store
                .release("trunk", "node-a", 1)
                .await
                .map_err(anyhow::Error::msg)?
        );
        reg_b.reconcile(&trunks).await;
        assert_eq!(reg_b.lease_epoch("trunk"), Some(1));
        timeout(Duration::from_secs(2), async {
            loop {
                if reg_b.get_status("trunk").is_some_and(|s| s.registered) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("node-b registration did not complete"))?;

        // The old owner notices on its next reconcile and steps down.
        reg_a.reconcile(&trunks).await;
        assert_eq!(reg_a.lease_epoch("trunk"), None);
        assert!(reg_a.detect_drift(&trunks).missing.is_empty());
        assert!(reg_a
            .get_status("trunk")
            .is_none_or(|status| !status.registered));

        reg_a.stop_all().await;
        reg_b.stop_all().await;
        assert!(store
            .owner("trunk", Utc::now().timestamp_millis())
            .await
            .map_err(anyhow::Error::msg)?
            .is_none());
        cancel.cancel();
        endpoint_task.abort();
        server.abort();
        Ok(())
    }
}
