//! XTest injection. Keys go by `KeyboardEvent.code` through
//! `jdv_proto::input::KEY_CODES` (X keycode = evdev + 8); modifiers are their own key events.

use jdv_proto::input::{WheelMode, evdev_for};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
    MOTION_NOTIFY_EVENT, Window,
};
use x11rb::protocol::xtest::fake_input;
use x11rb::rust_connection::RustConnection;

/// Wheel units (protocol: delta x120) per click: 50 px, one line, and three clicks per page.
const PIXEL_UNITS: i64 = 50 * 120;
const LINE_UNITS: i64 = 120;
const PAGE_UNITS: i64 = 40;
/// Most clicks one event may inject per axis: a peer-chosen delta must not amplify into
/// millions of X requests. Whatever is beyond the cap is dropped, not carried over.
pub const MAX_CLICKS_PER_EVENT: i32 = 20;

/// Accumulates one axis' wheel deltas into whole clicks.
#[derive(Debug, Default)]
pub struct WheelAccumulator {
    rem: i64,
}

impl WheelAccumulator {
    /// Adds `delta` (x120 units of `mode`) and returns the signed clicks due, capped.
    pub fn add(&mut self, delta: i32, mode: WheelMode) -> i32 {
        let unit = match mode {
            WheelMode::Pixel => PIXEL_UNITS,
            WheelMode::Line => LINE_UNITS,
            WheelMode::Page => PAGE_UNITS,
        };
        let total = self.rem + i64::from(delta);
        let clicks = total / unit;
        let cap = i64::from(MAX_CLICKS_PER_EVENT);
        // Past the cap the remainder is discarded so a huge delta is not replayed later.
        self.rem = if clicks.abs() > cap { 0 } else { total % unit };
        clicks.clamp(-cap, cap) as i32
    }
}

/// X core button for a protocol button (0 primary, 1 middle, 2 secondary, 3-7 extra).
pub fn x_button(button: u8) -> u8 {
    match button {
        0 => 1,
        1 => 2,
        2 => 3,
        n => n + 5, // 3.. -> 8.. (4-7 are the wheel)
    }
}

pub struct XInjector {
    conn: RustConnection,
    root: Window,
    wheel_x: WheelAccumulator,
    wheel_y: WheelAccumulator,
}

type Res = Result<(), Box<dyn std::error::Error>>;

impl XInjector {
    /// Connects to `display` (or `$DISPLAY` when `None`).
    pub fn connect(display: Option<&str>) -> Result<Self, Box<dyn std::error::Error>> {
        let (conn, screen) = RustConnection::connect(display)?;
        let root = conn.setup().roots[screen].root;
        Ok(Self {
            conn,
            root,
            wheel_x: WheelAccumulator::default(),
            wheel_y: WheelAccumulator::default(),
        })
    }

    fn fake(&self, ty: u8, detail: u8, x: i16, y: i16) -> Res {
        fake_input(&self.conn, ty, detail, 0, self.root, x, y, 0)?;
        Ok(())
    }

