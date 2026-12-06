//! The fake system itself: it applies each step to its machine and logs it, fails a
//! chosen call with nothing changed, plays a scripted console, and holds the virtual display's machine.

mod common;

use std::{collections::HashSet, mem::discriminant};

use common::{Call, Entry, Fake, Kind, Machine, NOT_CONFIGURED, Rule, Service, admin_only};
use jdv_platform_win_setup::args::Scope;
use jdv_platform_win_setup::manifest::{Manifest, Record};
#[rustfmt::skip]
use jdv_platform_win_setup::system::{Catalog, Deleted, DirAccess, InstalledPackage, Principal, Step, SysResult, System, SystemError, TrustEntry, VddDevice};
#[rustfmt::skip]
use jdv_platform_win_setup::vdd::{self, HARDWARE_ID, INF_ORIGINAL_NAME, SETTINGS_DIR, SETTINGS_FILE, SIGNER_THUMBPRINT as PIN};

const DIR: &str = r"C:\Program Files\JollyDV";
const DATA: &str = r"C:\ProgramData\JollyDV";
const SRC: &str = r"C:\src";
const EXE: &str = r"C:\src\jdvd.exe";
const CAT: &str = r"C:\Program Files\JollyDV\vdd\mttvdd.cat";
const INF: &str = r"C:\Program Files\JollyDV\vdd\MttVDD.inf";
const XML: &str = r"C:\Program Files\JollyDV\vdd\vdd_settings.xml";
const NODE: &str = r"ROOT\DISPLAY\0000";

fn with_source() -> Fake {
    let mut m = Machine::clean();
    m.dir(SRC, admin_only());
    m.file(EXE, "jdvd build", admin_only());
    Fake::new(m)
}

/// A clean machine with the driver's files where the installer copies them, a file's text standing for its SHA-256.
fn with_driver() -> Fake {
    let mut m = Machine::clean();
    for (path, file) in [(CAT, vdd::CAT), (INF, vdd::INF), (XML, vdd::SETTINGS)] {
        m.file(path, file.sha256, admin_only());
    }
    Fake::new(m)
}

#[test]
#[rustfmt::skip]
fn applies_each_step_to_its_machine_and_logs_it() {
    let mut f = with_source();
    let p = |name: &str| format!(r"{DIR}\{name}");
    let (exe, web, manifest, h264) = (p("jdvd.exe"), p("web"), p("setup-manifest.txt"), p("openh264.dll"));
    let scope = Scope::List(vec!["2001:db8::/32".into()]);
    let text = |f: &Fake, path: &str| f.machine.file_text(path).map(str::to_owned);
    f.create_dir(DIR, DirAccess::Install).unwrap();
    assert_eq!(f.machine.entries[DIR].kind, Kind::Dir(Some(DirAccess::Install)));
    assert_eq!(f.machine.entries[DIR].security.owner, Principal::Administrators);
    f.set_dir_access(DIR, DirAccess::Data).unwrap();
    assert_eq!(f.machine.entries[DIR].kind, Kind::Dir(Some(DirAccess::Data)));
    f.write_manifest(&manifest, "jdv-setup-manifest\t1\n").unwrap();
    assert_eq!(text(&f, &manifest).as_deref(), Some("jdv-setup-manifest\t1\n"));
    f.write_file(EXE, &exe).unwrap();
    assert_eq!(text(&f, &exe).as_deref(), Some("jdvd build"));
    f.delete_file(&exe).unwrap();
    assert_eq!(text(&f, &exe), None);
    f.create_dir(&web, DirAccess::Install).unwrap();
    f.remove_dir(&web).unwrap();
    assert!(!f.machine.is_dir(&web));
    f.create_dir(DATA, DirAccess::Data).unwrap();
    f.write_file(EXE, &format!(r"{DATA}\x")).unwrap();
    f.remove_tree(DATA).unwrap();
    assert!(f.machine.walk(DATA).is_empty());
    f.enable_openh264(&h264).unwrap();
    assert!(text(&f, &h264).is_some());
    f.create_service("jdvd.exe --a").unwrap();
    f.reconfigure_service("jdvd.exe --b").unwrap();
    f.start_service().unwrap();
    assert_eq!(f.machine.service, Some(Service { command_line: "jdvd.exe --b".into(), running: true }));
    f.stop_service().unwrap();
    assert!(!f.machine.service.as_ref().unwrap().running);
    f.delete_service().unwrap();
    assert_eq!(f.machine.service, None);
    f.add_rule(&exe, &Scope::Any).unwrap();
    f.update_rule(&scope).unwrap();
    assert_eq!(f.machine.rule, Some(Rule { program: exe.clone(), scope, enabled: true }));
    f.remove_rule().unwrap();
    assert_eq!(f.machine.rule, None);
    f.write_uninstall_key("0.2.0", "abc1234", DIR).unwrap();
    assert_eq!(f.machine.uninstall_key, Some(("0.2.0".into(), DIR.into())));
    f.delete_uninstall_key().unwrap();
    assert_eq!(f.machine.uninstall_key, None);
    f.delete_manifest(&manifest).unwrap();
    assert_eq!(text(&f, &manifest), None);
    f.delete_at_restart(SRC).unwrap();
    assert_eq!(f.machine.at_restart, [SRC]);
    let steps = f.steps();
    assert_eq!(steps.iter().map(discriminant).collect::<HashSet<_>>().len(), 20, "every variant: {steps:?}");
    assert_eq!(steps.len(), f.log.len(), "every call is logged");
    assert_eq!(steps[3], Step::WriteFile { from: EXE.into(), to: exe });
    assert_eq!(steps.last(), Some(&Step::DeleteAtRestart { path: SRC.into() }));
}

