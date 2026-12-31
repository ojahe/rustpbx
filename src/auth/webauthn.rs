//! Minimal WebAuthn / passkey verification (registration + authentication).
//!
//! Supports ES256 (P-256, the platform default) and RS256 credential public
//! keys, `none` attestation (the common case for synced platform passkeys)
//! and requires the User Present flag. Origin, challenge, rpIdHash, signature
//! and signature counter are all validated here; HTTP/state handling lives in
//! `src/console/handlers/passkey.rs`.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
use ring::signature::{
    ECDSA_P256_SHA256_ASN1, RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents, UnparsedPublicKey,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const CHALLENGE_TTL_SECS: u64 = 600;

fn b64url_decode(input: &str) -> Result<Vec<u8>, String> {
    let trimmed = input.trim();
    URL_SAFE_NO_PAD
        .decode(trimmed)
        .or_else(|_| URL_SAFE.decode(trimmed))
        .map_err(|_| "invalid base64url".to_string())
}

fn b64url_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn new_challenge() -> String {
    let mut buf = [0u8; 32];
    rand::fill(&mut buf);
    b64url_encode(&buf)
}

/// Build the `PublicKeyCredentialCreationOptions` JSON for `navigator.credentials.create`.
pub fn registration_options_json(
    challenge: &str,
    rp_id: &str,
    rp_name: &str,
    user_handle: &str,
    username: &str,
    display_name: &str,
    exclude_credential_ids: &[String],
) -> Value {
    let exclude: Vec<Value> = exclude_credential_ids
        .iter()
        .map(|id| json!({"type": "public-key", "id": id}))
        .collect();
    json!({
        "challenge": challenge,
        "rp": {"name": rp_name, "id": rp_id},
        "user": {
            "id": b64url_encode(user_handle.as_bytes()),
            "name": username,
            "displayName": display_name,
        },
        "pubKeyCredParams": [
            {"type": "public-key", "alg": -7},
            {"type": "public-key", "alg": -257},
        ],
        "timeout": CHALLENGE_TTL_SECS * 1000,
        "attestation": "none",
        "authenticatorSelection": {
            "residentKey": "preferred",
            "userVerification": "preferred",
        },
        "excludeCredentials": exclude,
    })
}

/// Build the `PublicKeyCredentialRequestOptions` JSON for `navigator.credentials.get`.
pub fn authentication_options_json(
    challenge: &str,
    rp_id: &str,
    allow_credential_ids: &[String],
) -> Value {
    let allow: Vec<Value> = allow_credential_ids
        .iter()
        .map(|id| json!({"type": "public-key", "id": id}))
        .collect();
    json!({
        "challenge": challenge,
        "rpId": rp_id,
        "timeout": CHALLENGE_TTL_SECS * 1000,
        "userVerification": "preferred",
        "allowCredentials": allow,
    })
}

// ---------------------------------------------------------------------------
// CBOR (RFC 8949) decoder — just enough for COSE keys and attestation objects
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Cbor {
    Unsigned(u64),
    Negative(i64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    Bool(bool),
    Null,
    Float(f64),
    Tag(u64, Box<Cbor>),
}

fn read_len(bytes: &[u8], pos: usize, ai: u8) -> Result<(u64, usize), String> {
    match ai {
        0..=23 => Ok((ai as u64, pos)),
        24 => {
            let v = *bytes.get(pos).ok_or("cbor: truncated u8")?;
            Ok((v as u64, pos + 1))
        }
        25 => {
            let slice = bytes.get(pos..pos + 2).ok_or("cbor: truncated u16")?;
            Ok((u16::from_be_bytes([slice[0], slice[1]]) as u64, pos + 2))
        }
        26 => {
            let slice = bytes.get(pos..pos + 4).ok_or("cbor: truncated u32")?;
            Ok((u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as u64, pos + 4))
        }
        27 => {
            let slice = bytes.get(pos..pos + 8).ok_or("cbor: truncated u64")?;
            let mut arr = [0u8; 8];
            arr.copy_from_slice(slice);
            Ok((u64::from_be_bytes(arr), pos + 8))
        }
        _ => Err("cbor: unsupported additional information".to_string()),
    }
}

fn decode_item(bytes: &[u8], pos: usize) -> Result<(Cbor, usize), String> {
    let head = *bytes.get(pos).ok_or("cbor: unexpected end")?;
    let major = head >> 5;
    let ai = head & 0x1f;
    let value_start = pos + 1;
    match major {
        0 => {
            let (val, next) = read_len(bytes, value_start, ai)?;
            Ok((Cbor::Unsigned(val), next))
        }
        1 => {
            let (val, next) = read_len(bytes, value_start, ai)?;
            // -1 - val
            let neg = -1i64 - i64::try_from(val).map_err(|_| "cbor: negative overflow")?;
            Ok((Cbor::Negative(neg), next))
        }
        2 => {
            let (len, next) = read_len(bytes, value_start, ai)?;
            let len = usize::try_from(len).map_err(|_| "cbor: length overflow")?;
            let data = bytes
                .get(next..next + len)
                .ok_or("cbor: truncated byte string")?;
            Ok((Cbor::Bytes(data.to_vec()), next + len))
        }
        3 => {
            let (len, next) = read_len(bytes, value_start, ai)?;
            let len = usize::try_from(len).map_err(|_| "cbor: length overflow")?;
            let data = bytes
                .get(next..next + len)
                .ok_or("cbor: truncated text string")?;
            let text = String::from_utf8(data.to_vec())
                .map_err(|_| "cbor: text is not valid UTF-8".to_string())?;
            Ok((Cbor::Text(text), next + len))
        }
        4 => {
            let (len, mut next) = read_len(bytes, value_start, ai)?;
            let len = usize::try_from(len).map_err(|_| "cbor: length overflow")?;
            let mut items = Vec::with_capacity(len.min(64));
            for _ in 0..len {
                let (item, consumed) = decode_item(bytes, next)?;
                items.push(item);
                next = consumed;
            }
            Ok((Cbor::Array(items), next))
        }
        5 => {
            let (len, mut next) = read_len(bytes, value_start, ai)?;
            let len = usize::try_from(len).map_err(|_| "cbor: length overflow")?;
            let mut entries = Vec::with_capacity(len.min(64));
            for _ in 0..len {
                let (key, next_key) = decode_item(bytes, next)?;
                let (val, next_val) = decode_item(bytes, next_key)?;
                entries.push((key, val));
                next = next_val;
            }
            Ok((Cbor::Map(entries), next))
        }
        6 => {
            let (tag, next) = read_len(bytes, value_start, ai)?;
            let (inner, end) = decode_item(bytes, next)?;
            Ok((Cbor::Tag(tag, Box::new(inner)), end))
        }
        7 => match ai {
            20 => Ok((Cbor::Bool(false), value_start)),
            21 => Ok((Cbor::Bool(true), value_start)),
            22 => Ok((Cbor::Null, value_start)),
            26 => {
                let slice = bytes
                    .get(value_start..value_start + 4)
                    .ok_or("cbor: truncated f32")?;
                Ok((
                    Cbor::Float(f32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as f64),
                    value_start + 4,
                ))
            }
            27 => {
                let slice = bytes
                    .get(value_start..value_start + 8)
                    .ok_or("cbor: truncated f64")?;
                let mut arr = [0u8; 8];
                arr.copy_from_slice(slice);
                Ok((Cbor::Float(f64::from_be_bytes(arr)), value_start + 8))
            }
            _ => Err("cbor: unsupported simple value".to_string()),
        },
        _ => Err("cbor: invalid major type".to_string()),
    }
}

fn decode_cbor(bytes: &[u8]) -> Result<Cbor, String> {
    let (item, end) = decode_item(bytes, 0)?;
    if end != bytes.len() {
        return Err("cbor: trailing bytes".to_string());
    }
    Ok(item)
}

fn map_get_i64<'a>(entries: &'a [(Cbor, Cbor)], key: i64) -> Option<&'a Cbor> {
    entries.iter().find_map(|(k, v)| match k {
        Cbor::Unsigned(u) if i64::try_from(*u).ok() == Some(key) => Some(v),
        Cbor::Negative(n) if *n == key => Some(v),
        _ => None,
    })
}

