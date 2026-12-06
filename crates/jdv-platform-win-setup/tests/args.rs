//! The service's command line, `-JdvdArgs` and `-RemoteAddress`.

use jdv_platform_win_setup::args::{self, ArgsError, Scope};
use jdv_platform_win_setup::names;

const INSTALL: &str = r"C:\Program Files\JollyDV";
const DATA: &str = r"C:\Program Data\JollyDV";

fn toks(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn paths_with_spaces_are_quoted_once_and_tokens_kept_in_order() {
    let op = args::parse_jdvd_args(
        "--tls-cert C:\\certs\\a.pem  --tls-key C:\\certs\\a.key --max-fps 30",
    )
    .unwrap();
    assert_eq!(
        op,
        toks(&[
            "--tls-cert",
            r"C:\certs\a.pem",
            "--tls-key",
            r"C:\certs\a.key",
            "--max-fps",
            "30"
        ])
    );
    let line = args::command_line(INSTALL, DATA, &op);
    assert_eq!(
        line,
        concat!(
            r#""C:\Program Files\JollyDV\jdvd.exe""#,
            r#" --web-dir "C:\Program Files\JollyDV\web""#,
            r#" --agent-path "C:\Program Files\JollyDV\jdv-agent.exe""#,
            r#" --openh264-path "C:\Program Files\JollyDV\openh264.dll""#,
            r#" --listen "0.0.0.0:8443""#,
            r#" --data-dir "C:\Program Data\JollyDV""#,
            r" --tls-cert C:\certs\a.pem --tls-key C:\certs\a.key --max-fps 30",
        )
    );
    assert_eq!(
        line.matches('"').count(),
        12,
        "each of our five paths and the listen address quoted once"
    );
}

#[test]
fn the_data_argument_and_no_mode() {
    assert_eq!(names::DATA_DIR_ARG, Some("--data-dir"));
    let line = args::command_line(INSTALL, DATA, &[]);
    assert!(
        line.ends_with(r#" --data-dir "C:\Program Data\JollyDV""#),
        "{line}"
    );
    assert!(!line.contains("--foreground"), "{line}");
    // The installer sets it, so -JdvdArgs may not.
    for s in [r"--data-dir C:\x", r"--data-dir=C:\x"] {
        assert!(args::parse_jdvd_args(s).is_err(), "{s}");
    }
}

/// The installer's own `--listen` is every IPv4 address on the port, quoted as its paths are; the operator's
/// `--listen` replaces it.
#[test]
fn the_installer_writes_listen_unless_the_operator_does() {
    let ours = r#" --listen "0.0.0.0:8443" --data-dir "#;
    for op in [toks(&[]), toks(&["--max-fps", "30"])] {
        let line = args::command_line(INSTALL, DATA, &op);
        assert!(line.contains(ours), "{line}");
    }
    let op = toks(&["--listen", "[::]:8443", "--tls-cert", "c", "--tls-key", "k"]);
    let line = args::command_line(INSTALL, DATA, &op);
    assert_eq!(line.matches("--listen").count(), 1, "{line}");
    let tail = r#"JollyDV" --listen [::]:8443 --tls-cert c --tls-key k"#;
    assert!(line.ends_with(tail), "{line}");
}

/// The tokens need `--tls-cert` or `--self-signed-ok`; `-SelfSignedOk` adds the second, once, and last.
#[test]
fn the_tokens_need_a_certificate_or_the_acceptance() {
    let split = |s: &str| args::parse_jdvd_args(s).unwrap();
    for none in ["", "--max-fps 30", "--tls-key k", "--listen 0.0.0.0:8443"] {
        let refusal = args::certified(split(none), false).expect_err(none);
        assert_eq!(refusal, ArgsError::NoCertificate);
        let text = refusal.to_string();
        assert!(
            text.contains("--tls-cert") && text.contains("-SelfSignedOk"),
            "{text}"
        );
        // True with the operator's own `--listen` too, and it says why an earlier acceptance may be gone.
        let start = "the service's command line holds no certificate: ";
        let end = "; new -JdvdArgs replace an earlier -SelfSignedOk";
        assert!(text.starts_with(start) && text.ends_with(end), "{text}");
    }
    for kept in ["--tls-cert c --tls-key k", "--self-signed-ok --max-fps 30"] {
        assert_eq!(args::certified(split(kept), false), Ok(split(kept)));
    }
    assert_eq!(args::SELF_SIGNED_OK, "--self-signed-ok");
    for (given, want) in [
        ("", "--self-signed-ok"),
        ("--max-fps 30", "--max-fps 30 --self-signed-ok"),
        (
            "--self-signed-ok --max-fps 30",
            "--self-signed-ok --max-fps 30",
        ),
        (
            "--tls-cert c --tls-key k",
            "--tls-cert c --tls-key k --self-signed-ok",
        ),
    ] {
        assert_eq!(
            args::certified(split(given), true),
            Ok(split(want)),
            "{given}"
        );
    }
}

#[test]
fn empty_jdvd_args_adds_nothing() {
    for s in ["", " ", "   "] {
        let op = args::parse_jdvd_args(s).unwrap();
        assert!(op.is_empty(), "{s:?}");
        assert_eq!(
            args::command_line(INSTALL, DATA, &op),
            args::command_line(INSTALL, DATA, &[])
        );
    }
    assert!(
        args::command_line(INSTALL, DATA, &[]).ends_with(r#"--data-dir "C:\Program Data\JollyDV""#)
    );
}

#[test]
fn forbidden_arguments_are_refused_naming_the_token() {
    assert_eq!(names::FORBIDDEN_JDVD_ARGS[0], "--foreground");
    for bad in names::FORBIDDEN_JDVD_ARGS {
        for s in [
            (*bad).to_owned(),
            format!("--max-fps 30 {bad} x"),
            format!("{bad}=x"),
        ] {
            let err = args::parse_jdvd_args(&s).unwrap_err();
            let ArgsError::Token { token, .. } = &err else {
                panic!("{s:?}: {err:?}");
            };
            assert!(token.starts_with(bad), "{s:?}: {token:?}");
            assert!(err.to_string().contains(bad), "{err}");
        }
    }
}

#[test]
fn quotes_and_control_characters_are_refused_naming_the_token() {
    for (s, tok) in [
        (r#"--tls-cert "C:\a b.pem""#, r#""C:\a"#),
        ("--tls-cert 'a'", "'a'"),
        ("--max-fps\t30", "--max-fps\t30"),
        ("--max-fps 30\n", "30\n"),
    ] {
        let err = args::parse_jdvd_args(s).unwrap_err();
        assert!(
            matches!(&err, ArgsError::Token { token, .. } if token == tok),
            "{s:?}: {err:?}"
        );
    }
}

#[test]
fn any_in_any_case_is_any() {
    for s in ["Any", "any", "ANY", "aNy"] {
        assert_eq!(args::parse_scope(s).unwrap(), Scope::Any, "{s}");
    }
}

/// The refusal of a scope that isn't given names the switch and says what `Any` allows.
#[test]
fn a_missing_scope_names_the_switch_and_any() {
    let text = ArgsError::NoScope.to_string();
    assert!(text.starts_with("no -RemoteAddress: "), "{text}");
    assert!(
        text.contains("Any") && text.contains("every address"),
        "{text}"
    );
}

#[test]
fn a_mixed_ipv4_and_ipv6_list_is_accepted() {
    let s = "192.0.2.1,198.51.100.0/24,3fff::1,3fff::/32,192.0.2.10-192.0.2.20,3fff::1-3fff::ff";
    let Scope::List(items) = args::parse_scope(s).unwrap() else {
        panic!("not a list");
    };
    assert_eq!(items, s.split(',').map(str::to_owned).collect::<Vec<_>>());
    assert_eq!(
        args::parse_scope("127.0.0.1, 3fff::1").unwrap(),
        Scope::List(toks(&["127.0.0.1", "3fff::1"]))
    );
}

#[test]
fn each_bad_scope_is_refused_naming_it() {
    for (s, item) in [
        ("", ""),
        ("127.0.0.1,", ""),
        ("192.0.2.256", "192.0.2.256"),
        ("example.org", "example.org"),
        ("LocalSubnet", "LocalSubnet"),
        ("Any,127.0.0.1", "Any"),
        ("192.0.2.0/33", "192.0.2.0/33"),
        ("3fff::/129", "3fff::/129"),
        ("192.0.2.0/", "192.0.2.0/"),
        ("192.0.2.0/255.255.255.0", "192.0.2.0/255.255.255.0"),
        ("127.0.0.1-3fff::1", "127.0.0.1-3fff::1"),
        ("192.0.2.20-192.0.2.10", "192.0.2.20-192.0.2.10"),
        ("127.0.0.1-", "127.0.0.1-"),
        ("fe80::1%3", "fe80::1%3"),
        ("127.0.0.1;192.0.2.2", "127.0.0.1;192.0.2.2"),
    ] {
        let err = args::parse_scope(s).unwrap_err();
        assert!(
            matches!(&err, ArgsError::Scope { item: i, .. } if i == item),
            "{s:?}: {err:?}"
        );
        assert!(err.to_string().contains(&format!("{item:?}")), "{err}");
    }
}

/// What's recorded and set is already the form the firewall reads back, so `check` compares like with like (#1530).
#[test]
fn a_scope_is_parsed_into_one_written_form() {
    let s = "192.0.2.7/32, 3FFF:0:0::1, 3fff::/128, 203.0.113.0/24, 3FFF::1-3fff::00ff";
    assert_eq!(
        args::parse_scope(s).unwrap(),
        Scope::List(toks(&[
            "192.0.2.7",
            "3fff::1",
            "3fff::",
            "203.0.113.0/24",
            "3fff::1-3fff::ff"
        ]))
    );
}

#[test]
fn the_apis_masks_are_written_as_prefix_lengths() {
    for (reported, want) in [
        ("192.0.2.7/255.255.255.255", "192.0.2.7"),
        ("198.51.100.0/255.255.255.0", "198.51.100.0/24"),
        ("192.0.2.0/0.0.0.0", "0.0.0.0/0"),
        ("3FFF::1/128", "3fff::1"),
        ("203.0.113.0/255.0.255.0", "203.0.113.0/255.0.255.0"),
        ("LocalSubnet", "LocalSubnet"),
        ("198.51.100.7/24", "198.51.100.0/24"),
        ("3fff::1/32", "3fff::/32"),
        ("192.0.2.7-192.0.2.7", "192.0.2.7"),
    ] {
        assert_eq!(args::canonical(reported), want, "{reported}");
    }
}

#[test]
fn the_apis_masks_read_back_as_args_writes_them() {
    let reported = "192.0.2.7/255.255.255.255,198.51.100.0/255.255.255.0,192.0.2.0/0.0.0.0,3fff::1/128,\
                    3fff::/32,192.0.2.1-192.0.2.9,LocalSubnet,203.0.113.0/255.0.255.0";
    let want = Scope::List(toks(&[
        "192.0.2.7",
        "198.51.100.0/24",
        "0.0.0.0/0",
        "3fff::1",
        "3fff::/32",
        "192.0.2.1-192.0.2.9",
        "LocalSubnet",
        "203.0.113.0/255.0.255.0",
    ]));
    assert_eq!(args::scope_from(reported), want);
}

#[test]
fn any_is_a_star_or_both_default_routes() {
    assert_eq!(args::scope_from("*"), Scope::Any);
    for s in ["0.0.0.0/0,::/0", "::/0, 198.51.100.0/24, 0.0.0.0/0"] {
        assert_eq!(args::scope_from(s), Scope::Any, "{s}");
        // What the firewall reports as every address isn't a way to ask for it: the word `Any` is the only one.
        let err = args::parse_scope(s).unwrap_err();
        assert!(
            matches!(&err, ArgsError::Scope { item, .. } if item == s),
            "{err:?}"
        );
        assert!(
            err.to_string()
                .ends_with("allows every address: write Any for that"),
            "{err}"
        );
    }
    assert_eq!(
        args::scope_from("0.0.0.0/0"),
        Scope::List(toks(&["0.0.0.0/0"]))
    );
    assert_eq!(
        args::parse_scope("0.0.0.0/0").unwrap(),
        Scope::List(toks(&["0.0.0.0/0"]))
    );
}

#[test]
fn scopes_are_the_same_in_any_order() {
    let a = Scope::List(toks(&["127.0.0.1", "3fff::/32"]));
    assert!(a.same(&Scope::List(toks(&["3fff::/32", "127.0.0.1"]))));
    assert!(!a.same(&Scope::List(toks(&["127.0.0.1"]))));
    assert!(!a.same(&Scope::Any) && Scope::Any.same(&Scope::Any));
}
