//! External identity-provider federation: OIDC authorization-code login and
//! SAML 2.0 SP-initiated (HTTP-Redirect) login.
//!
//! The module is transport-light on purpose: URL builders, response/JWT
//! validation and the single async OIDC token exchange live here, while the
//! console handlers bind them to HTTP routes and session cookies. Everything
//! security-relevant (signature, digest, nonce, audience, issuer, expiry) is
//! validated here and unit-tested without network access.
//!
//! Supported OIDC token algorithms: `RS256` (verified against the provider
//! JWKS) and `HS256` (client secret, for private/test IdPs). `none` and all
//! other algorithms are rejected.
//!
//! SAML responses must carry an enveloped RSA-SHA256 (`rsa-sha256`) signature
//! whose `Reference` targets the assertion (`URI="#<assertion id>"`) with a
//! SHA-256 digest computed over the exclusive-c14n form of the assertion
//! (signature removed). Unsigned responses and SHA-1 signatures/digests are
//! rejected.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::{JwtAuthConfig, OidcProviderConfig, SamlProviderConfig};

type HmacSha256 = Hmac<Sha256>;

pub fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

// ---------------------------------------------------------------------------
// Stateless login-flow state (HMAC-signed JWT envelope)
// ---------------------------------------------------------------------------

fn envelope_config(secret: &str) -> JwtAuthConfig {
    JwtAuthConfig {
        enabled: true,
        secret: secret.to_string(),
        user_id_claim: "sub".to_string(),
        issuer: Some("rustpbx-federation".to_string()),
        audience: None,
        sip_header_name: "X-Auth-Token".to_string(),
        check_local_user: false,
        ws_token_param: "token".to_string(),
        dev_mint_enabled: false,
    }
}

/// Seal login-flow state (provider, nonce, PKCE verifier, next URL, request
/// id) into a signed, expiring JWT-style envelope stored in a short-lived
/// cookie. No server-side store is required.
pub fn seal_flow_state(
    secret: &str,
    provider_kind: &str,
    provider_name: &str,
    data: Value,
) -> String {
    let claims = json!({
        "iss": "rustpbx-federation",
        "sub": format!("{provider_kind}:{provider_name}"),
        "pk": provider_kind,
        "pn": provider_name,
        "d": data,
        "exp": now_epoch() + 600,
    });
    crate::auth::jwt_validator::generate_hs256_jwt(&claims, secret)
}

/// Validate and decode a sealed flow-state envelope for the given provider.
pub fn unseal_flow_state(
    secret: &str,
    provider_kind: &str,
    provider_name: &str,
    token: &str,
) -> Result<Value, String> {
    let validator = crate::auth::jwt_validator::JwtValidator::new(&envelope_config(secret));
    let claims = validator
        .validate(token)
        .map_err(|e| format!("invalid flow state: {e}"))?;
    if claims.get("iss").and_then(Value::as_str) != Some("rustpbx-federation")
        || claims.get("pk").and_then(Value::as_str) != Some(provider_kind)
        || claims.get("pn").and_then(Value::as_str) != Some(provider_name)
    {
        return Err("flow state does not match provider".to_string());
    }
    Ok(claims.get("d").cloned().unwrap_or(Value::Null))
}

// ---------------------------------------------------------------------------
// OIDC
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalIdentity {
    pub subject: String,
    pub username: Option<String>,
    pub email: Option<String>,
    pub claims: Value,
}

fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest.as_slice())
}

pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::fill(buf.as_mut_slice());
    URL_SAFE_NO_PAD.encode(buf)
}

/// Build the OIDC authorization URL for a redirect-binding login.
pub fn oidc_authorize_url(
    provider: &OidcProviderConfig,
    state: &str,
    nonce: &str,
    pkce_verifier: &str,
) -> Result<String, String> {
    let auth_endpoint = provider.authorization_endpoint.trim();
    if auth_endpoint.is_empty() {
        return Err("oidc provider has no authorization_endpoint".to_string());
    }
    if provider.client_id.trim().is_empty() {
        return Err("oidc provider has no client_id".to_string());
    }
    let redirect_uri = provider.redirect_uri.trim();
    if redirect_uri.is_empty() {
        return Err("oidc provider has no redirect_uri".to_string());
    }
    let scopes = if provider.scopes.trim().is_empty() {
        "openid email profile"
    } else {
        provider.scopes.trim()
    };
    let sep = if auth_endpoint.contains('?') { '&' } else { '?' };
    Ok(format!(
        "{auth_endpoint}{sep}response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&nonce={}&code_challenge={}&code_challenge_method=S256",
        urlencoding::encode(provider.client_id.trim()),
        urlencoding::encode(redirect_uri),
        urlencoding::encode(scopes),
        urlencoding::encode(state),
        urlencoding::encode(nonce),
        urlencoding::encode(&pkce_challenge(pkce_verifier)),
    ))
}

fn b64url_decode(input: &str) -> Result<Vec<u8>, String> {
    URL_SAFE_NO_PAD
        .decode(input)
        .map_err(|_| "invalid base64url".to_string())
}

fn verify_hs256(secret: &str, signing_input: &str, signature: &[u8]) -> Result<(), String> {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| "bad secret".to_string())?;
    mac.update(signing_input.as_bytes());
    mac.verify_slice(signature)
        .map_err(|_| "invalid signature".to_string())
}

fn verify_rs256_with_jwk(jwk: &Value, signing_input: &str, signature: &[u8]) -> Result<(), String> {
    let n = jwk
        .get("n")
        .and_then(Value::as_str)
        .ok_or_else(|| "jwk missing n".to_string())?;
    let e = jwk
        .get("e")
        .and_then(Value::as_str)
        .ok_or_else(|| "jwk missing e".to_string())?;
    let n = b64url_decode(n)?;
    let e = b64url_decode(e)?;
    let key = RsaPublicKeyComponents { n: &n, e: &e };
    key.verify(
        &RSA_PKCS1_2048_8192_SHA256,
        signing_input.as_bytes(),
        signature,
    )
    .map_err(|_| "invalid signature".to_string())
}

