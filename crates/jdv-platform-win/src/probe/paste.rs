//! The probe's pastes (PA-50 and PA-48).
//!
//! A paste finds its target's top-level window on the calling thread's desktop, which the probe has attached to the
//! input one, before it writes, so a missing target leaves the clipboard alone. It then writes its text
//! through [`clip::write`] under the close asked, clicks the middle of the window's caption bar with one `SendInput`
//! (never its client area, where a console's QuickEdit mode would take the click as a selection), sends Ctrl+V as
//! scan codes, waits and reads back what a read-back can see: Notepad's `Edit` child, a classic console's visible
//! window. Terminal and the logon box answer `unknown`. The console the read attaches to is freed on every path.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, GENERIC_READ, GENERIC_WRITE, HANDLE, HWND, LPARAM, RECT, SetLastError,
    WIN32_ERROR, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Console::{
    AttachConsole, CONSOLE_SCREEN_BUFFER_INFO, COORD, FreeConsole, GetConsoleScreenBufferInfo,
    ReadConsoleOutputCharacterW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use super::clip::{self, fail, last};
use super::gdi::virtual_screen;
use super::{Arrived, Close, Code, Failure, On, Pasted, Target, to_absolute};

/// Left Ctrl's and V's scan codes (set 1).
const CTRL: u16 = 0x1D;
const V: u16 = 0x2F;
/// The wait between the click and the keys, so the click's activation is done before they are routed.
const FRONT: Duration = Duration::from_millis(100);
/// The wait between Ctrl+V and the read-back.
const SETTLE: Duration = Duration::from_millis(500);
/// `SendMessageTimeoutW`'s bound on each of Notepad's messages, in milliseconds.
const READ_FOR: u32 = 1000;

/// A target whose window isn't there.
const MISSING: Pasted = Pasted {
    found: false,
    sent: 0,
    arrived: Arrived::Unknown(None),
};

/// Pastes `text`, written under `close`, into `target` and reads it back where it can.
pub(super) fn paste(target: Target, text: &str, close: Close) -> Result<Pasted, Failure> {
    let Some((class, title)) = window_of(target) else {
        return logon(text, close);
    };
    let Some(window) = find(None, class, title)? else {
        return Ok(MISSING);
    };
    clip::write(On::Default, text, close)?;
    let clicked = click(window)?;
    thread::sleep(FRONT);
    let sent = clicked + send(&ctrl_v())?;
    thread::sleep(SETTLE);
    let read = match target {
        Target::Notepad => notepad(window),
        Target::ConhostCmd | Target::ConhostVt => console(window),
        Target::Terminal | Target::Logon => {
            let arrived = Arrived::Unknown(None);
            return Ok(Pasted {
                found: true,
                sent,
                arrived,
            });
        }
    };
    let arrived = match read {
        Ok(read) if read.contains(text) => Arrived::Yes,
        Ok(_) => Arrived::No,
        Err(failure) => Arrived::Unknown(Some(failure)),
    };
    Ok(Pasted {
        found: true,
        sent,
        arrived,
    })
}

/// The class and title (null for any) of `target`'s window; `None` for the logon box, which has none of its own.
fn window_of(target: Target) -> Option<(PCWSTR, PCWSTR)> {
    let console = w!("ConsoleWindowClass");
    match target {
        Target::Notepad => Some((w!("Notepad"), PCWSTR::null())),
        Target::Terminal => Some((w!("CASCADIA_HOSTING_WINDOW_CLASS"), PCWSTR::null())),
        Target::ConhostCmd => Some((console, w!("jdv-probe cmd"))),
        Target::ConhostVt => Some((console, w!("jdv-probe vt"))),
        Target::Logon => None,
    }
}

/// At the logon screen: Ctrl+V to whatever has the focus, its text written on Winlogon; `found` when there is a
/// foreground window.
fn logon(text: &str, close: Close) -> Result<Pasted, Failure> {
    // SAFETY: a call with no arguments.
    if unsafe { GetForegroundWindow() }.is_invalid() {
        return Ok(MISSING);
    }
    clip::write(On::Winlogon, text, close)?;
    let sent = send(&ctrl_v())?;
    let arrived = Arrived::Unknown(None);
    Ok(Pasted {
        found: true,
        sent,
        arrived,
    })
}

/// `FindWindowExW` among `parent`'s children (the desktop's top-level windows for `None`): `None` when there is no
/// such window, which leaves the last error clear.
fn find(parent: Option<HWND>, class: PCWSTR, title: PCWSTR) -> Result<Option<HWND>, Failure> {
    // SAFETY: `SetLastError` takes a value; the class and title are NUL-terminated literals or null.
    let found = unsafe {
        SetLastError(WIN32_ERROR(0));
        FindWindowExW(parent, None, class, title)
    };
    match found {
        Ok(window) => Ok(Some(window)),
        Err(error) if error.code().is_ok() => Ok(None),
        Err(error) => Err(fail("FindWindowExW")(error)),
    }
}

/// One `SendInput` click, down and up, in the middle of `window`'s caption bar: its top edge plus half of
/// `SM_CYCAPTION`. `--key-repeat` clicks its test window so.
pub(super) fn click(window: HWND) -> Result<u32, Failure> {
    let mut rect = RECT::default();
    // SAFETY: `rect` is a live RECT the call writes.
    unsafe { GetWindowRect(window, &raw mut rect) }.map_err(fail("GetWindowRect"))?;
    // SAFETY: the call takes an index and no pointer.
    let caption = unsafe { GetSystemMetrics(SM_CYCAPTION) };
    let point = (
        rect.left + (rect.right - rect.left) / 2,
        rect.top + caption / 2,
    );
    let (dx, dy) = to_absolute(point, virtual_screen()?);
    let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    let button = |press| {
        let mi = MOUSEINPUT {
            dx,
            dy,
            dwFlags: flags | press,
            ..Default::default()
        };
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi },
        }
    };
    send(&[button(MOUSEEVENTF_LEFTDOWN), button(MOUSEEVENTF_LEFTUP)])
}

