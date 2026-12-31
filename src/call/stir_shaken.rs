//! STIR/SHAKEN PASSporT (RFC 8225) signing and verification for SIP
//! `Identity` headers (RFC 8224).
//!
//! Outbound calls can be stamped with an ES256 PASSporT generated from a
//! PKCS#8 P-256 private key; inbound `Identity` headers are verified against
//! configured originator public keys and the resulting attestation is
//! recorded on the session (and therefore in the CDR metadata).

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{
    ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, UnparsedPublicKey,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// SIP header carrying the PASSporT and its parameters.
pub const IDENTITY_HEADER: &str = "Identity";

const MAX_CLOCK_SKEW_SECS: i64 = 60;

fn default_verify_inbound() -> bool {
    true
}

fn default_attestation() -> String {
    "B".to_string()
}

fn default_max_age_secs() -> u64 {
    60
}

fn default_x5u_timeout_secs() -> u64 {
    5
}

fn default_x5u_cache_ttl_secs() -> u64 {
    300
}

fn default_x5u_max_bytes() -> usize {
    65_536
}

fn default_revocation_check() -> String {
    "off".to_string()
}

fn default_crl_timeout_secs() -> u64 {
    5
}

fn default_crl_cache_ttl_secs() -> u64 {
    300
}

fn default_crl_max_bytes() -> usize {
    1_048_576
}

fn default_ocsp_timeout_secs() -> u64 {
    5
}

fn default_ocsp_cache_ttl_secs() -> u64 {
    300
}

fn default_ocsp_max_bytes() -> usize {
    65_536
}

/// Certificate revocation policy for verified PASSporT certificate chains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RevocationMode {
    Off,
    Crl,
    Ocsp,
}

/// `[proxy.stir_shaken]` configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StirShakenConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Verify the `Identity` header of inbound INVITEs. Defaults to true.
    #[serde(default = "default_verify_inbound")]
    pub verify_inbound: bool,
    /// PEM file with a PKCS#8 EC P-256 private key used to sign outbound calls.
    #[serde(default)]
    pub private_key_path: Option<String>,
    /// Certificate URL placed in the PASSporT `x5u` header and the Identity
    /// `info` parameter.
    #[serde(default)]
    pub cert_url: Option<String>,
    /// Origination identifier placed in the PASSporT `origid` claim.
    #[serde(default)]
    pub origid: Option<String>,
    /// Attestation level (`A`, `B` or `C`). Defaults to `B`.
    #[serde(default = "default_attestation")]
    pub attestation: String,
    /// Maximum accepted PASSporT age in seconds. Defaults to 60.
    #[serde(default = "default_max_age_secs")]
    pub max_age_secs: u64,
    /// Originator -> P-256 public key used to verify inbound PASSporTs. The
    /// value may be a base64 uncompressed point (65 bytes), a base64 SPKI DER
    /// or a PEM `PUBLIC KEY` block. The key `"*"` acts as a wildcard.
    #[serde(default)]
    pub verify_keys: HashMap<String, String>,
    /// Trust anchors for PASSporT certificate chains: a PEM file, a directory
    /// of PEM certificate files, inline PEM text, or a `file:` secret
    /// reference resolving to PEM text.
    #[serde(default)]
    pub trust_anchors: Option<String>,
    /// Fetch the certificate chain from the PASSporT `x5u` URL (or `Identity`
    /// `info` parameter) when no static key is configured for the `origid`.
    #[serde(default)]
    pub x5u_fetch: bool,
    /// Hostnames allowed for `x5u` certificate downloads. Empty means no host
    /// is trusted (`x5u_fetch` requires a non-empty allowlist).
    #[serde(default)]
    pub x5u_allow_hosts: Vec<String>,
    /// Timeout for downloading an `x5u` certificate chain. Defaults to 5s.
    #[serde(default = "default_x5u_timeout_secs")]
    pub x5u_timeout_secs: u64,
    /// TTL of cached `x5u` certificate chains. Defaults to 300s.
    #[serde(default = "default_x5u_cache_ttl_secs")]
    pub x5u_cache_ttl_secs: u64,
    /// Maximum accepted `x5u` response size in bytes. Defaults to 64 KiB.
    #[serde(default = "default_x5u_max_bytes")]
    pub x5u_max_bytes: usize,
    /// Require a valid RFC 8226 TNAuthList certificate extension on the leaf
    /// certificate. When the leaf carries the extension it is always enforced,
    /// even with this flag off. Cannot be satisfied by static `verify_keys`.
    #[serde(default)]
    pub require_tnauthlist: bool,
    /// Revocation checking for verified certificate chains: `"off"` (default),
    /// `"crl"` (download and validate the CRL referenced by each certificate's
    /// CRL Distribution Points) or `"ocsp"` (query the OCSP responder named by
    /// each certificate's Authority Information Access extension and validate
    /// the signed response). Both modes fail closed when revocation data is
    /// missing, unreachable, stale or invalid.
    #[serde(default = "default_revocation_check")]
    pub revocation_check: String,
    /// Hostnames allowed for CRL downloads (empty means no host is trusted).
    #[serde(default)]
    pub crl_allow_hosts: Vec<String>,
    /// Timeout for downloading a CRL. Defaults to 5s.
    #[serde(default = "default_crl_timeout_secs")]
    pub crl_timeout_secs: u64,
    /// TTL of cached CRL documents. Defaults to 300s.
    #[serde(default = "default_crl_cache_ttl_secs")]
    pub crl_cache_ttl_secs: u64,
    /// Maximum accepted CRL response size in bytes. Defaults to 1 MiB.
    #[serde(default = "default_crl_max_bytes")]
    pub crl_max_bytes: usize,
    /// Hostnames allowed for OCSP responder requests (empty means no host is
    /// trusted).
    #[serde(default)]
    pub ocsp_allow_hosts: Vec<String>,
    /// Timeout for an OCSP request/response exchange. Defaults to 5s.
    #[serde(default = "default_ocsp_timeout_secs")]
    pub ocsp_timeout_secs: u64,
    /// TTL of cached OCSP responses. Defaults to 300s.
    #[serde(default = "default_ocsp_cache_ttl_secs")]
    pub ocsp_cache_ttl_secs: u64,
    /// Maximum accepted OCSP response size in bytes. Defaults to 64 KiB.
    #[serde(default = "default_ocsp_max_bytes")]
    pub ocsp_max_bytes: usize,
}

impl Default for StirShakenConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            verify_inbound: default_verify_inbound(),
            private_key_path: None,
            cert_url: None,
            origid: None,
            attestation: default_attestation(),
            max_age_secs: default_max_age_secs(),
            verify_keys: HashMap::new(),
            trust_anchors: None,
            x5u_fetch: false,
            x5u_allow_hosts: Vec::new(),
            x5u_timeout_secs: default_x5u_timeout_secs(),
            x5u_cache_ttl_secs: default_x5u_cache_ttl_secs(),
            x5u_max_bytes: default_x5u_max_bytes(),
            require_tnauthlist: false,
            revocation_check: default_revocation_check(),
            crl_allow_hosts: Vec::new(),
            crl_timeout_secs: default_crl_timeout_secs(),
            crl_cache_ttl_secs: default_crl_cache_ttl_secs(),
            crl_max_bytes: default_crl_max_bytes(),
            ocsp_allow_hosts: Vec::new(),
            ocsp_timeout_secs: default_ocsp_timeout_secs(),
            ocsp_cache_ttl_secs: default_ocsp_cache_ttl_secs(),
            ocsp_max_bytes: default_ocsp_max_bytes(),
        }
    }
}

impl StirShakenConfig {
    fn revocation_mode(&self) -> Result<RevocationMode, String> {
        match self.revocation_check.trim().to_ascii_lowercase().as_str() {
            "" | "off" => Ok(RevocationMode::Off),
            "crl" => Ok(RevocationMode::Crl),
            "ocsp" => Ok(RevocationMode::Ocsp),
            other => Err(format!(
                "invalid stir_shaken.revocation_check '{other}' (expected \"off\", \"crl\" or \"ocsp\")"
            )),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        normalize_attestation(&self.attestation)?;
        if self.max_age_secs == 0 {
            return Err("stir_shaken.max_age_secs must be positive".to_string());
        }
        if let Some(path) = self
            .private_key_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            load_signing_key(path)?;
        }
        for (origid, key) in &self.verify_keys {
            parse_public_key(key)
                .map_err(|err| format!("stir_shaken.verify_keys['{origid}']: {err}"))?;
        }
        if self.x5u_fetch {
            if self.x5u_timeout_secs == 0 {
                return Err("stir_shaken.x5u_timeout_secs must be positive".to_string());
            }
            if self.x5u_cache_ttl_secs == 0 {
                return Err("stir_shaken.x5u_cache_ttl_secs must be positive".to_string());
            }
            if self.x5u_max_bytes == 0 {
                return Err("stir_shaken.x5u_max_bytes must be positive".to_string());
            }
            if self.x5u_allow_hosts.is_empty()
                || self
                    .x5u_allow_hosts
                    .iter()
                    .all(|host| host.trim().is_empty())
            {
                return Err(
                    "stir_shaken.x5u_fetch requires a non-empty x5u_allow_hosts list".to_string(),
                );
            }
            if self
                .trust_anchors
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
            {
                return Err("stir_shaken.x5u_fetch requires stir_shaken.trust_anchors".to_string());
            }
        }
        if self.revocation_mode()? == RevocationMode::Crl {
            if self.crl_timeout_secs == 0 {
                return Err("stir_shaken.crl_timeout_secs must be positive".to_string());
            }
            if self.crl_cache_ttl_secs == 0 {
                return Err("stir_shaken.crl_cache_ttl_secs must be positive".to_string());
            }
            if self.crl_max_bytes == 0 {
                return Err("stir_shaken.crl_max_bytes must be positive".to_string());
            }
            if self.crl_allow_hosts.is_empty()
                || self
                    .crl_allow_hosts
                    .iter()
                    .all(|host| host.trim().is_empty())
            {
                return Err(
                    "stir_shaken.revocation_check = \"crl\" requires a non-empty crl_allow_hosts list"
                        .to_string(),
                );
            }
            if self
                .trust_anchors
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
            {
                return Err(
                    "stir_shaken.revocation_check = \"crl\" requires stir_shaken.trust_anchors"
                        .to_string(),
                );
            }
        }
        if self.revocation_mode()? == RevocationMode::Ocsp {
            if self.ocsp_timeout_secs == 0 {
                return Err("stir_shaken.ocsp_timeout_secs must be positive".to_string());
            }
            if self.ocsp_cache_ttl_secs == 0 {
                return Err("stir_shaken.ocsp_cache_ttl_secs must be positive".to_string());
            }
            if self.ocsp_max_bytes == 0 {
                return Err("stir_shaken.ocsp_max_bytes must be positive".to_string());
            }
            if self.ocsp_allow_hosts.is_empty()
                || self
                    .ocsp_allow_hosts
                    .iter()
                    .all(|host| host.trim().is_empty())
            {
                return Err(
                    "stir_shaken.revocation_check = \"ocsp\" requires a non-empty ocsp_allow_hosts list"
                        .to_string(),
                );
            }
            if self
                .trust_anchors
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
            {
                return Err(
                    "stir_shaken.revocation_check = \"ocsp\" requires stir_shaken.trust_anchors"
                        .to_string(),
                );
            }
        }
        if let Some(anchors) = self
            .trust_anchors
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            load_trust_anchor_der(anchors)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IdentityTn {
    pub tn: String,
}

/// PASSporT payload claims (RFC 8225 section 4).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PassportClaims {
    pub attestation: String,
    pub dest: IdentityTn,
    pub iat: i64,
    pub orig: IdentityTn,
    pub origid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PassportHeader {
    alg: String,
    typ: String,
    ppt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    x5u: Option<String>,
}

/// Result of a successfully verified inbound `Identity` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedIdentity {
    pub attestation: String,
    pub origid: String,
    pub orig_tn: String,
    pub dest_tn: String,
    pub iat: i64,
}

type CachedSigningKey = Result<Arc<EcdsaKeyPair>, String>;

static SIGNING_KEYS: OnceLock<parking_lot::Mutex<HashMap<String, CachedSigningKey>>> =
    OnceLock::new();

fn key_cache() -> &'static parking_lot::Mutex<HashMap<String, CachedSigningKey>> {
    SIGNING_KEYS.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

fn load_signing_key(path: &str) -> Result<Arc<EcdsaKeyPair>, String> {
    let cache = key_cache();
    if let Some(cached) = cache.lock().get(path).cloned() {
        return cached;
    }
    let result = (|| -> Result<Arc<EcdsaKeyPair>, String> {
        let pem = std::fs::read_to_string(path)
            .map_err(|err| format!("failed to read private key '{path}': {err}"))?;
        let der = pem_to_der(&pem)
            .map_err(|err| format!("failed to decode private key '{path}': {err}"))?;
        let rng = SystemRandom::new();
        let keypair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &rng)
            .map_err(|err| {
                format!("failed to parse PKCS#8 EC P-256 private key '{path}': {err}")
            })?;
        Ok(Arc::new(keypair))
    })();
    cache.lock().insert(path.to_string(), result.clone());
    result
}

/// Decode a single PEM block (private key, public key, ...) into DER bytes.
pub fn pem_to_der(pem: &str) -> Result<Vec<u8>, String> {
    let body: String = pem
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("-----"))
        .collect::<Vec<_>>()
        .join("");
    if body.is_empty() {
        return Err("PEM body is empty".to_string());
    }
    STANDARD
        .decode(body.as_bytes())
        .map_err(|err| format!("invalid PEM base64: {err}"))
}

fn normalize_attestation(value: &str) -> Result<&'static str, String> {
    match value.trim().to_ascii_uppercase().as_str() {
        "A" => Ok("A"),
        "B" => Ok("B"),
        "C" => Ok("C"),
        other => Err(format!(
            "invalid STIR/SHAKEN attestation '{other}' (expected A, B or C)"
        )),
    }
}

fn normalize_tn(value: &str) -> String {
    value.trim().trim_start_matches("tel:").to_string()
}

fn digits_of(value: &str) -> String {
    value.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// True when the user part looks like a phone number that can carry STIR/SHAKEN
/// (E.164 or a national number with at least 7 digits). Internal extensions
/// such as `1000` are not stamped.
pub fn is_phone_number(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    let digits = digits_of(trimmed);
    if digits.len() < 7 {
        return false;
    }
    trimmed
        .strip_prefix('+')
        .map(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '-' || c == ' '))
        .unwrap_or_else(|| trimmed.chars().all(|c| c.is_ascii_digit()))
}

fn parse_public_key(input: &str) -> Result<Vec<u8>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("public key is empty".to_string());
    }
    let der = if trimmed.contains("-----BEGIN") {
        pem_to_der(trimmed)?
    } else {
        STANDARD
            .decode(trimmed.as_bytes())
            .map_err(|err| format!("invalid base64 public key: {err}"))?
    };
    if der.len() == 65 && der[0] == 0x04 {
        return Ok(der);
    }
    // SubjectPublicKeyInfo for an uncompressed P-256 point:
    // 30 59 30 13 06 07 2a 86 48 ce 3d 02 01 06 08 2a 86 48 ce 3d 03 01 07 03 42 00 <65 bytes>
    const P256_SPKI_PREFIX: [u8; 26] = [
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08,
        0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ];
    if der.len() == 91 && der[..26] == P256_SPKI_PREFIX && der[26] == 0x04 {
        return Ok(der[26..].to_vec());
    }
    Err("verify key must be an uncompressed P-256 point or a P-256 SPKI PEM".to_string())
}

/// Create an outbound `Identity` header value for a call from `orig_tn` to
/// `dest_tn`. Returns the full header value including `;info=...;alg=ES256;ppt=shaken`.
pub fn create_identity_header(
    cfg: &StirShakenConfig,
    orig_tn: &str,
    dest_tn: &str,
    now_secs: i64,
) -> Result<String, String> {
    let key_path = cfg
        .private_key_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| "stir_shaken.private_key_path is required to sign Identity".to_string())?;
    let cert_url = cfg
        .cert_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| "stir_shaken.cert_url is required to sign Identity".to_string())?;
    let attestation = normalize_attestation(&cfg.attestation)?;
    let key = load_signing_key(key_path)?;

    let header = PassportHeader {
        alg: "ES256".to_string(),
        typ: "passport".to_string(),
        ppt: "shaken".to_string(),
        x5u: Some(cert_url.to_string()),
    };
    let origid = cfg
        .origid
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("rustpbx")
        .to_string();
    let claims = PassportClaims {
        attestation: attestation.to_string(),
        dest: IdentityTn {
            tn: normalize_tn(dest_tn),
        },
        iat: now_secs,
        orig: IdentityTn {
            tn: normalize_tn(orig_tn),
        },
        origid,
    };

    let header_bytes = serde_json::to_vec(&header).map_err(|err| err.to_string())?;
    let payload_bytes = serde_json::to_vec(&claims).map_err(|err| err.to_string())?;
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(&header_bytes),
        URL_SAFE_NO_PAD.encode(&payload_bytes)
    );
    let rng = SystemRandom::new();
    let signature = key
        .sign(&rng, signing_input.as_bytes())
        .map_err(|_| "ES256 signing failed".to_string())?;
    let token = format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(signature.as_ref())
    );
    Ok(format!("{token};info=<{cert_url}>;alg=ES256;ppt=shaken"))
}

struct ParsedPassport {
    header: PassportHeader,
    claims: PassportClaims,
    signing_input: String,
    signature: Vec<u8>,
}

