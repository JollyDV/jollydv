//! The WebTransport listener's accept loop. Each attempt gets
//! [`decide`]: a Retry while its address is unvalidated, then the TCP loop's handshake rate and
//! its slot pool. An admitted attempt has 5 s from admission to `auth_ok` (step 4); its slot is
//! released at `auth_ok` or at the close, and an evicted one is closed. [`rotate`] announces the
//! next pinned certificate a day early and replaces the served one when it is due.

use std::borrow::Borrow;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use jdv_transport::wt_config::server_config;
use time::OffsetDateTime;
use tokio::sync::{Notify, oneshot, watch};
use tokio::time::{Instant, MissedTickBehavior};
use wtransport::{
    Endpoint, Identity, endpoint::IncomingSession, endpoint::endpoint_side::Server, quinn,
};

use crate::login::{lock, now};
use crate::server::{Shared, Via, refused_start};
use crate::tls::{PINNED_OVERLAP, Pinned};
use crate::{sessions::Platform, wt_accept::Decision, wt_accept::decide};

/// From admission to `auth_ok`: the QUIC handshake, the CONNECT and the `auth` message.
pub const AUTH_DEADLINE: Duration = Duration::from_secs(5);

/// Accepts on `endpoint` until `stop`. `handler(incoming, peer, auth_ok)` serves one admitted
/// attempt and fires `auth_ok` when the client has authenticated (`handshake::run` does).
pub(crate) async fn serve<P, H, F>(
    endpoint: impl Borrow<Endpoint<Server>>,
    sh: Arc<Shared<P>>,
    handler: H,
    stop: impl Future<Output = ()>,
) where
    P: Platform,
    H: Fn(IncomingSession, IpAddr, oneshot::Sender<()>) -> F,
    F: Future<Output = ()> + Send + 'static,
{
    let endpoint = endpoint.borrow();
    tokio::pin!(stop);
    loop {
        let incoming = tokio::select! {
            i = endpoint.accept() => i,
            () = &mut stop => break,
        };
        let ip = incoming.remote_address().ip();
        let validated = incoming.remote_address_validated();
        let decision = {
            let (mut limiter, trusted) = (lock(&sh.router.limiter), sh.router.trusted.contains(ip));
            decide(
                validated,
                ip,
                trusted,
                &mut limiter,
                &mut lock(&sh.limits),
                now(),
            )
        };
        let (id, evicted) = match decision {
            Decision::Retry => {
                incoming.retry();
                continue;
            }
            Decision::Refuse(why) => {
                incoming.refuse();
                lock(&sh.refusals).add(why, Via::Quic, ip);
                continue;
            }
            Decision::Admit { id, evicted } => (id, evicted),
        };
        if let Some(k) = evicted.and_then(|e| lock(&sh.kills).get(&e).cloned()) {
            k.notify_one();
        }
        let kill = Arc::new(Notify::new());
        lock(&sh.kills).insert(id, kill.clone());
        let (tx, rx) = oneshot::channel();
        let conn = handler(incoming, ip, tx);
        tokio::spawn(admitted(sh.clone(), id, kill, rx, conn));
    }
}

/// Runs one admitted connection. Until `auth_ok` fires it holds slot `id`, and the deadline or
/// `kill` drops `conn`, which closes the connection. The slot is released exactly once: at
/// `auth_ok`, when `conn` ends, or when the sender is dropped unfired, which leaves the deadline.
async fn admitted<P: Platform>(
    sh: Arc<Shared<P>>,
    id: u64,
    kill: Arc<Notify>,
    auth_ok: oneshot::Receiver<()>,
    conn: impl Future<Output = ()>,
) {
    let release = || {
        lock(&sh.limits).release(id);
        lock(&sh.kills).remove(&id);
    };
    tokio::pin!(conn);
    let deadline = tokio::time::sleep(AUTH_DEADLINE);
    tokio::pin!(deadline);
    let signal = tokio::select! {
        s = auth_ok => s,
        () = &mut conn => return release(),
        () = &mut deadline => return release(),
        () = kill.notified() => return release(),
    };
    release();
    if signal.is_ok() {
        conn.await;
    } else {
        let _ = tokio::time::timeout_at(deadline.deadline(), conn).await;
    }
}

/// How often [`rotate`] looks at the pinned certificate's age, on tokio's clock.
pub const ROTATE_EVERY: Duration = Duration::from_secs(3600);

/// The pinned certificate in use, and the listener's first QUIC configuration, whose Retry token
/// key every replacement keeps, so a client given a Retry before a change takes no second one.
pub(crate) struct Rotation {
    pub pinned: Pinned,
    quic: quinn::ServerConfig,
}

/// The listener on UDP `bind` with `pinned`'s certificate, and what [`rotate`] needs.
pub(crate) fn pinned_endpoint(
    bind: SocketAddr,
    pinned: Pinned,
) -> io::Result<(Endpoint<Server>, Rotation)> {
    let cfg = server_config(bind, pinned.identity.clone_identity());
    let quic = cfg.quic_config().clone();
    Ok((Endpoint::server(cfg)?, Rotation { pinned, quic }))
}