#[test]
#[rustfmt::skip]
fn observes_its_machine_and_stops_at_a_reparse_point() {
    let mut f = with_source();
    let link = format!(r"{SRC}\web");
    f.machine.dir(&link, admin_only());
    f.machine.reparse(&link);
    f.machine.file(&format!(r"{link}\index.html"), "", admin_only());
    assert!(f.is_elevated().unwrap() && f.build().unwrap() == 26100);
    assert_eq!(f.existing(DIR, DATA).unwrap(), Default::default());
    let parent = f.program_files_dir().unwrap();
    assert_eq!(f.install_parent_security(&parent).unwrap().owner, Principal::TrustedInstaller);
    let seen: Vec<String> = f.source_security(SRC).unwrap().into_iter().map(|(p, _)| p).collect();
    assert_eq!(seen, [SRC, EXE, link.as_str()], "not through the link");
    assert_eq!(f.source_reparse_points(SRC).unwrap(), [link]);
    assert_eq!(f.recorded_dir_owner(DIR).unwrap(), None);
    f.create_dir(DIR, DirAccess::Install).unwrap();
    assert!(f.existing(DIR, DATA).unwrap().install_dir);
    assert_eq!(f.recorded_dir_owner(DIR).unwrap(), Some(Principal::Administrators));
    assert_eq!(f.log[0], Call::Observe("is_elevated", vec![]));
}