fn jwks_keys(jwks: &Value) -> &[Value] {
    jwks.get("keys")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// Validate an OIDC ID token against provider configuration and the
/// provider's JWKS (required for RS256).
pub fn validate_oidc_id_token(
    id_token: &str,
    provider: &OidcProviderConfig,
    jwks: Option<&Value>,
    expected_nonce: &str,
    now: i64,
) -> Result<ExternalIdentity, String> {
    let parts: Vec<&str> = id_token.trim().split('.').collect();
    if parts.len() != 3 {
        return Err("malformed id_token".to_string());
    }
    let header: Value = serde_json::from_slice(&b64url_decode(parts[0])?)
        .map_err(|_| "malformed id_token header".to_string())?;
    let alg = header.get("alg").and_then(Value::as_str).unwrap_or("");
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let signature = b64url_decode(parts[2])?;
    match alg {
        "HS256" => {
            if provider.client_secret.trim().is_empty() {
                return Err("hs256 not configured for provider".to_string());
            }
            verify_hs256(provider.client_secret.trim(), &signing_input, &signature)?;
        }
        "RS256" => {
            let jwks = jwks.ok_or_else(|| "jwks unavailable for rs256".to_string())?;
            let kid = header.get("kid").and_then(Value::as_str);
            let keys = jwks_keys(jwks);
            let candidates: Vec<&Value> = keys
                .iter()
                .filter(|k| {
                    let kty_ok = k.get("kty").and_then(Value::as_str) == Some("RSA");
                    let kid_ok = match kid {
                        Some(want) => k.get("kid").and_then(Value::as_str) == Some(want),
                        None => true,
                    };
                    kty_ok && kid_ok
                })
                .collect();
            if candidates.is_empty() {
                return Err("no matching jwk".to_string());
            }
            let mut verified = false;
            for key in candidates {
                if verify_rs256_with_jwk(key, &signing_input, &signature).is_ok() {
                    verified = true;
                    break;
                }
            }
            if !verified {
                return Err("invalid signature".to_string());
            }
        }
        other => return Err(format!("unsupported alg {other:?}")),
    }

    let claims: Value = serde_json::from_slice(&b64url_decode(parts[1])?)
        .map_err(|_| "malformed id_token payload".to_string())?;

    if claims.get("iss").and_then(Value::as_str) != Some(provider.issuer.trim()) {
        return Err("issuer mismatch".to_string());
    }
    let aud_ok = match claims.get("aud") {
        Some(Value::String(s)) => s == provider.client_id.trim(),
        Some(Value::Array(items)) => items
            .iter()
            .any(|item| item.as_str() == Some(provider.client_id.trim())),
        _ => false,
    };
    if !aud_ok {
        return Err("audience mismatch".to_string());
    }
    let exp = claims
        .get("exp")
        .and_then(Value::as_i64)
        .ok_or_else(|| "missing exp".to_string())?;
    let skew = provider.clock_skew_secs.unwrap_or(60);
    if now > exp + skew {
        return Err("id_token expired".to_string());
    }
    if let Some(nbf) = claims.get("nbf").and_then(Value::as_i64)
        && now + skew < nbf
    {
        return Err("id_token not yet valid".to_string());
    }
    let nonce = claims.get("nonce").and_then(Value::as_str).unwrap_or("");
    if expected_nonce.is_empty() || nonce != expected_nonce {
        return Err("nonce mismatch".to_string());
    }
    let sub = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "missing sub".to_string())?
        .to_string();
    let claim_name = if provider.username_claim.trim().is_empty() {
        "preferred_username"
    } else {
        provider.username_claim.trim()
    };
    let username = claims
        .get(claim_name)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let email = claims
        .get("email")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);

    Ok(ExternalIdentity {
        subject: sub,
        username,
        email,
        claims,
    })
}

/// Exchange an authorization code at the provider token endpoint, fetch JWKS
/// when needed and validate the returned ID token. Network I/O is bounded by
/// a short timeout; all claim/signature checks reuse the pure validator.
pub async fn exchange_oidc_code(
    provider: &OidcProviderConfig,
    code: &str,
    pkce_verifier: &str,
    redirect_uri: &str,
    expected_nonce: &str,
) -> Result<ExternalIdentity, String> {
    let token_endpoint = provider.token_endpoint.trim();
    if token_endpoint.is_empty() {
        return Err("oidc provider has no token_endpoint".to_string());
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", pkce_verifier),
        ("client_id", provider.client_id.trim()),
    ];
    if !provider.client_secret.trim().is_empty() {
        form.push(("client_secret", provider.client_secret.trim()));
    }
    let response = client
        .post(token_endpoint)
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("token endpoint request failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("token endpoint returned {}", response.status()));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|e| format!("token endpoint invalid json: {e}"))?;
    let id_token = body
        .get("id_token")
        .and_then(Value::as_str)
        .ok_or_else(|| "token response missing id_token".to_string())?;
    let header: Value = {
        let parts: Vec<&str> = id_token.split('.').collect();
        if parts.len() != 3 {
            return Err("malformed id_token".to_string());
        }
        serde_json::from_slice(&b64url_decode(parts[0])?)
            .map_err(|_| "malformed id_token header".to_string())?
    };
    let alg = header.get("alg").and_then(Value::as_str).unwrap_or("");
    let jwks = if alg == "RS256" {
        let uri = provider
            .jwks_uri
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "rs256 requires jwks_uri".to_string())?;
        let resp = client
            .get(uri)
            .send()
            .await
            .map_err(|e| format!("jwks request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("jwks endpoint returned {}", resp.status()));
        }
        Some(
            resp.json::<Value>()
                .await
                .map_err(|e| format!("jwks invalid json: {e}"))?,
        )
    } else {
        None
    };
    validate_oidc_id_token(
        id_token,
        provider,
        jwks.as_ref(),
        expected_nonce,
        now_epoch(),
    )
}

// ---------------------------------------------------------------------------
// SAML 2.0 (SP-initiated, HTTP-Redirect binding)
// ---------------------------------------------------------------------------

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Build a SAML 2.0 `AuthnRequest` XML document.
pub fn saml_authn_request_xml(
    provider: &SamlProviderConfig,
    request_id: &str,
    issue_instant: &str,
) -> String {
    format!(
        "<samlp:AuthnRequest xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" ID=\"{id}\" Version=\"2.0\" IssueInstant=\"{instant}\" ProtocolBinding=\"urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST\" AssertionConsumerServiceURL=\"{acs}\" Destination=\"{dest}\"><saml:Issuer>{issuer}</saml:Issuer><samlp:NameIDPolicy Format=\"urn:oasis:names:tc:SAML:1.1:nameid-format:unspecified\" AllowCreate=\"true\"/></samlp:AuthnRequest>",
        id = xml_escape(request_id),
        instant = xml_escape(issue_instant),
        acs = xml_escape(&provider.acs_url),
        dest = xml_escape(&provider.idp_sso_url),
        issuer = xml_escape(&provider.sp_entity_id),
    )
}

/// Build the HTTP-Redirect binding URL (DEFLATE + base64 + URL encoding).
pub fn saml_redirect_url(
    provider: &SamlProviderConfig,
    request_id: &str,
    issue_instant: &str,
    relay_state: &str,
) -> Result<String, String> {
    let sso_url = provider.idp_sso_url.trim();
    if sso_url.is_empty() {
        return Err("saml provider has no idp_sso_url".to_string());
    }
    let xml = saml_authn_request_xml(provider, request_id, issue_instant);
    let mut encoder =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut encoder, xml.as_bytes()).map_err(|e| e.to_string())?;
    let compressed = encoder.finish().map_err(|e| e.to_string())?;
    let encoded = STANDARD.encode(compressed);
    let sep = if sso_url.contains('?') { '&' } else { '?' };
    Ok(format!(
        "{sso_url}{sep}SAMLRequest={}&RelayState={}",
        urlencoding::encode(&encoded),
        urlencoding::encode(relay_state),
    ))
}