impl Rotation {
    /// One more listener, on UDP `bind`, with the same certificate and the same QUIC configuration, so the same
    /// Retry token key.
    fn endpoint(&self, bind: SocketAddr) -> io::Result<Endpoint<Server>> {
        let mut cfg = server_config(bind, self.pinned.identity.clone_identity());
        *cfg.quic_config_mut() = self.quic.clone();
        Endpoint::server(cfg)
    }
}

/// The WebTransport listeners: one UDP socket per address of `addrs`, the TCP listeners' own, each with the
/// operator's pair, or else all with one pinned certificate and what replaces it. A bind that fails refuses the
/// start, naming the address, and the sockets bound before it are dropped. Only with no `--listen` (`given`
/// false), an IPv6 address that won't bind is a warning and the others serve without it, as for TCP.
pub(crate) async fn endpoints(
    addrs: &[SocketAddr],
    given: bool,
    operator: Option<(&Path, &Path)>,
) -> io::Result<(Vec<Endpoint<Server>>, Option<Rotation>)> {
    let operator = match operator {
        Some((cert, key)) => Some(
            Identity::load_pemfiles(cert, key)
                .await
                .map_err(|e| refused_start(format!("webtransport: {}: {e}", cert.display())))?,
        ),
        None => None,
    };
    let (mut bound, mut rotation) = (Vec::new(), None);
    for &addr in addrs {
        let made = if let Some(id) = &operator {
            Endpoint::server(server_config(addr, id.clone_identity()))
        } else if let Some(r) = &rotation {
            Rotation::endpoint(r, addr)
        } else {
            let p = crate::tls::pinned(OffsetDateTime::now_utc())
                .map_err(|e| refused_start(format!("webtransport: no pinned certificate: {e}")))?;
            pinned_endpoint(addr, p).map(|(endpoint, r)| {
                rotation = Some(r);
                endpoint
            })
        };
        match made {
            // The address only: nothing about the certificate or its key.
            Ok(endpoint) => {
                log::info!(target: "jdv::net", "webtransport: listening on udp {addr}");
                bound.push(endpoint);
            }
            Err(e) if !given && addr.is_ipv6() => log::warn!(
                target: "jdv::net",
                "webtransport: cannot bind udp {addr}: {e}; serving without it"
            ),
            Err(e) => {
                let why = format!("webtransport: cannot bind udp {addr}: {e}");
                return Err(refused_start(why));
            }
        }
    }
    Ok((bound, rotation))
}

/// Every [`ROTATE_EVERY`], looks at the served certificate's age at `clock()`. From
/// [`Pinned::announce_due`], `make` makes the next one, which is kept here in
/// memory only, and `hashes` names both, the served one first. From [`Pinned::due`] the endpoint
/// takes the next one for new handshakes only and the old key is dropped; `hashes` names the new
/// one, then the old, and [`PINNED_OVERLAP`] later the new one alone. The listener only ever
/// serves one certificate, on every one of `endpoints`, and sessions already open go on. The one exception: when
/// the reload of some socket fails after others took the new certificate, the sockets serve different
/// certificates, every one of them named in `hashes`, until a later look has loaded the new one into them all. A failure to make or load one keeps
/// the served certificate, logs one warning, and is tried again at the next look; a next one
/// first made when the served one is already due is taken at that same look. A next one that is
/// itself due, unserved, after a jump of the clock is dropped and never served, and `hashes` names
/// the served one alone from that look, even if making another fails there. A reload that fails
/// keeps the announced next one, named as before and loaded again at the next look, without
/// `make` being called again. Never ends.
pub(crate) async fn rotate(
    endpoints: &[impl Borrow<Endpoint<Server>>],
    hashes: &watch::Sender<Vec<[u8; 32]>>,
    clock: impl Fn() -> OffsetDateTime,
    r: Rotation,
    make: impl FnMut(OffsetDateTime) -> io::Result<Pinned>,
) {
    // Each socket's reload; one that fails leaves the next one announced, and every socket is loaded again
    // at the next look.
    let load = |q: &quinn::ServerConfig, p: &Pinned| {
        let loaded = endpoints.iter().map(|e| reload(e.borrow(), q, p));
        let last = loaded.collect::<io::Result<Vec<_>>>()?.pop();
        last.ok_or_else(|| io::Error::other("no listener"))
    };
    rotate_with(hashes, clock, r, make, load).await;
}

