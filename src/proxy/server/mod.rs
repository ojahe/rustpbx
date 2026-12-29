//! SIP server assembly: builder, shared inner state and runtime tasks.

use super::{
    FnCreateProxyModule, ProxyAction, ProxyModule,
    data::ProxyDataContext,
    locator::{Locator, create_locator_with_migrate},
    user::{UserBackend, build_user_backend},
};
use crate::{
    auth::{jwt_auth_backend::JwtAuthBackend, jwt_validator::JwtValidator},
    auto_external_ip,
    call::{MediaConfig, TransactionCookie, policy::FrequencyLimiter},
    callrecord::{
        CallRecordOverflowHandler, CallRecordSender,
        sipflow::{SipFlow, SipFlowBuilder},
    },
    config::{
        ClusterConfig, ClusterPeer, MediaProxyMode, NetworkProfile, ProxyConfig, RecordingPolicy,
        RtpConfig, SipContactConfig, SipFlowConfig,
    },
    proxy::{
        FnCreateRouteInvite,
        active_call_registry::ActiveProxyCallRegistry,
        auth::AuthBackend,
        call::CallRouter,
        cluster_event::ClusterEventHub,
        locator::{
            DialogTargetLocator, LocatorEvent, LocatorEventLock, LocatorEventSender,
            TransportInspectorLocator, sweep_offline_locations,
        },
        presence::PresenceManager,
    },
    sipflow::SipFlowBackend,
    sipflow::backend::create_backend,
};
use anyhow::{Result, anyhow};
use arc_swap::ArcSwap;
use rsipstack::sip::prelude::HeadersExt;
use rsipstack::sip::{Auth, Param, Transport};
use rsipstack::{
    EndpointBuilder,
    dialog::dialog_layer::DialogLayer,
    sip::HostWithPort,
    transaction::{
        Endpoint, TransactionReceiver,
        endpoint::{EndpointOption, MessageInspector},
        transaction::Transaction,
    },
    transport::{
        SipAddr, SipConnection, TcpListenerConnection, TlsConfig, TlsListenerConnection,
        TransportLayer, WebSocketListenerConnection, udp::UdpConnection,
    },
};

use sea_orm::DatabaseConnection;
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::select;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::proxy::{capability_headers, locator_webhook, registrar, sip_contact};

mod builder;
mod contact;
mod inner;
mod runtime;

pub use builder::*;
pub use inner::*;
pub use runtime::*;

fn random_hex() -> String {
    format!("{:016x}", rand::random::<u64>())
}

pub type SipServerRef = Arc<SipServerInner>;
pub(crate) fn build_global_default_network_profile(
    rtp: &RtpConfig,
    sip: &SipContactConfig,
) -> NetworkProfile {
    NetworkProfile {
        id: crate::config::DEFAULT_NETWORK_PROFILE_ID.to_string(),
        label: Some("Default".to_string()),
        description: Some("Derived from top-level RTP/SIP Contact settings".to_string()),
        external_ip: rtp.external_ip.clone(),
        auto_external_ip: rtp.auto_external_ip.clone(),
        sip_external_ip: sip.sip_external_ip.clone(),
        auto_sip_external_ip: sip.auto_sip_external_ip.clone(),
        local_networks: sip.local_networks.iter().map(ToString::to_string).collect(),
        contact_lan_use_bind: sip.contact_lan_use_bind,
        sip_contact_always_bind: sip.sip_contact_always_bind,
        bind_ip: rtp.bind_ip.clone(),
        rtp_start_port: rtp.start_port,
        rtp_end_port: rtp.end_port,
    }
}

