//! The manifest's text form and its bounds, and the virtual display's
//! records.

use jdv_platform_win_setup::manifest::{Manifest, ManifestError, Record};
use jdv_platform_win_setup::vdd;

const PF: &str = r"C:\Program Files";
const PD: &str = r"C:\ProgramData";

fn every_kind() -> Manifest {
    Manifest {
        records: vec![
            Record::Build {
                version: "0.2.0".into(),
                commit: "0123abc".into(),
            },
            Record::Dir(r"C:\Program Files\JollyDV".into()),
            Record::File(r"C:\Program Files\JollyDV\jdvd.exe".into()),
            Record::Dir(r"C:\Program Files\JollyDV\web".into()),
            Record::File(r"C:\Program Files\JollyDV\web\index.html".into()),
            Record::Dir(r"C:\ProgramData\JollyDV".into()),
            Record::Service("jdvd".into()),
            Record::Rule("jollydv-tcp-8443-in".into()),
            Record::Key("JollyDV".into()),
            Record::OpenH264 {
                on: true,
                sha256: Some("ab".repeat(32)),
            },
            Record::OpenH264 {
                on: false,
                sha256: None,
            },
            Record::RemoteAddress("198.51.100.0/24,2001:db8::/32".into()),
            Record::JdvdArgs("--log-level debug".into()),
            Record::JdvdArgs(String::new()),
        ],
    }
}

fn parse(text: &str) -> Result<Manifest, ManifestError> {
    Manifest::parse(text, PF, PD)
}

/// The error for a manifest of the header and `line`, which is line 2.
fn refusal(line: &str) -> String {
    let err = parse(&format!("jdv-setup-manifest\t1\n{line}\n")).expect_err(line);
    assert!(
        matches!(err, ManifestError::Parse { line: 2, .. }),
        "{err:?}"
    );
    let text = err.to_string();
    assert!(text.contains("line 2"), "{text}");
    text
}

#[test]
fn every_record_kind_round_trips() {
    let m = every_kind();
    let text = m.to_text().unwrap();
    assert!(text.starts_with("jdv-setup-manifest\t1\n"), "{text}");
    assert_eq!(text.lines().count(), 1 + m.records.len());
    assert_eq!(parse(&text).unwrap(), m);
}

#[test]
fn a_field_holding_a_tab_cr_or_lf_is_refused_at_write() {
    for bad in ["a\tb", "a\rb", "a\nb"] {
        let m = Manifest {
            records: vec![Record::JdvdArgs(bad.into())],
        };
        assert!(
            matches!(m.to_text(), Err(ManifestError::Write { .. })),
            "{bad:?}"
        );
    }
}

#[test]
fn an_unknown_version_is_refused_naming_line_1() {
    let err = parse("jdv-setup-manifest\t2\nservice\tjdvd\n").unwrap_err();
    assert!(
        matches!(err, ManifestError::Parse { line: 1, .. }),
        "{err:?}"
    );
    assert!(err.to_string().contains("line 1"), "{err}");
    assert!(parse("").is_err());
    assert!(parse("other\t1\n").is_err());
}

#[test]
fn an_unknown_kind_is_refused_naming_the_line() {
    assert!(refusal("registry\tjdv").contains("registry"));
}

#[test]
fn a_short_line_is_refused_naming_the_line() {
    refusal("file");
    refusal("build\t0.2.0");
    refusal("service\tjdvd\textra");
}

#[test]
fn dot_dot_inside_the_install_directory_is_refused() {
    refusal(r"file	C:\Program Files\JollyDV\..\other\x.exe");
    refusal(r"file	C:\Program Files\JollyDV\web\..\..\x.exe");
    refusal(r"file	C:\Program Files\JollyDV/../x.exe");
    refusal(r"file	C:\Program Files\JollyDV\.\x.exe");
}

#[test]
fn a_sibling_directory_is_refused() {
    refusal(r"dir	C:\Program Files\JollyDV-other");
    refusal(r"file	C:\Program Files\JollyDV-other\x.exe");
    refusal(r"file	C:\ProgramData\JollyDVx\x.pem");
    refusal(r"dir	C:\Program Files");
}

#[test]
fn a_stream_name_is_refused() {
    refusal(r"file	C:\Program Files\JollyDV\jdvd.exe:Zone.Identifier");
    refusal(r"file	C:\Program Files\JollyDV\jdvd.exe::$DATA");
}

#[test]
fn a_relative_path_is_refused() {
    refusal(r"file	jdv\jdvd.exe");
    refusal(r"file	\Program Files\JollyDV\jdvd.exe");
    refusal(r"file	C:Program Files\JollyDV\jdvd.exe");
    refusal(r"file	\\server\share\jdv\jdvd.exe");
}

#[test]
fn another_drive_is_refused() {
    refusal(r"file	D:\Program Files\JollyDV\jdvd.exe");
}