// -- Minimal XML tree + exclusive-C14N canonicalization ---------------------

#[derive(Debug, Clone)]
enum XNode {
    Element(XElement),
    Text(String),
}

#[derive(Debug, Clone)]
struct XElement {
    prefix: String,
    local: String,
    /// Namespace declarations on this element: `(prefix, uri)`, `""` = default.
    ns_decls: Vec<(String, String)>,
    /// Non-xmlns attributes: `(prefix, local, value)`.
    attrs: Vec<(String, String, String)>,
    children: Vec<XNode>,
}

impl XElement {
    fn attr(&self, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(prefix, name, _)| prefix.is_empty() && name == local)
            .map(|(_, _, value)| value.as_str())
    }

    fn child(&self, local: &str) -> Option<&XElement> {
        self.children.iter().find_map(|node| match node {
            XNode::Element(el) if el.local == local => Some(el),
            _ => None,
        })
    }

    fn element_children(&self) -> impl Iterator<Item = &XElement> {
        self.children.iter().filter_map(|node| match node {
            XNode::Element(el) => Some(el),
            _ => None,
        })
    }

    fn descendant(&self, local: &str) -> Option<&XElement> {
        if self.local == local {
            return Some(self);
        }
        for child in self.element_children() {
            if let Some(found) = child.descendant(local) {
                return Some(found);
            }
        }
        None
    }

    fn text(&self) -> String {
        let mut out = String::new();
        for node in &self.children {
            if let XNode::Text(text) = node {
                out.push_str(text);
            }
        }
        out.trim().to_string()
    }
}

fn split_name(name: &[u8]) -> (String, String) {
    let name = String::from_utf8_lossy(name);
    match name.split_once(':') {
        Some((prefix, local)) => (prefix.to_string(), local.to_string()),
        None => (String::new(), name.to_string()),
    }
}

fn entity_text(name: &str) -> String {
    if let Some(rest) = name.strip_prefix('#') {
        let code = if let Some(hex) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()
        } else {
            rest.parse::<u32>().ok()
        };
        return code
            .and_then(char::from_u32)
            .map(|c| c.to_string())
            .unwrap_or_default();
    }
    quick_xml::escape::resolve_xml_entity(name)
        .map(str::to_string)
        .unwrap_or_default()
}

fn element_from_start(e: &quick_xml::events::BytesStart<'_>) -> Result<XElement, String> {
    let (prefix, local) = split_name(e.name().as_ref());
    let mut ns_decls = Vec::new();
    let mut attrs = Vec::new();
    for attr in e.attributes() {
        let attr = attr.map_err(|err| format!("invalid XML attribute: {err}"))?;
        let key = String::from_utf8_lossy(attr.key.as_ref()).to_string();
        let value = attr
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map(|v| v.into_owned())
            .unwrap_or_else(|_| String::from_utf8_lossy(&attr.value).to_string());
        if key == "xmlns" {
            ns_decls.push((String::new(), value));
        } else if let Some(declared) = key.strip_prefix("xmlns:") {
            ns_decls.push((declared.to_string(), value));
        } else {
            let (attr_prefix, attr_local) = match key.split_once(':') {
                Some((p, l)) => (p.to_string(), l.to_string()),
                None => (String::new(), key),
            };
            attrs.push((attr_prefix, attr_local, value));
        }
    }
    Ok(XElement {
        prefix,
        local,
        ns_decls,
        attrs,
        children: Vec::new(),
    })
}

fn parse_xml_tree(xml: &str) -> Result<XElement, String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut stack: Vec<XElement> = Vec::new();
    let mut root: Option<XElement> = None;
    let mut pending_text = String::new();

    fn flush_text(stack: &mut [XElement], pending: &mut String) {
        if pending.is_empty() {
            return;
        }
        let text = std::mem::take(pending);
        if let Some(parent) = stack.last_mut() {
            parent.children.push(XNode::Text(text));
        }
    }

    loop {
        match reader.read_event() {
            Ok(quick_xml::events::Event::Start(e)) => {
                flush_text(&mut stack, &mut pending_text);
                stack.push(element_from_start(&e)?);
            }
            Ok(quick_xml::events::Event::Empty(e)) => {
                flush_text(&mut stack, &mut pending_text);
                let el = element_from_start(&e)?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(XNode::Element(el)),
                    None => {
                        if root.is_none() {
                            root = Some(el);
                        }
                    }
                }
            }
            Ok(quick_xml::events::Event::End(_)) => {
                flush_text(&mut stack, &mut pending_text);
                let finished = stack
                    .pop()
                    .ok_or_else(|| "unbalanced XML element".to_string())?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(XNode::Element(finished)),
                    None => root = Some(finished),
                }
            }
            Ok(quick_xml::events::Event::Text(t)) => {
                pending_text.push_str(&String::from_utf8_lossy(&t));
            }
            Ok(quick_xml::events::Event::CData(c)) => {
                pending_text.push_str(&String::from_utf8_lossy(&c));
            }
            Ok(quick_xml::events::Event::GeneralRef(r)) => {
                let raw = String::from_utf8_lossy(&r.into_inner()).to_string();
                pending_text.push_str(&entity_text(&raw));
            }
            Ok(quick_xml::events::Event::Eof) => break,
            Err(err) => return Err(format!("invalid XML: {err}")),
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("unterminated XML element".to_string());
    }
    root.ok_or_else(|| "empty XML document".to_string())
}

fn escape_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_attr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
    out
}

