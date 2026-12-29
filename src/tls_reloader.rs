//! TLS Certificate Reloader Module
//!
//! This module provides hot-reload functionality for TLS certificates.
//! It allows updating HTTPS (axum) and SIP TLS (rsipstack) certificates
//! without restarting the server.

use std::sync::Arc;
use tokio::sync::RwLock;
use tracing::{error, info, warn};

/// Trait for HTTPS certificate reloader (axum-server)
pub trait HttpsReloader: Send + Sync {
    /// Reload HTTPS certificate from PEM files
    fn reload_https(
        &self,
        cert_path: &str,
        key_path: &str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + '_>>;
}

#[async_trait::async_trait]
pub trait SipTlsReloader: Send + Sync {
    /// Reload SIP TLS certificate from PEM data
    async fn reload_sip_tls(&self, cert_pem: Vec<u8>, key_pem: Vec<u8>) -> anyhow::Result<()>;
}

/// Unified TLS Reloader Registry
///
/// Manages both HTTPS and SIP TLS reloaders, allowing ACME addon
/// to trigger certificate reloads after auto-renewal.
pub struct TlsReloaderRegistry {
    https: Arc<RwLock<Option<Arc<dyn HttpsReloader>>>>,
    sip_tls: Arc<RwLock<Option<Arc<dyn SipTlsReloader>>>>,
}

impl TlsReloaderRegistry {
    /// Create a new empty registry
    pub fn new() -> Self {
        Self {
            https: Arc::new(RwLock::new(None)),
            sip_tls: Arc::new(RwLock::new(None)),
        }
    }

    /// Register an HTTPS reloader
    pub async fn register_https(&self, reloader: Arc<dyn HttpsReloader>) {
        let mut guard = self.https.write().await;
        *guard = Some(reloader);
        info!("HTTPS TLS reloader registered");
    }

    /// Register a SIP TLS reloader
    pub async fn register_sip_tls(&self, reloader: Arc<dyn SipTlsReloader>) {
        let mut guard = self.sip_tls.write().await;
        *guard = Some(reloader);
        info!("SIP TLS reloader registered");
    }

    /// Check if HTTPS reloader is registered
    pub async fn has_https_reloader(&self) -> bool {
        self.https.read().await.is_some()
    }

    /// Check if SIP TLS reloader is registered
    pub async fn has_sip_tls_reloader(&self) -> bool {
        self.sip_tls.read().await.is_some()
    }

    /// Reload HTTPS certificate
    ///
    /// Invariant: `https`/`sip_tls` are written only once, at startup
    /// registration (`register_https`/`register_sip_tls`). Holding the read
    /// guard across the reload `.await` is therefore safe — reloads serialize
    /// against each other and against (at most one) registration.
    pub async fn reload_https(&self, cert_path: &str, key_path: &str) -> anyhow::Result<()> {
        let guard = self.https.read().await;
        if let Some(reloader) = guard.as_ref() {
            info!(
                "Reloading HTTPS certificate from {} and {}",
                cert_path, key_path
            );
            reloader.reload_https(cert_path, key_path).await?;
            info!("HTTPS certificate reloaded successfully");
            Ok(())
        } else {
            warn!("No HTTPS reloader registered, skipping reload");
            Err(anyhow::anyhow!("No HTTPS reloader registered"))
        }
    }