/// [`rotate`], with `load` in place of the endpoint's reload: it takes the QUIC configuration in
/// use and the certificate to serve, and returns the configuration now in use.
async fn rotate_with(
    hashes: &watch::Sender<Vec<[u8; 32]>>,
    clock: impl Fn() -> OffsetDateTime,
    mut r: Rotation,
    mut make: impl FnMut(OffsetDateTime) -> io::Result<Pinned>,
    mut load: impl FnMut(&quinn::ServerConfig, &Pinned) -> io::Result<quinn::ServerConfig>,
) {
    let mut look = tokio::time::interval_at(Instant::now() + ROTATE_EVERY, ROTATE_EVERY);
    look.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // The error is rcgen's or the endpoint's: no key material.
    let failed = |e: io::Error| {
        log::warn!(
            target: "jdv::net",
            "webtransport: the pinned certificate was not replaced, trying again in 1 h: {e}"
        );
    };
    // The announced certificate, not served yet.
    let mut next: Option<Pinned> = None;
    loop {
        look.tick().await;
        let now = clock();
        // The clock jumped: a next one as old as that is not served, nor named any longer.
        if next.as_ref().is_some_and(|n| n.due(now)) {
            next = None;
            hashes.send_replace(vec![r.pinned.sha256]);
        }
        if next.is_none() && r.pinned.announce_due(now) {
            match make(now) {
                Ok(p) => {
                    hashes.send_replace(vec![r.pinned.sha256, p.sha256]);
                    next = Some(p);
                }
                Err(e) => failed(e),
            }
        }
        let Some(pinned) = next.take_if(|_| r.pinned.due(now)) else {
            continue;
        };
        match load(&r.quic, &pinned) {
            Ok(quic) => {
                hashes.send_replace(vec![pinned.sha256, r.pinned.sha256]);
                // The old certificate's key goes with the old config; the token key is kept.
                r = Rotation { pinned, quic };
                // The old hash stays named this long, though its certificate is served no more.
                tokio::time::sleep(PINNED_OVERLAP).await;
                hashes.send_replace(vec![r.pinned.sha256]);
            }
            Err(e) => {
                next = Some(pinned);
                failed(e);
            }
        }
    }
}

