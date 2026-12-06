//! The fake system every test runs against, as data.
//!
//! [`Machine`] is the machine as data: the service, the rule, the Uninstall key, every directory and file with its
//! owner and writers, the reparse points and the console's scripted input. [`Fake`] implements [`System`] over it,
//! logs every call in order as a [`Call`], and fails any call a test chooses with [`Fake::fail`]. A call that fails
//! changes nothing. A change Windows would refuse (creating what exists, removing what doesn't, removing a directory
//! that isn't empty) fails the same way. Paths are Windows paths compared as text, case and all.
//!
//! The virtual display adds the Display-class devices, the driver store, the two certificate stores
//! and the scripted answers, with the settings folder and file among the entries and the reparse points. Nothing
//! here changes `root`.
#![allow(dead_code)] // each test binary uses part of it

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use jdv_platform_win_setup::args::Scope;
use jdv_platform_win_setup::names::{SERVICE_DESCRIPTION, SERVICE_DISPLAY_NAME};
use jdv_platform_win_setup::plan::OPENH264_PIN;
#[rustfmt::skip]
use jdv_platform_win_setup::system::{Deleted, DirAccess, Existing, FirewallState, InstallationType, ModifyState, Principal, Recovery, RuleSettings, RuleState, Security, ServiceConfig, Step, SysResult, System, SystemError, Writer, RECOVERY, SERVICE_ACCOUNT};
#[rustfmt::skip]
use jdv_platform_win_setup::system::{Catalog, CreatedDevice, DisplayAdapter, InstalledPackage, Marker, TrustEntry, Vdd, VddDevice, Walk};
#[rustfmt::skip]
use jdv_platform_win_setup::vdd::{FILES, HARDWARE_ID, INF_ORIGINAL_NAME, SETTINGS_DIR, SETTINGS_FILE, SIGNER_THUMBPRINT};

/// What a path holds: a directory (with the descriptor the installer gave it, if any) or a file and its contents.
#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub enum Kind { Dir(Option<DirAccess>), File(String) }

#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub struct Entry { pub kind: Kind, pub security: Security }

#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub struct Service { pub command_line: String, pub running: bool }

#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub struct Rule { pub program: String, pub scope: Scope, pub enabled: bool }

/// A present Display-class device: an adapter or the driver's own node, with its status.
#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub struct Device { pub adapter: DisplayAdapter, pub started: bool, pub problem: u32 }

/// The problem code of a device node with no driver yet (`CM_PROB_NOT_CONFIGURED`); the plan needs only "not 0".
pub const NOT_CONFIGURED: u32 = 1;
/// The problem code of a device whose driver didn't start it (`CM_PROB_FAILED_START`).
pub const FAILED_START: u32 = 10;
/// Where the driver store keeps the package the fake installs: a location ending in the INF's original name.
pub const STORE_LOCATION: &str =
    r"C:\Windows\System32\DriverStore\FileRepository\mttvdd.inf_amd64_0123456789abcdef\mttvdd.inf";

/// The machine as data. `uninstall_key` is the key's version and install directory; `entries` every directory and
/// file by path; `reparse_points` the paths that are links or junctions; `at_restart` the paths scheduled for
/// deletion at the next restart; `input` the console's scripted lines. `recovery` is the service's, which creating
/// it sets to the installer's; `service_sid` whether its SID type is unrestricted, which a new service's isn't. A file's text stands for its SHA-256, and Cisco's OpenH264 is written as the pin.
#[derive(Debug, Clone, PartialEq, Eq)]
#[rustfmt::skip]
pub struct Machine {
    pub elevated: bool, pub installation_type: InstallationType, pub build: u32,
    pub program_files_dir: String, pub program_data_dir: String,
    pub service: Option<Service>, pub recovery: Option<Recovery>, pub service_sid: bool, pub rule: Option<Rule>, pub uninstall_key: Option<(String, String)>,
    pub entries: BTreeMap<String, Entry>, pub reparse_points: BTreeSet<String>, pub at_restart: Vec<String>,
    /// Files in use, which a delete schedules at restart; whether a deleted service stays marked for deletion.
    pub locked: BTreeSet<String>, pub service_marked: bool,
    pub terminal: bool, pub input: VecDeque<String>,
    /// The rule's settings other than program, scope and enabled, as read back; the firewall's state.
    pub rule_settings: RuleSettings, pub firewall: FirewallState,
    /// The present Display-class devices; the driver store's packages, published name to store location;
    /// LocalMachine `TrustedPublisher` and Root, as thumbprints.
    pub devices: Vec<Device>, pub packages: BTreeMap<String, String>, pub trusted_publisher: BTreeSet<String>, pub root: BTreeSet<String>,
    /// Scripted: `catalog`'s answer (valid and signed with the pin on a clean machine); whether Windows asks for a
    /// restart at the package's install and at the device's and the package's removal (3010); whether another party
    /// adds the certificate just before the next `AddTrust`, which then answers `Exists` (`CRYPT_E_EXISTS`).
    pub catalog: Catalog, pub vdd_restart: bool, pub trust_appears: bool,
    /// Scripted: the instance ID and the published name Windows gives the next device and package, in place of the
    /// next free ones (a surprise: #1712).
    pub device_id: Option<String>, pub package_name: Option<String>,
    /// Scripted: the device doesn't start once its package is installed, and stays so past the wait (#1712); the
    /// device's registration fails once its instance ID was read, and Windows made the node anyway (#1742).
    pub vdd_stuck: bool, pub vdd_unregistered: bool,
}