#[test]
fn a_different_service_rule_or_key_name_is_refused() {
    refusal("service\tsshd");
    refusal("rule\tjollydv-tcp-22-in");
    refusal("key\tother");
}

#[test]
fn mixed_case_is_accepted() {
    let text = "jdv-setup-manifest\t1\n\
                file\tc:\\PROGRAM FILES\\JOLLYdv\\JdvD.exe\n\
                dir\tC:\\programdata\\jollyDV\n";
    let m = parse(text).unwrap();
    assert_eq!(m.records.len(), 2);
}

/// #1354: Unicode upper-casing maps `ﬁ` (U+FB01) to `FI`, `ı` (U+0131) to `I` and `ſ` (U+017F)
/// to `S`, so `C:\Program ﬁles` matched `C:\Program Files` though NTFS holds them as different directories. Only ASCII
/// letters fold.
#[test]
fn a_non_ascii_look_alike_of_a_directory_is_refused() {
    refusal("file\tC:\\Program \u{FB01}les\\JollyDV\\x.exe");
    refusal("file\tC:\\Program F\u{131}les\\JollyDV\\x.exe");
    refusal("file\tC:\\Program File\u{17F}\\JollyDV\\x.exe");
}

/// #1354: a NUL or other control character would cut the path short as a wide string.
#[test]
fn a_control_character_in_a_path_is_refused() {
    refusal("file\tC:\\Program Files\\JollyDV\\jdvd.exe\u{0}x");
    refusal("file\tC:\\Program Files\\JollyDV\\a\u{1F}b");
}

/// The virtual display's records, as a `trust` install and then a change to Off make them.
fn vdd_records() -> Vec<Record> {
    let cert = |added| Record::VddCert {
        thumbprint: vdd::SIGNER_THUMBPRINT.into(),
        added,
    };
    vec![
        Record::Vdd {
            trust: true,
            catalog_sha256: Some(vdd::CAT.sha256.into()),
        },
        cert(true),
        cert(false),
        Record::VddDir(vdd::SETTINGS_DIR.into()),
        Record::VddFile(vdd::SETTINGS_FILE.into()),
        Record::VddDevice(r"ROOT\DISPLAY\0000".into()),
        Record::VddPackage("oem13.inf".into()),
        Record::Vdd {
            trust: false,
            catalog_sha256: None,
        },
    ]
}

#[test]
fn each_vdd_record_round_trips_as_its_tab_separated_line() {
    let m = Manifest {
        records: vdd_records(),
    };
    let text = m.to_text().unwrap();
    let want = "jdv-setup-manifest\t1\n\
                vdd\ttrust\t08a0093fc9b2e32b287a6f8a77ca4de0a31830d29fc33d2b13a918dc859468f6\n\
                vdd-cert\t3CF8CF26D8BA266C3A483AB7D26D4A818E317D76\tadded\n\
                vdd-cert\t3CF8CF26D8BA266C3A483AB7D26D4A818E317D76\tfound\n\
                vdd-dir\tC:\\VirtualDisplayDriver\n\
                vdd-file\tC:\\VirtualDisplayDriver\\vdd_settings.xml\n\
                vdd-device\tROOT\\DISPLAY\\0000\n\
                vdd-package\toem13.inf\n\
                vdd\toff\n";
    assert_eq!(text, want);
    assert_eq!(parse(&text).unwrap(), m);
    // Beside the installer's other records, in one manifest.
    let mut all = every_kind();
    all.records.extend(vdd_records());
    assert_eq!(parse(&all.to_text().unwrap()).unwrap(), all);
}

#[test]
fn a_manifest_of_the_older_records_alone_parses_as_before() {
    let text = "jdv-setup-manifest\t1\n\
                build\t0.2.0\t0123abc\n\
                dir\tC:\\Program Files\\JollyDV\n\
                file\tC:\\Program Files\\JollyDV\\jdvd.exe\n\
                service\tjdvd\n\
                openh264\tno\n";
    let want = vec![
        Record::Build {
            version: "0.2.0".into(),
            commit: "0123abc".into(),
        },
        Record::Dir(r"C:\Program Files\JollyDV".into()),
        Record::File(r"C:\Program Files\JollyDV\jdvd.exe".into()),
        Record::Service("jdvd".into()),
        Record::OpenH264 {
            on: false,
            sha256: None,
        },
    ];
    assert_eq!(parse(text).unwrap().records, want);
    let text = every_kind().to_text().unwrap();
    assert!(!text.contains("vdd"), "{text}");
    assert_eq!(parse(&text).unwrap(), every_kind());
}

#[test]
fn a_vdd_choice_other_than_trust_with_its_hash_or_off_alone_is_refused() {
    let sha = vdd::CAT.sha256;
    refusal("vdd");
    refusal("vdd\tmaybe");
    refusal("vdd\tTrust\t0000");
    refusal("vdd\ttrust");
    refusal(&format!("vdd\toff\t{sha}"));
    assert!(refusal(&format!("vdd\ttrust\t{sha}\textra")).contains("vdd"));
}