fn map_get_str<'a>(entries: &'a [(Cbor, Cbor)], key: &str) -> Option<&'a Cbor> {
    entries
        .iter()
        .find_map(|(k, v)| match k {
            Cbor::Text(t) if t == key => Some(v),
            _ => None,
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CoseKey {
    Es256 { x: Vec<u8>, y: Vec<u8> },
    Rs256 { n: Vec<u8>, e: Vec<u8> },
}

fn parse_cose_key(bytes: &[u8]) -> Result<CoseKey, String> {
    let Cbor::Map(entries) = decode_cbor(bytes)? else {
        return Err("COSE key is not a CBOR map".to_string());
    };
    let kty = match map_get_i64(&entries, 1) {
        Some(Cbor::Unsigned(v)) => *v,
        Some(Cbor::Negative(v)) => *v as u64,
        _ => return Err("COSE key missing kty".to_string()),
    };
    let alg = match map_get_i64(&entries, 3) {
        Some(Cbor::Negative(v)) => *v,
        Some(Cbor::Unsigned(v)) => i64::try_from(*v).unwrap_or(i64::MAX),
        _ => return Err("COSE key missing alg".to_string()),
    };
    match (kty, alg) {
        (2, -7) => {
            let crv = match map_get_i64(&entries, -1) {
                Some(Cbor::Unsigned(v)) => *v as i64,
                Some(Cbor::Negative(v)) => *v,
                _ => return Err("EC2 key missing crv".to_string()),
            };
            if crv != 1 {
                return Err("only P-256 (crv=1) EC2 keys are supported".to_string());
            }
            let x = match map_get_i64(&entries, -2) {
                Some(Cbor::Bytes(b)) if b.len() == 32 => b.clone(),
                _ => return Err("EC2 key missing 32-byte x".to_string()),
            };
            let y = match map_get_i64(&entries, -3) {
                Some(Cbor::Bytes(b)) if b.len() == 32 => b.clone(),
                _ => return Err("EC2 key missing 32-byte y".to_string()),
            };
            Ok(CoseKey::Es256 { x, y })
        }
        (3, -257) => {
            let n = match map_get_i64(&entries, -1) {
                Some(Cbor::Bytes(b)) if !b.is_empty() => b.clone(),
                _ => return Err("RSA key missing n".to_string()),
            };
            let e = match map_get_i64(&entries, -2) {
                Some(Cbor::Bytes(b)) if !b.is_empty() => b.clone(),
                _ => return Err("RSA key missing e".to_string()),
            };
            Ok(CoseKey::Rs256 { n, e })
        }
        _ => Err(format!("unsupported COSE key (kty={kty}, alg={alg})")),
    }
}

fn verify_cose_signature(key: &CoseKey, message: &[u8], signature: &[u8]) -> Result<(), String> {
    match key {
        CoseKey::Es256 { x, y } => {
            let mut point = Vec::with_capacity(65);
            point.push(0x04);
            point.extend_from_slice(x);
            point.extend_from_slice(y);
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &point)
                .verify(message, signature)
                .map_err(|_| "invalid ES256 signature".to_string())
        }
        CoseKey::Rs256 { n, e } => {
            let key = RsaPublicKeyComponents { n, e };
            key.verify(&RSA_PKCS1_2048_8192_SHA256, message, signature)
                .map_err(|_| "invalid RS256 signature".to_string())
        }
    }
}

// ---------------------------------------------------------------------------
// clientDataJSON + authData helpers
// ---------------------------------------------------------------------------

struct ClientData {
    raw: Vec<u8>,
}

fn parse_client_data(
    client_data_json_b64url: &str,
    expected_type: &str,
    expected_challenge: &str,
    expected_origin: &str,
) -> Result<ClientData, String> {
    let raw = b64url_decode(client_data_json_b64url)?;
    let value: Value =
        serde_json::from_slice(&raw).map_err(|_| "invalid clientDataJSON".to_string())?;
    let typ = value.get("type").and_then(Value::as_str).unwrap_or("");
    if typ != expected_type {
        return Err(format!("clientDataJSON type mismatch (expected {expected_type})"));
    }
    let challenge = value.get("challenge").and_then(Value::as_str).unwrap_or("");
    if expected_challenge.is_empty() || challenge != expected_challenge {
        return Err("clientDataJSON challenge mismatch".to_string());
    }
    let origin = value.get("origin").and_then(Value::as_str).unwrap_or("");
    let expected = expected_origin.trim_end_matches('/');
    if expected.is_empty() || origin.trim_end_matches('/') != expected {
        return Err("clientDataJSON origin mismatch".to_string());
    }
    if value.get("crossOrigin").and_then(Value::as_bool) == Some(true) {
        return Err("cross-origin WebAuthn calls are rejected".to_string());
    }
    Ok(ClientData { raw })
}

struct AuthData<'a> {
    flags: u8,
    sign_count: i64,
    attested_credential: Option<(String, Vec<u8>, &'a [u8])>, // aaguid hex, cred id, cose bytes
}

fn parse_auth_data<'a>(auth_data: &'a [u8], rp_id: &str) -> Result<AuthData<'a>, String> {
    if auth_data.len() < 37 {
        return Err("authenticator data too short".to_string());
    }
    let rp_hash = &auth_data[0..32];
    let expected_hash = Sha256::digest(rp_id.as_bytes());
    if rp_hash != expected_hash.as_slice() {
        return Err("rpIdHash mismatch".to_string());
    }
    let flags = auth_data[32];
    if flags & 0x01 == 0 {
        return Err("user presence flag is not set".to_string());
    }
    let sign_count = u32::from_be_bytes([auth_data[33], auth_data[34], auth_data[35], auth_data[36]])
        as i64;
    let mut attested = None;
    if flags & 0x40 != 0 {
        if auth_data.len() < 37 + 16 + 2 {
            return Err("attested credential data truncated".to_string());
        }
        let aaguid_bytes = &auth_data[37..53];
        let aaguid = aaguid_bytes
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let cred_len = u16::from_be_bytes([auth_data[53], auth_data[54]]) as usize;
        let cred_start: usize = 55;
        let cred_end = cred_start
            .checked_add(cred_len)
            .ok_or("credential id length overflow")?;
        let cred_id = auth_data
            .get(cred_start..cred_end)
            .ok_or("credential id truncated")?;
        let (_, cose_end) = decode_item(auth_data, cred_end)
            .map_err(|err| format!("invalid credential public key CBOR: {err}"))?;
        let cose_bytes = auth_data
            .get(cred_end..cose_end)
            .ok_or("credential public key missing")?;
        if cose_bytes.is_empty() {
            return Err("credential public key missing".to_string());
        }
        attested = Some((aaguid, cred_id.to_vec(), cose_bytes));
    }
    Ok(AuthData {
        flags,
        sign_count,
        attested_credential: attested,
    })
}