/// Owned by Administrators, writable by SYSTEM and Administrators only.
pub fn admin_only() -> Security {
    owned_by(Principal::Administrators)
}

/// Owned by `owner`, writable by SYSTEM and Administrators only.
#[rustfmt::skip]
pub fn owned_by(owner: Principal) -> Security {
    let writer = |principal| Writer { principal, inherit_only: false };
    Security { owner, writers: vec![writer(Principal::System), writer(Principal::Administrators)], owner_rights_withhold_write_dac: false, readers: Vec::new() }
}

/// Whether `path` is `root` or lies below it on a component boundary.
pub fn at_or_below(path: &str, root: &str) -> bool {
    path == root || path.strip_prefix(root).is_some_and(|r| r.starts_with('\\'))
}

fn refuse(path: &str, why: &str) -> SystemError {
    SystemError(format!("{path}: {why}"))
}

/// Whether a device is the driver's own: one of its hardware IDs is `Root\MttVDD`, in any case.
fn ours(device: &Device) -> bool {
    let ids = &device.adapter.hardware_ids;
    ids.iter().any(|id| id.eq_ignore_ascii_case(HARDWARE_ID))
}

/// The first of `name(0)`, `name(1)`, ... that isn't `taken`, as Windows numbers instances and published names.
fn free(name: impl Fn(u32) -> String, taken: impl Fn(&str) -> bool) -> String {
    (0..).map(name).find(|n| !taken(n)).expect("a free number")
}

