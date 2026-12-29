use super::*;

/// OIDC identity provider for console login (`[[console.oidc_providers]]`).
///
/// The authorization-code flow uses PKCE (S256), a per-login nonce and a
/// signed stateless state envelope stored in a short-lived cookie. ID tokens
/// are verified against the provider JWKS (RS256) or client secret (HS256).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OidcProviderConfig {
    /// Display name (and fallback URL alias).
    #[serde(default)]
    pub name: String,
    /// URL alias used in `/login/oidc/{alias}`. Defaults to `name` when empty.
    #[serde(default)]
    pub alias: String,
    /// Providers only mount when enabled.
    #[serde(default)]
    pub enabled: bool,
    /// Expected `iss` claim and issuer identifier.
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    #[serde(default)]
    pub authorization_endpoint: String,
    #[serde(default)]
    pub token_endpoint: String,
    #[serde(default)]
    pub jwks_uri: Option<String>,
    /// Redirect URI registered at the IdP (this server's callback URL).
    #[serde(default)]
    pub redirect_uri: String,
    #[serde(default = "default_oidc_scopes")]
    pub scopes: String,
    /// Claim carrying the desired username; falls back to `preferred_username`.
    #[serde(default = "default_oidc_username_claim")]
    pub username_claim: String,
    /// Create a local console account on first federated login (no roles).
    #[serde(default)]
    pub auto_provision: bool,
    /// Tenant assigned to auto-provisioned accounts (default: platform tenant).
    #[serde(default)]
    pub default_tenant_id: Option<i64>,
    /// Clock skew tolerance for `exp`/`nbf` (seconds). Default 60.
    #[serde(default)]
    pub clock_skew_secs: Option<i64>,
}

/// SAML 2.0 identity provider for console login (`[[console.saml_providers]]`).
///
/// SP-initiated HTTP-Redirect binding; the POSTed assertion must carry an
/// enveloped RSA-SHA256 signature with a SHA-256 reference digest over the
/// assertion.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SamlProviderConfig {
    /// Display name (and fallback URL alias).
    #[serde(default)]
    pub name: String,
    /// URL alias used in `/login/saml/{alias}`. Defaults to `name` when empty.
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub enabled: bool,
    /// IdP single sign-on endpoint (HTTP-Redirect binding).
    #[serde(default)]
    pub idp_sso_url: String,
    /// Expected assertion/response `Issuer`. Optional in dev setups.
    #[serde(default)]
    pub idp_entity_id: Option<String>,
    /// This SP's entity id (expected `Audience`).
    #[serde(default)]
    pub sp_entity_id: String,
    /// Assertion Consumer Service URL (this server's `/login/saml/{alias}/acs`).
    #[serde(default)]
    pub acs_url: String,
    /// IdP X.509 certificate (PEM or base64 DER) used to verify signatures.
    #[serde(default)]
    pub idp_x509_cert: String,
    /// Attribute carrying the user's e-mail address. Default `email`.
    #[serde(default = "default_saml_email_attribute")]
    pub email_attribute: String,
    /// Attribute carrying the desired username. Default `uid`.
    #[serde(default = "default_saml_username_attribute")]
    pub username_attribute: String,
    /// Create a local console account on first federated login (no roles).
    #[serde(default)]
    pub auto_provision: bool,
    /// Tenant assigned to auto-provisioned accounts (default: platform tenant).
    #[serde(default)]
    pub default_tenant_id: Option<i64>,
}

pub fn default_oidc_scopes() -> String {
    "openid email profile".to_string()
}

pub fn default_oidc_username_claim() -> String {
    "preferred_username".to_string()
}

pub fn default_saml_email_attribute() -> String {
    "email".to_string()
}

pub fn default_saml_username_attribute() -> String {
    "uid".to_string()
}