    /// Reload SIP TLS certificate
    pub async fn reload_sip_tls(&self, cert_pem: Vec<u8>, key_pem: Vec<u8>) -> anyhow::Result<()> {
        let guard = self.sip_tls.read().await;
        if let Some(reloader) = guard.as_ref() {
            info!("Reloading SIP TLS certificate");
            reloader.reload_sip_tls(cert_pem, key_pem).await?;
            info!("SIP TLS certificate reloaded successfully");
            Ok(())
        } else {
            warn!("No SIP TLS reloader registered, skipping reload");
            Err(anyhow::anyhow!("No SIP TLS reloader registered"))
        }
    }
}

impl Default for TlsReloaderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Wrapper for axum-server's RustlsConfig to enable hot reload
pub struct AxumRustlsReloader {
    config: Arc<axum_server::tls_rustls::RustlsConfig>,
}

impl AxumRustlsReloader {
    /// Create a new reloader from an existing RustlsConfig
    pub fn new(config: Arc<axum_server::tls_rustls::RustlsConfig>) -> Self {
        Self { config }
    }
}

impl HttpsReloader for AxumRustlsReloader {
    fn reload_https(
        &self,
        cert_path: &str,
        key_path: &str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + '_>> {
        let cert_path = cert_path.to_string();
        let key_path = key_path.to_string();
        let config = self.config.clone();
        Box::pin(async move {
            config
                .reload_from_pem_file(&cert_path, &key_path)
                .await
                .map_err(|e| anyhow::anyhow!("Failed to reload HTTPS certificate: {}", e))
        })
    }
}

/// Wrapper for rsipstack's TlsListenerConnection to enable hot reload
pub struct RsipstackTlsReloader {
    listener: rsipstack::transport::TlsListenerConnection,
}

impl RsipstackTlsReloader {
    /// Create a new reloader from an existing TlsListenerConnection
    pub fn new(listener: rsipstack::transport::TlsListenerConnection) -> Self {
        Self { listener }
    }
}

#[async_trait::async_trait]
impl SipTlsReloader for RsipstackTlsReloader {
    async fn reload_sip_tls(&self, cert_pem: Vec<u8>, key_pem: Vec<u8>) -> anyhow::Result<()> {
        self.listener
            .reload_tls_config(cert_pem, key_pem)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to reload SIP TLS certificate: {}", e))
    }
}

/// Resolve a certificate/key pair from explicit config paths, falling back to
/// the first `config/certs/*.crt` + matching `.key` pair used at startup.
pub(crate) async fn resolve_cert_paths(
    cert: Option<&str>,
    key: Option<&str>,
) -> Option<(String, String)> {
    if let (Some(cert), Some(key)) = (cert, key) {
        return Some((cert.to_string(), key.to_string()));
    }
    let cert_dir = std::path::Path::new("config/certs");
    if tokio::fs::try_exists(cert_dir).await.unwrap_or(false)
        && let Ok(mut entries) = tokio::fs::read_dir(cert_dir).await
    {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("crt") {
                let key_path = path.with_extension("key");
                if tokio::fs::try_exists(&key_path).await.unwrap_or(false) {
                    return Some((
                        path.to_string_lossy().to_string(),
                        key_path.to_string_lossy().to_string(),
                    ));
                }
            }
        }
    }
    None
}

/// Outcome of a configured certificate reload.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TlsReloadReport {
    pub https: bool,
    pub sip_tls: bool,
}

