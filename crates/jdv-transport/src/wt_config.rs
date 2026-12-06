//! The QUIC and TLS configuration of the WebTransport listener.
//!
//! Every limit is set here from a named constant; neither `wtransport`'s nor
//! `quinn`'s defaults are relied on. The send window is set per connection elsewhere (`wt_pace`).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use wtransport::config::Ipv6DualStackConfig;
use wtransport::quinn::congestion::CubicConfig;
use wtransport::quinn::{IdleTimeout, TransportConfig, VarInt};
use wtransport::tls::rustls;
use wtransport::{Connection, Identity, ServerConfig};

/// ALPN: HTTP/3 only.
pub const ALPN: &[u8] = b"h3";
/// No 0-RTT: early data is never accepted.
pub const MAX_EARLY_DATA: u32 = 0;
/// Connection attempts waiting for jdvd's decision.
pub const MAX_INCOMING: usize = 64;
/// What each waiting attempt may buffer.
pub const INCOMING_BUFFER: u64 = 64 * 1024;
/// What all waiting attempts may buffer together.
pub const INCOMING_BUFFER_TOTAL: u64 = 1 << 20;
/// Lifetime of a Retry token.
pub const RETRY_TOKEN_LIFETIME: Duration = Duration::from_secs(15);
/// Clients may not migrate to a new address.
pub const MIGRATION: bool = false;
/// Idle timeout, in milliseconds (15 s); no keep-alive is sent.
pub const IDLE_TIMEOUT_MS: u32 = 15_000;
/// Client bidirectional streams: the CONNECT stream and the live stream.
pub const BIDI_STREAMS: u32 = 2;
/// Client unidirectional streams before `auth_ok`: HTTP/3 control, two QPACK, one spare.
pub const UNI_STREAMS_PRE_AUTH: u32 = 4;
/// Client unidirectional streams after `auth_ok`: two bulk streams more.
pub const UNI_STREAMS_AUTHED: u32 = 6;
/// Connection receive window before `auth_ok` (T4).
pub const CONN_WINDOW_PRE_AUTH: u32 = 16 * 1024;
/// Connection receive window after `auth_ok`.
pub const CONN_WINDOW_AUTHED: u32 = 1 << 20;
/// Receive window of each stream.
pub const STREAM_WINDOW: u32 = 256 * 1024;
/// Datagram receive buffer; datagrams are never read.
pub const DATAGRAM_BUFFER: usize = 4 * 1024;

/// The TLS 1.3 server config: ALPN `h3`, no early data, no client auth.
fn tls_config(identity: &Identity) -> rustls::ServerConfig {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let chain = identity
        .certificate_chain()
        .as_slice()
        .iter()
        .map(|c| rustls::pki_types::CertificateDer::from(c.der().to_vec()))
        .collect();
    let key =
        rustls::pki_types::PrivateKeyDer::try_from(identity.private_key().secret_der().to_vec())
            .expect("wtransport validated the key");
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("ring supports TLS 1.3")
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .expect("wtransport validated the certificate and key");
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.max_early_data_size = MAX_EARLY_DATA;
    tls
}

/// The QUIC transport limits in force before `auth_ok`.
fn transport_config() -> TransportConfig {
    let mut t = TransportConfig::default();
    t.max_idle_timeout(Some(IdleTimeout::from(VarInt::from_u32(IDLE_TIMEOUT_MS))))
        .keep_alive_interval(None)
        .max_concurrent_bidi_streams(VarInt::from_u32(BIDI_STREAMS))
        .max_concurrent_uni_streams(VarInt::from_u32(UNI_STREAMS_PRE_AUTH))
        .receive_window(VarInt::from_u32(CONN_WINDOW_PRE_AUTH))
        .stream_receive_window(VarInt::from_u32(STREAM_WINDOW))
        .datagram_receive_buffer_size(Some(DATAGRAM_BUFFER))
        .congestion_controller_factory(Arc::new(CubicConfig::default()));
    t
}

/// The listener's configuration with every limit set, bound to `bind`. An IPv6 socket takes IPv6 only, whatever
/// the host's setting, so the IPv4 and the IPv6 wildcard address can each have a socket on one port.
pub fn server_config(bind: SocketAddr, identity: Identity) -> ServerConfig {
    let builder = ServerConfig::builder();
    let bound = match bind {
        SocketAddr::V4(_) => builder.with_bind_address(bind),
        SocketAddr::V6(v6) => builder.with_bind_address_v6(v6, Ipv6DualStackConfig::Deny),
    };
    let mut cfg = bound
        .with_custom_tls_and_transport(tls_config(&identity), transport_config())
        .allow_migration(MIGRATION)
        .build();
    cfg.quic_config_mut()
        .max_incoming(MAX_INCOMING)
        .incoming_buffer_size(INCOMING_BUFFER)
        .incoming_buffer_size_total(INCOMING_BUFFER_TOTAL)
        .retry_token_lifetime(RETRY_TOKEN_LIFETIME)
        .migration(MIGRATION);
    cfg
}

