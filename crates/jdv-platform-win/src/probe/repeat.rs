//! `--key-repeat`'s Win32 half (PA-43).
//!
//! A test window of the probe's own class, top-most at a fixed place, runs on a thread of its own set to the calling
//! thread's desktop, which the probe attached to the input one. Its message loop keeps each key message as a
//! [`KeyMessage`], which `KeyWindow` gives the agent's selftest too; this check reads the
//! `WM_KEYDOWN`s of scan 0x1E (`a`). One click in the middle of its caption bar, as `--paste` clicks, must
//! make it the foreground window; when it doesn't, no key is sent. The keys go by scan code from the calling thread,
//! which also polls `GetAsyncKeyState`. Every key pressed is released on every path, and the window and its thread
//! end with the check.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::StationsAndDesktops::{GetThreadDesktop, HDESK, SetThreadDesktop};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HRESULT, PCWSTR, w};

use super::clip::fail;
use super::paste::{click, send};
use super::{Code, Failure, KeyKind, KeyMessage, Repeated};

/// `a`'s scan code (set 1), the key held.
const A: u16 = 0x1E;
/// PA-43's detach keys, `a`, `q`, `y`, `z` and `lshift`: the scan code sent and the virtual key a read takes.
#[rustfmt::skip]
const FIVE: [(u16, VIRTUAL_KEY); 5] = [(A, VK_A), (0x10, VK_Q), (0x15, VK_Y), (0x2C, VK_Z), (0x2A, VK_LSHIFT)];
/// The probe's own pacing after the click and after the key events, as `--keys`' `STEP`; no requirement rests on it.
const STEP: Duration = Duration::from_millis(100);
/// The release's poll, the table's: every 10 ms for up to 200 ms.
const POLL: Duration = Duration::from_millis(10);
const POLL_FOR: Duration = Duration::from_millis(200);
/// The test window's fixed place and size, on the primary monitor.
const AT: (i32, i32) = (100, 100);
const SIZE: (i32, i32) = (320, 200);

/// What a test window that isn't the foreground one gives: nothing was sent.
const BEHIND: Repeated = Repeated {
    foreground: false,
    downs: 0,
    first: None,
    previous: None,
    down_before: 0,
    none_after: None,
};

/// The table's `key-repeat`, `key-repeat.again` and `key-release`, with `a` held for `hold`.
pub(super) fn key_repeat(hold: Duration) -> Result<Repeated, Failure> {
    let tester = Tester::start()?;
    click(tester.window)?;
    thread::sleep(STEP);
    // SAFETY: a call with no arguments; the window it returns isn't owned.
    if unsafe { GetForegroundWindow() } != tester.window {
        return Ok(BEHIND);
    }
    // Declared after `tester`, so the keys are released before the window goes.
    let mut pressed = Pressed(Vec::new());
    pressed.down(A)?;
    thread::sleep(hold);
    let held = tester.downs();
    let first = match held.as_slice() {
        [down, repeat, ..] => Some(Duration::from_millis(
            repeat.time.wrapping_sub(down.time).into(),
        )),
        _ => None,
    };
    pressed.down(A)?;
    thread::sleep(STEP);
    // Bit 30 of `lParam`: the key was down before this message.
    let previous = tester.downs().get(held.len()).map(|m| m.previous);
    pressed.release()?;
    thread::sleep(STEP);
    for (scan, _) in FIVE {
        pressed.down(scan)?;
    }
    thread::sleep(STEP);
    let down_before = FIVE.iter().filter(|&&(_, vk)| down(vk)).count();
    pressed.release()?;
    Ok(Repeated {
        foreground: true,
        downs: u32::try_from(held.len()).unwrap_or(u32::MAX),
        first,
        previous,
        down_before: u32::try_from(down_before).unwrap_or(u32::MAX),
        none_after: none_down(),
    })
}

/// `GetAsyncKeyState`'s high bit, on the calling thread, which the probe attached to the input desktop.
fn down(vk: VIRTUAL_KEY) -> bool {
    // SAFETY: the call takes a value; a desktop the thread may not read gives 0.
    let state = unsafe { GetAsyncKeyState(i32::from(vk.0)) };
    state < 0
}

/// The time until none of the five keys reads down, polled every [`POLL`]; `None` past [`POLL_FOR`].
fn none_down() -> Option<Duration> {
    let start = Instant::now();
    loop {
        let at = start.elapsed();
        if !FIVE.iter().any(|&(_, vk)| down(vk)) {
            return Some(at);
        }
        if at >= POLL_FOR {
            return None;
        }
        thread::sleep(POLL);
    }
}

/// One key event by scan code.
fn key(scan: u16, up: bool) -> INPUT {
    let flags = if up {
        KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP
    } else {
        KEYEVENTF_SCANCODE
    };
    let ki = KEYBDINPUT {
        wScan: scan,
        dwFlags: flags,
        ..Default::default()
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    }
}

/// The scan codes this check pressed and hasn't released; dropping it releases them.
struct Pressed(Vec<u16>);

impl Pressed {
    /// One `SendInput` of `scan` down.
    fn down(&mut self, scan: u16) -> Result<(), Failure> {
        send(&[key(scan, false)])?;
        if !self.0.contains(&scan) {
            self.0.push(scan);
        }
        Ok(())
    }

    /// Every pressed key up, in one `SendInput`, as the agent releases its held keys when the input desktop changes.
    fn release(&mut self) -> Result<(), Failure> {
        let ups: Vec<INPUT> = self.0.iter().rev().map(|&scan| key(scan, true)).collect();
        if !ups.is_empty() {
            send(&ups)?;
        }
        self.0.clear();
        Ok(())
    }
}

