//! Per-socket TCP options for accepted connections.
//!
//! BBR and `TCP_NOTSENT_LOWAT` are set on the one socket only; system-wide settings are never touched.
//! Those two are Linux-only; on other targets they are reported as not applied, without a warning.
//! When the kernel refuses an option, a warning goes to `warn` and the connection carries on.

use socket2::SockRef;
use std::io;
use tokio::net::TcpStream;

/// Unsent bytes allowed in the kernel send buffer before the socket stops reporting writable.
pub const NOTSENT_LOWAT: u32 = 16 * 1024;

/// Congestion control wanted on each accepted socket.
pub const CONGESTION: &str = "bbr";

/// Which options the kernel accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applied {
    pub congestion: bool,
    pub notsent_lowat: bool,
    pub nodelay: bool,
}

/// Sets BBR, `TCP_NOTSENT_LOWAT` and `TCP_NODELAY`, warning on stderr for each one the kernel refuses.
pub fn tune(stream: &TcpStream) -> Applied {
    tune_with(stream, CONGESTION, |m| {
        eprintln!("jdv-transport: warning: {m}")
    })
}

/// As [`tune`], with the congestion algorithm and the warning sink chosen by the caller.
pub fn tune_with(stream: &TcpStream, congestion: &str, mut warn: impl FnMut(&str)) -> Applied {
    let sock = SockRef::from(stream);
    let mut check = |what: &str, r: io::Result<()>| match r {
        Ok(()) => true,
        Err(e) => {
            warn(&format!("could not set {what}: {e}; continuing without it"));
            false
        }
    };
    // socket2 offers these two on Linux-family targets only; elsewhere they are not applied.
    #[cfg(target_os = "linux")]
    let (congestion, notsent_lowat) = (
        check(
            "TCP_CONGESTION",
            sock.set_tcp_congestion(congestion.as_bytes()),
        ),
        check(
            "TCP_NOTSENT_LOWAT",
            sock.set_tcp_notsent_lowat(NOTSENT_LOWAT),
        ),
    );
    #[cfg(not(target_os = "linux"))]
    let (congestion, notsent_lowat) = {
        let _ = (&sock, congestion);
        (false, false)
    };
    Applied {
        congestion,
        notsent_lowat,
        // No Nagle: a frame's last partial segment must not wait behind an unacked one.
        nodelay: check("TCP_NODELAY", stream.set_nodelay(true)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn pair() -> TcpStream {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let _c = TcpStream::connect(addr).await.unwrap();
        l.accept().await.unwrap().0
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn lowat_is_set_and_bbr_is_set_or_warned() {
        let s = pair().await;
        let mut warnings = Vec::new();
        let a = tune_with(&s, CONGESTION, |m| warnings.push(m.to_string()));
        assert!(a.notsent_lowat, "{warnings:?}");
        let sock = SockRef::from(&s);
        assert_eq!(sock.tcp_notsent_lowat().unwrap(), NOTSENT_LOWAT);
        // BBR may be absent from the kernel (module not loaded); then it must have warned.
        assert_eq!(a.congestion, warnings.is_empty(), "{warnings:?}");
        if a.congestion {
            assert!(sock.tcp_congestion().unwrap().starts_with(b"bbr"));
        }
    }

    #[tokio::test]
    async fn nodelay_is_set() {
        let s = pair().await;
        let mut warnings = Vec::new();
        let a = tune_with(&s, CONGESTION, |m| warnings.push(m.to_string()));
        assert!(a.nodelay, "{warnings:?}");
        assert!(s.nodelay().unwrap());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn refused_congestion_warns_and_continues() {
        let s = pair().await;
        let mut warnings = Vec::new();
        let a = tune_with(&s, "no-such-algo", |m| warnings.push(m.to_string()));
        assert!(!a.congestion);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("TCP_CONGESTION"));
        assert!(a.notsent_lowat, "the other option is still applied");
        assert!(a.nodelay, "the other option is still applied");
    }

    #[cfg(not(target_os = "linux"))]
    #[tokio::test]
    async fn off_linux_only_nodelay_is_applied_without_warning() {
        let s = pair().await;
        let mut warnings = Vec::new();
        let a = tune_with(&s, CONGESTION, |m| warnings.push(m.to_string()));
        assert!(!a.congestion);
        assert!(!a.notsent_lowat);
        assert!(a.nodelay);
        assert!(warnings.is_empty(), "{warnings:?}");
    }
}