fn parse_passport_token(header_value: &str) -> Result<ParsedPassport, String> {
    let token = header_value
        .split(';')
        .next()
        .map(str::trim)
        .unwrap_or_default();
    let mut parts = token.split('.');
    let (header_b64, payload_b64, sig_b64) = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(header_b64), Some(payload_b64), Some(sig_b64), None)
            if !header_b64.is_empty() && !payload_b64.is_empty() && !sig_b64.is_empty() =>
        {
            (header_b64, payload_b64, sig_b64)
        }
        _ => return Err("malformed PASSporT token".to_string()),
    };

    let header_bytes = URL_SAFE_NO_PAD
        .decode(header_b64)
        .map_err(|_| "invalid PASSporT header encoding".to_string())?;
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| "invalid PASSporT payload encoding".to_string())?;
    let signature = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| "invalid PASSporT signature encoding".to_string())?;

    let header: PassportHeader =
        serde_json::from_slice(&header_bytes).map_err(|err| format!("invalid PASSporT header: {err}"))?;
    if header.alg != "ES256" {
        return Err(format!("unsupported PASSporT alg '{}'", header.alg));
    }
    if header.ppt != "shaken" {
        return Err(format!("unsupported PASSporT ppt '{}'", header.ppt));
    }
    if header.typ != "passport" && header.typ != "passport-es256" {
        return Err(format!("unsupported PASSporT typ '{}'", header.typ));
    }
    let claims: PassportClaims =
        serde_json::from_slice(&payload_bytes).map_err(|err| format!("invalid PASSporT claims: {err}"))?;
    Ok(ParsedPassport {
        header,
        claims,
        signing_input: format!("{header_b64}.{payload_b64}"),
        signature,
    })
}

fn finish_passport_verification(
    cfg: &StirShakenConfig,
    parsed: ParsedPassport,
    public_key: Vec<u8>,
    expected_dest: Option<&str>,
    now_secs: i64,
) -> Result<VerifiedIdentity, String> {
    normalize_attestation(&parsed.claims.attestation)?;
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public_key.as_slice())
        .verify(parsed.signing_input.as_bytes(), &parsed.signature)
        .map_err(|_| "PASSporT signature verification failed".to_string())?;

    let max_age = cfg.max_age_secs.max(1) as i64;
    if parsed.claims.iat > now_secs + MAX_CLOCK_SKEW_SECS {
        return Err(format!(
            "PASSporT iat {} is in the future (now {now_secs})",
            parsed.claims.iat
        ));
    }
    if now_secs - parsed.claims.iat > max_age {
        return Err(format!(
            "PASSporT expired: iat={} now={now_secs} max_age={max_age}s",
            parsed.claims.iat
        ));
    }
    if let Some(expected) = expected_dest.filter(|value| !value.trim().is_empty()) {
        if digits_of(&parsed.claims.dest.tn) != digits_of(expected) {
            return Err(format!(
                "PASSporT destination '{}' does not match request URI '{}'",
                parsed.claims.dest.tn, expected
            ));
        }
    }

    Ok(VerifiedIdentity {
        attestation: parsed.claims.attestation.to_ascii_uppercase(),
        origid: parsed.claims.origid,
        orig_tn: parsed.claims.orig.tn,
        dest_tn: parsed.claims.dest.tn,
        iat: parsed.claims.iat,
    })
}

fn identity_info_url(header_value: &str) -> Option<String> {
    header_value.split(';').skip(1).find_map(|part| {
        let part = part.trim();
        let value = part.strip_prefix("info=")?;
        let value = value.trim().trim_start_matches('<').trim_end_matches('>');
        if value.is_empty() {
            None
        } else {
            Some(value.to_string())
        }
    })
}

fn validate_x5u_url(cfg: &StirShakenConfig, url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|err| format!("invalid x5u URL '{url}': {err}"))?;
    if parsed.scheme() != "https" {
        return Err(format!(
            "x5u URL must use https, got '{}'",
            parsed.scheme()
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("x5u URL must not contain credentials".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("x5u URL '{url}' has no host"))?;
    if !cfg
        .x5u_allow_hosts
        .iter()
        .any(|allowed| allowed.trim().eq_ignore_ascii_case(host))
    {
        return Err(format!(
            "x5u host '{host}' is not in stir_shaken.x5u_allow_hosts"
        ));
    }
    Ok(())
}

/// Parse one or more PEM `CERTIFICATE` blocks into DER bytes.
fn parse_cert_bundle(pem: &str) -> Result<Vec<Vec<u8>>, String> {
    if !pem.contains("-----BEGIN CERTIFICATE-----") {
        return Err("certificate bundle contains no PEM CERTIFICATE block".to_string());
    }
    let mut certs = Vec::new();
    let mut body = String::new();
    let mut in_block = false;
    for line in pem.lines() {
        let trimmed = line.trim();
        if trimmed == "-----BEGIN CERTIFICATE-----" {
            if in_block {
                return Err("nested PEM CERTIFICATE block".to_string());
            }
            in_block = true;
            body.clear();
        } else if trimmed == "-----END CERTIFICATE-----" {
            if !in_block {
                return Err("unexpected PEM CERTIFICATE end".to_string());
            }
            let der = STANDARD
                .decode(body.as_bytes())
                .map_err(|err| format!("invalid PEM certificate base64: {err}"))?;
            if der.is_empty() {
                return Err("empty PEM certificate block".to_string());
            }
            certs.push(der);
            in_block = false;
        } else if in_block && !trimmed.is_empty() {
            body.push_str(trimmed);
        }
    }
    if in_block {
        return Err("unterminated PEM CERTIFICATE block".to_string());
    }
    if certs.is_empty() {
        return Err("certificate bundle contains no certificates".to_string());
    }
    Ok(certs)
}

/// Load trust anchors from a PEM file, a directory of PEM files, inline PEM,
/// or a `file:` secret reference resolving to PEM text.
fn load_trust_anchor_der(source: &str) -> Result<Vec<Vec<u8>>, String> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err("stir_shaken.trust_anchors is empty".to_string());
    }
    if trimmed.starts_with("file:") {
        let content = crate::config::resolve_secret("stir_shaken.trust_anchors", trimmed)
            .map_err(|err| err.to_string())?;
        return parse_cert_bundle(&content)
            .map_err(|err| format!("stir_shaken.trust_anchors: {err}"));
    }
    if trimmed.contains("-----BEGIN CERTIFICATE-----") {
        return parse_cert_bundle(trimmed)
            .map_err(|err| format!("stir_shaken.trust_anchors: {err}"));
    }
    let path = std::path::Path::new(trimmed);
    let mut certs = Vec::new();
    if path.is_dir() {
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(path)
            .map_err(|err| {
                format!(
                    "failed to read trust anchor directory '{}': {err}",
                    path.display()
                )
            })?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|entry| {
                entry.is_file()
                    && entry
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .map(|ext| {
                            matches!(
                                ext.to_ascii_lowercase().as_str(),
                                "pem" | "crt" | "cer"
                            )
                        })
                        .unwrap_or(false)
            })
            .collect();
        files.sort();
        if files.is_empty() {
            return Err(format!(
                "trust anchor directory '{}' contains no .pem/.crt/.cer files",
                path.display()
            ));
        }
        for file in files {
            let content = std::fs::read_to_string(&file)
                .map_err(|err| format!("failed to read trust anchor '{}': {err}", file.display()))?;
            certs.extend(
                parse_cert_bundle(&content)
                    .map_err(|err| format!("trust anchor '{}': {err}", file.display()))?,
            );
        }
    } else if path.is_file() {
        let content = std::fs::read_to_string(path).map_err(|err| {
            format!(
                "failed to read trust anchor file '{}': {err}",
                path.display()
            )
        })?;
        certs.extend(
            parse_cert_bundle(&content)
                .map_err(|err| format!("trust anchor '{}': {err}", path.display()))?,
        );
    } else {
        return Err(format!("trust anchor path '{trimmed}' does not exist"));
    }
    if certs.is_empty() {
        return Err("trust anchors contain no certificates".to_string());
    }
    Ok(certs)
}

fn certificate_matches_origid(
    cert: &x509_parser::certificate::X509Certificate<'_>,
    origid: &str,
) -> bool {
    let origid = origid.trim();
    if origid.is_empty() {
        return false;
    }
    if cert
        .subject()
        .iter_common_name()
        .any(|attr| attr.as_str().map(|value| value == origid).unwrap_or(false))
    {
        return true;
    }
    match cert.subject_alternative_name() {
        Ok(Some(extension)) => extension.value.general_names.iter().any(|name| match name {
            x509_parser::extensions::GeneralName::DNSName(value) => {
                value.eq_ignore_ascii_case(origid)
            }
            x509_parser::extensions::GeneralName::URI(value) => *value == origid,
            _ => false,
        }),
        _ => false,
    }
}

fn leaf_public_key_point(
    cert: &x509_parser::certificate::X509Certificate<'_>,
) -> Result<Vec<u8>, String> {
    let data: &[u8] = &cert.public_key().subject_public_key.data;
    if data.len() == 65 && data.first() == Some(&0x04) {
        Ok(data.to_vec())
    } else {
        Err("leaf certificate public key must be an uncompressed P-256 point".to_string())
    }
}

const TNAUTHLIST_EXTENSION_OID: &str = "1.3.6.1.5.5.7.1.26";
const MAX_TNAUTHLIST_ENTRIES: usize = 1024;

/// One entry of an RFC 8226 `TNAuthorizationList` certificate extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TnAuthEntry {
    /// Service provider code (`spc [0] IA5String`).
    Spc(String),
    /// Telephone number range (`range [1] SEQUENCE { start, count }`).
    Range { start: String, count: u64 },
    /// Single telephone number (`one [2] IA5String`).
    One(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TnAuthList {
    entries: Vec<TnAuthEntry>,
}

struct DerReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> DerReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn read_tlv(&mut self) -> Result<(u8, &'a [u8]), String> {
        let Some(&tag) = self.data.get(self.pos) else {
            return Err("unexpected end of DER data".to_string());
        };
        if tag & 0x1f == 0x1f {
            return Err("high-tag-number form is not supported".to_string());
        }
        self.pos += 1;
        let Some(&first) = self.data.get(self.pos) else {
            return Err("truncated DER length".to_string());
        };
        self.pos += 1;
        let len = if first & 0x80 == 0 {
            usize::from(first)
        } else {
            let octets = usize::from(first & 0x7f);
            if octets == 0 {
                return Err("indefinite DER length is not allowed".to_string());
            }
            if octets > 4 {
                return Err("DER length field is too large".to_string());
            }
            let mut value = 0usize;
            for _ in 0..octets {
                let Some(&octet) = self.data.get(self.pos) else {
                    return Err("truncated DER length".to_string());
                };
                self.pos += 1;
                value = value
                    .checked_mul(256)
                    .and_then(|v| v.checked_add(usize::from(octet)))
                    .ok_or_else(|| "DER length overflow".to_string())?;
            }
            value
        };
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| "DER length overflow".to_string())?;
        let Some(content) = self.data.get(self.pos..end) else {
            return Err("truncated DER value".to_string());
        };
        self.pos = end;
        Ok((tag, content))
    }

    fn read_tlv_raw(&mut self) -> Result<(u8, &'a [u8], &'a [u8]), String> {
        let start = self.pos;
        let (tag, content) = self.read_tlv()?;
        Ok((tag, &self.data[start..self.pos], content))
    }
}

fn parse_der_ia5_string(content: &[u8]) -> Result<String, String> {
    if content.is_empty() || !content.iter().all(|byte| byte.is_ascii()) {
        return Err("IA5String is empty or contains non-ASCII bytes".to_string());
    }
    String::from_utf8(content.to_vec()).map_err(|_| "IA5String is not valid UTF-8".to_string())
}

fn parse_explicit_ia5_string(content: &[u8]) -> Result<String, String> {
    let mut reader = DerReader::new(content);
    let (tag, value) = reader.read_tlv()?;
    if tag != 0x16 {
        return Err(format!(
            "expected IA5String inside TNAuthList entry, found tag 0x{tag:02x}"
        ));
    }
    if !reader.is_empty() {
        return Err("trailing data inside TNAuthList entry".to_string());
    }
    parse_der_ia5_string(value)
}

fn parse_der_integer(content: &[u8]) -> Result<u64, String> {
    if content.is_empty() || content.len() > 9 {
        return Err("TelephoneNumberRange count has an invalid length".to_string());
    }
    if content[0] & 0x80 != 0 {
        return Err("TelephoneNumberRange count must be non-negative".to_string());
    }
    let mut value = 0u64;
    for &byte in content {
        value = value
            .checked_mul(256)
            .and_then(|v| v.checked_add(u64::from(byte)))
            .ok_or_else(|| "TelephoneNumberRange count is out of range".to_string())?;
    }
    Ok(value)
}

fn validate_telephone_number(value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > 15
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'#' || byte == b'*')
    {
        return Err(format!(
            "TNAuthList telephone number '{value}' is not a valid RFC 8226 TN"
        ));
    }
    Ok(())
}

fn parse_tn_range(content: &[u8]) -> Result<TnAuthEntry, String> {
    let mut body = content;
    if content.first() == Some(&0x30) {
        let mut outer = DerReader::new(content);
        let (tag, inner) = outer.read_tlv()?;
        if tag != 0x30 || !outer.is_empty() {
            return Err("invalid TelephoneNumberRange encoding".to_string());
        }
        body = inner;
    }
    let mut reader = DerReader::new(body);
    let (start_tag, start_bytes) = reader.read_tlv()?;
    if start_tag != 0x16 {
        return Err("TelephoneNumberRange start must be an IA5String".to_string());
    }
    let start = parse_der_ia5_string(start_bytes)?;
    validate_telephone_number(&start)?;
    let (count_tag, count_bytes) = reader.read_tlv()?;
    if count_tag != 0x02 {
        return Err("TelephoneNumberRange count must be an INTEGER".to_string());
    }
    if !reader.is_empty() {
        return Err("trailing data in TelephoneNumberRange".to_string());
    }
    let count = parse_der_integer(count_bytes)?;
    if count < 2 {
        return Err("TelephoneNumberRange count must be at least 2".to_string());
    }
    Ok(TnAuthEntry::Range { start, count })
}

fn parse_tnauthlist(value: &[u8]) -> Result<TnAuthList, String> {
    let mut outer = DerReader::new(value);
    let (tag, body) = outer.read_tlv()?;
    if tag != 0x30 {
        return Err(format!(
            "TNAuthList is not a SEQUENCE (tag 0x{tag:02x})"
        ));
    }
    if !outer.is_empty() {
        return Err("trailing data after TNAuthList".to_string());
    }
    let mut reader = DerReader::new(body);
    let mut entries = Vec::new();
    while !reader.is_empty() {
        if entries.len() >= MAX_TNAUTHLIST_ENTRIES {
            return Err("TNAuthList contains too many entries".to_string());
        }
        let (entry_tag, content) = reader.read_tlv()?;
        let entry = match entry_tag {
            0xA0 => {
                let spc = parse_explicit_ia5_string(content)?;
                if spc.len() > 64 {
                    return Err("TNAuthList SPC entry is too long".to_string());
                }
                TnAuthEntry::Spc(spc)
            }
            0x80 => {
                let spc = parse_der_ia5_string(content)?;
                if spc.len() > 64 {
                    return Err("TNAuthList SPC entry is too long".to_string());
                }
                TnAuthEntry::Spc(spc)
            }
            0xA2 => {
                let number = parse_explicit_ia5_string(content)?;
                validate_telephone_number(&number)?;
                TnAuthEntry::One(number)
            }
            0x82 => {
                let number = parse_der_ia5_string(content)?;
                validate_telephone_number(&number)?;
                TnAuthEntry::One(number)
            }
            0xA1 | 0x81 => parse_tn_range(content)?,
            other => {
                return Err(format!(
                    "unsupported TNAuthList entry tag 0x{other:02x}"
                ));
            }
        };
        entries.push(entry);
    }
    if entries.is_empty() {
        return Err("TNAuthList contains no entries".to_string());
    }
    Ok(TnAuthList { entries })
}

fn certificate_tnauthlist(
    cert: &x509_parser::certificate::X509Certificate<'_>,
    require: bool,
) -> Result<Option<TnAuthList>, String> {
    use std::str::FromStr as _;
    let oid = x509_parser::der_parser::oid::Oid::from_str(TNAUTHLIST_EXTENSION_OID)
        .map_err(|err| format!("invalid TNAuthList extension OID: {err}"))?;
    let extension = cert
        .get_extension_unique(&oid)
        .map_err(|err| format!("duplicate TNAuthList extension: {err}"))?;
    match extension {
        Some(extension) => {
            let list = parse_tnauthlist(extension.value)
                .map_err(|err| format!("invalid TNAuthList certificate extension: {err}"))?;
            Ok(Some(list))
        }
        None if require => Err(
            "leaf certificate has no RFC 8226 TNAuthList extension (stir_shaken.require_tnauthlist is enabled)"
                .to_string(),
        ),
        None => Ok(None),
    }
}

fn tn_range_covers(start: &str, count: u64, target: &str) -> bool {
    let start_digits = digits_of(start);
    if count < 2 || start_digits.is_empty() || start_digits.len() != target.len() {
        return false;
    }
    let Ok(start_value) = start_digits.parse::<u128>() else {
        return false;
    };
    let Ok(target_value) = target.parse::<u128>() else {
        return false;
    };
    let Some(end_value) = start_value.checked_add(u128::from(count - 1)) else {
        return false;
    };
    let Ok(exponent) = u32::try_from(start_digits.len()) else {
        return false;
    };
    let Some(limit) = 10u128.checked_pow(exponent) else {
        return false;
    };
    if end_value >= limit {
        return false;
    }
    target_value >= start_value && target_value <= end_value
}

fn tn_auth_list_authorizes(list: &TnAuthList, orig_tn: &str, origid: &str) -> bool {
    let target = digits_of(orig_tn);
    if target.is_empty() {
        return false;
    }
    let mut has_tn_entry = false;
    let mut spc_matches = false;
    for entry in &list.entries {
        match entry {
            TnAuthEntry::One(number) => {
                has_tn_entry = true;
                if digits_of(number) == target {
                    return true;
                }
            }
            TnAuthEntry::Range { start, count } => {
                has_tn_entry = true;
                if tn_range_covers(start, *count, &target) {
                    return true;
                }
            }
            TnAuthEntry::Spc(spc) => {
                let origid = origid.trim();
                if !origid.is_empty() && spc.trim().eq_ignore_ascii_case(origid) {
                    spc_matches = true;
                }
            }
        }
    }
    !has_tn_entry && spc_matches
}