    /// Presses or releases the key for a `KeyboardEvent.code`; false if the code is unknown.
    pub fn key(&self, code: &str, down: bool) -> Result<bool, Box<dyn std::error::Error>> {
        let Some(evdev) = evdev_for(code) else {
            return Ok(false);
        };
        let Ok(keycode) = u8::try_from(evdev + 8) else {
            return Ok(false);
        };
        let ty = if down {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        self.fake(ty, keycode, 0, 0)?;
        self.conn.flush()?;
        Ok(true)
    }

    pub fn motion(&self, x: i16, y: i16) -> Res {
        self.fake(MOTION_NOTIFY_EVENT, 0, x, y)?;
        self.conn.flush()?;
        Ok(())
    }

    pub fn button(&self, button: u8, down: bool) -> Res {
        let ty = if down {
            BUTTON_PRESS_EVENT
        } else {
            BUTTON_RELEASE_EVENT
        };
        self.fake(ty, x_button(button), 0, 0)?;
        self.conn.flush()?;
        Ok(())
    }

    pub fn wheel(&mut self, dx: i32, dy: i32, mode: WheelMode) -> Res {
        let cy = self.wheel_y.add(dy, mode);
        let cx = self.wheel_x.add(dx, mode);
        // Positive dy scrolls down (button 5); positive dx scrolls right (button 7).
        self.clicks(cy, 4, 5)?;
        self.clicks(cx, 6, 7)?;
        self.conn.flush()?;
        Ok(())
    }

    fn clicks(&self, n: i32, neg: u8, pos: u8) -> Res {
        let b = if n < 0 { neg } else { pos };
        for _ in 0..n.unsigned_abs() {
            self.fake(BUTTON_PRESS_EVENT, b, 0, 0)?;
            self.fake(BUTTON_RELEASE_EVENT, b, 0, 0)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use x11rb::protocol::xproto::ConnectionExt;

    #[test]
    fn code_mapping() {
        assert_eq!(evdev_for("KeyA").map(|e| e + 8), Some(38));
        assert_eq!(evdev_for("ShiftLeft").map(|e| e + 8), Some(50));
        assert_eq!(evdev_for("Bogus"), None);
        let b = [
            x_button(0),
            x_button(1),
            x_button(2),
            x_button(3),
            x_button(7),
        ];
        assert_eq!(b, [1, 2, 3, 8, 12]);
    }

    #[test]
    fn wheel_pixel_accumulates() {
        let mut a = WheelAccumulator::default();
        assert_eq!(a.add(30 * 120, WheelMode::Pixel), 0);
        assert_eq!(a.add(30 * 120, WheelMode::Pixel), 1); // 60 px: 1 click, 10 px left
        assert_eq!(a.add(40 * 120, WheelMode::Pixel), 1); // 50 px
        assert_eq!(a.add(-100 * 120, WheelMode::Pixel), -2);
    }

    #[test]
    fn wheel_line_and_page() {
        let mut a = WheelAccumulator::default();
        assert_eq!(a.add(240, WheelMode::Line), 2);
        assert_eq!(a.add(-120, WheelMode::Page), -3);
    }

    #[test]
    fn wheel_extreme_delta_is_capped() {
        let mut a = WheelAccumulator::default();
        assert_eq!(a.add(i32::MAX, WheelMode::Page), MAX_CLICKS_PER_EVENT);
        assert_eq!(a.add(0, WheelMode::Page), 0);
        assert_eq!(a.add(i32::MIN, WheelMode::Line), -MAX_CLICKS_PER_EVENT);
    }

    struct Xvfb(Child);
    impl Drop for Xvfb {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn start_xvfb(num: u32) -> Option<Xvfb> {
        let child = Command::new("Xvfb")
            .args([
                &format!(":{num}"),
                "-screen",
                "0",
                "320x240x24",
                "-noreset", // the readiness probe is the last client: without this, Xvfb resets under the test
                "-nolisten",
                "tcp",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let x = Xvfb(child);
        for _ in 0..50 {
            if RustConnection::connect(Some(&format!(":{num}"))).is_ok() {
                return Some(x);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        None
    }

    #[test]
    fn injects_against_xvfb() {
        let num = 90 + std::process::id() % 400;
        let Some(_x) = start_xvfb(num) else {
            eprintln!("skipped: no Xvfb");
            return;
        };
        let mut inj = XInjector::connect(Some(&format!(":{num}"))).unwrap();
        assert!(inj.key("KeyA", true).unwrap());
        assert!(inj.key("KeyA", false).unwrap());
        assert!(!inj.key("Bogus", true).unwrap());
        inj.motion(100, 50).unwrap();
        inj.button(0, true).unwrap();
        inj.button(0, false).unwrap();
        inj.wheel(0, 3 * 120, WheelMode::Line).unwrap();
        let q = inj.conn.query_pointer(inj.root).unwrap().reply().unwrap();
        assert_eq!((q.root_x, q.root_y), (100, 50));
    }
}
