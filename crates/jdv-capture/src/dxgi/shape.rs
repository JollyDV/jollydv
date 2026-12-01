//! The pointer's shape and position from a frame (gate PA-10).
//!
//! `Info`, `Pointer` and `update` make no OS call and are tested on every target. The Win32 part,
//! `win`, reads a new shape while the frame is held, and returns a failing call's `HRESULT` as it
//! is, with the call, for the recovery table (`recovery::on`).

use super::pointer::{Cursor, ShapeError, position};

/// What one frame says about the pointer: the fields of `DXGI_OUTDUPL_FRAME_INFO` the pointer
/// reads, and the shape read while the frame was held.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Info {
    /// Zero when the frame has no pointer update: `top_left` and `visible` then say nothing.
    pub last_mouse_update_time: i64,
    /// Where the shape's top-left corner is drawn on the output: not the hot spot.
    pub top_left: (i32, i32),
    /// Whether a pointer separate from the image is visible.
    pub visible: bool,
    /// `None` when `PointerShapeBufferSize` was zero: the frame has no new shape. Otherwise the
    /// new shape through `pointer::shape`, or why that refused it.
    pub shape: Option<Result<Cursor, ShapeError>>,
}

/// The pointer as one duplication's frames have reported it so far: [`update`] over each
/// frame's [`Info`], from `Pointer::default()` for a new duplication.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Pointer {
    /// The last shape a frame announced that `pointer::shape` could read.
    pub shape: Option<Cursor>,
    /// The last pointer update's top-left corner and visibility; `None` before the first.
    seen: Option<((i32, i32), bool)>,
}

/// Where the pointer is, which is what the caller does about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// No frame has had a pointer update yet.
    Unknown,
    /// A separate pointer is visible, its hot spot here on the output: the caller draws it.
    At(i32, i32),
    /// A separate pointer that is not visible now.
    Hidden,
    /// The pointer is already in the image: the caller draws none.
    Drawn,
}

impl Pointer {
    /// Where the pointer is now. A frame reports a pointer drawn into the image and a hidden
    /// one the same way: no separate pointer is visible (Microsoft, "Desktop Duplication API").
    /// They are told apart by whether this duplication has given a shape that could be read,
    /// which is how a separate pointer arrives (PA-10): with none so far it is `Drawn`. The
    /// caller draws no pointer for either.
    pub fn place(&self) -> Place {
        match (self.seen, &self.shape) {
            (None, _) => Place::Unknown,
            (Some((corner, true)), shape) => {
                let (x, y) = position(corner, shape.as_ref().map_or((0, 0), |s| s.hot));
                Place::At(x, y)
            }
            (Some((_, false)), Some(_)) => Place::Hidden,
            (Some((_, false)), None) => Place::Drawn,
        }
    }
}

/// The pointer after a frame that said `info`. A frame with no new shape keeps the last one,
/// and so does a shape `pointer::shape` refused; one with no pointer update keeps the last position and
/// visibility.
pub fn update(state: &mut Pointer, info: &Info) {
    if let Some(Ok(cursor)) = &info.shape {
        state.shape = Some(cursor.clone());
    }
    if info.last_mouse_update_time != 0 {
        state.seen = Some((info.top_left, info.visible));
    }
}

#[cfg(windows)]
mod win {
    use windows::Win32::Graphics::Dxgi::*;

    use super::*;
    use crate::dxgi::device::Duplication;
    use crate::dxgi::pointer::{Kind, shape};
    use crate::dxgi::{Failure, frame::list, recovery::Call};

