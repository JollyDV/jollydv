//! Every identifier and number the installer uses.
//!
//! The installer's own identifiers (its directories, firewall rule and Uninstall key) are JollyDV from the first
//! release; the service and binaries keep `jdv` until a later rename. The product's name on the host is "JollyDV for
//! Windows" and release names say Windows.

use std::time::Duration;

/// The service's name.
pub const SERVICE_NAME: &str = "jdvd";
/// The service's display name.
pub const SERVICE_DISPLAY_NAME: &str = "JollyDV for Windows";
/// The service's description.
pub const SERVICE_DESCRIPTION: &str = "JollyDV for Windows remote desktop host";

/// The install directory's name under `%ProgramFiles%`.
pub const INSTALL_DIR_NAME: &str = "JollyDV";
/// The data directory's name under `%ProgramData%`.
pub const DATA_DIR_NAME: &str = "JollyDV";

/// The inbound firewall rule's name.
pub const RULE_NAME: &str = "jollydv-tcp-8443-in";
/// The firewall rule's group.
pub const RULE_GROUP: &str = "JollyDV";
/// The TCP port the rule opens.
pub const PORT: u16 = 8443;

/// The key's name under `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall`.
pub const UNINSTALL_KEY_NAME: &str = "JollyDV";
/// The Uninstall key's `DisplayName`, as Apps & Features shows it.
pub const UNINSTALL_DISPLAY_NAME: &str = "JollyDV for Windows";
/// The Uninstall key's `Publisher`.
pub const PUBLISHER: &str = "JollyDV";

/// The release zip's file name without `.zip`: `jollydv_<version>_windows-x64-preview`.
pub fn zip_stem(version: &str) -> String {
    format!("jollydv_{version}_windows-x64-preview")
}

/// The service's restart delays after its first, second and later failures.
pub const RECOVERY_DELAYS: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(2),
    Duration::from_secs(60),
];
/// The period after which the service's failure count resets: one day.
pub const RECOVERY_RESET: Duration = Duration::from_secs(86_400);

/// How long a stop waits for the service to report stopped.
pub const STOP_WAIT: Duration = Duration::from_secs(30);
/// How long a stop then waits for `jdv-agent.exe` processes under the install directory to exit.
pub const AGENT_EXIT_WAIT: Duration = Duration::from_secs(10);
/// How long a start waits for the service to report running; covers Defender's 60 s hold.
pub const START_WAIT: Duration = Duration::from_secs(90);

/// Arguments `-JdvdArgs` may not carry: the mode (`--foreground` serves without the service control manager) and the
/// ones the installer sets itself. The data-directory argument joins them through [`DATA_DIR_ARG`].
pub const FORBIDDEN_JDVD_ARGS: &[&str] = &[
    "--foreground",
    "--web-dir",
    "--agent-path",
    "--openh264-path",
    crate::vdd::DISPLAY_MODE_ARG,
];

/// The argument that points `jdvd` at `%ProgramData%\JollyDV`: without it `jdvd` would use its own default, `jdv`
/// under ProgramData, outside the directory the installer protects.
pub const DATA_DIR_ARG: Option<&str> = Some("--data-dir");