// ---------------------------------------------------------------------------
// Registration / authentication verification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredCredential {
    pub credential_id: String,
    pub public_key_b64: String,
    pub sign_count: i64,
    pub aaguid: Option<String>,
}

/// Verify a `navigator.credentials.create` response and extract the new
/// credential. Only `none` attestation is accepted (typical for synced
/// platform passkeys); the authenticator's self-reported public key is still
/// certified by the subsequent authentication ceremony.
pub fn verify_registration(
    expected_challenge: &str,
    expected_origin: &str,
    rp_id: &str,
    credential_id_b64url: &str,
    client_data_json_b64url: &str,
    attestation_object_b64url: &str,
) -> Result<RegisteredCredential, String> {
    let credential_id = b64url_decode(credential_id_b64url)?;
    if credential_id.is_empty() || credential_id.len() > 1023 {
        return Err("invalid credential id".to_string());
    }
    parse_client_data(
        client_data_json_b64url,
        "webauthn.create",
        expected_challenge,
        expected_origin,
    )?;
    let attestation_bytes = b64url_decode(attestation_object_b64url)?;
    let Cbor::Map(entries) = decode_cbor(&attestation_bytes)? else {
        return Err("attestation object is not a CBOR map".to_string());
    };
    let fmt = match map_get_str(&entries, "fmt") {
        Some(Cbor::Text(fmt)) => fmt.as_str(),
        _ => return Err("attestation object missing fmt".to_string()),
    };
    if fmt != "none" {
        return Err(format!("unsupported attestation format {fmt:?} (none required)"));
    }
    let auth_data_bytes = match map_get_str(&entries, "authData") {
        Some(Cbor::Bytes(bytes)) => bytes.clone(),
        _ => return Err("attestation object missing authData".to_string()),
    };
    let auth_data = parse_auth_data(&auth_data_bytes, rp_id)?;
    if auth_data.flags & 0x04 == 0 {
        // Registration does not require UV for the `preferred` policy, but
        // the caller may inspect this elsewhere; nothing to enforce here.
    }
    let (aaguid, attested_cred_id, cose_bytes) = auth_data
        .attested_credential
        .ok_or_else(|| "authenticator data has no attested credential".to_string())?;
    if attested_cred_id != credential_id {
        return Err("credential id in authenticator data does not match".to_string());
    }
    parse_cose_key(cose_bytes)?;
    Ok(RegisteredCredential {
        credential_id: b64url_encode(&credential_id),
        public_key_b64: STANDARD.encode(cose_bytes),
        sign_count: auth_data.sign_count,
        aaguid: if aaguid.chars().all(|c| c == '0') {
            None
        } else {
            Some(aaguid)
        },
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticationResult {
    pub new_sign_count: i64,
    pub user_verified: bool,
}

/// Verify a `navigator.credentials.get` response against a stored credential.
pub fn verify_authentication(
    expected_challenge: &str,
    expected_origin: &str,
    rp_id: &str,
    stored_public_key_b64: &str,
    stored_sign_count: i64,
    credential_id_b64url: &str,
    client_data_json_b64url: &str,
    authenticator_data_b64url: &str,
    signature_b64url: &str,
) -> Result<AuthenticationResult, String> {
    if b64url_decode(credential_id_b64url)?.is_empty() {
        return Err("missing credential id".to_string());
    }
    let client_data = parse_client_data(
        client_data_json_b64url,
        "webauthn.get",
        expected_challenge,
        expected_origin,
    )?;
    let auth_data_bytes = b64url_decode(authenticator_data_b64url)?;
    let auth_data = parse_auth_data(&auth_data_bytes, rp_id)?;
    let signature = b64url_decode(signature_b64url)?;
    let public_key_bytes = STANDARD
        .decode(stored_public_key_b64.trim())
        .map_err(|_| "stored public key is invalid base64".to_string())?;
    let key = parse_cose_key(&public_key_bytes)?;
    let client_hash = Sha256::digest(&client_data.raw);
    let mut signed = Vec::with_capacity(auth_data_bytes.len() + 32);
    signed.extend_from_slice(&auth_data_bytes);
    signed.extend_from_slice(client_hash.as_slice());
    verify_cose_signature(&key, &signed, &signature)?;

    if auth_data.sign_count <= stored_sign_count
        && !(auth_data.sign_count == 0 && stored_sign_count == 0)
    {
        return Err("authenticator signature counter did not increase".to_string());
    }
    let new_sign_count = if auth_data.sign_count == 0 {
        stored_sign_count
    } else {
        auth_data.sign_count
    };
    Ok(AuthenticationResult {
        new_sign_count,
        user_verified: auth_data.flags & 0x04 != 0,
    })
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
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    fn b64url(bytes: &[u8]) -> String {
        b64url_encode(bytes)
    }

    fn std_b64(bytes: &[u8]) -> String {
        STANDARD.encode(bytes)
    }

    // Tiny CBOR encoder for test fixtures.
    fn cbor_head(major: u8, len: usize, out: &mut Vec<u8>) {
        if len < 24 {
            out.push((major << 5) | len as u8);
        } else if len <= 0xff {
            out.push((major << 5) | 24);
            out.push(len as u8);
        } else if len <= 0xffff {
            out.push((major << 5) | 25);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            out.push((major << 5) | 26);
            out.extend_from_slice(&(len as u32).to_be_bytes());
        }
    }

    fn cbor_uint(v: u64, out: &mut Vec<u8>) {
        cbor_head(0, v as usize, out);
    }

    fn cbor_neg(v: i64, out: &mut Vec<u8>) {
        cbor_head(1, (-1 - v) as usize, out);
    }

    fn cbor_bytes(b: &[u8], out: &mut Vec<u8>) {
        cbor_head(2, b.len(), out);
        out.extend_from_slice(b);
    }

    fn cbor_text(s: &str, out: &mut Vec<u8>) {
        cbor_head(3, s.len(), out);
        out.extend_from_slice(s.as_bytes());
    }

    fn cbor_map(entries: &[(Vec<u8>, Vec<u8>)], out: &mut Vec<u8>) {
        cbor_head(5, entries.len(), out);
        for (k, v) in entries {
            out.extend_from_slice(k);
            out.extend_from_slice(v);
        }
    }

    fn cose_es256(x: &[u8], y: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut k3 = Vec::new();
        cbor_uint(3, &mut k3);
        let mut v3 = Vec::new();
        cbor_neg(-7, &mut v3);
        let mut km1 = Vec::new();
        cbor_neg(-1, &mut km1);
        let mut vm1 = Vec::new();
        cbor_uint(1, &mut vm1);
        let mut km2 = Vec::new();
        cbor_neg(-2, &mut km2);
        let mut vm2 = Vec::new();
        cbor_bytes(x, &mut vm2);
        let mut km3 = Vec::new();
        cbor_neg(-3, &mut km3);
        let mut vm3 = Vec::new();
        cbor_bytes(y, &mut vm3);
        let mut k1 = Vec::new();
        cbor_uint(1, &mut k1);
        let mut v1 = Vec::new();
        cbor_uint(2, &mut v1);
        cbor_map(
            &[(k1, v1), (k3, v3), (km1, vm1), (km2, vm2), (km3, vm3)],
            &mut out,
        );
        out
    }

    fn es256_keypair() -> (EcdsaKeyPair, Vec<u8>) {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).must();
        let keypair = EcdsaKeyPair::from_pkcs8(
            &ECDSA_P256_SHA256_ASN1_SIGNING,
            pkcs8.as_ref(),
            &rng,
        )
        .must();
        let point = keypair.public_key().as_ref().to_vec();
        assert_eq!(point.len(), 65);
        assert_eq!(point[0], 0x04);
        (keypair, point)
    }

    fn client_data(typ: &str, challenge: &str, origin: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "type": typ,
            "challenge": challenge,
            "origin": origin,
            "crossOrigin": false,
        }))
        .must()
    }

    fn build_attestation(rp_id: &str, cred_id: &[u8], cose: &[u8], sign_count: u32) -> Vec<u8> {
        let mut auth_data = Vec::new();
        auth_data.extend_from_slice(Sha256::digest(rp_id.as_bytes()).as_slice());
        auth_data.push(0x41); // UP | AT
        auth_data.extend_from_slice(&sign_count.to_be_bytes());
        auth_data.extend_from_slice(&[0u8; 16]); // aaguid
        auth_data.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
        auth_data.extend_from_slice(cred_id);
        auth_data.extend_from_slice(cose);

        let mut out = Vec::new();
        let mut km = Vec::new();
        cbor_text("fmt", &mut km);
        let mut vm = Vec::new();
        cbor_text("none", &mut vm);
        let mut ka = Vec::new();
        cbor_text("authData", &mut ka);
        let mut va = Vec::new();
        cbor_bytes(&auth_data, &mut va);
        let mut ks = Vec::new();
        cbor_text("attStmt", &mut ks);
        let mut vs = Vec::new();
        cbor_map(&[], &mut vs);
        cbor_map(&[(km, vm), (ka, va), (ks, vs)], &mut out);
        out
    }

    #[test]
    fn registration_verifies_es256_credential() {
        let rp_id = "console.example.com";
        let origin = "https://console.example.com";
        let challenge = new_challenge();
        let (_, point) = es256_keypair();
        let cose = cose_es256(&point[1..33], &point[33..65]);
        let cred_id = b"cred-1234567890";
        let attestation = build_attestation(rp_id, cred_id, &cose, 0);
        let client = client_data("webauthn.create", &challenge, origin);

        let registered = verify_registration(
            &challenge,
            origin,
            rp_id,
            &b64url(cred_id),
            &b64url(&client),
            &b64url(&attestation),
        )
        .must();
        assert_eq!(registered.credential_id, b64url(cred_id));
        assert_eq!(registered.sign_count, 0);
        assert_eq!(registered.public_key_b64, std_b64(&cose));

        // Wrong challenge / origin / rpId / tampered attestation all fail.
        assert!(
            verify_registration(
                "other-challenge",
                origin,
                rp_id,
                &b64url(cred_id),
                &b64url(&client),
                &b64url(&attestation),
            )
            .is_err()
        );
        let wrong_origin = client_data("webauthn.create", &challenge, "https://evil.example.com");
        assert!(
            verify_registration(
                &challenge,
                origin,
                rp_id,
                &b64url(cred_id),
                &b64url(&wrong_origin),
                &b64url(&attestation),
            )
            .is_err()
        );
        assert!(
            verify_registration(
                &challenge,
                origin,
                "other.example.com",
                &b64url(cred_id),
                &b64url(&client),
                &b64url(&attestation),
            )
            .is_err()
        );
    }

    #[test]
    fn authentication_verifies_signature_and_counter() {
        let rp_id = "console.example.com";
        let origin = "https://console.example.com";
        let challenge = new_challenge();
        let (keypair, point) = es256_keypair();
        let cose = cose_es256(&point[1..33], &point[33..65]);
        let cred_id = b"cred-auth-1234";
        let client = client_data("webauthn.get", &challenge, origin);
        let client_hash = Sha256::digest(&client);

        let mut auth_data = Vec::new();
        auth_data.extend_from_slice(Sha256::digest(rp_id.as_bytes()).as_slice());
        auth_data.push(0x05); // UP | UV
        auth_data.extend_from_slice(&5u32.to_be_bytes());
        let mut signed = auth_data.clone();
        signed.extend_from_slice(client_hash.as_slice());
        let rng = SystemRandom::new();
        let signature = keypair.sign(&rng, &signed).must();

        let result = verify_authentication(
            &challenge,
            origin,
            rp_id,
            &std_b64(&cose),
            4,
            &b64url(cred_id),
            &b64url(&client),
            &b64url(&auth_data),
            &b64url(signature.as_ref()),
        )
        .must();
        assert_eq!(result.new_sign_count, 5);
        assert!(result.user_verified);

        // Counter that did not advance is rejected.
        assert!(
            verify_authentication(
                &challenge,
                origin,
                rp_id,
                &std_b64(&cose),
                5,
                &b64url(cred_id),
                &b64url(&client),
                &b64url(&auth_data),
                &b64url(signature.as_ref()),
            )
            .is_err()
        );
        // Tampered client data invalidates signature and challenge.
        let tampered = client_data("webauthn.get", &challenge, "https://evil.example.com");
        assert!(
            verify_authentication(
                &challenge,
                origin,
                rp_id,
                &std_b64(&cose),
                0,
                &b64url(cred_id),
                &b64url(&tampered),
                &b64url(&auth_data),
                &b64url(signature.as_ref()),
            )
            .is_err()
        );
    }

    #[test]
    fn options_json_have_webauthn_shape() {
        let options = registration_options_json(
            "chal",
            "example.com",
            "RustPBX",
            "user:1",
            "alice",
            "Alice",
            &["cred-1".to_string()],
        );
        assert_eq!(options["challenge"], "chal");
        assert_eq!(options["rp"]["id"], "example.com");
        assert_eq!(options["pubKeyCredParams"][0]["alg"], -7);
        assert_eq!(options["excludeCredentials"][0]["id"], "cred-1");
        let auth = authentication_options_json("chal2", "example.com", &["cred-1".to_string()]);
        assert_eq!(auth["rpId"], "example.com");
        assert_eq!(auth["allowCredentials"][0]["id"], "cred-1");
    }
}