    impl Duplication {
        /// What the held frame says about the pointer: `info`'s fields and, when its
        /// `PointerShapeBufferSize` is non-zero, the new shape, read into a buffer of that size
        /// with one retry on `MORE_DATA`. Only a failing call is a failure: a shape
        /// that `pointer::shape` refuses, or whose type is none of the three, is in the `Info`.
        pub(in crate::dxgi) fn pointer(
            &self,
            info: &DXGI_OUTDUPL_FRAME_INFO,
        ) -> Result<Info, Failure> {
            let (dupl, size) = (&self.dupl, info.PointerShapeBufferSize);
            let mut said = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
            let get = |size, out: *mut u8, need: &mut u32| {
                // SAFETY: `dupl` is live and holds a frame; `list` gives `out`, a buffer of at
                // least `size` writable bytes, and a live `need`; `said` is a live struct the
                // call writes.
                let got = unsafe { dupl.GetFramePointerShape(size, out.cast(), need, &mut said) };
                got.map_err(|error| error.code().0)
            };
            let bytes = list(Call::GetFramePointerShape, size, false, get)?;
            let read = || {
                let kind = match DXGI_OUTDUPL_POINTER_SHAPE_TYPE(said.Type.cast_signed()) {
                    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME => Kind::Monochrome,
                    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR => Kind::Colour,
                    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR => Kind::MaskedColour,
                    _ => return Err(ShapeError::Type),
                };
                // A hot spot left of the shape or above it is not documented: read as its edge.
                let hot = [said.HotSpot.x, said.HotSpot.y].map(|c| u32::try_from(c).unwrap_or(0));
                let (w, h, pitch) = (said.Width, said.Height, said.Pitch);
                shape(kind, w, h, pitch, &bytes, (hot[0], hot[1]))
            };
            let at = info.PointerPosition;
            Ok(Info {
                last_mouse_update_time: info.LastMouseUpdateTime,
                top_left: (at.Position.x, at.Position.y),
                visible: at.Visible.as_bool(),
                shape: (size != 0).then(read),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor(hot: (u32, u32)) -> Cursor {
        Cursor {
            width: 1,
            height: 1,
            hot,
            rgba: vec![255; 4],
        }
    }

    /// A frame with a pointer update: the corner, the visibility and the new shape, if any.
    fn frame(top_left: (i32, i32), visible: bool, shape: Option<(u32, u32)>) -> Info {
        Info {
            last_mouse_update_time: 1,
            top_left,
            visible,
            shape: shape.map(|hot| Ok(cursor(hot))),
        }
    }

    #[test]
    fn a_zero_shape_size_keeps_the_last_shape() {
        let mut state = Pointer::default();
        update(&mut state, &frame((0, 0), true, Some((3, 7))));
        assert_eq!(state.shape, Some(cursor((3, 7))));
        // `PointerShapeBufferSize` was zero: the frame moves the pointer and has no new shape.
        update(&mut state, &frame((5, 5), true, None));
        assert_eq!(state.shape, Some(cursor((3, 7))));
        // A shape `pointer::shape` refused keeps the last one too, and the next good one replaces it.
        let refused = Info {
            shape: Some(Err(ShapeError::Short)),
            ..frame((5, 5), true, None)
        };
        update(&mut state, &refused);
        assert_eq!(state.shape, Some(cursor((3, 7))));
        update(&mut state, &frame((5, 5), true, Some((1, 1))));
        assert_eq!(state.shape, Some(cursor((1, 1))));
    }

    #[test]
    fn a_zero_update_time_keeps_the_last_position() {
        let mut state = Pointer::default();
        assert_eq!(state.place(), Place::Unknown);
        update(&mut state, &frame((100, 200), true, Some((3, 7))));
        // The hot spot's position, not the corner the frame gives.
        assert_eq!(state.place(), Place::At(103, 207));
        // `LastMouseUpdateTime` is zero: the frame's position and visibility are not read.
        let stale = Info {
            last_mouse_update_time: 0,
            ..frame((9, 9), false, None)
        };
        update(&mut state, &stale);
        assert_eq!(state.place(), Place::At(103, 207));
        update(&mut state, &frame((-5, -2), true, None));
        assert_eq!(state.place(), Place::At(-2, 5));
    }

    #[test]
    fn a_pointer_already_in_the_image_is_drawn() {
        let mut state = Pointer::default();
        // No separate pointer is visible and no shape has been given: it is in the image.
        update(&mut state, &frame((0, 0), false, None));
        assert_eq!(state.place(), Place::Drawn);
        // A visible pointer whose shape has not arrived is at the corner the frame gives.
        update(&mut state, &frame((4, 6), true, None));
        assert_eq!(state.place(), Place::At(4, 6));
        // Once a shape has been given the pointer is a separate one: not visible is hidden.
        update(&mut state, &frame((0, 0), false, Some((1, 1))));
        assert_eq!(state.place(), Place::Hidden);
    }
}
