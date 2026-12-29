use crate::metrics::Metrics;
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::net::UdpSocket;
use tracing::info;

/// Maximum number of learned client endpoints remembered per relay. A relay
/// is normally used by a single call leg, so this is only a safety bound.
const MAX_CLIENTS: usize = 64;
/// Learned endpoints idle for longer than this are forgotten.
const CLIENT_IDLE: Duration = Duration::from_secs(60);

#[derive(Default)]
struct RelayPeers {
    clients: HashMap<SocketAddr, Instant>,
}

impl RelayPeers {
    /// Learn (or refresh) a client endpoint and evict expired/oldest entries so
    /// the map cannot grow without bound.
    fn learn(&mut self, addr: SocketAddr, now: Instant) {
        self.prune(now);
        if !self.clients.contains_key(&addr) && self.clients.len() >= MAX_CLIENTS
            && let Some(oldest) = self
                .clients
                .iter()
                .min_by_key(|(_, seen)| **seen)
                .map(|(addr, _)| *addr)
        {
            self.clients.remove(&oldest);
        }
        self.clients.insert(addr, now);
    }

    fn prune(&mut self, now: Instant) {
        self.clients
            .retain(|_, seen| now.duration_since(*seen) < CLIENT_IDLE);
    }

    fn iter(&self) -> impl Iterator<Item = SocketAddr> + '_ {
        self.clients.keys().copied()
    }
}

/// Opaque UDP relay for RTP/SRTP. Payloads are never decrypted or inspected.
///
/// The relay is symmetric and supports multiple learned peers: every endpoint
/// that sends to the relay is remembered (with an idle timeout) so upstream
/// packets are fanned out to all active peers instead of only `last_client`.
/// This survives NAT port changes (a new source is simply learned) and works
/// for relay configurations shared by more than one public endpoint.
pub async fn serve_relay(
    listen: SocketAddr,
    target: SocketAddr,
    metrics: Arc<Metrics>,
) -> anyhow::Result<()> {
    let socket = UdpSocket::bind(listen).await?;
    serve_socket(socket, target, metrics).await
}

/// Run the relay on an already bound socket (used by tests to bind port 0).
pub async fn serve_socket(
    socket: UdpSocket,
    target: SocketAddr,
    metrics: Arc<Metrics>,
) -> anyhow::Result<()> {
    let listen = socket.local_addr()?;
    info!(%listen, %target, "edge RTP/SRTP relay listening");
    let mut buffer = vec![0u8; 2048];
    let mut peers = RelayPeers::default();

    loop {
        let (length, source) = socket.recv_from(&mut buffer).await?;
        Metrics::inc(&metrics.rtp_packets);
        Metrics::add(&metrics.rtp_bytes, length as u64);
        let now = Instant::now();

        if source == target {
            peers.prune(now);
            for client in peers.iter().collect::<Vec<_>>() {
                let _ = socket.send_to(&buffer[..length], client).await;
            }
        } else {
            peers.learn(source, now);
            socket.send_to(&buffer[..length], target).await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    trait Must<T> {
        fn must(self) -> T;
    }

    impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
        fn must(self) -> T {
            match self {
                Ok(value) => value,
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
    }

    impl<T> Must<T> for Option<T> {
        fn must(self) -> T {
            match self {
                Some(value) => value,
                None => panic!("unexpected None"),
            }
        }
    }

    #[test]
    fn peers_are_bounded_and_expire_when_idle() {
        let start = Instant::now();
        let mut peers = RelayPeers::default();
        for index in 0..(MAX_CLIENTS + 4) {
            let addr: SocketAddr = format!("127.0.0.1:{}", 10_000 + index).parse().must();
            peers.learn(addr, start + Duration::from_millis(index as u64));
        }
        assert_eq!(peers.iter().count(), MAX_CLIENTS, "map must stay bounded");
        peers.prune(start + Duration::from_secs(120));
        assert_eq!(peers.iter().count(), 0, "idle peers must be forgotten");
    }

    #[tokio::test]
    async fn relay_forwards_upstream_to_all_learned_clients() {
        let target_socket = UdpSocket::bind("127.0.0.1:0").await.must();
        let target_addr = target_socket.local_addr().must();
        let relay_socket = UdpSocket::bind("127.0.0.1:0").await.must();
        let relay_addr = relay_socket.local_addr().must();
        let metrics = Arc::new(Metrics::default());
        tokio::spawn(serve_socket(relay_socket, target_addr, metrics));

        let client_a = UdpSocket::bind("127.0.0.1:0").await.must();
        let client_b = UdpSocket::bind("127.0.0.1:0").await.must();

        // Both clients talk to the relay: upstream must see both packets.
        client_a.send_to(b"from-a", relay_addr).await.must();
        client_b.send_to(b"from-b", relay_addr).await.must();
        let mut buffer = [0u8; 64];
        let (len, _) = tokio::time::timeout(
            Duration::from_secs(2),
            target_socket.recv_from(&mut buffer),
        )
        .await
        .must()
        .must();
        assert_eq!(&buffer[..len], b"from-a");
        let (len, _) = tokio::time::timeout(
            Duration::from_secs(2),
            target_socket.recv_from(&mut buffer),
        )
        .await
        .must()
        .must();
        assert_eq!(&buffer[..len], b"from-b");

        // Upstream reply must reach every learned client, not just the last.
        target_socket.send_to(b"reply", relay_addr).await.must();
        for client in [&client_a, &client_b] {
            let (len, _) = tokio::time::timeout(
                Duration::from_secs(2),
                client.recv_from(&mut buffer),
            )
            .await
            .must()
            .must();
            assert_eq!(&buffer[..len], b"reply");
        }
    }
}
