//! The service's command line, `-JdvdArgs`, `-SelfSignedOk` and `-RemoteAddress`.
//!
//! Paths are Windows paths handled as text. `-JdvdArgs` is split on spaces, as `JDVD_OPTS` is on Linux, so a value
//! can't hold one, and it may not hold a quote: the operator's tokens then go into the command line as they are.
//! The service serves every IPv4 address (the firewall rule's scope is what limits a Windows host), which `jdvd`
//! does only on an operator's certificate or with [`SELF_SIGNED_OK`]: [`certified`] wants one of the two.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr};

use crate::names;

/// Why `-JdvdArgs` or `-RemoteAddress` was refused, or the command line they make, before any change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgsError {
    /// A `-JdvdArgs` token is refused.
    Token { token: String, reason: &'static str },
    /// A `-RemoteAddress` item is refused.
    Scope { item: String, reason: &'static str },
    /// The command line would hold neither a certificate nor [`SELF_SIGNED_OK`].
    NoCertificate,
    /// No `-RemoteAddress` is given and none is recorded.
    NoScope,
}

impl fmt::Display for ArgsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Token { token, reason } => write!(f, "-JdvdArgs token {token:?}: {reason}"),
            Self::Scope { item, reason } => write!(f, "-RemoteAddress item {item:?}: {reason}"),
            Self::NoScope => f.write_str(
                "no -RemoteAddress: give the addresses the firewall rule admits, as a comma-separated list of \
                 addresses and ranges, or the word Any, which allows every address",
            ),
            Self::NoCertificate => f.write_str(
                "the service's command line holds no certificate: give --tls-cert and --tls-key in -JdvdArgs, or \
                 -SelfSignedOk to serve on the built-in self-signed one; new -JdvdArgs replace an earlier -SelfSignedOk",
            ),
        }
    }
}

impl std::error::Error for ArgsError {}

/// The firewall rule's remote addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// Every remote address.
    Any,
    /// Addresses, CIDR ranges and `a-b` ranges, each in [`canonical`] form.
    List(Vec<String>),
}

impl Scope {
    /// Whether the two hold the same items in any order, since the firewall may re-order them (#1530).
    pub fn same(&self, other: &Self) -> bool {
        let sorted = |items: &[String]| {
            let mut items = items.to_vec();
            items.sort();
            items.dedup();
            items
        };
        match (self, other) {
            (Self::Any, Self::Any) => true,
            (Self::List(a), Self::List(b)) => sorted(a) == sorted(b),
            _ => false,
        }
    }
}

/// `jdvd.exe`'s command line: our quoted paths, `--listen` for every IPv4 address on the port unless the operator's
/// tokens hold a `--listen`, `--data-dir` and the data directory, then the operator's tokens, and no mode argument
/// (a service by default). `operator` is [`certified`]'s output.
pub fn command_line(install_dir: &str, data_dir: &str, operator: &[String]) -> String {
    build(install_dir, data_dir, names::DATA_DIR_ARG, operator)
}

fn build(install_dir: &str, data_dir: &str, data_arg: Option<&str>, operator: &[String]) -> String {
    let dir = install_dir.trim_end_matches(['\\', '/']);
    let mut line = quote(&format!(r"{dir}\jdvd.exe"));
    for (flag, file) in [
        ("--web-dir", "web"),
        ("--agent-path", "jdv-agent.exe"),
        ("--openh264-path", "openh264.dll"),
    ] {
        line.push_str(&format!(" {flag} {}", quote(&format!(r"{dir}\{file}"))));
    }
    // Every IPv4 address, unless the operator names where to listen. Quoted as our paths are: what follows the
    // last quote is the operator's, which is how the plan records `-JdvdArgs`.
    if !operator.iter().any(|t| t == LISTEN) {
        let all = format!("{}:{}", Ipv4Addr::UNSPECIFIED, names::PORT);
        line.push_str(&format!(" {LISTEN} {}", quote(&all)));
    }
    if let Some(arg) = data_arg {
        line.push_str(&format!(" {arg} {}", quote(data_dir)));
    }
    for token in operator {
        line.push(' ');
        line.push_str(token);
    }
    line
}

