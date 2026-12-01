//! The probe's damage check (PA-10): a small window of the probe's
//! own is moved across the output while it is duplicated, and each acquired frame's metadata is counted.
//!
//! The window is a `STATIC` control made a top-most pop-up on the thread the probe attached to the input desktop; it
//! is destroyed on every path.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use super::dxgi::{TIMEOUT_MS, create, find, hr};
use super::{Damage, Failure, Meta, VirtualScreen};
use crate::launch::code_of;

/// Duplicates output `output` of adapter `adapter` for `frames` calls of `AcquireNextFrame`, moving the window 8 px
/// before each, and counts each acquired frame's rectangles and pointer data.
pub(super) fn damage(adapter: usize, output: usize, frames: u32) -> Result<Damage, Failure> {
    let (adapter, output) = find(adapter, output)?;
    let (device, _) = create(Some(&adapter), D3D_DRIVER_TYPE_UNKNOWN)?;
    // SAFETY: `output` is live; the call returns a plain struct.
    let r = unsafe { output.GetDesc() }
        .map_err(hr("GetDesc"))?
        .DesktopCoordinates;
    let screen = i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
    // SAFETY: `output` and `device` are live; the duplication is released on return.
    let dupl = unsafe { output.DuplicateOutput(&device) }.map_err(hr("DuplicateOutput"))?;
    let window = Window::new(r.left + 40, r.top + 40)?;
    let mut damage = Damage {
        cursor: Some(cursor()),
        ..Damage::default()
    };
    for i in 0..frames {
        window.step(i);
        let (mut info, mut resource) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
        // SAFETY: `dupl` is live; `info` and `resource` are live values the call writes.
        match unsafe { dupl.AcquireNextFrame(TIMEOUT_MS, &mut info, &mut resource) } {
            Ok(()) => {}
            Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
            Err(error) => return Err(hr("AcquireNextFrame")(error)),
        }
        drop(resource);
        let read = metadata(&dupl, info.TotalMetadataBufferSize);
        // SAFETY: `dupl` holds the frame acquired above, whose resource is released already.
        unsafe { dupl.ReleaseFrame() }.map_err(hr("ReleaseFrame"))?;
        let (dirty, moves) = read?;
        let area = dirty
            .iter()
            .map(|d| i64::from(d.right - d.left) * i64::from(d.bottom - d.top));
        damage.count(&Meta {
            update: info.AccumulatedFrames > 0 || info.LastPresentTime != 0,
            dirty: u32::try_from(dirty.len()).unwrap_or(u32::MAX),
            dirty_area: area.sum(),
            moves,
            coalesced: info.RectsCoalesced.as_bool(),
            pointer: info.LastMouseUpdateTime != 0,
            shape: info.PointerShapeBufferSize > 0,
            screen,
        });
    }
    Ok(damage)
}

/// The acquired frame's dirty rectangles and its count of move rectangles, read into buffers of the frame's
/// `TotalMetadataBufferSize`, which holds each of the two lists.
fn metadata(dupl: &IDXGIOutputDuplication, total: u32) -> Result<(Vec<RECT>, u32), Failure> {
    if total == 0 {
        return Ok((Vec::new(), 0));
    }
    let (size, mut need) = (total as usize, 0);
    let mut moves =
        vec![DXGI_OUTDUPL_MOVE_RECT::default(); size.div_ceil(size_of::<DXGI_OUTDUPL_MOVE_RECT>())];
    // SAFETY: `moves` holds at least `total` writable bytes; `need` is a live u32 the call writes.
    unsafe { dupl.GetFrameMoveRects(total, moves.as_mut_ptr(), &mut need) }
        .map_err(hr("GetFrameMoveRects"))?;
    let moved = need as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>();
    let mut dirty = vec![RECT::default(); size.div_ceil(size_of::<RECT>())];
    // SAFETY: as above, for `dirty`.
    unsafe { dupl.GetFrameDirtyRects(total, dirty.as_mut_ptr(), &mut need) }
        .map_err(hr("GetFrameDirtyRects"))?;
    dirty.truncate(need as usize / size_of::<RECT>());
    Ok((dirty, u32::try_from(moved).unwrap_or(u32::MAX)))
}

