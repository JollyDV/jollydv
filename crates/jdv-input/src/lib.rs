//! Input injection: XTest/uinput (Linux), SendInput (Windows)
// unsafe is allowed only in the capture, input and platform crates; every unsafe block needs a // SAFETY: comment.

#[cfg(unix)]
pub mod x11;

pub mod sendinput;
