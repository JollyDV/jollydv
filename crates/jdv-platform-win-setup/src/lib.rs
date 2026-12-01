//! jdv-setup: the Windows installer's steps
//!
//! Every install, upgrade and uninstall decision lives here, as a plan with no OS calls that Linux CI tests against
//! a fake system. `names` holds every identifier and number the installer uses, so the rename to `jollydv` changes one
//! file.
// unsafe is denied in this crate; only the `cfg(windows)` `win` module relaxes it, and every unsafe
// block there needs a // SAFETY: comment.
#![deny(unsafe_code)]

pub mod access;
pub mod args;
pub mod cli;
pub mod manifest;
pub mod names;
pub mod openh264;
pub mod plan;
pub mod remove;
pub mod system;
pub mod vdd;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod win;
