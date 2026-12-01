//! The firewall rule and the firewall's state.
//!
//! Through the Windows Firewall COM interfaces `INetFwPolicy2`, its `Rules` collection and `INetFwRule`. Each function
//! initialises COM on the calling thread and releases it before it returns ([`Com`]), the policy and every rule
//! object dropping first. Each failure is a named [`SystemError`] carrying the call and its HRESULT: the codes
//! `spec/win32-contract.md` lists for the installer are named, any other is given by number.

use windows::Win32::Foundation::VARIANT_TRUE;
use windows::Win32::NetworkManagement::WindowsFirewall::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::core::BSTR;

use crate::args::{Scope, scope_from};
use crate::names::{RULE_GROUP, RULE_NAME};
use crate::system::{
    FirewallState, ModifyState, RuleSettings, RuleState, SysResult, SystemError, remove_all,
};

/// `HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)`: `INetFwRules::Item`'s "no such rule".
const NOT_FOUND: u32 = 0x8007_0002;
/// `RPC_E_CHANGED_MODE`: COM is already initialised on this thread in the other model.
const CHANGED_MODE: u32 = 0x8001_0106;

/// COM on the calling thread, released on drop when this value initialised it.
struct Com {
    release: bool,
}

impl Com {
    fn init() -> SysResult<Self> {
        // SAFETY: no reserved pointer; the matching CoUninitialize runs on drop, on this thread, only after S_OK or
        // S_FALSE.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.0.cast_unsigned() == CHANGED_MODE {
            // Usable as it is, and not ours to release.
            return Ok(Self { release: false });
        }
        hr.ok().map_err(named("CoInitializeEx"))?;
        Ok(Self { release: true })
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.release {
            // SAFETY: balances this thread's successful CoInitializeEx in `init`; every interface was dropped first.
            unsafe { CoUninitialize() };
        }
    }
}

/// The call named with the contract's reading of its HRESULT; a call on the rule by name names the rule itself.
fn failed(call: &str, error: &windows::core::Error) -> (u32, SystemError) {
    let code = error.code().0.cast_unsigned();
    let what = match code {
        0x8007_0005 => "access denied: run elevated",
        NOT_FOUND => "not found",
        0x8007_0057 => "invalid parameter",
        0x8007_00B7 => "already exists",
        _ => "error",
    };
    (code, SystemError(format!("{call}: {what} (0x{code:08X})")))
}

fn named(call: &str) -> impl Fn(windows::core::Error) -> SystemError + '_ {
    move |e| failed(call, &e).1
}

/// Runs `f` with the local policy, COM initialised around it and released after the policy is dropped.
fn with_policy<T>(f: impl FnOnce(&INetFwPolicy2) -> SysResult<T>) -> SysResult<T> {
    let _com = Com::init()?;
    // SAFETY: COM is initialised on this thread and stays so until `_com` drops, after the policy (declared later).
    let policy: INetFwPolicy2 =
        unsafe { CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER) }
            .map_err(named("CoCreateInstance(NetFwPolicy2)"))?;
    f(&policy)
}

/// The rule `jollydv-tcp-8443-in` from the policy's collection, or the failure with its code.
fn item(policy: &INetFwPolicy2) -> Result<INetFwRule, (u32, SystemError)> {
    // SAFETY: the policy is a live interface on a COM-initialised thread; the name is a BSTR that outlives the call.
    let rules = unsafe { policy.Rules() }.map_err(|e| failed("INetFwPolicy2::Rules", &e))?;
    // SAFETY: as above, for the collection.
    unsafe { rules.Item(&BSTR::from(RULE_NAME)) }
        .map_err(|e| failed(&format!("INetFwRules::Item({RULE_NAME})"), &e))
}