#[test]
fn a_call_set_to_fail_returns_its_error_and_changes_nothing() {
    let err = || SystemError("access denied".into());
    let mut f = with_source();
    f.fail(|c| matches!(c, Call::Step(Step::AddRule { .. })), err());
    f.fail(|c| matches!(c, Call::Step(Step::WriteFile { .. })), err());
    f.fail(|c| matches!(c, Call::Observe("build", _)), err());
    f.fail(|c| matches!(c, Call::Fetch(_)), err());
    let before = f.machine.clone();
    let exe = format!(r"{DIR}\jdvd.exe");
    assert_eq!(f.add_rule(&exe, &Scope::Any), Err(err()));
    assert_eq!(f.write_file(EXE, &exe), Err(err()));
    assert_eq!(f.build(), Err(err()));
    assert_eq!(f.fetch(&["--disable".into()]), Err(err()));
    assert_eq!(f.machine, before, "a failed call changes nothing");
    assert_eq!(f.log.len(), 4, "a failed call is logged too");
    f.add_rule(&exe, &Scope::Any).unwrap();
    assert!(f.machine.rule.is_some(), "a failure fires once");
    // What Windows refuses fails too, with nothing changed.
    f.create_dir(DIR, DirAccess::Install).unwrap();
    f.machine.file(&format!(r"{DIR}\a"), "", admin_only());
    let before = f.machine.clone();
    assert!(f.create_dir(DIR, DirAccess::Data).is_err(), "exists");
    assert!(f.remove_dir(DIR).is_err(), "not empty");
    assert!(f.start_service().is_err(), "no service");
    assert!(f.delete_file(&exe).is_err(), "no file");
    assert_eq!(f.machine, before);
}

#[test]
fn a_scripted_console_returns_its_lines_in_order_then_end_of_input() {
    let mut m = Machine::clean();
    m.terminal = true;
    m.input = ["n".to_owned(), "yes".to_owned()].into();
    let mut f = Fake::new(m);
    assert!(f.is_terminal());
    f.print("Proceed? [y/N]");
    assert_eq!(f.read_line().unwrap().as_deref(), Some("n"));
    assert_eq!(f.read_line().unwrap().as_deref(), Some("yes"));
    assert_eq!(f.read_line().unwrap(), None);
    assert_eq!(f.read_line().unwrap(), None);
    assert_eq!(f.printed, ["Proceed? [y/N]"]);
    assert_eq!(
        f.log[1..3],
        [Call::Print("Proceed? [y/N]".into()), Call::ReadLine]
    );
    let mut silent = Fake::new(Machine::clean());
    assert!(!silent.is_terminal(), "no terminal by default");
}

/// Each of the nine steps changes the machine as its change-list line says, and the removal undoes
/// the install.
#[test]
#[rustfmt::skip]
fn each_virtual_display_step_changes_its_machine_as_its_line_says() {
    let mut f = with_driver();
    let clean = f.machine.clone();
    assert!(!clean.root.is_empty(), "Root holds a certificate, so a change to it would show");
    // The catalog's signer, as a new entry in TrustedPublisher alone.
    assert_eq!(f.add_trust(CAT, PIN), Ok(TrustEntry::Added));
    assert_eq!(f.machine.trusted_publisher.iter().collect::<Vec<_>>(), [PIN]);
    assert_eq!(f.add_trust(CAT, PIN), Ok(TrustEntry::Exists), "an entry that is there is not added again");
    // The folder with the install directory's descriptor, the settings' contents, the device, the package.
    f.create_vdd_dir().unwrap();
    assert_eq!(f.machine.entries[SETTINGS_DIR], Entry { kind: Kind::Dir(Some(DirAccess::Install)), security: admin_only() });
    f.write_vdd_settings(XML).unwrap();
    assert_eq!(f.machine.file_text(SETTINGS_FILE), Some(vdd::SETTINGS.sha256));
    let id = |f: &mut Fake| f.create_vdd_device(INF).map(|d| (d.instance_id, d.registered));
    assert_eq!(id(&mut f), Ok((NODE.into(), Ok(()))), "numbered from 0000, upper case, and registered");
    assert_eq!(id(&mut f), Ok((r"ROOT\DISPLAY\0001".into(), Ok(()))), "and upward");
    let node = &f.machine.devices[1]; // after the clean machine's Basic Display Adapter
    assert_eq!((node.adapter.hardware_ids.as_slice(), node.started, node.problem), ([HARDWARE_ID.to_owned()].as_slice(), false, NOT_CONFIGURED));
    f.remove_vdd_device(r"ROOT\DISPLAY\0001").unwrap();
    let package = f.install_vdd_package(INF).unwrap();
    assert_eq!(package, InstalledPackage { published_name: "oem0.inf".into(), restart: false, started: Ok(()) });
    assert!(f.machine.packages["oem0.inf"].ends_with(INF_ORIGINAL_NAME));
    assert!(f.machine.devices[1].started && f.machine.devices[1].problem == 0, "the device starts");
    // What the two calls return is what the manifest's `parse` accepts (#1712).
    let m = Manifest { records: vec![Record::VddDevice(NODE.into()), Record::VddPackage(package.published_name)] };
    assert_eq!(Manifest::parse(&m.to_text().unwrap(), r"C:\Program Files", r"C:\ProgramData"), Ok(m));
    // The removal: the device, the package, the file and then the folder once empty, the certificate by its thumbprint.
    assert_eq!(f.remove_vdd_device(NODE), Ok(Deleted::Done));
    assert_eq!(f.delete_vdd_package("oem0.inf"), Ok(Deleted::Done));
    let stray = format!(r"{SETTINGS_DIR}\other.xml");
    f.machine.file(&stray, "", admin_only());
    assert_eq!(f.remove_vdd_settings(), Ok(Deleted::Done));
    assert!(f.machine.file_text(SETTINGS_FILE).is_none() && f.machine.is_dir(SETTINGS_DIR), "a folder that isn't empty stays");
    f.machine.entries.remove(&stray);
    assert_eq!(f.remove_vdd_settings(), Ok(Deleted::Done));
    f.remove_trust(PIN).unwrap();
    f.remove_trust(PIN).expect("an entry already gone is not an error");
    assert_eq!(f.machine, clean, "the removal undoes the install, and Root is as it was");
    let steps = f.steps();
    assert_eq!(steps.iter().map(discriminant).collect::<HashSet<_>>().len(), 9, "every new variant: {steps:?}");
    assert_eq!(steps.len(), f.log.len(), "every call is logged");
    assert_eq!(steps[0], Step::AddTrust { catalog: CAT.into(), thumbprint: PIN.into() });
}

