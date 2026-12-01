//! The audio probe's read (AUD-3, AUD-4, AUD-6, AUD-7): a [`Tally`] of a loopback
//! stream's packets on every target, and the `cfg(windows)` read that feeds it.

use super::Read;

/// `AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY` (audioclient.h).
pub const DISCONTINUITY: u32 = 0x1;
/// `AUDCLNT_BUFFERFLAGS_SILENT`: the packet is silence, whatever its buffer holds.
pub const SILENT: u32 = 0x2;
/// `AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR`: the packet's positions are not valid.
pub const TIMESTAMP_ERROR: u32 = 0x4;

/// A read's counts, a packet and a wait at a time.
#[derive(Debug, Default)]
pub struct Tally {
    read: Read,
    lags: Vec<u64>,
}

#[rustfmt::skip] // laid out by hand, as audio_probe.rs is, to keep the diff within CONTRIBUTING's 400 lines
impl Tally {
    /// One packet: its `flags`, its `frames`, its `samples` at full scale 1 (not read when `SILENT`), and its lag
    /// (AUD-7), kept only without `TIMESTAMP_ERROR`.
    pub fn add(&mut self, flags: u32, frames: u32, samples: impl IntoIterator<Item = f32>, lag_us: Option<u64>) {
        let flagged = |flag| flags & flag != 0;
        let read = &mut self.read;
        read.packets += 1;
        read.frames += u64::from(frames);
        read.silent += u32::from(flagged(SILENT));
        read.discontinuity += u32::from(flagged(DISCONTINUITY));
        read.timestamp_error += u32::from(flagged(TIMESTAMP_ERROR));
        if !flagged(SILENT) {
            let peak = samples.into_iter().map(f32::abs).fold(0.0, f32::max);
            read.non_silent += u32::from(peak > 0.0);
            read.max_abs = read.max_abs.max(peak);
        }
        self.lags.extend(lag_us.filter(|_| !flagged(TIMESTAMP_ERROR)));
    }

    /// One wait on the event with its 10 ms time-out (AUD-6).
    pub fn wait(&mut self, timed_out: bool) {
        self.read.waits += 1;
        self.read.timeouts += u32::from(timed_out);
    }

    /// The read: its counts, and the median (the upper one of an even count) and the largest of its lags.
    pub fn finish(mut self) -> Read {
        self.lags.sort_unstable();
        let median = self.lags.get(self.lags.len() / 2).copied();
        Read { lag_us: median.zip(self.lags.last().copied()), ..self.read }
    }
}

/// The samples in `bytes`, little-endian and `width` bytes each, at full scale 1: 32-bit IEEE float when `float`,
/// signed integer PCM otherwise (8-bit PCM, unsigned, is not a mix format).
pub fn samples(bytes: &[u8], width: usize, float: bool) -> impl Iterator<Item = f32> + '_ {
    bytes.chunks_exact(width.max(1)).map(move |sample| {
        if let (true, Ok(four)) = (float, <[u8; 4]>::try_from(sample)) {
            return f32::from_le_bytes(four);
        }
        let (mut top, n) = ([0u8; 4], sample.len().min(4)); // the most significant bytes, as an i32
        top[4 - n..].copy_from_slice(&sample[sample.len() - n..]);
        #[expect(
            clippy::cast_precision_loss,
            reason = "an f32 holds the sample to 24 bits"
        )]
        let scaled = i32::from_le_bytes(top) as f32 / 2_147_483_648.0;
        scaled
    })
}

#[cfg(windows)]
pub use win32::loopback_read;

