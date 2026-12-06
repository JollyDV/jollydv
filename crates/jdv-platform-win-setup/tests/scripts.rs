//! The scripts, read as text: the Linux suite runs no PowerShell, so each
//! required line, each banned word and each argument list the scripts can build are checked here, the lists
//! through the command parser. The scripts run on the round trip's hosted runner.

use jdv_platform_win_setup::args::{self, Scope};
use jdv_platform_win_setup::cli::{Command, parse};
use jdv_platform_win_setup::plan::{self, MANIFEST_NAME};

const INSTALL: &str = include_str!("../package/install.ps1");
const UNINSTALL: &str = include_str!("../package/uninstall.ps1");

/// What both scripts must hold.
const BOTH: [&str; 5] = [
    "$ExecutionContext.SessionState.LanguageMode -ne 'FullLanguage'",
    "is in $mode mode",
    "[switch] $Yes",
    "if ($null -eq $LASTEXITCODE) {",
    "exit $LASTEXITCODE",
];

/// Words neither script may hold, compared without regard to case: no evaluated text, no compiled code, no policy
/// change, no user-writable temporary path and no download.
const BANNED: &str = "Invoke-Expression|iex |iex(|[scriptblock]::Create|Start-Process|cmd /c|Import-Module|\
    Add-Type|-ExecutionPolicy|$env:TEMP|$env:TMP|Invoke-WebRequest|Invoke-RestMethod|Start-BitsTransfer|WebClient|\
    DownloadFile|http";

#[test]
fn each_required_line_is_there() {
    for (name, text) in [("install", INSTALL), ("uninstall", UNINSTALL)] {
        let first = text.lines().next();
        assert_eq!(first, Some("#Requires -RunAsAdministrator"), "{name}");
        for line in BOTH {
            assert!(text.contains(line), "{name}.ps1 lacks {line}");
        }
        // A program that cannot start is caught, never exit code 0.
        let calls = text.lines().map(str::trim_start);
        for call in calls.filter(|l| l.contains("& $")) {
            let caught = call.starts_with("try { ") && call.contains(" } catch { ");
            assert!(caught, "{name}.ps1: {call}");
        }
    }
    for line in [
        "[ValidateSet('Yes', 'No')] [string] $OpenH264",
        "[ValidateSet('Trust', 'Off')] [string] $VirtualDisplay",
        "[string[]] $RemoteAddress",
        "[string] $JdvdArgs",
        "[switch] $SelfSignedOk",
        "@('install', '--source', $PSScriptRoot)",
        "try { & $setup @setupArgs } catch {",
    ] {
        assert!(INSTALL.contains(line), "install.ps1 lacks {line}");
    }
    for line in [
        "[switch] $Purge",
        "try { $staged = @(& $setup 'stage-uninstall') } catch {",
        "New-Object System.Text.UTF8Encoding $false",
        "if ($changed) { [Console]::OutputEncoding = $encoding }",
        "Set-Location -LiteralPath $env:SystemRoot",
        "@('uninstall', '--manifest', $manifest)",
        "try { & $staged[0] @setupArgs } catch {",
    ] {
        assert!(UNINSTALL.contains(line), "uninstall.ps1 lacks {line}");
    }
    // The manifest the uninstaller names is the installer's own file, next to it in the install directory.
    assert!(UNINSTALL.contains(&format!("Join-Path $PSScriptRoot '{MANIFEST_NAME}'")));
}

#[test]
fn no_banned_word_is_there() {
    for (name, text) in [("install", INSTALL), ("uninstall", UNINSTALL)] {
        let lower = text.to_lowercase();
        for word in BANNED.split('|') {
            let held = lower.contains(&word.to_lowercase());
            assert!(!held, "{name}.ps1 holds {word}");
        }
    }
}

/// Windows PowerShell 5.1 reads a script without a byte-order mark in the system's code page: ASCII alone reads the
/// same in every one. Without a PowerShell parser on Linux, the static check is that brackets and quotes pair up.
#[test]
fn each_script_is_ascii_and_its_brackets_and_quotes_pair_up() {
    for (name, text) in [("install", INSTALL), ("uninstall", UNINSTALL)] {
        assert!(text.is_ascii(), "{name}.ps1 isn't ASCII");
        let mut open = Vec::new();
        for (n, line) in (1..).zip(text.lines()).filter(|(_, l)| !l.starts_with('#')) {
            let code = line.split_once('#').map_or(line, |(code, _)| code);
            for quote in ['\'', '"'] {
                let odd = code.matches(quote).count() % 2 == 1;
                assert!(!odd, "{name}.ps1:{n} has an odd {quote}");
            }
            for c in code.chars() {
                if let Some(i) = "({[".find(c) {
                    open.push(i);
                } else if let Some(i) = ")}]".find(c) {
                    assert_eq!(
                        open.pop(),
                        Some(i),
                        "{name}.ps1:{n}: {c} closes nothing open"
                    );
                }
            }
        }
        assert!(open.is_empty(), "{name}.ps1 leaves {open:?} open");
    }
}