impl Drop for Pressed {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

/// The test window's thread: its window, and each key message it read. Dropping it stops the loop, which destroys the
/// window, and joins the thread.
pub(super) struct Tester {
    pub(super) window: HWND,
    log: Arc<Mutex<Vec<KeyMessage>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Tester {
    /// Starts the thread on the calling thread's desktop, once its window is made.
    pub(super) fn start() -> Result<Self, Failure> {
        // SAFETY: the calling thread's own id; the handle needs no closing and stays open while this thread is on
        // that desktop, which it is until this returns, once the window's thread has set it (`make`) or failed.
        let desk =
            unsafe { GetThreadDesktop(GetCurrentThreadId()) }.map_err(fail("GetThreadDesktop"))?;
        let desk = desk.0 as isize;
        let (log, stop, (made, wait)) = (Arc::default(), Arc::default(), mpsc::channel());
        let (seen, until) = (Arc::clone(&log), Arc::clone(&stop));
        let thread = thread::spawn(move || serve(desk, &made, &seen, &until));
        // Made before the wait, so a failure stops and joins the thread.
        let mut tester = Self {
            window: HWND::default(),
            log,
            stop,
            thread: Some(thread),
        };
        let lost = Failure {
            call: "thread::spawn",
            code: Code::Unsupported,
        };
        tester.window = HWND(wait.recv().unwrap_or(Err(lost))? as *mut _);
        Ok(tester)
    }

    /// Every key message read so far, in order.
    pub(super) fn messages(&self) -> Vec<KeyMessage> {
        self.log.lock().map(|log| log.clone()).unwrap_or_default()
    }

    /// The `WM_KEYDOWN`s of `a`.
    fn downs(&self) -> Vec<KeyMessage> {
        let a = |m: &KeyMessage| m.kind == KeyKind::Down && u16::from(m.scan) == A && !m.extended;
        self.messages().into_iter().filter(a).collect()
    }
}

impl Drop for Tester {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

/// The window's thread: makes it, says so, and reads its messages until `stop`.
fn serve(
    desk: isize,
    made: &mpsc::Sender<Result<isize, Failure>>,
    log: &Mutex<Vec<KeyMessage>>,
    stop: &AtomicBool,
) {
    let window = match make(desk) {
        Ok(window) => window,
        Err(failure) => {
            let _ = made.send(Err(failure));
            return;
        }
    };
    let _ = made.send(Ok(window.0.0 as isize));
    let mut msg = MSG::default();
    while !stop.load(SeqCst) {
        // SAFETY: `msg` is a live MSG the call writes; each message is translated and dispatched as read.
        while unsafe { PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            let key = KeyMessage::decode(msg.message, msg.wParam.0, msg.lParam.0, msg.time);
            if let Some(key) = key
                && let Ok(mut log) = log.lock()
            {
                log.push(key);
            }
            // SAFETY: as above.
            unsafe {
                let _ = TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// The probe's window class, registered once per process.
fn class() -> PCWSTR {
    w!("JollyDV probe key-repeat")
}

/// The class's procedure: Windows' default for every message, so its caption bar takes the click, but Alt's
/// `SC_KEYMENU`, which would start a menu loop that takes the keys after it (the agent's selftest sends right Alt).
unsafe extern "system" fn procedure(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_SYSCOMMAND && wparam.0 & 0xFFF0 == SC_KEYMENU as usize {
        return LRESULT(0);
    }
    // SAFETY: the arguments Windows passed for this thread's window.
    unsafe { DefWindowProcW(window, msg, wparam, lparam) }
}

/// A window of the calling thread, destroyed when dropped.
struct Window(HWND);

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: this thread's live window, destroyed once, here.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

/// Sets the new thread to `desk` and makes the test window: top-most, with a caption bar, at [`AT`].
fn make(desk: isize) -> Result<Window, Failure> {
    // SAFETY: the calling thread's desktop, open until it joins this thread; this thread is new, with no window or
    // hook yet.
    unsafe { SetThreadDesktop(HDESK(desk as *mut _)) }.map_err(fail("SetThreadDesktop"))?;
    // SAFETY: a null name asks for the executable's module, whose handle needs no closing.
    let module = unsafe { GetModuleHandleW(PCWSTR::null()) }.map_err(fail("GetModuleHandleW"))?;
    let wndclass = WNDCLASSW {
        lpfnWndProc: Some(procedure),
        hInstance: module.into(),
        lpszClassName: class(),
        ..Default::default()
    };
    // SAFETY: `wndclass` is live for the call, its name a NUL-terminated literal and its procedure `procedure`.
    if unsafe { RegisterClassW(&raw const wndclass) } == 0 {
        let error = Error::from_thread();
        if error.code() != HRESULT::from_win32(ERROR_CLASS_ALREADY_EXISTS.0) {
            return Err(fail("RegisterClassW")(error));
        }
    }
    let style = WS_OVERLAPPED | WS_CAPTION | WS_VISIBLE;
    // SAFETY: the class registered above and a NUL-terminated title; no parent, menu or parameter.
    let made = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST,
            class(),
            w!("JollyDV probe"),
            style,
            AT.0,
            AT.1,
            SIZE.0,
            SIZE.1,
            None,
            None,
            Some(module.into()),
            None,
        )
    };
    made.map(Window).map_err(fail("CreateWindowExW"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On Windows only, injecting nothing: the window is there while its thread runs and gone once it is dropped.
    #[test]
    fn the_window_is_made_and_destroyed() {
        let tester = Tester::start().expect("the test window");
        let window = tester.window;
        // SAFETY: the call reads nothing through the handle, and gives false for one that is gone.
        assert!(unsafe { IsWindow(Some(window)) }.as_bool());
        drop(tester);
        // SAFETY: as above.
        assert!(!unsafe { IsWindow(Some(window)) }.as_bool());
    }
}