#[test]
#[rustfmt::skip]
fn observes_the_virtual_display_and_the_scripted_catalog() {
    let mut f = with_driver();
    let found = f.vdd().unwrap();
    assert_eq!((found.devices.len(), found.packages.len(), found.dir_exists, found.dir_is_reparse_point, found.trusted), (0, 0, false, false, false));
    assert_eq!(found.adapters.iter().map(|a| a.service.as_str()).collect::<Vec<_>>(), ["BasicDisplay"]);
    // Another vendor's adapter and package, a pre-trusted certificate and a folder that is a link; then the driver.
    f.machine.adapter(r"PCI\VEN_0001&DEV_0001\0", "Another Adapter", "other", &[r"PCI\VEN_0001&DEV_0001"]);
    f.machine.packages.insert("oem0.inf".into(), r"C:\Windows\System32\DriverStore\FileRepository\other.inf_amd64_0\other.inf".into());
    f.machine.trusted_publisher.insert(PIN.into());
    f.machine.dir(SETTINGS_DIR, admin_only());
    f.machine.reparse(SETTINGS_DIR);
    f.create_vdd_device(INF).unwrap();
    assert_eq!(f.install_vdd_package(INF).unwrap().published_name, "oem1.inf", "the next free name");
    let found = f.vdd().unwrap();
    assert_eq!(found.devices, [VddDevice { instance_id: NODE.into(), started: true, problem: 0 }]);
    assert_eq!(found.packages, ["oem1.inf"], "only the packages whose store location ends in mttvdd.inf");
    assert!(found.dir_exists && found.dir_is_reparse_point && found.trusted);
    let names: Vec<&str> = found.adapters.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["Microsoft Basic Display Adapter", "Another Adapter", "Virtual Display Driver"], "every Display-class device");
    // The catalog's answer is the script's: by default valid and signed with the pin.
    assert_eq!(f.catalog(CAT), Ok(Catalog { status: Ok(()), signer_thumbprint: Some(PIN.into()) }));
    let unsigned = Catalog { status: Err("TRUST_E_NOSIGNATURE".into()), signer_thumbprint: None };
    f.machine.catalog = unsigned.clone();
    assert_eq!(f.catalog(CAT), Ok(unsigned));
    assert_eq!(f.log.first(), Some(&Call::Observe("vdd", vec![])));
    assert_eq!(f.log.last(), Some(&Call::Observe("catalog", vec![CAT.into()])));
}