#[rustfmt::skip]
impl Machine {
    /// An elevated Server 2025 (build 26100) with the two parent directories and nothing of jdv's: no GPU, so its one
    /// display adapter is the Basic Display Adapter; one certificate in Root; nothing of the virtual display's.
    pub fn clean() -> Self {
        let mut m = Self {
            elevated: true, installation_type: InstallationType::Server, build: 26100,
            program_files_dir: r"C:\Program Files".into(), program_data_dir: r"C:\ProgramData".into(),
            service: None, recovery: None, service_sid: false, rule: None, uninstall_key: None, entries: BTreeMap::new(), reparse_points: BTreeSet::new(),
            at_restart: Vec::new(), locked: BTreeSet::new(), service_marked: false, terminal: false, input: VecDeque::new(),
            rule_settings: RuleSettings::installed(),
            firewall: FirewallState { domain: true, private: true, public: true, modify: ModifyState::Ok },
            devices: Vec::new(), packages: BTreeMap::new(), trusted_publisher: BTreeSet::new(), root: BTreeSet::from(["F".repeat(40)]),
            catalog: Catalog { status: Ok(()), signer_thumbprint: Some(SIGNER_THUMBPRINT.into()) }, vdd_restart: false, trust_appears: false,
            device_id: None, package_name: None, vdd_stuck: false, vdd_unregistered: false,
        };
        m.adapter(r"PCI\VEN_0000&DEV_0000\0", "Microsoft Basic Display Adapter", "BasicDisplay", &[r"PCI\VEN_0000&DEV_0000"]);
        m.dir(r"C:\Program Files", owned_by(Principal::TrustedInstaller));
        m.dir(r"C:\ProgramData", owned_by(Principal::System));
        m
    }
    pub fn dir(&mut self, path: &str, security: Security) { self.entries.insert(path.into(), Entry { kind: Kind::Dir(None), security }); }
    pub fn file(&mut self, path: &str, text: &str, security: Security) { self.entries.insert(path.into(), Entry { kind: Kind::File(text.into()), security }); }
    pub fn reparse(&mut self, path: &str) { self.reparse_points.insert(path.into()); }
    /// Adds the zip's `vdd\` to the extracted zip at `source`: the four files, each with its pinned SHA-256.
    pub fn ship_vdd(&mut self, source: &str) {
        self.dir(&format!(r"{source}\vdd"), admin_only());
        FILES.iter().for_each(|f| self.file(&format!(r"{source}\vdd\{}", f.name), f.sha256, admin_only()));
    }
    /// Adds a present Display-class device served by `service`, started with no problem.
    pub fn adapter(&mut self, instance_id: &str, name: &str, service: &str, hardware_ids: &[&str]) {
        let adapter = DisplayAdapter { instance_id: instance_id.into(), name: name.into(), service: service.into(), hardware_ids: hardware_ids.iter().map(|h| (*h).to_owned()).collect() };
        self.devices.push(Device { adapter, started: true, problem: 0 });
    }
    /// The instance ID the next device gets, and the published name the next package gets (the manifest's forms).
    fn next_device(&self) -> String { self.device_id.clone().unwrap_or_else(|| free(|n| format!(r"ROOT\DISPLAY\{n:04}"), |id| self.devices.iter().any(|d| d.adapter.instance_id == id))) }
    fn next_package(&self) -> String { self.package_name.clone().unwrap_or_else(|| free(|n| format!("oem{n}.inf"), |name| self.packages.contains_key(name))) }
    /// A removal by `pnputil`: `AtRestart` when Windows asks for a restart (3010).
    fn pnputil(&self) -> Deleted { if self.vdd_restart { Deleted::AtRestart } else { Deleted::Done } }
    pub fn is_dir(&self, path: &str) -> bool { matches!(self.entries.get(path), Some(Entry { kind: Kind::Dir(_), .. })) }
    pub fn file_text(&self, path: &str) -> Option<&str> {
        match self.entries.get(path) { Some(Entry { kind: Kind::File(text), .. }) => Some(text), _ => None }
    }
    /// The entries at or below `root`, in path order, not entering a reparse point below it.
    pub fn walk(&self, root: &str) -> Vec<(String, Security)> {
        let through = |p: &str| self.reparse_points.iter().any(|r| r != p && r != root && at_or_below(p, r));
        let seen = self.entries.iter().filter(|(p, _)| at_or_below(p, root) && !through(p));
        seen.map(|(p, e)| (p.clone(), e.security.clone())).collect()
    }
    fn need(&self, ok: bool, path: &str, why: &str) -> SysResult<()> { if ok { Ok(()) } else { Err(refuse(path, why)) } }
    fn service_mut(&mut self) -> SysResult<&mut Service> { self.service.as_mut().ok_or_else(|| refuse("the service", "not found")) }

