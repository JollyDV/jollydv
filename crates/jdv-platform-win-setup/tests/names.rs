//! Every name and number in `names.rs`, pinned: each is what the installer creates or sets on the host.

use std::time::Duration;

use jdv_platform_win_setup::names;

#[test]
fn service_names_are_jdvd_and_jollydv_for_windows() {
    assert_eq!(names::SERVICE_NAME, "jdvd");
    assert_eq!(names::SERVICE_DISPLAY_NAME, "JollyDV for Windows");
    assert_eq!(
        names::SERVICE_DESCRIPTION,
        "JollyDV for Windows remote desktop host"
    );
}

#[test]
fn directory_names_are_jollydv() {
    // The installer's own identifiers are JollyDV from the first release.
    assert_eq!(names::INSTALL_DIR_NAME, "JollyDV");
    assert_eq!(names::DATA_DIR_NAME, "JollyDV");
}

#[test]
fn firewall_rule_names_its_tcp_port_8443() {
    assert_eq!(names::RULE_NAME, "jollydv-tcp-8443-in");
    assert_eq!(names::RULE_GROUP, "JollyDV");
    assert_eq!(names::PORT, 8443);
    assert!(names::RULE_NAME.contains(&names::PORT.to_string()));
}

#[test]
fn uninstall_key_names_jollydv() {
    assert_eq!(names::UNINSTALL_KEY_NAME, "JollyDV");
    assert_eq!(names::UNINSTALL_DISPLAY_NAME, "JollyDV for Windows");
    assert_eq!(names::PUBLISHER, "JollyDV");
}

#[test]
fn zip_stem_names_jollydv_and_windows() {
    // Release names say Windows.
    assert_eq!(
        names::zip_stem("0.2.0"),
        "jollydv_0.2.0_windows-x64-preview"
    );
}

#[test]
fn recovery_restarts_after_2_2_and_60_seconds_and_resets_daily() {
    assert_eq!(
        names::RECOVERY_DELAYS,
        [
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(60)
        ]
    );
    assert_eq!(names::RECOVERY_RESET, Duration::from_secs(86_400));
}

#[test]
fn waits_are_30_10_and_90_seconds() {
    assert_eq!(names::STOP_WAIT, Duration::from_secs(30));
    assert_eq!(names::AGENT_EXIT_WAIT, Duration::from_secs(10));
    assert_eq!(names::START_WAIT, Duration::from_secs(90));
}

#[test]
fn forbidden_jdvd_args_hold_exactly_the_five() {
    // `--display-mode` among them: the installer sets it itself on a `trust` run.
    let mut got = names::FORBIDDEN_JDVD_ARGS.to_vec();
    got.sort_unstable();
    assert_eq!(
        got,
        [
            "--agent-path",
            "--display-mode",
            "--foreground",
            "--openh264-path",
            "--web-dir"
        ]
    );
}

#[test]
fn data_dir_arg_is_one_jdvd_parses() {
    // jdvd's own default (`jdv` under ProgramData) isn't the installer's data directory, so the service is pointed at
    // it with an argument jdvd parses.
    assert_eq!(names::DATA_DIR_ARG, Some("--data-dir"));
    let main = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../jdvd/src/main.rs");
    let text = std::fs::read_to_string(main).unwrap();
    assert!(
        text.contains("\"--data-dir\" =>"),
        "jdvd no longer parses --data-dir"
    );
}