/// Reload the currently configured HTTPS and SIP TLS certificates in place.
///
/// Triggered by SIGHUP for manually managed certificates; ACME renewal calls
/// `TlsReloaderRegistry::reload_https` / `reload_sip_tls` directly with its own
/// paths. Each listener is reloaded only if registered; any attempted reload
/// failure is reported as an error so operators can detect stale certificates.
pub async fn reload_configured_certificates(
    state: &crate::app::AppState,
) -> anyhow::Result<TlsReloadReport> {
    let Some(registry) = state.tls_reloader.read().await.clone() else {
        return Err(anyhow::anyhow!("TLS reloader registry is not available"));
    };

    let config = state.config();
    let proxy_config = state.sip_server().inner.proxy_config.load();
    let mut report = TlsReloadReport::default();
    let mut errors = Vec::new();

    if registry.has_https_reloader().await {
        match resolve_cert_paths(
            config.ssl_certificate.as_deref(),
            config.ssl_private_key.as_deref(),
        )
        .await
        {
            Some((cert, key)) => {
                if let Err(err) = registry.reload_https(&cert, &key).await {
                    errors.push(format!("HTTPS: {err}"));
                } else {
                    report.https = true;
                }
            }
            None => errors.push("HTTPS: no certificate/key configured".to_string()),
        }
    }

    if registry.has_sip_tls_reloader().await {
        let sip_cert = proxy_config
            .ssl_certificate
            .as_deref()
            .or(config.ssl_certificate.as_deref());
        let sip_key = proxy_config
            .ssl_private_key
            .as_deref()
            .or(config.ssl_private_key.as_deref());
        match resolve_cert_paths(sip_cert, sip_key).await {
            Some((cert, key)) => {
                let reload = async {
                    let cert_pem = tokio::fs::read(&cert).await?;
                    let key_pem = tokio::fs::read(&key).await?;
                    registry.reload_sip_tls(cert_pem, key_pem).await
                }
                .await;
                if let Err(err) = reload {
                    errors.push(format!("SIP TLS: {err}"));
                } else {
                    report.sip_tls = true;
                }
            }
            None => errors.push("SIP TLS: no certificate/key configured".to_string()),
        }
    }

    if !report.https && !report.sip_tls && errors.is_empty() {
        return Err(anyhow::anyhow!("no TLS reloader is registered"));
    }
    if errors.is_empty() {
        Ok(report)
    } else {
        let message = format!("TLS reload failed: {}", errors.join("; "));
        error!("{}", message);
        Err(anyhow::anyhow!(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CountingHttpsReloader {
        calls: std::sync::atomic::AtomicUsize,
        fail: bool,
    }

    impl HttpsReloader for CountingHttpsReloader {
        fn reload_https(
            &self,
            _cert_path: &str,
            _key_path: &str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + '_>> {
            let fail = self.fail;
            Box::pin(async move {
                self.calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if fail {
                    Err(anyhow::anyhow!("invalid https cert"))
                } else {
                    Ok(())
                }
            })
        }
    }

    struct CountingSipTlsReloader {
        calls: std::sync::atomic::AtomicUsize,
        last_cert_len: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl SipTlsReloader for CountingSipTlsReloader {
        async fn reload_sip_tls(&self, cert_pem: Vec<u8>, _key_pem: Vec<u8>) -> anyhow::Result<()> {
            self.calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.last_cert_len
                .store(cert_pem.len(), std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn registry_rejects_reload_before_registration() {
        let registry = TlsReloaderRegistry::new();
        assert!(!registry.has_https_reloader().await);
        assert!(registry.reload_https("cert.pem", "key.pem").await.is_err());
        assert!(registry.reload_sip_tls(vec![], vec![]).await.is_err());
    }

    #[tokio::test]
    async fn registry_dispatches_to_both_reloaders() {
        let registry = TlsReloaderRegistry::new();
        let https = Arc::new(CountingHttpsReloader {
            calls: std::sync::atomic::AtomicUsize::new(0),
            fail: false,
        });
        let sip = Arc::new(CountingSipTlsReloader {
            calls: std::sync::atomic::AtomicUsize::new(0),
            last_cert_len: std::sync::atomic::AtomicUsize::new(0),
        });
        registry.register_https(https.clone()).await;
        registry.register_sip_tls(sip.clone()).await;

        assert!(registry.reload_https("new.crt", "new.key").await.is_ok());
        assert!(registry.reload_sip_tls(b"new-cert".to_vec(), b"new-key".to_vec()).await.is_ok());

        assert_eq!(https.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(sip.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            sip.last_cert_len.load(std::sync::atomic::Ordering::SeqCst),
            b"new-cert".len()
        );

        let failing = Arc::new(CountingHttpsReloader {
            calls: std::sync::atomic::AtomicUsize::new(0),
            fail: true,
        });
        registry.register_https(failing.clone()).await;
        assert!(registry.reload_https("bad.crt", "bad.key").await.is_err());
        assert_eq!(failing.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn explicit_cert_paths_take_precedence_over_autodetect() {
        let pair = resolve_cert_paths(Some("a.crt"), Some("a.key")).await;
        assert_eq!(pair, Some(("a.crt".to_string(), "a.key".to_string())));
        assert!(resolve_cert_paths(None, Some("a.key")).await.is_none());
    }
}
