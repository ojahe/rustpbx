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
        }
    }
}

impl StirShakenConfig {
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

/// Verify `chain_source` (PEM bundle: leaf first, then intermediates) up to
/// one of `anchors_der`, checking validity windows, CA/key-usage constraints
/// and that the leaf certificate is bound to the PASSporT `origid`. Returns
/// the leaf P-256 public key as an uncompressed point.
fn verify_cert_chain_for_origid(
    anchors_der: &[Vec<u8>],
    chain_source: &str,
    origid: &str,
    now_secs: i64,
) -> Result<Vec<u8>, String> {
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

    let mut current = leaf;
    let mut used = vec![false; chain.len()];
    used[0] = true;
    for _ in 0..8 {
        let mut anchor_error: Option<String> = None;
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
                    return Ok(point);
                }
                Err(err) => {
                    anchor_error = Some(format!(
                        "signature verification against trust anchor failed: {err}"
                    ));
                }
            }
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
            }
            None => {
                return Err(anchor_error.unwrap_or_else(|| {
                    "certificate chain does not terminate at a configured trust anchor".to_string()
                }));
            }
        }
    }
    Err("certificate chain is too long".to_string())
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
    let url = url.to_string();
    let timeout = Duration::from_secs(timeout_secs.max(1));
    // reqwest::blocking spins its own Tokio runtime, so it must run on a
    // dedicated OS thread instead of a Tokio worker thread.
    let join = std::thread::Builder::new()
        .name("stir-x5u".to_string())
        .spawn(move || -> Result<Vec<u8>, String> {
            use std::io::Read as _;
            let client = reqwest::blocking::Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|err| format!("x5u client init failed: {err}"))?;
            let response = client
                .get(&url)
                .header(
                    reqwest::header::ACCEPT,
                    "application/pem-certificate-chain, application/x-pem-file, */*",
                )
                .send()
                .map_err(|err| format!("x5u fetch '{url}' failed: {err}"))?;
            let status = response.status();
            if !status.is_success() {
                return Err(format!(
                    "x5u fetch '{url}' returned HTTP {}",
                    status.as_u16()
                ));
            }
            if let Some(length) = response.content_length() {
                if length > max_bytes as u64 {
                    return Err(format!(
                        "x5u response from '{url}' exceeds {max_bytes} bytes"
                    ));
                }
            }
            let mut body = Vec::new();
            response
                .take(max_bytes as u64 + 1)
                .read_to_end(&mut body)
                .map_err(|err| format!("x5u fetch '{url}' read failed: {err}"))?;
            if body.len() > max_bytes {
                return Err(format!(
                    "x5u response from '{url}' exceeds {max_bytes} bytes"
                ));
            }
            Ok(body)
        })
        .map_err(|err| format!("failed to spawn x5u fetch worker: {err}"))?;
    join.join()
        .map_err(|_| "x5u fetch worker panicked".to_string())?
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
    let public_key =
        verify_cert_chain_for_origid(&anchors, chain_pem, &parsed.claims.origid, now_secs)?;
    finish_passport_verification(cfg, parsed, public_key, expected_dest, now_secs)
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
    let public_key = if let Some(key_material) = cfg
        .verify_keys
        .get(&parsed.claims.origid)
        .or_else(|| cfg.verify_keys.get("*"))
    {
        parse_public_key(key_material).map_err(|err| {
            format!(
                "invalid verify key for origid '{}': {err}",
                parsed.claims.origid
            )
        })?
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
        verify_cert_chain_for_origid(&anchors, chain_pem, &parsed.claims.origid, now_secs)?
    };
    finish_passport_verification(cfg, parsed, public_key, expected_dest, now_secs)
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
    use super::*;
    use ring::signature::KeyPair;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn now_secs() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }

    fn test_key_fixture() -> (StirShakenConfig, Vec<u8>) {
        let rng = SystemRandom::new();
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let keypair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            pkcs8.as_ref(),
            &rng,
        )
        .unwrap();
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
        std::fs::write(&path, pem).unwrap();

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
            create_identity_header(&cfg, "+12125550100", "+12125550101", now).unwrap();
        assert!(header.contains(";info=<https://certs.example.test/stir.pem>;alg=ES256;ppt=shaken"));

        let verified =
            verify_identity_header(&cfg, &header, Some("+12125550101"), now).unwrap();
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
        let header = create_identity_header(&cfg, "+12125550100", "+12125550101", now).unwrap();
        let token = header.split(';').next().unwrap().to_string();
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
            create_identity_header(&cfg, "+12125550100", "+12125550101", now - 120).unwrap();
        let err = verify_identity_header(&cfg, &old, None, now).unwrap_err();
        assert!(err.contains("expired"), "{err}");

        let future =
            create_identity_header(&cfg, "+12125550100", "+12125550101", now + 120).unwrap();
        let err = verify_identity_header(&cfg, &future, None, now).unwrap_err();
        assert!(err.contains("in the future"), "{err}");
    }

    #[test]
    fn rejects_destination_mismatch() {
        let (cfg, _) = test_key_fixture();
        let now = now_secs();
        let header = create_identity_header(&cfg, "+12125550100", "+12125550101", now).unwrap();
        let err = verify_identity_header(&cfg, &header, Some("+12125559999"), now).unwrap_err();
        assert!(err.contains("destination"), "{err}");
    }

    #[test]
    fn rejects_unknown_origid_and_malformed_token() {
        let (mut cfg, _) = test_key_fixture();
        let now = now_secs();
        let header = create_identity_header(&cfg, "+12125550100", "+12125550101", now).unwrap();
        cfg.verify_keys.clear();
        let err = verify_identity_header(&cfg, &header, None, now).unwrap_err();
        assert!(err.contains("no verify key configured"), "{err}");
        assert!(verify_identity_header(&cfg, "not-a-jwt", None, now).is_err());
    }

    #[test]
    fn accepts_spki_pem_and_der_verify_keys() {
        let (mut cfg, public_key) = test_key_fixture();
        let now = now_secs();
        let header = create_identity_header(&cfg, "+12125550100", "+12125550101", now).unwrap();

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
}
