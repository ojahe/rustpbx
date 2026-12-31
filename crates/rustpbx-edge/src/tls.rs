//! TLS termination for the edge guard proxy (SIP-over-TLS and HTTPS).
//!
//! The edge loads one certificate/key pair and serves it for any SNI. It does
//! not implement per-tenant SNI certificates or ACME; operators using multiple
//! public names should terminate TLS on a dedicated certificate terminator or
//! add per-name certificates in a future revision.

use anyhow::Context;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::sync::Arc;
use tokio_rustls::TlsAcceptor;

/// Build a rustls server config from PEM data. Uses the ring provider
/// explicitly so the edge binary does not depend on global provider state.
pub fn server_config_from_pem(
    cert_pem: &[u8],
    key_pem: &[u8],
) -> anyhow::Result<Arc<rustls::ServerConfig>> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem)
        .collect::<Result<Vec<_>, _>>()
        .context("invalid TLS certificate PEM")?;
    if certs.is_empty() {
        anyhow::bail!("TLS certificate PEM contains no certificates");
    }
    let key = PrivateKeyDer::from_pem_slice(key_pem).context("invalid TLS private key PEM")?;
    #[allow(deprecated)] // ring is the pinned provider for this build
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("TLS protocol versions")?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("certificate/private key mismatch")?;
    Ok(Arc::new(config))
}

pub fn load_acceptor(cert_path: &str, key_path: &str) -> anyhow::Result<TlsAcceptor> {
    let cert_pem =
        std::fs::read(cert_path).with_context(|| format!("cannot read TLS cert {cert_path}"))?;
    let key_pem =
        std::fs::read(key_path).with_context(|| format!("cannot read TLS key {key_path}"))?;
    pub fn build(cert_pem: &[u8], key_pem: &[u8]) -> anyhow::Result<TlsAcceptor> {
        Ok(TlsAcceptor::from(server_config_from_pem(cert_pem, key_pem)?))
    }
    build(&cert_pem, &key_pem)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn generated_certificate_builds_server_config() {
        let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).must();
        let cert = generated.cert.pem();
        let key = generated.signing_key.serialize_pem();
        let config =
            server_config_from_pem(cert.as_bytes(), key.as_bytes()).must();
        assert!(Arc::strong_count(&config) >= 1);
    }

    #[test]
    fn malformed_pem_is_rejected() {
        assert!(server_config_from_pem(b"not a cert", b"not a key").is_err());
    }
}