fn resolve_default_network_profile(
    profiles: &[NetworkProfile],
    default_id: Option<&str>,
    rtp: &RtpConfig,
    sip: &SipContactConfig,
) -> NetworkProfile {
    default_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .and_then(|id| profiles.iter().find(|p| p.id == id).cloned())
        .unwrap_or_else(|| build_global_default_network_profile(rtp, sip))
}
/// Resolve this node's cluster-internal address from the `[cluster].peers` list by
/// matching a peer `addr:sip_port` entry against the local endpoint listener
/// addresses (`addr:port` strings). The matching peer entry IS this node, so its
/// address is what other peers use to reach us. Returns `None` when no peer entry
/// matches (e.g. NAT where the peer address is not on a local interface).
///
/// Wildcard binds (`0.0.0.0`/`::`) report no concrete local address, so peers
/// entries for this node are additionally matched against the host's network
/// interface addresses — otherwise `cluster_self_addr` never resolves and
/// registrations get stamped with the NAT/external contact instead of the
/// cluster-internal address.
fn resolve_cluster_self_addr(peers: &[ClusterPeer], local_addr_strs: &[String]) -> Option<SipAddr> {
    resolve_cluster_self_addr_with_interfaces(peers, local_addr_strs, &crate::utils::local_ips())
}

fn resolve_cluster_self_addr_with_interfaces(
    peers: &[ClusterPeer],
    local_addr_strs: &[String],
    interface_ips: &std::collections::HashSet<String>,
) -> Option<SipAddr> {
    let matched = match crate::config::match_self_peer_by_listeners(peers, local_addr_strs) {
        Some(peer) => peer,
        None => {
            let wildcard = local_addr_strs.iter().any(|la| {
                let host = la.rsplit_once(':').map(|(h, _)| h).unwrap_or(la.as_str());
                host == "0.0.0.0" || host == "::" || host.is_empty()
            });
            if !wildcard {
                return None;
            }
            crate::config::match_self_peer_by_interfaces(peers, interface_ips)?
        }
    };
    let peer_sip_addr = format!("{}:{}", matched.addr, matched.sip_port);
    HostWithPort::try_from(peer_sip_addr.as_str())
        .ok()
        .map(|addr| SipAddr { r#type: None, addr })
}

fn build_contact_uri(
    contact_username: &str,
    addr: &SipAddr,
    fallback_transport: Option<Transport>,
) -> rsipstack::sip::Uri {
    let transport = addr.r#type.or(fallback_transport);
    let mut params = Vec::new();
    if let Some(transport) = transport
        && !matches!(transport, Transport::Udp)
    {
        params.push(Param::Transport(transport));
    }
    rsipstack::sip::Uri {
        scheme: transport.map(|t| t.sip_scheme()),
        auth: Some(Auth {
            user: contact_username.to_string(),
            password: None,
        }),
        host_with_port: addr.addr.clone(),
        params,
        ..Default::default()
    }
}

struct CompositeMessageInspector {
    inspectors: Vec<Box<dyn MessageInspector>>,
}

impl MessageInspector for CompositeMessageInspector {
    fn before_send(
        &self,
        mut msg: rsipstack::sip::SipMessage,
        dest: Option<&rsipstack::transport::SipAddr>,
    ) -> rsipstack::sip::SipMessage {
        for inspector in &self.inspectors {
            msg = inspector.before_send(msg, dest);
        }
        msg
    }

    fn after_received(
        &self,
        mut msg: rsipstack::sip::SipMessage,
        from: Option<&rsipstack::transport::SipAddr>,
    ) -> rsipstack::sip::SipMessage {
        for inspector in &self.inspectors {
            msg = inspector.after_received(msg, from);
        }
        msg
    }
}

#[cfg(unix)]
async fn log_rlimit_nofile() {
    if let Ok(content) = tokio::fs::read_to_string("/proc/self/limits").await {
        for line in content.lines() {
            if line.contains("open files") || line.contains("Max open files") {
                info!("{line}");
                return;
            }
        }
    }
    // Fallback: check current fd count vs a reasonable estimate
    let mut count = 0;
    if let Ok(mut entries) = tokio::fs::read_dir("/proc/self/fd").await {
        while let Ok(Some(_)) = entries.next_entry().await {
            count += 1;
        }
    }
    info!("RLIMIT_NOFILE: current fd count ~{count}");
}