/// Loads `p`'s certificate into `endpoint` for new handshakes only, keeping `quic`'s Retry
/// token key: a client given a Retry before the reload takes no second one (RFC 9000, "Handling a Retry Packet").
/// Returns the configuration loaded, which shares that key and holds only `p`'s certificate.
fn reload(
    endpoint: &Endpoint<Server>,
    quic: &quinn::ServerConfig,
    p: &Pinned,
) -> io::Result<quinn::ServerConfig> {
    let mut cfg = server_config(endpoint.local_addr()?, p.identity.clone_identity());
    let crypto = cfg.quic_config().crypto.clone();
    let q = cfg.quic_config_mut();
    *q = quic.clone();
    q.crypto = crypto;
    let kept = q.clone();
    endpoint.reload_config(cfg, false)?;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::{PINNED_ANNOUNCE, PINNED_OVERLAP, PINNED_ROTATE};
    use crate::{conn_limits::Source, ratelimit::Conn, server::Unsupported};
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use tokio::{task::JoinHandle, time::advance, time::timeout};
    use wtransport::error::{ConnectingError, ConnectionError};
    use wtransport::tls::Sha256Digest;
    use wtransport::{ClientConfig, Connection, endpoint::endpoint_side::Client};

    const LONG: Duration = Duration::from_secs(10);
    const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    /// What the stub handler saw: calls, and handlers ended or dropped.
    #[derive(Clone, Default)]
    struct Probe {
        calls: Arc<AtomicUsize>,
        gone: Arc<AtomicUsize>,
    }

    struct Gone(Arc<AtomicUsize>);

    impl Drop for Gone {
        fn drop(&mut self) {
            self.0.fetch_add(1, SeqCst);
        }
    }

    /// The stub handler: accepts the session, fires `auth_ok` if `auth` (else holds the
    /// sender), and runs until the client closes.
    async fn stub(p: Probe, auth: bool, incoming: IncomingSession, tx: oneshot::Sender<()>) {
        p.calls.fetch_add(1, SeqCst);
        let _gone = Gone(p.gone.clone());
        let Ok(conn) = async { incoming.await?.accept().await }.await else {
            return;
        };
        let mut tx = Some(tx);
        if auth {
            let _ = tx.take().map(|t| t.send(()));
        }
        conn.closed().await;
    }

    struct Fx {
        sh: Arc<Shared<Unsupported>>,
        p: Probe,
        port: u16,
        hash: Sha256Digest,
        client: Endpoint<Client>,
        stop: oneshot::Sender<()>,
        served: JoinHandle<()>,
    }

    impl Fx {
        async fn start(auth: bool) -> Fx {
            let id = Identity::self_signed(["localhost", "127.0.0.1"]).unwrap();
            let hash = id.certificate_chain().as_slice()[0].hash();
            let bind = SocketAddr::new(LOOPBACK, 0);
            Fx::on(
                Endpoint::server(server_config(bind, id)).unwrap(),
                hash,
                auth,
            )
        }

        /// Serves `endpoint`, whose certificate's hash is `hash`.
        fn on(
            endpoint: impl Borrow<Endpoint<Server>> + Send + 'static,
            hash: Sha256Digest,
            auth: bool,
        ) -> Fx {
            let dir = std::env::temp_dir().join(format!("jdvd-wt-server-{}", std::process::id()));
            let sh = Arc::new(Shared::bare(&dir));
            let port = endpoint.borrow().local_addr().unwrap().port();
            let (stop, stopped) = oneshot::channel::<()>();
            let p = Probe::default();
            let q = p.clone();
            let handler = move |i, _, tx| stub(q.clone(), auth, i, tx);
            let stopped = async { stopped.await.unwrap_or(()) };
            let served = tokio::spawn(serve(endpoint, sh.clone(), handler, stopped));
            let client = client(LOOPBACK, [hash.clone()]);
            Fx {
                sh,
                p,
                port,
                hash,
                client,
                stop,
                served,
            }
        }

        async fn connect(&self, c: &Endpoint<Client>) -> Result<Connection, ConnectingError> {
            let url = format!("https://127.0.0.1:{}/wt", self.port);
            timeout(LONG, c.connect(url)).await.unwrap()
        }

        /// Slots held, and kill handles registered.
        fn held(&self) -> (usize, usize) {
            (lock(&self.sh.limits).count(), lock(&self.sh.kills).len())
        }

        fn gone(&self) -> usize {
            self.p.gone.load(SeqCst)
        }
    }

    /// A client bound to `bind`, pinned to the certificates with `hashes`.
    fn client(bind: IpAddr, hashes: impl IntoIterator<Item = Sha256Digest>) -> Endpoint<Client> {
        let cfg = ClientConfig::builder()
            .with_bind_address(SocketAddr::new(bind, 0))
            .with_server_certificate_hashes(hashes)
            .build();
        Endpoint::client(cfg).unwrap()
    }

    /// Waits, on the real clock, until `f` holds.
    async fn until(f: impl Fn() -> bool) {
        let wait = async {
            while !f() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(LONG, wait).await.expect("condition never held");
    }

    /// Lets the spawned tasks run without moving a paused clock. Await no I/O while it is
    /// paused: tokio would jump the clock forward and set off quinn's own timers.
    async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    /// The `n`th address of the benchmarking range, never a real one.
    fn ip(n: u32) -> Source {
        IpAddr::V4(Ipv4Addr::from(0xc612_0000 + n)).into()
    }

    #[tokio::test]
    async fn first_attempt_is_retried_then_admitted() {
        let f = Fx::start(false).await;
        let _c = f.connect(&f.client).await.unwrap();
        assert_eq!((f.p.calls.load(SeqCst), f.held()), (1, (1, 1)));
        // Only the validated attempt was counted: 59 of the minute's 60 remain.
        let mut rl = lock(&f.sh.router.limiter);
        let mut quic = || rl.check_conn(Conn::QuicHandshake, LOOPBACK.into(), false, now());
        assert_eq!((0..60).filter(|_| quic().is_ok()).count(), 59);
    }

    #[tokio::test]
    async fn over_rate_is_refused_and_takes_no_slot() {
        let f = Fx::start(false).await;
        for _ in 0..60 {
            let mut rl = lock(&f.sh.router.limiter);
            rl.check_conn(Conn::QuicHandshake, LOOPBACK.into(), false, now())
                .unwrap();
        }
        assert!(f.connect(&f.client).await.is_err());
        assert_eq!((f.p.calls.load(SeqCst), f.held()), (0, (0, 0)));
        assert_eq!(lock(&f.sh.refusals).counts(), (1, 0));
    }

    #[tokio::test]
    async fn slot_is_released_once_at_auth_or_close() {
        // At `auth_ok`, while the handler runs on.
        let f = Fx::start(true).await;
        let a = f.connect(&f.client).await.unwrap();
        until(|| f.held() == (0, 0)).await;
        assert_eq!(f.gone(), 0);
        // Another holder's slot is untouched when that handler ends.
        lock(&f.sh.limits).admit(ip(1), false);
        a.close(0u32.into(), b"");
        until(|| f.gone() == 1).await;
        assert_eq!(f.held(), (1, 0));
        // At the close, for a handler that never signals.
        let f = Fx::start(false).await;
        let b = f.connect(&f.client).await.unwrap();
        assert_eq!(f.held(), (1, 1));
        b.close(0u32.into(), b"");
        until(|| f.gone() == 1 && f.held() == (0, 0)).await;
    }

    #[tokio::test]
    async fn auth_signal_disarms_the_5s_timer() {
        let f = Fx::start(true).await;
        let c = f.connect(&f.client).await.unwrap();
        until(|| f.held() == (0, 0)).await;
        tokio::time::pause();
        advance(AUTH_DEADLINE + Duration::from_secs(1)).await;
        settle().await;
        assert_eq!(f.gone(), 0);
        assert!(c.quic_connection().close_reason().is_none());
    }

    #[tokio::test]
    async fn no_auth_signal_in_5s_drops_the_handler() {
        let f = Fx::start(false).await;
        let _c = f.connect(&f.client).await.unwrap();
        // The server's side has registered before the clock stops, however the tasks are scheduled.
        until(|| f.held() == (1, 1)).await;
        tokio::time::pause();
        advance(AUTH_DEADLINE - Duration::from_secs(1)).await;
        settle().await;
        assert_eq!((f.gone(), f.held()), (0, (1, 1)));
        advance(Duration::from_secs(1)).await;
        // `until` would sleep, and a sleep on a paused clock jumps it; yield instead, up to 5000 times, not a fixed 50.
        for _ in 0..5000 {
            if f.gone() == 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!((f.gone(), f.held()), (1, (0, 0)));
    }

    #[tokio::test]
    async fn eviction_drops_the_handler() {
        let f = Fx::start(false).await;
        let first = f.connect(&f.client).await.unwrap();
        // Loopback holds the first and one more, 62 sources one each: the pool is full.
        lock(&f.sh.limits).admit(LOOPBACK.into(), false);
        for n in 0..62 {
            lock(&f.sh.limits).admit(ip(n), false);
        }
        // A QUIC attempt from another source evicts the largest holder's oldest: the first.
        let other = client(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)), [f.hash.clone()]);
        let _second = f.connect(&other).await.unwrap();
        timeout(LONG, first.closed()).await.unwrap();
        until(|| f.gone() == 1).await;
        assert_eq!((f.p.calls.load(SeqCst), f.held()), (2, (64, 1)));
    }

    /// Two listen addresses give two UDP sockets with the one pinned certificate, and a session opens on each;
    /// both feed the one admission table.
    #[tokio::test]
    async fn two_addresses_give_two_sockets_and_a_session_opens_on_each() {
        let lo = SocketAddr::new(LOOPBACK, 0);
        let (sockets, rotation) = endpoints(&[lo, lo], true, None).await.unwrap();
        assert_eq!(sockets.len(), 2);
        let hash = Sha256Digest::new(rotation.expect("a pinned certificate").pinned.sha256);
        let dir = std::env::temp_dir().join(format!("jdvd-wt-two-{}", std::process::id()));
        let sh = Arc::new(Shared::bare(&dir));
        let (c, mut open) = (client(LOOPBACK, [hash]), Vec::new());
        for e in sockets {
            let port = e.local_addr().unwrap().port();
            let handler = |i, _, tx| stub(Probe::default(), false, i, tx);
            tokio::spawn(serve(e, sh.clone(), handler, std::future::pending()));
            let url = format!("https://127.0.0.1:{port}/wt");
            open.push((port, timeout(LONG, c.connect(url)).await.unwrap().unwrap()));
        }
        assert_ne!(open[0].0, open[1].0);
        assert_eq!(lock(&sh.limits).count(), 2);
    }

    /// A UDP port already in use fails the start, with the address in the error and status 2. Only with no
    /// `--listen` is an IPv6 address that won't bind passed over.
    #[tokio::test]
    async fn a_udp_port_in_use_fails_the_start_naming_the_address() {
        let free = SocketAddr::new(LOOPBACK, 0);
        let held = std::net::UdpSocket::bind(free).unwrap();
        let taken = held.local_addr().unwrap();
        let e = endpoints(&[free, taken], true, None).await.err();
        let e = e.expect("started on a port in use");
        assert!(crate::server::no_restart(&e), "{e}");
        let named = format!("webtransport: cannot bind udp {taken}: ");
        assert!(e.to_string().starts_with(&named), "{e}");
        // A host with no IPv6 has nothing to hold here.
        let Ok(held) = std::net::UdpSocket::bind((std::net::Ipv6Addr::LOCALHOST, 0)) else {
            return;
        };
        let taken = held.local_addr().unwrap();
        let (sockets, _) = endpoints(&[free, taken], false, None).await.unwrap();
        assert_eq!(sockets.len(), 1);
        let e = endpoints(&[free, taken], true, None).await.err();
        let e = e.expect("started on a port in use");
        assert!(e.to_string().contains(&format!("udp {taken}")), "{e}");
    }

    /// The IPv4 and the IPv6 wildcard address each get a UDP socket on one port, and a session opens over IPv6:
    /// an IPv6 socket takes IPv6 only, whatever the host's setting.
    #[tokio::test]
    async fn both_wildcard_addresses_bind_udp_on_one_port() {
        use std::net::Ipv6Addr;
        // A host with no IPv6 has nothing to bind here.
        if std::net::UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).is_err() {
            return;
        }
        let v4 = [(Ipv4Addr::UNSPECIFIED, 0).into()];
        let (v4, _) = endpoints(&v4, true, None).await.unwrap();
        let port = v4[0].local_addr().unwrap().port();
        let v6 = [(Ipv6Addr::UNSPECIFIED, port).into()];
        let (mut v6, rotation) = endpoints(&v6, true, None).await.unwrap();
        let hash = Sha256Digest::new(rotation.unwrap().pinned.sha256);
        let f = Fx::on(v6.remove(0), hash.clone(), false);
        let c = client(Ipv6Addr::LOCALHOST.into(), [hash]);
        let url = format!("https://[{}]:{port}/wt", Ipv6Addr::LOCALHOST);
        timeout(LONG, c.connect(url)).await.unwrap().unwrap();
        assert_eq!(f.p.calls.load(SeqCst), 1);
    }

    /// `decide` keeps no `expect(dead_code)` of its own: `serve` is its only caller.
    #[test]
    fn decide_waits_on_no_task() {
        let src = include_str!("wt_accept.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap();
        assert!(code.len() < src.len(), "wt_accept.rs has no tests module");
        assert!(!code.contains("dead_code"));
    }

    /// A rotation test's wall clock: 8 days back at its start, so that the first certificate
    /// and the one made 7 days on are both valid on the real clock a client checks; it then
    /// moves with tokio's.
    fn wall() -> impl Fn() -> OffsetDateTime + Send + 'static {
        let start = OffsetDateTime::now_utc() - time::Duration::days(8);
        let t0 = tokio::time::Instant::now();
        move || start + (tokio::time::Instant::now() - t0)
    }

    /// A listener on a pinned certificate made at `clock()`, with [`rotate`] running and its
    /// first look scheduled; `make` makes each replacement. Also the watch of hashes.
    async fn rotating(
        clock: impl Fn() -> OffsetDateTime + Send + 'static,
        make: impl FnMut(OffsetDateTime) -> io::Result<Pinned> + Send + 'static,
    ) -> (Fx, watch::Receiver<Vec<[u8; 32]>>) {
        let first = crate::tls::pinned(clock()).unwrap();
        let (tx, rx) = watch::channel(vec![first.sha256]);
        let hash = Sha256Digest::new(first.sha256);
        let (endpoint, r) = pinned_endpoint(SocketAddr::new(LOOPBACK, 0), first).unwrap();
        let endpoint = Arc::new(endpoint);
        let f = Fx::on(endpoint.clone(), hash, true);
        tokio::spawn(async move { rotate(&[endpoint], &tx, clock, r, make).await });
        settle().await;
        (f, rx)
    }

    /// A UDP relay to the listener on `port`. From the first Retry it passes back, it holds
    /// what the client sends until `release` fires. It counts the Retries.
    struct Relay {
        addr: SocketAddr,
        retries: Arc<AtomicUsize>,
        held: Arc<AtomicUsize>,
        release: oneshot::Sender<()>,
    }

    impl Relay {
        async fn start(port: u16) -> Relay {
            let server = SocketAddr::new(LOOPBACK, port);
            let sock = tokio::net::UdpSocket::bind((LOOPBACK, 0)).await.unwrap();
            let (release, mut go) = oneshot::channel::<()>();
            let r = Relay {
                addr: sock.local_addr().unwrap(),
                retries: Arc::default(),
                held: Arc::default(),
                release,
            };
            let (retries, held) = (r.retries.clone(), r.held.clone());
            tokio::spawn(async move {
                let (mut buf, mut client, mut queue) = (vec![0; 65_536], None, Some(Vec::new()));
                loop {
                    tokio::select! {
                        got = sock.recv_from(&mut buf) => {
                            let (n, from) = got.unwrap();
                            let p = buf[..n].to_vec();
                            if from == server {
                                // A long header of type Retry (RFC 9000 §17.2.5).
                                retries.fetch_add(usize::from(p[0] & 0xf0 == 0xf0), SeqCst);
                                let _ = sock.send_to(&p, client.unwrap()).await;
                                continue;
                            }
                            client = Some(from);
                            match queue.as_mut() {
                                Some(q) if retries.load(SeqCst) > 0 => {
                                    held.fetch_add(1, SeqCst);
                                    q.push(p);
                                }
                                _ => drop(sock.send_to(&p, server).await),
                            }
                        }
                        _ = &mut go, if queue.is_some() => {
                            for p in queue.take().unwrap() {
                                let _ = sock.send_to(&p, server).await;
                            }
                        }
                    }
                }
            });
            r
        }
    }

    /// Jumps the paused clock to `age` after `t0` and lets the tasks run, then resumes it: no
    /// I/O is awaited while it is paused, and the real time spent between jumps does not add up.
    async fn jump(t0: Instant, age: Duration) {
        tokio::time::pause();
        advance(age.saturating_sub(t0.elapsed())).await;
        settle().await;
        tokio::time::resume();
    }

    /// One hash until 6 days, then the served one and the next, which is
    /// not served yet. At 7 days the listener changes, once; the old hash is named second for
    /// 300 s more, then the new one alone. A client pinned to both connects before and after
    /// the change, and one pinned to the old alone is refused after it; a session opened before
    /// goes on; an attempt holding a Retry token from before the reload connects with no second
    /// Retry.
    #[tokio::test]
    async fn rotation_at_7_days() {
        let (clock, t0) = (wall(), Instant::now());
        let next = crate::tls::pinned(clock() + PINNED_ANNOUNCE).unwrap();
        let new = Sha256Digest::new(next.sha256);
        let mut next = Some(next);
        let (f, mut rx) = rotating(clock, move |_| Ok(next.take().expect("made once"))).await;
        let old = *rx.borrow_and_update().first().unwrap();
        let both = || client(LOOPBACK, [f.hash.clone(), new.clone()]);
        let (announce, rotate) = (PINNED_ANNOUNCE.unsigned_abs(), PINNED_ROTATE.unsigned_abs());
        let s = Duration::from_secs;
        // One jump to 5 s before 6 days: the looks it passes are skipped, the one that runs
        // makes nothing.
        jump(t0, announce - s(5)).await;
        assert!(!rx.has_changed().unwrap());
        // The look at 6 days: both hashes are named, and the old certificate is still served.
        jump(t0, announce + s(1)).await;
        assert_eq!(*rx.borrow_and_update(), [old, *new.as_ref()]);
        drop(f.connect(&both()).await.unwrap());
        let early = f.connect(&client(LOOPBACK, [new.clone()])).await;
        assert!(refused(early), "the next certificate is not served yet");
        jump(t0, rotate - s(5)).await;
        assert!(!rx.has_changed().unwrap());
        // Before the reload: a session on the old certificate, and an attempt held after its Retry.
        let before = f.connect(&f.client).await.unwrap();
        let relay = Relay::start(f.port).await;
        let (c, url) = (
            both(),
            format!("https://127.0.0.1:{}/wt", relay.addr.port()),
        );
        let held = tokio::spawn(async move { c.connect(url).await });
        until(|| relay.held.load(SeqCst) > 0).await;
        // The look at 7 days.
        jump(t0, rotate + s(1)).await;
        assert_eq!(*rx.borrow_and_update(), [*new.as_ref(), old]);
        let _ = relay.release.send(());
        let held = timeout(LONG, held).await.unwrap().unwrap();
        assert!(held.is_ok(), "{:?}", held.err());
        assert_eq!(relay.retries.load(SeqCst), 1);
        assert!(
            refused(f.connect(&f.client).await),
            "the old hash is refused"
        );
        drop(f.connect(&both()).await.unwrap());
        assert!(before.quic_connection().close_reason().is_none());
        drop((before, held));
        // The old hash is named until 300 s after the change, and never again.
        jump(t0, rotate + PINNED_OVERLAP).await;
        assert!(!rx.has_changed().unwrap());
        jump(t0, rotate + PINNED_OVERLAP + s(2)).await;
        assert_eq!(*rx.borrow_and_update(), [*new.as_ref()]);
        f.connect(&client(LOOPBACK, [new])).await.unwrap();
        assert!(!rx.has_changed().unwrap());
    }

    /// A rotation reaches every listener: two sockets on the one pinned certificate both serve the new one
    /// after the change, and both refuse a client pinned to the old one alone.
    #[tokio::test]
    async fn a_rotation_reaches_every_listener() {
        let (clock, t0) = (wall(), Instant::now());
        let first = crate::tls::pinned(clock()).unwrap();
        let next = crate::tls::pinned(clock() + PINNED_ANNOUNCE).unwrap();
        let (old, new) = (first.sha256, Sha256Digest::new(next.sha256));
        let (tx, mut rx) = watch::channel(vec![old]);
        let lo = SocketAddr::new(LOOPBACK, 0);
        let (a, r) = pinned_endpoint(lo, first).unwrap();
        let sockets = [Arc::new(a), Arc::new(r.endpoint(lo).unwrap())];
        let on = |e: &Arc<Endpoint<Server>>| Fx::on(e.clone(), Sha256Digest::new(old), true);
        let fx = sockets.each_ref().map(on);
        let mut next = Some(next);
        let make = move |_| Ok(next.take().expect("made once"));
        tokio::spawn(async move { rotate(&sockets, &tx, clock, r, make).await });
        settle().await;
        for f in &fx {
            drop(f.connect(&f.client).await.unwrap());
        }
        jump(t0, PINNED_ANNOUNCE.unsigned_abs() + Duration::from_secs(1)).await;
        jump(t0, PINNED_ROTATE.unsigned_abs() + Duration::from_secs(1)).await;
        assert_eq!(*rx.borrow_and_update(), [*new.as_ref(), old]);
        for f in &fx {
            let pinned_to_old = f.connect(&f.client).await;
            assert!(refused(pinned_to_old), "port {}", f.port);
            f.connect(&client(LOOPBACK, [new.clone()])).await.unwrap();
        }
    }

    /// Whether the attempt ended on the client's own check of the server's certificate: a TLS
    /// alert, not a timeout, a closed endpoint or the server's refusal.
    fn refused(r: Result<Connection, ConnectingError>) -> bool {
        let Err(ConnectingError::ConnectionError(ConnectionError::QuicProto(e))) = r else {
            return false;
        };
        e.to_string().contains("invalid peer certificate")
    }

    /// A next certificate that reached 7 days of age unserved, the wall clock having
    /// jumped, is dropped at the next look: a fresh one is made and taken there, and the stale
    /// one is neither named nor served.
    #[tokio::test]
    async fn stale_next_is_never_served() {
        // 14 days back, so that the certificate made 13 days on is valid on the real clock.
        let start = OffsetDateTime::now_utc() - time::Duration::days(14);
        let t0 = Instant::now();
        let (f, mut rx) = rotating(move || start + (Instant::now() - t0), crate::tls::pinned).await;
        let a = rx.borrow_and_update()[0];
        jump(t0, PINNED_ANNOUNCE.unsigned_abs() + Duration::from_secs(1)).await;
        let b = rx.borrow_and_update()[1];
        jump(t0, Duration::from_secs(13 * 86_400 + 1)).await;
        let named = rx.borrow_and_update().clone();
        assert_eq!((named.len(), named[1]), (2, a));
        assert!(named[0] != a && named[0] != b, "a fresh one is named");
        let stale = client(LOOPBACK, [a, b].map(Sha256Digest::new));
        assert!(
            refused(f.connect(&stale).await),
            "neither old one is served"
        );
        let fresh = client(LOOPBACK, [Sha256Digest::new(named[0])]);
        f.connect(&fresh).await.unwrap();
    }

    /// A next certificate first made when the served one is already 7 days old is taken
    /// at that same look, so no certificate is served longer for the sake of an announcement.
    #[tokio::test]
    async fn late_next_is_taken_at_once() {
        let (_f, mut rx) = rotating(wall(), crate::tls::pinned).await;
        let old = rx.borrow_and_update()[0];
        tokio::time::pause();
        advance(PINNED_ROTATE.unsigned_abs() + Duration::from_secs(1)).await;
        settle().await;
        let named = rx.borrow_and_update().clone();
        assert_eq!((named.len(), named[1]), (2, old));
        assert_ne!(named[0], old);
    }

    /// A replacement that cannot be made keeps the old certificate, logs one warning,
    /// and is tried again an hour later.
    #[tokio::test]
    async fn failed_rotation_keeps_the_old() {
        crate::log::capture::start();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let make = move |at| match seen.fetch_add(1, SeqCst) {
            0 => Err(io::Error::other("no entropy")),
            _ => crate::tls::pinned(at),
        };
        let (f, mut rx) = rotating(wall(), make).await;
        let old = rx.borrow_and_update().clone();
        let warned = |l: &String| l.starts_with("WARN jdv::net: webtransport: the pinned");
        tokio::time::pause();
        advance(PINNED_ROTATE.unsigned_abs() + Duration::from_secs(1)).await;
        settle().await;
        let lines = crate::log::capture::take();
        let warnings = lines.iter().filter(|l| warned(l)).count();
        assert_eq!((calls.load(SeqCst), warnings), (1, 1), "{lines:?}");
        assert!(!rx.has_changed().unwrap());
        advance(ROTATE_EVERY - Duration::from_secs(60)).await;
        settle().await;
        assert_eq!(calls.load(SeqCst), 1);
        tokio::time::resume();
        drop(
            f.connect(&f.client)
                .await
                .expect("the old certificate is served"),
        );
        tokio::time::pause();
        advance(Duration::from_secs(60)).await;
        settle().await;
        assert_eq!(calls.load(SeqCst), 2);
        assert_ne!(*rx.borrow_and_update(), old);
        assert!(crate::log::capture::take().iter().all(|l| !warned(l)));
    }

    /// A reload that fails keeps the announced next certificate, named as before; it is
    /// loaded at the next look, with one warning and no new `make`.
    #[tokio::test]
    async fn a_failed_reload_keeps_the_announced_next() {
        crate::log::capture::start();
        let (start, t0) = (OffsetDateTime::now_utc(), Instant::now());
        let clock = move || start + (Instant::now() - t0);
        let first = crate::tls::pinned(clock()).unwrap();
        let served = first.sha256;
        let (tx, mut rx) = watch::channel(vec![served]);
        let (_endpoint, r) = pinned_endpoint(SocketAddr::new(LOOPBACK, 0), first).unwrap();
        let (made, loads) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (m, l) = (made.clone(), loads.clone());
        let make = move |at| {
            m.fetch_add(1, SeqCst);
            crate::tls::pinned(at)
        };
        let load = move |q: &quinn::ServerConfig, _: &Pinned| match l.fetch_add(1, SeqCst) {
            0 => Err(io::Error::other("no endpoint")),
            _ => Ok(q.clone()),
        };
        tokio::spawn(async move { rotate_with(&tx, clock, r, make, load).await });
        settle().await;
        let warned = |l: &String| l.starts_with("WARN jdv::net: webtransport: the pinned");
        tokio::time::pause();
        advance(PINNED_ROTATE.unsigned_abs() + Duration::from_secs(1)).await;
        settle().await;
        let lines = crate::log::capture::take();
        let named = rx.borrow_and_update().clone();
        assert_eq!((named.len(), named[0]), (2, served), "{named:?}");
        let next = named[1];
        let warnings = lines.iter().filter(|l| warned(l)).count();
        assert_eq!((made.load(SeqCst), loads.load(SeqCst), warnings), (1, 1, 1));
        advance(ROTATE_EVERY).await;
        settle().await;
        assert_eq!((made.load(SeqCst), loads.load(SeqCst)), (1, 2));
        assert_eq!(*rx.borrow_and_update(), [next, served]);
    }

    /// A next certificate dropped for being due, unserved, is no longer named, even if
    /// no other can be made at that look.
    #[tokio::test]
    async fn a_dropped_next_is_no_longer_named() {
        let start = OffsetDateTime::now_utc() - time::Duration::days(14);
        let t0 = Instant::now();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let make = move |at| match seen.fetch_add(1, SeqCst) {
            1 => Err(io::Error::other("no entropy")),
            _ => crate::tls::pinned(at),
        };
        let (_f, mut rx) = rotating(move || start + (Instant::now() - t0), make).await;
        let a = rx.borrow_and_update()[0];
        jump(t0, PINNED_ANNOUNCE.unsigned_abs() + Duration::from_secs(1)).await;
        let b = rx.borrow_and_update()[1];
        jump(t0, Duration::from_secs(13 * 86_400 + 1)).await;
        let named = rx.borrow_and_update().clone();
        assert_eq!(named, [a], "{b:?} is not named");
        tokio::time::pause();
        advance(ROTATE_EVERY).await;
        settle().await;
        let named = rx.borrow_and_update().clone();
        assert!(named.len() == 2 && named[0] != a && named[0] != b);
    }

    #[tokio::test]
    async fn stop_ends_the_loop() {
        let Fx { stop, served, .. } = Fx::start(false).await;
        let _ = stop.send(());
        timeout(LONG, served).await.unwrap().unwrap();
    }
}