    /// Applies one step as Windows would: checks first, so a refused step changes nothing. `text` is the
    /// manifest's for `WriteManifest`.
    fn change(&mut self, step: &Step, text: &str) -> SysResult<()> {
        let dir = |access| Entry { kind: Kind::Dir(Some(access)), security: admin_only() };
        let gone = |found: bool, what: &str| if found { Ok(()) } else { Err(refuse(what, "not found")) };
        let file = |m: &Self, path: &str| m.file_text(path).map(str::to_owned).ok_or_else(|| refuse(path, "not found"));
        match step {
            Step::CreateDir { path, access } => {
                self.need(!self.entries.contains_key(path), path, "already exists")?;
                self.entries.insert(path.clone(), dir(*access));
            }
            Step::SetDirAccess { path, access } => {
                self.need(self.is_dir(path), path, "not a directory")?;
                self.entries.insert(path.clone(), dir(*access));
            }
            Step::AdoptDataDir { path } => {
                self.need(self.is_dir(path), path, "not a directory")?;
                self.entries.insert(path.clone(), dir(DirAccess::Data));
            }
            Step::WriteManifest { path } | Step::KeepManifest { path } => self.file(path, text, admin_only()),
            Step::WriteFile { from, to } => {
                let text = self.file_text(from).ok_or_else(|| refuse(from, "not found"))?.to_owned();
                self.file(to, &text, admin_only());
            }
            Step::DeleteFile { path } | Step::DeleteManifest { path } => {
                self.need(self.file_text(path).is_some(), path, "not found")?;
                self.entries.remove(path);
            }
            Step::RemoveDir { path } => {
                self.need(self.is_dir(path), path, "not a directory")?;
                self.need(self.walk(path).len() == 1, path, "not empty")?;
                self.entries.remove(path);
                self.reparse_points.remove(path);
            }
            Step::RemoveTree { path } => {
                self.need(self.is_dir(path), path, "not a directory")?;
                self.entries.retain(|p, _| !at_or_below(p, path));
                self.reparse_points.retain(|p| !at_or_below(p, path));
            }
            Step::EnableOpenH264 { target } => self.file(target, OPENH264_PIN, admin_only()),
            Step::CreateService { command_line } => {
                self.need(self.service.is_none(), "the service", "already exists")?;
                self.service = Some(Service { command_line: command_line.clone(), running: false });
                (self.recovery, self.service_sid) = (Some(RECOVERY), false);
            }
            Step::ReconfigureService { command_line } => self.service_mut()?.command_line = command_line.clone(),
            Step::SetServiceSid => { self.service_mut()?; self.service_sid = true; }
            Step::StartService => self.service_mut()?.running = true,
            Step::StopService => self.service_mut()?.running = false,
            Step::DeleteService => { gone(self.service.take().is_some(), "the service")?; (self.recovery, self.service_sid) = (None, false); }
            Step::AddRule { program, scope } => {
                self.need(self.rule.is_none(), "the rule", "already exists")?;
                self.rule = Some(Rule { program: program.clone(), scope: scope.clone(), enabled: true });
            }
            Step::UpdateRule { scope } => self.rule.as_mut().ok_or_else(|| refuse("the rule", "not found"))?.scope = scope.clone(),
            Step::RemoveRule => gone(self.rule.take().is_some(), "the rule")?,
            Step::WriteUninstallKey { version, install_dir, .. } => self.uninstall_key = Some((version.clone(), install_dir.clone())),
            Step::DeleteUninstallKey => gone(self.uninstall_key.take().is_some(), "the Uninstall key")?,
            Step::DeleteAtRestart { path } => self.at_restart.push(path.clone()),
            // The kept marker: nothing when the data directory is gone; a plain file replaced, anything else refused.
            Step::WriteKeptMarker { path } => if self.entries.contains_key(path.rsplit_once('\\').map_or("", |(dir, _)| dir)) {
                self.need(!self.is_dir(path) && !self.reparse_points.contains(path), path, "a directory or a reparse point")?;
                self.file(path, text, admin_only());
            },
            // The certificate is the catalog's signer's alone, and an entry that is there stays as it is.
            Step::AddTrust { catalog, thumbprint } => {
                file(self, catalog)?;
                self.need(self.catalog.signer_thumbprint.as_ref() == Some(thumbprint), thumbprint, "not the catalog's signer")?;
                self.trust_appears = false;
                self.trusted_publisher.insert(thumbprint.clone());
            }
            Step::RemoveTrust { thumbprint } => { self.trusted_publisher.remove(thumbprint); } // gone already: no error
            Step::CreateVddDir => {
                self.need(!self.entries.contains_key(SETTINGS_DIR), SETTINGS_DIR, "already exists")?;
                self.entries.insert(SETTINGS_DIR.into(), dir(DirAccess::Install));
            }
            Step::WriteVddSettings { from } => {
                let text = file(self, from)?;
                self.need(self.is_dir(SETTINGS_DIR), SETTINGS_DIR, "not a directory")?;
                self.file(SETTINGS_FILE, &text, admin_only());
            }
            // The node as registered: the hardware ID alone, no driver, so no name or service and not started.
            Step::CreateVddDevice { inf } => {
                file(self, inf)?;
                let adapter = DisplayAdapter { instance_id: self.next_device(), name: String::new(), service: String::new(), hardware_ids: vec![HARDWARE_ID.into()] };
                self.devices.push(Device { adapter, started: false, problem: NOT_CONFIGURED });
            }
            // Refused without a device to install on or with an untrusted publisher; then every such device starts,
            // unless it is scripted to stay stuck.
            Step::InstallVddPackage { inf } => {
                file(self, inf)?;
                self.need(self.devices.iter().any(ours), HARDWARE_ID, "no device with this hardware ID")?;
                let trusted = self.catalog.signer_thumbprint.as_ref().is_some_and(|t| self.trusted_publisher.contains(t));
                self.need(trusted, inf, "the catalog's publisher is not trusted (0xe0000242)")?;
                self.packages.insert(self.next_package(), STORE_LOCATION.into());
                for d in self.devices.iter_mut().filter(|d| ours(d)) {
                    (d.started, d.problem) = if self.vdd_stuck { (false, FAILED_START) } else { (true, 0) };
                    (d.adapter.name, d.adapter.service) = ("Virtual Display Driver".into(), "WUDFRd".into());
                }
            }
            Step::RemoveVddDevice { instance_id } => {
                let at = self.devices.iter().position(|d| &d.adapter.instance_id == instance_id);
                self.devices.remove(at.ok_or_else(|| refuse(instance_id, "not found"))?);
            }
            Step::DeleteVddPackage { name } => gone(self.packages.remove(name).is_some(), name)?,
            // A folder or file that is a reparse point is left, and so is a folder that isn't empty: no error (#1712).
            Step::RemoveVddSettings => if ![SETTINGS_DIR, SETTINGS_FILE].iter().any(|p| self.reparse_points.contains(*p)) {
                self.entries.remove(SETTINGS_FILE);
                if self.is_dir(SETTINGS_DIR) && self.walk(SETTINGS_DIR).len() == 1 { self.entries.remove(SETTINGS_DIR); }
            }
        }
        Ok(())
    }
}

