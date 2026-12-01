//! Wire protocol (versioned), shared by server and tests
#![forbid(unsafe_code)]

pub mod audio;
pub mod audio_relay;
pub mod cbor;
pub mod control;
pub mod ctl;
pub mod file;
pub mod file_name;
pub mod file_quota;
pub mod file_relay;
pub mod frame;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzzing;
pub mod input;
pub mod keycodes;
pub mod local;
pub mod login;
pub mod media;
pub mod stream;
pub mod tiles;
