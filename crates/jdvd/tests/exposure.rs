//! jdvd doesn't serve beyond loopback on its built-in certificate: the start is refused, exit 2, with both
//! ways out named, before anything is bound or a certificate made.

use std::process::Command;

const REFUSED: &str = "jdvd: --listen 0.0.0.0:8443: serving beyond loopback needs a certificate: give \
    --tls-cert with --tls-key, or accept the built-in self-signed certificate with --self-signed-ok";

/// jdvd's exit code and standard error. A worker that isn't there stops every start that gets past the flags.
fn jdvd(args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_jdvd"))
        .args(["--session-worker-path", "/nonexistent/worker"])
        .args(args)
        .output()
        .expect("run jdvd");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.code(), err)
}

#[test]
fn a_wildcard_address_on_the_built_in_certificate_is_refused() {
    let (code, err) = jdvd(&["--listen", "0.0.0.0:8443"]);
    assert_eq!(code, Some(2));
    assert!(err.lines().any(|l| l == REFUSED), "{err}");
}

/// With the operator's word, or a certificate, the start gets past this rule (and stops at the worker).
#[cfg(unix)]
#[test]
fn the_flag_or_a_certificate_passes_the_rule() {
    let cert = [
        "--tls-cert",
        "/nonexistent/c",
        "--tls-key",
        "/nonexistent/k",
    ];
    for more in [&["--self-signed-ok"][..], &cert[..]] {
        let (code, err) = jdvd(&[&["--listen", "0.0.0.0:8443"], more].concat());
        assert_eq!(code, Some(2), "{more:?}");
        assert!(!err.contains("beyond loopback"), "{more:?}: {err}");
        assert!(err.contains("--session-worker-path"), "{more:?}: {err}");
    }
}

/// Loopback alone needs neither.
#[cfg(unix)]
#[test]
fn loopback_is_not_refused() {
    let (_, err) = jdvd(&["--listen", "127.0.0.1:8443"]);
    assert!(!err.contains("beyond loopback"), "{err}");
    assert!(err.contains("--session-worker-path"), "{err}");
}
