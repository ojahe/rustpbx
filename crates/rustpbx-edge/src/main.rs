use anyhow::{anyhow, bail};
use rustpbx_edge::{
    EdgeConfig, ParsedUpstream, SlidingWindowLimiter,
    config::EdgeConfig as Config,
    metrics::{self, Metrics},
    proxy, rtp, tls,
};
use std::{
    future::Future,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
};
use tracing::{error, info, warn};
use tracing_subscriber::{EnvFilter, fmt};

const DEFAULT_CONFIG: &str = "config/edge.toml";

fn config_argument() -> anyhow::Result<(String, bool)> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if let Some(value) = arg.strip_prefix("--config=") {
            return Ok((value.to_string(), false));
        }
        if arg == "--config" {
            let value = args.next().ok_or_else(|| anyhow!("--config needs a path"))?;
            return Ok((value, false));
        }
        if arg == "--help" || arg == "-h" {
            println!("rustpbx-edge [--config <path>]");
            std::process::exit(0);
        }
        if !arg.starts_with('-') {
            return Ok((arg, false));
        }
        bail!("unknown argument: {arg}");
    }
    if let Ok(path) = std::env::var("EDGE_CONFIG") {
        return Ok((path, false));
    }
    Ok((DEFAULT_CONFIG.to_string(), true))
}

fn load_config() -> anyhow::Result<Arc<Config>> {
    let (path, is_default) = config_argument()?;
    let config = if Path::new(&path).exists() {
        info!(%path, "loading edge config");
        Config::load(&path)?
    } else if is_default {
        warn!(%path, "edge config not found; using built-in defaults");
        EdgeConfig::default()
    } else {
        bail!("edge config not found: {path}");
    };
    config.validate()?;
    Ok(Arc::new(config))
}

fn spawn_task<F>(handles: &mut Vec<tokio::task::JoinHandle<()>>, name: &'static str, future: F)
where
    F: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    handles.push(tokio::spawn(async move {
        if let Err(error) = future.await {
            error!(%error, task = name, "edge task stopped");
        }
    }));
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = load_config()?;
    if let Some(upstream) = &config.webrtc_upstream {
        ParsedUpstream::parse(upstream)?;
    }

    let tls_acceptor = match &config.tls {
        Some(tls_config) => Some(Arc::new(tls::load_acceptor(
            &tls_config.cert_path,
            &tls_config.key_path,
        )?)),
        None => None,
    };

    let metrics = Arc::new(Metrics::default());
    let limiter = Arc::new(Mutex::new(SlidingWindowLimiter::new(
        config.policy.register_burst_limit,
        config.policy.register_window_secs,
    )));
    let mut handles = Vec::new();

    spawn_task(
        &mut handles,
        "sip-udp",
        proxy::serve_udp(config.clone(), metrics.clone(), limiter.clone()),
    );
    if config.tcp_listen.is_some() {
        spawn_task(
            &mut handles,
            "sip-tcp",
            proxy::serve_tcp(config.clone(), metrics.clone(), limiter.clone()),
        );
    }
    if let (Some(_), Some(acceptor)) = (&config.tls_listen, tls_acceptor.clone()) {
        spawn_task(
            &mut handles,
            "sip-tls",
            proxy::serve_tls(
                config.clone(),
                metrics.clone(),
                limiter.clone(),
                (*acceptor).clone(),
            ),
        );
    }
    for relay in &config.rtp_relays {
        let listen: SocketAddr = relay.listen.parse()?;
        let target: SocketAddr = relay.target.parse()?;
        spawn_task(
            &mut handles,
            "rtp-relay",
            rtp::serve_relay(listen, target, metrics.clone()),
        );
    }
    spawn_task(
        &mut handles,
        "http",
        metrics::serve(config.http_listen.clone(), metrics.clone(), config.clone()),
    );
    if let (Some(https_listen), Some(acceptor)) = (&config.https_listen, tls_acceptor.clone()) {
        spawn_task(
            &mut handles,
            "https",
            metrics::serve_tls(
                https_listen.clone(),
                (*acceptor).clone(),
                metrics.clone(),
                config.clone(),
            ),
        );
        info!(https = %https_listen, health = "/healthz", "edge HTTPS listener enabled");
    }

    info!(http = %config.http_listen, health = "/healthz", "rustpbx edge is running");
    tokio::signal::ctrl_c().await?;
    info!("shutdown requested");
    for handle in &handles {
        handle.abort();
    }
    for handle in handles {
        let _ = handle.await;
    }
    Ok(())
}