/// Adds the rule: name and group, inbound, allow, TCP, local port 8443, `program`, service `jdvd`, every
/// profile, `scope`'s remote addresses (both families when any), enabled.
#[rustfmt::skip]
pub fn add(program: &str, scope: &Scope) -> SysResult<()> {
    with_policy(|policy| {
        // SAFETY: COM is initialised on this thread (`with_policy`).
        let rule: INetFwRule = unsafe { CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER) }
            .map_err(named("CoCreateInstance(NetFwRule)"))?;
        let add = format!("INetFwRules::Add({RULE_NAME})");
        let s = RuleSettings::installed();
        let dir = if s.inbound { NET_FW_RULE_DIR_IN } else { NET_FW_RULE_DIR_OUT };
        let action = if s.allow { NET_FW_ACTION_ALLOW } else { NET_FW_ACTION_BLOCK };
        // SAFETY: the rule and policy are live interfaces on this thread; every BSTR outlives its call. The protocol
        // is set before the local port, as the API requires.
        unsafe {
            rule.SetName(&BSTR::from(RULE_NAME)).map_err(named("INetFwRule::put_Name"))?;
            rule.SetGrouping(&BSTR::from(RULE_GROUP)).map_err(named("INetFwRule::put_Grouping"))?;
            rule.SetDirection(dir).map_err(named("INetFwRule::put_Direction"))?;
            rule.SetAction(action).map_err(named("INetFwRule::put_Action"))?;
            rule.SetProtocol(s.protocol).map_err(named("INetFwRule::put_Protocol"))?;
            rule.SetLocalPorts(&BSTR::from(s.local_ports.as_str())).map_err(named("INetFwRule::put_LocalPorts"))?;
            rule.SetApplicationName(&BSTR::from(program)).map_err(named("INetFwRule::put_ApplicationName"))?;
            rule.SetServiceName(&BSTR::from(s.service.as_str())).map_err(named("INetFwRule::put_ServiceName"))?;
            rule.SetProfiles(s.profiles).map_err(named("INetFwRule::put_Profiles"))?;
            rule.SetRemoteAddresses(&BSTR::from(scope_text(scope))).map_err(named("INetFwRule::put_RemoteAddresses"))?;
            rule.SetEnabled(VARIANT_TRUE).map_err(named("INetFwRule::put_Enabled"))?;
            let rules = policy.Rules().map_err(named("INetFwPolicy2::Rules"))?;
            rules.Add(&rule).map_err(named(&add))
        }
    })
}

/// Sets the rule's remote addresses to `scope`.
pub fn set_scope(scope: &Scope) -> SysResult<()> {
    with_policy(|policy| {
        let rule = item(policy).map_err(|(_, e)| e)?;
        let text = BSTR::from(scope_text(scope));
        // SAFETY: the rule is a live interface on this thread; the BSTR outlives the call.
        unsafe { rule.SetRemoteAddresses(&text) }.map_err(named("INetFwRule::put_RemoteAddresses"))
    })
}

/// Removes every rule with its name, until `Item` finds none; a rule already gone is the outcome asked for.
pub fn remove() -> SysResult<()> {
    with_policy(|policy| {
        let name = BSTR::from(RULE_NAME);
        // SAFETY: the policy is a live interface on this thread.
        let rules = unsafe { policy.Rules() }.map_err(named("INetFwPolicy2::Rules"))?;
        let present = || match item(policy) {
            Ok(_) => Ok(true),
            Err((NOT_FOUND, _)) => Ok(false),
            Err((_, e)) => Err(e),
        };
        // SAFETY: the collection is live; the BSTR outlives the call.
        let remove = || match unsafe { rules.Remove(&name) } {
            Err(e) if e.code().0.cast_unsigned() != NOT_FOUND => {
                Err(failed(&format!("INetFwRules::Remove({RULE_NAME})"), &e).1)
            }
            _ => Ok(()),
        };
        remove_all(present, remove)
    })
}