#[cfg(windows)]
#[rustfmt::skip] // laid out by hand, as audio_probe.rs is, to keep the diff within CONTRIBUTING's 400 lines
mod win32 {
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR,
    };
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows::core::PCWSTR;

    use super::super::Read;
    use super::super::win32::{Guard, Stream, com, failed, open};
    use super::{DISCONTINUITY, SILENT, TIMESTAMP_ERROR, Tally, samples};
    use crate::probe::Failure;

    const _: () = assert!(AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0.cast_unsigned() == DISCONTINUITY);
    const _: () = assert!(AUDCLNT_BUFFERFLAGS_SILENT.0.cast_unsigned() == SILENT);
    const _: () = assert!(AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0.cast_unsigned() == TIMESTAMP_ERROR);

    /// The wait on the event, and the poll's sleep: 10 ms.
    const TICK: u32 = 10;

    /// The performance counter now, in microseconds.
    fn now_us(frequency: i64) -> Result<u64, Failure> {
        let mut ticks = 0;
        // SAFETY: `ticks` is a live i64 the call writes.
        unsafe { QueryPerformanceCounter(&raw mut ticks) }.map_err(failed("QueryPerformanceCounter"))?;
        Ok(u64::try_from(i128::from(ticks) * 1_000_000 / i128::from(frequency.max(1))).unwrap_or(0))
    }

    /// Reads loopback for `ms` (AUD-4, AUD-6, AUD-7); see [`super::super::AudioProbe::loopback_read`].
    pub fn loopback_read(convert: bool, events: bool, ms: u32) -> Result<Read, Failure> {
        let _com = com()?;
        let mut frequency = 0;
        // SAFETY: `frequency` is a live i64 the call writes.
        unsafe { QueryPerformanceFrequency(&raw mut frequency) }.map_err(failed("QueryPerformanceFrequency"))?;
        // SAFETY: an auto-reset event, unsignalled, with no attributes and no name.
        let event = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.map_err(failed("CreateEventW"))?;
        // SAFETY: the handle came from the successful CreateEventW above and is closed once, here. Bound before
        // the stream, it is closed after the stream is released.
        let event = Guard(event, |e: &mut HANDLE| drop(unsafe { CloseHandle(*e) }));
        let stream = open(convert, events)?;
        if events {
            // SAFETY: a live client initialised with EVENTCALLBACK, and an open event that outlives it.
            unsafe { stream.client.SetEventHandle(event.0) }.map_err(failed("SetEventHandle"))?;
        }
        // SAFETY: a call on a live, initialised client.
        unsafe { stream.client.Start() }.map_err(failed("Start"))?;
        // SAFETY: the client started above and is stopped once, when the guard drops, before it is released.
        let _started = Guard(&stream.client, |client| drop(unsafe { client.Stop() }));
        let (mut tally, end) = (Tally::default(), Instant::now() + Duration::from_millis(u64::from(ms)));
        while Instant::now() < end {
            if events {
                // SAFETY: the event is open.
                let woke = unsafe { WaitForSingleObject(event.0, TICK) };
                tally.wait(woke == WAIT_TIMEOUT);
            } else {
                std::thread::sleep(Duration::from_millis(u64::from(TICK)));
            }
            drain(&stream, frequency, &mut tally)?;
        }
        Ok(tally.finish())
    }

    /// Every packet waiting, each into `tally` and released.
    fn drain(stream: &Stream, frequency: i64, tally: &mut Tally) -> Result<(), Failure> {
        let block = stream.width * usize::from(stream.format.channels);
        loop {
            // SAFETY: a call on a live capture client.
            let next = unsafe { stream.capture.GetNextPacketSize() }.map_err(failed("GetNextPacketSize"))?;
            if next == 0 {
                return Ok(());
            }
            let (mut data, mut frames, mut flags, mut qpc) = (std::ptr::null_mut(), 0, 0, 0);
            // SAFETY: a live capture client; each pointer is a live local the call writes.
            unsafe { stream.capture.GetBuffer(&raw mut data, &raw mut frames, &raw mut flags, None, Some(&raw mut qpc)) }
                .map_err(failed("GetBuffer"))?;
            let lag = now_us(frequency)?.saturating_sub(qpc / 10);
            let bytes: &[u8] = if flags & SILENT != 0 || data.is_null() {
                &[]
            } else {
                // SAFETY: GetBuffer succeeded, so `data` holds `frames` frames of `block` bytes until ReleaseBuffer.
                unsafe { std::slice::from_raw_parts(data, frames as usize * block) }
            };
            tally.add(flags, frames, samples(bytes, stream.width, stream.format.float), Some(lag));
            // SAFETY: releases the packet GetBuffer gave, every frame of it read.
            unsafe { stream.capture.ReleaseBuffer(frames) }.map_err(failed("ReleaseBuffer"))?;
        }
    }
}