/// The argument list's start, from the `$setupArgs = @(...)` line, and each `if ($Var) { $setupArgs += ... }`
/// line's guard and the tokens it adds. A variable stands for the value `yes`, which every flag accepts but
/// `--virtual-display`, whose variable stands for `trust`.
fn lists(text: &str) -> (Vec<String>, Vec<(String, Vec<String>)>) {
    let tokens = |s: &str| -> Vec<String> {
        let s = s.trim().trim_start_matches("@(").trim_end_matches(')');
        let sample = |t: &str| match t.strip_prefix('$') {
            Some(var) if var.starts_with("VirtualDisplay") => "trust".to_owned(),
            Some(_) => "yes".to_owned(),
            None => t.trim_matches('\'').to_owned(),
        };
        s.split(", ").map(sample).collect()
    };
    let start = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("$setupArgs = "))
        .expect("a start");
    let added = text.lines().filter_map(|l| {
        let (guard, add) = l
            .trim()
            .strip_prefix("if (")?
            .split_once(") { $setupArgs += ")?;
        Some((guard.to_owned(), tokens(add.strip_suffix(" }")?)))
    });
    (tokens(start), added.collect())
}

/// Every list the script can build: its start with each subset of the optional additions.
fn every_list(text: &str) -> Vec<Vec<String>> {
    let (start, added) = lists(text);
    (0..1u32 << added.len())
        .map(|subset| {
            let mut list = start.clone();
            for (i, (_, tokens)) in added.iter().enumerate() {
                if subset & 1 << i != 0 {
                    list.extend(tokens.iter().cloned());
                }
            }
            list
        })
        .collect()
}

#[test]
fn each_argument_list_is_accepted_by_the_parser() {
    for (text, count, command) in [(INSTALL, 64, "install"), (UNINSTALL, 4, "uninstall")] {
        let lists = every_list(text);
        assert_eq!(
            lists.len(),
            count,
            "{command}: every subset of its optional flags"
        );
        for list in lists {
            let parsed = parse(list.iter().cloned());
            let ok = match parsed {
                Ok(Command::Install { .. }) => command == "install",
                Ok(Command::Uninstall { .. }) => command == "uninstall",
                _ => false,
            };
            assert!(ok, "{list:?}: {parsed:?}");
        }
    }
    assert!(matches!(
        parse(["stage-uninstall".to_owned()]),
        Ok(Command::StageUninstall)
    ));
}

#[test]
fn an_empty_jdvd_args_adds_no_jdvd_args() {
    // A value flag is added only under its own parameter's guard, which an empty string fails.
    let (_, added) = lists(INSTALL);
    for (param, flag) in [
        ("$OpenH264", "--openh264"),
        ("$VirtualDisplay", "--virtual-display"),
        ("$remote", "--remote-address"),
        ("$JdvdArgs", "--jdvd-args"),
    ] {
        let guards: Vec<&str> = added
            .iter()
            .filter(|(_, t)| t[0] == flag)
            .map(|(g, _)| g.as_str())
            .collect();
        assert_eq!(guards, [param], "{flag}");
        assert_eq!(
            INSTALL.matches(&format!("'{flag}'")).count(),
            1,
            "{flag} only under its guard"
        );
    }
}

#[test]
fn each_switch_maps_to_its_flag() {
    let switch = |g: &str, f: &str| (g.to_owned(), vec![f.to_owned()]);
    assert_eq!(lists(INSTALL).1.last(), Some(&switch("$Yes", "--yes")));
    let uninstall = [switch("$Purge", "--purge"), switch("$Yes", "--yes")];
    assert_eq!(lists(UNINSTALL).1, uninstall);
}

/// `-RemoteAddress LIST|Any` leads the usage line, which says a fresh install needs it. The value reaches the parser
/// as written, `Any` or a list; `jdv-setup` prints the rule's scope, and the script lets its output through and
/// adds nothing after it.
#[test]
fn remote_address_is_required_in_the_usage_line_and_the_scope_is_printed() {
    let header: Vec<&str> = INSTALL.lines().take_while(|l| l.starts_with('#')).collect();
    let header = header.join(" ").replace(" # ", " ");
    assert!(
        header.contains(r".\install.ps1 -RemoteAddress LIST|Any [-OpenH264 Yes|No]"),
        "{header}"
    );
    assert!(
        header.contains("-RemoteAddress is required for a fresh install"),
        "{header}"
    );
    assert!(INSTALL.contains("$remote = $RemoteAddress -join ','"));
    assert!(INSTALL.contains("if ($remote) { $setupArgs += @('--remote-address', $remote) }"));
    // Two of the IPv4 documentation ranges.
    let net = |a: u8, b: u8, c: u8| [a, b, c, 0].map(|n| n.to_string()).join(".") + "/24";
    let (one, two) = (net(198, 51, 100), net(203, 0, 113));
    let list = format!("{one},{two}");
    for (value, want) in [
        ("Any", Scope::Any),
        (&*list, Scope::List(vec![one.clone(), two.clone()])),
    ] {
        let argv = ["install", "--source", "x", "--remote-address", value].map(str::to_owned);
        let Ok(Command::Install {
            remote_address: Some(given),
            ..
        }) = parse(argv)
        else {
            panic!("{value}")
        };
        assert_eq!(given, value);
        let scope = args::parse_scope(&given).expect(value);
        assert_eq!(scope, want);
        assert_eq!(
            plan::scope_line(&scope),
            format!("firewall: TCP 8443 from {value}")
        );
    }
    // After `jdv-setup`, whose output isn't captured, the script only passes its exit code on.
    let after: Vec<&str> = INSTALL
        .lines()
        .skip_while(|l| !l.starts_with("try { & $setup @setupArgs }"))
        .skip(1)
        .collect();
    assert_eq!(after.len(), 2, "{after:?}");
    assert!(
        after[0].starts_with("if ($null -eq $LASTEXITCODE)") && after[1] == "exit $LASTEXITCODE",
        "{after:?}"
    );
}