/// Exclusive XML canonicalization (C14N 1.1 subset) for one element subtree.
/// Comments are stripped; namespace declarations are emitted only for
/// prefixes visibly utilized by each element's own name or attributes.
fn canonicalize_element(
    el: &XElement,
    parent_scope: &HashMap<String, String>,
    rendered: &HashMap<String, String>,
    skip_signature: bool,
    out: &mut String,
) {
    let mut scope = parent_scope.clone();
    for (prefix, uri) in &el.ns_decls {
        scope.insert(prefix.clone(), uri.clone());
    }
    let mut rendered = rendered.clone();

    let mut utilized: Vec<String> = Vec::new();
    if el.prefix.is_empty() {
        if let Some(uri) = scope.get("")
            && !uri.is_empty()
        {
            utilized.push(String::new());
        }
    } else {
        utilized.push(el.prefix.clone());
    }
    for (attr_prefix, _, _) in &el.attrs {
        if !attr_prefix.is_empty() && !utilized.contains(attr_prefix) {
            utilized.push(attr_prefix.clone());
        }
    }
    utilized.sort();
    utilized.dedup();

    let qname = if el.prefix.is_empty() {
        el.local.clone()
    } else {
        format!("{}:{}", el.prefix, el.local)
    };
    out.push('<');
    out.push_str(&qname);
    for prefix in &utilized {
        let uri = scope.get(prefix).cloned().unwrap_or_default();
        if rendered.get(prefix) != Some(&uri) {
            if prefix.is_empty() {
                out.push_str(&format!(" xmlns=\"{}\"", escape_attr(&uri)));
            } else {
                out.push_str(&format!(" xmlns:{prefix}=\"{}\"", escape_attr(&uri)));
            }
            rendered.insert(prefix.clone(), uri);
        }
    }
    let mut attrs: Vec<&(String, String, String)> = el.attrs.iter().collect();
    attrs.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    for (attr_prefix, attr_local, value) in attrs {
        let name = if attr_prefix.is_empty() {
            attr_local.clone()
        } else {
            format!("{attr_prefix}:{attr_local}")
        };
        out.push_str(&format!(" {name}=\"{}\"", escape_attr(value)));
    }
    out.push('>');
    for node in &el.children {
        match node {
            XNode::Text(text) => out.push_str(&escape_text(text)),
            XNode::Element(child) => {
                if skip_signature && child.local == "Signature" {
                    continue;
                }
                canonicalize_element(child, &scope, &rendered, skip_signature, out);
            }
        }
    }
    out.push_str("</");
    out.push_str(&qname);
    out.push('>');
}

/// Find the first element named `local` (depth-first) together with the
/// namespace scope inherited from its ancestors (i.e. its parent scope).
fn find_with_scope<'a>(
    el: &'a XElement,
    parent_scope: &HashMap<String, String>,
    local: &str,
) -> Option<(&'a XElement, HashMap<String, String>)> {
    if el.local == local {
        return Some((el, parent_scope.clone()));
    }
    let mut scope = parent_scope.clone();
    for (prefix, uri) in &el.ns_decls {
        scope.insert(prefix.clone(), uri.clone());
    }
    for child in el.element_children() {
        if let Some(found) = find_with_scope(child, &scope, local) {
            return Some(found);
        }
    }
    None
}

fn der_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), String> {
    if input.len() < 2 {
        return Err("truncated DER".to_string());
    }
    let tag = input[0];
    let first = input[1];
    let (len, header_len) = if first & 0x80 == 0 {
        (first as usize, 2usize)
    } else {
        let count = (first & 0x7f) as usize;
        if count == 0 || count > 4 || input.len() < 2 + count {
            return Err("invalid DER length".to_string());
        }
        let mut len = 0usize;
        for b in &input[2..2 + count] {
            len = (len << 8) | *b as usize;
        }
        (len, 2 + count)
    };
    if input.len() < header_len + len {
        return Err("DER value out of bounds".to_string());
    }
    Ok((
        tag,
        &input[header_len..header_len + len],
        &input[header_len + len..],
    ))
}

fn der_children(mut input: &[u8]) -> Result<Vec<(u8, &[u8])>, String> {
    let mut out = Vec::new();
    while !input.is_empty() {
        let (tag, value, rest) = der_tlv(input)?;
        out.push((tag, value));
        input = rest;
    }
    Ok(out)
}

fn der_positive_int(bytes: &[u8]) -> Vec<u8> {
    let mut slice = bytes;
    while slice.len() > 1 && slice[0] == 0 {
        slice = &slice[1..];
    }
    slice.to_vec()
}

/// Extract RSA modulus/exponent from an X.509 certificate (PEM or raw DER).
fn rsa_key_from_x509(cert_pem_or_der: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let pem = cert_pem_or_der.trim();
    if pem.is_empty() {
        return Err("SAML provider has no idp_x509_cert".to_string());
    }
    let der = if pem.contains("BEGIN CERTIFICATE") {
        let body: String = pem
            .lines()
            .filter(|line| !line.starts_with("-----"))
            .flat_map(|line| line.chars())
            .filter(|c| !c.is_whitespace())
            .collect();
        STANDARD
            .decode(body)
            .map_err(|_| "invalid certificate PEM".to_string())?
    } else {
        STANDARD
            .decode(
                pem.chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>(),
            )
            .map_err(|_| "invalid certificate base64".to_string())?
    };
    let (tag, cert_body, _) = der_tlv(&der)?;
    if tag != 0x30 {
        return Err("certificate is not a SEQUENCE".to_string());
    }
    let cert_children = der_children(cert_body)?;
    let tbs = cert_children
        .first()
        .filter(|(tag, _)| *tag == 0x30)
        .map(|(_, body)| *body)
        .ok_or_else(|| "certificate missing tbsCertificate".to_string())?;
    let tbs_children = der_children(tbs)?;
    const RSA_OID: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
    for (tag, value) in tbs_children {
        if tag != 0x30 {
            continue;
        }
        let Ok(children) = der_children(value) else {
            continue;
        };
        if children.len() != 2 || children[0].0 != 0x30 || children[1].0 != 0x03 {
            continue;
        }
        let alg_children = der_children(children[0].1)?;
        let is_rsa = alg_children
            .first()
            .is_some_and(|(tag, body)| *tag == 0x06 && *body == RSA_OID);
        if !is_rsa {
            continue;
        }
        let bit_string = children[1].1;
        if bit_string.first().copied() != Some(0) {
            return Err("unsupported SPKI bit string".to_string());
        }
        let (tag, rsa_key, _) = der_tlv(&bit_string[1..])?;
        if tag != 0x30 {
            return Err("RSAPublicKey is not a SEQUENCE".to_string());
        }
        let key_children = der_children(rsa_key)?;
        if key_children.len() != 2 || key_children[0].0 != 0x02 || key_children[1].0 != 0x02 {
            return Err("RSAPublicKey must hold two INTEGERs".to_string());
        }
        return Ok((
            der_positive_int(key_children[0].1),
            der_positive_int(key_children[1].1),
        ));
    }
    Err("certificate has no RSA public key".to_string())
}