/// The rule's program, remote addresses and enabled state, or `None` when no rule has its name.
#[rustfmt::skip]
pub fn rule() -> SysResult<Option<RuleState>> {
    with_policy(|policy| {
        let rule = match item(policy) {
            Ok(rule) => rule,
            Err((NOT_FOUND, _)) => return Ok(None),
            Err((_, e)) => return Err(e),
        };
        // SAFETY: the rule is a live interface on this thread; each BSTR returned is owned and freed on drop.
        let (program, remote, enabled) = unsafe {
            (rule.ApplicationName().map_err(named("INetFwRule::get_ApplicationName"))?,
             rule.RemoteAddresses().map_err(named("INetFwRule::get_RemoteAddresses"))?,
             rule.Enabled().map_err(named("INetFwRule::get_Enabled"))?)
        };
        // SAFETY: as above.
        let settings = unsafe {
            RuleSettings {
                inbound: rule.Direction().map_err(named("INetFwRule::get_Direction"))? == NET_FW_RULE_DIR_IN,
                allow: rule.Action().map_err(named("INetFwRule::get_Action"))? == NET_FW_ACTION_ALLOW,
                protocol: rule.Protocol().map_err(named("INetFwRule::get_Protocol"))?,
                local_ports: rule.LocalPorts().map_err(named("INetFwRule::get_LocalPorts"))?.to_string(),
                service: rule.ServiceName().map_err(named("INetFwRule::get_ServiceName"))?.to_string(),
                profiles: rule.Profiles().map_err(named("INetFwRule::get_Profiles"))?,
            }
        };
        let (program, scope) = (program.to_string(), scope_from(&remote.to_string()));
        Ok(Some(RuleState { program, scope, enabled: enabled.as_bool(), settings }))
    })
}

/// Reads each profile's enabled state and the local policy's modify state.
#[rustfmt::skip]
pub fn state() -> SysResult<FirewallState> {
    with_policy(|policy| {
        let get = named("INetFwPolicy2::get_FirewallEnabled");
        // SAFETY: the policy is a live interface on this thread; each profile is one of the API's three.
        let on = |p| unsafe { policy.get_FirewallEnabled(p) }.map(|b| b.as_bool()).map_err(&get);
        let (domain, private, public) = (on(NET_FW_PROFILE2_DOMAIN)?, on(NET_FW_PROFILE2_PRIVATE)?, on(NET_FW_PROFILE2_PUBLIC)?);
        // SAFETY: as above.
        let modify = match unsafe { policy.LocalPolicyModifyState() }.map_err(named("INetFwPolicy2::get_LocalPolicyModifyState"))? {
            NET_FW_MODIFY_STATE_OK => ModifyState::Ok,
            NET_FW_MODIFY_STATE_GP_OVERRIDE => ModifyState::GroupPolicyOverride,
            NET_FW_MODIFY_STATE_INBOUND_BLOCKED => ModifyState::InboundBlocked,
            other => ModifyState::Other(other.0),
        };
        Ok(FirewallState { domain, private, public, modify })
    })
}

/// The remote addresses as the API takes them: `*` for any, else `args.rs`'s items joined by commas.
fn scope_text(scope: &Scope) -> String {
    match scope {
        Scope::Any => "*".to_owned(),
        Scope::List(items) => items.join(","),
    }
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::scope_text;
    use super::{NET_FW_IP_PROTOCOL_TCP, NET_FW_PROFILE2_ALL};
    use crate::args::Scope;
    use crate::system::{ALL_PROFILES, TCP};

    #[test]
    fn the_rules_numbers_equal_the_windows_crates() {
        assert_eq!((NET_FW_IP_PROTOCOL_TCP.0, NET_FW_PROFILE2_ALL.0), (TCP, ALL_PROFILES));
    }

    fn list(items: &[&str]) -> Scope {
        Scope::List(items.iter().map(|s| (*s).to_owned()).collect())
    }

    #[test]
    fn any_is_a_star_both_ways() {
        assert_eq!(scope_text(&Scope::Any), "*");
    }

    #[test]
    fn a_list_is_joined_by_commas() {
        let scope = list(&["192.0.2.7", "198.51.100.0/24", "2001:db8::/32", "192.0.2.1-192.0.2.9"]);
        assert_eq!(scope_text(&scope), "192.0.2.7,198.51.100.0/24,2001:db8::/32,192.0.2.1-192.0.2.9");
    }
}
