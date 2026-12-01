//! The agent's platform code behind one module: the Linux
//! capture, input, socket and clock live in `linux`, so the rest of the agent stays portable.

#[cfg(unix)]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use linux::{monotonic_us, start};
#[cfg(windows)]
pub use windows::monotonic_us;
