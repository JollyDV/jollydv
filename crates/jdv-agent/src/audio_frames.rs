//! Samples into 20 ms frames.
//!
//! Pure: no OS call. The audio thread pushes each chunk the sound server delivers, interleaved
//! stereo f32 at 48 kHz, with the CLOCK_MONOTONIC time its first sample was delivered, and gets
//! back whole frames of 960 samples per channel, whatever size the chunks are. After
//! [`SILENT_FRAMES`] frames of digital silence in a row it emits nothing until a non-zero sample
//! arrives; that frame starts a new run.
#![cfg_attr(
    not(any(test, target_os = "linux")),
    expect(dead_code, reason = "used by `audio_bridge`, which is Linux only")
)]

/// Samples in one frame: 960 per channel, two channels.
pub const FRAME_SAMPLES: usize = 1920;
/// One frame's duration in microseconds.
pub const FRAME_US: u64 = 20_000;
/// Silent frames emitted before the reframer goes quiet (200 ms).
pub const SILENT_FRAMES: u32 = 10;
/// Sample rate per channel.
const RATE_HZ: u64 = 48_000;

/// One 20 ms frame of interleaved stereo.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub pcm: [f32; FRAME_SAMPLES],
    /// CLOCK_MONOTONIC microseconds at which the frame's first sample was delivered.
    pub capture_us: u64,
    /// The first frame of a run: after a start, a gap or silence.
    pub first: bool,
}

#[derive(Debug)]
pub struct Reframer {
    /// The frame being filled; at most `FRAME_SAMPLES - 1` samples are carried between calls.
    buf: [f32; FRAME_SAMPLES],
    len: usize,
    /// `capture_us` of the frame being filled, once known; `None` starts a new run's clock.
    start_us: Option<u64>,
    /// The next frame emitted is `first`.
    first: bool,
    /// Consecutive all-zero frames emitted; at `SILENT_FRAMES` nothing is emitted.
    silent: u32,
}

impl Default for Reframer {
    fn default() -> Self {
        Self::new()
    }
}

impl Reframer {
    pub fn new() -> Self {
        Self {
            buf: [0.0; FRAME_SAMPLES],
            len: 0,
            start_us: None,
            first: true,
            silent: 0,
        }
    }

    /// Discards the carry; the next frame is `first`, with a fresh `capture_us`.
    pub fn gap(&mut self) {
        self.len = 0;
        self.start_us = None;
        self.first = true;
    }

