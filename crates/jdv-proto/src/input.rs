//! Fixed binary bodies of the input messages (spec/protocol.md §5): `key`, `pointer_move`,
//! `pointer_button`, `wheel` and `touch`. Little endian. Only the layout and the field ranges
//! are checked here; jdvd checks that `monitor_id` exists, the coordinates and the `code` table.

use crate::media::{BodyError, Reader};

pub use crate::keycodes::{KEY_CODES, evdev_for};

/// Longest `code` in a `key` body, in bytes.
pub const MAX_CODE_LEN: u8 = 32;
/// Highest `button`: 0 primary, 1 middle, 2 secondary, 3–7 extra.
pub const MAX_BUTTON: u8 = 7;

/// `mods` bits of a `key` body; bits 6 and 7 must be 0.
pub const MOD_SHIFT: u8 = 1 << 0;
pub const MOD_CONTROL: u8 = 1 << 1;
pub const MOD_ALT: u8 = 1 << 2;
pub const MOD_META: u8 = 1 << 3;
pub const MOD_ALT_GRAPH: u8 = 1 << 4;
pub const MOD_CAPS_LOCK: u8 = 1 << 5;
const MODS_MAX: u8 = (1 << 6) - 1;

fn at_most(v: u8, max: u8) -> Result<u8, BodyError> {
    (v <= max).then_some(v).ok_or(BodyError::BadValue)
}

fn pressed(v: u8) -> Result<bool, BodyError> {
    Ok(at_most(v, 1)? == 1)
}

/// The W3C `WheelEvent.deltaMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelMode {
    Pixel = 0,
    Line = 1,
    Page = 2,
}

impl WheelMode {
    pub fn from_u8(v: u8) -> Result<WheelMode, BodyError> {
        use WheelMode::*;
        Ok([Pixel, Line, Page][usize::from(at_most(v, 2)?)])
    }
}

/// Phase of a `touch` body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    Start = 0,
    Move = 1,
    End = 2,
    Cancel = 3,
}

impl TouchPhase {
    pub fn from_u8(v: u8) -> Result<TouchPhase, BodyError> {
        use TouchPhase::*;
        Ok([Start, Move, End, Cancel][usize::from(at_most(v, 3)?)])
    }
}

/// A `key` body; `code` is a W3C `KeyboardEvent.code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key<'a> {
    pub monitor_id: u16,
    pub pressed: bool,
    pub mods: u8,
    pub code: &'a str,
}

impl<'a> Key<'a> {
    pub fn encode(&self) -> Result<Vec<u8>, BodyError> {
        let len = u8::try_from(self.code.len()).map_err(|_| BodyError::BadValue)?;
        let mut b = self.monitor_id.to_le_bytes().to_vec();
        b.push(u8::from(self.pressed));
        b.push(at_most(self.mods, MODS_MAX)?);
        b.push(at_most(len, MAX_CODE_LEN)?);
        b.extend_from_slice(self.code.as_bytes());
        Ok(b)
    }

    pub fn decode(body: &'a [u8]) -> Result<Key<'a>, BodyError> {
        let mut r = Reader(body);
        let monitor_id = r.u16()?;
        let pressed = pressed(r.u8()?)?;
        let mods = at_most(r.u8()?, MODS_MAX)?;
        let len = at_most(r.u8()?, MAX_CODE_LEN)?;
        let code = std::str::from_utf8(r.take(len.into())?).map_err(|_| BodyError::BadValue)?;
        r.end()?;
        Ok(Key {
            monitor_id,
            pressed,
            mods,
            code,
        })
    }
}

/// A `pointer_move` body, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerMove {
    pub monitor_id: u16,
    pub x: i32,
    pub y: i32,
}

impl PointerMove {
    pub fn encode(&self) -> Result<Vec<u8>, BodyError> {
        let mut b = self.monitor_id.to_le_bytes().to_vec();
        b.extend(self.x.to_le_bytes());
        b.extend(self.y.to_le_bytes());
        Ok(b)
    }

    pub fn decode(body: &[u8]) -> Result<PointerMove, BodyError> {
        let mut r = Reader(body);
        let m = PointerMove {
            monitor_id: r.u16()?,
            x: r.i32()?,
            y: r.i32()?,
        };
        r.end()?;
        Ok(m)
    }
}

/// A `pointer_button` body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerButton {
    pub monitor_id: u16,
    pub button: u8,
    pub pressed: bool,
    pub x: i32,
    pub y: i32,
}

impl PointerButton {
    pub fn encode(&self) -> Result<Vec<u8>, BodyError> {
        let mut b = self.monitor_id.to_le_bytes().to_vec();
        b.push(at_most(self.button, MAX_BUTTON)?);
        b.push(u8::from(self.pressed));
        b.extend(self.x.to_le_bytes());
        b.extend(self.y.to_le_bytes());
        Ok(b)
    }