#[cfg(test)]
#[rustfmt::skip] // tables of packets, one per line
mod tests {
    use super::*;

    fn read(packets: &[(u32, u32, &[f32], Option<u64>)]) -> Read {
        let mut tally = Tally::default();
        for &(flags, frames, samples, lag) in packets {
            tally.add(flags, frames, samples.iter().copied(), lag);
        }
        tally.finish()
    }

    #[test]
    fn each_count() {
        let got = read(&[
            (0, 480, &[0.25, -0.5], None),
            (0, 480, &[0.0, 0.0], None), // delivered, not flagged, but all zero: not non-silent
            (SILENT, 480, &[], None),
            (DISCONTINUITY, 100, &[0.1], None),
            (TIMESTAMP_ERROR | SILENT, 20, &[], None),
        ]);
        let counts = (got.packets, got.non_silent, got.frames, got.silent, got.discontinuity, got.timestamp_error);
        assert_eq!(counts, (5, 2, 1560, 2, 1, 1));
        assert_eq!((got.waits, got.timeouts), (0, 0), "a polled read has no waits");
    }

    #[test]
    fn waits_and_their_timeouts() {
        let mut tally = Tally::default();
        [false, true, true].into_iter().for_each(|timed_out| tally.wait(timed_out));
        let got = tally.finish();
        assert_eq!((got.waits, got.timeouts, got.packets), (3, 2, 0));
    }

    #[test]
    fn max_abs_skips_silent_packets() {
        let got = read(&[(0, 2, &[0.25, -0.75], None), (SILENT, 2, &[1.0, -1.0], None), (0, 1, &[0.5], None)]);
        assert!((got.max_abs - 0.75).abs() < f32::EPSILON, "{}", got.max_abs);
        assert_eq!(got.non_silent, 2);
    }

    #[test]
    fn median_and_largest_lag_without_timestamp_errors() {
        let got = read(&[
            (0, 1, &[0.1], Some(30)),
            (0, 1, &[0.1], Some(10)),
            (TIMESTAMP_ERROR, 1, &[0.1], Some(9_000)),
            (0, 1, &[0.1], Some(20)),
            (SILENT, 1, &[], None),
        ]);
        assert_eq!(got.lag_us, Some((20, 30)));
        assert_eq!(read(&[(0, 1, &[], Some(5)), (0, 1, &[], Some(1))]).lag_us, Some((5, 5)), "an even count");
    }

    #[test]
    fn no_lag_is_none() {
        assert_eq!(read(&[(0, 1, &[0.1], None), (TIMESTAMP_ERROR, 1, &[0.1], Some(40))]).lag_us, None);
    }

    #[test]
    fn an_empty_read() {
        assert_eq!(Tally::default().finish(), Read::default());
    }

    #[test]
    fn samples_at_full_scale() {
        let float: Vec<u8> = [0.5f32, -1.0].iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(samples(&float, 4, true).collect::<Vec<_>>(), [0.5, -1.0]);
        let pcm16: Vec<u8> = [i16::MIN, 16_384].iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(samples(&pcm16, 2, false).collect::<Vec<_>>(), [-1.0, 0.5]);
        assert_eq!(samples(&[0, 0, 0x40], 3, false).collect::<Vec<_>>(), [0.5], "24-bit");
    }
}