fn enforce_tnauthlist(
    list: Option<&TnAuthList>,
    verified: &VerifiedIdentity,
) -> Result<(), String> {
    let Some(list) = list else {
        return Ok(());
    };
    if tn_auth_list_authorizes(list, &verified.orig_tn, &verified.origid) {
        return Ok(());
    }
    Err(format!(
        "leaf certificate TNAuthList does not authorize origin TN '{}' for origid '{}'",
        verified.orig_tn, verified.origid
    ))
}

fn validate_crl_url(cfg: &StirShakenConfig, url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|err| format!("invalid CRL URL '{url}': {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "CRL URL must use http or https, got '{}'",
            parsed.scheme()
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("CRL URL must not contain credentials".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("CRL URL '{url}' has no host"))?;
    if !cfg
        .crl_allow_hosts
        .iter()
        .any(|allowed| allowed.trim().eq_ignore_ascii_case(host))
    {
        return Err(format!(
            "CRL host '{host}' is not in stir_shaken.crl_allow_hosts"
        ));
    }
    Ok(())
}

type CachedCrl = (Vec<u8>, Instant);

static CRL_DOCUMENTS: OnceLock<parking_lot::Mutex<HashMap<String, CachedCrl>>> = OnceLock::new();

fn crl_cache() -> &'static parking_lot::Mutex<HashMap<String, CachedCrl>> {
    CRL_DOCUMENTS.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

fn load_crl_bytes(cfg: &StirShakenConfig, url: &str) -> Result<Vec<u8>, String> {
    let ttl = Duration::from_secs(cfg.crl_cache_ttl_secs.max(1));
    {
        let cache = crl_cache().lock();
        if let Some((bytes, fetched_at)) = cache.get(url) {
            if fetched_at.elapsed() < ttl {
                return Ok(bytes.clone());
            }
        }
    }
    let bytes = fetch_url_blocking(
        url,
        cfg.crl_timeout_secs,
        cfg.crl_max_bytes,
        "CRL",
        "application/pkix-crl, application/x-pkcs7-crl, */*",
    )?;
    crl_cache()
        .lock()
        .insert(url.to_string(), (bytes.clone(), Instant::now()));
    Ok(bytes)
}

fn crl_distribution_point_urls(
    cert: &x509_parser::certificate::X509Certificate<'_>,
) -> Vec<String> {
    use x509_parser::extensions::{DistributionPointName, GeneralName, ParsedExtension};
    let mut urls = Vec::new();
    for extension in cert.extensions() {
        if let ParsedExtension::CRLDistributionPoints(points) = extension.parsed_extension() {
            for point in points.iter() {
                if let Some(DistributionPointName::FullName(names)) = &point.distribution_point {
                    for name in names {
                        if let GeneralName::URI(uri) = name {
                            let uri = uri.trim();
                            if !uri.is_empty() {
                                urls.push(uri.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    urls
}

fn normalize_serial(raw: &[u8]) -> &[u8] {
    let mut index = 0;
    while index + 1 < raw.len() && raw[index] == 0 {
        index += 1;
    }
    &raw[index..]
}

fn check_crl_revocation(
    cfg: &StirShakenConfig,
    cert: &x509_parser::certificate::X509Certificate<'_>,
    issuer: &x509_parser::certificate::X509Certificate<'_>,
    now_secs: i64,
) -> Result<(), String> {
    let urls = crl_distribution_point_urls(cert);
    if urls.is_empty() {
        return Err(format!(
            "certificate {} has no CRL distribution point (revocation_check = \"crl\")",
            cert.raw_serial_as_string()
        ));
    }
    let mut errors = Vec::new();
    for url in urls {
        match verify_crl_from_url(cfg, cert, issuer, &url, now_secs) {
            Ok(()) => return Ok(()),
            Err(err) => errors.push(err),
        }
    }
    Err(format!(
        "CRL revocation check failed: {}",
        errors.join("; ")
    ))
}

fn verify_crl_from_url(
    cfg: &StirShakenConfig,
    cert: &x509_parser::certificate::X509Certificate<'_>,
    issuer: &x509_parser::certificate::X509Certificate<'_>,
    url: &str,
    now_secs: i64,
) -> Result<(), String> {
    validate_crl_url(cfg, url)?;
    let bytes = load_crl_bytes(cfg, url)?;
    let (rest, crl) = x509_parser::parse_x509_crl(&bytes)
        .map_err(|err| format!("invalid CRL from '{url}': {err}"))?;
    if !rest.is_empty() {
        return Err(format!("CRL from '{url}' has trailing data"));
    }
    if crl.issuer() != issuer.subject() {
        return Err(format!(
            "CRL from '{url}' issuer does not match certificate issuer"
        ));
    }
    crl.verify_signature(issuer.public_key())
        .map_err(|err| format!("CRL from '{url}' signature verification failed: {err}"))?;
    if crl.last_update().timestamp() > now_secs + MAX_CLOCK_SKEW_SECS {
        return Err(format!("CRL from '{url}' thisUpdate is in the future"));
    }
    let Some(next_update) = crl.next_update() else {
        return Err(format!("CRL from '{url}' has no nextUpdate"));
    };
    if next_update.timestamp() < now_secs {
        return Err(format!(
            "CRL from '{url}' has expired (nextUpdate {})",
            next_update.timestamp()
        ));
    }
    let serial = normalize_serial(cert.raw_serial());
    for revoked in crl.iter_revoked_certificates() {
        if normalize_serial(revoked.raw_serial()) == serial {
            return Err(format!(
                "certificate serial {} is revoked by CRL '{url}'",
                cert.raw_serial_as_string()
            ));
        }
    }
    Ok(())
}

const OCSP_ACCESS_METHOD_OID: &str = "1.3.6.1.5.5.7.48.1";
/// DER content octets of id-pkix-ocsp-basic (1.3.6.1.5.5.7.48.1.1).
const OCSP_BASIC_RESPONSE_OID_CONTENT: &[u8] = &[
    0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01, 0x01,
];
const SHA1_ALGORITHM_OID: &str = "1.3.14.3.2.26";
const SHA256_ALGORITHM_OID: &str = "2.16.840.1.101.3.4.2.1";
/// DER content octets of the SHA-256 OID.
const SHA256_OID_CONTENT: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];

fn der_encode_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let raw = len.to_be_bytes();
        let start = raw
            .iter()
            .position(|byte| *byte != 0)
            .unwrap_or(raw.len() - 1);
        let octets = &raw[start..];
        out.push(0x80 | octets.len() as u8);
        out.extend_from_slice(octets);
    }
    out.extend_from_slice(content);
    out
}

fn decode_der_oid(content: &[u8]) -> Result<String, String> {
    let Some(&first) = content.first() else {
        return Err("empty OID".to_string());
    };
    let mut parts = vec![u128::from(first / 40), u128::from(first % 40)];
    let mut value: u128 = 0;
    let mut pending = false;
    for &byte in &content[1..] {
        value = value
            .checked_mul(128)
            .and_then(|v| v.checked_add(u128::from(byte & 0x7f)))
            .ok_or_else(|| "OID arc overflow".to_string())?;
        pending = byte & 0x80 != 0;
        if !pending {
            parts.push(value);
            value = 0;
        }
    }
    if pending {
        return Err("truncated OID".to_string());
    }
    Ok(parts
        .iter()
        .map(|part| part.to_string())
        .collect::<Vec<_>>()
        .join("."))
}

fn parse_generalized_time(content: &[u8]) -> Result<i64, String> {
    let text = std::str::from_utf8(content).map_err(|_| "GeneralizedTime is not ASCII".to_string())?;
    let Some(whole) = text.strip_suffix('Z') else {
        return Err(format!("GeneralizedTime '{text}' must end with Z"));
    };
    let (whole, fraction) = match whole.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (whole, None),
    };
    if whole.len() != 14 || !whole.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("invalid GeneralizedTime '{text}'"));
    }
    if let Some(fraction) = fraction {
        if fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(format!("invalid GeneralizedTime '{text}'"));
        }
    }
    let number = |range: std::ops::Range<usize>| -> Result<u32, String> {
        whole[range]
            .parse::<u32>()
            .map_err(|_| format!("invalid GeneralizedTime '{text}'"))
    };
    let year = i32::try_from(number(0..4)?).map_err(|_| format!("invalid GeneralizedTime '{text}'"))?;
    let month = number(4..6)?;
    let day = number(6..8)?;
    let hour = number(8..10)?;
    let minute = number(10..12)?;
    let second = number(12..14)?;
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)
        .ok_or_else(|| format!("invalid GeneralizedTime date '{text}'"))?;
    let time = chrono::NaiveTime::from_hms_opt(hour, minute, second)
        .ok_or_else(|| format!("invalid GeneralizedTime time '{text}'"))?;
    Ok(date.and_time(time).and_utc().timestamp())
}

fn ocsp_urls(cert: &x509_parser::certificate::X509Certificate<'_>) -> Vec<String> {
    use x509_parser::extensions::{GeneralName, ParsedExtension};
    let mut urls = Vec::new();
    for extension in cert.extensions() {
        if let ParsedExtension::AuthorityInfoAccess(aia) = extension.parsed_extension() {
            for description in aia.iter() {
                if description.access_method.to_id_string() != OCSP_ACCESS_METHOD_OID {
                    continue;
                }
                if let GeneralName::URI(uri) = description.access_location {
                    let uri = uri.trim();
                    if !uri.is_empty() {
                        urls.push(uri.to_string());
                    }
                }
            }
        }
    }
    urls
}

fn validate_ocsp_url(cfg: &StirShakenConfig, url: &str) -> Result<(), String> {
    let parsed =
        url::Url::parse(url).map_err(|err| format!("invalid OCSP URL '{url}': {err}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "OCSP URL must use http or https, got '{}'",
            parsed.scheme()
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("OCSP URL must not contain credentials".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("OCSP URL '{url}' has no host"))?;
    if !cfg
        .ocsp_allow_hosts
        .iter()
        .any(|allowed| allowed.trim().eq_ignore_ascii_case(host))
    {
        return Err(format!(
            "OCSP host '{host}' is not in stir_shaken.ocsp_allow_hosts"
        ));
    }
    Ok(())
}

fn ocsp_issuer_hashes(issuer: &x509_parser::certificate::X509Certificate<'_>) -> (Vec<u8>, Vec<u8>) {
    use sha2::{Digest as _, Sha256};
    let name_hash = Sha256::digest(issuer.subject().as_raw()).to_vec();
    let key_hash = Sha256::digest(&issuer.public_key().subject_public_key.data).to_vec();
    (name_hash, key_hash)
}

fn build_ocsp_cert_id(
    cert: &x509_parser::certificate::X509Certificate<'_>,
    issuer: &x509_parser::certificate::X509Certificate<'_>,
) -> Result<Vec<u8>, String> {
    if issuer.public_key().subject_public_key.unused_bits != 0 {
        return Err("issuer public key BIT STRING has unused bits".to_string());
    }
    let serial = cert.raw_serial();
    if serial.is_empty() {
        return Err("certificate has an empty serial number".to_string());
    }
    let (name_hash, key_hash) = ocsp_issuer_hashes(issuer);
    let algorithm = der_encode_tlv(
        0x30,
        &[
            der_encode_tlv(0x06, SHA256_OID_CONTENT),
            der_encode_tlv(0x05, &[]),
        ]
        .concat(),
    );
    let mut body = algorithm;
    body.extend_from_slice(&der_encode_tlv(0x04, &name_hash));
    body.extend_from_slice(&der_encode_tlv(0x04, &key_hash));
    body.extend_from_slice(&der_encode_tlv(0x02, serial));
    Ok(der_encode_tlv(0x30, &body))
}

fn build_ocsp_request(
    cert: &x509_parser::certificate::X509Certificate<'_>,
    issuer: &x509_parser::certificate::X509Certificate<'_>,
) -> Result<Vec<u8>, String> {
    let cert_id = build_ocsp_cert_id(cert, issuer)?;
    let request = der_encode_tlv(0x30, &cert_id);
    let request_list = der_encode_tlv(0x30, &request);
    let tbs_request = der_encode_tlv(0x30, &request_list);
    Ok(der_encode_tlv(0x30, &tbs_request))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OcspCertStatus {
    Good,
    Revoked,
    Unknown,
}

enum OcspResponderId<'a> {
    ByName(&'a [u8]),
    ByKey(Vec<u8>),
}

struct OcspSingleResponse {
    serial: Vec<u8>,
    issuer_name_hash: Vec<u8>,
    issuer_key_hash: Vec<u8>,
    hash_algorithm_oid: String,
    status: OcspCertStatus,
    this_update: i64,
    next_update: Option<i64>,
}

struct ParsedOcspResponse<'a> {
    tbs_raw: &'a [u8],
    signature_algorithm_raw: &'a [u8],
    signature_raw: &'a [u8],
    responder_certs: Vec<Vec<u8>>,
    responder_id: OcspResponderId<'a>,
    produced_at: i64,
    responses: Vec<OcspSingleResponse>,
}

fn parse_ocsp_response(bytes: &[u8]) -> Result<ParsedOcspResponse<'_>, String> {
    let mut outer = DerReader::new(bytes);
    let (tag, body) = outer.read_tlv()?;
    if tag != 0x30 {
        return Err(format!("OCSPResponse is not a SEQUENCE (tag 0x{tag:02x})"));
    }
    if !outer.is_empty() {
        return Err("trailing data after OCSPResponse".to_string());
    }
    let mut reader = DerReader::new(body);
    let (status_tag, status) = reader.read_tlv()?;
    if status_tag != 0x0a {
        return Err("OCSPResponse status is not an ENUMERATED".to_string());
    }
    if status != [0] {
        let code = status.first().copied().unwrap_or(0);
        return Err(format!("OCSP responder returned error status {code}"));
    }
    let (rb_tag, rb_body) = reader.read_tlv()?;
    if rb_tag != 0xa0 {
        return Err("OCSPResponse has no responseBytes".to_string());
    }
    if !reader.is_empty() {
        return Err("trailing data after OCSPResponse".to_string());
    }
    let mut rb_reader = DerReader::new(rb_body);
    let (seq_tag, seq_body) = rb_reader.read_tlv()?;
    if seq_tag != 0x30 || !rb_reader.is_empty() {
        return Err("invalid OCSP ResponseBytes".to_string());
    }
    let mut rb = DerReader::new(seq_body);
    let (oid_tag, oid_content) = rb.read_tlv()?;
    if oid_tag != 0x06 || oid_content != OCSP_BASIC_RESPONSE_OID_CONTENT {
        return Err("OCSP response type is not id-pkix-ocsp-basic".to_string());
    }
    let (octet_tag, basic_der) = rb.read_tlv()?;
    if octet_tag != 0x04 {
        return Err("OCSP response value is not an OCTET STRING".to_string());
    }
    if !rb.is_empty() {
        return Err("trailing data in OCSP ResponseBytes".to_string());
    }
    parse_basic_ocsp_response(basic_der)
}

fn parse_basic_ocsp_response(der: &[u8]) -> Result<ParsedOcspResponse<'_>, String> {
    let mut outer = DerReader::new(der);
    let (tag, body) = outer.read_tlv()?;
    if tag != 0x30 || !outer.is_empty() {
        return Err("BasicOCSPResponse is not a SEQUENCE".to_string());
    }
    let mut reader = DerReader::new(body);
    let (tbs_tag, tbs_raw, tbs_content) = reader.read_tlv_raw()?;
    if tbs_tag != 0x30 {
        return Err("OCSP tbsResponseData is not a SEQUENCE".to_string());
    }
    let (alg_tag, alg_raw, _) = reader.read_tlv_raw()?;
    if alg_tag != 0x30 {
        return Err("OCSP signatureAlgorithm is not a SEQUENCE".to_string());
    }
    let (sig_tag, sig_raw, sig_content) = reader.read_tlv_raw()?;
    if sig_tag != 0x03 {
        return Err("OCSP signature is not a BIT STRING".to_string());
    }
    if sig_content.first().copied().unwrap_or(1) != 0 {
        return Err("OCSP signature BIT STRING has unused bits".to_string());
    }
    let mut responder_certs = Vec::new();
    if !reader.is_empty() {
        let (certs_tag, certs_content) = reader.read_tlv()?;
        if certs_tag != 0xa0 {
            return Err("unexpected field in BasicOCSPResponse".to_string());
        }
        if !reader.is_empty() {
            return Err("trailing data in BasicOCSPResponse".to_string());
        }
        let mut certs_reader = DerReader::new(certs_content);
        let (seq_tag, seq_body) = certs_reader.read_tlv()?;
        if seq_tag != 0x30 || !certs_reader.is_empty() {
            return Err("invalid OCSP responder certificate list".to_string());
        }
        let mut list = DerReader::new(seq_body);
        while !list.is_empty() {
            if responder_certs.len() >= 8 {
                return Err("too many OCSP responder certificates".to_string());
            }
            let (cert_tag, cert_raw, _) = list.read_tlv_raw()?;
            if cert_tag != 0x30 {
                return Err("invalid OCSP responder certificate".to_string());
            }
            responder_certs.push(cert_raw.to_vec());
        }
    }

    let mut tbs = DerReader::new(tbs_content);
    let (mut next_tag, mut next_content) = tbs.read_tlv()?;
    if next_tag == 0xa0 {
        let mut version_reader = DerReader::new(next_content);
        let (version_tag, version_content) = version_reader.read_tlv()?;
        if version_tag != 0x02 || !version_reader.is_empty() {
            return Err("invalid OCSP response version".to_string());
        }
        let version = parse_der_integer(version_content)
            .map_err(|_| "invalid OCSP response version".to_string())?;
        if version != 0 {
            return Err(format!("unsupported OCSP response version {version}"));
        }
        let (tag, content) = tbs.read_tlv()?;
        next_tag = tag;
        next_content = content;
    }
    let responder_id = match next_tag {
        0xa1 => OcspResponderId::ByName(next_content),
        0xa2 => {
            let mut key_reader = DerReader::new(next_content);
            match key_reader.read_tlv() {
                Ok((0x04, key_content)) if key_reader.is_empty() => {
                    OcspResponderId::ByKey(key_content.to_vec())
                }
                _ if !next_content.is_empty() && next_content.len() <= 64 => {
                    OcspResponderId::ByKey(next_content.to_vec())
                }
                _ => return Err("invalid OCSP responderID byKey".to_string()),
            }
        }
        other => {
            return Err(format!(
                "invalid OCSP responderID tag 0x{other:02x}"
            ));
        }
    };
    let (produced_tag, produced_content) = tbs.read_tlv()?;
    if produced_tag != 0x18 {
        return Err("OCSP producedAt is not a GeneralizedTime".to_string());
    }
    let produced_at = parse_generalized_time(produced_content)?;
    let (responses_tag, responses_content) = tbs.read_tlv()?;
    if responses_tag != 0x30 {
        return Err("OCSP responses is not a SEQUENCE".to_string());
    }
    if !tbs.is_empty() {
        let (ext_tag, _) = tbs.read_tlv()?;
        if ext_tag != 0xa1 {
            return Err("unexpected trailing field in OCSP ResponseData".to_string());
        }
        if !tbs.is_empty() {
            return Err("trailing data in OCSP ResponseData".to_string());
        }
    }
    let mut responses = Vec::new();
    let mut responses_reader = DerReader::new(responses_content);
    while !responses_reader.is_empty() {
        if responses.len() >= 64 {
            return Err("too many OCSP SingleResponse entries".to_string());
        }
        let (single_tag, single_content) = responses_reader.read_tlv()?;
        if single_tag != 0x30 {
            return Err("OCSP SingleResponse is not a SEQUENCE".to_string());
        }
        responses.push(parse_ocsp_single_response(single_content)?);
    }
    if responses.is_empty() {
        return Err("OCSP response contains no SingleResponse".to_string());
    }
    Ok(ParsedOcspResponse {
        tbs_raw,
        signature_algorithm_raw: alg_raw,
        signature_raw: sig_raw,
        responder_certs,
        responder_id,
        produced_at,
        responses,
    })
}

fn parse_ocsp_single_response(content: &[u8]) -> Result<OcspSingleResponse, String> {
    let mut reader = DerReader::new(content);
    let (cid_tag, cid_content) = reader.read_tlv()?;
    if cid_tag != 0x30 {
        return Err("OCSP CertID is not a SEQUENCE".to_string());
    }
    let mut cid = DerReader::new(cid_content);
    let (alg_tag, alg_content) = cid.read_tlv()?;
    if alg_tag != 0x30 {
        return Err("OCSP CertID hashAlgorithm is not a SEQUENCE".to_string());
    }
    let mut alg_reader = DerReader::new(alg_content);
    let (oid_tag, oid_content) = alg_reader.read_tlv()?;
    if oid_tag != 0x06 {
        return Err("OCSP CertID hashAlgorithm has no OID".to_string());
    }
    let hash_algorithm_oid = decode_der_oid(oid_content)?;
    let (name_tag, name_content) = cid.read_tlv()?;
    if name_tag != 0x04 {
        return Err("OCSP CertID issuerNameHash is not an OCTET STRING".to_string());
    }
    let (key_tag, key_content) = cid.read_tlv()?;
    if key_tag != 0x04 {
        return Err("OCSP CertID issuerKeyHash is not an OCTET STRING".to_string());
    }
    let (serial_tag, serial_content) = cid.read_tlv()?;
    if serial_tag != 0x02 {
        return Err("OCSP CertID serialNumber is not an INTEGER".to_string());
    }
    if !cid.is_empty() {
        return Err("trailing data in OCSP CertID".to_string());
    }
    let (status_tag, _) = reader.read_tlv()?;
    let status = match status_tag {
        0x80 => OcspCertStatus::Good,
        0xa1 | 0x81 => OcspCertStatus::Revoked,
        0xa2 | 0x82 => OcspCertStatus::Unknown,
        other => {
            return Err(format!("invalid OCSP certStatus tag 0x{other:02x}"));
        }
    };
    let (this_tag, this_content) = reader.read_tlv()?;
    if this_tag != 0x18 {
        return Err("OCSP thisUpdate is not a GeneralizedTime".to_string());
    }
    let this_update = parse_generalized_time(this_content)?;
    let mut next_update = None;
    if !reader.is_empty() {
        let (field_tag, field_content) = reader.read_tlv()?;
        match field_tag {
            0xa0 => {
                let mut next_reader = DerReader::new(field_content);
                let (next_tag, next_content) = next_reader.read_tlv()?;
                if next_tag != 0x18 || !next_reader.is_empty() {
                    return Err("invalid OCSP nextUpdate".to_string());
                }
                next_update = Some(parse_generalized_time(next_content)?);
                if !reader.is_empty() {
                    let (ext_tag, _) = reader.read_tlv()?;
                    if ext_tag != 0xa1 {
                        return Err(
                            "unexpected field after OCSP nextUpdate".to_string()
                        );
                    }
                }
            }
            0xa1 => {}
            other => {
                return Err(format!(
                    "unexpected OCSP SingleResponse field 0x{other:02x}"
                ));
            }
        }
        if !reader.is_empty() {
            return Err("trailing data in OCSP SingleResponse".to_string());
        }
    }
    Ok(OcspSingleResponse {
        serial: serial_content.to_vec(),
        issuer_name_hash: name_content.to_vec(),
        issuer_key_hash: key_content.to_vec(),
        hash_algorithm_oid,
        status,
        this_update,
        next_update,
    })
}

fn verify_ocsp_responder_signature(
    parsed: &ParsedOcspResponse<'_>,
    issuer: &x509_parser::certificate::X509Certificate<'_>,
    now_secs: i64,
) -> Result<(), String> {
    use x509_parser::asn1_rs::{BitString, FromDer};
    use x509_parser::prelude::*;
    use x509_parser::verify::verify_signature;
    use x509_parser::x509::AlgorithmIdentifier;

    let (_, signature_algorithm) = AlgorithmIdentifier::from_der(parsed.signature_algorithm_raw)
        .map_err(|err| format!("invalid OCSP signatureAlgorithm: {err}"))?;
    let (_, signature_bits) = BitString::from_der(parsed.signature_raw)
        .map_err(|err| format!("invalid OCSP signature BIT STRING: {err}"))?;

    let time = ASN1Time::from_timestamp(now_secs)
        .map_err(|err| format!("invalid OCSP verification timestamp: {err}"))?;

    let mut errors = Vec::new();
    for (index, der) in parsed.responder_certs.iter().enumerate() {
        let result = (|| -> Result<(), String> {
            let (rest, responder) = X509Certificate::from_der(der)
                .map_err(|err| format!("invalid responder certificate {index}: {err}"))?;
            if !rest.is_empty() {
                return Err(format!("responder certificate {index} has trailing data"));
            }
            if !responder.validity().is_valid_at(time) {
                return Err(format!(
                    "responder certificate {index} is expired or not yet valid"
                ));
            }
            if responder.issuer() != issuer.subject() {
                return Err(format!(
                    "responder certificate {index} was not issued by the certificate issuer"
                ));
            }
            responder
                .verify_signature(Some(issuer.public_key()))
                .map_err(|err| {
                    format!("responder certificate {index} signature verification failed: {err}")
                })?;
            let eku = responder
                .extended_key_usage()
                .map_err(|err| format!("invalid responder certificate {index} key usage: {err}"))?;
            if !eku.is_some_and(|ext| ext.value.ocsp_signing) {
                return Err(format!(
                    "responder certificate {index} lacks the OCSPSigning extended key usage"
                ));
            }
            if responder.is_ca() {
                return Err(format!(
                    "responder certificate {index} must not be a CA certificate"
                ));
            }
            verify_ocsp_responder_id(parsed, &responder)?;
            verify_signature(
                responder.public_key(),
                &signature_algorithm,
                &signature_bits,
                parsed.tbs_raw,
            )
            .map_err(|err| format!("OCSP signature verification failed: {err}"))?;
            Ok(())
        })();
        match result {
            Ok(()) => return Ok(()),
            Err(err) => errors.push(err),
        }
    }

    // The issuing CA may sign OCSP responses directly (RFC 6960 section 4.2.2.2).
    let issuer_result = (|| -> Result<(), String> {
        if let Some(eku) = issuer
            .extended_key_usage()
            .map_err(|err| format!("invalid issuer extended key usage: {err}"))?
        {
            if !eku.value.ocsp_signing {
                return Err(
                    "issuer certificate extended key usage does not allow OCSP signing".to_string(),
                );
            }
        }
        verify_ocsp_responder_id(parsed, issuer)?;
        verify_signature(
            issuer.public_key(),
            &signature_algorithm,
            &signature_bits,
            parsed.tbs_raw,
        )
        .map_err(|err| format!("OCSP signature verification failed: {err}"))?;
        Ok(())
    })();
    match issuer_result {
        Ok(()) => Ok(()),
        Err(err) => {
            errors.push(format!("issuer-signed response: {err}"));
            Err(errors.join("; "))
        }
    }
}

fn verify_ocsp_responder_id(
    parsed: &ParsedOcspResponse<'_>,
    responder: &x509_parser::certificate::X509Certificate<'_>,
) -> Result<(), String> {
    use sha1::Sha1;
    use sha2::Digest as _;
    match &parsed.responder_id {
        OcspResponderId::ByName(name_raw) => {
            if responder.subject().as_raw() != *name_raw {
                return Err(
                    "OCSP responderID byName does not match responder certificate subject"
                        .to_string(),
                );
            }
        }
        OcspResponderId::ByKey(key_hash) => {
            let key_bytes = &responder.public_key().subject_public_key.data;
            let digest = Sha1::digest(key_bytes);
            if key_hash.as_slice() != digest.as_slice() {
                return Err(
                    "OCSP responderID byKey does not match responder certificate public key"
                        .to_string(),
                );
            }
        }
    }
    Ok(())
}

type CachedOcsp = (Vec<u8>, Instant);

static OCSP_RESPONSES: OnceLock<parking_lot::Mutex<HashMap<String, CachedOcsp>>> = OnceLock::new();

fn ocsp_cache() -> &'static parking_lot::Mutex<HashMap<String, CachedOcsp>> {
    OCSP_RESPONSES.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

fn load_ocsp_response(
    cfg: &StirShakenConfig,
    url: &str,
    request: &[u8],
    cache_key: &str,
) -> Result<Vec<u8>, String> {
    let ttl = Duration::from_secs(cfg.ocsp_cache_ttl_secs.max(1));
    {
        let cache = ocsp_cache().lock();
        if let Some((bytes, fetched_at)) = cache.get(cache_key) {
            if fetched_at.elapsed() < ttl {
                return Ok(bytes.clone());
            }
        }
    }
    let bytes = fetch_url_post_blocking(
        url,
        cfg.ocsp_timeout_secs,
        cfg.ocsp_max_bytes,
        "OCSP",
        "application/ocsp-request",
        "application/ocsp-response",
        request.to_vec(),
    )?;
    ocsp_cache()
        .lock()
        .insert(cache_key.to_string(), (bytes.clone(), Instant::now()));
    Ok(bytes)
}

fn check_ocsp_revocation(
    cfg: &StirShakenConfig,
    cert: &x509_parser::certificate::X509Certificate<'_>,
    issuer: &x509_parser::certificate::X509Certificate<'_>,
    now_secs: i64,
) -> Result<(), String> {
    let urls = ocsp_urls(cert);
    if urls.is_empty() {
        return Err(format!(
            "certificate {} has no OCSP responder in AIA (revocation_check = \"ocsp\")",
            cert.raw_serial_as_string()
        ));
    }
    let mut errors = Vec::new();
    for url in urls {
        match verify_ocsp_from_url(cfg, cert, issuer, &url, now_secs) {
            Ok(()) => return Ok(()),
            Err(err) => errors.push(err),
        }
    }
    Err(format!(
        "OCSP revocation check failed: {}",
        errors.join("; ")
    ))
}

fn verify_ocsp_from_url(
    cfg: &StirShakenConfig,
    cert: &x509_parser::certificate::X509Certificate<'_>,
    issuer: &x509_parser::certificate::X509Certificate<'_>,
    url: &str,
    now_secs: i64,
) -> Result<(), String> {
    validate_ocsp_url(cfg, url)?;
    let request = build_ocsp_request(cert, issuer)?;
    let cache_key = format!("{url}#{}", cert.raw_serial_as_string());
    let bytes = load_ocsp_response(cfg, url, &request, &cache_key)?;
    verify_ocsp_response_bytes(cert, issuer, url, &bytes, now_secs)
}

fn verify_ocsp_response_bytes(
    cert: &x509_parser::certificate::X509Certificate<'_>,
    issuer: &x509_parser::certificate::X509Certificate<'_>,
    url: &str,
    bytes: &[u8],
    now_secs: i64,
) -> Result<(), String> {
    use sha1::Sha1;
    use sha2::{Digest as _, Sha256};

    let parsed = parse_ocsp_response(bytes)
        .map_err(|err| format!("invalid OCSP response from '{url}': {err}"))?;
    if parsed.produced_at > now_secs + MAX_CLOCK_SKEW_SECS {
        return Err(format!(
            "OCSP response from '{url}' producedAt is in the future"
        ));
    }
    verify_ocsp_responder_signature(&parsed, issuer, now_secs)
        .map_err(|err| format!("OCSP response from '{url}' failed verification: {err}"))?;

    let target_serial = normalize_serial(cert.raw_serial());
    let issuer_name_raw = issuer.subject().as_raw();
    let issuer_key_raw: &[u8] = &issuer.public_key().subject_public_key.data;
    let sha256_name = Sha256::digest(issuer_name_raw);
    let sha256_key = Sha256::digest(issuer_key_raw);
    let sha1_name = Sha1::digest(issuer_name_raw);
    let sha1_key = Sha1::digest(issuer_key_raw);

    let mut matched = None;
    for response in &parsed.responses {
        if normalize_serial(&response.serial) != target_serial {
            continue;
        }
        let (expected_name, expected_key): (&[u8], &[u8]) =
            match response.hash_algorithm_oid.as_str() {
                SHA256_ALGORITHM_OID => (&sha256_name[..], &sha256_key[..]),
                SHA1_ALGORITHM_OID => (&sha1_name[..], &sha1_key[..]),
                other => {
                    return Err(format!(
                        "OCSP CertID uses unsupported hash algorithm {other}"
                    ));
                }
            };
        if response.issuer_name_hash.as_slice() != expected_name
            || response.issuer_key_hash.as_slice() != expected_key
        {
            return Err(format!(
                "OCSP response from '{url}' CertID issuer hashes do not match the certificate issuer"
            ));
        }
        matched = Some(response);
        break;
    }
    let Some(single) = matched else {
        return Err(format!(
            "OCSP response from '{url}' has no entry for certificate serial {}",
            cert.raw_serial_as_string()
        ));
    };
    if single.this_update > now_secs + MAX_CLOCK_SKEW_SECS {
        return Err(format!(
            "OCSP response from '{url}' thisUpdate is in the future"
        ));
    }
    let Some(next_update) = single.next_update else {
        return Err(format!("OCSP response from '{url}' has no nextUpdate"));
    };
    if next_update < now_secs {
        return Err(format!(
            "OCSP response from '{url}' has expired (nextUpdate {next_update})"
        ));
    }
    if next_update < single.this_update {
        return Err(format!(
            "OCSP response from '{url}' has nextUpdate before thisUpdate"
        ));
    }
    match single.status {
        OcspCertStatus::Good => Ok(()),
        OcspCertStatus::Revoked => Err(format!(
            "certificate serial {} is revoked by OCSP responder '{url}'",
            cert.raw_serial_as_string()
        )),
        OcspCertStatus::Unknown => Err(format!(
            "OCSP responder '{url}' reports certificate serial {} as unknown",
            cert.raw_serial_as_string()
        )),
    }
}

struct VerifiedChain {
    public_key: Vec<u8>,
    tnauthlist: Option<TnAuthList>,
}

/// Verify `chain_source` (PEM bundle: leaf first, then intermediates) up to
/// one of `anchors_der`, checking validity windows, CA/key-usage constraints,
/// RFC 8226 TNAuthList coverage, optional CRL revocation and that the leaf
/// certificate is bound to the PASSporT `origid`. Returns the leaf P-256
/// public key as an uncompressed point plus the parsed TNAuthList (if any).
fn verify_cert_chain_for_origid(
    cfg: &StirShakenConfig,
    anchors_der: &[Vec<u8>],
    chain_source: &str,
    origid: &str,
    now_secs: i64,
) -> Result<VerifiedChain, String> {
    use x509_parser::prelude::*;
    let chain_der = parse_cert_bundle(chain_source)?;
    if anchors_der.is_empty() {
        return Err("no trust anchors configured".to_string());
    }
    let time = ASN1Time::from_timestamp(now_secs)
        .map_err(|err| format!("invalid verification timestamp: {err}"))?;
    let mut chain = Vec::with_capacity(chain_der.len());
    for (index, der) in chain_der.iter().enumerate() {
        let (_, cert) = X509Certificate::from_der(der)
            .map_err(|err| format!("invalid certificate in chain at index {index}: {err}"))?;
        chain.push(cert);
    }
    let mut anchors = Vec::with_capacity(anchors_der.len());
    for (index, der) in anchors_der.iter().enumerate() {
        let (_, cert) = X509Certificate::from_der(der)
            .map_err(|err| format!("invalid trust anchor certificate at index {index}: {err}"))?;
        anchors.push(cert);
    }
    let leaf = chain
        .first()
        .ok_or_else(|| "certificate chain is empty".to_string())?;
    if !leaf.validity().is_valid_at(time) {
        return Err("leaf certificate is expired or not yet valid".to_string());
    }
    if leaf.is_ca() {
        return Err("leaf certificate must not be a CA certificate".to_string());
    }
    if let Some(usage) = leaf
        .key_usage()
        .map_err(|err| format!("invalid leaf key usage: {err}"))?
    {
        if !usage.value.digital_signature() && !usage.value.non_repudiation() {
            return Err(
                "leaf certificate key usage does not allow digital signatures".to_string(),
            );
        }
    }
    if !certificate_matches_origid(leaf, origid) {
        return Err(format!(
            "leaf certificate is not bound to PASSporT origid '{origid}'"
        ));
    }
    let point = leaf_public_key_point(leaf)?;
    let tnauthlist = certificate_tnauthlist(leaf, cfg.require_tnauthlist)?;

    let mut path: Vec<&X509Certificate<'_>> = vec![leaf];
    let mut current = leaf;
    let mut used = vec![false; chain.len()];
    used[0] = true;
    let mut terminated = false;
    for _ in 0..8 {
        let mut anchor_error: Option<String> = None;
        let mut matched_anchor: Option<&X509Certificate<'_>> = None;
        for anchor in &anchors {
            if anchor.subject() != current.issuer() {
                continue;
            }
            match current.verify_signature(Some(anchor.public_key())) {
                Ok(()) => {
                    if !anchor.validity().is_valid_at(time) {
                        return Err(
                            "trust anchor certificate is expired or not yet valid".to_string()
                        );
                    }
                    let self_signed = anchor.as_raw() == current.as_raw();
                    if !self_signed && !anchor.is_ca() {
                        return Err("trust anchor is not a CA certificate".to_string());
                    }
                    if let Some(usage) = anchor
                        .key_usage()
                        .map_err(|err| format!("invalid trust anchor key usage: {err}"))?
                    {
                        if !self_signed && !usage.value.key_cert_sign() {
                            return Err(
                                "trust anchor key usage does not allow certificate signing"
                                    .to_string(),
                            );
                        }
                    }
                    matched_anchor = Some(anchor);
                    break;
                }
                Err(err) => {
                    anchor_error = Some(format!(
                        "signature verification against trust anchor failed: {err}"
                    ));
                }
            }
        }
        if let Some(anchor) = matched_anchor {
            path.push(anchor);
            terminated = true;
            break;
        }
        let mut issuer_index = None;
        for (index, candidate) in chain.iter().enumerate().skip(1) {
            if used[index] || candidate.subject() != current.issuer() {
                continue;
            }
            if current.verify_signature(Some(candidate.public_key())).is_ok() {
                issuer_index = Some(index);
                break;
            }
        }
        match issuer_index {
            Some(index) => {
                let issuer = &chain[index];
                if !issuer.validity().is_valid_at(time) {
                    return Err(format!(
                        "intermediate certificate at index {index} is expired or not yet valid"
                    ));
                }
                if !issuer.is_ca() {
                    return Err(format!(
                        "intermediate certificate at index {index} is not a CA certificate"
                    ));
                }
                if let Some(usage) = issuer
                    .key_usage()
                    .map_err(|err| format!("invalid intermediate key usage: {err}"))?
                {
                    if !usage.value.key_cert_sign() {
                        return Err(format!(
                            "intermediate certificate at index {index} key usage does not allow certificate signing"
                        ));
                    }
                }
                used[index] = true;
                current = issuer;
                path.push(issuer);
            }
            None => {
                return Err(anchor_error.unwrap_or_else(|| {
                    "certificate chain does not terminate at a configured trust anchor".to_string()
                }));
            }
        }
    }
    if !terminated {
        return Err("certificate chain is too long".to_string());
    }
    match cfg.revocation_mode()? {
        RevocationMode::Off => {}
        RevocationMode::Crl => {
            for pair in path.windows(2) {
                let cert = pair[0];
                let issuer = pair[1];
                check_crl_revocation(cfg, cert, issuer, now_secs)?;
            }
        }
        RevocationMode::Ocsp => {
            for pair in path.windows(2) {
                let cert = pair[0];
                let issuer = pair[1];
                check_ocsp_revocation(cfg, cert, issuer, now_secs)?;
            }
        }
    }
    Ok(VerifiedChain {
        public_key: point,
        tnauthlist,
    })
}

type CachedX5uChain = (Vec<u8>, Instant);

static X5U_CHAINS: OnceLock<parking_lot::Mutex<HashMap<String, CachedX5uChain>>> = OnceLock::new();

fn x5u_cache() -> &'static parking_lot::Mutex<HashMap<String, CachedX5uChain>> {
    X5U_CHAINS.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

fn load_x5u_chain(cfg: &StirShakenConfig, url: &str) -> Result<Vec<u8>, String> {
    let ttl = Duration::from_secs(cfg.x5u_cache_ttl_secs.max(1));
    {
        let cache = x5u_cache().lock();
        if let Some((bytes, fetched_at)) = cache.get(url) {
            if fetched_at.elapsed() < ttl {
                return Ok(bytes.clone());
            }
        }
    }
    let bytes = fetch_x5u_chain_blocking(url, cfg.x5u_timeout_secs, cfg.x5u_max_bytes)?;
    x5u_cache()
        .lock()
        .insert(url.to_string(), (bytes.clone(), Instant::now()));
    Ok(bytes)
}

fn fetch_x5u_chain_blocking(
    url: &str,
    timeout_secs: u64,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    fetch_url_blocking(
        url,
        timeout_secs,
        max_bytes,
        "x5u",
        "application/pem-certificate-chain, application/x-pem-file, */*",
    )
}

fn fetch_url_blocking(
    url: &str,
    timeout_secs: u64,
    max_bytes: usize,
    label: &'static str,
    accept: &'static str,
) -> Result<Vec<u8>, String> {
    fetch_url_with_body_blocking(url, timeout_secs, max_bytes, label, accept, None)
}

fn fetch_url_post_blocking(
    url: &str,
    timeout_secs: u64,
    max_bytes: usize,
    label: &'static str,
    content_type: &'static str,
    accept: &'static str,
    body: Vec<u8>,
) -> Result<Vec<u8>, String> {
    fetch_url_with_body_blocking(
        url,
        timeout_secs,
        max_bytes,
        label,
        accept,
        Some((content_type, body)),
    )
}

fn fetch_url_with_body_blocking(
    url: &str,
    timeout_secs: u64,
    max_bytes: usize,
    label: &'static str,
    accept: &'static str,
    post: Option<(&'static str, Vec<u8>)>,
) -> Result<Vec<u8>, String> {
    let url = url.to_string();
    let timeout = Duration::from_secs(timeout_secs.max(1));
    // reqwest::blocking spins its own Tokio runtime, so it must run on a
    // dedicated OS thread instead of a Tokio worker thread.
    let join = std::thread::Builder::new()
        .name(format!("stir-{label}"))
        .spawn(move || -> Result<Vec<u8>, String> {
            use std::io::Read as _;
            let client = reqwest::blocking::Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|err| format!("{label} client init failed: {err}"))?;
            let request = match post {
                Some((content_type, body)) => client
                    .post(&url)
                    .header(reqwest::header::CONTENT_TYPE, content_type)
                    .header(reqwest::header::ACCEPT, accept)
                    .body(body),
                None => client.get(&url).header(reqwest::header::ACCEPT, accept),
            };
            let response = request
                .send()
                .map_err(|err| format!("{label} fetch '{url}' failed: {err}"))?;
            let status = response.status();
            if !status.is_success() {
                return Err(format!(
                    "{label} fetch '{url}' returned HTTP {}",
                    status.as_u16()
                ));
            }
            if let Some(length) = response.content_length() {
                if length > max_bytes as u64 {
                    return Err(format!(
                        "{label} response from '{url}' exceeds {max_bytes} bytes"
                    ));
                }
            }
            let mut body = Vec::new();
            response
                .take(max_bytes as u64 + 1)
                .read_to_end(&mut body)
                .map_err(|err| format!("{label} fetch '{url}' read failed: {err}"))?;
            if body.len() > max_bytes {
                return Err(format!(
                    "{label} response from '{url}' exceeds {max_bytes} bytes"
                ));
            }
            Ok(body)
        })
        .map_err(|err| format!("failed to spawn {label} fetch worker: {err}"))?;
    join.join()
        .map_err(|_| format!("{label} fetch worker panicked"))?
}

/// Verify an inbound `Identity` header against a caller-supplied certificate
/// chain (PEM bundle, leaf first). Used by the `x5u` path and by tests.
pub fn verify_identity_header_with_cert_chain(
    cfg: &StirShakenConfig,
    header_value: &str,
    chain_pem: &str,
    expected_dest: Option<&str>,
    now_secs: i64,
) -> Result<VerifiedIdentity, String> {
    let parsed = parse_passport_token(header_value)?;
    let anchors_source = cfg.trust_anchors.as_deref().unwrap_or_default();
    let anchors = load_trust_anchor_der(anchors_source)?;
    let verified_chain =
        verify_cert_chain_for_origid(cfg, &anchors, chain_pem, &parsed.claims.origid, now_secs)?;
    let verified = finish_passport_verification(
        cfg,
        parsed,
        verified_chain.public_key,
        expected_dest,
        now_secs,
    )?;
    enforce_tnauthlist(verified_chain.tnauthlist.as_ref(), &verified)?;
    Ok(verified)
}

/// Verify an inbound `Identity` header value against the configured
/// originator public keys, certificate chain (`x5u`) and freshness window.
pub fn verify_identity_header(
    cfg: &StirShakenConfig,
    header_value: &str,
    expected_dest: Option<&str>,
    now_secs: i64,
) -> Result<VerifiedIdentity, String> {
    let parsed = parse_passport_token(header_value)?;
    let (public_key, tnauthlist) = if let Some(key_material) = cfg
        .verify_keys
        .get(&parsed.claims.origid)
        .or_else(|| cfg.verify_keys.get("*"))
    {
        if cfg.require_tnauthlist {
            return Err(format!(
                "origid '{}' cannot satisfy stir_shaken.require_tnauthlist via static verify_keys: a certificate chain (x5u) is required",
                parsed.claims.origid
            ));
        }
        let key = parse_public_key(key_material).map_err(|err| {
            format!(
                "invalid verify key for origid '{}': {err}",
                parsed.claims.origid
            )
        })?;
        (key, None)
    } else {
        let x5u = parsed
            .header
            .x5u
            .clone()
            .or_else(|| identity_info_url(header_value));
        let Some(x5u) = x5u else {
            return Err(format!(
                "no verify key configured for origid '{}'",
                parsed.claims.origid
            ));
        };
        if !cfg.x5u_fetch {
            return Err(format!(
                "no verify key configured for origid '{}' and PASSporT x5u '{x5u}' cannot be verified: stir_shaken.x5u_fetch is disabled",
                parsed.claims.origid
            ));
        }
        validate_x5u_url(cfg, &x5u)?;
        let chain_bytes = load_x5u_chain(cfg, &x5u)?;
        let chain_pem = std::str::from_utf8(&chain_bytes)
            .map_err(|_| format!("x5u response from '{x5u}' is not UTF-8 PEM"))?;
        let anchors_source = cfg.trust_anchors.as_deref().unwrap_or_default();
        let anchors = load_trust_anchor_der(anchors_source)?;
        let verified_chain =
            verify_cert_chain_for_origid(cfg, &anchors, chain_pem, &parsed.claims.origid, now_secs)?;
        (verified_chain.public_key, verified_chain.tnauthlist)
    };
    let verified = finish_passport_verification(cfg, parsed, public_key, expected_dest, now_secs)?;
    enforce_tnauthlist(tnauthlist.as_ref(), &verified)?;
    Ok(verified)
}

/// Extract the `origid`/public-key lookup key from a PASSporT without
/// verifying it (used for diagnostics only).
pub fn peek_origid(header_value: &str) -> Option<String> {
    let token = header_value.split(';').next()?.trim();
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice::<PassportClaims>(&bytes)
        .ok()
        .map(|claims| claims.origid)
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
    use ring::signature::KeyPair;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn now_secs() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .must()
            .as_secs() as i64
    }

    fn test_key_fixture() -> (StirShakenConfig, Vec<u8>) {
        let rng = SystemRandom::new();
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).must();
        let keypair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            pkcs8.as_ref(),
            &rng,
        )
        .must();
        let public_key = keypair.public_key().as_ref().to_vec();

        let mut path = std::env::temp_dir();
        path.push(format!(
            "rustpbx-stir-shaken-{}-{}.pem",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            STANDARD.encode(pkcs8.as_ref())
        );
        std::fs::write(&path, pem).must();

        let mut verify_keys = HashMap::new();
        verify_keys.insert("test-orig".to_string(), STANDARD.encode(&public_key));
        let cfg = StirShakenConfig {
            enabled: true,
            verify_inbound: true,
            private_key_path: Some(path.to_string_lossy().into_owned()),
            cert_url: Some("https://certs.example.test/stir.pem".to_string()),
            origid: Some("test-orig".to_string()),
            attestation: "A".to_string(),
            max_age_secs: 60,
            verify_keys,
            ..Default::default()
        };
        (cfg, public_key)
    }

    #[test]
    fn signs_and_verifies_identity_header() {
        let (cfg, _) = test_key_fixture();
        let now = now_secs();
        let header =
            create_identity_header(&cfg, "+12125550100", "+12125550101", now).must();
        assert!(header.contains(";info=<https://certs.example.test/stir.pem>;alg=ES256;ppt=shaken"));

        let verified =
            verify_identity_header(&cfg, &header, Some("+12125550101"), now).must();
        assert_eq!(verified.attestation, "A");
        assert_eq!(verified.origid, "test-orig");
        assert_eq!(verified.orig_tn, "+12125550100");
        assert_eq!(verified.dest_tn, "+12125550101");
        assert_eq!(verified.iat, now);
        assert_eq!(peek_origid(&header).as_deref(), Some("test-orig"));
    }

    #[test]
    fn rejects_tampered_signature() {
        let (cfg, _) = test_key_fixture();
        let now = now_secs();
        let header = create_identity_header(&cfg, "+12125550100", "+12125550101", now).must();
        let token = header.split(';').next().must().to_string();
        let mut parts: Vec<&str> = token.split('.').collect();
        let bad_sig = URL_SAFE_NO_PAD.encode([0u8; 64]);
        parts[2] = &bad_sig;
        let tampered = parts.join(".");
        let err = verify_identity_header(&cfg, &tampered, None, now).unwrap_err();
        assert!(err.contains("signature verification failed"), "{err}");
    }

    #[test]
    fn rejects_expired_and_future_passports() {
        let (cfg, _) = test_key_fixture();
        let now = now_secs();
        let old =
            create_identity_header(&cfg, "+12125550100", "+12125550101", now - 120).must();
        let err = verify_identity_header(&cfg, &old, None, now).unwrap_err();
        assert!(err.contains("expired"), "{err}");

        let future =
            create_identity_header(&cfg, "+12125550100", "+12125550101", now + 120).must();
        let err = verify_identity_header(&cfg, &future, None, now).unwrap_err();
        assert!(err.contains("in the future"), "{err}");
    }

    #[test]
    fn rejects_destination_mismatch() {
        let (cfg, _) = test_key_fixture();
        let now = now_secs();
        let header = create_identity_header(&cfg, "+12125550100", "+12125550101", now).must();
        let err = verify_identity_header(&cfg, &header, Some("+12125559999"), now).unwrap_err();
        assert!(err.contains("destination"), "{err}");
    }

    #[test]
    fn rejects_unknown_origid_and_malformed_token() {
        let (mut cfg, _) = test_key_fixture();
        let now = now_secs();
        let header = create_identity_header(&cfg, "+12125550100", "+12125550101", now).must();
        cfg.verify_keys.clear();
        let err = verify_identity_header(&cfg, &header, None, now).unwrap_err();
        assert!(err.contains("no verify key configured"), "{err}");
        assert!(verify_identity_header(&cfg, "not-a-jwt", None, now).is_err());
    }

    #[test]
    fn accepts_spki_pem_and_der_verify_keys() {
        let (mut cfg, public_key) = test_key_fixture();
        let now = now_secs();
        let header = create_identity_header(&cfg, "+12125550100", "+12125550101", now).must();

        let mut spki = vec![
            0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06,
            0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
        ];
        spki.extend_from_slice(&public_key);
        let pem = format!(
            "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
            STANDARD.encode(&spki)
        );
        cfg.verify_keys
            .insert("*".to_string(), pem.clone());
        assert!(verify_identity_header(&cfg, &header, None, now).is_ok());
        cfg.verify_keys
            .insert("*".to_string(), STANDARD.encode(&spki));
        assert!(verify_identity_header(&cfg, &header, None, now).is_ok());
    }

    #[test]
    fn phone_number_gate_excludes_extensions() {
        assert!(is_phone_number("+12125550100"));
        assert!(is_phone_number("12125550100"));
        assert!(!is_phone_number("1000"));
        assert!(!is_phone_number("alice"));
        assert!(!is_phone_number(""));
    }

    #[test]
    fn rejects_invalid_attestation_config() {
        let (mut cfg, _) = test_key_fixture();
        cfg.attestation = "Z".to_string();
        assert!(cfg.validate().is_err());
        assert!(create_identity_header(&cfg, "+12125550100", "+12125550101", 1).is_err());
    }

    const CHAIN_ORIGID: &str = "test-orig";
    const CHAIN_SRC: &str = "+12125550100";
    const CHAIN_DEST: &str = "+12125550101";
    const CHAIN_NOW: i64 = 1_800_000_000;

    fn write_tmp_file(
        prefix: &str,
        content: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "rustpbx-stir-{prefix}-{}-{}.pem",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&path, content)?;
        Ok(path.to_string_lossy().into_owned())
    }

    fn generate_test_chain(
        origid: &str,
        leaf_not_before: (i32, u8, u8),
        leaf_not_after: (i32, u8, u8),
    ) -> Result<(String, String, rcgen::KeyPair), Box<dyn std::error::Error>> {
        use rcgen::{
            BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose,
            PKCS_ECDSA_P256_SHA256,
        };
        let root_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let mut root_params = CertificateParams::new(Vec::<String>::new())?;
        root_params.distinguished_name = rcgen::DistinguishedName::new();
        root_params
            .distinguished_name
            .push(DnType::CommonName, "RustPBX Test STIR Root CA");
        root_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        root_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        root_params.not_before = rcgen::date_time_ymd(2026, 1, 1);
        root_params.not_after = rcgen::date_time_ymd(2036, 1, 1);
        let root_cert = root_params.self_signed(&root_key)?;
        let root_pem = root_cert.pem();
        let root_issuer = Issuer::from_params(&root_params, &root_key);

        let intermediate_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let mut intermediate_params = CertificateParams::new(Vec::<String>::new())?;
        intermediate_params.distinguished_name = rcgen::DistinguishedName::new();
        intermediate_params
            .distinguished_name
            .push(DnType::CommonName, "RustPBX Test STIR Intermediate CA");
        intermediate_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        intermediate_params.key_usages =
            vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        intermediate_params.not_before = rcgen::date_time_ymd(2026, 1, 1);
        intermediate_params.not_after = rcgen::date_time_ymd(2036, 1, 1);
        let intermediate_cert =
            intermediate_params.signed_by(&intermediate_key, &root_issuer)?;
        let intermediate_pem = intermediate_cert.pem();
        let intermediate_issuer =
            Issuer::from_params(&intermediate_params, &intermediate_key);

        let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let mut leaf_params = CertificateParams::new(vec![origid.to_string()])?;
        leaf_params.distinguished_name = rcgen::DistinguishedName::new();
        leaf_params
            .distinguished_name
            .push(DnType::CommonName, origid);
        leaf_params.is_ca = IsCa::NoCa;
        leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf_params.not_before =
            rcgen::date_time_ymd(leaf_not_before.0, leaf_not_before.1, leaf_not_before.2);
        leaf_params.not_after =
            rcgen::date_time_ymd(leaf_not_after.0, leaf_not_after.1, leaf_not_after.2);
        let leaf_cert = leaf_params.signed_by(&leaf_key, &intermediate_issuer)?;
        let chain_pem = format!("{}{}", leaf_cert.pem(), intermediate_pem);
        Ok((root_pem, chain_pem, leaf_key))
    }

    fn chain_config(
        root_anchor: &str,
        leaf_key_path: &str,
    ) -> Result<StirShakenConfig, Box<dyn std::error::Error>> {
        Ok(StirShakenConfig {
            enabled: true,
            verify_inbound: true,
            private_key_path: Some(leaf_key_path.to_string()),
            cert_url: Some("https://certs.example.test/stir.pem".to_string()),
            origid: Some(CHAIN_ORIGID.to_string()),
            attestation: "A".to_string(),
            max_age_secs: 60,
            trust_anchors: Some(root_anchor.to_string()),
            ..Default::default()
        })
    }

    #[test]
    fn verifies_cert_chain_and_passport_against_trust_anchor(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (root_pem, chain_pem, leaf_key) =
            generate_test_chain(CHAIN_ORIGID, (2026, 1, 1), (2030, 1, 1))?;
        let key_path = write_tmp_file("leaf", &leaf_key.serialize_pem())?;
        let cfg = chain_config(&root_pem, &key_path)?;
        assert!(cfg.validate().is_ok());
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let verified = verify_identity_header_with_cert_chain(
            &cfg,
            &header,
            &chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .map_err(std::io::Error::other)?;
        assert_eq!(verified.attestation, "A");
        assert_eq!(verified.origid, CHAIN_ORIGID);
        assert_eq!(verified.orig_tn, CHAIN_SRC);
        assert_eq!(verified.dest_tn, CHAIN_DEST);

        // Directory and `file:` trust anchor sources are accepted too.
        let dir = std::env::temp_dir().join(format!(
            "rustpbx-stir-anchors-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("root.pem"), &root_pem)?;
        let dir_cfg = chain_config(&dir.to_string_lossy(), &key_path)?;
        assert!(verify_identity_header_with_cert_chain(
            &dir_cfg,
            &header,
            &chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW
        )
        .is_ok());
        let root_path = write_tmp_file("anchor", &root_pem)?;
        let file_cfg = chain_config(&format!("file:{root_path}"), &key_path)?;
        assert!(verify_identity_header_with_cert_chain(
            &file_cfg,
            &header,
            &chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW
        )
        .is_ok());
        Ok(())
    }

    #[test]
    fn rejects_expired_leaf_certificate() -> Result<(), Box<dyn std::error::Error>> {
        let (root_pem, chain_pem, leaf_key) =
            generate_test_chain(CHAIN_ORIGID, (2020, 1, 1), (2021, 1, 1))?;
        let key_path = write_tmp_file("leaf-expired", &leaf_key.serialize_pem())?;
        let cfg = chain_config(&root_pem, &key_path)?;
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let error = verify_identity_header_with_cert_chain(
            &cfg,
            &header,
            &chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("expired or not yet valid")
            ),
            "unexpected error: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn rejects_untrusted_certificate_chain() -> Result<(), Box<dyn std::error::Error>> {
        let (_, chain_pem, leaf_key) =
            generate_test_chain(CHAIN_ORIGID, (2026, 1, 1), (2030, 1, 1))?;
        let (other_root_pem, _, _) =
            generate_test_chain(CHAIN_ORIGID, (2026, 1, 1), (2030, 1, 1))?;
        let key_path = write_tmp_file("leaf-untrusted", &leaf_key.serialize_pem())?;
        let cfg = chain_config(&other_root_pem, &key_path)?;
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let error = verify_identity_header_with_cert_chain(
            &cfg,
            &header,
            &chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("trust anchor")
            ),
            "unexpected error: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn rejects_certificate_not_bound_to_origid() -> Result<(), Box<dyn std::error::Error>> {
        let (root_pem, chain_pem, leaf_key) =
            generate_test_chain("other-orig", (2026, 1, 1), (2030, 1, 1))?;
        let key_path = write_tmp_file("leaf-binding", &leaf_key.serialize_pem())?;
        let cfg = chain_config(&root_pem, &key_path)?;
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let error = verify_identity_header_with_cert_chain(
            &cfg,
            &header,
            &chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("not bound to PASSporT origid")
            ),
            "unexpected error: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn rejects_tampered_payload_under_valid_certificate_chain(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (root_pem, chain_pem, leaf_key) =
            generate_test_chain(CHAIN_ORIGID, (2026, 1, 1), (2030, 1, 1))?;
        let key_path = write_tmp_file("leaf-tamper", &leaf_key.serialize_pem())?;
        let cfg = chain_config(&root_pem, &key_path)?;
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let token = header.split(';').next().unwrap_or_default();
        let mut parts: Vec<String> = token.split('.').map(str::to_string).collect();
        assert_eq!(parts.len(), 3);
        let payload_bytes = URL_SAFE_NO_PAD
            .decode(&parts[1])
            .map_err(std::io::Error::other)?;
        let mut payload: serde_json::Value = serde_json::from_slice(&payload_bytes)?;
        payload["dest"]["tn"] = serde_json::Value::String("+12125559999".to_string());
        parts[1] = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload)?);
        let tampered = format!("{};info=<https://certs.example.test/stir.pem>", parts.join("."));
        let error = verify_identity_header_with_cert_chain(
            &cfg,
            &tampered,
            &chain_pem,
            None,
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("signature verification failed")
            ),
            "unexpected error: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn rejects_x5u_host_not_allowed_and_fetch_disabled(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (root_pem, _chain_pem, leaf_key) =
            generate_test_chain(CHAIN_ORIGID, (2026, 1, 1), (2030, 1, 1))?;
        let key_path = write_tmp_file("leaf-x5u", &leaf_key.serialize_pem())?;
        let root_path = write_tmp_file("anchor-x5u", &root_pem)?;
        let mut cfg = chain_config(&root_path, &key_path)?;
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;

        let disabled = verify_identity_header(&cfg, &header, Some(CHAIN_DEST), CHAIN_NOW).err();
        assert!(
            matches!(
                disabled.as_deref(),
                Some(message) if message.contains("x5u_fetch is disabled")
            ),
            "unexpected error: {disabled:?}"
        );

        cfg.x5u_fetch = true;
        cfg.x5u_allow_hosts = vec!["certs.allowed.test".to_string()];
        assert!(cfg.validate().is_ok());
        let host_error =
            verify_identity_header(&cfg, &header, Some(CHAIN_DEST), CHAIN_NOW).err();
        assert!(
            matches!(
                host_error.as_deref(),
                Some(message) if message.contains("not in stir_shaken.x5u_allow_hosts")
            ),
            "unexpected error: {host_error:?}"
        );
        Ok(())
    }

    #[test]
    fn rejects_unreachable_x5u_without_panicking() -> Result<(), Box<dyn std::error::Error>> {
        let (root_pem, _chain_pem, leaf_key) =
            generate_test_chain(CHAIN_ORIGID, (2026, 1, 1), (2030, 1, 1))?;
        let key_path = write_tmp_file("leaf-x5u-down", &leaf_key.serialize_pem())?;
        let root_path = write_tmp_file("anchor-x5u-down", &root_pem)?;
        let mut cfg = chain_config(&root_path, &key_path)?;
        cfg.cert_url = Some("https://127.0.0.1:1/chain.pem".to_string());
        cfg.x5u_fetch = true;
        cfg.x5u_allow_hosts = vec!["127.0.0.1".to_string()];
        cfg.x5u_timeout_secs = 1;
        cfg.x5u_cache_ttl_secs = 60;
        assert!(cfg.validate().is_ok());
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let error = verify_identity_header(&cfg, &header, Some(CHAIN_DEST), CHAIN_NOW).err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("x5u fetch 'https://127.0.0.1:1/chain.pem' failed")
            ),
            "unexpected error: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn validates_x5u_and_trust_anchor_config() -> Result<(), Box<dyn std::error::Error>> {
        let (root_pem, _, leaf_key) =
            generate_test_chain(CHAIN_ORIGID, (2026, 1, 1), (2030, 1, 1))?;
        let key_path = write_tmp_file("leaf-config", &leaf_key.serialize_pem())?;
        let root_path = write_tmp_file("anchor-config", &root_pem)?;
        let base = chain_config(&root_path, &key_path)?;

        let mut missing_hosts = base.clone();
        missing_hosts.x5u_fetch = true;
        missing_hosts.x5u_allow_hosts.clear();
        let error = missing_hosts.validate().err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("x5u_allow_hosts")
            ),
            "unexpected error: {error:?}"
        );

        let mut missing_anchors = base.clone();
        missing_anchors.x5u_fetch = true;
        missing_anchors.x5u_allow_hosts = vec!["certs.example.test".to_string()];
        missing_anchors.trust_anchors = None;
        let error = missing_anchors.validate().err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("requires stir_shaken.trust_anchors")
            ),
            "unexpected error: {error:?}"
        );

        let mut zero_timeout = base.clone();
        zero_timeout.x5u_fetch = true;
        zero_timeout.x5u_allow_hosts = vec!["certs.example.test".to_string()];
        zero_timeout.x5u_timeout_secs = 0;
        assert!(zero_timeout.validate().is_err());

        let mut bad_anchor = base;
        bad_anchor.trust_anchors = Some("/nonexistent/rustpbx-stir-anchors.pem".to_string());
        let error = bad_anchor.validate().err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("does not exist")
            ),
            "unexpected error: {error:?}"
        );
        Ok(())
    }

    fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let len = content.len();
        if len < 0x80 {
            out.push(len as u8);
        } else {
            let raw = len.to_be_bytes();
            let start = raw.iter().position(|byte| *byte != 0).unwrap_or(raw.len() - 1);
            let octets = &raw[start..];
            out.push(0x80 | octets.len() as u8);
            out.extend_from_slice(octets);
        }
        out.extend_from_slice(content);
        out
    }

    fn der_ia5(value: &str) -> Vec<u8> {
        der_tlv(0x16, value.as_bytes())
    }

    fn der_uint(value: u64) -> Vec<u8> {
        let raw = value.to_be_bytes();
        let start = raw.iter().position(|byte| *byte != 0).unwrap_or(raw.len() - 1);
        let mut content = raw[start..].to_vec();
        if content.first().is_some_and(|byte| byte & 0x80 != 0) {
            content.insert(0, 0);
        }
        der_tlv(0x02, &content)
    }

    fn tn_entry_spc(spc: &str) -> Vec<u8> {
        der_tlv(0xA0, &der_ia5(spc))
    }

    fn tn_entry_one(tn: &str) -> Vec<u8> {
        der_tlv(0xA2, &der_ia5(tn))
    }

    fn tn_entry_range(start: &str, count: u64) -> Vec<u8> {
        let mut body = der_ia5(start);
        body.extend_from_slice(&der_uint(count));
        der_tlv(0xA1, &der_tlv(0x30, &body))
    }

    fn tnauthlist_extension(entries: &[Vec<u8>]) -> rcgen::CustomExtension {
        let mut body = Vec::new();
        for entry in entries {
            body.extend_from_slice(entry);
        }
        rcgen::CustomExtension::from_oid_content(
            &[1, 3, 6, 1, 5, 5, 7, 1, 26],
            der_tlv(0x30, &body),
        )
    }

    struct FeaturedChain {
        root_pem: String,
        chain_pem: String,
        leaf_key: rcgen::KeyPair,
        root_key: rcgen::KeyPair,
        intermediate_key: rcgen::KeyPair,
        root_params: rcgen::CertificateParams,
        intermediate_params: rcgen::CertificateParams,
        leaf_serial: rcgen::SerialNumber,
        intermediate_serial: rcgen::SerialNumber,
    }

    fn generate_featured_chain(
        origid: &str,
        tnauthlist: Option<rcgen::CustomExtension>,
        leaf_cdp_url: Option<&str>,
        intermediate_cdp_url: Option<&str>,
        leaf_serial_bytes: &[u8],
    ) -> Result<FeaturedChain, Box<dyn std::error::Error>> {
        generate_featured_chain_with_extensions(
            origid,
            tnauthlist,
            leaf_cdp_url,
            intermediate_cdp_url,
            leaf_serial_bytes,
            None,
            None,
        )
    }

    fn generate_featured_chain_with_extensions(
        origid: &str,
        tnauthlist: Option<rcgen::CustomExtension>,
        leaf_cdp_url: Option<&str>,
        intermediate_cdp_url: Option<&str>,
        leaf_serial_bytes: &[u8],
        leaf_extra_extension: Option<rcgen::CustomExtension>,
        intermediate_extra_extension: Option<rcgen::CustomExtension>,
    ) -> Result<FeaturedChain, Box<dyn std::error::Error>> {
        use rcgen::{
            BasicConstraints, CertificateParams, CrlDistributionPoint, DnType, IsCa, Issuer,
            KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, SerialNumber,
        };
        let root_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let mut root_params = CertificateParams::new(Vec::<String>::new())?;
        root_params.distinguished_name = rcgen::DistinguishedName::new();
        root_params
            .distinguished_name
            .push(DnType::CommonName, "RustPBX Test STIR Root CA");
        root_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        root_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        root_params.not_before = rcgen::date_time_ymd(2026, 1, 1);
        root_params.not_after = rcgen::date_time_ymd(2036, 1, 1);
        root_params.serial_number = Some(SerialNumber::from_slice(&[0x10, 0x01]));
        let root_cert = root_params.self_signed(&root_key)?;
        let root_pem = root_cert.pem();
        let root_issuer = Issuer::from_params(&root_params, &root_key);

        let intermediate_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let mut intermediate_params = CertificateParams::new(Vec::<String>::new())?;
        intermediate_params.distinguished_name = rcgen::DistinguishedName::new();
        intermediate_params
            .distinguished_name
            .push(DnType::CommonName, "RustPBX Test STIR Intermediate CA");
        intermediate_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        intermediate_params.key_usages =
            vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        intermediate_params.not_before = rcgen::date_time_ymd(2026, 1, 1);
        intermediate_params.not_after = rcgen::date_time_ymd(2036, 1, 1);
        intermediate_params.serial_number = Some(SerialNumber::from_slice(&[0x10, 0x02]));
        if let Some(url) = intermediate_cdp_url {
            intermediate_params.crl_distribution_points = vec![CrlDistributionPoint {
                uris: vec![url.to_string()],
            }];
        }
        if let Some(extension) = intermediate_extra_extension {
            intermediate_params.custom_extensions.push(extension);
        }
        let intermediate_cert = intermediate_params.signed_by(&intermediate_key, &root_issuer)?;
        let intermediate_pem = intermediate_cert.pem();
        let intermediate_issuer = Issuer::from_params(&intermediate_params, &intermediate_key);

        let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let mut leaf_params = CertificateParams::new(vec![origid.to_string()])?;
        leaf_params.distinguished_name = rcgen::DistinguishedName::new();
        leaf_params
            .distinguished_name
            .push(DnType::CommonName, origid);
        leaf_params.is_ca = IsCa::NoCa;
        leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf_params.not_before = rcgen::date_time_ymd(2026, 1, 1);
        leaf_params.not_after = rcgen::date_time_ymd(2030, 1, 1);
        leaf_params.serial_number = Some(SerialNumber::from_slice(leaf_serial_bytes));
        if let Some(url) = leaf_cdp_url {
            leaf_params.crl_distribution_points = vec![CrlDistributionPoint {
                uris: vec![url.to_string()],
            }];
        }
        if let Some(extension) = tnauthlist {
            leaf_params.custom_extensions.push(extension);
        }
        if let Some(extension) = leaf_extra_extension {
            leaf_params.custom_extensions.push(extension);
        }
        let leaf_cert = leaf_params.signed_by(&leaf_key, &intermediate_issuer)?;
        let chain_pem = format!("{}{}", leaf_cert.pem(), intermediate_pem);
        Ok(FeaturedChain {
            root_pem,
            chain_pem,
            leaf_key,
            root_key,
            intermediate_key,
            root_params,
            intermediate_params,
            leaf_serial: SerialNumber::from_slice(leaf_serial_bytes),
            intermediate_serial: SerialNumber::from_slice(&[0x10, 0x02]),
        })
    }

    fn featured_config(
        chain: &FeaturedChain,
        leaf_key_path: &str,
    ) -> Result<StirShakenConfig, Box<dyn std::error::Error>> {
        Ok(StirShakenConfig {
            enabled: true,
            verify_inbound: true,
            private_key_path: Some(leaf_key_path.to_string()),
            cert_url: Some("https://certs.example.test/stir.pem".to_string()),
            origid: Some(CHAIN_ORIGID.to_string()),
            attestation: "A".to_string(),
            max_age_secs: 60,
            trust_anchors: Some(chain.root_pem.clone()),
            ..Default::default()
        })
    }

    enum TestCrlIssuer {
        Intermediate,
        Root,
    }

    fn build_test_crl(
        chain: &FeaturedChain,
        issuer_kind: TestCrlIssuer,
        revoke_cert: bool,
        this_update_year: i32,
        next_update_year: i32,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        use rcgen::{
            CertificateRevocationListParams, Issuer, KeyIdMethod, RevokedCertParams, SerialNumber,
        };
        let revoked = if revoke_cert {
            let serial = match issuer_kind {
                TestCrlIssuer::Intermediate => chain.leaf_serial.clone(),
                TestCrlIssuer::Root => chain.intermediate_serial.clone(),
            };
            vec![RevokedCertParams {
                serial_number: serial,
                revocation_time: rcgen::date_time_ymd(2027, 1, 10),
                reason_code: None,
                invalidity_date: None,
            }]
        } else {
            Vec::new()
        };
        let params = CertificateRevocationListParams {
            this_update: rcgen::date_time_ymd(this_update_year, 1, 1),
            next_update: rcgen::date_time_ymd(next_update_year, 1, 1),
            crl_number: SerialNumber::from(1u64),
            issuing_distribution_point: None,
            revoked_certs: revoked,
            key_identifier_method: KeyIdMethod::Sha256,
        };
        let crl = match issuer_kind {
            TestCrlIssuer::Intermediate => {
                let issuer = Issuer::from_params(&chain.intermediate_params, &chain.intermediate_key);
                params.signed_by(&issuer)?
            }
            TestCrlIssuer::Root => {
                let issuer = Issuer::from_params(&chain.root_params, &chain.root_key);
                params.signed_by(&issuer)?
            }
        };
        Ok(crl.der().to_vec())
    }

    fn bind_http_listener() -> Result<(std::net::TcpListener, u16), Box<dyn std::error::Error>>
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        Ok((listener, port))
    }

    fn serve_http_routes(listener: std::net::TcpListener, routes: Vec<(&'static str, Vec<u8>)>) {
        use std::io::{Read as _, Write as _};
        let routes: HashMap<String, Vec<u8>> = routes
            .into_iter()
            .map(|(path, body)| (path.to_string(), body))
            .collect();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                let mut buf = [0u8; 4096];
                let mut read = 0usize;
                let mut header_end = None;
                while read < buf.len() {
                    match stream.read(&mut buf[read..]) {
                        Ok(0) => break,
                        Ok(count) => {
                            read += count;
                            if let Some(pos) =
                                buf[..read].windows(4).position(|window| window == b"\r\n\r\n")
                            {
                                header_end = Some(pos + 4);
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                let request = String::from_utf8_lossy(&buf[..read]);
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let content_length = request
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if let Some(header_end) = header_end {
                    let mut remaining = content_length.saturating_sub(read - header_end);
                    let mut discard = [0u8; 512];
                    while remaining > 0 {
                        let limit = remaining.min(discard.len());
                        match stream.read(&mut discard[..limit]) {
                            Ok(0) | Err(_) => break,
                            Ok(count) => remaining -= count,
                        }
                    }
                }
                let body = routes.get(path).cloned().unwrap_or_default();
                let status = if routes.contains_key(path) {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/pkix-crl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
    }

    #[test]
    fn enforces_tnauthlist_one_range_and_spc() -> Result<(), Box<dyn std::error::Error>> {
        let chain = generate_featured_chain(
            CHAIN_ORIGID,
            Some(tnauthlist_extension(&[
                tn_entry_one("12125550100"),
                tn_entry_range("12125550200", 100),
            ])),
            None,
            None,
            &[0x20, 0x01],
        )?;
        let key_path = write_tmp_file("leaf-tn", &chain.leaf_key.serialize_pem())?;
        let cfg = featured_config(&chain, &key_path)?;

        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        verify_identity_header_with_cert_chain(
            &cfg,
            &header,
            &chain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .map_err(std::io::Error::other)?;

        let in_range = create_identity_header(&cfg, "+12125550299", CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        verify_identity_header_with_cert_chain(
            &cfg,
            &in_range,
            &chain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .map_err(std::io::Error::other)?;

        let out_of_range = create_identity_header(&cfg, "+12125550300", CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let error = verify_identity_header_with_cert_chain(
            &cfg,
            &out_of_range,
            &chain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("TNAuthList does not authorize")
            ),
            "unexpected error: {error:?}"
        );

        let spc_chain = generate_featured_chain(
            CHAIN_ORIGID,
            Some(tnauthlist_extension(&[tn_entry_spc(CHAIN_ORIGID)])),
            None,
            None,
            &[0x20, 0x02],
        )?;
        let spc_key_path = write_tmp_file("leaf-spc", &spc_chain.leaf_key.serialize_pem())?;
        let spc_cfg = featured_config(&spc_chain, &spc_key_path)?;
        let header = create_identity_header(&spc_cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        verify_identity_header_with_cert_chain(
            &spc_cfg,
            &header,
            &spc_chain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .map_err(std::io::Error::other)?;

        let bad_spc_chain = generate_featured_chain(
            CHAIN_ORIGID,
            Some(tnauthlist_extension(&[tn_entry_spc("other-spc")])),
            None,
            None,
            &[0x20, 0x03],
        )?;
        let bad_spc_key =
            write_tmp_file("leaf-bad-spc", &bad_spc_chain.leaf_key.serialize_pem())?;
        let bad_spc_cfg = featured_config(&bad_spc_chain, &bad_spc_key)?;
        let header = create_identity_header(&bad_spc_cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let error = verify_identity_header_with_cert_chain(
            &bad_spc_cfg,
            &header,
            &bad_spc_chain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("TNAuthList does not authorize")
            ),
            "unexpected error: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn requires_and_validates_tnauthlist_extension() -> Result<(), Box<dyn std::error::Error>> {
        let plain = generate_featured_chain(CHAIN_ORIGID, None, None, None, &[0x21, 0x01])?;
        let plain_key = write_tmp_file("leaf-no-tn", &plain.leaf_key.serialize_pem())?;
        let mut cfg = featured_config(&plain, &plain_key)?;
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        verify_identity_header_with_cert_chain(
            &cfg,
            &header,
            &plain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .map_err(std::io::Error::other)?;

        cfg.require_tnauthlist = true;
        let error = verify_identity_header_with_cert_chain(
            &cfg,
            &header,
            &plain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("TNAuthList")
            ),
            "unexpected error: {error:?}"
        );

        let malformed = generate_featured_chain(
            CHAIN_ORIGID,
            Some(rcgen::CustomExtension::from_oid_content(
                &[1, 3, 6, 1, 5, 5, 7, 1, 26],
                vec![0x30, 0x03, 0xff],
            )),
            None,
            None,
            &[0x21, 0x02],
        )?;
        let malformed_key = write_tmp_file("leaf-bad-tn", &malformed.leaf_key.serialize_pem())?;
        let malformed_cfg = featured_config(&malformed, &malformed_key)?;
        let header = create_identity_header(&malformed_cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let error = verify_identity_header_with_cert_chain(
            &malformed_cfg,
            &header,
            &malformed.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("TNAuthList")
            ),
            "unexpected error: {error:?}"
        );

        let (mut static_cfg, _) = test_key_fixture();
        static_cfg.require_tnauthlist = true;
        let now = now_secs();
        let header = create_identity_header(&static_cfg, "+12125550100", "+12125550101", now)
            .map_err(std::io::Error::other)?;
        let error = verify_identity_header(&static_cfg, &header, None, now).err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("require_tnauthlist")
            ),
            "unexpected error: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn verifies_certificate_chain_with_crl_revocation_check(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (listener, port) = bind_http_listener()?;
        let leaf_url = format!("http://127.0.0.1:{port}/leaf.crl");
        let ca_url = format!("http://127.0.0.1:{port}/ca.crl");
        let chain = generate_featured_chain(
            CHAIN_ORIGID,
            None,
            Some(&leaf_url),
            Some(&ca_url),
            &[0x22, 0x01],
        )?;
        let leaf_crl = build_test_crl(&chain, TestCrlIssuer::Intermediate, false, 2027, 2028)?;
        let ca_crl = build_test_crl(&chain, TestCrlIssuer::Root, false, 2027, 2028)?;
        serve_http_routes(listener, vec![("/leaf.crl", leaf_crl), ("/ca.crl", ca_crl)]);

        let key_path = write_tmp_file("leaf-crl", &chain.leaf_key.serialize_pem())?;
        let mut cfg = featured_config(&chain, &key_path)?;
        cfg.revocation_check = "crl".to_string();
        cfg.crl_allow_hosts = vec!["127.0.0.1".to_string()];
        cfg.crl_timeout_secs = 2;
        cfg.crl_cache_ttl_secs = 60;
        assert!(cfg.validate().is_ok());
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        verify_identity_header_with_cert_chain(
            &cfg,
            &header,
            &chain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .map_err(std::io::Error::other)?;
        Ok(())
    }

    #[test]
    fn rejects_revoked_certificate_via_crl() -> Result<(), Box<dyn std::error::Error>> {
        let (listener, port) = bind_http_listener()?;
        let leaf_url = format!("http://127.0.0.1:{port}/revoked-leaf.crl");
        let ca_url = format!("http://127.0.0.1:{port}/revoked-ca.crl");
        let chain = generate_featured_chain(
            CHAIN_ORIGID,
            None,
            Some(&leaf_url),
            Some(&ca_url),
            &[0x22, 0x02],
        )?;
        let leaf_crl = build_test_crl(&chain, TestCrlIssuer::Intermediate, true, 2027, 2028)?;
        let ca_crl = build_test_crl(&chain, TestCrlIssuer::Root, false, 2027, 2028)?;
        serve_http_routes(
            listener,
            vec![
                ("/revoked-leaf.crl", leaf_crl),
                ("/revoked-ca.crl", ca_crl),
            ],
        );

        let key_path = write_tmp_file("leaf-revoked", &chain.leaf_key.serialize_pem())?;
        let mut cfg = featured_config(&chain, &key_path)?;
        cfg.revocation_check = "crl".to_string();
        cfg.crl_allow_hosts = vec!["127.0.0.1".to_string()];
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let error = verify_identity_header_with_cert_chain(
            &cfg,
            &header,
            &chain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("revoked")
            ),
            "unexpected error: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn rejects_expired_crl_unlisted_host_and_missing_cdp(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (listener, port) = bind_http_listener()?;
        let leaf_url = format!("http://127.0.0.1:{port}/expired.crl");
        let ca_url = format!("http://127.0.0.1:{port}/expired-ca.crl");
        let chain = generate_featured_chain(
            CHAIN_ORIGID,
            None,
            Some(&leaf_url),
            Some(&ca_url),
            &[0x22, 0x03],
        )?;
        let leaf_crl = build_test_crl(&chain, TestCrlIssuer::Intermediate, false, 2025, 2026)?;
        let ca_crl = build_test_crl(&chain, TestCrlIssuer::Root, false, 2027, 2028)?;
        serve_http_routes(
            listener,
            vec![("/expired.crl", leaf_crl), ("/expired-ca.crl", ca_crl)],
        );
        let key_path = write_tmp_file("leaf-expired-crl", &chain.leaf_key.serialize_pem())?;
        let mut cfg = featured_config(&chain, &key_path)?;
        cfg.revocation_check = "crl".to_string();
        cfg.crl_allow_hosts = vec!["127.0.0.1".to_string()];
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let error = verify_identity_header_with_cert_chain(
            &cfg,
            &header,
            &chain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("expired")
            ),
            "unexpected error: {error:?}"
        );

        let mut host_cfg = cfg.clone();
        host_cfg.crl_allow_hosts = vec!["certs.example.test".to_string()];
        let error = verify_identity_header_with_cert_chain(
            &host_cfg,
            &header,
            &chain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("crl_allow_hosts")
            ),
            "unexpected error: {error:?}"
        );

        let plain = generate_featured_chain(CHAIN_ORIGID, None, None, None, &[0x22, 0x04])?;
        let plain_key = write_tmp_file("leaf-no-cdp", &plain.leaf_key.serialize_pem())?;
        let mut plain_cfg = featured_config(&plain, &plain_key)?;
        plain_cfg.revocation_check = "crl".to_string();
        plain_cfg.crl_allow_hosts = vec!["127.0.0.1".to_string()];
        let header = create_identity_header(&plain_cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        let error = verify_identity_header_with_cert_chain(
            &plain_cfg,
            &header,
            &plain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("no CRL distribution point")
            ),
            "unexpected error: {error:?}"
        );
        Ok(())
    }

    #[test]
    fn validates_revocation_configuration() -> Result<(), Box<dyn std::error::Error>> {
        let chain = generate_featured_chain(CHAIN_ORIGID, None, None, None, &[0x23, 0x01])?;
        let key_path = write_tmp_file("leaf-cfg", &chain.leaf_key.serialize_pem())?;
        let base = featured_config(&chain, &key_path)?;

        let mut bad_mode = base.clone();
        bad_mode.revocation_check = "bogus".to_string();
        let error = bad_mode.validate().err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("revocation_check")
            ),
            "unexpected error: {error:?}"
        );

        let mut missing_hosts = base.clone();
        missing_hosts.revocation_check = "crl".to_string();
        let error = missing_hosts.validate().err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("crl_allow_hosts")
            ),
            "unexpected error: {error:?}"
        );

        let mut missing_anchors = base.clone();
        missing_anchors.revocation_check = "crl".to_string();
        missing_anchors.crl_allow_hosts = vec!["127.0.0.1".to_string()];
        missing_anchors.trust_anchors = None;
        let error = missing_anchors.validate().err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("trust_anchors")
            ),
            "unexpected error: {error:?}"
        );

        let mut zero_timeout = base.clone();
        zero_timeout.revocation_check = "crl".to_string();
        zero_timeout.crl_allow_hosts = vec!["127.0.0.1".to_string()];
        zero_timeout.crl_timeout_secs = 0;
        assert!(zero_timeout.validate().is_err());

        let mut ocsp_missing_hosts = base.clone();
        ocsp_missing_hosts.revocation_check = "ocsp".to_string();
        let error = ocsp_missing_hosts.validate().err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("ocsp_allow_hosts")
            ),
            "unexpected error: {error:?}"
        );

        let mut ocsp_missing_anchors = base.clone();
        ocsp_missing_anchors.revocation_check = "ocsp".to_string();
        ocsp_missing_anchors.ocsp_allow_hosts = vec!["127.0.0.1".to_string()];
        ocsp_missing_anchors.trust_anchors = None;
        let error = ocsp_missing_anchors.validate().err();
        assert!(
            matches!(
                error.as_deref(),
                Some(message) if message.contains("trust_anchors")
            ),
            "unexpected error: {error:?}"
        );

        let mut ocsp_zero_timeout = base;
        ocsp_zero_timeout.revocation_check = "ocsp".to_string();
        ocsp_zero_timeout.ocsp_allow_hosts = vec!["127.0.0.1".to_string()];
        ocsp_zero_timeout.ocsp_timeout_secs = 0;
        assert!(ocsp_zero_timeout.validate().is_err());
        Ok(())
    }

    fn aia_ocsp_extension(url: &str) -> rcgen::CustomExtension {
        let access_description = der_tlv(
            0x30,
            &[
                der_tlv(0x06, &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01]),
                der_tlv(0x86, url.as_bytes()),
            ]
            .concat(),
        );
        rcgen::CustomExtension::from_oid_content(
            &[1, 3, 6, 1, 5, 5, 7, 1, 1],
            der_tlv(0x30, &access_description),
        )
    }

    fn der_generalized_time(timestamp: i64) -> Result<Vec<u8>, String> {
        let datetime = chrono::DateTime::from_timestamp(timestamp, 0)
            .ok_or_else(|| format!("invalid GeneralizedTime timestamp {timestamp}"))?;
        let text = datetime.format("%Y%m%d%H%M%SZ").to_string();
        Ok(der_tlv(0x18, text.as_bytes()))
    }

    struct TestOcspOptions<'a> {
        cert_der: &'a [u8],
        issuer_der: &'a [u8],
        signer_key: &'a rcgen::KeyPair,
        signer_cert_der: Option<&'a [u8]>,
        responder_id_by_key: bool,
        status_tag: u8,
        produced_at: i64,
        this_update: i64,
        next_update: Option<i64>,
    }

    fn build_test_ocsp_response(
        options: TestOcspOptions<'_>,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
        use x509_parser::prelude::*;
        let to_error = std::io::Error::other;
        let (_, cert) = X509Certificate::from_der(options.cert_der)
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        let (_, issuer) = X509Certificate::from_der(options.issuer_der)
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        let cert_id = build_ocsp_cert_id(&cert, &issuer).map_err(to_error)?;
        let mut single_body = cert_id;
        single_body.extend_from_slice(&der_tlv(options.status_tag, &[]));
        single_body.extend_from_slice(&der_generalized_time(options.this_update).map_err(to_error)?);
        if let Some(next_update) = options.next_update {
            single_body.extend_from_slice(
                &der_tlv(
                    0xA0,
                    &der_generalized_time(next_update).map_err(to_error)?,
                ),
            );
        }
        let responses = der_tlv(0x30, &der_tlv(0x30, &single_body));

        let signer_der = options.signer_cert_der.unwrap_or(options.issuer_der);
        let (_, signer) = X509Certificate::from_der(signer_der)
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        let responder_id = if options.responder_id_by_key {
            use sha1::Sha1;
            use sha2::Digest as _;
            let digest = Sha1::digest(&signer.public_key().subject_public_key.data);
            der_tlv(0xA2, &der_tlv(0x04, &digest))
        } else {
            der_tlv(0xA1, signer.subject().as_raw())
        };
        let mut tbs_body = responder_id;
        tbs_body.extend_from_slice(&der_generalized_time(options.produced_at).map_err(to_error)?);
        tbs_body.extend_from_slice(&responses);
        let tbs = der_tlv(0x30, &tbs_body);

        let pkcs8 = super::pem_to_der(&options.signer_key.serialize_pem()).map_err(to_error)?;
        let key = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_ASN1_SIGNING,
            &pkcs8,
            &SystemRandom::new(),
        )
        .map_err(|err| std::io::Error::other(err.to_string()))?;
        let signature = key
            .sign(&SystemRandom::new(), &tbs)
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        let mut signature_bits = vec![0u8];
        signature_bits.extend_from_slice(signature.as_ref());
        let signature_algorithm = der_tlv(
            0x30,
            &der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]),
        );
        let mut basic_body = tbs;
        basic_body.extend_from_slice(&signature_algorithm);
        basic_body.extend_from_slice(&der_tlv(0x03, &signature_bits));
        if let Some(signer_cert_der) = options.signer_cert_der {
            basic_body.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x30, signer_cert_der)));
        }
        let basic = der_tlv(0x30, &basic_body);
        let response_bytes = der_tlv(
            0x30,
            &[
                der_tlv(0x06, OCSP_BASIC_RESPONSE_OID_CONTENT),
                der_tlv(0x04, &basic),
            ]
            .concat(),
        );
        Ok(der_tlv(
            0x30,
            &[der_tlv(0x0A, &[0x00]), der_tlv(0xA0, &response_bytes)].concat(),
        ))
    }

    fn make_ocsp_responder_cert(
        chain: &FeaturedChain,
        with_eku: bool,
    ) -> Result<(rcgen::KeyPair, Vec<u8>), Box<dyn std::error::Error>> {
        use rcgen::{
            CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
            KeyUsagePurpose, SerialNumber, PKCS_ECDSA_P256_SHA256,
        };
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(DnType::CommonName, "RustPBX Test OCSP Responder");
        params.is_ca = IsCa::NoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        if with_eku {
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::OcspSigning];
        }
        params.not_before = rcgen::date_time_ymd(2026, 1, 1);
        params.not_after = rcgen::date_time_ymd(2030, 1, 1);
        params.serial_number = Some(SerialNumber::from_slice(&[0x30, 0x01]));
        let issuer = Issuer::from_params(&chain.intermediate_params, &chain.intermediate_key);
        let cert = params.signed_by(&key, &issuer)?;
        Ok((key, cert.der().to_vec()))
    }

    fn good_ocsp_responses(
        chain: &FeaturedChain,
        status_tag: u8,
        produced_at: i64,
        this_update: i64,
        next_update: Option<i64>,
    ) -> Result<(Option<Vec<u8>>, Option<Vec<u8>>), Box<dyn std::error::Error>> {
        let ders = parse_cert_bundle(&chain.chain_pem).map_err(std::io::Error::other)?;
        let root_ders = parse_cert_bundle(&chain.root_pem).map_err(std::io::Error::other)?;
        let leaf_response = build_test_ocsp_response(TestOcspOptions {
            cert_der: &ders[0],
            issuer_der: &ders[1],
            signer_key: &chain.intermediate_key,
            signer_cert_der: None,
            responder_id_by_key: false,
            status_tag,
            produced_at,
            this_update,
            next_update,
        })?;
        let ca_response = build_test_ocsp_response(TestOcspOptions {
            cert_der: &ders[1],
            issuer_der: &root_ders[0],
            signer_key: &chain.root_key,
            signer_cert_der: None,
            responder_id_by_key: false,
            status_tag: 0x80,
            produced_at,
            this_update,
            next_update,
        })?;
        Ok((Some(leaf_response), Some(ca_response)))
    }

    fn run_ocsp_case(
        serial: &[u8],
        leaf_aia: bool,
        intermediate_aia: bool,
        build_responses: impl FnOnce(
            &FeaturedChain,
        ) -> Result<(Option<Vec<u8>>, Option<Vec<u8>>), Box<dyn std::error::Error>>,
        configure: impl FnOnce(&mut StirShakenConfig),
    ) -> Result<Result<(), String>, Box<dyn std::error::Error>> {
        let (listener, port) = bind_http_listener()?;
        let leaf_url = format!("http://127.0.0.1:{port}/ocsp-leaf");
        let ca_url = format!("http://127.0.0.1:{port}/ocsp-ca");
        let chain = generate_featured_chain_with_extensions(
            CHAIN_ORIGID,
            None,
            None,
            None,
            serial,
            leaf_aia.then(|| aia_ocsp_extension(&leaf_url)),
            intermediate_aia.then(|| aia_ocsp_extension(&ca_url)),
        )?;
        let (leaf_response, ca_response) = build_responses(&chain)?;
        let mut routes = Vec::new();
        if let Some(body) = leaf_response {
            routes.push(("/ocsp-leaf", body));
        }
        if let Some(body) = ca_response {
            routes.push(("/ocsp-ca", body));
        }
        serve_http_routes(listener, routes);
        let key_path = write_tmp_file("leaf-ocsp-case", &chain.leaf_key.serialize_pem())?;
        let mut cfg = featured_config(&chain, &key_path)?;
        cfg.revocation_check = "ocsp".to_string();
        cfg.ocsp_allow_hosts = vec!["127.0.0.1".to_string()];
        cfg.ocsp_timeout_secs = 2;
        configure(&mut cfg);
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        Ok(verify_identity_header_with_cert_chain(
            &cfg,
            &header,
            &chain.chain_pem,
            Some(CHAIN_DEST),
            CHAIN_NOW,
        )
        .map(|_| ()))
    }

    #[test]
    fn verifies_certificate_chain_with_ocsp_revocation_check(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let result = run_ocsp_case(
            &[0x24, 0x01],
            true,
            true,
            |chain| {
                good_ocsp_responses(
                    chain,
                    0x80,
                    CHAIN_NOW - 30,
                    CHAIN_NOW - 3600,
                    Some(CHAIN_NOW + 3600),
                )
            },
            |cfg| assert!(cfg.validate().is_ok()),
        )?;
        assert_eq!(result, Ok(()));
        Ok(())
    }

    #[test]
    fn accepts_delegated_ocsp_responder_certificate() -> Result<(), Box<dyn std::error::Error>> {
        let result = run_ocsp_case(
            &[0x24, 0x02],
            true,
            true,
            |chain| {
                let ders = parse_cert_bundle(&chain.chain_pem).map_err(std::io::Error::other)?;
                let root_ders = parse_cert_bundle(&chain.root_pem).map_err(std::io::Error::other)?;
                let (responder_key, responder_der) = make_ocsp_responder_cert(chain, true)?;
                let leaf_response = build_test_ocsp_response(TestOcspOptions {
                    cert_der: &ders[0],
                    issuer_der: &ders[1],
                    signer_key: &responder_key,
                    signer_cert_der: Some(&responder_der),
                    responder_id_by_key: true,
                    status_tag: 0x80,
                    produced_at: CHAIN_NOW - 30,
                    this_update: CHAIN_NOW - 3600,
                    next_update: Some(CHAIN_NOW + 3600),
                })?;
                let ca_response = build_test_ocsp_response(TestOcspOptions {
                    cert_der: &ders[1],
                    issuer_der: &root_ders[0],
                    signer_key: &chain.root_key,
                    signer_cert_der: None,
                    responder_id_by_key: false,
                    status_tag: 0x80,
                    produced_at: CHAIN_NOW - 30,
                    this_update: CHAIN_NOW - 3600,
                    next_update: Some(CHAIN_NOW + 3600),
                })?;
                Ok((Some(leaf_response), Some(ca_response)))
            },
            |_| {},
        )?;
        assert_eq!(result, Ok(()));

        // A delegated responder certificate without the OCSPSigning EKU must
        // be rejected.
        let rejected = run_ocsp_case(
            &[0x24, 0x03],
            true,
            true,
            |chain| {
                let ders = parse_cert_bundle(&chain.chain_pem).map_err(std::io::Error::other)?;
                let root_ders = parse_cert_bundle(&chain.root_pem).map_err(std::io::Error::other)?;
                let (responder_key, responder_der) = make_ocsp_responder_cert(chain, false)?;
                let leaf_response = build_test_ocsp_response(TestOcspOptions {
                    cert_der: &ders[0],
                    issuer_der: &ders[1],
                    signer_key: &responder_key,
                    signer_cert_der: Some(&responder_der),
                    responder_id_by_key: false,
                    status_tag: 0x80,
                    produced_at: CHAIN_NOW - 30,
                    this_update: CHAIN_NOW - 3600,
                    next_update: Some(CHAIN_NOW + 3600),
                })?;
                let ca_response = build_test_ocsp_response(TestOcspOptions {
                    cert_der: &ders[1],
                    issuer_der: &root_ders[0],
                    signer_key: &chain.root_key,
                    signer_cert_der: None,
                    responder_id_by_key: false,
                    status_tag: 0x80,
                    produced_at: CHAIN_NOW - 30,
                    this_update: CHAIN_NOW - 3600,
                    next_update: Some(CHAIN_NOW + 3600),
                })?;
                Ok((Some(leaf_response), Some(ca_response)))
            },
            |_| {},
        )?;
        let error = ocsp_error(rejected)?;
        assert!(error.contains("OCSPSigning"), "{error}");
        Ok(())
    }

    fn ocsp_error(
        result: Result<(), String>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        match result {
            Ok(()) => Err(std::io::Error::other("expected OCSP verification to fail").into()),
            Err(error) => Ok(error),
        }
    }

    #[test]
    fn rejects_revoked_unknown_and_stale_ocsp_responses(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let revoked = run_ocsp_case(
            &[0x24, 0x04],
            true,
            true,
            |chain| {
                good_ocsp_responses(
                    chain,
                    0xA1,
                    CHAIN_NOW - 30,
                    CHAIN_NOW - 3600,
                    Some(CHAIN_NOW + 3600),
                )
            },
            |_| {},
        )?;
        let error = ocsp_error(revoked)?;
        assert!(error.contains("revoked"), "{error}");

        let unknown = run_ocsp_case(
            &[0x24, 0x05],
            true,
            true,
            |chain| {
                good_ocsp_responses(
                    chain,
                    0xA2,
                    CHAIN_NOW - 30,
                    CHAIN_NOW - 3600,
                    Some(CHAIN_NOW + 3600),
                )
            },
            |_| {},
        )?;
        let error = ocsp_error(unknown)?;
        assert!(error.contains("unknown"), "{error}");

        let expired = run_ocsp_case(
            &[0x24, 0x06],
            true,
            true,
            |chain| {
                good_ocsp_responses(
                    chain,
                    0x80,
                    CHAIN_NOW - 30,
                    CHAIN_NOW - 7200,
                    Some(CHAIN_NOW - 1),
                )
            },
            |_| {},
        )?;
        let error = ocsp_error(expired)?;
        assert!(error.contains("expired"), "{error}");

        let no_next_update = run_ocsp_case(
            &[0x24, 0x07],
            true,
            true,
            |chain| {
                good_ocsp_responses(chain, 0x80, CHAIN_NOW - 30, CHAIN_NOW - 3600, None)
            },
            |_| {},
        )?;
        let error = ocsp_error(no_next_update)?;
        assert!(error.contains("nextUpdate"), "{error}");

        let future = run_ocsp_case(
            &[0x24, 0x08],
            true,
            true,
            |chain| {
                good_ocsp_responses(
                    chain,
                    0x80,
                    CHAIN_NOW + 3600,
                    CHAIN_NOW - 3600,
                    Some(CHAIN_NOW + 3600),
                )
            },
            |_| {},
        )?;
        let error = ocsp_error(future)?;
        assert!(error.contains("future"), "{error}");
        Ok(())
    }

    #[test]
    fn rejects_malformed_unlisted_and_missing_ocsp(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let unlisted_host = run_ocsp_case(
            &[0x24, 0x09],
            true,
            true,
            |chain| {
                good_ocsp_responses(
                    chain,
                    0x80,
                    CHAIN_NOW - 30,
                    CHAIN_NOW - 3600,
                    Some(CHAIN_NOW + 3600),
                )
            },
            |cfg| cfg.ocsp_allow_hosts = vec!["certs.example.test".to_string()],
        )?;
        let error = ocsp_error(unlisted_host)?;
        assert!(error.contains("ocsp_allow_hosts"), "{error}");

        let missing_aia = run_ocsp_case(
            &[0x24, 0x0a],
            false,
            true,
            |chain| {
                good_ocsp_responses(
                    chain,
                    0x80,
                    CHAIN_NOW - 30,
                    CHAIN_NOW - 3600,
                    Some(CHAIN_NOW + 3600),
                )
            },
            |_| {},
        )?;
        let error = ocsp_error(missing_aia)?;
        assert!(error.contains("no OCSP responder"), "{error}");

        let tampered = run_ocsp_case(
            &[0x24, 0x0b],
            true,
            true,
            |chain| {
                let (leaf_response, ca_response) = good_ocsp_responses(
                    chain,
                    0x80,
                    CHAIN_NOW - 30,
                    CHAIN_NOW - 3600,
                    Some(CHAIN_NOW + 3600),
                )?;
                let mut leaf_response = leaf_response
                    .ok_or_else(|| std::io::Error::other("missing leaf response"))?;
                if let Some(last) = leaf_response.last_mut() {
                    *last ^= 0xff;
                } else {
                    return Err(std::io::Error::other("empty leaf response").into());
                }
                Ok((Some(leaf_response), ca_response))
            },
            |_| {},
        )?;
        let error = ocsp_error(tampered)?;
        assert!(error.contains("OCSP"), "{error}");

        let no_entry = run_ocsp_case(
            &[0x24, 0x0c],
            true,
            true,
            |chain| {
                let ders = parse_cert_bundle(&chain.chain_pem).map_err(std::io::Error::other)?;
                let root_ders = parse_cert_bundle(&chain.root_pem).map_err(std::io::Error::other)?;
                // Response for the intermediate serial instead of the leaf.
                let leaf_response = build_test_ocsp_response(TestOcspOptions {
                    cert_der: &ders[1],
                    issuer_der: &ders[1],
                    signer_key: &chain.intermediate_key,
                    signer_cert_der: None,
                    responder_id_by_key: false,
                    status_tag: 0x80,
                    produced_at: CHAIN_NOW - 30,
                    this_update: CHAIN_NOW - 3600,
                    next_update: Some(CHAIN_NOW + 3600),
                })?;
                let ca_response = build_test_ocsp_response(TestOcspOptions {
                    cert_der: &ders[1],
                    issuer_der: &root_ders[0],
                    signer_key: &chain.root_key,
                    signer_cert_der: None,
                    responder_id_by_key: false,
                    status_tag: 0x80,
                    produced_at: CHAIN_NOW - 30,
                    this_update: CHAIN_NOW - 3600,
                    next_update: Some(CHAIN_NOW + 3600),
                })?;
                Ok((Some(leaf_response), Some(ca_response)))
            },
            |_| {},
        )?;
        let error = ocsp_error(no_entry)?;
        assert!(error.contains("no entry"), "{error}");
        Ok(())
    }

    #[test]
    fn parsers_do_not_panic_on_truncated_or_mutated_inputs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let chain = generate_featured_chain(CHAIN_ORIGID, None, None, None, &[0x25, 0x01])?;
        let ders = parse_cert_bundle(&chain.chain_pem).map_err(std::io::Error::other)?;
        let response = build_test_ocsp_response(TestOcspOptions {
            cert_der: &ders[0],
            issuer_der: &ders[1],
            signer_key: &chain.intermediate_key,
            signer_cert_der: None,
            responder_id_by_key: false,
            status_tag: 0x80,
            produced_at: CHAIN_NOW - 30,
            this_update: CHAIN_NOW - 3600,
            next_update: Some(CHAIN_NOW + 3600),
        })?;
        for length in 0..response.len() {
            let _ = parse_ocsp_response(&response[..length]);
        }
        for index in 0..response.len() {
            for mask in [0x01u8, 0x80, 0xff] {
                let mut mutated = response.clone();
                if let Some(byte) = mutated.get_mut(index) {
                    *byte ^= mask;
                }
                let _ = parse_ocsp_response(&mutated);
            }
        }

        let tnauthlist = der_tlv(
            0x30,
            &[
                tn_entry_one("12125550100"),
                tn_entry_range("12125550200", 100),
                tn_entry_spc(CHAIN_ORIGID),
            ]
            .concat(),
        );
        for length in 0..tnauthlist.len() {
            let _ = parse_tnauthlist(&tnauthlist[..length]);
        }
        for index in 0..tnauthlist.len() {
            for mask in [0x01u8, 0x80, 0xff] {
                let mut mutated = tnauthlist.clone();
                if let Some(byte) = mutated.get_mut(index) {
                    *byte ^= mask;
                }
                let _ = parse_tnauthlist(&mutated);
            }
        }

        let (cfg, _) = test_key_fixture();
        let header = create_identity_header(&cfg, CHAIN_SRC, CHAIN_DEST, CHAIN_NOW)
            .map_err(std::io::Error::other)?;
        for length in 0..header.len() {
            let _ = parse_passport_token(&header[..length]);
        }
        for index in 0..header.len() {
            let mut mutated = header.clone().into_bytes();
            if let Some(byte) = mutated.get_mut(index) {
                *byte ^= 0x01;
            }
            if let Ok(text) = std::str::from_utf8(&mutated) {
                let _ = parse_passport_token(text);
            }
        }
        Ok(())
    }
}
