//! The probe's line grammar and its summary and exit codes.

use Verdict::{Fail, Pass};
use std::fmt;

/// A check's verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
}

/// One `PROBE <name> PASS|FAIL <detail>` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub name: String,
    pub verdict: Verdict,
    pub detail: String,
}

impl Line {
    /// A line, or `None` if `name` is outside `[a-z0-9.-]{1,40}`; the detail is `sanitise`d.
    pub fn new(name: &str, verdict: Verdict, detail: &str) -> Option<Line> {
        let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-';
        let valid = (1..=40).contains(&name.len()) && name.bytes().all(ok);
        valid.then(|| Line {
            name: name.to_owned(),
            verdict,
            detail: sanitise(detail),
        })
    }

    /// The inverse of `Display`: `None` for anything that isn't a line `new` could have made.
    pub fn parse(text: &str) -> Option<Line> {
        let (name, rest) = text.strip_prefix("PROBE ")?.split_once(' ')?;
        let (verdict, detail) = match rest.split_once(' ')? {
            ("PASS", detail) => (Verdict::Pass, detail),
            ("FAIL", detail) => (Verdict::Fail, detail),
            _ => return None,
        };
        Line::new(name, verdict, detail).filter(|line| line.detail == detail)
    }
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let verdict = if self.verdict == Pass { "PASS" } else { "FAIL" };
        write!(f, "PROBE {} {verdict} {}", self.name, self.detail)
    }
}

/// `detail` as printable ASCII: each control character a space, each other non-ASCII character
/// `?`, and over 160 characters cut to 160 ending `...`.
pub fn sanitise(detail: &str) -> String {
    let printable = |c: char| match c {
        c if c.is_control() => ' ',
        c if !c.is_ascii() => '?',
        c => c,
    };
    let mut out: String = detail.chars().map(printable).collect();
    // Every character is ASCII now, so bytes and characters agree.
    if out.len() > 160 {
        out.truncate(157);
        out.push_str("...");
    }
    out
}

/// The count of the lines before the summary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub passed: usize,
    pub failed: usize,
}

impl Summary {
    /// Counts `line`.
    pub fn add(&mut self, line: &Line) {
        match line.verdict {
            Verdict::Pass => self.passed += 1,
            Verdict::Fail => self.failed += 1,
        }
    }

    /// `PROBE summary PASS|FAIL passed=<n> failed=<n>`.
    pub fn line(&self) -> Line {
        let verdict = if self.failed == 0 { Pass } else { Fail };
        let detail = format!("passed={} failed={}", self.passed, self.failed);
        Line::new("summary", verdict, &detail).expect("a valid name")
    }

    /// 0 when every line passed, 1 otherwise.
    pub fn exit_code(&self) -> u8 {
        if self.failed == 0 { 0 } else { 1 }
    }
}
