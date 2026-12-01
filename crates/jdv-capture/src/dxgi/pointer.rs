//! Pointer shapes. No OS call: the Win32 pointer reader (`Duplication::pointer`)
//! copies `GetFramePointerShape`'s buffer and `DXGI_OUTDUPL_POINTER_SHAPE_INFO` into the plain
//! arguments here, and `shape` turns Desktop Duplication's three shape types into straight-alpha
//! RGBA with a hot spot.

/// `DXGI_OUTDUPL_POINTER_SHAPE_TYPE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 1 bpp: an AND mask over an XOR mask, so the buffer is twice the pointer's height.
    Monochrome,
    /// 32 bpp BGRA with its own alpha.
    Colour,
    /// 32 bpp BGR with a mask in the alpha byte.
    MaskedColour,
}

/// A pointer image: `width` x `height` straight-alpha RGBA, rows tightly packed, and the hot spot
/// relative to its top-left corner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub width: u32,
    pub height: u32,
    pub hot: (u32, u32),
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeError {
    /// A zero width or height (for a monochrome shape, a height under 2).
    Empty,
    /// The pitch is shorter than one row of the shape.
    Pitch,
    /// The buffer is shorter than `pitch` x `height`.
    Short,
    /// The type is none of the three. `shape` never returns it: the Win32 pointer reader, which reads the type, does.
    Type,
}

/// The shape `GetFramePointerShape` reported: `width` and `height` in pixels as the shape info
/// gives them (for `Monochrome`, `height` covers both masks), `pitch` in bytes per row.
pub fn shape(
    kind: Kind,
    width: u32,
    height: u32,
    pitch: u32,
    bytes: &[u8],
    hot: (u32, u32),
) -> Result<Cursor, ShapeError> {
    let rows = match kind {
        Kind::Monochrome => height / 2,
        Kind::Colour | Kind::MaskedColour => height,
    };
    if width == 0 || rows == 0 {
        return Err(ShapeError::Empty);
    }
    let (w, rows, pitch) = (width as usize, rows as usize, pitch as usize);
    let row_bytes = match kind {
        Kind::Monochrome => w.div_ceil(8),
        Kind::Colour | Kind::MaskedColour => w.checked_mul(4).ok_or(ShapeError::Pitch)?,
    };
    if pitch < row_bytes {
        return Err(ShapeError::Pitch);
    }
    let need = pitch
        .checked_mul(height as usize)
        .ok_or(ShapeError::Short)?;
    if bytes.len() < need {
        return Err(ShapeError::Short);
    }
    let mut rgba = Vec::with_capacity(4 * w * rows);
    for y in 0..rows {
        let row = &bytes[y * pitch..y * pitch + row_bytes];
        match kind {
            Kind::Monochrome => {
                let xor_row = &bytes[(rows + y) * pitch..(rows + y) * pitch + row_bytes];
                let bit = |r: &[u8], x: usize| r[x / 8] & (0x80 >> (x % 8)) != 0;
                for x in 0..w {
                    rgba.extend_from_slice(match (bit(row, x), bit(xor_row, x)) {
                        (false, false) => &[0, 0, 0, 255],
                        (false, true) => &[255, 255, 255, 255],
                        (true, false) => &[0, 0, 0, 0],
                        // Inverts the screen under it, which straight alpha cannot express:
                        // an approximation, shown as opaque black.
                        (true, true) => &[0, 0, 0, 255],
                    });
                }
            }
            Kind::Colour => {
                for p in row.as_chunks::<4>().0 {
                    rgba.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
                }
            }
            Kind::MaskedColour => {
                for p in row.as_chunks::<4>().0 {
                    // Mask 0: the RGB replaces the screen. Otherwise (0xFF) the RGB is XORed with
                    // the screen: 0 leaves it unchanged, so transparent; any other colour is an
                    // approximation, shown as that opaque colour.
                    let opaque = p[3] == 0 || p[..3] != [0, 0, 0];
                    rgba.extend_from_slice(&if opaque {
                        [p[2], p[1], p[0], 255]
                    } else {
                        [0, 0, 0, 0]
                    });
                }
            }
        }
    }
    Ok(Cursor {
        width,
        height: rows as u32,
        hot,
        rgba,
    })
}

