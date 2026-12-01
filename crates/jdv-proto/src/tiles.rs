//! Fixed binary body of the `tile` message (spec/protocol.md §5). Little endian. `tile_ack` is CBOR
//! and lives in the control schemas.

use crate::media::{BodyError, Reader};

/// Limit on the whole body, on the payload and on the decompressed `w*h*4` bytes (§5).
pub const MAX_TILE_BYTES: usize = 1 << 20;

/// Encoding 1: zstd over raw BGRA, row-major.
pub const ENCODING_ZSTD_BGRA: u8 = 1;

/// Bytes before the payload.
pub const TILE_FIXED: usize = 8 + 8 + 2 + 2 * 4 + 1;

/// A `tile` body; `payload` is the zstd stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile<'a> {
    pub tile_seq: u64,
    pub frame_seq: u64,
    pub monitor_id: u16,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub encoding: u8,
    pub payload: &'a [u8],
}

impl Tile<'_> {
    /// Decompressed size a client must see: `w*h*4`.
    pub fn raw_len(&self) -> usize {
        usize::from(self.w) * usize::from(self.h) * 4
    }

    fn check(&self) -> Result<(), BodyError> {
        if self.encoding != ENCODING_ZSTD_BGRA
            || self.raw_len() > MAX_TILE_BYTES
            || TILE_FIXED + self.payload.len() > MAX_TILE_BYTES
        {
            return Err(BodyError::BadValue);
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, BodyError> {
        self.check()?;
        let mut b = Vec::with_capacity(TILE_FIXED + self.payload.len());
        b.extend_from_slice(&self.tile_seq.to_le_bytes());
        b.extend_from_slice(&self.frame_seq.to_le_bytes());
        b.extend_from_slice(&self.monitor_id.to_le_bytes());
        for v in [self.x, self.y, self.w, self.h] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.push(self.encoding);
        b.extend_from_slice(self.payload);
        Ok(b)
    }
}

impl<'a> Tile<'a> {
    pub fn decode(body: &'a [u8]) -> Result<Tile<'a>, BodyError> {
        if body.len() > MAX_TILE_BYTES {
            return Err(BodyError::BadValue);
        }
        let mut r = Reader(body);
        let t = Tile {
            tile_seq: r.u64()?,
            frame_seq: r.u64()?,
            monitor_id: r.u16()?,
            x: r.u16()?,
            y: r.u16()?,
            w: r.u16()?,
            h: r.u16()?,
            encoding: r.u8()?,
            payload: r.0,
        };
        t.check()?;
        Ok(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn vector(s: &str) -> Vec<u8> {
        s.split_whitespace()
            .map(|h| u8::from_str_radix(h, 16).unwrap())
            .collect()
    }

    fn golden() -> Tile<'static> {
        Tile {
            tile_seq: 258,
            frame_seq: 7,
            monitor_id: 1,
            x: 0x10,
            y: 0x20,
            w: 0x30,
            h: 0x40,
            encoding: 1,
            payload: &[0xDE, 0xAD, 0xBE, 0xEF],
        }
    }

    #[test]
    fn golden_round_trip() {
        let bytes = vector(include_str!("../tests/vectors/body_tile.hex"));
        assert_eq!(Tile::decode(&bytes).unwrap(), golden());
        assert_eq!(golden().encode().unwrap(), bytes);
    }

    #[test]
    fn empty_payload_round_trips() {
        let t = Tile {
            payload: &[],
            ..golden()
        };
        let b = t.encode().unwrap();
        assert_eq!(b.len(), TILE_FIXED);
        assert_eq!(Tile::decode(&b).unwrap(), t);
    }

    #[test]
    fn refuses_short() {
        let good = golden().encode().unwrap();
        for n in 0..TILE_FIXED {
            assert_eq!(Tile::decode(&good[..n]), Err(BodyError::Short));
        }
    }

    #[test]
    fn refuses_bad_encoding() {
        for e in [0u8, 2, 255] {
            let t = Tile {
                encoding: e,
                ..golden()
            };
            assert_eq!(t.encode(), Err(BodyError::BadValue));
            let mut b = golden().encode().unwrap();
            b[26] = e;
            assert_eq!(Tile::decode(&b), Err(BodyError::BadValue));
        }
    }

    #[test]
    fn refuses_oversize_rectangle() {
        // 1024*257*4 = 1 MiB + 4 KiB; 1024*256*4 is exactly 1 MiB and fine.
        let big = Tile {
            w: 1024,
            h: 257,
            ..golden()
        };
        assert_eq!(big.encode(), Err(BodyError::BadValue));
        let mut b = golden().encode().unwrap();
        b[22..24].copy_from_slice(&1024u16.to_le_bytes());
        b[24..26].copy_from_slice(&257u16.to_le_bytes());
        assert_eq!(Tile::decode(&b), Err(BodyError::BadValue));
        let max = Tile {
            w: 1024,
            h: 256,
            ..golden()
        };
        assert!(Tile::decode(&max.encode().unwrap()).is_ok());
    }

    #[test]
    fn refuses_oversize_payload() {
        let p = vec![0u8; MAX_TILE_BYTES - TILE_FIXED];
        let t = Tile {
            payload: &p,
            ..golden()
        };
        assert!(Tile::decode(&t.encode().unwrap()).is_ok());
        let p = vec![0u8; MAX_TILE_BYTES - TILE_FIXED + 1];
        let t = Tile {
            payload: &p,
            ..golden()
        };
        assert_eq!(t.encode(), Err(BodyError::BadValue));
        let mut b = golden().encode().unwrap();
        b.resize(MAX_TILE_BYTES + 1, 0);
        assert_eq!(Tile::decode(&b), Err(BodyError::BadValue));
    }

    proptest! {
        #[test]
        fn decoder_never_panics(b in proptest::collection::vec(any::<u8>(), 0..256)) {
            if let Ok(t) = Tile::decode(&b) {
                prop_assert_eq!(t.encode().unwrap(), b);
            }
        }

        #[test]
        fn round_trip(
            (s, f, m, x, y) in (any::<u64>(), any::<u64>(), any::<u16>(), any::<u16>(), any::<u16>()),
            w in 0u16..=1024, h in 0u16..=256,
            p in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            let t = Tile { tile_seq: s, frame_seq: f, monitor_id: m, x, y, w, h, encoding: 1, payload: &p };
            let b = t.encode().unwrap();
            prop_assert_eq!(Tile::decode(&b).unwrap(), t);
        }
    }
}
