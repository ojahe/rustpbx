use super::*;

/// Default AMI HTTP endpoint path.
pub const DEFAULT_AMI_PATH: &str = "/ami/v1";
/// Default SIP-over-WebSocket handler path.
pub const DEFAULT_WS_PATH: &str = "/ws";
/// Default ICE servers endpoint path.
pub const DEFAULT_ICE_SERVERS_PATH: &str = "/iceservers";
/// Default IVR editor mode.
pub const DEFAULT_IVR_MODE: &str = "tree";
/// Product brand name.
pub const BRAND_NAME: &str = "RustPBX";

/// Encoding of passwords minted for shared-secret (TURN REST) entries.
/// - `Base64` (default): padded Base64 over HMAC-SHA1, as issued by coturn.
/// - `Hex`: lowercase hex over the same digest, as verified by miuturn's
///   short-term credential manager.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CredentialEncoding {
    #[default]
    Base64,
    Hex,
}

/// An ICE server with optional settings for issuing temporary browser credentials.
#[derive(Clone, Deserialize, Serialize)]
pub struct IceServerConfig {
    #[serde(flatten)]
    pub server: IceServer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secrete: Option<String>,
    /// Temporary credential lifetime in seconds; defaults to one hour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime: Option<u64>,
    /// Encoding of the minted TURN REST password; defaults to Base64
    /// (coturn-compatible). Use `hex` when the TURN server is miuturn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<CredentialEncoding>,
}

impl std::fmt::Debug for IceServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IceServerConfig")
            .field("server", &self.server)
            .field("secrete", &self.secrete.as_ref().map(|_| "[redacted]"))
            .field("lifetime", &self.lifetime)
            .field("encoding", &self.encoding)
            .finish()
    }
}

/// Resolve browser ICE configuration from ICE server entries at the given
/// Unix time (seconds). Static entries are preserved; shared-secret TURN
/// credentials are minted per call and never cached server-side.
pub fn mint_ice_servers(entries: &[IceServerConfig], now: u64) -> Result<Vec<IceServer>> {
    let mut servers = Vec::new();
    for entry in entries {
        let Some(secret) = &entry.secrete else {
            servers.push(entry.server.clone());
            continue;
        };
        use hmac::{Hmac, KeyInit, Mac};

        let turn = &entry.server;
        let user = turn.username.as_deref().unwrap_or("rustpbx");
        let lifetime = entry.lifetime.unwrap_or(3600);
        anyhow::ensure!(!secret.is_empty(), "ice_servers.secrete must not be empty");
        anyhow::ensure!(
            turn.credential.is_none(),
            "ice_servers cannot combine secrete and credential"
        );
        anyhow::ensure!(
            turn.credential_type == rustrtc::IceCredentialType::Password,
            "ice_servers.secrete requires password credentials"
        );
        anyhow::ensure!(
            !turn.urls.is_empty()
                && turn.urls.iter().all(|url| {
                    url.strip_prefix("turn:")
                        .or_else(|| url.strip_prefix("turns:"))
                        .is_some_and(|host| !host.is_empty())
                }),
            "ice_servers with secrete must contain TURN URLs"
        );
        anyhow::ensure!(
            !user.is_empty() && !user.contains(':'),
            "ice_servers with secrete require a nonempty username suffix without a colon"
        );
        anyhow::ensure!(lifetime > 0, "ice_servers.lifetime must be positive");
        let expires = now
            .checked_add(lifetime)
            .ok_or_else(|| anyhow::anyhow!("ice_servers.lifetime overflows expiry"))?;
        let username = format!("{}:{}", expires, user);
        let mut mac = Hmac::<sha1::Sha1>::new_from_slice(secret.as_bytes())?;
        mac.update(username.as_bytes());
        let digest = mac.finalize().into_bytes();
        // TURN REST passwords use standard padded Base64, as in coturn;
        // miuturn's short-term credential manager instead verifies hex.
        let credential = match entry.encoding.unwrap_or_default() {
            CredentialEncoding::Base64 => {
                use base64::{Engine as _, engine::general_purpose::STANDARD};
                STANDARD.encode(digest)
            }
            CredentialEncoding::Hex => hex::encode(digest),
        };
        servers.push(turn.clone().with_credential(username, credential));
    }
    Ok(servers)
}

#[derive(Parser, Debug)]
#[command(version)]
pub struct Cli {
    #[clap(long, default_value = "rustpbx.toml")]
    pub conf: Option<String>,
}

pub fn default_config_recorder_path() -> String {
    #[cfg(target_os = "windows")]
    return "./config/recorders".to_string();
    #[cfg(not(target_os = "windows"))]
    return "./config/recorders".to_string();
}

pub fn default_config_http_addr() -> String {
    "0.0.0.0:8080".to_string()
}
pub fn default_ami_config() -> Option<AmiConfig> {
    Some(AmiConfig::default())
}
pub fn default_database_url() -> String {
    "sqlite://rustpbx.sqlite3".to_string()
}

pub fn default_console_session_secret() -> String {
    rsipstack::transaction::random_text(32)
}

pub fn default_console_base_path() -> String {
    "/console".to_string()
}

pub fn default_console_api_prefix() -> String {
    "/api".to_string()
}

pub fn default_config_rtp_start_port() -> Option<u16> {
    Some(12000)
}

pub fn default_config_rtp_end_port() -> Option<u16> {
    Some(42000)
}

pub fn default_config_webrtc_start_port() -> Option<u16> {
    Some(30000)
}

pub fn default_config_webrtc_end_port() -> Option<u16> {
    Some(60000)
}

pub fn default_useragent() -> Option<String> {
    Some(crate::version::get_useragent())
}

pub fn default_ua_block_scanners() -> bool {
    true
}

pub fn default_nat_fix() -> bool {
    true
}

pub fn default_callid_suffix() -> Option<String> {
    Some("miuda.ai".to_string())
}

pub fn default_session_id_length() -> usize {
    // Historical default: UUID v4 simple form (32 hex chars).
    crate::call::session_id::LENGTH_MAX
}

pub fn default_session_id_inherit_callid() -> bool {
    true
}

pub fn default_session_id_live_reentry_adopt() -> bool {
    true
}

pub fn default_user_backends() -> Vec<UserBackendConfig> {
    vec![UserBackendConfig::default()]
}

pub fn default_enable_latching() -> bool {
    true
}

pub fn default_latching_probation_max_packets() -> Option<u8> {
    Some(6)
}

pub fn default_rtp_timeout() -> Option<u64> {
    Some(60)
}

pub fn default_generated_config_dir() -> String {
    "./config".to_string()
}

