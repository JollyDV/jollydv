//! Every pin and name in `vdd.rs` against its value written out here, the question's seven lines
//! byte for byte, and `-JdvdArgs` refuses `--display-mode`.

use std::time::Duration;

use jdv_platform_win_setup::args::{self, ArgsError};
use jdv_platform_win_setup::{names, vdd};

fn is_hex(s: &str, len: usize, upper: bool) -> bool {
    let digit =
        |c: char| c.is_ascii_digit() || (c.is_ascii_hexdigit() && c.is_ascii_uppercase() == upper);
    s.len() == len && s.chars().all(digit)
}

#[test]
fn the_release_and_its_zip_are_the_pinned_ones() {
    assert_eq!(vdd::RELEASE, "25.7.23");
    #[rustfmt::skip]
    assert_eq!(vdd::UPSTREAM_ZIP_SHA256, "a701f2272e9fcf382849b24f913c6dd07597b3b1116525f2e90182f019609154");
}

#[test]
fn the_four_files_are_the_pinned_ones_in_order() {
    #[rustfmt::skip]
    let want = [
        ("MttVDD.inf", "550d211fe481e74dfe3f9d724ed78be48b3a9113405965d683d9373e8d672f5d"),
        ("MttVDD.dll", "c9ca837f57a98fbd43bc416a7f535a95843626e7759eaf85cf0cd7ce334dbb05"),
        ("mttvdd.cat", "08a0093fc9b2e32b287a6f8a77ca4de0a31830d29fc33d2b13a918dc859468f6"),
        ("vdd_settings.xml", "edb2501d6d5da17f66d15d4b97a6f4a3f0d8963165ac4a6a6259d95118288020"),
    ];
    assert_eq!(vdd::FILES.map(|f| (f.name, f.sha256)), want);
    assert_eq!(vdd::FILES, [vdd::INF, vdd::DLL, vdd::CAT, vdd::SETTINGS]);
}

#[test]
fn the_licence_file_is_the_pinned_one() {
    assert_eq!(vdd::LICENSE.name, "virtual-display-driver-LICENSE.txt");
    #[rustfmt::skip]
    assert_eq!(vdd::LICENSE.sha256, "c2285c867ddc9b88f43b4f8fa2c77a9eec66207166c1217b37353a2ccd62ac03");
}

#[test]
fn every_hash_is_well_formed_and_distinct() {
    let mut hashes = vdd::FILES.map(|f| f.sha256).to_vec();
    hashes.extend([vdd::LICENSE.sha256, vdd::UPSTREAM_ZIP_SHA256]);
    for h in &hashes {
        assert!(is_hex(h, 64, false), "{h}");
    }
    hashes.sort_unstable();
    hashes.dedup();
    assert_eq!(hashes.len(), 6);
}

#[test]
fn the_signers_thumbprint_is_the_pinned_one() {
    assert_eq!(
        vdd::SIGNER_THUMBPRINT,
        "3CF8CF26D8BA266C3A483AB7D26D4A818E317D76"
    );
    // The manifest's form: 40 upper-case hex digits.
    assert!(is_hex(vdd::SIGNER_THUMBPRINT, 40, true));
}

#[test]
fn the_device_and_folder_names_are_the_pinned_ones() {
    assert_eq!(vdd::HARDWARE_ID, r"Root\MttVDD");
    assert_eq!(vdd::SETTINGS_DIR, r"C:\VirtualDisplayDriver");
    assert_eq!(
        vdd::SETTINGS_FILE,
        r"C:\VirtualDisplayDriver\vdd_settings.xml"
    );
    let joined = format!(r"{}\{}", vdd::SETTINGS_DIR, vdd::SETTINGS.name);
    assert_eq!(vdd::SETTINGS_FILE, joined);
    assert_eq!(vdd::INF_ORIGINAL_NAME, "mttvdd.inf");
    assert_eq!(vdd::INF.name.to_ascii_lowercase(), vdd::INF_ORIGINAL_NAME);
}

#[test]
fn the_start_wait_and_the_mode_are_the_pinned_ones() {
    assert_eq!(vdd::DEVICE_START_WAIT, Duration::from_secs(60));
    assert_eq!(vdd::MODE, "1920x1080");
    assert_eq!(vdd::DISPLAY_MODE_ARG, "--display-mode");
}

#[test]
fn the_question_is_its_seven_lines_exactly() {
    #[rustfmt::skip]
    let want = [
        "Virtual display (optional, for a host without a GPU): Windows runs this console at 800 x 600. JollyDV can run it at 1920 x 1080 with the Virtual Display Driver 25.7.23 (VirtualDrivers/Virtual-Display-Driver, MIT), shipped in this zip and checked against its pinned SHA-256.",
        "The driver is signed by SignPath Foundation, not by Microsoft. Windows installs it without asking only if SignPath Foundation's certificate is in this machine's Trusted Publishers store (LocalMachine\\TrustedPublisher), so JollyDV would add it there.",
        "What that means: Windows on this machine, for every account, then installs any driver package signed with that certificate without asking first, whichever project it comes from. The certificate is issued to SignPath Foundation, which signs for open-source projects, not to the driver's authors.",
        "The certificate comes from the shipped driver catalog's own signature, never from the network: CN=SignPath Foundation, thumbprint 3CF8CF26D8BA266C3A483AB7D26D4A818E317D76. Nothing is added to the Root store.",
        "The driver's control pipe accepts commands from every local account, so the virtual display suits hosts where only administrators sign in.",
        "Uninstalling removes the driver, and the certificate if JollyDV added it. Change the answer later with install.ps1 -VirtualDisplay Trust or Off.",
        "Add SignPath Foundation's certificate and install the virtual display? [y/N]",
    ];
    assert_eq!(vdd::QUESTION, want);
}

#[test]
fn the_question_holds_the_constants_it_names() {
    let thumbprint = format!("thumbprint {}.", vdd::SIGNER_THUMBPRINT);
    assert!(vdd::QUESTION[3].contains(&thumbprint));
    let release = format!("Virtual Display Driver {} (", vdd::RELEASE);
    assert!(vdd::QUESTION[0].contains(&release));
    let mode = vdd::MODE.replace('x', " x ");
    assert!(vdd::QUESTION[0].contains(&format!("at {mode} with")));
    for line in vdd::QUESTION {
        assert!(!line.contains(['\n', '\r', '\t']), "{line:?}");
        assert_eq!(line.trim(), line);
    }
}

#[test]
fn the_not_offered_line_names_the_adapter() {
    assert_eq!(
        vdd::not_offered("Example GPU"),
        "Virtual display: not offered, because this machine has a display adapter other than the Basic Display \
         Adapter (Example GPU)."
    );
}

#[test]
fn jdvd_args_may_not_carry_the_display_mode() {
    assert!(names::FORBIDDEN_JDVD_ARGS.contains(&vdd::DISPLAY_MODE_ARG));
    assert!(names::FORBIDDEN_JDVD_ARGS.contains(&"--display-mode"));
    for s in ["--display-mode 1920x1080", "--display-mode=1920x1080"] {
        let err = args::parse_jdvd_args(s).unwrap_err();
        assert!(matches!(&err, ArgsError::Token { .. }), "{s:?}: {err:?}");
        assert!(err.to_string().contains("--display-mode"), "{err}");
    }
}