/// `s` in double quotes, its trailing backslashes doubled so the closing quote stays one (`CommandLineToArgvW`).
fn quote(s: &str) -> String {
    let trailing = s.len() - s.trim_end_matches('\\').len();
    format!("\"{s}{}\"", "\\".repeat(trailing))
}

/// `jdvd`'s flag that accepts its built-in self-signed certificate beyond loopback: `-SelfSignedOk` adds it.
pub const SELF_SIGNED_OK: &str = "--self-signed-ok";

/// `jdvd`'s flag for an address to serve on.
const LISTEN: &str = "--listen";

/// The operator's tokens as the service gets them and the manifest records them: with [`SELF_SIGNED_OK`] added,
/// last, when `-SelfSignedOk` is given (`accepted`) and they don't hold it. Tokens that would hold neither it nor
/// `--tls-cert` are refused: `jdvd` wouldn't start.
pub fn certified(mut tokens: Vec<String>, accepted: bool) -> Result<Vec<String>, ArgsError> {
    let holds = |tokens: &[String], flag: &str| tokens.iter().any(|t| t == flag);
    if accepted && !holds(&tokens, SELF_SIGNED_OK) {
        tokens.push(SELF_SIGNED_OK.to_owned());
    }
    if holds(&tokens, "--tls-cert") || holds(&tokens, SELF_SIGNED_OK) {
        Ok(tokens)
    } else {
        Err(ArgsError::NoCertificate)
    }
}

/// `-JdvdArgs` split on spaces; refuses a quote, a control character and an argument the installer sets itself or
/// the mode (`--foreground`), naming the token.
pub fn parse_jdvd_args(s: &str) -> Result<Vec<String>, ArgsError> {
    let forbidden: Vec<&str> = names::FORBIDDEN_JDVD_ARGS
        .iter()
        .copied()
        .chain(names::DATA_DIR_ARG)
        .collect();
    let mut out = Vec::new();
    for token in s.split(' ').filter(|t| !t.is_empty()) {
        let err = |reason| ArgsError::Token {
            token: token.to_owned(),
            reason,
        };
        if token.contains(['"', '\'']) {
            return Err(err("a quote (a value can't hold a space)"));
        }
        if token.contains(char::is_control) {
            return Err(err("a control character"));
        }
        let flag = token.split_once('=').map_or(token, |(f, _)| f);
        if forbidden.contains(&flag) {
            return Err(err("an argument the installer sets itself, or the mode"));
        }
        out.push(token.to_owned());
    }
    Ok(out)
}

/// `-RemoteAddress`: `Any` in any case, or a comma list of IPv4 or IPv6 addresses, CIDR ranges and `a-b` ranges
/// (the rule's scope), refusing anything else and naming it. Each item is returned in [`canonical`] form, so what is
/// recorded and set is what the firewall reads back. The word is the only way to every address: a list that the
/// firewall would read back as `Any` (both default routes) is refused, naming the word.
pub fn parse_scope(s: &str) -> Result<Scope, ArgsError> {
    if s.trim().eq_ignore_ascii_case("any") {
        return Ok(Scope::Any);
    }
    let items = s
        .split(',')
        .map(|item| {
            let item = item.trim_matches(' ');
            scope_item(item)
                .map(|()| canonical(item))
                .map_err(|reason| ArgsError::Scope {
                    item: item.to_owned(),
                    reason,
                })
        })
        .collect::<Result<_, _>>()?;
    match list_scope(items) {
        Scope::Any => Err(ArgsError::Scope {
            item: s.to_owned(),
            reason: "allows every address: write Any for that",
        }),
        list => Ok(list),
    }
}

