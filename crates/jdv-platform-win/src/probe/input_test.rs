//! The Win32 half of the agent's `--selftest input` (for its `input-pointer`, `input-key`,
//! `input-repeat` and `input-release`). It makes public the probe's own pieces: `--key-repeat`'s test window,
//! which now keeps every key message, `--keys`' reader, which now takes any virtual key, and `input`'s `GetCursorPos`.
//!
//! The window runs on a thread of its own, set to the calling thread's desktop, so the selftest's thread that injects
//! and follows the input desktop owns no window. The reader runs on a thread of its own too, attached to the
//! input desktop with every right. Both end when dropped.

use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect};

use super::clip::fail;
use super::keys::Reader;
use super::paste::click;
use super::repeat::Tester;
use super::{Failure, KeyMessage, KeyState};

/// How long a click is given to make the window the foreground one, as `--key-repeat` gives it.
const SETTLE: Duration = Duration::from_millis(100);

/// A top-most test window with a caption bar, on a thread of its own on the calling thread's desktop, that keeps
/// every `WM_KEYDOWN`, `WM_KEYUP`, `WM_SYSKEYDOWN` and `WM_SYSKEYUP` it reads. Dropping it destroys the window and
/// joins its thread.
pub struct KeyWindow(Tester);

impl KeyWindow {
    /// Makes the window on the calling thread's desktop, which the caller has attached to the input one.
    pub fn start() -> Result<Self, Failure> {
        Tester::start().map(Self)
    }

    /// One `SendInput` click in the middle of the caption bar; whether the window is then the foreground one, which
    /// it must be for the keys to reach it.
    pub fn focus(&self) -> Result<bool, Failure> {
        click(self.0.window)?;
        thread::sleep(SETTLE);
        // SAFETY: a call with no arguments; the window it returns isn't owned.
        Ok(unsafe { GetForegroundWindow() } == self.0.window)
    }

    /// The window's centre in screen pixels, from `GetWindowRect`.
    pub fn centre(&self) -> Result<(i32, i32), Failure> {
        let mut rect = RECT::default();
        // SAFETY: `rect` is a live RECT the call writes; the window is this check's, live until it is dropped.
        unsafe { GetWindowRect(self.0.window, &raw mut rect) }.map_err(fail("GetWindowRect"))?;
        Ok(((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2))
    }

    /// Every key message the window has read, in order.
    #[must_use]
    pub fn messages(&self) -> Vec<KeyMessage> {
        self.0.messages()
    }
}

/// A reader of key state on a thread of its own, attached to the input desktop with every right.
pub struct KeyReader(Reader);

impl KeyReader {
    /// Starts the thread; a refused attach is each read's failure.
    #[must_use]
    pub fn start() -> Self {
        Self(Reader::start())
    }

    /// `GetAsyncKeyState`'s high bit for `vk` and, for `VK_CAPITAL` and `VK_NUMLOCK`, `GetKeyState`'s low bit read
    /// in the foreground thread's input state (`None` when it can't be).
    pub fn read(&self, vk: u16) -> Result<KeyState, Failure> {
        self.0.read(vk)
    }
}

/// The pointer's position in screen pixels, from `GetCursorPos` on the calling thread's desktop.
pub fn cursor() -> Result<(i32, i32), Failure> {
    super::gdi::cursor()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On Windows only, injecting nothing: the window is made at `--key-repeat`'s place with no key message read,
    /// and the pointer reads, or names the call that refused it.
    #[test]
    fn the_key_window_is_made_and_destroyed() {
        let window = KeyWindow::start().expect("the test window");
        let (x, y) = window.centre().expect("its rectangle");
        assert!(x > 100 && y > 100, "{x}, {y}");
        assert!(window.messages().is_empty());
        drop(window);
        let read = cursor();
        assert!(read.is_ok() || read.is_err_and(|f| f.call == "GetCursorPos"));
    }

    /// On Windows only, sending nothing: NumLock reads up, or the read names the attach that refused it.
    #[test]
    fn the_reader_reads_numlock_or_names_the_attach() {
        match KeyReader::start().read(0x90) {
            Ok(state) => assert!(!state.down, "{state:?}"),
            Err(failure) => assert_eq!(failure.call, "OpenInputDesktop", "{failure:?}"),
        }
    }
}
