//! VP9 encoder over the system libvpx via the vendored `vpx-encode` crate.
//!
//! Realtime settings: lag 0, CBR, cpu-used 8, screen
//! content, AQ 3, 4 tile columns, row-mt, keyframes only on request, a 1 s
//! buffer and min(available, 8) threads. One frame in gives one frame out from
//! the first call. A keyframe request marks the next encode; a bitrate change
//! reconfigures libvpx in place, so the next frame is a delta frame.

use crate::h264::I420;
use std::fmt;
use vpx_encode::{Config, Encoder, EndUsage, Realtime, VideoCodecId};

/// Error from the VP9 encoder.
#[derive(Debug)]
pub enum Vp9Error {
    /// Width/height must be even and non-zero (I420 chroma subsampling).
    BadDimensions(usize, usize),
    /// The BGRA buffer was not `width * height * 4` bytes.
    BadFrameSize { expected: usize, got: usize },
    /// libvpx failed.
    Codec(String),
}

impl fmt::Display for Vp9Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadDimensions(w, h) => write!(f, "bad dimensions {w}x{h}"),
            Self::BadFrameSize { expected, got } => {
                write!(f, "bad frame size: expected {expected} bytes, got {got}")
            }
            Self::Codec(e) => write!(f, "libvpx: {e}"),
        }
    }
}

impl std::error::Error for Vp9Error {}

/// One encoded VP9 frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vp9Frame {
    pub key: bool,
    pub data: Vec<u8>,
}

/// VP9 encoder: BGRA in, VP9 frames out.
pub struct Vp9Encoder {
    width: usize,
    height: usize,
    pts: i64,
    force_keyframe: bool,
    yuv: I420,
    encoder: Encoder,
}

fn build(w: usize, h: usize, fps: u32, kbps: u32) -> Result<Encoder, Vp9Error> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let realtime = Realtime {
        lag_in_frames: 0,
        end_usage: EndUsage::Cbr,
        cpu_used: 8,
        screen_content: true,
        aq_mode: 3,
        tile_columns_log2: 2,
        row_mt: true,
        threads: threads as u32,
        keyframes_on_request: true,
        rc_buf_ms: [1000, 500, 600],
        drop_frame_thresh: 0,
    };
    let config = Config {
        width: w as u32,
        height: h as u32,
        timebase: [1, fps as i32],
        bitrate: kbps,
        codec: VideoCodecId::VP9,
    };
    Encoder::new_realtime(config, realtime).map_err(|e| Vp9Error::Codec(e.to_string()))
}

impl Vp9Encoder {
    /// Create an encoder. `bitrate_kbps` is the target in kbit/s.
    pub fn new(width: usize, height: usize, fps: u32, bitrate_kbps: u32) -> Result<Self, Vp9Error> {
        if width == 0
            || height == 0
            || !width.is_multiple_of(2)
            || !height.is_multiple_of(2)
            || fps == 0
        {
            return Err(Vp9Error::BadDimensions(width, height));
        }
        Ok(Self {
            width,
            height,
            pts: 0,
            force_keyframe: false,
            yuv: I420::new(width, height),
            encoder: build(width, height, fps, bitrate_kbps)?,
        })
    }

    /// Make the next output frame a keyframe.
    pub fn request_keyframe(&mut self) -> Result<(), Vp9Error> {
        self.force_keyframe = true;
        Ok(())
    }