#[test]
fn a_thumbprint_that_isnt_40_upper_case_hex_digits_is_refused() {
    let t = vdd::SIGNER_THUMBPRINT;
    assert!(refusal(&format!("vdd-cert\t{}\tadded", t.to_lowercase())).contains("40 upper-case"));
    refusal(&format!("vdd-cert\t{}\tadded", &t[1..]));
    refusal(&format!("vdd-cert\t{t}0\tfound"));
    refusal(&format!("vdd-cert\tG{}\tfound", &t[1..]));
    refusal(&format!("vdd-cert\t {}\tadded", &t[1..]));
    refusal("vdd-cert\t\tadded");
    refusal(&format!("vdd-cert\t{t}"));
    refusal(&format!("vdd-cert\t{t}\tremoved"));
    refusal(&format!("vdd-cert\t{t}\tadded\textra"));
}

#[test]
fn an_instance_id_that_isnt_root_display_and_four_digits_is_refused() {
    assert!(refusal(r"vdd-device	ROOT\DISPLAY\000").contains(r"ROOT\DISPLAY\"));
    refusal(r"vdd-device	ROOT\DISPLAY\00000");
    refusal(r"vdd-device	ROOT\DISPLAY\000A");
    refusal("vdd-device\tROOT\\DISPLAY\\000\u{661}");
    refusal(r"vdd-device	ROOT\DISPLAY\0000\x");
    refusal(r"vdd-device	root\display\0000");
    refusal(r"vdd-device	ROOT\MTTVDD\0000");
    refusal(r"vdd-device	PCI\VEN_1234\0000");
    refusal("vdd-device\t");
    refusal("vdd-device");
}

#[test]
fn a_published_name_that_isnt_oem_digits_inf_is_refused() {
    assert!(refusal("vdd-package\tmttvdd.inf").contains("oem"));
    refusal("vdd-package\toem.inf");
    refusal("vdd-package\toem1x.inf");
    refusal("vdd-package\toem13");
    refusal("vdd-package\toem13.inf.bak");
    refusal("vdd-package\tOEM13.INF");
    refusal("vdd-package\t..\\oem13.inf");
    refusal("vdd-package\toem13.inf /force");
    refusal("vdd-package\toem13.inf\textra");
}

/// The folder and the file are exactly vdd.rs' two paths after the canonical comparison. Three
/// named cases first: `..`, a stream name and another drive.
#[test]
fn a_vdd_dir_or_vdd_file_other_than_the_two_paths_is_refused() {
    for kind in ["vdd-dir", "vdd-file"] {
        let refused = |path: &str| refusal(&format!("{kind}\t{path}"));
        assert!(refused(r"C:\VirtualDisplayDriver\..\x").contains(".."));
        assert!(refused(r"C:\VirtualDisplayDriver:s").contains("stream"));
        assert!(refused(r"C:\VirtualDisplayDriver\vdd_settings.xml::$DATA").contains("stream"));
        assert!(refused(r"D:\VirtualDisplayDriver").contains(kind));
        refused(r"D:\VirtualDisplayDriver\vdd_settings.xml");
        refused(r"C:\VirtualDisplayDriver\");
        refused(r"C:\VirtualDisplayDriver\.\vdd_settings.xml");
        refused(r"C:\VirtualDisplayDriverX");
        refused(r"C:\VirtualDisplayDriver\sub");
        refused(r"C:\VirtualDisplayDriver\vdd_settings.xml\x");
        refused(r"C:\x\VirtualDisplayDriver");
        refused(r"C:\Program Files\JollyDV");
        refused(r"VirtualDisplayDriver");
        refused(r"\\?\C:\VirtualDisplayDriver");
    }
    // Each kind takes its own path only.
    refusal(r"vdd-dir	C:\VirtualDisplayDriver\vdd_settings.xml");
    refusal(r"vdd-file	C:\VirtualDisplayDriver");
    refusal("vdd-dir");
    refusal("vdd-dir\tC:\\VirtualDisplayDriver\textra");
    // The `file` and `dir` records keep their bounds: the folder is outside both directories.
    refusal(r"dir	C:\VirtualDisplayDriver");
    refusal(r"file	C:\VirtualDisplayDriver\vdd_settings.xml");
}

#[test]
fn the_two_vdd_paths_compare_as_the_other_paths_do() {
    let text = "jdv-setup-manifest\t1\n\
                vdd-dir\tc:\\virtualdisplaydriver\n\
                vdd-file\tC:/VIRTUALDISPLAYDRIVER/Vdd_Settings.XML\n";
    let want = vec![
        Record::VddDir(r"c:\virtualdisplaydriver".into()),
        Record::VddFile("C:/VIRTUALDISPLAYDRIVER/Vdd_Settings.XML".into()),
    ];
    assert_eq!(parse(text).unwrap().records, want);
}
