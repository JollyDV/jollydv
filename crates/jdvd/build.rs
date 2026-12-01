//! Records the commit being built as `JDV_BUILD_COMMIT` for `/source`.
//!
//! 1. `JDV_SHA` from the environment: a build from a `git archive` tarball has no `.git`, so
//!    whoever builds it sets `JDV_SHA`.
//! 2. Else `git rev-parse HEAD`, rerun whenever HEAD, the branch it points at or packed-refs moves.
//! 3. Else "unknown" (with a cargo warning).

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

/// A commit id: 7 to 64 hex digits, so nothing else (a newline, a cargo directive) gets printed.
fn commit_id(s: &str) -> Option<String> {
    let ok = (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit());
    ok.then(|| s.to_ascii_lowercase())
}

fn main() {
    println!("cargo:rerun-if-env-changed=JDV_SHA");
    // Watching only .git/HEAD goes stale: on a branch it holds `ref: refs/heads/x` and does not
    // change when a commit moves the branch, so watch the branch ref and packed-refs too.
    let mut watch = vec!["HEAD".to_string(), "packed-refs".to_string()];
    if let Some(r) = git(&["rev-parse", "--symbolic-full-name", "HEAD"]) {
        watch.push(r);
    }
    for w in watch {
        if let Some(p) = git(&["rev-parse", "--path-format=absolute", "--git-path", &w]) {
            println!("cargo:rerun-if-changed={p}");
        }
    }
    let env_sha = std::env::var("JDV_SHA").ok().filter(|s| !s.is_empty());
    if let Some(s) = &env_sha
        && commit_id(s).is_none()
    {
        println!("cargo:warning=JDV_SHA is not a commit id; ignoring it");
    }
    let commit = env_sha
        .as_deref()
        .and_then(commit_id)
        .or_else(|| git(&["rev-parse", "HEAD"]).as_deref().and_then(commit_id))
        .unwrap_or_else(|| {
            println!("cargo:warning=no commit found (no JDV_SHA, no git); /source says unknown");
            "unknown".to_string()
        });
    println!("cargo:rustc-env=JDV_BUILD_COMMIT={commit}");
}
