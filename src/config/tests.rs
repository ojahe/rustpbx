use super::*;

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

    #[test]
    fn rolling_drain_reply_5xx_defaults_on_and_can_be_turned_off() {
        // Default: on (load balancers that probe with OPTIONS rely on it).
        assert!(RollingConfig::default().drain_reply_5xx);
        // (`[rolling]` is deserialized as this struct.)
        let cfg = toml::from_str::<RollingConfig>("enabled = true\n").must();
        assert!(cfg.drain_reply_5xx);
        // Explicit opt-out for nodes that nothing probes this way.
        let cfg = toml::from_str::<RollingConfig>("enabled = true\ndrain_reply_5xx = false\n")
            .must();
        assert!(!cfg.drain_reply_5xx);
    }

    #[test]
    fn console_acl_bootstrap_defaults_to_loopback_only() {
        let acl = ConsoleAclConfig::default();
        assert!(acl.bootstrap_allows("127.0.0.1".parse().must()));
        assert!(acl.bootstrap_allows("::1".parse().must()));
        assert!(!acl.bootstrap_allows("192.168.1.10".parse().must()));
        // Missing ConnectInfo leaves the 0.0.0.0 placeholder, which must not
        // pass the loopback default (fail-closed).
        assert!(!acl.bootstrap_allows("0.0.0.0".parse().must()));
    }

    #[test]
    fn console_acl_bootstrap_explicit_list_is_authoritative() {
        let acl = ConsoleAclConfig {
            bootstrap: Some(vec!["192.168.1.0/24".into(), "10.0.0.5".into()]),
            registration: None,
        };
        assert!(acl.bootstrap_allows("192.168.1.10".parse().must()));
        assert!(acl.bootstrap_allows("10.0.0.5".parse().must()));
        // An explicit list replaces the implicit loopback allowance.
        assert!(!acl.bootstrap_allows("127.0.0.1".parse().must()));
        assert!(!acl.bootstrap_allows("192.168.2.10".parse().must()));

        let any = ConsoleAclConfig {
            bootstrap: Some(vec!["*".into()]),
            registration: None,
        };
        assert!(any.bootstrap_allows("203.0.113.9".parse().must()));
    }

    #[test]
    fn console_acl_registration_unset_adds_no_restriction() {
        let acl = ConsoleAclConfig::default();
        assert!(acl.registration_allows("203.0.113.9".parse().must()));

        let gated = ConsoleAclConfig {
            bootstrap: None,
            registration: Some(vec!["10.0.0.0/8".into()]),
        };
        assert!(gated.registration_allows("10.1.2.3".parse().must()));
        assert!(!gated.registration_allows("192.168.1.10".parse().must()));
    }

    #[test]
    fn console_control_bootstrap_tokens_parse_from_toml() {
        let raw = r#"
[console]
base_path = "/console"

[[console.control_bootstrap_tokens]]
token = "boot-secret"
tenant_id = 1
name = "bootstrap"
scopes = ["tenant:read", "token:write"]
expires_at = 1798761600000

[[console.control_bootstrap_tokens]]
token = "org-secret"
tenant_id = 2
name = "org-bootstrap"
scopes = ["sipflow:read"]
tenant_name = "Acme"
"#;
        let doc: toml::Value = toml::from_str(raw).must();
        let console: ConsoleConfig = doc["console"].clone().try_into().must();
        assert_eq!(console.control_bootstrap_tokens.len(), 2);
        let first = &console.control_bootstrap_tokens[0];
        assert_eq!(first.token, "boot-secret");
        assert_eq!(first.tenant_id, 1);
        assert_eq!(first.name, "bootstrap");
        assert_eq!(first.scopes, vec!["tenant:read", "token:write"]);
        assert_eq!(first.expires_at, Some(1798761600000));
        assert!(first.tenant_name.is_none());
        let second = &console.control_bootstrap_tokens[1];
        assert_eq!(second.tenant_id, 2);
        assert_eq!(second.tenant_name.as_deref(), Some("Acme"));
        assert!(second.expires_at.is_none());

        let bare: ConsoleConfig = toml::from_str("").must();
        assert!(bare.control_bootstrap_tokens.is_empty());
    }

    #[test]
    fn console_acl_parses_from_toml() {
        let raw = r#"
[console]
base_path = "/console"

[console.acl]
bootstrap = ["192.168.1.0/24", "::1"]
registration = ["10.0.0.0/8"]
"#;
        let doc: toml::Value = toml::from_str(raw).must();
        let console: ConsoleConfig = doc["console"].clone().try_into().must();
        let acl = console.acl;
        assert!(acl.bootstrap_allows("192.168.1.10".parse().must()));
        assert!(acl.bootstrap_allows("::1".parse().must()));
        assert!(!acl.bootstrap_allows("127.0.0.1".parse().must()));
        assert!(!acl.bootstrap_allows("10.9.9.9".parse().must()));
        assert!(acl.registration_allows("10.9.9.9".parse().must()));
        assert!(!acl.registration_allows("192.168.1.10".parse().must()));

        // Without an [console.acl] section the bootstrap default stays
        // loopback-only and registration is unrestricted.
        let bare: ConsoleConfig = toml::from_str("").must();
        assert!(bare.acl.bootstrap_allows("127.0.0.1".parse().must()));
        assert!(!bare.acl.bootstrap_allows("192.168.1.10".parse().must()));
        assert!(bare.acl.registration_allows("192.168.1.10".parse().must()));
    }

    #[test]
    fn recording_policy_parses_sources_and_record_ringing() {
        let raw = r#"
[recording]
enabled = true
type = "s3"
bucket = "default-recordings"
endpoint = "http://minio:9000"
record_ringing = true

[recording.sources.agent]
bucket = "isc_sr"
endpoint = "https://v2-isc.example.com"
access_key = "ak"
secret_key = "sk"

[recording.sources.ivr]
bucket = "test1"

[recording.sources.ringing]
bucket = "test2"
"#;
        let doc: toml::Value = toml::from_str(raw).must();
        let policy: RecordingPolicy = doc["recording"].clone().try_into().must();
        assert!(policy.record_ringing_enabled());
        let sources = policy.sources.must();
        assert_eq!(sources.len(), 3);
        assert_eq!(sources["agent"].bucket, "isc_sr");
        assert_eq!(
            sources["agent"].endpoint.as_deref(),
            Some("https://v2-isc.example.com")
        );
        // bucket is required per entry; every other field is optional.
        assert_eq!(sources["ivr"].bucket, "test1");
        assert!(sources["ivr"].endpoint.is_none());
        assert_eq!(sources["ringing"].bucket, "test2");
    }

    #[test]
    fn addon_sections_parse_as_raw_toml() {
        let raw = r#"
http_addr = "127.0.0.1:8088"

[proxy]
addr = "127.0.0.1"
udp_port = 15060

[addons.fraud_guard]
enabled = true
daily_cap_usd = 500

[addons."with.dots"]
nested = { key = "value" }
"#;
        let config: Config = toml::from_str(raw).must();
        let section = config.addons.get("fraud_guard").must();
        assert_eq!(section.get("enabled"), Some(&toml::Value::Boolean(true)));
        assert_eq!(section.get("daily_cap_usd"), Some(&toml::Value::Integer(500)));
        assert!(config.addons.contains_key("with.dots"));
        assert!(config.addons.get("missing").is_none());
    }

    #[test]
    fn config_without_addon_sections_defaults_to_empty() {
        let config: Config = toml::from_str(
            "http_addr = \"127.0.0.1:8088\"\n[proxy]\naddr = \"127.0.0.1\"\nudp_port = 15060",
        )
        .must();
        assert!(config.addons.is_empty());
        assert!(Config::default().addons.is_empty());
    }

    #[test]
    fn recording_policy_without_new_fields_keeps_defaults() {
        let raw = r#"
[recording]
enabled = true
type = "s3"
bucket = "default-recordings"
"#;
        let doc: toml::Value = toml::from_str(raw).must();
        let policy: RecordingPolicy = doc["recording"].clone().try_into().must();
        // Unset flag → historical behavior (discard-on-answer, record option
        // gated); no sources → everything uploads to the main bucket.
        assert!(!policy.record_ringing_enabled());
        assert!(policy.sources.is_none());
    }

    #[test]
    fn auto_start_except_empty_covers_everything() {
        let policy = RecordingPolicy::default();
        assert!(policy.auto_start_covers_app(Some("ivr")));
        assert!(policy.auto_start_covers_app(Some("queue")));
        assert!(policy.auto_start_covers_app(None));
    }

    #[test]
    fn auto_start_except_ivr_exempts_only_ivr() {
        let policy = RecordingPolicy {
            auto_start_except: vec!["ivr".into()],
            ..Default::default()
        };
        // IVR-routed calls are exempt: the flow records via its smart-node
        // `record start` instead of a full-call auto recorder.
        assert!(!policy.auto_start_covers_app(Some("ivr")));
        assert!(!policy.auto_start_covers_app(Some("IVR")));
        assert!(!policy.auto_start_covers_app(Some(" ivr ")));
        // Non-application flows (plain dial / queue / bridge) stay covered.
        assert!(policy.auto_start_covers_app(None));
        assert!(policy.auto_start_covers_app(Some("queue")));
        assert!(policy.auto_start_covers_app(Some("voicemail")));
    }

    #[test]
    fn auto_start_except_can_list_multiple_apps() {
        let policy = RecordingPolicy {
            auto_start_except: vec!["ivr".into(), "queue".into()],
            ..Default::default()
        };
        assert!(!policy.auto_start_covers_app(Some("ivr")));
        assert!(!policy.auto_start_covers_app(Some("queue")));
        assert!(policy.auto_start_covers_app(Some("voicemail")));
        assert!(policy.auto_start_covers_app(None));
    }

    #[test]
    fn test_turn_rest_ice_servers_match_miuturn() {
        let config: Config = toml::from_str(
            r#"
            [[ice_servers]]
            urls = ["stun:stun.example.com:3478"]
            [[ice_servers]]
            urls = ["turn:turn.example.com:3478", "turns:turn.example.com:5349"]
            secrete = "interop-secret"
            [[ice_servers]]
            urls = ["turn:static.example.com:3478"]
            username = "static-user"
            credential = "static-password"
            [[ice_servers]]
            urls = ["turn:second.example.com:3478"]
            secrete = "second-secret"
            username = "agent"
            lifetime = 120
            [proxy]
            addr = "127.0.0.1"
        "#,
        )
        .must();
        let servers = config.browser_ice_servers(4_102_441_200).must();
        assert_eq!(servers.len(), 4);
        assert_eq!(
            servers[0],
            IceServer::new(vec!["stun:stun.example.com:3478".to_string()])
        );
        assert_eq!(
            servers[2],
            IceServer::new(vec!["turn:static.example.com:3478".to_string()])
                .with_credential("static-user", "static-password")
        );
        assert_eq!(
            servers[1].urls,
            vec!["turn:turn.example.com:3478", "turns:turn.example.com:5349"]
        );
        assert_eq!(servers[1].username.as_deref(), Some("4102444800:rustpbx"));
        // Independent HMAC-SHA1 test vector, also checked by miuturn's auth test.
        assert_eq!(
            servers[1].credential.as_deref(),
            Some("+dOIp7n9DHzIT8uNfVz8tNFZoLs=")
        );
        assert_eq!(servers[3].urls, vec!["turn:second.example.com:3478"]);
        assert_eq!(servers[3].username.as_deref(), Some("4102441320:agent"));
        assert_eq!(
            servers[3].credential.as_deref(),
            Some("N0aMpuJsuGx1vnor9b2IygKfbeE=")
        );
        assert_eq!(
            config.rtp_config().ice_servers,
            Some(vec![servers[0].clone(), servers[2].clone()])
        );
        let refreshed = config.browser_ice_servers(4_102_441_201).must();
        assert_eq!(refreshed[1].username.as_deref(), Some("4102444801:rustpbx"));
        assert_ne!(refreshed[1].credential, servers[1].credential);
        assert!(!format!("{:?}", config.ice_servers).contains("interop-secret"));
        assert!(!format!("{:?}", config.ice_servers).contains("second-secret"));

        let saved = toml::to_string(&config).must();
        assert!(!saved.contains("turn_rest"));
        let restored: Config = toml::from_str(&saved).must();
        assert_eq!(
            restored.browser_ice_servers(4_102_441_200).must(),
            servers
        );
    }

    #[test]
    fn test_turn_rest_static_ice_servers_unchanged() {
        let config = Config::default();
        assert!(config.browser_ice_servers(0).must().is_empty());
        assert!(config.rtp_config().ice_servers.is_none());
        let config: Config = toml::from_str(
            r#"
            [[ice_servers]]
            urls = ["stun:stun.example.com:3478"]
            [[ice_servers]]
            urls = ["turn:static.example.com:3478"]
            username = "user"
            credential = "password"
            credential_type = "oauth"
            [proxy]
            addr = "127.0.0.1"
        "#,
        )
        .must();
        let expected = vec![
            IceServer::new(vec!["stun:stun.example.com:3478".to_string()]),
            IceServer::new(vec!["turn:static.example.com:3478".to_string()])
                .with_credential("user", "password")
                .credential_type(rustrtc::IceCredentialType::Oauth),
        ];
        assert_eq!(config.browser_ice_servers(0).must(), expected);
        assert_eq!(config.rtp_config().ice_servers, Some(expected));
    }

    #[test]
    fn test_turn_rest_custom_lifetime_and_invalid_config() {
        let settings = r#"
            urls = ["turn:turn.example.com:3478"]
            secrete = "private-secret"
            username = "agent"
            lifetime = 120
        "#;
        let turn: IceServerConfig = toml::from_str(settings).must();
        let mut config = Config {
            ice_servers: Some(vec![turn]),
            ..Config::default()
        };
        assert_eq!(
            config.browser_ice_servers(1000).must()[0]
                .username
                .as_deref(),
            Some("1120:agent")
        );
        assert_eq!(config.rtp_config().ice_servers, Some(vec![]));
        assert!(config.browser_ice_servers(u64::MAX).is_err());
        for invalid_setting in [
            "secrete = ''",
            "urls = []",
            "urls = ['stun:example.com']",
            "urls = ['turn:']",
            "username = ''",
            "username = 'agent:extra'",
            "lifetime = 0",
            "credential = 'static-password'",
            "credential_type = 'oauth'",
        ] {
            let mut fields: toml::Table = toml::from_str(settings).must();
            fields.extend(toml::from_str::<toml::Table>(invalid_setting).must());
            config.ice_servers = Some(vec![fields.try_into().must()]);
            let error = config.browser_ice_servers(1000).unwrap_err().to_string();
            assert!(!error.contains("private-secret"));
        }
    }

    #[test]
    fn test_turn_rest_hex_encoding_matches_miuturn_short_term() {
        let settings = |encoding: &str| {
            format!(
                r#"
                urls = ["turn:turn.example.com:3478"]
                secrete = "interop-secret"
                username = "rustpbx"
                lifetime = 3600
                encoding = "{encoding}"
                "#
            )
        };
        // miuturn's ShortTermCredentialManager verifies lowercase-hex
        // HMAC-SHA1 passwords over the same digest that coturn-style Base64
        // entries carry (see test_turn_rest_ice_servers_match_miuturn).
        let hex_entry: IceServerConfig = toml::from_str(&settings("hex")).must();
        let servers = mint_ice_servers(&[hex_entry.clone()], 4_102_441_200).must();
        assert_eq!(servers[0].username.as_deref(), Some("4102444800:rustpbx"));
        assert_eq!(
            servers[0].credential.as_deref(),
            Some("f9d388a7b9fd0c7cc84fcb8d7d5cfcb4d159a0bb")
        );
        // Explicit Base64 stays equivalent to the no-encoding default.
        let base64_entry: IceServerConfig = toml::from_str(&settings("base64")).must();
        let default_entry = IceServerConfig {
            encoding: None,
            ..hex_entry.clone()
        };
        assert_eq!(
            mint_ice_servers(&[base64_entry], 4_102_441_200).must(),
            mint_ice_servers(&[default_entry], 4_102_441_200).must()
        );
        // The encoding survives a config roundtrip.
        let config = Config {
            ice_servers: Some(vec![hex_entry]),
            ..Config::default()
        };
        let saved = toml::to_string(&config).must();
        assert!(saved.contains("encoding = \"hex\""));
        let restored: Config = toml::from_str(&saved).must();
        assert_eq!(
            restored.browser_ice_servers(4_102_441_200).must(),
            config.browser_ice_servers(4_102_441_200).must()
        );
    }

    #[test]
    fn test_video_codecs_default_and_override() {
        let default_config: ProxyConfig = toml::from_str("addr = \"::\"").must();
        assert_eq!(default_config.video_codecs, vec!["H264", "VP8"]);

        let configured: ProxyConfig = toml::from_str(
            r#"
            addr = "::"
            video_codecs = ["H264", "VP8"]
            "#,
        )
        .must();
        assert_eq!(configured.video_codecs, vec!["H264", "VP8"]);

        // Pass-through codecs beyond the defaults: H265 / VP9 relay like
        // H264 / VP8 (name-matched negotiation, no transcoding).
        let extended: ProxyConfig = toml::from_str(
            r#"
            addr = "::"
            video_codecs = ["H264", "VP8", "H265", "VP9"]
            "#,
        )
        .must();
        assert_eq!(
            extended.video_codecs,
            vec!["H264", "VP8", "H265", "VP9"]
        );

        let unsupported = toml::from_str::<ProxyConfig>(
            r#"
            addr = "::"
            video_codecs = ["AV1"]
            "#,
        )
        .expect_err("unsupported video codec must fail configuration parsing");
        assert!(
            unsupported
                .to_string()
                .contains("supported codecs are H264, VP8, H265 and VP9")
        );
    }

    #[test]
    fn test_all_udp_ports_preserves_default_primary_port() {
        let config = ProxyConfig::default();

        assert_eq!(config.all_udp_ports(), vec![5060]);
    }

    #[test]
    fn test_recording_type_sipflow_and_file_media_helpers() {
        assert!(crate::config::RecordingType::Local.is_file_media());
        assert!(crate::config::RecordingType::Http.is_file_media());
        assert!(crate::config::RecordingType::S3.is_file_media());
        assert!(!crate::config::RecordingType::Sipflow.is_file_media());

        let policy: RecordingPolicy =
            toml::from_str("enabled = true\ntype = \"sipflow\"\n").must();
        assert_eq!(
            policy.effective_recording_type(),
            crate::config::RecordingType::Sipflow
        );
        assert!(!policy.uploads_recording());

        let policy: RecordingPolicy = toml::from_str("enabled = true\ntype = \"local\"\n").must();
        assert!(policy.uploads_recording());
        assert_eq!(
            policy.new_recording_config().recording_type,
            crate::config::RecordingType::Local
        );
    }

    #[test]
    fn test_all_udp_ports_is_empty_when_udp_configuration_is_omitted() {
        let config: ProxyConfig = toml::from_str(
            r#"
            addr = "::"
            tls_port = 5061
            "#,
        )
        .must();

        assert_eq!(config.udp_port, None);
        assert_eq!(config.udp_ports, None);
        assert!(config.all_udp_ports().is_empty());
    }

    #[test]
    fn test_all_udp_ports_uses_explicit_additional_ports_without_primary() {
        let mut config = ProxyConfig::default();
        config.udp_port = None;
        config.udp_ports = Some(vec![5062, 5064, 5062]);

        assert_eq!(config.all_udp_ports(), vec![5062, 5064]);
    }

    #[test]
    fn test_all_udp_ports_combines_primary_and_unique_additional_ports() {
        let mut config = ProxyConfig::default();
        config.udp_port = Some(5060);
        config.udp_ports = Some(vec![5060, 5062, 5064, 5062]);

        assert_eq!(config.all_udp_ports(), vec![5060, 5062, 5064]);
    }

    #[test]
    fn test_proxy_tls_ca_certificates_path_is_parsed() {
        let config: ProxyConfig = toml::from_str(
            r#"
            addr = "0.0.0.0"
            tls_port = 5061
            tls_ca_certificates = "/etc/ssl/certs/ca-certificates.crt"
            "#,
        )
        .must();

        assert_eq!(
            config.tls_ca_certificates.as_deref(),
            Some("/etc/ssl/certs/ca-certificates.crt")
        );
    }

    #[test]
    fn test_callrecord_batch_config() {
        let callrecord: CallRecordConfig = toml::from_str(
            r#"
            type = "http"
            url = "https://example.com/cdr"
            channel_capacity = 4096
            batch_size = 128
            "#,
        )
        .must();
        assert_eq!(callrecord.channel_capacity, 4096);
        assert_eq!(callrecord.batch_size, 128);
        assert!(matches!(
            callrecord.storage,
            CallRecordStorageConfig::Http { .. }
        ));

        let defaulted: CallRecordConfig = toml::from_str(
            r#"
            type = "local"
            root = "./cdr"
            "#,
        )
        .must();
        assert_eq!(
            defaulted.channel_capacity,
            DEFAULT_CALL_RECORD_CHANNEL_CAPACITY
        );
        assert_eq!(defaulted.batch_size, DEFAULT_CALL_RECORD_BATCH_SIZE);
    }

    #[test]
    fn test_full_config_parses_callrecord_s3() {
        let toml_str = r#"
            http_addr = "0.0.0.0:8080"

            [proxy]
            addr = "0.0.0.0"

            [callrecord]
            type = "s3"
            vendor = "aliyun"
            bucket = "my-bucket"
            region = "oss-cn-hangzhou"
            access_key = "ak"
            secret_key = "sk"
        "#;
        let config: Config = toml::from_str(toml_str).must();
        assert!(
            config.callrecord.is_some(),
            "callrecord should be Some when [callrecord] section is present"
        );
        assert!(matches!(
            config.callrecord.as_ref().must().storage,
            CallRecordStorageConfig::S3 { .. }
        ));
    }

    /// 排队/等坐席两段声音（产品 2026-11-14）：等待音优先
    /// `queue_hold_music`，其次 `hold_music`；只有坐席腿真的 180 时才换
    /// 成 `DEFAULT_QUEUE_HOLD_AUDIO` 回铃音（由 `queue_agent_ringback_enabled`
    /// 门控）——避免"排队"被听成"坐席在振铃"。
    #[test]
    fn queue_wait_music_defaults_to_the_builtin_loop_and_prefers_queue_hold() {
        // Unconfigured: the built-in piano loop, never the agent ringback.
        let mut p = ProxyConfig::default();
        assert_eq!(
            p.queue_wait_music().as_deref(),
            Some(crate::call::DEFAULT_QUEUE_WAIT_AUDIO)
        );
        assert_ne!(
            p.queue_wait_music().as_deref(),
            Some(crate::call::DEFAULT_QUEUE_HOLD_AUDIO)
        );
        // `hold_music` alone no longer leaks into the queue waiting audio.
        p.hold_music = Some("sounds/moh/hold.wav".into());
        assert_eq!(
            p.queue_wait_music().as_deref(),
            Some(crate::call::DEFAULT_QUEUE_WAIT_AUDIO)
        );
        // Explicit queue music wins.
        p.queue_hold_music = Some("sounds/moh/queue.wav".into());
        assert_eq!(p.queue_wait_music().as_deref(), Some("sounds/moh/queue.wav"));
        // The built-in file is shipped alongside the ringback.
        let builtin = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("config")
            .join(crate::call::DEFAULT_QUEUE_WAIT_AUDIO);
        assert!(
            builtin.is_file(),
            "missing built-in queue waiting music: {}",
            builtin.display()
        );
    }

    #[test]
    fn test_proxy_parses_global_audio_defaults() {
        let toml_str = r#"
            [proxy]
            addr = "0.0.0.0"
            hold_music = "sounds/hold.wav"
            queue_hold_music = "sounds/moh/kzmusic.wav"
            queue_transfer_prompt_enabled = false
            queue_comfort_prompt_enabled = false
            queue_busy_prompt_enabled = false
            queue_agent_ringback_enabled = true
            queue_no_answer_prompt_enabled = false
            voicemail_greeting = "sounds/voicemail/custom.wav"
        "#;
        let config: Config = toml::from_str(toml_str).must();
        assert_eq!(
            config.proxy.queue_hold_music.as_deref(),
            Some("sounds/moh/kzmusic.wav")
        );
        assert_eq!(
            config.proxy.voicemail_greeting.as_deref(),
            Some("sounds/voicemail/custom.wav")
        );
        assert_eq!(config.proxy.hold_music.as_deref(), Some("sounds/hold.wav"));
        assert!(!config.proxy.queue_transfer_prompt_enabled);
        assert!(!config.proxy.queue_comfort_prompt_enabled);
        assert!(!config.proxy.queue_busy_prompt_enabled);
        assert!(config.proxy.queue_agent_ringback_enabled);
        assert!(!config.proxy.queue_no_answer_prompt_enabled);

        // Unset keys stay None — old configs keep working unchanged.
        let empty: Config =
            toml::from_str("[proxy]\naddr = \"0.0.0.0\"\n").must();
        assert!(empty.proxy.queue_hold_music.is_none());
        assert!(empty.proxy.voicemail_greeting.is_none());
        assert!(empty.proxy.hold_music.is_none());
        assert!(empty.proxy.queue_transfer_prompt_enabled);
        assert!(empty.proxy.queue_comfort_prompt_enabled);
        assert!(empty.proxy.queue_busy_prompt_enabled);
        assert!(!empty.proxy.queue_agent_ringback_enabled);
        assert!(empty.proxy.queue_no_answer_prompt_enabled);
    }

    #[test]
    fn test_config_parses_s3_without_credentials_as_anonymous() {
        let toml_str = r#"
            http_addr = "0.0.0.0:8080"

            [proxy]
            addr = "0.0.0.0"

            [callrecord]
            type = "s3"
            vendor = "minio"
            bucket = "public"
            region = "us-east-1"
            endpoint = "http://127.0.0.1:9000"

            [recording]
            enabled = true
            type = "s3"
            vendor = "minio"
            bucket = "public"
            region = "us-east-1"
            endpoint = "http://127.0.0.1:9000"

            [sipflow]
            type = "local"
            root = "./sipflow"

            [sipflow.upload]
            type = "s3"
            vendor = "minio"
            bucket = "public"
            region = "us-east-1"
            endpoint = "http://127.0.0.1:9000"
            root = "sipflow"
        "#;
        let config: Config = toml::from_str(toml_str).must();

        let CallRecordStorageConfig::S3 {
            access_key,
            secret_key,
            ..
        } = &config.callrecord.must().storage
        else {
            panic!("expected s3 callrecord storage");
        };
        assert!(access_key.is_none());
        assert!(secret_key.is_none());

        let policy = config.recording.must();
        assert!(policy.access_key.is_none());
        assert!(policy.secret_key.is_none());

        let upload = match config.sipflow.must() {
            SipFlowConfig::Local { upload, .. } => upload,
            SipFlowConfig::Remote { .. } => panic!("expected local sipflow backend"),
        };
        let Some(SipFlowUploadConfig::S3 {
            access_key,
            secret_key,
            ..
        }) = upload
        else {
            panic!("expected s3 sipflow upload");
        };
        assert!(access_key.is_none());
        assert!(secret_key.is_none());
    }

    #[test]
    fn test_full_config_without_callrecord() {
        let toml_str = r#"
            http_addr = "0.0.0.0:8080"

            [proxy]
            addr = "0.0.0.0"
        "#;
        let config: Config = toml::from_str(toml_str).must();
        assert!(
            config.callrecord.is_none(),
            "callrecord should be None when [callrecord] section is absent"
        );
    }

    #[test]
    fn test_recording_signed_url_expiry_parsing() {
        // Explicit value parses and survives round-trip.
        let toml_str = r#"
            [proxy]
            addr = "0.0.0.0"

            [recording]
            enabled = true
            type = "s3"
            bucket = "my-bucket"
            region = "oss-cn-hangzhou"
            access_key = "ak"
            secret_key = "sk"
            endpoint = "https://oss-cn-hangzhou.aliyuncs.com"
            signed_url_expiry_secs = 3600
        "#;
        let config: Config = toml::from_str(toml_str).must();
        let policy = config.recording.must();
        assert_eq!(policy.signed_url_expiry_secs, Some(3600));
        assert_eq!(policy.effective_signed_url_expiry_secs(), 3600);

        // Absent value falls back to the 24h default.
        let config: Config =
            toml::from_str("[proxy]\naddr = \"0.0.0.0\"\n[recording]\nenabled = true\n")
                .must();
        let policy = config.recording.must();
        assert_eq!(policy.signed_url_expiry_secs, None);
        assert_eq!(policy.effective_signed_url_expiry_secs(), 86_400);

        // Values beyond the SigV4 7-day limit are clamped (90 days -> 7 days).
        let config: Config = toml::from_str(
            "[proxy]\naddr = \"0.0.0.0\"\n[recording]\nsigned_url_expiry_secs = 7776000\n", // 90 days
        )
        .must();
        let policy = config.recording.must();
        assert_eq!(
            policy.effective_signed_url_expiry_secs(),
            crate::storage::MAX_PRESIGN_EXPIRY_SECS
        );
    }

    #[test]
    fn test_recording_http_upload_scheme_fields() {
        let toml_str = r#"
            [proxy]
            addr = "0.0.0.0"

            [recording]
            enabled = true
            type = "http"
            url = "https://host/upload/{key}"
            file_field = "filecontent"
            file_name = "{key}"
            content_type = "application/octet-stream"
            fields = { call_id = "{call_id}" }
            response_url_path = "data.url"
            response_success = { path = "code", equals = 0 }
            connect_timeout_ms = 3000
            request_timeout_ms = 10000
        "#;
        let config: Config = toml::from_str(toml_str).must();
        let policy = config.recording.must();
        let http = policy.http_upload_config().must();
        assert_eq!(http.url, "https://host/upload/{key}");
        assert_eq!(http.file_field.as_deref(), Some("filecontent"));
        assert_eq!(http.file_name.as_deref(), Some("{key}"));
        assert_eq!(
            http.content_type.as_deref(),
            Some("application/octet-stream")
        );
        assert_eq!(http.response_url_path.as_deref(), Some("data.url"));
        assert_eq!(
            http.response_success
                .as_ref()
                .map(|rule| (rule.path.as_str(), rule.equals.clone())),
            Some(("code", serde_json::json!(0)))
        );
        assert_eq!(http.connect_timeout_ms, Some(3000));
        assert_eq!(http.request_timeout_ms, Some(10000));
    }

    #[test]
    fn test_recording_http_upload_defaults_preserve_wire_format() {
        let policy: RecordingPolicy =
            toml::from_str("enabled = true\ntype = \"http\"\nurl = \"http://host/recording\"\n")
                .must();
        let http = policy.http_upload_config().must();
        assert_eq!(http.file_field.as_deref(), Some("recording"));
        assert_eq!(http.content_type.as_deref(), Some("audio/wav"));
        assert!(http.body_field.is_none());
    }

    #[test]
    fn test_callrecord_http_upload_defaults_to_text_field() {
        let toml_str = r#"
            [proxy]
            addr = "0.0.0.0"

            [callrecord]
            type = "http"
            url = "http://crm/cdr-hook"
        "#;
        let config: Config = toml::from_str(toml_str).must();
        let callrecord = config.callrecord.must();
        let http = callrecord
            .storage
            .http_upload_config()
            .must();
        assert_eq!(http.url, "http://crm/cdr-hook");
        assert_eq!(http.body_field.as_deref(), Some("calllog.json"));
        assert!(http.file_field.is_none());
    }

    #[test]
    fn test_select_realm() {
        let mut config = ProxyConfig::default();
        config.realms = Some(vec!["example.com".to_string(), "test.com".to_string()]);

        // Exact match
        assert_eq!(config.select_realm("example.com"), "example.com");
        // Match with port (should return normalized/existing realm)
        assert_eq!(config.select_realm("example.com:5060"), "example.com");
        // Match with different port
        assert_eq!(config.select_realm("test.com:8888"), "test.com");
        // No match, return first realm if configured
        assert_eq!(config.select_realm("other.com"), "example.com");
        // No match with port, return first realm if configured
        assert_eq!(config.select_realm("other.com:5060"), "example.com");
    }

    #[test]
    fn test_session_timer_mode_defaults_to_supported_when_enabled() {
        #[derive(Deserialize)]
        struct SessionTimerWrapper {
            session_timer: bool,
            #[serde(default)]
            session_timer_always: bool,
        }

        let disabled: SessionTimerWrapper = toml::from_str("session_timer=false").must();
        assert!(!disabled.session_timer);
        assert!(!disabled.session_timer_always);

        let enabled: SessionTimerWrapper = toml::from_str("session_timer=true").must();
        assert!(enabled.session_timer);
        assert!(!enabled.session_timer_always);
    }

    #[test]
    fn test_session_timer_mode_defaults_to_supported() {
        // RFC 4028 session timer is ON by default (Supported mode): a silently
        // disconnected peer (e.g. WebRTC over WS closed without BYE) is detected
        // via the refresh/expiry cycle instead of leaking the session forever.
        let config = ProxyConfig::default();
        assert_eq!(config.session_timer_mode(), SessionTimerMode::Supported);
        assert_eq!(config.session_expires, Some(600));
    }

    #[test]
    fn test_session_timer_mode_uses_always_flag() {
        let mut config = ProxyConfig::default();

        // Default: timer on in Supported mode (off only when explicitly set).
        assert_eq!(config.session_timer_mode(), SessionTimerMode::Supported);

        config.session_timer_always = true;
        assert_eq!(config.session_timer_mode(), SessionTimerMode::Always);

        config.session_timer = false;
        assert_eq!(config.session_timer_mode(), SessionTimerMode::Off);
    }

    #[test]
    fn test_support_prack_defaults_off_and_deserializes() {
        assert!(!ProxyConfig::default().support_prack);

        let omitted: ProxyConfig = toml::from_str("addr = \"127.0.0.1\"").must();
        assert!(!omitted.support_prack);

        let enabled: ProxyConfig =
            toml::from_str("addr = \"127.0.0.1\"\nsupport_prack = true").must();
        assert!(enabled.support_prack);
    }

    #[test]
    fn test_rtp_config_uses_proxy_addr_for_bind_ip() {
        let mut config = Config::default();
        config.proxy.addr = "198.51.100.10".to_string();
        config.external_ip = Some("203.0.113.10".to_string());

        let rtp_config = config.rtp_config();

        assert_eq!(rtp_config.bind_ip.as_deref(), Some("198.51.100.10"));
        assert_eq!(rtp_config.external_ip.as_deref(), Some("203.0.113.10"));
    }

    /// `[media] ice_lite` is the global ICE-lite knob: absent → false
    /// (legacy behavior), `true` flows into the runtime RtpConfig that the
    /// proxy server consumes.
    #[test]
    fn test_media_ice_lite_flows_into_rtp_config() {
        let config: Config = toml::from_str(r#"proxy = { addr = "127.0.0.1" }"#).must();
        assert!(!config.rtp_config().ice_lite, "default must stay off");
        assert!(!config.rtp_config().quality_stats.enabled);

        let config: Config = toml::from_str(
            r#"
            proxy = { addr = "127.0.0.1" }
            [media]
            ice_lite = true
            [media.volume_stats]
            enabled = true
            [media.quality_stats]
            enabled = true
            sample_interval_ms = 500
            window_ms = 2000
            log_interval_ms = 2000
        "#,
        )
        .must();
        assert!(config.rtp_config().ice_lite);
        assert!(config.rtp_config().quality_stats.enabled);
        assert!(config.rtp_config().volume_stats.enabled);
        assert_eq!(config.rtp_config().quality_stats.sample_interval_ms, 500);
        assert!(
            toml::from_str::<Config>(
                r#"proxy={addr="127.0.0.1"}
            [media.quality_stats]
            sample_interval_ms=1
        "#
            )
            .is_err()
        );
    }

    #[test]
    fn test_cdr_rollup_interval_parsing() {
        let config: Config = toml::from_str(r#"proxy={addr="127.0.0.1"}"#).must();
        assert_eq!(config.cdr_rollup_interval, 300);
        let config: Config = toml::from_str(
            r#"cdr_rollup_interval = 0
            proxy={addr="127.0.0.1"}"#,
        )
        .must();
        assert_eq!(config.cdr_rollup_interval, 0);
    }

    /// Trunk-level override parsing: `ice_lite` is optional per trunk and
    /// serializes compactly (skipped) when absent.
    #[test]
    fn test_trunk_ice_lite_parsing() {
        let raw = r#"
            [teams]
            dest = "sip:pstn.teams.microsoft.com:5061"
            ice_lite = true
            [plain]
            dest = "sip:carrier.example.com"
        "#;
        let trunks: HashMap<String, crate::proxy::routing::TrunkConfig> =
            toml::from_str(raw).must();
        let teams = trunks.get("teams").must();
        assert_eq!(teams.ice_lite, Some(true));
        let plain = trunks.get("plain").must();
        assert_eq!(plain.ice_lite, None);
        let serialized = toml::to_string(plain).must();
        assert!(
            !serialized.contains("ice_lite"),
            "absent override must not serialize:\n{serialized}"
        );
    }

    #[test]
    fn test_network_profile_toml_roundtrip() {
        let raw = r#"
            proxy = { addr = "127.0.0.1" }
            default_network_profile = "wan"

            [[network_profile]]
            id = "wan"
            label = "Public WAN"
            external_ip = "203.0.113.10"
            sip_external_ip = "203.0.113.11"
            local_networks = ["10.0.0.0/8"]
            rtp_start_port = 12000
            rtp_end_port = 12010

            [[network_profile]]
            id = "overlay"
            external_ip = "100.64.0.5"
            bind_ip = "100.64.0.5"
        "#;
        let config: Config = toml::from_str(raw).must();
        assert_eq!(config.network_profiles.len(), 2);
        assert_eq!(config.default_network_profile_id(), "wan");
        assert_eq!(config.resolved_default_network_profile().id, "wan");
        let wan = config.network_profile("wan").must();
        assert_eq!(wan.external_ip.as_deref(), Some("203.0.113.10"));
        assert_eq!(
            wan.sip_contact_config().sip_external_ip.as_deref(),
            Some("203.0.113.11")
        );
        let overlay = config.network_profile("overlay").must();
        assert_eq!(
            overlay.effective_bind_ip("0.0.0.0", Some("192.168.1.5")),
            "100.64.0.5"
        );
        let no_bind = NetworkProfile {
            id: "x".to_string(),
            label: None,
            description: None,
            external_ip: None,
            auto_external_ip: None,
            sip_external_ip: None,
            auto_sip_external_ip: None,
            local_networks: vec![],
            contact_lan_use_bind: true,
            sip_contact_always_bind: false,
            bind_ip: None,
            rtp_start_port: None,
            rtp_end_port: None,
        };
        assert_eq!(
            no_bind.effective_bind_ip("10.0.0.1", Some("192.168.1.5")),
            "192.168.1.5"
        );
        assert_eq!(no_bind.effective_bind_ip("10.0.0.1", None), "10.0.0.1");
    }

    #[test]
    fn test_resolved_default_network_profile_when_empty() {
        let config = Config::default();
        let profile = config.resolved_default_network_profile();
        assert_eq!(profile.id, "default");
    }

    #[test]
    fn test_sip_contact_config_parses_local_networks() {
        let raw = r#"
            proxy = { addr = "127.0.0.1" }
            local_networks = ["192.168.50.0/24"]
            sip_external_ip = "203.0.113.20"
            contact_lan_use_bind = true
            sip_contact_always_bind = false
        "#;
        let config: Config = toml::from_str(raw).must();
        let sip = config.sip_contact_config();
        assert_eq!(sip.sip_external_ip.as_deref(), Some("203.0.113.20"));
        assert!(sip.contact_lan_use_bind);
        assert!(!sip.sip_contact_always_bind);
        assert_eq!(sip.local_networks.len(), 1);
        assert!(sip.local_networks[0].contains(&"192.168.50.10".parse::<IpAddr>().must()));
    }

    #[test]
    fn test_sip_contact_config_default_local_networks_when_empty() {
        let config = Config::default();
        let sip = config.sip_contact_config();
        assert!(!sip.local_networks.is_empty());
        assert!(
            sip.local_networks
                .iter()
                .any(|n| n.contains(&"10.1.2.3".parse::<IpAddr>().must()))
        );
    }

    #[cfg(feature = "commerce")]
    #[test]
    fn test_cluster_config_default_is_none() {
        let config = Config::default();
        assert!(config.cluster.is_none());
    }

    #[cfg(feature = "commerce")]
    #[test]
    fn test_cluster_peer_roundtrip() {
        let peer = ClusterPeer {
            addr: "10.0.0.2".to_string(),
            sip_port: 5060,
            ami_port: 8080,
        };
        let toml_str = toml::to_string(&peer).must();
        let parsed: ClusterPeer = toml::from_str(&toml_str).must();
        assert_eq!(parsed.addr, "10.0.0.2");
        assert_eq!(parsed.sip_port, 5060);
        assert_eq!(parsed.ami_port, 8080);
    }

    #[cfg(feature = "commerce")]
    #[test]
    fn test_cluster_config_toml_roundtrip() {
        let config = ClusterConfig {
            peers: vec![
                ClusterPeer {
                    addr: "10.0.0.2".to_string(),
                    sip_port: 5060,
                    ami_port: 8080,
                },
                ClusterPeer {
                    addr: "10.0.0.3".to_string(),
                    sip_port: 5061,
                    ami_port: 8081,
                },
            ],
            session_registry_backend: "db".to_string(),
            session_registry_redis_url: None,
            session_registry_redis_prefix: "rustpbx:session:".to_string(),
            session_registry_ttl_secs: 3600,
            session_registry_heartbeat_secs: 30,
            session_max_age_secs: 43200,
            dialog_snapshot_interval_secs: 10,
            dialog_snapshot_ttl_secs: 90,
            ..ClusterConfig::default()
        };
        let toml_str = toml::to_string(&config).must();
        let parsed: ClusterConfig = toml::from_str(&toml_str).must();
        assert_eq!(parsed.peers.len(), 2);
        assert_eq!(parsed.peers[0].addr, "10.0.0.2");
        assert_eq!(parsed.peers[1].addr, "10.0.0.3");
    }

    #[test]
    fn test_match_self_peer_by_listeners() {
        let peers = vec![
            ClusterPeer {
                addr: "10.0.0.2".to_string(),
                sip_port: 5060,
                ami_port: 8080,
            },
            ClusterPeer {
                addr: "10.0.0.3".to_string(),
                sip_port: 5061,
                ami_port: 8081,
            },
        ];
        let listeners = vec!["10.0.0.3:5061".to_string()];
        assert_eq!(
            match_self_peer_by_listeners(&peers, &listeners).map(|p| p.addr.as_str()),
            Some("10.0.0.3")
        );
        assert!(match_self_peer_by_listeners(&peers, &[]).is_none());
    }

    #[test]
    fn test_match_self_peer_by_interfaces() {
        let peers = vec![ClusterPeer {
            addr: "10.0.0.2".to_string(),
            sip_port: 5060,
            ami_port: 8080,
        }];
        let ips: std::collections::HashSet<String> =
            ["10.0.0.2".to_string(), "127.0.0.1".to_string()].into();
        assert_eq!(
            match_self_peer_by_interfaces(&peers, &ips).map(|p| p.addr.as_str()),
            Some("10.0.0.2")
        );
        let empty: std::collections::HashSet<String> = Default::default();
        assert!(match_self_peer_by_interfaces(&peers, &empty).is_none());
    }

    #[cfg(feature = "commerce")]
    #[test]
    fn test_cluster_config_empty_peers() {
        let config = ClusterConfig::default();
        assert!(config.peers.is_empty());
        let toml_str = toml::to_string(&config).must();
        let parsed: ClusterConfig = toml::from_str(&toml_str).must();
        assert!(parsed.peers.is_empty());
    }

    #[test]
    fn test_cluster_config_session_registry_defaults() {
        // Defaults: backend "db", TTL 3600, heartbeat 30, max-age 43200 — and
        // they survive a TOML round-trip (fields are always available, not
        // commerce-gated).
        let cfg = ClusterConfig::default();
        assert_eq!(cfg.session_registry_backend, "db");
        assert_eq!(cfg.session_registry_ttl_secs, 3600);
        assert_eq!(cfg.session_registry_heartbeat_secs, 30);
        assert_eq!(cfg.session_max_age_secs, 43200);

        let toml_str = toml::to_string(&cfg).must();
        let parsed: ClusterConfig = toml::from_str(&toml_str).must();
        assert_eq!(parsed.session_registry_backend, "db");
        assert_eq!(parsed.session_registry_ttl_secs, 3600);
        assert_eq!(parsed.session_registry_heartbeat_secs, 30);
        assert_eq!(parsed.session_max_age_secs, 43200);
    }

    #[test]
    fn test_cluster_config_session_registry_overrides() {
        let toml_str = r#"
            peers = []
            session_registry_backend = "memory"
            session_registry_ttl_secs = 120
            session_registry_heartbeat_secs = 10
            session_max_age_secs = 3600
        "#;
        let parsed: ClusterConfig = toml::from_str(toml_str).must();
        assert_eq!(parsed.session_registry_backend, "memory");
        assert_eq!(parsed.session_registry_ttl_secs, 120);
        assert_eq!(parsed.session_registry_heartbeat_secs, 10);
        assert_eq!(parsed.session_max_age_secs, 3600);
    }

    #[test]
    fn test_cluster_config_session_registry_disabled() {
        let toml_str = r#"
            peers = [{ addr = "10.0.0.2", sip_port = 5060, ami_port = 8080 }]
            session_registry_backend = "disabled"
        "#;
        let parsed: ClusterConfig = toml::from_str(toml_str).must();
        assert_eq!(parsed.session_registry_backend, "disabled");
        assert_eq!(parsed.peers.len(), 1);
    }

    /// Regression: `Config::clone` used to round-trip through TOML which is
    /// expensive (called on every server bootstrap and config reload). The
    /// derive(d Clone implementation must produce a deeply-equal copy while
    /// avoiding the serialization hop. We assert equality on a representative
    /// field set covering primitives, Vec, nested config and Option types.
    #[test]
    fn test_config_clone_preserves_all_fields() {
        let mut original = Config::default();
        original.http_addr = "127.0.0.1:8080".to_string();
        original.http_gzip = true;
        original.http_access_skip_paths = vec!["/health".to_string(), "/metrics".to_string()];
        original.proxy.addr = "127.0.0.1:5060".to_string();
        original.proxy.useragent = Some("TestPBX/1.0".to_string());
        original.database_url = "sqlite://test.db".to_string();
        original.demo_mode = true;
        original.ami = Some(AmiConfig {
            allows: Some(vec!["10.0.0.0/8".to_string()]),
        });
        original.recording = Some(RecordingPolicy::default());

        let cloned = original.clone();

        // Equality is intentionally checked via TOML round-trip serialization
        // (not PartialEq, which is not derived) so we exercise the same
        // surface the previous implementation relied on, but at clone time we
        // no longer pay that cost.
        let original_toml = toml::to_string(&original).must();
        let cloned_toml = toml::to_string(&cloned).must();
        assert_eq!(original_toml, cloned_toml, "Config::clone lost data");

        // Mutating the clone must not bleed into the original (deep copy).
        let mut cloned2 = original.clone();
        cloned2.http_addr = "0.0.0.0:9999".to_string();
        assert_ne!(original.http_addr, cloned2.http_addr);
        assert_eq!(original.http_addr, "127.0.0.1:8080");
    }

    /// Mock config-scope cipher service for the bootstrap test below.
    async fn spawn_mock_cipher_service() -> String {
        use axum::routing::post;
        async fn handle(
            axum::Json(request): axum::Json<serde_json::Value>,
        ) -> axum::Json<serde_json::Value> {
            let op = request["op"].as_str().unwrap_or_default().to_string();
            let items: Vec<String> = request["items"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|v| v.as_str().unwrap_or_default().to_string())
                        .collect()
                })
                .unwrap_or_default();
            let out: Vec<String> = items
                .iter()
                .map(|item| match op.as_str() {
                    "enc" => format!("e1.cfg.{item}"),
                    _ => item.strip_prefix("e1.cfg.").map(str::to_string).unwrap_or_else(|| item.clone()),
                })
                .collect();
            axum::Json(serde_json::json!({ "items": out }))
        }
        let app = axum::Router::new().route("/cipher", post(handle));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.must();
        let address = format!("http://{}/cipher", listener.local_addr().must());
        tokio::spawn(async move { axum::serve(listener, app).await.ok(); });
        address
    }

    #[tokio::test]
    async fn from_document_async_decrypts_envelope_values_through_the_cipher() {
        let endpoint = spawn_mock_cipher_service().await;
        let doc = format!(
            r#"
http_addr = "127.0.0.1:8080"

[proxy]
addr = "::"

[cipher.http]
endpoint = "{endpoint}"

[console]
session_secret = "e1.cfg.sk-real-secret"
"#
        );
        let config = Config::from_document_async(&doc).await.must();
        // The envelope value arrived decrypted; the [cipher] section itself
        // stays untouched (bootstrap).
        assert_eq!(config.console.as_ref().must().session_secret, "sk-real-secret");
        assert_eq!(
            config.cipher.as_ref().must().http.as_ref().must().endpoint,
            endpoint
        );
    }

    /// Boot-document decryption must reach every secret-bearing runtime
    /// surface: console signing, TURN REST credential minting (ice_servers)
    /// and object-storage credentials (storage / sipflow upload). The
    /// behavioral pin is the exact coturn-compatible HMAC vector — an
    /// envelope string used as the TURN secret would silently mint garbage.
    #[tokio::test]
    async fn boot_decryption_covers_turn_and_object_storage_secrets() {
        let endpoint = spawn_mock_cipher_service().await;
        let doc = format!(
            r#"
[proxy]
addr = "127.0.0.1"

[cipher.http]
endpoint = "{endpoint}"

[console]
session_secret = "e1.cfg.console-signing-secret"

[[ice_servers]]
urls = ["stun:stun.example.com:3478"]
[[ice_servers]]
urls = ["turn:turn.example.com:3478", "turns:turn.example.com:5349"]
secrete = "e1.cfg.interop-secret"

[storage]
type = "s3"
vendor = "aliyun"
bucket = "oss-bucket"
access_key = "e1.cfg.oss-ak"
secret_key = "e1.cfg.oss-sk"
endpoint = "https://oss-cn.aliyuncs.com"

[sipflow]
type = "local"
root = "/tmp/sipflow-test"

[sipflow.upload]
type = "s3"
vendor = "aliyun"
bucket = "flow-bucket"
access_key = "e1.cfg.flow-ak"
secret_key = "e1.cfg.flow-sk"
endpoint = "https://oss-cn.aliyuncs.com"
root = "flows"
"#
        );
        let config = Config::from_document_async(&doc).await.must();

        assert_eq!(
            config.console.as_ref().must().session_secret,
            "console-signing-secret"
        );
        assert_eq!(
            config.ice_servers.as_ref().must()[1].secrete.as_deref(),
            Some("interop-secret")
        );
        match config.storage.as_ref().must() {
            StorageConfig::S3 {
                access_key,
                secret_key,
                ..
            } => {
                assert_eq!(access_key.as_deref(), Some("oss-ak"));
                assert_eq!(secret_key.as_deref(), Some("oss-sk"));
            }
            other => panic!("unexpected storage config: {other:?}"),
        }
        let sipflow_upload = match config.sipflow.as_ref().must() {
            SipFlowConfig::Local { upload, .. } => upload.as_ref().must(),
            other => panic!("unexpected sipflow config: {other:?}"),
        };
        match sipflow_upload {
            SipFlowUploadConfig::S3 {
                access_key,
                secret_key,
                ..
            } => {
                assert_eq!(access_key.as_deref(), Some("flow-ak"));
                assert_eq!(secret_key.as_deref(), Some("flow-sk"));
            }
            other => panic!("unexpected sipflow upload config: {other:?}"),
        }

        // Behavioral: minting uses the DECRYPTED secret — the credential must
        // equal the reference vector for "interop-secret" (see
        // test_turn_rest_ice_servers_match_miuturn).
        let servers = config.browser_ice_servers(4_102_441_200).must();
        assert_eq!(servers[1].username.as_deref(), Some("4102444800:rustpbx"));
        assert_eq!(
            servers[1].credential.as_deref(),
            Some("+dOIp7n9DHzIT8uNfVz8tNFZoLs=")
        );
    }

    #[test]
    fn stir_shaken_and_siprec_sections_parse_and_validate() {
        let raw = r#"
http_addr = "127.0.0.1:8088"

[proxy]
addr = "127.0.0.1"
udp_port = 15060

[proxy.stir_shaken]
enabled = true
origid = "example-orig"
attestation = "a"
max_age_secs = 90

[proxy.stir_shaken.verify_keys]
"example-orig" = "BAECAwQ="

[proxy.siprec]
enabled = true
recording_server = "sip:recorder@example.com"
timeout_secs = 8
"#;
        let config: Config = toml::from_str(raw).must();
        let stir = config.proxy.stir_shaken.as_ref().must();
        assert!(stir.enabled);
        assert_eq!(stir.attestation, "a");
        assert_eq!(stir.max_age_secs, 90);
        assert_eq!(
            stir.verify_keys.get("example-orig").map(String::as_str),
            Some("BAECAwQ=")
        );
        let siprec = config.proxy.siprec.as_ref().must();
        assert!(siprec.enabled);
        assert_eq!(siprec.timeout_secs, 8);
        assert_eq!(
            siprec.recording_server.as_deref(),
            Some("sip:recorder@example.com")
        );

        let mut bad = config.clone();
        bad.proxy.stir_shaken.as_mut().must().attestation = "X".to_string();
        assert!(bad.validate_proxy_security_sections().is_err());

        let mut bad = config.clone();
        bad.proxy.siprec.as_mut().must().recording_server = Some("https://bad".to_string());
        assert!(bad.validate_proxy_security_sections().is_err());

        let mut bad = config.clone();
        let siprec = bad.proxy.siprec.as_mut();
        assert!(siprec.is_some());
        if let Some(siprec) = siprec {
            siprec.timeout_secs = 0;
        }
        assert!(bad.validate_proxy_security_sections().is_err());
    }

    #[test]
    fn billing_and_ocsp_sections_parse_and_validate() -> Result<(), Box<dyn std::error::Error>> {
        let raw = r#"
http_addr = "127.0.0.1:8088"

[proxy]
addr = "127.0.0.1"
udp_port = 15060

[proxy.stir_shaken]
enabled = false
revocation_check = "ocsp"
ocsp_allow_hosts = ["ocsp.example.com"]
ocsp_timeout_secs = 3
ocsp_cache_ttl_secs = 120
ocsp_max_bytes = 4096

[billing]
enabled = true
database_url = "sqlite:///tmp/billing.db"
tenant_id = 5
webhook_url = "https://billing.example.com/hooks/pbx"
webhook_secret = "secret"
webhook_max_attempts = 4
"#;
        let config: Config = toml::from_str(raw)?;
        let stir = config
            .proxy
            .stir_shaken
            .as_ref()
            .ok_or("stir_shaken missing")?;
        assert_eq!(stir.revocation_check, "ocsp");
        assert_eq!(stir.ocsp_allow_hosts, vec!["ocsp.example.com".to_string()]);
        assert_eq!(stir.ocsp_timeout_secs, 3);
        assert_eq!(stir.ocsp_cache_ttl_secs, 120);
        assert_eq!(stir.ocsp_max_bytes, 4096);
        assert!(stir.crl_allow_hosts.is_empty());

        let billing = config.billing.as_ref().ok_or("billing missing")?;
        assert!(billing.enabled);
        assert_eq!(billing.tenant_id, 5);
        assert_eq!(billing.webhook_max_attempts, 4);
        assert_eq!(
            billing.webhook_url.as_deref(),
            Some("https://billing.example.com/hooks/pbx")
        );
        assert!(config.validate_proxy_security_sections().is_ok());

        let mut bad = config;
        if let Some(billing) = bad.billing.as_mut() {
            billing.tenant_id = 0;
        }
        assert!(bad.validate_proxy_security_sections().is_err());
        Ok(())
    }
}