/// `CURSORINFO.flags`: 0 hidden, `CURSOR_SHOWING` (1), `CURSOR_SUPPRESSED` (2).
fn cursor() -> Result<u32, Failure> {
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..CURSORINFO::default()
    };
    // SAFETY: `info` is a live CURSORINFO with its size set, which the call writes.
    unsafe { GetCursorInfo(&mut info) }.map_err(|e| Failure {
        call: "GetCursorInfo",
        code: code_of(&e),
    })?;
    Ok(info.flags.0)
}

/// `SS_NOTIFY` (Microsoft, "Static Control Styles"): without it a static control is transparent to the mouse, and a
/// mouse move over it goes to no window of this thread.
const SS_NOTIFY: WINDOW_STYLE = WINDOW_STYLE(0x100);

/// The probe's moving window, destroyed when dropped. PA-12's check holds one too (`follow`), and PA-23's puts one
/// over the virtual screen (`gdi::input_unattached`); the agent's `capture-damage` moves one.
pub struct Window {
    hwnd: HWND,
    origin: (i32, i32),
}

impl Window {
    pub fn new(x: i32, y: i32) -> Result<Self, Failure> {
        Self::sized(x, y, (240, 160), WINDOW_STYLE(0))
    }

    /// A window over the whole virtual screen that takes mouse moves, for a thread that is not on the input desktop.
    pub(super) fn over(screen: VirtualScreen) -> Result<Self, Failure> {
        let size = (screen.width, screen.height);
        Self::sized(screen.left, screen.top, size, SS_NOTIFY)
    }

    fn sized(x: i32, y: i32, (w, h): (i32, i32), more: WINDOW_STYLE) -> Result<Self, Failure> {
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let style = WS_POPUP | WS_VISIBLE | WS_BORDER | more;
        // SAFETY: the class and title are NUL-terminated literals; no parent, menu, instance or parameter.
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                w!("STATIC"),
                w!("JollyDV probe"),
                style,
                x,
                y,
                w,
                h,
                None,
                None,
                None,
                None,
            )
        }
        .map_err(|e| Failure {
            call: "CreateWindowExW",
            code: code_of(&e),
        })?;
        pump();
        Ok(Self {
            hwnd,
            origin: (x, y),
        })
    }

    /// Moves the window to the `i`th of 40 places 8 px apart, then handles the thread's messages so it is drawn.
    pub fn step(&self, i: u32) {
        let x = self.origin.0 + i32::try_from(i % 40).unwrap_or(0) * 8;
        let flags = SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
        // SAFETY: `hwnd` is this thread's live window. A failed move only leaves less damage, which the line shows.
        let _ =
            unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, self.origin.1, 0, 0, flags) };
        pump();
    }
}

impl Window {
    /// Whether a mouse move within 1 px of `at`, in screen pixels, reaches this thread's queue within `wait`.
    pub(super) fn saw(&self, at: (i32, i32), wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        loop {
            if pump_for(Some(at)) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: `hwnd` is this thread's live window, destroyed once, here.
        let _ = unsafe { DestroyWindow(self.hwnd) };
        pump();
    }
}

/// Handles every message queued for the calling thread.
fn pump() {
    pump_for(None);
}

/// [`pump`], and whether one of the messages was a mouse move whose point is within 1 px of `at` on each axis.
fn pump_for(at: Option<(i32, i32)>) -> bool {
    let (mut msg, mut seen) = (MSG::default(), false);
    // SAFETY: `msg` is a live MSG the call writes; each message is translated and dispatched as read.
    while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
        let near = |(x, y): (i32, i32)| x.abs_diff(msg.pt.x) <= 1 && y.abs_diff(msg.pt.y) <= 1;
        seen |= msg.message == WM_MOUSEMOVE && at.is_some_and(near);
        // SAFETY: as above.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    seen
}