/// One remote-address item written one way, as `parse_scope` records it and the firewall's reading is compared: each
/// address as Rust prints it (IPv6 compressed, in lower case), a range's two ends alike; a dotted IPv4 mask, as the
/// API reports one, as its prefix length; a prefix covering one address dropped. Anything else is kept as it is.
pub fn canonical(item: &str) -> String {
    let ip = |a: &str| a.parse::<IpAddr>().ok();
    if let Some((a, b)) = item.split_once('-') {
        return match (ip(a), ip(b)) {
            (Some(a), Some(b)) if a == b => a.to_string(),
            (Some(a), Some(b)) => format!("{a}-{b}"),
            _ => item.to_owned(),
        };
    }
    let Some((a, mask)) = item.split_once('/') else {
        return ip(item).map_or_else(|| item.to_owned(), |a| a.to_string());
    };
    let Some(addr) = ip(a) else {
        return item.to_owned();
    };
    let max = if addr.is_ipv4() { 32 } else { 128 };
    let len = match (mask.parse::<Ipv4Addr>(), mask.parse::<u32>()) {
        (Ok(m), _) if addr.is_ipv4() => {
            let bits = u32::from(m);
            if bits.leading_ones() + bits.trailing_zeros() != 32 {
                return item.to_owned();
            }
            bits.leading_ones()
        }
        (_, Ok(n)) => n,
        _ => return item.to_owned(),
    };
    if len > max {
        return item.to_owned();
    }
    if len == max {
        return addr.to_string();
    }
    let masked = match addr {
        IpAddr::V4(a) => IpAddr::V4((u32::from(a) & !(u32::MAX >> len)).into()),
        IpAddr::V6(a) => IpAddr::V6((u128::from(a) & !(u128::MAX >> len)).into()),
    };
    format!("{masked}/{len}")
}

/// The remote addresses as the firewall reports them, in the written form: `*` is `Any`, each item is
/// [`canonical`], and a list holding both default routes (`0.0.0.0/0` and `::/0`) is `Any` too. It reads the
/// firewall only: an operator's list goes through [`parse_scope`], which refuses one that holds both routes.
pub fn scope_from(text: &str) -> Scope {
    if text.trim() == "*" {
        return Scope::Any;
    }
    list_scope(text.split(',').map(|item| canonical(item.trim())).collect())
}

fn list_scope(items: Vec<String>) -> Scope {
    let has = |s: &str| items.iter().any(|i| i == s);
    if has("0.0.0.0/0") && has("::/0") {
        Scope::Any
    } else {
        Scope::List(items)
    }
}

fn scope_item(item: &str) -> Result<(), &'static str> {
    let addr = |a: &str| {
        a.parse::<IpAddr>()
            .map_err(|_| "not an IPv4 or IPv6 address")
    };
    if item.is_empty() {
        return Err("empty");
    }
    if let Some((a, b)) = item.split_once('-') {
        let (a, b) = (addr(a)?, addr(b)?);
        if a.is_ipv4() != b.is_ipv4() {
            return Err("a range across address families");
        }
        if a > b {
            return Err("a range whose start is after its end");
        }
        return Ok(());
    }
    if let Some((a, len)) = item.split_once('/') {
        let max = if addr(a)?.is_ipv4() { 32 } else { 128 };
        return match len.parse::<u8>() {
            Ok(n) if n <= max && !len.starts_with('+') => Ok(()),
            _ => Err("a prefix length that isn't 0 to 32 (IPv4) or 0 to 128 (IPv6)"),
        };
    }
    addr(item).map(|_| ())
}

#[cfg(test)]
mod tests {
    #[test]
    fn data_dir_arg_comes_after_our_paths_and_before_the_operators() {
        let op = vec!["--max-fps".to_owned(), "30".to_owned()];
        let line = super::build(r"C:\P F\jdv\", r"C:\P D\jdv", Some("--data-dir"), &op);
        assert!(
            line.ends_with(
                r#"openh264.dll" --listen "0.0.0.0:8443" --data-dir "C:\P D\jdv" --max-fps 30"#
            ),
            "{line}"
        );
        assert!(line.starts_with(r#""C:\P F\jdv\jdvd.exe""#), "{line}");
        assert_eq!(super::quote(r"C:\"), r#""C:\\""#);
    }
}