/// One call to the fake, as logged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    /// An observation, by its method's name, with its arguments.
    Observe(&'static str, Vec<String>),
    /// A change, as the step it carries out.
    Step(Step),
    Fetch(Vec<String>),
    IsTerminal,
    ReadLine,
    Print(String),
}

/// The protected copy's path the fake's `stage_uninstall` gives.
pub const STAGED: &str = r"C:\Windows\SystemTemp\jdv-uninstall-0123456789abcdef\jdv-setup.exe";

type Matcher = Box<dyn FnMut(&Call) -> bool>;

/// The fake system: a machine, the log of every call, the lines printed and the failures still to come.
#[rustfmt::skip]
pub struct Fake { pub machine: Machine, pub log: Vec<Call>, pub printed: Vec<String>, failures: Vec<(Matcher, SystemError)> }

#[rustfmt::skip]
impl Fake {
    pub fn new(machine: Machine) -> Self { Self { machine, log: Vec::new(), printed: Vec::new(), failures: Vec::new() } }
    /// The first call after this that `matches` returns `error` and changes nothing; later ones succeed again.
    pub fn fail(&mut self, matches: impl FnMut(&Call) -> bool + 'static, error: SystemError) { self.failures.push((Box::new(matches), error)); }
    /// The steps carried out or attempted, in order.
    pub fn steps(&self) -> Vec<Step> { self.log.iter().filter_map(|c| if let Call::Step(s) = c { Some(s.clone()) } else { None }).collect() }

    /// Logs `call` and returns the error a matching failure holds, if any.
    fn call(&mut self, call: Call) -> SysResult<()> {
        let hit = self.failures.iter_mut().position(|(matches, _)| matches(&call));
        self.log.push(call);
        hit.map_or(Ok(()), |i| Err(self.failures.remove(i).1))
    }
    fn observe<T>(&mut self, name: &'static str, args: &[&str], f: impl FnOnce(&Machine) -> T) -> SysResult<T> {
        self.call(Call::Observe(name, args.iter().map(|a| (*a).to_owned()).collect()))?;
        Ok(f(&self.machine))
    }
    fn apply(&mut self, step: Step, text: &str) -> SysResult<()> {
        self.call(Call::Step(step.clone()))?;
        self.machine.change(&step, text)
    }
    /// A delete: a locked file, or a directory holding only what is scheduled already, is scheduled at restart.
    fn delete(&mut self, step: Step, path: &str) -> SysResult<Deleted> {
        let (m, below) = (&self.machine, self.machine.walk(path));
        let pending = below.len() > 1 && below.iter().all(|(p, _)| p == path || m.at_restart.contains(p));
        if !m.locked.contains(path) && !pending { return self.apply(step, "").map(|()| Deleted::Done); }
        self.call(Call::Step(step))?; self.machine.at_restart.push(path.into()); Ok(Deleted::AtRestart)
    }
}

#[rustfmt::skip]
impl System for Fake {
    fn is_elevated(&mut self) -> SysResult<bool> { self.observe("is_elevated", &[], |m| m.elevated) }
    fn installation_type(&mut self) -> SysResult<InstallationType> { self.observe("installation_type", &[], |m| m.installation_type) }
    fn build(&mut self) -> SysResult<u32> { self.observe("build", &[], |m| m.build) }
    fn program_files_dir(&mut self) -> SysResult<String> { self.observe("program_files_dir", &[], |m| m.program_files_dir.clone()) }
    fn program_data_dir(&mut self) -> SysResult<String> { self.observe("program_data_dir", &[], |m| m.program_data_dir.clone()) }
    fn existing(&mut self, install_dir: &str, data_dir: &str) -> SysResult<Existing> {
        self.observe("existing", &[install_dir, data_dir], |m| Existing {
            service: m.service.is_some(), install_dir: m.entries.contains_key(install_dir),
            data_dir: m.entries.contains_key(data_dir), rule: m.rule.is_some(), uninstall_key: m.uninstall_key.is_some(),
        })
    }
    fn install_parent_security(&mut self, parent: &str) -> SysResult<Security> {
        let found = self.observe("install_parent_security", &[parent], |m| m.entries.get(parent).map(|e| e.security.clone()))?;
        found.ok_or_else(|| refuse(parent, "not found"))
    }
    fn source_security(&mut self, source: &str) -> SysResult<Vec<(String, Security)>> {
        let found = self.observe("source_security", &[source], |m| m.is_dir(source).then(|| m.walk(source)))?;
        found.ok_or_else(|| refuse(source, "not a directory"))
    }
    fn source_reparse_points(&mut self, source: &str) -> SysResult<Vec<String>> {
        self.observe("source_reparse_points", &[source], |m| m.reparse_points.iter().filter(|r| at_or_below(r, source)).cloned().collect())
    }
    fn recorded_dir_owner(&mut self, path: &str) -> SysResult<Option<Principal>> { self.observe("recorded_dir_owner", &[path], |m| m.entries.get(path).map(|e| e.security.owner.clone())) }
    fn read_manifest(&mut self, path: &str) -> SysResult<Option<String>> { self.observe("read_manifest", &[path], |m| m.file_text(path).map(str::to_owned)) }
    fn kept_dir(&mut self, path: &str) -> SysResult<Option<(bool, Security)>> {
        self.observe("kept_dir", &[path], |m| m.entries.get(path).map(|e| (m.reparse_points.contains(path), e.security.clone())))
    }
    fn kept_tree(&mut self, dir: &str) -> SysResult<Walk> {
        self.observe("kept_tree", &[dir], |m| (m.walk(dir), m.reparse_points.iter().filter(|r| at_or_below(r, dir)).cloned().collect()))
    }
    fn kept_marker(&mut self, path: &str) -> SysResult<Marker> {
        self.observe("kept_marker", &[path], |m| if m.is_dir(path) || m.reparse_points.contains(path) { Marker::NotAFile } else { m.file_text(path).map_or(Marker::Absent, |t| Marker::Text(t.into())) })
    }
    fn service_config(&mut self) -> SysResult<Option<ServiceConfig>> {
        self.observe("service_config", &[], |m| m.service.as_ref().map(|s| ServiceConfig {
            command_line: s.command_line.clone(), display_name: SERVICE_DISPLAY_NAME.into(), description: SERVICE_DESCRIPTION.into(),
            automatic: true, account: SERVICE_ACCOUNT.into(), recovery: m.recovery.unwrap_or(RECOVERY), unrestricted_sid: m.service_sid,
        }))
    }
    fn rule_state(&mut self) -> SysResult<Option<RuleState>> {
        self.observe("rule_state", &[], |m| m.rule.as_ref().map(|r| RuleState {
            program: r.program.clone(), scope: r.scope.clone(), enabled: r.enabled, settings: m.rule_settings.clone(),
        }))
    }
    fn firewall_state(&mut self) -> SysResult<FirewallState> { self.observe("firewall_state", &[], |m| m.firewall) }
    fn uninstall_key(&mut self) -> SysResult<Option<(String, String)>> { self.observe("uninstall_key", &[], |m| m.uninstall_key.clone()) }
    fn security(&mut self, path: &str) -> SysResult<Option<Security>> { self.observe("security", &[path], |m| m.entries.get(path).map(|e| e.security.clone())) }
    fn file_sha256(&mut self, path: &str) -> SysResult<Option<String>> { self.observe("file_sha256", &[path], |m| m.file_text(path).map(str::to_owned)) }
    // Changes, one per `Step` variant.
    fn create_dir(&mut self, path: &str, access: DirAccess) -> SysResult<()> { self.apply(Step::CreateDir { path: path.into(), access }, "") }
    fn set_dir_access(&mut self, path: &str, access: DirAccess) -> SysResult<()> { self.apply(Step::SetDirAccess { path: path.into(), access }, "") }
    fn write_manifest(&mut self, path: &str, text: &str) -> SysResult<()> { self.apply(Step::WriteManifest { path: path.into() }, text) }
    fn write_file(&mut self, from: &str, to: &str) -> SysResult<()> { self.apply(Step::WriteFile { from: from.into(), to: to.into() }, "") }
    fn delete_file(&mut self, path: &str) -> SysResult<Deleted> { self.delete(Step::DeleteFile { path: path.into() }, path) }
    fn remove_dir(&mut self, path: &str) -> SysResult<Deleted> { self.delete(Step::RemoveDir { path: path.into() }, path) }
    fn remove_tree(&mut self, path: &str) -> SysResult<Deleted> { self.apply(Step::RemoveTree { path: path.into() }, "").map(|()| Deleted::Done) }
    fn enable_openh264(&mut self, target: &str) -> SysResult<()> { self.apply(Step::EnableOpenH264 { target: target.into() }, "") }
    fn create_service(&mut self, command_line: &str) -> SysResult<()> { self.apply(Step::CreateService { command_line: command_line.into() }, "") }
    fn reconfigure_service(&mut self, command_line: &str) -> SysResult<()> { self.apply(Step::ReconfigureService { command_line: command_line.into() }, "") }
    fn set_service_sid(&mut self) -> SysResult<()> { self.apply(Step::SetServiceSid, "") }
    fn start_service(&mut self) -> SysResult<()> { self.apply(Step::StartService, "") }
    fn stop_service(&mut self) -> SysResult<()> { self.apply(Step::StopService, "") }
    fn delete_service(&mut self) -> SysResult<Deleted> { self.apply(Step::DeleteService, "").map(|()| if self.machine.service_marked { Deleted::Marked } else { Deleted::Done }) }
    fn add_rule(&mut self, program: &str, scope: &Scope) -> SysResult<()> { self.apply(Step::AddRule { program: program.into(), scope: scope.clone() }, "") }
    fn update_rule(&mut self, scope: &Scope) -> SysResult<()> { self.apply(Step::UpdateRule { scope: scope.clone() }, "") }
    fn remove_rule(&mut self) -> SysResult<()> { self.apply(Step::RemoveRule, "") }
    fn write_uninstall_key(&mut self, version: &str, commit: &str, install_dir: &str) -> SysResult<()> { self.apply(Step::WriteUninstallKey { version: version.into(), commit: commit.into(), install_dir: install_dir.into() }, "") }
    fn delete_uninstall_key(&mut self) -> SysResult<()> { self.apply(Step::DeleteUninstallKey, "") }
    fn delete_manifest(&mut self, path: &str) -> SysResult<()> { self.apply(Step::DeleteManifest { path: path.into() }, "") }
    fn delete_at_restart(&mut self, path: &str) -> SysResult<()> { self.apply(Step::DeleteAtRestart { path: path.into() }, "") }
    fn write_kept_marker(&mut self, path: &str, text: &str) -> SysResult<()> { self.apply(Step::WriteKeptMarker { path: path.into() }, text) }
    fn adopt_data_dir(&mut self, path: &str) -> SysResult<()> { self.apply(Step::AdoptDataDir { path: path.into() }, "") }
    fn stage_uninstall(&mut self) -> SysResult<String> { self.observe("stage_uninstall", &[], |_| STAGED.to_owned()) }
    // The virtual display: the two observations, then the nine steps; what a step returns is read before it is applied.
    fn vdd(&mut self) -> SysResult<Vdd> {
        self.observe("vdd", &[], |m| Vdd {
            devices: m.devices.iter().filter(|d| ours(d)).map(|d| VddDevice { instance_id: d.adapter.instance_id.clone(), started: d.started, problem: d.problem }).collect(),
            packages: m.packages.iter().filter(|(_, at)| at.to_ascii_lowercase().ends_with(INF_ORIGINAL_NAME)).map(|(name, _)| name.clone()).collect(),
            dir_exists: m.entries.contains_key(SETTINGS_DIR),
            dir_is_reparse_point: m.entries.contains_key(SETTINGS_DIR) && m.reparse_points.contains(SETTINGS_DIR),
            adapters: m.devices.iter().map(|d| d.adapter.clone()).collect(),
            trusted: m.trusted_publisher.contains(SIGNER_THUMBPRINT),
        })
    }
    fn catalog(&mut self, path: &str) -> SysResult<Catalog> { self.observe("catalog", &[path], |m| m.catalog.clone()) }
    fn trusted(&mut self, thumbprint: &str) -> SysResult<bool> { self.observe("trusted", &[thumbprint], |m| m.trusted_publisher.contains(thumbprint)) }
    fn add_trust(&mut self, catalog: &str, thumbprint: &str) -> SysResult<TrustEntry> {
        let exists = self.machine.trust_appears || self.machine.trusted_publisher.contains(thumbprint);
        self.apply(Step::AddTrust { catalog: catalog.into(), thumbprint: thumbprint.into() }, "").map(|()| if exists { TrustEntry::Exists } else { TrustEntry::Added })
    }
    fn remove_trust(&mut self, thumbprint: &str) -> SysResult<()> { self.apply(Step::RemoveTrust { thumbprint: thumbprint.into() }, "") }
    fn create_vdd_dir(&mut self) -> SysResult<()> { self.apply(Step::CreateVddDir, "") }
    fn write_vdd_settings(&mut self, from: &str) -> SysResult<()> { self.apply(Step::WriteVddSettings { from: from.into() }, "") }
    fn create_vdd_device(&mut self, inf: &str) -> SysResult<CreatedDevice> {
        let instance_id = self.machine.next_device();
        let registered = if self.machine.vdd_unregistered { Err(format!("SetupDiCallClassInstaller(DIF_REGISTERDEVICE, {instance_id}): error 13 (0x0000000d)")) } else { Ok(()) };
        self.apply(Step::CreateVddDevice { inf: inf.into() }, "").map(|()| CreatedDevice { instance_id, registered })
    }
    fn install_vdd_package(&mut self, inf: &str) -> SysResult<InstalledPackage> {
        let (published_name, restart) = (self.machine.next_package(), self.machine.vdd_restart);
        let started = if self.machine.vdd_stuck { Err(format!("the device is not started: problem code {FAILED_START}")) } else { Ok(()) };
        self.apply(Step::InstallVddPackage { inf: inf.into() }, "").map(|()| InstalledPackage { published_name, restart, started })
    }
    fn remove_vdd_device(&mut self, instance_id: &str) -> SysResult<Deleted> { self.apply(Step::RemoveVddDevice { instance_id: instance_id.into() }, "").map(|()| self.machine.pnputil()) }
    fn delete_vdd_package(&mut self, name: &str) -> SysResult<Deleted> { self.apply(Step::DeleteVddPackage { name: name.into() }, "").map(|()| self.machine.pnputil()) }
    fn remove_vdd_settings(&mut self) -> SysResult<Deleted> { self.apply(Step::RemoveVddSettings, "").map(|()| Deleted::Done) }

    fn fetch(&mut self, args: &[String]) -> SysResult<()> { self.call(Call::Fetch(args.to_vec())) }
    fn is_terminal(&mut self) -> bool { self.log.push(Call::IsTerminal); self.machine.terminal }
    fn read_line(&mut self) -> SysResult<Option<String>> { self.call(Call::ReadLine)?; Ok(self.machine.input.pop_front()) }
    fn print(&mut self, line: &str) { self.log.push(Call::Print(line.into())); self.printed.push(line.into()); }
}
