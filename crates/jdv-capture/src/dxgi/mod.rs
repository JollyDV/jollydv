//! Desktop Duplication. The pure parts here build and are tested on every
//! target; only the Win32 files later lines add are `cfg(windows)`.

pub mod damage;
#[cfg(windows)]
pub mod device;
pub mod frame;
pub mod pointer;
pub mod recovery;
pub mod schedule;
pub mod shape;

/// A failing call and its `HRESULT`, unchanged: the two arguments of [`recovery::on`].
pub type Failure = (recovery::Call, i32);