    /// Change the target bitrate (kbit/s) in place; the next output frame is
    /// a delta frame.
    pub fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), Vp9Error> {
        self.encoder
            .set_bitrate(bitrate_kbps)
            .map_err(|e| Vp9Error::Codec(e.to_string()))
    }

    /// Encode one tightly packed BGRA frame; one frame in gives one frame out.
    pub fn encode(&mut self, bgra: &[u8]) -> Result<Vec<Vp9Frame>, Vp9Error> {
        let expected = self.width * self.height * 4;
        if bgra.len() != expected {
            return Err(Vp9Error::BadFrameSize {
                expected,
                got: bgra.len(),
            });
        }
        self.yuv.convert(bgra);
        self.encode_yuv()
    }

    /// The libvpx call on the planar frame already in `self.yuv`, forcing a
    /// keyframe if one was requested.
    fn encode_yuv(&mut self) -> Result<Vec<Vp9Frame>, Vp9Error> {
        let packets = self
            .encoder
            .encode_frame(self.pts, self.yuv.planar(), self.force_keyframe)
            .map_err(|e| Vp9Error::Codec(e.to_string()))?;
        let frames = packets
            .map(|f| Vp9Frame {
                key: f.key,
                data: f.data.to_vec(),
            })
            .collect();
        self.pts += 1;
        self.force_keyframe = false;
        Ok(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, shade: u8) -> Vec<u8> {
        (0..w * h)
            .flat_map(|_| [shade, shade / 2, 255 - shade, 255])
            .collect()
    }

    /// Encode one frame and return each output frame's keyframe flag.
    fn keys(e: &mut Vp9Encoder, w: usize, h: usize, shade: u8) -> Vec<bool> {
        e.encode(&frame(w, h, shade))
            .unwrap()
            .into_iter()
            .map(|f| {
                assert!(!f.data.is_empty());
                f.key
            })
            .collect()
    }

    #[test]
    fn one_frame_in_one_frame_out_from_the_first_call() {
        let (w, h) = (64, 64);
        let mut e = Vp9Encoder::new(w, h, 30, 500).unwrap();
        for i in 0..100u8 {
            assert_eq!(keys(&mut e, w, h, i), vec![i == 0], "call {i}");
        }
    }

    #[test]
    fn rejects_bad_dimensions() {
        assert!(matches!(
            Vp9Encoder::new(15, 16, 30, 500),
            Err(Vp9Error::BadDimensions(15, 16))
        ));
    }

    #[test]
    fn rejects_bad_frame_size() {
        let mut e = Vp9Encoder::new(64, 64, 30, 500).unwrap();
        assert!(matches!(
            e.encode(&[0u8; 4]),
            Err(Vp9Error::BadFrameSize { .. })
        ));
    }

    #[test]
    fn requested_keyframe_is_the_next_output() {
        let (w, h) = (64, 64);
        let mut e = Vp9Encoder::new(w, h, 30, 500).unwrap();
        for i in 0..4 {
            keys(&mut e, w, h, i);
        }
        e.request_keyframe().unwrap();
        assert_eq!(keys(&mut e, w, h, 4), vec![true]);
        assert_eq!(keys(&mut e, w, h, 5), vec![false]);
    }

    #[test]
    fn bitrate_change_gives_a_delta_frame_next() {
        let (w, h) = (64, 64);
        let mut e = Vp9Encoder::new(w, h, 30, 500).unwrap();
        for i in 0..4 {
            keys(&mut e, w, h, i);
        }
        e.set_bitrate(200).unwrap();
        assert_eq!(keys(&mut e, w, h, 4), vec![false]);
        e.set_bitrate(2000).unwrap();
        assert_eq!(keys(&mut e, w, h, 5), vec![false]);
    }

    /// 1080p: a flat desktop with a 533×533 block that changes every frame.
    /// Times the libvpx call alone (conversion done beforehand).
    #[test]
    #[cfg_attr(debug_assertions, ignore = "timing needs an optimised build")]
    fn encode_1080p_p50_within_15ms() {
        let (w, h, b) = (1920, 1080, 533);
        let mut e = Vp9Encoder::new(w, h, 30, 4000).unwrap();
        let frames: Vec<Vec<u8>> = (0..60usize)
            .map(|i| {
                let mut bgra = vec![0u8; w * h * 4];
                for (n, px) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let (x, y) = (n % w, n / w);
                    let shade = if (100..100 + b).contains(&x) && (100..100 + b).contains(&y) {
                        ((x + y + 7 * i) % 256) as u8
                    } else {
                        200
                    };
                    px.copy_from_slice(&[shade, shade, shade, 255]);
                }
                bgra
            })
            .collect();
        let mut times: Vec<f64> = frames
            .iter()
            .map(|bgra| {
                e.yuv.convert(bgra);
                let t = std::time::Instant::now();
                assert_eq!(e.encode_yuv().unwrap().len(), 1);
                t.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        times.sort_by(f64::total_cmp);
        let p50 = times[times.len() / 2];
        println!("vp9 1080p encode p50 {p50:.2} ms");
        assert!(p50 <= 15.0, "p50 {p50:.2} ms > 15 ms");
    }
}