fn parse_saml_time(value: &str) -> Result<i64, String> {
    chrono::DateTime::parse_from_rfc3339(value.trim())
        .map(|dt| dt.timestamp())
        .map_err(|_| format!("invalid SAML timestamp {value:?}"))
}

/// Verify the assertion's enveloped RSA-SHA256 signature: SignatureValue over
/// the canonical SignedInfo, Reference digest over the canonical assertion
/// (signature removed).
fn verify_assertion_signature(
    provider: &SamlProviderConfig,
    response: &XElement,
) -> Result<(), String> {
    let (assertion, assertion_scope) = find_with_scope(response, &HashMap::new(), "Assertion")
        .ok_or_else(|| "SAML response has no Assertion".to_string())?;
    let assertion_id = assertion.attr("ID").unwrap_or("");
    if assertion_id.is_empty() {
        return Err("SAML assertion has no ID".to_string());
    }
    let signature = assertion
        .child("Signature")
        .ok_or_else(|| "SAML assertion is not signed".to_string())?;
    let signed_info = signature
        .child("SignedInfo")
        .ok_or_else(|| "SAML signature missing SignedInfo".to_string())?;
    let sig_value = signature
        .child("SignatureValue")
        .ok_or_else(|| "SAML signature missing SignatureValue".to_string())?;

    let sig_method = signed_info
        .child("SignatureMethod")
        .and_then(|el| el.attr("Algorithm"))
        .unwrap_or("");
    if sig_method.contains("sha1") {
        return Err("SHA-1 SAML signatures are rejected".to_string());
    }
    if !sig_method.ends_with("rsa-sha256") {
        return Err("unsupported SAML signature algorithm (rsa-sha256 required)".to_string());
    }
    let c14n_method = signed_info
        .child("CanonicalizationMethod")
        .and_then(|el| el.attr("Algorithm"))
        .unwrap_or("");
    if !c14n_method.starts_with("http://www.w3.org/2001/10/xml-exc-c14n#") {
        return Err("unsupported SAML canonicalization method".to_string());
    }
    let reference = signed_info
        .child("Reference")
        .ok_or_else(|| "SAML signature missing Reference".to_string())?;
    let expected_uri = format!("#{assertion_id}");
    if reference.attr("URI") != Some(expected_uri.as_str()) {
        return Err("SAML signature reference does not target the assertion".to_string());
    }
    let digest_method = reference
        .child("DigestMethod")
        .and_then(|el| el.attr("Algorithm"))
        .unwrap_or("");
    if digest_method.contains("sha1") {
        return Err("SHA-1 SAML digests are rejected".to_string());
    }
    if !digest_method.ends_with("sha256") {
        return Err("unsupported SAML digest algorithm (sha256 required)".to_string());
    }
    let digest_value = reference
        .child("DigestValue")
        .map(XElement::text)
        .unwrap_or_default();
    let expected_digest = STANDARD
        .decode(
            digest_value
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>(),
        )
        .map_err(|_| "invalid SAML DigestValue".to_string())?;

    let (n, e) = rsa_key_from_x509(&provider.idp_x509_cert)?;
    let key = RsaPublicKeyComponents { n: &n, e: &e };

    // 1. SignatureValue over the canonicalized SignedInfo.
    let (signed_info_el, signed_info_scope) =
        find_with_scope(response, &HashMap::new(), "SignedInfo")
            .ok_or_else(|| "SAML signature missing SignedInfo".to_string())?;
    let mut canonical_info = String::new();
    canonicalize_element(
        signed_info_el,
        &signed_info_scope,
        &HashMap::new(),
        false,
        &mut canonical_info,
    );
    let signature_bytes = STANDARD
        .decode(
            sig_value
                .text()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>(),
        )
        .map_err(|_| "invalid SignatureValue base64".to_string())?;
    key.verify(
        &RSA_PKCS1_2048_8192_SHA256,
        canonical_info.as_bytes(),
        &signature_bytes,
    )
    .map_err(|_| "SAML signature verification failed".to_string())?;

    // 2. Reference digest over the canonicalized assertion (without Signature).
    let mut canonical_assertion = String::new();
    canonicalize_element(
        assertion,
        &assertion_scope,
        &HashMap::new(),
        true,
        &mut canonical_assertion,
    );
    let computed_digest = Sha256::digest(canonical_assertion.as_bytes());
    if computed_digest.as_slice() != expected_digest.as_slice() {
        return Err("SAML assertion digest mismatch".to_string());
    }
    Ok(())
}