/// Raises the limits once the client has authenticated: two more unidirectional streams and
/// the 1 MiB connection window.
pub fn after_auth(conn: &Connection) {
    let q = conn.quic_connection();
    q.set_max_concurrent_uni_streams(VarInt::from_u32(UNI_STREAMS_AUTHED));
    q.set_receive_window(VarInt::from_u32(CONN_WINDOW_AUTHED));
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::time::timeout;
    use wtransport::endpoint::endpoint_side::{Client, Server};
    use wtransport::{ClientConfig, Endpoint};

    const WAIT: Duration = Duration::from_millis(200);
    const LONG: Duration = Duration::from_secs(5);

    fn identity() -> Identity {
        Identity::self_signed(["localhost", "127.0.0.1"]).unwrap()
    }

    fn loopback() -> SocketAddr {
        "127.0.0.1:0".parse().unwrap()
    }

    /// A server built from `server_config` and a client pinned to its certificate's hash.
    /// The endpoints are returned so they outlive the connections.
    pub(crate) async fn pair() -> (Connection, Connection, Endpoint<Server>, Endpoint<Client>) {
        pair_with(|_| {}).await
    }

    /// As [`pair`], with the client's configuration changed by `tune`.
    pub(crate) async fn pair_with(
        tune: impl FnOnce(&mut ClientConfig),
    ) -> (Connection, Connection, Endpoint<Server>, Endpoint<Client>) {
        let id = identity();
        let hash = id.certificate_chain().as_slice()[0].hash();
        let server = Endpoint::server(server_config(loopback(), id)).unwrap();
        let port = server.local_addr().unwrap().port();
        let mut client_cfg = ClientConfig::builder()
            .with_bind_address(loopback())
            .with_server_certificate_hashes([hash])
            .build();
        tune(&mut client_cfg);
        let client = Endpoint::client(client_cfg).unwrap();
        let accept = async {
            let req = server.accept().await.await.unwrap();
            req.accept().await.unwrap()
        };
        let connect = async {
            client
                .connect(format!("https://127.0.0.1:{port}/wt"))
                .await
                .unwrap()
        };
        let (s, c) = timeout(LONG, async { tokio::join!(accept, connect) })
            .await
            .expect("loopback handshake");
        (s, c, server, client)
    }

    #[test]
    fn every_window_and_count_is_set() {
        let cfg = server_config(loopback(), identity());
        let text = format!("{:?}", cfg.quic_config());
        for want in [
            "max_concurrent_bidi_streams: 2,",
            "max_concurrent_uni_streams: 4,",
            "max_idle_timeout: Some(15000),",
            " receive_window: 16384,",
            "stream_receive_window: 262144,",
            "keep_alive_interval: None,",
            "datagram_receive_buffer_size: Some(4096),",
            "retry_token_lifetime: 15s,",
            "migration: false,",
            "max_incoming: 64,",
            "incoming_buffer_size: 65536,",
            "incoming_buffer_size_total: 1048576,",
        ] {
            assert!(text.contains(want), "{want:?} not in {text}");
        }
    }

    #[test]
    fn early_data_is_off() {
        let tls = tls_config(&identity());
        assert_eq!(tls.max_early_data_size, 0);
        assert_eq!(tls.alpn_protocols, vec![b"h3".to_vec()]);
    }

    #[tokio::test]
    async fn congestion_is_cubic() {
        let (s, _c, _se, _ce) = pair().await;
        let state = s.quic_connection().congestion_state();
        assert!(
            state
                .into_any()
                .downcast::<wtransport::quinn::congestion::Cubic>()
                .is_ok()
        );
    }

    #[tokio::test]
    async fn third_bidi_stream_waits() {
        let (_s, c, _se, _ce) = pair().await;
        // the CONNECT stream is the first; the live stream the second
        let _live = timeout(LONG, c.open_bi()).await.unwrap().unwrap();
        assert!(timeout(WAIT, c.open_bi()).await.is_err());
    }

    #[tokio::test]
    async fn fifth_uni_waits_until_after_auth() {
        let (s, c, _se, _ce) = pair().await;
        // The limits count every QUIC stream. A browser's HTTP/3 control and two QPACK streams
        // leave it one spare; this `wtransport` client opens only the control stream, so streams
        // 2 to 4 are WebTransport ones here and the fifth is the first that must wait.
        let mut open = Vec::new();
        for _ in 2..=4 {
            open.push(timeout(LONG, c.open_uni()).await.unwrap().unwrap());
        }
        let fifth = c.open_uni();
        tokio::pin!(fifth);
        assert!(timeout(WAIT, &mut fifth).await.is_err());
        after_auth(&s);
        open.push(timeout(LONG, &mut fifth).await.unwrap().unwrap());
        open.push(timeout(LONG, c.open_uni()).await.unwrap().unwrap()); // the sixth
        assert!(timeout(WAIT, c.open_uni()).await.is_err());
    }

    #[tokio::test]
    async fn window_holds_before_auth() {
        let (_s, c, _se, _ce) = pair().await;
        let (mut tx, _rx) = timeout(LONG, async { c.open_bi().await.unwrap().await })
            .await
            .unwrap()
            .unwrap();
        let data = vec![0u8; 64 * 1024];
        let mut accepted = 0;
        while accepted < data.len() {
            match timeout(WAIT, tx.write(&data[accepted..])).await {
                Ok(n) => accepted += n.unwrap(),
                Err(_) => break,
            }
        }
        assert!(
            accepted > 0 && accepted <= 16 * 1024,
            "{accepted} bytes accepted"
        );
    }
}
