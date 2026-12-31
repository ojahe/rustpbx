use crate::{app::AppState, config::Config};
use serde::Serialize;
use std::{
    collections::HashSet,
    net::{IpAddr, SocketAddr},
};
use tokio::net::{TcpListener, UdpSocket};

#[derive(Debug, Serialize)]
pub struct PreflightIssue {
    pub field: String,
    pub message: String,
}

#[derive(Debug)]
pub struct PreflightError {
    pub issues: Vec<PreflightIssue>,
}

impl PreflightError {
    pub fn new(issues: Vec<PreflightIssue>) -> Self {
        Self { issues }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum SocketKind {
    Tcp,
    Udp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PortKey {
    kind: SocketKind,
    port: u16,
}

struct BindTarget {
    field: String,
    addr: SocketAddr,
    kind: SocketKind,
}

pub async fn validate_reload(state: &AppState, proposed: &Config) -> Result<(), PreflightError> {
    let mut issues = Vec::new();

    #[cfg(feature = "console")]
    {
        let console_running = state.console.is_some() || state.config().console.is_some();
        if console_running && proposed.console.is_none() {
            issues.push(PreflightIssue {
                field: "console".to_string(),
                message: "Reload would disable the console (`console` section missing). Please keep it enabled while reloading from the UI.".to_string(),
            });
        }
    }

    let current_config = state.config().as_ref();
    let current_ports = current_port_keys(current_config);

    let (targets, mut parse_issues) = bind_targets(proposed);
    issues.append(&mut parse_issues);
    append_config_validation_issues(proposed, &mut issues);

    issues.append(&mut check_bind_targets(targets, &current_ports).await);

    if issues.is_empty() {
        Ok(())
    } else {
        Err(PreflightError::new(issues))
    }
}

pub async fn validate_start(config: &Config) -> Result<(), PreflightError> {
    let mut issues = Vec::new();

    let (targets, mut parse_issues) = bind_targets(config);
    issues.append(&mut parse_issues);
    append_config_validation_issues(config, &mut issues);

    let current_ports = HashSet::new();
    issues.append(&mut check_bind_targets(targets, &current_ports).await);

    // Rolling handover: the predecessor's loopback listener port must be
    // bindable at handover time. A plain TCP probe now catches collisions
    // with other nodes/containers early instead of failing the handover
    // mid-drain (which falls back to a plain drain — safe, but the rolling
    // window is silently lost).
    if let Some(rolling) = &config.rolling
        && rolling.enabled
    {
        let addr = SocketAddr::from(([127, 0, 0, 1], rolling.predecessor_port));
        match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => drop(l),
            Err(e) => issues.push(PreflightIssue {
                field: "rolling.predecessor_port".to_string(),
                message: format!(
                    "predecessor port {} unavailable: {e} — pick a port that no \
                     other node/container on this host uses (handover will fall \
                     back to a plain drain)",
                    addr
                ),
            }),
        }
    }

    if issues.is_empty() {
        Ok(())
    } else {
        Err(PreflightError::new(issues))
    }
}

/// Collect startup/reload-blocking configuration validation issues (e.g.
/// malformed `[retention]`). Kept separate so both entry points agree.
fn append_config_validation_issues(config: &Config, issues: &mut Vec<PreflightIssue>) {
    if let Some(retention) = config.retention.as_ref()
        && let Err(message) = retention.validate()
    {
        issues.push(PreflightIssue {
            field: "retention".to_string(),
            message,
        });
    }
}

/// Advisory production-hardening checks run at startup.
///
/// Unlike [`validate_start`] these never abort boot: they flag insecure or
/// incomplete settings (placeholder / weak secrets, development toggles,
/// cleartext cookies on non-loopback listeners) so operators see them in the
/// startup log and in `check-config` output. Secret fields themselves can be
/// injected via `env:VAR` / `file:/path` references (see
/// [`crate::config::resolve_secret`]).
pub fn production_config_warnings(config: &Config) -> Vec<PreflightIssue> {
    let mut issues = Vec::new();

    #[cfg(feature = "console")]
    if let Some(console) = config.console.as_ref() {
        if crate::config::secret_is_weak(&console.session_secret, 24) {
            issues.push(PreflightIssue {
                field: "console.session_secret".to_string(),
                message: "console session secret is empty, a placeholder, or shorter than 24 \
                          characters; use a random 32+ byte value via `env:` or `file:` reference"
                    .to_string(),
            });
        }
        for (idx, token) in console.api_tokens.iter().enumerate() {
            if crate::config::secret_is_weak(&token.token, 16) {
                issues.push(PreflightIssue {
                    field: format!("console.api_tokens[{idx}].token"),
                    message: "API token is empty, a placeholder, or shorter than 16 characters; \
                              rotate to a long random value"
                        .to_string(),
                });
            }
        }
        for (idx, token) in console.control_bootstrap_tokens.iter().enumerate() {
            if crate::config::secret_is_weak(&token.token, 16) {
                issues.push(PreflightIssue {
                    field: format!("console.control_bootstrap_tokens[{idx}].token"),
                    message: "control-plane bootstrap token is empty, a placeholder, or shorter \
                              than 16 characters; replace it and rotate via the control API"
                        .to_string(),
                });
            }
        }
        for (idx, provider) in console.oidc_providers.iter().enumerate() {
            if provider.enabled && crate::config::secret_is_weak(&provider.client_secret, 16) {
                issues.push(PreflightIssue {
                    field: format!("console.oidc_providers[{idx}].client_secret"),
                    message: "enabled OIDC provider has a weak or placeholder client secret"
                        .to_string(),
                });
            }
        }
        if console.expose_reset_link_dev {
            issues.push(PreflightIssue {
                field: "console.expose_reset_link_dev".to_string(),
                message: "development password-reset link exposure is enabled; disable it in \
                          production"
                    .to_string(),
            });
        }
        if let Some(password) = console.bootstrap_admin_password.as_deref()
            && password_is_weak(password, 12)
        {
            issues.push(PreflightIssue {
                field: "console.bootstrap_admin_password".to_string(),
                message: "bootstrap admin password is empty, a common/placeholder value, or \
                          shorter than 12 characters; remove it from the config after the first \
                          start, or inject a strong value via `env:` / `file:` reference"
                    .to_string(),
            });
        }
        if !console.secure_cookie
            && config.https_addr.is_none()
            && !http_addr_is_loopback(&config.http_addr)
        {
            issues.push(PreflightIssue {
                field: "console.secure_cookie".to_string(),
                message: "console is served over plain HTTP on a non-loopback address with \
                          `secure_cookie = false`; terminate TLS or enable `secure_cookie`"
                    .to_string(),
            });
        }
    }

    if let Some(ai) = config.ai.as_ref() {
        for (idx, provider) in ai.llm_providers.iter().enumerate() {
            if let Some(key) = provider.api_key.as_deref()
                && crate::config::secret_is_weak(key, 16)
            {
                issues.push(PreflightIssue {
                    field: format!("ai.llm_providers[{idx}].api_key"),
                    message: "LLM provider API key is empty, a placeholder, or too short"
                        .to_string(),
                });
            }
        }
        for (idx, provider) in ai.stt_providers.iter().enumerate() {
            if let Some(key) = provider.api_key.as_deref()
                && crate::config::secret_is_weak(key, 16)
            {
                issues.push(PreflightIssue {
                    field: format!("ai.stt_providers[{idx}].api_key"),
                    message: "STT provider API key is empty, a placeholder, or too short"
                        .to_string(),
                });
            }
        }
        for (idx, provider) in ai.tts_providers.iter().enumerate() {
            if let Some(key) = provider.api_key.as_deref()
                && crate::config::secret_is_weak(key, 16)
            {
                issues.push(PreflightIssue {
                    field: format!("ai.tts_providers[{idx}].api_key"),
                    message: "TTS provider API key is empty, a placeholder, or too short"
                        .to_string(),
                });
            }
        }
    }

    if let Some(entries) = config.ice_servers.as_ref() {
        for (idx, entry) in entries.iter().enumerate() {
            if let Some(secret) = entry.secrete.as_deref()
                && crate::config::secret_is_weak(secret, 16)
            {
                issues.push(PreflightIssue {
                    field: format!("ice_servers[{idx}].secrete"),
                    message: "TURN shared secret is empty, a placeholder, or too short"
                        .to_string(),
                });
            }
            if let Some(credential) = entry.server.credential.as_deref()
                && crate::config::secret_is_weak(credential, 8)
            {
                issues.push(PreflightIssue {
                    field: format!("ice_servers[{idx}].credential"),
                    message: "ICE server credential is empty, a placeholder, or too short"
                        .to_string(),
                });
            }
        }
    }

    if let Some(presets) = config.realtime.as_ref() {
        for (idx, preset) in presets.iter().enumerate() {
            if let Some(key) = preset.api_key.as_deref()
                && crate::config::secret_is_weak(key, 16)
            {
                issues.push(PreflightIssue {
                    field: format!("realtime[{idx}].api_key"),
                    message: "realtime preset API key is empty, a placeholder, or too short"
                        .to_string(),
                });
            }
        }
    }

    for (name, trunk) in config.proxy.trunks.iter() {
        if let Some(password) = trunk.password.as_deref()
            && crate::config::looks_like_placeholder_secret(password)
        {
            issues.push(PreflightIssue {
                field: format!("proxy.trunks.{name}.password"),
                message: "trunk password is empty or a placeholder; inject it via `env:` / \
                          `file:` reference"
                    .to_string(),
            });
        }
    }

    if let Some(rwi) = config.rwi.as_ref() {
        for (idx, token) in rwi.tokens.iter().enumerate() {
            if crate::config::secret_is_weak(&token.token, 16) {
                issues.push(PreflightIssue {
                    field: format!("rwi.tokens[{idx}].token"),
                    message: "RWI token is empty, a placeholder, or shorter than 16 characters"
                        .to_string(),
                });
            }
        }
    }

    if let Some(mail) = config.mail.as_ref() {
        if let Some(password) = mail.password.as_deref()
            && crate::config::looks_like_placeholder_secret(password)
        {
            issues.push(PreflightIssue {
                field: "mail.password".to_string(),
                message: "SMTP password is empty or a placeholder; inject it via `env:` / \
                          `file:` reference"
                    .to_string(),
            });
        }
    }

    for (backend_idx, backend) in config.proxy.user_backends.iter().enumerate() {
        let crate::config::UserBackendConfig::Memory { users: Some(users) } = backend else {
            continue;
        };
        for (user_idx, user) in users.iter().enumerate() {
            if !user.enabled {
                continue;
            }
            if let Some(password) = user.password.as_deref()
                && password_is_weak(password, 8)
            {
                issues.push(PreflightIssue {
                    field: format!("proxy.user_backends[{backend_idx}].users[{user_idx}].password"),
                    message: format!(
                        "memory SIP user `{}` has a weak or placeholder password; use a strong \
                         per-extension password or move users to the database backend",
                        user.username
                    ),
                });
            }
        }
    }

    issues
}

/// Passwords that show up in examples, tutorials, and default configs.
const COMMON_WEAK_PASSWORDS: &[&str] = &[
    "123456",
    "1234567",
    "12345678",
    "123456789",
    "1234567890",
    "password",
    "qwerty",
    "secret",
    "admin",
    "admin123",
    "admin123456",
    "changeme",
];

/// Advisory heuristic for user-facing passwords: placeholders, well-known
/// defaults, too-short values, and single-character-class strings (all digits
/// or all letters) are treated as weak.
fn password_is_weak(value: &str, min_len: usize) -> bool {
    let trimmed = value.trim();
    if crate::config::looks_like_placeholder_secret(trimmed) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if COMMON_WEAK_PASSWORDS.contains(&lower.as_str()) {
        return true;
    }
    if trimmed.chars().count() < min_len {
        return true;
    }
    let has_letter = trimmed.chars().any(|c| c.is_alphabetic());
    let has_non_letter = trimmed.chars().any(|c| !c.is_alphabetic());
    !(has_letter && has_non_letter)
}

fn http_addr_is_loopback(http_addr: &str) -> bool {
    let trimmed = http_addr.trim();
    if let Ok(addr) = trimmed.parse::<SocketAddr>() {
        return addr.ip().is_loopback();
    }
    if let Some((host, _)) = trimmed.rsplit_once(':') {
        let host = host.trim_matches(['[', ']']);
        if host.eq_ignore_ascii_case("localhost") {
            return true;
        }
        if let Ok(ip) = host.parse::<IpAddr>() {
            return ip.is_loopback();
        }
    }
    false
}

async fn check_bind_targets(
    targets: Vec<BindTarget>,
    skip_ports: &HashSet<PortKey>,
) -> Vec<PreflightIssue> {
    let mut issues = Vec::new();
    let mut tested = HashSet::new();

    for target in targets {
        let key = PortKey {
            kind: target.kind,
            port: target.addr.port(),
        };

        if skip_ports.contains(&key) {
            continue;
        }

        if !tested.insert((target.kind, target.addr)) {
            continue;
        }

        let result = match target.kind {
            SocketKind::Tcp => TcpListener::bind(target.addr).await.map(drop),
            SocketKind::Udp => UdpSocket::bind(target.addr).await.map(drop),
        };

        if let Err(err) = result {
            issues.push(PreflightIssue {
                field: target.field,
                message: format!("Address {} is unavailable ({})", target.addr, err),
            });
        }
    }

    issues
}

fn current_port_keys(config: &Config) -> HashSet<PortKey> {
    let mut set = HashSet::new();

    if let Ok(addr) = value_as_socket_addr("http_addr", &config.http_addr) {
        set.insert(PortKey {
            kind: SocketKind::Tcp,
            port: addr.port(),
        });
    }

    for port in config.proxy.all_udp_ports() {
        set.insert(PortKey {
            kind: SocketKind::Udp,
            port,
        });
    }
    insert_optional_port(&mut set, SocketKind::Tcp, config.proxy.tcp_port);
    insert_optional_port(&mut set, SocketKind::Tcp, config.proxy.tls_port);
    insert_optional_port(&mut set, SocketKind::Tcp, config.proxy.ws_port);
    set
}

fn insert_optional_port(target: &mut HashSet<PortKey>, kind: SocketKind, port: Option<u16>) {
    if let Some(port) = port {
        target.insert(PortKey { kind, port });
    }
}

fn bind_targets(config: &Config) -> (Vec<BindTarget>, Vec<PreflightIssue>) {
    let mut targets = Vec::new();
    let mut issues = Vec::new();

    match value_as_socket_addr("http_addr", &config.http_addr) {
        Ok(addr) => targets.push(BindTarget {
            field: "http_addr".to_string(),
            addr,
            kind: SocketKind::Tcp,
        }),
        Err(issue) => issues.push(issue),
    }

    match value_as_ip_addr("proxy.addr", &config.proxy.addr) {
        Ok(ip) => {
            for port in config.proxy.all_udp_ports() {
                targets.push(BindTarget {
                    field: "proxy.udp_ports".to_string(),
                    addr: SocketAddr::new(ip, port),
                    kind: SocketKind::Udp,
                });
            }
            push_target(
                &mut targets,
                "proxy.tcp_port",
                ip,
                config.proxy.tcp_port,
                SocketKind::Tcp,
            );
            push_target(
                &mut targets,
                "proxy.tls_port",
                ip,
                config.proxy.tls_port,
                SocketKind::Tcp,
            );
            push_target(
                &mut targets,
                "proxy.ws_port",
                ip,
                config.proxy.ws_port,
                SocketKind::Tcp,
            );
        }
        Err(issue) => issues.push(issue),
    }

    (targets, issues)
}

fn push_target(
    targets: &mut Vec<BindTarget>,
    field: &str,
    ip: IpAddr,
    port: Option<u16>,
    kind: SocketKind,
) {
    if let Some(port) = port {
        targets.push(BindTarget {
            field: field.to_string(),
            addr: SocketAddr::new(ip, port),
            kind,
        });
    }
}

fn value_as_socket_addr(field: &str, value: &str) -> Result<SocketAddr, PreflightIssue> {
    value.parse::<SocketAddr>().map_err(|err| PreflightIssue {
        field: field.to_string(),
        message: format!("Invalid {} `{}` ({})", field, value, err),
    })
}

fn value_as_ip_addr(field: &str, value: &str) -> Result<IpAddr, PreflightIssue> {
    value.parse::<IpAddr>().map_err(|err| PreflightIssue {
        field: field.to_string(),
        message: format!("Invalid {} `{}` ({})", field, value, err),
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
    use crate::config::{AiConfig, LlmProviderConfig};

    #[cfg(feature = "console")]
    #[test]
    fn production_warnings_flag_weak_console_secret_and_dev_toggle() {
        let mut config = Config::default();
        config.console = Some(crate::config::ConsoleConfig::default());
        let console = config.console.as_mut().must();
        console.session_secret = "please_change_me_to_a_random_secret".to_string();
        console.expose_reset_link_dev = true;
        console.api_tokens = vec![crate::config::ApiTokenConfig {
            token: "short".to_string(),
            scopes: vec![],
        }];
        let fields: Vec<String> = production_config_warnings(&config)
            .into_iter()
            .map(|issue| issue.field)
            .collect();
        assert!(fields.contains(&"console.session_secret".to_string()), "{fields:?}");
        assert!(
            fields.contains(&"console.expose_reset_link_dev".to_string()),
            "{fields:?}"
        );
        assert!(
            fields.contains(&"console.api_tokens[0].token".to_string()),
            "{fields:?}"
        );
    }

    #[cfg(feature = "console")]
    #[test]
    fn production_warnings_accept_strong_console_secret_on_loopback() {
        let mut config = Config::default();
        config.http_addr = "127.0.0.1:8080".to_string();
        config.console = Some(crate::config::ConsoleConfig::default());
        let console = config.console.as_mut().must();
        console.session_secret = "0123456789abcdef0123456789abcdef".to_string();
        let warnings = production_config_warnings(&config);
        assert!(
            warnings
                .iter()
                .all(|issue| issue.field != "console.session_secret"),
            "{warnings:?}"
        );
        assert!(
            warnings
                .iter()
                .all(|issue| issue.field != "console.secure_cookie"),
            "{warnings:?}"
        );
    }

    #[test]
    fn production_warnings_flag_weak_ai_provider_key() {
        let mut config = Config::default();
        config.ai = Some(AiConfig {
            llm_providers: vec![LlmProviderConfig {
                name: "cloud".to_string(),
                kind: "openai".to_string(),
                base_url: String::new(),
                api_key: Some("replace-with-a-real-key".to_string()),
                model: String::new(),
                timeout_ms: 1000,
            }],
            ..Default::default()
        });
        let fields: Vec<String> = production_config_warnings(&config)
            .into_iter()
            .map(|issue| issue.field)
            .collect();
        assert!(
            fields.contains(&"ai.llm_providers[0].api_key".to_string()),
            "{fields:?}"
        );
    }

    #[test]
    fn production_warnings_flag_trunk_password_placeholder() {
        let raw = r#"
http_addr = "127.0.0.1:8088"

[proxy]
addr = "127.0.0.1"
udp_port = 15060

[proxy.trunks.carrier]
dest = "sip:carrier.example.com"
register_enabled = true
password = "change-me"
"#;
        let config: Config = match toml::from_str(raw) {
            Ok(config) => config,
            Err(error) => panic!("parse config: {error}"),
        };
        let fields: Vec<String> = production_config_warnings(&config)
            .into_iter()
            .map(|issue| issue.field)
            .collect();
        assert!(
            fields.contains(&"proxy.trunks.carrier.password".to_string()),
            "{fields:?}"
        );
    }

    #[cfg(feature = "console")]
    #[test]
    fn production_warnings_flag_weak_bootstrap_admin_password() {
        let mut config = Config::default();
        config.http_addr = "127.0.0.1:8088".to_string();
        config.console = Some(crate::config::ConsoleConfig::default());
        {
            let Some(console) = config.console.as_mut() else {
                panic!("console section");
            };
            console.bootstrap_admin_username = Some("admin".to_string());
            console.bootstrap_admin_password = Some("admin123456".to_string());
        }
        let fields: Vec<String> = production_config_warnings(&config)
            .into_iter()
            .map(|issue| issue.field)
            .collect();
        assert!(
            fields.contains(&"console.bootstrap_admin_password".to_string()),
            "{fields:?}"
        );

        let Some(console) = config.console.as_mut() else {
            panic!("console section");
        };
        console.bootstrap_admin_password = Some("Xk9#mQ2vLp7wRz4T".to_string());
        let fields: Vec<String> = production_config_warnings(&config)
            .into_iter()
            .map(|issue| issue.field)
            .collect();
        assert!(
            !fields.contains(&"console.bootstrap_admin_password".to_string()),
            "{fields:?}"
        );
    }

    #[test]
    fn production_warnings_flag_weak_memory_user_password() {
        let raw = r#"
http_addr = "127.0.0.1:8088"

[proxy]
addr = "127.0.0.1"
udp_port = 15060

[[proxy.user_backends]]
type = "memory"
users = [
    { username = "bob", password = "123456" },
    { username = "alice", password = "Tr0ub4dor&3x" },
]
"#;
        let config: Config = match toml::from_str(raw) {
            Ok(config) => config,
            Err(error) => panic!("parse config: {error}"),
        };
        let fields: Vec<String> = production_config_warnings(&config)
            .into_iter()
            .map(|issue| issue.field)
            .collect();
        assert!(
            fields.contains(&"proxy.user_backends[0].users[0].password".to_string()),
            "{fields:?}"
        );
        assert!(
            !fields.contains(&"proxy.user_backends[0].users[1].password".to_string()),
            "{fields:?}"
        );
    }
}
