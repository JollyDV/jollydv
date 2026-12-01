//! The docs name only flags `jdvd --help` lists.

use std::path::Path;
use std::process::Command;

const DOCS: [&str; 7] = [
    "README.md",
    "CONTRIBUTING.md",
    "CHANGELOG.md",
    "docs/INSTALL.md",
    "docs/USER-GUIDE.md",
    "docs/ARCHITECTURE.md",
    "docs/branding.md",
];

/// The flags of `--help`: the first word of each indented line, when it starts with `--`.
fn help_flags(help: &str) -> Vec<String> {
    help.lines()
        .filter(|l| l.starts_with(char::is_whitespace))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|w| w.starts_with("--"))
        .map(str::to_string)
        .collect()
}

/// Whether a code segment is a jdvd command or sets JDVD_OPTS.
fn is_jdvd_segment(seg: &str) -> bool {
    if seg.contains("JDVD_OPTS") {
        return true;
    }
    let mut words = seg.split_whitespace();
    let mut first = words.next();
    if first == Some("sudo") {
        first = words.next();
    }
    matches!(first, Some("jdvd" | "/usr/lib/jdv/jdvd"))
}

/// The `--` words of a segment, cut to the flag name (quotes and `=value` dropped).
fn flags_of(seg: &str) -> Vec<String> {
    seg.split_whitespace()
        .map(
            |w| match w.split_once("=\"").or_else(|| w.split_once("='")) {
                Some((name, rest)) if name.chars().all(|c| c.is_ascii_uppercase() || c == '_') => {
                    rest
                }
                _ => w,
            },
        )
        .map(|w| w.trim_start_matches(['"', '\'', '(']))
        .filter(|w| w.starts_with("--"))
        .map(|w| {
            let end = w
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
                .unwrap_or(w.len());
            w[..end].to_string()
        })
        .filter(|w| w.len() > 2)
        .collect()
}

/// Every (line number, flag) the document names for jdvd.
fn collect(text: &str, install: bool) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut continued = false;
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continued = false;
            continue;
        }
        if in_fence {
            let collect_it = continued || is_jdvd_segment(line.trim_start_matches("$ "));
            if collect_it {
                out.extend(flags_of(line).into_iter().map(|f| (n, f)));
            }
            continued = collect_it && line.trim_end().ends_with('\\');
        } else {
            for (k, seg) in line.split('`').enumerate() {
                if k % 2 == 1 && (is_jdvd_segment(seg) || (install && seg.starts_with("--"))) {
                    out.extend(flags_of(seg).into_iter().map(|f| (n, f)));
                }
            }
        }
    }
    out
}

fn unknown(text: &str, install: bool, known: &[String]) -> Vec<(usize, String)> {
    collect(text, install)
        .into_iter()
        .filter(|(_, f)| !known.contains(f))
        .collect()
}

#[test]
fn docs_name_only_jdvd_flags() {
    let out = Command::new(env!("CARGO_BIN_EXE_jdvd"))
        .arg("--help")
        .output()
        .expect("run jdvd --help");
    let help = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let known = help_flags(&help);
    assert!(
        known.contains(&"--tls-cert".to_string()),
        "help flags: {known:?}"
    );

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut bad = Vec::new();
    for doc in DOCS {
        let Ok(text) = std::fs::read_to_string(root.join(doc)) else {
            continue;
        };
        for (n, f) in unknown(&text, doc == "docs/INSTALL.md", &known) {
            bad.push(format!("{doc}:{n}: {f}"));
        }
    }
    assert!(
        bad.is_empty(),
        "flags not in jdvd --help:\n{}",
        bad.join("\n")
    );
}

#[test]
fn fixtures() {
    let known = vec![
        "--tls-cert".to_string(),
        "--tls-key".to_string(),
        "--allow-root".to_string(),
    ];
    let ok =
        "```\nJDVD_OPTS=\"--tls-cert a --tls-key b\"\n```\nPass `--allow-root` to allow root.\n";
    assert!(unknown(ok, true, &known).is_empty());
    assert_eq!(collect(ok, true).len(), 3);

    let bad = "```\nsudo jdvd --tls-certificate a\n```\n";
    assert_eq!(
        unknown(bad, false, &known),
        vec![(2, "--tls-certificate".to_string())]
    );

    let skipped =
        "```\njournalctl -u jdvd --since today\n```\nrun `journalctl -u jdvd --since today`\n";
    assert!(collect(skipped, true).is_empty());

    // Inline `--x` counts only in INSTALL.md.
    assert!(collect("use `--allow-root`", false).is_empty());

    let help = "usage: jdvd [flags]\n  --a PATH   x\n  --b        y\n";
    assert_eq!(help_flags(help), vec!["--a", "--b"]);
}
