//! A default (release) jdvd has no WebTransport: `--webtransport on` is refused
//! at the parse, exit 2, and `--webtransport off` is not what stops it.
#![cfg(not(feature = "webtransport"))]

use std::process::Command;

fn jdvd(args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_jdvd"))
        .args(args)
        .output()
        .expect("run jdvd");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.code(), err)
}

#[test]
fn webtransport_on_is_refused() {
    let (code, err) = jdvd(&["--webtransport", "on"]);
    assert_eq!(code, Some(2));
    let said = "jdvd: --webtransport on: this build has no WebTransport";
    assert!(err.lines().any(|l| l == said), "{err}");
}

/// `off` parses: the same command line with an unknown flag after it stops at that flag.
#[test]
fn webtransport_off_is_accepted() {
    let (code, err) = jdvd(&["--webtransport", "off", "--nope"]);
    assert_eq!(code, Some(2));
    assert!(err.contains("unknown flag --nope"), "{err}");
}