/// Ctrl+V as scan codes, released in reverse.
fn ctrl_v() -> [INPUT; 4] {
    let key = |scan, up: bool| {
        let release = if up {
            KEYEVENTF_KEYUP
        } else {
            KEYBD_EVENT_FLAGS(0)
        };
        let ki = KEYBDINPUT {
            wScan: scan,
            dwFlags: KEYEVENTF_SCANCODE | release,
            ..Default::default()
        };
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki },
        }
    };
    [
        key(CTRL, false),
        key(V, false),
        key(V, true),
        key(CTRL, true),
    ]
}

/// `SendInput`'s count of the events it inserted; none inserted is its failure.
pub(super) fn send(inputs: &[INPUT]) -> Result<u32, Failure> {
    // SAFETY: live INPUTs, each typed as the union member it fills, of the size given.
    match unsafe { SendInput(inputs, size_of::<INPUT>() as i32) } {
        0 => Err(last("SendInput")),
        sent => Ok(sent),
    }
}

/// Notepad's text: its `Edit` child's, by `WM_GETTEXT`.
fn notepad(window: HWND) -> Result<String, Failure> {
    let edit = find(Some(window), w!("Edit"), PCWSTR::null())?;
    let code = Code::Win32(ERROR_FILE_NOT_FOUND.0);
    let edit = edit.ok_or(Failure {
        call: "FindWindowExW",
        code,
    })?;
    let len = message(edit, WM_GETTEXTLENGTH, 0, std::ptr::null_mut())?;
    let mut units = vec![0u16; len + 1];
    let got = message(edit, WM_GETTEXT, units.len(), units.as_mut_ptr())?;
    Ok(String::from_utf16_lossy(&units[..got.min(len)]))
}