    pub fn decode(body: &[u8]) -> Result<PointerButton, BodyError> {
        let mut r = Reader(body);
        let p = PointerButton {
            monitor_id: r.u16()?,
            button: at_most(r.u8()?, MAX_BUTTON)?,
            pressed: pressed(r.u8()?)?,
            x: r.i32()?,
            y: r.i32()?,
        };
        r.end()?;
        Ok(p)
    }
}

/// A `wheel` body; the deltas are in `mode`'s units, times 120.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wheel {
    pub monitor_id: u16,
    pub dx: i32,
    pub dy: i32,
    pub mode: WheelMode,
}

impl Wheel {
    pub fn encode(&self) -> Result<Vec<u8>, BodyError> {
        let mut b = self.monitor_id.to_le_bytes().to_vec();
        b.extend(self.dx.to_le_bytes());
        b.extend(self.dy.to_le_bytes());
        b.push(self.mode as u8);
        Ok(b)
    }

    pub fn decode(body: &[u8]) -> Result<Wheel, BodyError> {
        let mut r = Reader(body);
        let w = Wheel {
            monitor_id: r.u16()?,
            dx: r.i32()?,
            dy: r.i32()?,
            mode: WheelMode::from_u8(r.u8()?)?,
        };
        r.end()?;
        Ok(w)
    }
}

/// A `touch` body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Touch {
    pub monitor_id: u16,
    pub id: u16,
    pub phase: TouchPhase,
    pub x: i32,
    pub y: i32,
}

impl Touch {
    pub fn encode(&self) -> Result<Vec<u8>, BodyError> {
        let mut b = self.monitor_id.to_le_bytes().to_vec();
        b.extend(self.id.to_le_bytes());
        b.push(self.phase as u8);
        b.extend(self.x.to_le_bytes());
        b.extend(self.y.to_le_bytes());
        Ok(b)
    }