#[test]
#[rustfmt::skip]
fn a_scripted_answer_or_failure_touches_only_its_call_and_never_root() {
    let err = || SystemError("access denied".into());
    let mut f = with_driver();
    let root = f.machine.root.clone();
    // Scripted: the certificate appears since the preflight (CRYPT_E_EXISTS), and Windows asks for a restart (3010).
    (f.machine.trust_appears, f.machine.vdd_restart) = (true, true);
    assert_eq!(f.add_trust(CAT, PIN), Ok(TrustEntry::Exists));
    assert!(f.machine.trusted_publisher.contains(PIN) && !f.machine.trust_appears, "another party's entry is there now");
    assert!(f.install_vdd_package(INF).is_err(), "no device with the hardware ID");
    f.create_vdd_dir().unwrap();
    f.write_vdd_settings(XML).unwrap();
    f.create_vdd_device(INF).unwrap();
    assert!(f.install_vdd_package(INF).unwrap().restart);
    // Each new method set to fail returns its error, is logged and changes nothing.
    let calls: [fn(&mut Fake) -> SysResult<()>; 11] = [
        |f| f.vdd().map(drop), |f| f.catalog(CAT).map(drop), |f| f.add_trust(CAT, PIN).map(drop), |f| f.remove_trust(PIN),
        |f| f.create_vdd_dir(), |f| f.write_vdd_settings(XML), |f| f.create_vdd_device(INF).map(drop),
        |f| f.install_vdd_package(INF).map(drop), |f| f.remove_vdd_device(NODE).map(drop),
        |f| f.delete_vdd_package("oem0.inf").map(drop), |f| f.remove_vdd_settings().map(drop),
    ];
    let before = f.machine.clone();
    for call in calls {
        let logged = f.log.len();
        f.fail(|_| true, err());
        assert_eq!(call(&mut f), Err(err()));
        assert_eq!((&f.machine, f.log.len()), (&before, logged + 1));
    }
    // A failure fails only the call it matches, once.
    f.fail(|c| matches!(c, Call::Step(Step::DeleteVddPackage { .. })), err());
    assert_eq!(f.remove_vdd_device(NODE), Ok(Deleted::AtRestart), "pnputil's 3010");
    assert_eq!(f.delete_vdd_package("oem0.inf"), Err(err()));
    assert_eq!(f.delete_vdd_package("oem0.inf"), Ok(Deleted::AtRestart));
    // A folder that is a reparse point is left with its file, and the answer isn't an error (issue #1712).
    f.machine.reparse(SETTINGS_DIR);
    f.remove_trust(PIN).unwrap();
    f.create_vdd_device(INF).unwrap();
    let before = f.machine.clone();
    assert_eq!(f.remove_vdd_settings(), Ok(Deleted::Done));
    // What Windows refuses fails too, with nothing changed.
    assert!(f.create_vdd_dir().is_err(), "exists");
    assert!(f.install_vdd_package(INF).is_err(), "the catalog's signer isn't a trusted publisher");
    assert!(f.add_trust(CAT, &"0".repeat(40)).is_err(), "not the catalog's signer");
    assert!(f.add_trust(r"C:\src\mttvdd.cat", PIN).is_err() && f.create_vdd_device(r"C:\src\MttVDD.inf").is_err(), "no file");
    assert!(f.remove_vdd_device(r"ROOT\DISPLAY\0001").is_err() && f.delete_vdd_package("oem0.inf").is_err(), "not found");
    assert_eq!(f.machine, before);
    assert_eq!(f.machine.root, root, "no method changes Root");
}