/// `SendMessageTimeoutW` with [`READ_FOR`]: the message's result, or the call's failure (a timeout among them).
fn message(window: HWND, msg: u32, units: usize, buffer: *mut u16) -> Result<usize, Failure> {
    let mut result = 0;
    let (wparam, lparam) = (WPARAM(units), LPARAM(buffer as isize));
    let flags = SMTO_ABORTIFHUNG;
    // SAFETY: `buffer` is null or holds `units` writable units, which the system copies the text into for the call
    // only; `result` is a live usize the call writes.
    let sent = unsafe {
        SendMessageTimeoutW(
            window,
            msg,
            wparam,
            lparam,
            flags,
            READ_FOR,
            Some(&raw mut result),
        )
    };
    if sent.0 == 0 {
        return Err(last("SendMessageTimeoutW"));
    }
    Ok(result)
}

/// The probe attached to another process's console until dropped, then detached.
struct Attached;

impl Drop for Attached {
    fn drop(&mut self) {
        // SAFETY: a call with no arguments; it detaches the process from the console `AttachConsole` gave it.
        let _ = unsafe { FreeConsole() };
    }
}

/// A classic console's visible window, its rows run together: the probe leaves its own console, if it has one (its
/// lines go down a pipe), attaches to the window's process's and reads it through `CONOUT$`.
fn console(window: HWND) -> Result<String, Failure> {
    let mut pid = 0;
    // SAFETY: `pid` is a live u32 the call writes; a window that is gone gives 0.
    if unsafe { GetWindowThreadProcessId(window, Some(&raw mut pid)) } == 0 {
        return Err(last("GetWindowThreadProcessId"));
    }
    // SAFETY: a call with no arguments; `AttachConsole` needs the process to have no console, and fails if it has.
    let _ = unsafe { FreeConsole() };
    // SAFETY: a process id; on success the attachment is released by `_attached`.
    unsafe { AttachConsole(pid) }.map_err(fail("AttachConsole"))?;
    let _attached = Attached;
    let access = (GENERIC_READ | GENERIC_WRITE).0;
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
    // SAFETY: a NUL-terminated literal, no security attributes and no template.
    let out = unsafe {
        let flags = FILE_FLAGS_AND_ATTRIBUTES(0);
        CreateFileW(
            w!("CONOUT$"),
            access,
            share,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    };
    // SAFETY: the call succeeded, so the handle is new and ours alone; declared after `_attached`, it is closed
    // before the console is freed.
    let out = unsafe { OwnedHandle::from_raw_handle(out.map_err(fail("CreateFileW"))?.0) };
    let handle = HANDLE(out.as_raw_handle());
    let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
    // SAFETY: `handle` is the console's live screen buffer; `info` is a live struct the call writes.
    unsafe { GetConsoleScreenBufferInfo(handle, &raw mut info) }
        .map_err(fail("GetConsoleScreenBufferInfo"))?;
    let rows = i32::from(info.srWindow.Bottom) - i32::from(info.srWindow.Top) + 1;
    let len = usize::try_from(i32::from(info.dwSize.X) * rows).unwrap_or(0);
    let (mut units, mut read) = (vec![0u16; len], 0);
    let from = COORD {
        X: 0,
        Y: info.srWindow.Top,
    };
    // SAFETY: `units` is a live buffer of the length the call is given; `read` is a live u32 the call writes.
    unsafe { ReadConsoleOutputCharacterW(handle, &mut units, from, &raw mut read) }
        .map_err(fail("ReadConsoleOutputCharacterW"))?;
    units.truncate(read as usize);
    Ok(String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On Windows only: a console so titled isn't open on a test runner, so it is not found, nothing is sent
    /// and the clipboard isn't written.
    #[test]
    fn a_missing_target_is_not_found() {
        let pasted = paste(Target::ConhostVt, "jdv-probe-clip-test", Close::Plain);
        assert_eq!(pasted, Ok(MISSING));
    }
}