/// Parse and validate a base64-encoded SAML `Response` (POST binding). The
/// assertion must be signed with the configured IdP certificate (SHA-256
/// signature + digest), the status must be Success, conditions/audience/issuer
/// must match, and the configured identity attributes are extracted.
pub fn validate_saml_response(
    provider: &SamlProviderConfig,
    response_b64: &str,
    expected_in_response_to: Option<&str>,
    now: i64,
) -> Result<ExternalIdentity, String> {
    let xml_bytes = STANDARD
        .decode(
            response_b64
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>(),
        )
        .map_err(|_| "invalid SAMLResponse base64".to_string())?;
    let xml =
        String::from_utf8(xml_bytes).map_err(|_| "SAMLResponse is not UTF-8".to_string())?;
    let response = parse_xml_tree(&xml)?;
    if response.local != "Response" {
        return Err("not a SAML Response".to_string());
    }
    verify_assertion_signature(provider, &response)?;

    let status_ok = response
        .descendant("StatusCode")
        .and_then(|el| el.attr("Value"))
        .is_some_and(|value| value.ends_with(":Success"));
    if !status_ok {
        return Err("SAML status is not Success".to_string());
    }
    if let Some(expected) = expected_in_response_to
        && response.attr("InResponseTo") != Some(expected)
    {
        return Err("SAML InResponseTo mismatch".to_string());
    }
    let assertion = response
        .descendant("Assertion")
        .ok_or_else(|| "SAML response has no Assertion".to_string())?;
    let assertion_issuer = assertion.child("Issuer").map(XElement::text);
    let response_issuer = response.child("Issuer").map(XElement::text);
    if let Some(idp_entity) = provider
        .idp_entity_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let actual = assertion_issuer.as_deref().or(response_issuer.as_deref());
        if actual != Some(idp_entity) {
            return Err("SAML issuer mismatch".to_string());
        }
    } else if assertion_issuer.is_none() && response_issuer.is_none() {
        return Err("SAML assertion has no Issuer".to_string());
    }
    if let Some(conditions) = assertion.descendant("Conditions") {
        if let Some(not_before) = conditions.attr("NotBefore") {
            let start = parse_saml_time(not_before)?;
            if now + 60 < start {
                return Err("SAML assertion not yet valid".to_string());
            }
        }
        if let Some(not_on_or_after) = conditions.attr("NotOnOrAfter") {
            let end = parse_saml_time(not_on_or_after)?;
            if now > end + 60 {
                return Err("SAML assertion expired".to_string());
            }
        }
        let audience = conditions.descendant("Audience").map(XElement::text);
        if !provider.sp_entity_id.trim().is_empty()
            && audience.as_deref() != Some(provider.sp_entity_id.trim())
        {
            return Err("SAML audience mismatch".to_string());
        }
    } else if !provider.sp_entity_id.trim().is_empty() {
        return Err("SAML assertion has no Conditions".to_string());
    }

    let name_id = assertion
        .descendant("NameID")
        .map(XElement::text)
        .filter(|s| !s.is_empty());
    let mut attributes: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(statement) = assertion.descendant("AttributeStatement") {
        for attribute in statement
            .element_children()
            .filter(|el| el.local == "Attribute")
        {
            let Some(name) = attribute.attr("Name") else {
                continue;
            };
            for value in attribute
                .element_children()
                .filter(|el| el.local == "AttributeValue")
            {
                attributes
                    .entry(name.to_string())
                    .or_default()
                    .push(value.text());
            }
        }
    }

    let subject = name_id
        .or_else(|| attributes.values().next().and_then(|v| v.first().cloned()))
        .ok_or_else(|| "SAML assertion has no Subject".to_string())?;
    let email_attr = if provider.email_attribute.trim().is_empty() {
        "email"
    } else {
        provider.email_attribute.trim()
    };
    let username_attr = if provider.username_attribute.trim().is_empty() {
        "uid"
    } else {
        provider.username_attribute.trim()
    };
    let email = attributes
        .get(email_attr)
        .and_then(|v| v.first().cloned())
        .or_else(|| attributes.get("mail").and_then(|v| v.first().cloned()));
    let username = attributes
        .get(username_attr)
        .and_then(|v| v.first().cloned());

    Ok(ExternalIdentity {
        subject,
        username,
        email,
        claims: json!({
            "issuer": assertion_issuer.or(response_issuer),
            "attributes": attributes,
        }),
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
    use crate::config::{OidcProviderConfig, SamlProviderConfig};

    fn oidc_provider(secret: &str, alias: &str) -> OidcProviderConfig {
        OidcProviderConfig {
            name: "corp".into(),
            enabled: true,
            issuer: "https://idp.example.com".into(),
            client_id: "rustpbx-web".into(),
            client_secret: secret.into(),
            authorization_endpoint: "https://idp.example.com/authorize".into(),
            token_endpoint: "https://idp.example.com/token".into(),
            jwks_uri: Some("https://idp.example.com/jwks".into()),
            redirect_uri: "https://pbx.example.com/login/oidc/corp/callback".into(),
            scopes: "openid email profile".into(),
            username_claim: "preferred_username".into(),
            auto_provision: false,
            default_tenant_id: None,
            clock_skew_secs: Some(60),
            alias: alias.into(),
        }
    }

    fn sign_jwt(claims: &Value, secret: &str, alg: &str, kid: Option<&str>) -> String {
        let mut header = json!({"alg": alg, "typ": "JWT"});
        if let Some(kid) = kid {
            header["kid"] = Value::String(kid.to_string());
        }
        let h = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).must());
        let p = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).must());
        let signing = format!("{h}.{p}");
        let sig = match alg {
            "HS256" => {
                let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).must();
                mac.update(signing.as_bytes());
                mac.finalize().into_bytes().to_vec()
            }
            "RS256" => {
                let key_der = base64::engine::general_purpose::STANDARD
                    .decode(include_str!("../../tests/fixtures/oidc_test_rsa_pkcs8.b64"))
                    .must();
                let keypair = ring::signature::RsaKeyPair::from_pkcs8(&key_der).must();
                let rng = ring::rand::SystemRandom::new();
                let mut sig = vec![0u8; keypair.public().modulus_len()];
                keypair
                    .sign(
                        &ring::signature::RSA_PKCS1_SHA256,
                        &rng,
                        signing.as_bytes(),
                        &mut sig,
                    )
                    .must();
                sig
            }
            _ => vec![1, 2, 3],
        };
        format!("{signing}.{}", URL_SAFE_NO_PAD.encode(sig))
    }

    fn test_jwks() -> Value {
        serde_json::from_str(include_str!("../../tests/fixtures/oidc_test_jwk.json")).must()
    }

    #[test]
    fn oidc_authorize_url_carries_pkce_and_nonce() {
        let provider = oidc_provider("secret", "corp");
        let url = oidc_authorize_url(&provider, "state-1", "nonce-1", "verifier-1").must();
        assert!(url.starts_with("https://idp.example.com/authorize?response_type=code"));
        assert!(url.contains("client_id=rustpbx-web"));
        assert!(url.contains("state=state-1"));
        assert!(url.contains("nonce=nonce-1"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("code_challenge="));
        assert!(url.contains("redirect_uri=https%3A%2F%2Fpbx.example.com"));
    }

    #[test]
    fn oidc_hs256_validation_checks_signature_and_claims() {
        let provider = oidc_provider("s3cret", "corp");
        let now = 1_700_000_000;
        let claims = json!({
            "iss": "https://idp.example.com",
            "aud": "rustpbx-web",
            "sub": "user-123",
            "nonce": "nonce-1",
            "exp": now + 300,
            "preferred_username": "alice",
            "email": "alice@example.com"
        });
        let token = sign_jwt(&claims, "s3cret", "HS256", None);
        let identity = validate_oidc_id_token(&token, &provider, None, "nonce-1", now).must();
        assert_eq!(identity.subject, "user-123");
        assert_eq!(identity.username.as_deref(), Some("alice"));
        assert_eq!(identity.email.as_deref(), Some("alice@example.com"));

        assert!(validate_oidc_id_token(&token, &provider, None, "other", now).is_err());
        let mut bad_iss = claims.clone();
        bad_iss["iss"] = json!("https://evil.example.com");
        let t = sign_jwt(&bad_iss, "s3cret", "HS256", None);
        assert!(validate_oidc_id_token(&t, &provider, None, "nonce-1", now).is_err());
        let mut bad_aud = claims.clone();
        bad_aud["aud"] = json!("someone-else");
        let t = sign_jwt(&bad_aud, "s3cret", "HS256", None);
        assert!(validate_oidc_id_token(&t, &provider, None, "nonce-1", now).is_err());
        let mut expired = claims.clone();
        expired["exp"] = json!(now - 600);
        let t = sign_jwt(&expired, "s3cret", "HS256", None);
        assert!(validate_oidc_id_token(&t, &provider, None, "nonce-1", now).is_err());
        let mut not_yet = claims.clone();
        not_yet["nbf"] = json!(now + 600);
        let t = sign_jwt(&not_yet, "s3cret", "HS256", None);
        assert!(validate_oidc_id_token(&t, &provider, None, "nonce-1", now).is_err());
        let t = sign_jwt(&claims, "wrong-secret", "HS256", None);
        assert!(validate_oidc_id_token(&t, &provider, None, "nonce-1", now).is_err());
        let none_header = format!(
            "{}.{}.{}",
            URL_SAFE_NO_PAD.encode(b"{\"alg\":\"none\"}"),
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).must()),
            ""
        );
        assert!(validate_oidc_id_token(&none_header, &provider, None, "nonce-1", now).is_err());
    }

    #[test]
    fn oidc_rs256_uses_jwks_and_rejects_unknown_kid() {
        let provider = oidc_provider("", "corp");
        let now = 1_700_000_000;
        let claims = json!({
            "iss": "https://idp.example.com",
            "aud": ["rustpbx-web"],
            "sub": "rsa-user",
            "nonce": "n-rsa",
            "exp": now + 60,
            "preferred_username": "bob"
        });
        let token = sign_jwt(&claims, "", "RS256", Some("test-key"));
        let jwks = test_jwks();
        let identity = validate_oidc_id_token(&token, &provider, Some(&jwks), "n-rsa", now).must();
        assert_eq!(identity.subject, "rsa-user");
        assert_eq!(identity.username.as_deref(), Some("bob"));

        // Unknown kid, missing keys and absent JWKS all fail.
        let mut wrong = jwks.clone();
        wrong["keys"][0]["kid"] = json!("other-kid");
        assert!(validate_oidc_id_token(&token, &provider, Some(&wrong), "n-rsa", now).is_err());
        assert!(validate_oidc_id_token(&token, &provider, None, "n-rsa", now).is_err());
        let empty = json!({"keys": []});
        assert!(validate_oidc_id_token(&token, &provider, Some(&empty), "n-rsa", now).is_err());

        // A token signed by a different RSA key is rejected even if kid matches.
        let other_token = sign_jwt(&claims, "", "RS256", Some("test-key"));
        let mut tampered_claims = claims.clone();
        tampered_claims["sub"] = json!("mallory");
        let tampered = sign_jwt(&tampered_claims, "", "RS256", Some("test-key"));
        let parts: Vec<&str> = other_token.split('.').collect();
        let forged = format!("{}.{}.{}", parts[0], tampered.split('.').nth(1).must(), parts[2]);
        assert!(
            validate_oidc_id_token(&forged, &provider, Some(&jwks), "n-rsa", now).is_err()
        );
    }

    #[test]
    fn flow_state_roundtrip_and_tamper_detection() {
        let sealed = seal_flow_state(
            "console-secret",
            "oidc",
            "corp",
            json!({"nonce": "n1", "verifier": "v1", "next": "/"}),
        );
        let decoded = unseal_flow_state("console-secret", "oidc", "corp", &sealed).must();
        assert_eq!(decoded["verifier"], "v1");
        assert!(unseal_flow_state("console-secret", "saml", "corp", &sealed).is_err());
        assert!(unseal_flow_state("wrong-secret", "oidc", "corp", &sealed).is_err());
    }

    fn saml_provider() -> SamlProviderConfig {
        SamlProviderConfig {
            name: "corp".into(),
            enabled: true,
            idp_sso_url: "https://idp.example.com/sso".into(),
            idp_entity_id: Some("https://idp.example.com/metadata".into()),
            sp_entity_id: "https://pbx.example.com/saml/metadata".into(),
            acs_url: "https://pbx.example.com/login/saml/corp/acs".into(),
            idp_x509_cert: include_str!("../../tests/fixtures/saml_test_cert.pem").to_string(),
            email_attribute: "email".into(),
            username_attribute: "uid".into(),
            auto_provision: false,
            default_tenant_id: None,
            alias: "corp".into(),
        }
    }

    const SAML_TEST_KEY_PEM: &str = include_str!("../../tests/fixtures/saml_test_key.pem");

    fn pem_der(pem: &str) -> Vec<u8> {
        let body: String = pem
            .lines()
            .filter(|line| !line.starts_with("-----"))
            .flat_map(|line| line.chars())
            .filter(|c| !c.is_whitespace())
            .collect();
        STANDARD.decode(body).must()
    }

    fn saml_response_xml(
        not_before: i64,
        not_on_or_after: i64,
        audience: &str,
        in_response_to: Option<&str>,
        digest_b64: &str,
        signature_b64: &str,
        signature_method: &str,
    ) -> String {
        let fmt = |ts: i64| {
            chrono::DateTime::from_timestamp(ts, 0)
                .must()
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
        };
        let instant = fmt(not_before + 10);
        let not_before_ts = fmt(not_before);
        let not_on_or_after_ts = fmt(not_on_or_after);
        let in_response_to_attr = in_response_to
            .map(|value| format!(" InResponseTo=\"{value}\""))
            .unwrap_or_default();
        format!(
            "<samlp:Response xmlns:samlp=\"urn:oasis:names:tc:SAML:2.0:protocol\" xmlns:saml=\"urn:oasis:names:tc:SAML:2.0:assertion\" xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\" ID=\"_resp-1\" Version=\"2.0\" IssueInstant=\"{instant}\"{in_response_to_attr}><saml:Issuer>https://idp.example.com/metadata</saml:Issuer><samlp:Status><samlp:StatusCode Value=\"urn:oasis:names:tc:SAML:2.0:status:Success\"/></samlp:Status><saml:Assertion ID=\"_assert-1\" Version=\"2.0\" IssueInstant=\"{instant}\"><saml:Issuer>https://idp.example.com/metadata</saml:Issuer><ds:Signature><ds:SignedInfo><ds:CanonicalizationMethod Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\"/><ds:SignatureMethod Algorithm=\"{signature_method}\"/><ds:Reference URI=\"#_assert-1\"><ds:Transforms><ds:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"/><ds:Transform Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\"/></ds:Transforms><ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/><ds:DigestValue>{digest_b64}</ds:DigestValue></ds:Reference></ds:SignedInfo><ds:SignatureValue>{signature_b64}</ds:SignatureValue></ds:Signature><saml:Subject><saml:NameID>alice-subject</saml:NameID></saml:Subject><saml:Conditions NotBefore=\"{not_before_ts}\" NotOnOrAfter=\"{not_on_or_after_ts}\"><saml:AudienceRestriction><saml:Audience>{audience}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:AttributeStatement><saml:Attribute Name=\"email\"><saml:AttributeValue>alice@example.com</saml:AttributeValue></saml:Attribute><saml:Attribute Name=\"uid\"><saml:AttributeValue>alice</saml:AttributeValue></saml:Attribute></saml:AttributeStatement></saml:Assertion></samlp:Response>"
        )
    }

    fn signed_saml_response(
        not_before: i64,
        not_on_or_after: i64,
        audience: &str,
        in_response_to: Option<&str>,
    ) -> String {
        let method = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
        // Pass 1: digest over the assertion (signature child skipped).
        let placeholder = saml_response_xml(
            not_before,
            not_on_or_after,
            audience,
            in_response_to,
            "",
            "",
            method,
        );
        let tree = parse_xml_tree(&placeholder).must();
        let (assertion, assertion_scope) = find_with_scope(&tree, &HashMap::new(), "Assertion").must();
        let mut canonical_assertion = String::new();
        canonicalize_element(
            assertion,
            &assertion_scope,
            &HashMap::new(),
            true,
            &mut canonical_assertion,
        );
        let digest_b64 = STANDARD.encode(Sha256::digest(canonical_assertion.as_bytes()));

        // Pass 2: signature over the canonical SignedInfo.
        let with_digest = saml_response_xml(
            not_before,
            not_on_or_after,
            audience,
            in_response_to,
            &digest_b64,
            "",
            method,
        );
        let tree = parse_xml_tree(&with_digest).must();
        let (signed_info, signed_info_scope) =
            find_with_scope(&tree, &HashMap::new(), "SignedInfo").must();
        let mut canonical_info = String::new();
        canonicalize_element(
            signed_info,
            &signed_info_scope,
            &HashMap::new(),
            false,
            &mut canonical_info,
        );
        let key_der = pem_der(SAML_TEST_KEY_PEM);
        let keypair = ring::signature::RsaKeyPair::from_pkcs8(&key_der).must();
        let rng = ring::rand::SystemRandom::new();
        let mut sig = vec![0u8; keypair.public().modulus_len()];
        keypair
            .sign(
                &ring::signature::RSA_PKCS1_SHA256,
                &rng,
                canonical_info.as_bytes(),
                &mut sig,
            )
            .must();
        let signature_b64 = STANDARD.encode(&sig);
        saml_response_xml(
            not_before,
            not_on_or_after,
            audience,
            in_response_to,
            &digest_b64,
            &signature_b64,
            method,
        )
    }

    fn encode_saml_response(xml: &str) -> String {
        STANDARD.encode(xml.as_bytes())
    }

    #[test]
    fn saml_redirect_contains_deflated_request() {
        let provider = saml_provider();
        let url = saml_redirect_url(&provider, "_req1", "2026-01-01T00:00:00Z", "relay").must();
        assert!(url.starts_with("https://idp.example.com/sso?SAMLRequest="));
        assert!(url.contains("RelayState=relay"));

        let query = url.split_once("SAMLRequest=").must().1;
        let encoded = query.split('&').next().must();
        let decoded = urlencoding::decode(encoded).must();
        let compressed = STANDARD.decode(decoded.as_bytes()).must();
        let mut decoder = flate2::read::DeflateDecoder::new(compressed.as_slice());
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut decoder, &mut xml).must();
        assert!(xml.contains("<samlp:AuthnRequest"));
        assert!(xml.contains("ID=\"_req1\""));
        assert!(xml.contains("AssertionConsumerServiceURL=\"https://pbx.example.com/login/saml/corp/acs\""));
    }

    #[test]
    fn saml_signed_response_validates_and_extracts_identity() {
        let provider = saml_provider();
        let now = 1_800_000_000;
        let xml = signed_saml_response(
            now - 30,
            now + 300,
            "https://pbx.example.com/saml/metadata",
            Some("_req-1"),
        );
        let identity = validate_saml_response(
            &provider,
            &encode_saml_response(&xml),
            Some("_req-1"),
            now,
        )
        .must();
        assert_eq!(identity.subject, "alice-subject");
        assert_eq!(identity.username.as_deref(), Some("alice"));
        assert_eq!(identity.email.as_deref(), Some("alice@example.com"));
    }

    #[test]
    fn saml_rejects_tampered_expired_wrong_audience_and_sha1() {
        let provider = saml_provider();
        let now = 1_800_000_000;
        let valid = signed_saml_response(
            now - 30,
            now + 300,
            "https://pbx.example.com/saml/metadata",
            Some("_req-1"),
        );

        // Tampered assertion payload breaks the digest.
        let tampered = valid.replace("alice@example.com", "mallory@example.com");
        assert!(
            validate_saml_response(&provider, &encode_saml_response(&tampered), Some("_req-1"), now)
                .is_err()
        );
        // Wrong InResponseTo.
        assert!(
            validate_saml_response(&provider, &encode_saml_response(&valid), Some("_other"), now)
                .is_err()
        );
        // Expired assertion.
        let expired = signed_saml_response(
            now - 900,
            now - 600,
            "https://pbx.example.com/saml/metadata",
            Some("_req-1"),
        );
        assert!(
            validate_saml_response(&provider, &encode_saml_response(&expired), Some("_req-1"), now)
                .is_err()
        );
        // Audience mismatch.
        let wrong_audience = signed_saml_response(
            now - 30,
            now + 300,
            "https://other.example.com",
            Some("_req-1"),
        );
        assert!(
            validate_saml_response(
                &provider,
                &encode_saml_response(&wrong_audience),
                Some("_req-1"),
                now
            )
            .is_err()
        );
        // SHA-1 signature method is rejected.
        let sha1_xml = saml_response_xml(
            now - 30,
            now + 300,
            "https://pbx.example.com/saml/metadata",
            Some("_req-1"),
            "",
            "",
            "http://www.w3.org/2000/09/xmldsig#rsa-sha1",
        );
        assert!(
            validate_saml_response(
                &provider,
                &encode_saml_response(&sha1_xml),
                Some("_req-1"),
                now
            )
            .is_err()
        );
        // Wrong certificate fails signature verification.
        let mut other = saml_provider();
        other.idp_x509_cert = include_str!("../../tests/fixtures/oidc_test_rsa_pkcs8.b64").to_string();
        assert!(
            validate_saml_response(&other, &encode_saml_response(&valid), Some("_req-1"), now)
                .is_err()
        );
        // Unsigned response is rejected.
        let unsigned = saml_response_xml(
            now - 30,
            now + 300,
            "https://pbx.example.com/saml/metadata",
            Some("_req-1"),
            "",
            "",
            "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256",
        );
        assert!(
            validate_saml_response(
                &provider,
                &encode_saml_response(&unsigned),
                Some("_req-1"),
                now
            )
            .is_err()
        );
    }
}
