//! Realtime controls of the vendored vpx-encode binding.
//! The crate is outside the workspace, so its tests live here.
//! No libvpx on Windows.
#![cfg(not(windows))]

use vpx_encode::{Config, Encoder, Realtime, VideoCodecId};

fn config(width: u32, height: u32) -> Config {
    Config {
        width,
        height,
        timebase: [1, 30],
        bitrate: 2000,
        codec: VideoCodecId::VP9,
    }
}

/// A synthetic I420 frame: a gradient that shifts with `i`, so frames differ.
fn frame(w: usize, h: usize, i: usize) -> Vec<u8> {
    let mut f = vec![128u8; w * h * 3 / 2];
    for (n, p) in f[..w * h].iter_mut().enumerate() {
        *p = ((n % w + n / w + 3 * i) % 256) as u8;
    }
    f
}

/// Encode frame `i` and return each packet's keyframe flag.
fn encode(e: &mut Encoder, w: usize, h: usize, i: usize, force: bool) -> Vec<bool> {
    e.encode_frame(i as i64, &frame(w, h, i), force)
        .unwrap()
        .map(|p| {
            assert!(!p.data.is_empty());
            p.key
        })
        .collect()
}

fn realtime(w: usize, h: usize) -> Encoder {
    Encoder::new_realtime(config(w as u32, h as u32), Realtime::default()).unwrap()
}

const SIZES: [(usize, usize); 2] = [(64, 64), (1920, 1080)];

#[test]
fn lag_zero_gives_one_packet_per_call_from_the_first() {
    for (w, h) in SIZES {
        let mut e = realtime(w, h);
        for i in 0..8 {
            let keys = encode(&mut e, w, h, i, false);
            assert_eq!(keys, vec![i == 0], "{w}x{h} call {i}");
        }
    }
}

#[test]
fn force_keyframe_makes_that_packet_a_keyframe() {
    for (w, h) in SIZES {
        let mut e = realtime(w, h);
        for i in 0..4 {
            encode(&mut e, w, h, i, false);
        }
        assert_eq!(encode(&mut e, w, h, 4, true), vec![true], "{w}x{h}");
        assert_eq!(encode(&mut e, w, h, 5, false), vec![false], "{w}x{h}");
    }
}

#[test]
fn set_bitrate_keeps_delta_frames() {
    for (w, h) in SIZES {
        let mut e = realtime(w, h);
        for i in 0..3 {
            encode(&mut e, w, h, i, false);
        }
        e.set_bitrate(500).unwrap();
        for i in 3..6 {
            assert_eq!(encode(&mut e, w, h, i, false), vec![false], "{w}x{h}");
        }
        e.set_bitrate(4000).unwrap();
        assert_eq!(encode(&mut e, w, h, 6, false), vec![false], "{w}x{h}");
    }
}

#[test]
fn encoder_new_keeps_the_old_24_call_offset() {
    let (w, h) = (64, 64);
    let mut e = Encoder::new(config(w as u32, h as u32)).unwrap();
    let mut first = None;
    let mut total = 0;
    for i in 0..60 {
        let n = e.encode(i as i64, &frame(w, h, i)).unwrap().count();
        total += n;
        if n > 0 && first.is_none() {
            first = Some(i);
        }
    }
    assert_eq!(first, Some(24));
    assert_eq!(total, 60 - 24);
}

#[test]
fn new_realtime_is_vp9_only() {
    let mut c = config(64, 64);
    c.codec = VideoCodecId::VP8;
    assert!(Encoder::new_realtime(c, Realtime::default()).is_err());
}