/// The hot spot's position on the output from the shape's top-left corner, which is what
/// `DXGI_OUTDUPL_POINTER_POSITION` reports. Saturates at the edges of `i32`.
pub fn position(top_left: (i32, i32), hot: (u32, u32)) -> (i32, i32) {
    (
        top_left.0.saturating_add_unsigned(hot.0),
        top_left.1.saturating_add_unsigned(hot.1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const CLEAR: [u8; 4] = [0, 0, 0, 0];

    fn px(c: &Cursor, x: u32, y: u32) -> [u8; 4] {
        let i = 4 * (y * c.width + x) as usize;
        c.rgba[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn monochrome_maps_its_four_cases() {
        // 4 x 1 pointer, pitch 2 (one byte of padding), rows: AND, then XOR. Bits are MSB first.
        // Pixels: (AND, XOR) = (0,0), (0,1), (1,0), (1,1).
        let bytes = [0b0011_0000, 0xAA, 0b0101_0000, 0xAA];
        let c = shape(Kind::Monochrome, 4, 2, 2, &bytes, (1, 0)).unwrap();
        assert_eq!((c.width, c.height, c.hot), (4, 1, (1, 0)));
        assert_eq!(c.rgba.len(), 16);
        assert_eq!(px(&c, 0, 0), BLACK);
        assert_eq!(px(&c, 1, 0), WHITE);
        assert_eq!(px(&c, 2, 0), CLEAR);
        assert_eq!(px(&c, 3, 0), BLACK, "an inverting pixel is shown as black");
    }

    #[test]
    fn a_colour_shape_swaps_blue_and_red() {
        // 1 x 2, pitch 8 (4 bytes of padding per row), BGRA.
        let bytes = [10, 20, 30, 40, 9, 9, 9, 9, 1, 2, 3, 255, 9, 9, 9, 9];
        let c = shape(Kind::Colour, 1, 2, 8, &bytes, (0, 1)).unwrap();
        assert_eq!((c.width, c.height, c.hot), (1, 2, (0, 1)));
        assert_eq!(c.rgba, [30, 20, 10, 40, 3, 2, 1, 255]);
    }

    #[test]
    fn a_masked_colour_shape_is_transparent_where_it_xors_with_zero() {
        let bytes = [0, 0, 0, 0xFF];
        let c = shape(Kind::MaskedColour, 1, 1, 4, &bytes, (0, 0)).unwrap();
        assert_eq!(c.rgba, CLEAR);
    }

    #[test]
    fn a_masked_colour_shape_is_opaque_where_it_xors_with_a_colour() {
        // Pixel 0: mask 0, the opaque RGB; pixel 1: mask 0xFF with a colour, shown as that colour.
        let bytes = [10, 20, 30, 0, 40, 50, 60, 0xFF];
        let c = shape(Kind::MaskedColour, 2, 1, 8, &bytes, (0, 0)).unwrap();
        assert_eq!(px(&c, 0, 0), [30, 20, 10, 255]);
        assert_eq!(px(&c, 1, 0), [60, 50, 40, 255]);
    }

    #[test]
    fn a_short_buffer_is_an_error() {
        let short = [0u8; 7];
        for kind in [Kind::Colour, Kind::MaskedColour] {
            assert_eq!(shape(kind, 1, 2, 4, &short, (0, 0)), Err(ShapeError::Short));
        }
        assert_eq!(
            shape(Kind::Monochrome, 8, 4, 2, &short, (0, 0)),
            Err(ShapeError::Short)
        );
        // A pitch shorter than a row would read the last row past the end.
        assert_eq!(
            shape(Kind::Colour, 2, 1, 4, &[0; 8], (0, 0)),
            Err(ShapeError::Pitch)
        );
        assert_eq!(
            shape(Kind::Monochrome, 9, 2, 1, &[0; 4], (0, 0)),
            Err(ShapeError::Pitch)
        );
        // pitch x height overflows: an error, not a wrap.
        assert_eq!(
            shape(Kind::Colour, 1, u32::MAX, u32::MAX, &[0; 4], (0, 0)),
            Err(ShapeError::Short)
        );
    }

    #[test]
    fn a_zero_sized_shape_is_an_error() {
        for kind in [Kind::Monochrome, Kind::Colour, Kind::MaskedColour] {
            assert_eq!(
                shape(kind, 0, 2, 4, &[0; 8], (0, 0)),
                Err(ShapeError::Empty)
            );
            assert_eq!(
                shape(kind, 1, 0, 4, &[0; 8], (0, 0)),
                Err(ShapeError::Empty)
            );
        }
        // One monochrome row is an AND mask with no XOR mask: a height of zero once halved.
        assert_eq!(
            shape(Kind::Monochrome, 1, 1, 1, &[0; 1], (0, 0)),
            Err(ShapeError::Empty)
        );
    }

    #[test]
    fn the_position_is_the_hot_spot_not_the_corner() {
        assert_eq!(position((100, 200), (3, 7)), (103, 207));
        assert_eq!(position((-5, -2), (5, 1)), (0, -1));
        assert_eq!(position((i32::MAX, 0), (1, 0)), (i32::MAX, 0));
    }
}