    pub fn decode(body: &[u8]) -> Result<Touch, BodyError> {
        let mut r = Reader(body);
        let t = Touch {
            monitor_id: r.u16()?,
            id: r.u16()?,
            phase: TouchPhase::from_u8(r.u8()?)?,
            x: r.i32()?,
            y: r.i32()?,
        };
        r.end()?;
        Ok(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use BodyError::*;
    use proptest::prelude::*;

    const NAMES: [&str; 5] = ["key", "pointer_move", "pointer_button", "wheel", "touch"];

    fn file(name: &str, ext: &str) -> String {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors");
        std::fs::read_to_string(format!("{dir}/body_{name}.{ext}")).unwrap()
    }

    fn body(name: &str) -> Vec<u8> {
        let hex = file(name, "hex");
        hex.split_whitespace()
            .map(|h| u8::from_str_radix(h, 16).unwrap())
            .collect()
    }

    fn decode(name: &str, b: &[u8]) -> Result<(), BodyError> {
        match name {
            "key" => Key::decode(b).map(drop),
            "pointer_move" => PointerMove::decode(b).map(drop),
            "pointer_button" => PointerButton::decode(b).map(drop),
            "wheel" => Wheel::decode(b).map(drop),
            _ => Touch::decode(b).map(drop),
        }
    }

    fn b64(b: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in b.chunks(3) {
            let mut be = [0u8; 4];
            be[1..=c.len()].copy_from_slice(c);
            let n = u32::from_be_bytes(be);
            for i in 0..4 {
                let six = ((n >> (18 - 6 * i)) & 63) as usize;
                s.push(if i <= c.len() { A[six] as char } else { '=' });
            }
        }
        s
    }

    /// The hex decodes to `$v`, `$v` encodes to the hex, and the JSON sidecar holds exactly the
    /// base64 of the hex and `$decoded`.
    macro_rules! golden {
        ($t:ident, $name:literal, $v:expr, $decoded:literal) => {{
            let b = body($name);
            assert_eq!($t::decode(&b), Ok($v));
            assert_eq!($v.encode().unwrap(), b);
            let want = format!(
                r#"{{"type": "{}", "base64": "{}", "decoded": {}}}"#,
                $name,
                b64(&b),
                $decoded
            );
            assert_eq!(file($name, "json"), want + "\n");
        }};
    }

    #[rustfmt::skip]
    #[test]
    fn golden_vectors() {
        let key = Key { monitor_id: 0, pressed: true, mods: MOD_SHIFT | MOD_CONTROL, code: "KeyA" };
        golden!(Key, "key", key, r#"{"monitor_id": 0, "pressed": true, "mods": 3, "code": "KeyA"}"#);
        let m = PointerMove { monitor_id: 0, x: -2, y: 258 };
        golden!(PointerMove, "pointer_move", m, r#"{"monitor_id": 0, "x": -2, "y": 258}"#);
        let p = PointerButton { monitor_id: 0, button: 2, pressed: true, x: 100, y: -1 };
        golden!(PointerButton, "pointer_button", p,
            r#"{"monitor_id": 0, "button": 2, "pressed": true, "x": 100, "y": -1}"#);
        let w = Wheel { monitor_id: 0, dx: 0, dy: -120, mode: WheelMode::Line };
        golden!(Wheel, "wheel", w, r#"{"monitor_id": 0, "dx": 0, "dy": -120, "mode": 1}"#);
        let t = Touch { monitor_id: 0, id: 5, phase: TouchPhase::Move, x: 10, y: 20 };
        golden!(Touch, "touch", t, r#"{"monitor_id": 0, "id": 5, "phase": 1, "x": 10, "y": 20}"#);
    }

    #[test]
    fn refuses_short_and_trailing() {
        for name in NAMES {
            let good = body(name);
            for n in 0..good.len() {
                assert_eq!(decode(name, &good[..n]), Err(Short), "{name}, {n} bytes");
            }
            let mut long = good;
            long.push(0);
            assert_eq!(decode(name, &long), Err(Trailing), "{name}");
        }
    }

    #[test]
    fn refuses_bad_values() {
        let cases = [
            ("key", 2, 2),    // pressed
            ("key", 3, 0x40), // mods bit 6
            ("key", 3, 0x80), // mods bit 7
            ("key", 4, 33),   // code_len
            ("key", 5, 0xFF), // code not UTF-8
            ("pointer_button", 2, MAX_BUTTON + 1),
            ("pointer_button", 2, 0xFF),
            ("pointer_button", 3, 2), // pressed
            ("wheel", 10, 3),         // mode
            ("touch", 4, 4),          // phase
        ];
        for (name, at, v) in cases {
            let mut b = body(name);
            b[at] = v;
            assert_eq!(decode(name, &b), Err(BadValue), "{name}[{at}] = {v}");
        }
    }

    #[rustfmt::skip]
    #[test]
    fn encode_refuses_bad_values() {
        let long = "A".repeat(usize::from(MAX_CODE_LEN) + 1);
        let key = Key { monitor_id: 0, pressed: true, mods: MOD_CAPS_LOCK, code: &long[1..] };
        assert_eq!(Key::decode(&key.encode().unwrap()), Ok(key));
        assert_eq!(Key { code: &long, ..key }.encode(), Err(BadValue));
        assert_eq!(Key { mods: 0x40, ..key }.encode(), Err(BadValue));
        let p = PointerButton { monitor_id: 0, button: MAX_BUTTON + 1, pressed: true, x: 0, y: 0 };
        assert_eq!(p.encode(), Err(BadValue));
    }

    proptest! {
        #[test]
        fn decoders_never_panic(b in proptest::collection::vec(any::<u8>(), 0..48)) {
            if let Ok(k) = Key::decode(&b) { prop_assert_eq!(k.encode().unwrap(), b.clone()); }
            if let Ok(m) = PointerMove::decode(&b) { prop_assert_eq!(m.encode().unwrap(), b.clone()); }
            if let Ok(p) = PointerButton::decode(&b) { prop_assert_eq!(p.encode().unwrap(), b.clone()); }
            if let Ok(w) = Wheel::decode(&b) { prop_assert_eq!(w.encode().unwrap(), b.clone()); }
            if let Ok(t) = Touch::decode(&b) { prop_assert_eq!(t.encode().unwrap(), b.clone()); }
        }

        #[test]
        fn round_trips(
            (m, id, x, y) in (any::<u16>(), any::<u16>(), any::<i32>(), any::<i32>()),
            (pressed, mods, button, mode, phase) in (any::<bool>(), 0u8..64, 0u8..=7, 0u8..3, 0u8..4),
            code in "[A-Za-z0-9]{0,32}",
        ) {
            let k = Key { monitor_id: m, pressed, mods, code: &code };
            let b = k.encode().unwrap();
            prop_assert_eq!(Key::decode(&b), Ok(k));
            let p = PointerMove { monitor_id: m, x, y };
            prop_assert_eq!(PointerMove::decode(&p.encode().unwrap()), Ok(p));
            let p = PointerButton { monitor_id: m, button, pressed, x, y };
            prop_assert_eq!(PointerButton::decode(&p.encode().unwrap()), Ok(p));
            let w = Wheel { monitor_id: m, dx: x, dy: y, mode: WheelMode::from_u8(mode).unwrap() };
            prop_assert_eq!(Wheel::decode(&w.encode().unwrap()), Ok(w));
            let t = Touch { monitor_id: m, id, phase: TouchPhase::from_u8(phase).unwrap(), x, y };
            prop_assert_eq!(Touch::decode(&t.encode().unwrap()), Ok(t));
        }
    }
}