/// `-SelfSignedOk` is listed in the header and reaches `jdv-setup` as `--self-signed-ok`; a list without it is
/// what the script built before the switch.
#[test]
fn self_signed_ok_is_listed_and_passed() {
    let header: Vec<&str> = INSTALL.lines().take_while(|l| l.starts_with('#')).collect();
    assert!(header.join(" ").contains("[-SelfSignedOk]"), "{header:?}");
    let (_, added) = lists(INSTALL);
    let ours: Vec<_> = added
        .iter()
        .filter(|(guard, _)| guard == "$SelfSignedOk")
        .collect();
    assert_eq!(
        ours,
        [&(
            "$SelfSignedOk".to_owned(),
            vec!["--self-signed-ok".to_owned()]
        )]
    );
    assert_eq!(
        INSTALL.matches("--self-signed-ok").count(),
        1,
        "only under its guard"
    );
    let lists = every_list(INSTALL);
    for list in &lists {
        let given = list.iter().any(|t| t == "--self-signed-ok");
        let parsed = parse(list.iter().cloned());
        assert!(
            matches!(parsed, Ok(Command::Install { self_signed_ok, .. }) if self_signed_ok == given),
            "{list:?}"
        );
    }
    let before: Vec<_> = lists
        .iter()
        .filter(|l| !l.iter().any(|t| t == "--self-signed-ok"))
        .collect();
    assert_eq!(before.len(), 32, "every list the script built before");
}

/// `-VirtualDisplay Trust|Off` is listed in the header, and reaches `jdv-setup` as
/// `--virtual-display trust|off`. `ValidateSet` takes any case and keeps what was typed, so the script lowers it.
#[test]
fn virtual_display_is_listed_and_passed_in_lower_case() {
    let header: Vec<&str> = INSTALL.lines().take_while(|l| l.starts_with('#')).collect();
    assert!(header.join(" ").contains("[-VirtualDisplay Trust|Off]"));
    let add = "if ($VirtualDisplay) { $setupArgs += @('--virtual-display', $VirtualDisplay.ToLowerInvariant()) }";
    assert!(INSTALL.contains(add), "install.ps1 lacks {add}");

    // The parameter's values, read from the script: lowered, each is one of the parser's two; as typed, neither.
    let values = INSTALL
        .lines()
        .find_map(|l| {
            let set = l.trim().strip_prefix("[ValidateSet(")?;
            set.strip_suffix(")] [string] $VirtualDisplay,")
        })
        .expect("the parameter");
    let values: Vec<&str> = values.split(", ").map(|v| v.trim_matches('\'')).collect();
    assert_eq!(values, ["Trust", "Off"]);
    let choice = |value: &str| {
        let list = ["install", "--source", "x", "--virtual-display", value];
        match parse(list.map(str::to_owned)) {
            Ok(Command::Install {
                virtual_display, ..
            }) => virtual_display,
            _ => None,
        }
    };
    assert_eq!(choice(&values[0].to_lowercase()), Some(true));
    assert_eq!(choice(&values[1].to_lowercase()), Some(false));
    assert_eq!(
        values.iter().map(|v| choice(v)).collect::<Vec<_>>(),
        [None, None]
    );
}

/// `uninstall.ps1` takes no choice: its parameters are the two switches, and it never names the virtual display.
#[test]
fn the_uninstaller_has_no_virtual_display_parameter() {
    let params = UNINSTALL
        .split_once("param(\n")
        .and_then(|(_, rest)| rest.split_once("\n)"))
        .map(|(params, _)| params.lines().map(str::trim).collect::<Vec<_>>());
    assert_eq!(params, Some(vec!["[switch] $Purge,", "[switch] $Yes"]));
    let lower = UNINSTALL.to_lowercase();
    for word in ["virtualdisplay", "virtual-display"] {
        assert!(!lower.contains(word), "uninstall.ps1 holds {word}");
    }
}