    /// Takes one chunk of interleaved stereo whose first sample was delivered at `time_us` and
    /// calls `out` for each whole frame. A chunk with an odd number of samples is dropped and
    /// treated as a gap.
    pub fn push(&mut self, samples: &[f32], time_us: u64, out: &mut impl FnMut(Frame)) {
        if !samples.len().is_multiple_of(2) {
            self.gap();
            return;
        }
        let mut i = 0;
        while i < samples.len() {
            if self.silent >= SILENT_FRAMES {
                // Quiet: skip whole pairs of zeros; the pair holding sound starts a new run.
                let sound = samples[i..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .position(|p| p[0] != 0.0 || p[1] != 0.0);
                let Some(pair) = sound else { return };
                i += 2 * pair;
                self.silent = 0;
                self.gap();
            }
            if self.start_us.is_none() {
                let offset = (i / 2) as u64 * 1_000_000 / RATE_HZ;
                self.start_us = Some(time_us.saturating_add(offset));
            }
            let take = (FRAME_SAMPLES - self.len).min(samples.len() - i);
            self.buf[self.len..self.len + take].copy_from_slice(&samples[i..i + take]);
            self.len += take;
            i += take;
            if self.len == FRAME_SAMPLES {
                self.emit(out);
            }
        }
    }

    fn emit(&mut self, out: &mut impl FnMut(Frame)) {
        let capture_us = self.start_us.unwrap_or_default();
        let frame = Frame {
            pcm: self.buf,
            capture_us,
            first: self.first,
        };
        self.len = 0;
        self.start_us = Some(capture_us.saturating_add(FRAME_US));
        self.first = false;
        if frame.pcm.iter().all(|&s| s == 0.0) {
            self.silent += 1;
        } else {
            self.silent = 0;
        }
        out(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The delivery time of pair `n` of a stream starting at `t0`.
    fn at(t0: u64, n: u64) -> u64 {
        t0 + n * 1_000_000 / RATE_HZ
    }

    fn push(r: &mut Reframer, samples: &[f32], time_us: u64) -> Vec<Frame> {
        let mut v = Vec::new();
        r.push(samples, time_us, &mut |f| v.push(f));
        v
    }

    /// `pairs` pairs of non-zero samples, numbered from `from`.
    fn ramp(from: usize, pairs: usize) -> Vec<f32> {
        (from..from + 2 * pairs).map(|n| (n + 1) as f32).collect()
    }

    #[test]
    fn chunks_of_1024_pairs_give_frames_20ms_apart_with_no_sample_lost_or_repeated() {
        let mut r = Reframer::new();
        let t0 = 5_000_000;
        let input = ramp(0, 20 * 1024);
        let mut frames = Vec::new();
        for (k, chunk) in input.chunks(2048).enumerate() {
            frames.extend(push(&mut r, chunk, at(t0, k as u64 * 1024)));
        }
        assert_eq!(frames.len(), input.len() / FRAME_SAMPLES);
        for (k, f) in frames.iter().enumerate() {
            assert_eq!(f.capture_us, t0 + k as u64 * FRAME_US);
            assert_eq!(f.first, k == 0);
        }
        let out: Vec<f32> = frames.iter().flat_map(|f| f.pcm).collect();
        assert_eq!(out[..], input[..out.len()]);
    }

    #[test]
    fn a_chunk_of_100_pairs_emits_nothing_and_is_carried() {
        let mut r = Reframer::new();
        assert!(push(&mut r, &ramp(0, 100), 1_000).is_empty());
        let frames = push(&mut r, &ramp(200, 860), 9_000);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].pcm[..], ramp(0, 960)[..]);
        assert!(frames[0].first);
    }

    #[test]
    fn the_eleventh_silent_frame_is_not_emitted_and_the_next_sound_is_first() {
        let mut r = Reframer::new();
        let silence = vec![0.0; 11 * FRAME_SAMPLES];
        let frames = push(&mut r, &silence, 0);
        assert_eq!(frames.len(), 10);
        assert!(frames.iter().all(|f| f.pcm.iter().all(|&s| s == 0.0)));
        // 100 more silent pairs, then sound: the frame starts at the sound.
        let mut chunk = vec![0.0; 200];
        chunk.extend(vec![0.5; FRAME_SAMPLES]);
        let t = 7_000_000;
        let frames = push(&mut r, &chunk, t);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].first);
        assert_eq!(frames[0].capture_us, at(t, 100));
        assert!(frames[0].pcm.iter().all(|&s| s == 0.5));
        // The run goes on: the next frame is not first and adds 20 ms.
        let frames = push(&mut r, &[0.25; FRAME_SAMPLES], t + 50_000);
        assert!(!frames[0].first);
        assert_eq!(frames[0].capture_us, at(t, 100) + FRAME_US);
    }

    #[test]
    fn a_minute_of_silence_emits_ten_frames_in_all() {
        let mut r = Reframer::new();
        let chunk = [0.0; 2048];
        let mut n = 0;
        for k in 0..(60 * RATE_HZ / 1024) {
            r.push(&chunk, at(0, k * 1024), &mut |_| n += 1);
        }
        assert_eq!(n, 10);
    }

    #[test]
    fn gap_discards_the_carry_and_makes_the_next_frame_first() {
        let mut r = Reframer::new();
        let frames = push(&mut r, &ramp(0, 1100), 0);
        assert_eq!(frames.len(), 1);
        r.gap();
        let frames = push(&mut r, &ramp(5000, 960), 3_000_000);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].first);
        assert_eq!(frames[0].capture_us, 3_000_000);
        assert_eq!(frames[0].pcm[..], ramp(5000, 960)[..]);
    }

    #[test]
    fn an_odd_length_chunk_is_dropped_and_treated_as_a_gap() {
        let mut r = Reframer::new();
        assert!(push(&mut r, &ramp(0, 100), 0).is_empty());
        assert!(push(&mut r, &[1.0, 2.0, 3.0], 10_000).is_empty());
        let frames = push(&mut r, &ramp(5000, 960), 4_000_000);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].first);
        assert_eq!(frames[0].capture_us, 4_000_000);
        assert_eq!(frames[0].pcm[..], ramp(5000, 960)[..]);
    }

    #[test]
    fn capture_us_across_a_carried_boundary() {
        let mut r = Reframer::new();
        let t0 = 1_000_000;
        // The first frame starts in the first chunk and ends in the second.
        assert!(push(&mut r, &ramp(0, 100), t0).is_empty());
        let frames = push(&mut r, &ramp(200, 1000), t0 + 30_000);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].capture_us, t0);
        // 140 pairs carried; the next frame is 20 ms on whatever the next chunk's time.
        let frames = push(&mut r, &ramp(2200, 820), t0 + 90_000);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].capture_us, t0 + FRAME_US);
        assert!(!frames[0].first);
        assert_eq!(frames[0].pcm[..], ramp(1920, 960)[..]);
    }
}
