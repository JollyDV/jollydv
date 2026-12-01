//! The virtual display's pins, names and question.
//!
//! Every value but `PAST_SIGNER_THUMBPRINTS` is written out again in `tests/vdd.rs`: a new upstream release changes
//! both files together. The driver's four files ship unmodified in the zip's `vdd\`, and `package/make-zip.py`
//! reads their SHA-256s from this file's text, so each hash stays a literal beside its name.

use std::time::Duration;

/// A shipped file's name and the SHA-256 of its bytes, in lowercase hex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinnedFile {
    pub name: &'static str,
    pub sha256: &'static str,
}

/// The release of `VirtualDrivers/Virtual-Display-Driver` whose files ship.
pub const RELEASE: &str = "25.7.23";
/// The SHA-256 of the release's asset, `VDD.Control.25.7.23.zip`, which holds the four files.
pub const UPSTREAM_ZIP_SHA256: &str =
    "a701f2272e9fcf382849b24f913c6dd07597b3b1116525f2e90182f019609154";

/// The driver's INF.
pub const INF: PinnedFile = PinnedFile {
    name: "MttVDD.inf",
    sha256: "550d211fe481e74dfe3f9d724ed78be48b3a9113405965d683d9373e8d672f5d",
};
/// The driver itself.
pub const DLL: PinnedFile = PinnedFile {
    name: "MttVDD.dll",
    sha256: "c9ca837f57a98fbd43bc416a7f535a95843626e7759eaf85cf0cd7ce334dbb05",
};
/// The signed catalog: its signer's certificate is the one a yes trusts, pinned by its thumbprint.
pub const CAT: PinnedFile = PinnedFile {
    name: "mttvdd.cat",
    sha256: "08a0093fc9b2e32b287a6f8a77ca4de0a31830d29fc33d2b13a918dc859468f6",
};
/// The driver's settings, written into [`SETTINGS_DIR`].
pub const SETTINGS: PinnedFile = PinnedFile {
    name: "vdd_settings.xml",
    sha256: "edb2501d6d5da17f66d15d4b97a6f4a3f0d8963165ac4a6a6259d95118288020",
};
/// The four files of the release's `SignedDrivers\x86\VDD`, exactly what the zip's `vdd\` holds.
pub const FILES: [PinnedFile; 4] = [INF, DLL, CAT, SETTINGS];
/// Upstream's MIT `LICENSE` at the release's commit, under its name in the zip's `licenses\`.
pub const LICENSE: PinnedFile = PinnedFile {
    name: "virtual-display-driver-LICENSE.txt",
    sha256: "c2285c867ddc9b88f43b4f8fa2c77a9eec66207166c1217b37353a2ccd62ac03",
};

/// The SHA-1 thumbprint of the catalog's signer, `CN=SignPath Foundation`: 40 upper-case hex digits.
pub const SIGNER_THUMBPRINT: &str = "3CF8CF26D8BA266C3A483AB7D26D4A818E317D76";
/// The signer thumbprints earlier builds pinned, none yet. A build that changes [`SIGNER_THUMBPRINT`] lists
/// the old one here: only the pin or a listed one, recorded `added`, is the installer's to remove (#1712).
pub const PAST_SIGNER_THUMBPRINTS: [&str; 0] = [];

/// The hardware ID of the driver's root-enumerated device.
pub const HARDWARE_ID: &str = r"Root\MttVDD";
/// The folder the driver reads its settings from, which the installer creates.
pub const SETTINGS_DIR: &str = r"C:\VirtualDisplayDriver";
/// [`SETTINGS`] in [`SETTINGS_DIR`].
pub const SETTINGS_FILE: &str = r"C:\VirtualDisplayDriver\vdd_settings.xml";
/// The INF's original name as a driver-store location ends, in lower case.
pub const INF_ORIGINAL_NAME: &str = "mttvdd.inf";
/// How long the driver step waits for the device to start with problem code 0.
pub const DEVICE_START_WAIT: Duration = Duration::from_secs(60);

/// The mode the installer asks for.
pub const MODE: &str = "1920x1080";
/// `jdvd`'s argument that carries [`MODE`]; the installer sets it, so `-JdvdArgs` may not.
pub const DISPLAY_MODE_ARG: &str = "--display-mode";

/// The virtual display question, one line each, the prompt last. Line 4 names [`SIGNER_THUMBPRINT`].
#[rustfmt::skip]
pub const QUESTION: [&str; 7] = [
    "Virtual display (optional, for a host without a GPU): Windows runs this console at 800 x 600. JollyDV can run it at 1920 x 1080 with the Virtual Display Driver 25.7.23 (VirtualDrivers/Virtual-Display-Driver, MIT), shipped in this zip and checked against its pinned SHA-256.",
    r"The driver is signed by SignPath Foundation, not by Microsoft. Windows installs it without asking only if SignPath Foundation's certificate is in this machine's Trusted Publishers store (LocalMachine\TrustedPublisher), so JollyDV would add it there.",
    "What that means: Windows on this machine, for every account, then installs any driver package signed with that certificate without asking first, whichever project it comes from. The certificate is issued to SignPath Foundation, which signs for open-source projects, not to the driver's authors.",
    "The certificate comes from the shipped driver catalog's own signature, never from the network: CN=SignPath Foundation, thumbprint 3CF8CF26D8BA266C3A483AB7D26D4A818E317D76. Nothing is added to the Root store.",
    "The driver's control pipe accepts commands from every local account, so the virtual display suits hosts where only administrators sign in.",
    "Uninstalling removes the driver, and the certificate if JollyDV added it. Change the answer later with install.ps1 -VirtualDisplay Trust or Off.",
    "Add SignPath Foundation's certificate and install the virtual display? [y/N]",
];

/// The line printed in place of the question on a host with another display adapter, `adapter` its name.
#[rustfmt::skip]
pub fn not_offered(adapter: &str) -> String {
    format!("Virtual display: not offered, because this machine has a display adapter other than the Basic Display Adapter ({adapter}).")
}
