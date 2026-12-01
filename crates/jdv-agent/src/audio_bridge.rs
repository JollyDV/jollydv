//! The agent's audio thread: its commands, its source and its packets. The control loop spawns
//! it at the session's first `audio_on` 1 and talks to
//! it through bounded channels only: [`Cmd`]s in, [`Out`]s back. The thread owns the encoder and
//! the sound-server source, both made on it at the first [`Cmd::Open`], so neither exists before.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError, sync_channel};
use std::thread::JoinHandle;
use std::time::Duration;

use jdv_capture::audio_pulse::{Chunk, Sink};
use jdv_codec::opus::OpusEncoder;
use jdv_proto::audio::{Audio, CODEC_OPUS};

use crate::audio_frames::{Frame, Reframer};

/// Commands to the audio thread; the agent never waits for audio, so every queue is bounded.
pub const CMDS: usize = 8;
/// Chunks from the capture thread.
pub const CHUNKS: usize = 16;
/// Packets to the control loop.
pub const PACKETS: usize = 10;
/// The longest the thread waits for a chunk or a command before it looks at the other.
const POLL: Duration = Duration::from_millis(10);
/// The `AUDIO` line's period.
const SECOND_US: u64 = 1_000_000;

/// What the control loop tells the thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    /// Make the source (and, the first time, the encoder) unless there is one.
    Open,
    /// Whether a client is listening: the source is corked while not.
    Sending(bool),
    /// The next packet is `first`, and the encoder is reset for it.
    First,
    /// Drop the source, unloading its sink, and end.
    Shutdown,
}

/// What the thread tells the control loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    /// One `audio` body and when it was queued.
    Packet { queued_us: u64, body: Vec<u8> },
    /// The outcome of an `Open`, or `false` once when a source is lost.
    Source(bool),
}

/// The control loop's ends of the thread.
pub struct Link {
    pub cmd: SyncSender<Cmd>,
    pub rx: Receiver<Out>,
    /// The longest a packet waited for the control loop, stored there and read and cleared
    /// here once a second.
    pub waited: Arc<AtomicU64>,
    pub done: JoinHandle<()>,
}

/// The sound-server source, as the thread uses it.
pub trait Source {
    fn cork(&mut self, cork: bool);
}

/// The audio encoder, as the thread uses it.
pub trait Encoder {
    fn encode(&mut self, pcm: &[f32; 1920]) -> Result<Vec<u8>, String>;
    fn reset(&mut self);
}

impl Source for Sink {
    fn cork(&mut self, cork: bool) {
        Sink::cork(self, cork);
    }
}

impl Encoder for OpusEncoder {
    fn encode(&mut self, pcm: &[f32; 1920]) -> Result<Vec<u8>, String> {
        OpusEncoder::encode(self, pcm)
    }
    fn reset(&mut self) {
        OpusEncoder::reset(self);
    }
}

/// Starts the thread. `make_source` gets the session id and the sending end of a chunk queue of
/// [`CHUNKS`] (the real one is `Sink::open`); `make_encoder`'s real one is `OpusEncoder::new`;
/// `clock` gives CLOCK_MONOTONIC µs. The `AUDIO` line goes to stderr.
pub fn spawn<S, E, MS, ME, C>(session: String, make_source: MS, make_encoder: ME, clock: C) -> Link
where
    S: Source,
    E: Encoder,
    MS: FnMut(&str, SyncSender<Chunk>) -> Result<S, String> + Send + 'static,
    ME: FnMut() -> Result<E, String> + Send + 'static,
    C: Fn() -> u64 + Send + 'static,
{
    spawn_logged(session, make_source, make_encoder, clock, |l: &str| {
        eprintln!("{l}")
    })
}

/// [`spawn`], with the `AUDIO` line given to `log`.
fn spawn_logged<S, E, MS, ME, C, L>(
    session: String,
    make_source: MS,
    make_encoder: ME,
    clock: C,
    log: L,
) -> Link
where
    S: Source,
    E: Encoder,
    MS: FnMut(&str, SyncSender<Chunk>) -> Result<S, String> + Send + 'static,
    ME: FnMut() -> Result<E, String> + Send + 'static,
    C: Fn() -> u64 + Send + 'static,
    L: FnMut(&str) + Send + 'static,
{
    let (cmd, cmds) = sync_channel(CMDS);
    let (out, rx) = sync_channel(PACKETS);
    let waited = Arc::<AtomicU64>::default();
    let w = waited.clone();
    let done = std::thread::spawn(move || {
        let mut t = Thread {
            source: None,
            session,
            make_source,
            make_encoder,
            clock,
            out,
            encoder: None,
            sending: false,
            report: None,
            reframer: Reframer::new(),
            seq: 0,
            first: true,
            waited: w,
            log,
            stats: Stats::default(),
        };
        t.run(&cmds);
    });
    Link {
        cmd,
        rx,
        waited,
        done,
    }
}

/// One second's counts for the `AUDIO` line.
#[derive(Default)]
struct Stats {
    since_us: u64,
    sent: u64,
    dropped: u64,
    encode_us_max: u64,
}

struct Thread<S, E, MS, ME, C, L> {
    /// Dropped first, which unloads its sink.
    source: Option<(S, Receiver<Chunk>)>,
    session: String,
    make_source: MS,
    make_encoder: ME,
    clock: C,
    out: SyncSender<Out>,
    encoder: Option<E>,
    sending: bool,
    /// A `Source` report the full packet queue has not taken yet.
    report: Option<bool>,
    reframer: Reframer,
    /// The next `audio_seq`, for the life of the thread.
    seq: u64,
    /// The next packet is `first`, and the encoder is reset for it.
    first: bool,
    waited: Arc<AtomicU64>,
    log: L,
    stats: Stats,
}

impl<S, E, MS, ME, C, L> Thread<S, E, MS, ME, C, L>
where
    S: Source,
    E: Encoder,
    MS: FnMut(&str, SyncSender<Chunk>) -> Result<S, String>,
    ME: FnMut() -> Result<E, String>,
    C: Fn() -> u64,
    L: FnMut(&str),
{
    /// Until `Shutdown` or a closed `cmd`.
    fn run(&mut self, cmds: &Receiver<Cmd>) {
        loop {
            if let Some(ok) = self.report
                && self.out.try_send(Out::Source(ok)).is_ok()
            {
                self.report = None;
            }
            self.second();
            // With a source, the wait is for its chunks; without, for a command.
            let Some((_, chunks)) = &self.source else {
                match cmds.recv_timeout(POLL) {
                    Ok(Cmd::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                    Ok(c) => self.command(c),
                    Err(RecvTimeoutError::Timeout) => {}
                }
                continue;
            };
            let got = chunks.recv_timeout(POLL);
            // The commands sent before the chunk arrived apply to it.
            loop {
                match cmds.try_recv() {
                    Ok(Cmd::Shutdown) | Err(TryRecvError::Disconnected) => return,
                    Ok(c) => self.command(c),
                    Err(TryRecvError::Empty) => break,
                }
            }
            match got {
                // Encoded while sending, else discarded.
                Ok(chunk) if self.sending => self.chunk(&chunk),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                // The stream failed or the server went.
                Err(RecvTimeoutError::Disconnected) => {
                    self.source = None;
                    self.fail("the stream closed");
                }
            }
        }
    }

    /// Frames, encodes and queues one chunk.
    fn chunk(&mut self, chunk: &Chunk) {
        let mut frames = Vec::new();
        self.reframer
            .push(&chunk.samples, chunk.time_us, &mut |f| frames.push(f));
        for f in frames {
            self.packet(&f);
        }
    }

    /// Encodes one frame and offers it to the control loop; a full queue drops it.
    fn packet(&mut self, f: &Frame) {
        let Some(enc) = &mut self.encoder else { return };
        let first = self.first || f.first;
        if first {
            enc.reset();
        }
        let t0 = (self.clock)();
        let payload = enc.encode(&f.pcm);
        let queued_us = (self.clock)();
        let s = &mut self.stats;
        s.encode_us_max = s.encode_us_max.max(queued_us.saturating_sub(t0));
        let audio_seq = self.seq;
        self.seq += 1;
        // A failed encode is a dropped packet, as a full queue is.
        let sent = payload.is_ok_and(|payload| {
            let body = Audio {
                audio_seq,
                capture_us: f.capture_us,
                codec: CODEC_OPUS,
                first,
                payload: &payload,
            }
            .encode();
            self.out.try_send(Out::Packet { queued_us, body }).is_ok()
        });
        if sent {
            s.sent += 1;
        } else {
            s.dropped += 1;
        }
        self.first = !sent;
    }

    /// Prints the `AUDIO` line once a second while sending.
    fn second(&mut self) {
        if !self.sending {
            return;
        }
        let now = (self.clock)();
        if now < self.stats.since_us.saturating_add(SECOND_US) {
            return;
        }
        let s = std::mem::replace(
            &mut self.stats,
            Stats {
                since_us: now,
                ..Stats::default()
            },
        );
        let wait = self.waited.swap(0, Ordering::Relaxed);
        let state = u8::from(self.source.is_some());
        (self.log)(&format!(
            "AUDIO sent={} dropped={} encode_us_max={} wait_us_max={wait} state={state}",
            s.sent, s.dropped, s.encode_us_max
        ));
    }

    fn command(&mut self, c: Cmd) {
        match c {
            Cmd::Open if self.source.is_none() => self.open(),
            Cmd::Sending(on) => {
                if on && !self.sending {
                    // A start: a new run, and a new second for the `AUDIO` line.
                    self.reframer.gap();
                    self.first = true;
                    self.stats = Stats {
                        since_us: (self.clock)(),
                        ..Stats::default()
                    };
                    self.waited.store(0, Ordering::Relaxed);
                }
                self.sending = on;
                if let Some((s, _)) = &mut self.source {
                    s.cork(!on);
                }
            }
            Cmd::First => self.first = true,
            Cmd::Open | Cmd::Shutdown => {}
        }
    }

    /// Makes the encoder once and a source, and reports the outcome.
    fn open(&mut self) {
        if self.encoder.is_none() {
            match (self.make_encoder)() {
                Ok(e) => self.encoder = Some(e),
                Err(e) => return self.fail(&e),
            }
        }
        let (tx, chunks) = sync_channel(CHUNKS);
        match (self.make_source)(&self.session, tx) {
            Ok(mut s) => {
                s.cork(!self.sending);
                self.source = Some((s, chunks));
                // A new source: a new run.
                self.reframer.gap();
                self.first = true;
                self.report = Some(true);
            }
            Err(e) => self.fail(&e),
        }
    }

    fn fail(&mut self, e: &str) {
        eprintln!("audio: no source: {e}");
        self.report = Some(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    const WAIT: Duration = Duration::from_secs(5);

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Ev {
        Encoder,
        Source,
        Cork(bool),
        Dropped,
        Encode,
        Reset,
    }

    #[derive(Default)]
    struct Shared {
        log: Mutex<Vec<Ev>>,
        /// The last source's chunk sender, for the test to close.
        tx: Mutex<Option<SyncSender<Chunk>>>,
        /// The fake CLOCK_MONOTONIC, in µs.
        clock: AtomicU64,
        /// The `AUDIO` lines.
        lines: Mutex<Vec<String>>,
    }

    impl Shared {
        fn log(&self) -> Vec<Ev> {
            self.log.lock().unwrap().clone()
        }
        fn push(&self, e: Ev) {
            self.log.lock().unwrap().push(e);
        }
    }

    struct FakeSource(Arc<Shared>);
    impl Source for FakeSource {
        fn cork(&mut self, cork: bool) {
            self.0.push(Ev::Cork(cork));
        }
    }
    impl Drop for FakeSource {
        fn drop(&mut self) {
            self.0.push(Ev::Dropped);
        }
    }

    /// What one encode takes on the fake clock.
    const ENCODE_US: u64 = 300;

    struct FakeEncoder(Arc<Shared>);
    impl Encoder for FakeEncoder {
        fn encode(&mut self, _: &[f32; 1920]) -> Result<Vec<u8>, String> {
            self.0.push(Ev::Encode);
            self.0.clock.fetch_add(ENCODE_US, Ordering::Relaxed);
            Ok(vec![0])
        }
        fn reset(&mut self) {
            self.0.push(Ev::Reset);
        }
    }

    /// A thread whose first `fails` sources fail.
    fn start(fails: usize) -> (Link, Arc<Shared>) {
        let shared = Arc::new(Shared::default());
        let mut tries = 0;
        let (s1, s2) = (shared.clone(), shared.clone());
        let make_source = move |id: &str, tx: SyncSender<Chunk>| {
            assert_eq!(id, "7");
            s1.push(Ev::Source);
            tries += 1;
            if tries <= fails {
                return Err("no server".to_string());
            }
            *s1.tx.lock().unwrap() = Some(tx);
            Ok(FakeSource(s1.clone()))
        };
        let make_encoder = move || {
            s2.push(Ev::Encoder);
            Ok::<_, String>(FakeEncoder(s2.clone()))
        };
        let (s3, s4) = (shared.clone(), shared.clone());
        let clock = move || s3.clock.load(Ordering::Relaxed);
        let log = move |l: &str| s4.lines.lock().unwrap().push(l.to_string());
        let link = spawn_logged("7".into(), make_source, make_encoder, clock, log);
        (link, shared)
    }

    /// A thread with a source, and the source's chunk sender.
    fn opened() -> (Link, Arc<Shared>, SyncSender<Chunk>) {
        let (link, shared) = start(0);
        link.cmd.send(Cmd::Open).unwrap();
        assert_eq!(report(&link), Out::Source(true));
        let tx = shared.tx.lock().unwrap().clone().unwrap();
        (link, shared, tx)
    }

    /// `frames` frames of sound whose first sample was delivered at `time_us`.
    fn sound(tx: &SyncSender<Chunk>, frames: usize, time_us: u64) {
        let samples = vec![0.25; frames * 1920];
        tx.send(Chunk { time_us, samples }).unwrap();
    }

    /// Returns once the thread has handled every chunk sent before: the last of `CHUNKS + 1`
    /// empty chunks is queued only when the first has been taken, after all before it.
    fn flush(tx: &SyncSender<Chunk>) {
        for _ in 0..=CHUNKS {
            let samples = Vec::new();
            tx.send(Chunk {
                time_us: 0,
                samples,
            })
            .unwrap();
        }
    }

    /// The next packet's `audio_seq`, `first`, `capture_us` and `queued_us`.
    fn packet(link: &Link) -> (u64, bool, u64, u64) {
        match link.rx.recv_timeout(WAIT) {
            Ok(Out::Packet { queued_us, body }) => {
                let a = Audio::decode(&body).unwrap();
                assert_eq!((a.codec, a.payload), (CODEC_OPUS, &[0][..]));
                (a.audio_seq, a.first, a.capture_us, queued_us)
            }
            other => panic!("not a packet: {other:?}"),
        }
    }

    /// The next packet's `audio_seq` and `first`.
    fn seq(link: &Link) -> (u64, bool) {
        let (s, first, ..) = packet(link);
        (s, first)
    }

    fn report(link: &Link) -> Out {
        link.rx.recv_timeout(WAIT).expect("a report")
    }

    fn count(shared: &Shared, ev: Ev) -> usize {
        shared.log().iter().filter(|e| **e == ev).count()
    }

    /// Waits, at most `WAIT`, until `p` holds, and says whether it did.
    fn until(p: impl Fn() -> bool) -> bool {
        let end = Instant::now() + WAIT;
        while !p() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
        }
        p()
    }

    /// Waits, at most `WAIT`, for the thread to end, and joins it.
    fn ended(done: JoinHandle<()>) -> bool {
        until(|| done.is_finished()) && done.join().is_ok()
    }

    /// The real factories fit `spawn` (compiled, never run: it would touch the sound server).
    #[test]
    fn the_real_factories_fit() {
        let _real = || spawn("x".into(), Sink::open, OpusEncoder::new, || 0);
    }

    #[test]
    fn no_factory_before_open() {
        let (link, shared) = start(0);
        link.cmd.send(Cmd::Sending(true)).unwrap();
        link.cmd.send(Cmd::First).unwrap();
        link.cmd.send(Cmd::Shutdown).unwrap();
        assert!(ended(link.done));
        assert_eq!(shared.log(), vec![]);
        assert!(link.rx.try_recv().is_err());
    }

    #[test]
    fn open_after_failed_source_keeps_the_encoder() {
        let (link, shared) = start(1);
        link.cmd.send(Cmd::Open).unwrap();
        assert_eq!(report(&link), Out::Source(false));
        link.cmd.send(Cmd::Open).unwrap();
        assert_eq!(report(&link), Out::Source(true));
        assert_eq!(count(&shared, Ev::Encoder), 1);
        assert_eq!(count(&shared, Ev::Source), 2);
    }

    #[test]
    fn cork_follows_sending() {
        let (link, shared) = start(0);
        link.cmd.send(Cmd::Open).unwrap();
        assert_eq!(report(&link), Out::Source(true));
        // A chunk while corked is discarded.
        let tx = shared.tx.lock().unwrap().clone().unwrap();
        tx.send(Chunk {
            time_us: 0,
            samples: vec![0.0; 2],
        })
        .unwrap();
        link.cmd.send(Cmd::Sending(true)).unwrap();
        link.cmd.send(Cmd::Sending(false)).unwrap();
        assert!(until(|| shared.log().len() >= 5));
        let corks = [Ev::Cork(true), Ev::Cork(false), Ev::Cork(true)];
        assert_eq!(shared.log()[2..], corks);
        assert!(link.rx.try_recv().is_err());
    }

    #[test]
    fn a_closed_source_reports_once() {
        let (link, shared) = start(0);
        link.cmd.send(Cmd::Open).unwrap();
        assert_eq!(report(&link), Out::Source(true));
        drop(shared.tx.lock().unwrap().take());
        assert_eq!(report(&link), Out::Source(false));
        assert_eq!(*shared.log().last().unwrap(), Ev::Dropped);
        // A later `Open` makes another source with the same encoder.
        link.cmd.send(Cmd::Open).unwrap();
        assert_eq!(report(&link), Out::Source(true));
        link.cmd.send(Cmd::Shutdown).unwrap();
        assert!(ended(link.done));
        assert!(link.rx.try_recv().is_err());
        assert_eq!(count(&shared, Ev::Encoder), 1);
        assert_eq!(count(&shared, Ev::Dropped), 2);
    }

    #[test]
    fn shutdown_and_a_dropped_cmd_drop_the_source_and_end() {
        for shutdown in [true, false] {
            let (link, shared) = start(0);
            link.cmd.send(Cmd::Open).unwrap();
            assert_eq!(report(&link), Out::Source(true));
            let Link { cmd, done, .. } = link;
            if shutdown {
                cmd.send(Cmd::Shutdown).unwrap();
            } else {
                drop(cmd);
            }
            assert!(ended(done), "shutdown {shutdown}");
            assert_eq!(*shared.log().last().unwrap(), Ev::Dropped);
        }
    }

    #[test]
    fn frames_are_encoded_only_while_sending() {
        let (link, shared, tx) = opened();
        sound(&tx, 1, 1000);
        flush(&tx);
        assert_eq!(count(&shared, Ev::Encode), 0);
        link.cmd.send(Cmd::Sending(true)).unwrap();
        sound(&tx, 1, 2000);
        assert_eq!(packet(&link), (0, true, 2000, ENCODE_US));
        link.cmd.send(Cmd::Sending(false)).unwrap();
        sound(&tx, 1, 3000);
        flush(&tx);
        assert_eq!(count(&shared, Ev::Encode), 1);
        assert!(link.rx.try_recv().is_err());
    }

    #[test]
    fn audio_seq_counts_across_a_stop_and_a_start() {
        let (link, _shared, tx) = opened();
        link.cmd.send(Cmd::Sending(true)).unwrap();
        sound(&tx, 2, 0);
        assert_eq!(seq(&link), (0, true));
        assert_eq!(seq(&link), (1, false));
        link.cmd.send(Cmd::Sending(false)).unwrap();
        link.cmd.send(Cmd::Sending(true)).unwrap();
        sound(&tx, 1, 100_000);
        assert_eq!(packet(&link), (2, true, 100_000, 3 * ENCODE_US));
    }

    #[test]
    fn the_eleventh_undrained_packet_is_dropped_and_the_next_is_first() {
        let (link, shared, tx) = opened();
        link.cmd.send(Cmd::Sending(true)).unwrap();
        sound(&tx, PACKETS + 1, 0);
        flush(&tx);
        for n in 0..PACKETS as u64 {
            assert_eq!(seq(&link), (n, n == 0));
        }
        assert!(link.rx.try_recv().is_err());
        sound(&tx, 1, 1_000_000);
        // The dropped packet had its `audio_seq`, so the browser sees the gap.
        assert_eq!(seq(&link), (PACKETS as u64 + 1, true));
        assert_eq!(count(&shared, Ev::Reset), 2);
    }

    #[test]
    fn cmd_first_marks_the_next_packet_and_resets_the_encoder() {
        let (link, shared, tx) = opened();
        link.cmd.send(Cmd::Sending(true)).unwrap();
        sound(&tx, 1, 0);
        assert_eq!(seq(&link), (0, true));
        sound(&tx, 1, 20_000);
        assert_eq!(seq(&link), (1, false));
        assert_eq!(count(&shared, Ev::Reset), 1);
        link.cmd.send(Cmd::First).unwrap();
        sound(&tx, 1, 40_000);
        assert_eq!(seq(&link), (2, true));
        assert_eq!(
            shared.log()[shared.log().len() - 2..],
            [Ev::Reset, Ev::Encode]
        );
        assert_eq!(count(&shared, Ev::Reset), 2);
    }

    #[test]
    fn the_audio_line_after_a_scripted_second() {
        let (link, shared, tx) = opened();
        link.cmd.send(Cmd::Sending(true)).unwrap();
        sound(&tx, PACKETS + 1, 0);
        flush(&tx);
        // The control loop's longest wait this second.
        link.waited.fetch_max(1234, Ordering::Relaxed);
        shared.clock.store(SECOND_US, Ordering::Relaxed);
        assert!(until(|| !shared.lines.lock().unwrap().is_empty()));
        let line = "AUDIO sent=10 dropped=1 encode_us_max=300 wait_us_max=1234 state=1";
        assert_eq!(*shared.lines.lock().unwrap(), [line]);
        assert_eq!(link.waited.load(Ordering::Relaxed), 0);
        // The next second starts from the line.
        shared.clock.store(2 * SECOND_US - 1, Ordering::Relaxed);
        flush(&tx);
        assert_eq!(shared.lines.lock().unwrap().len(), 1);
    }

    #[test]
    fn no_line_while_not_sending() {
        let (link, shared, tx) = opened();
        shared.clock.store(5 * SECOND_US, Ordering::Relaxed);
        flush(&tx);
        link.cmd.send(Cmd::Sending(true)).unwrap();
        link.cmd.send(Cmd::Sending(false)).unwrap();
        flush(&tx);
        shared.clock.store(7 * SECOND_US, Ordering::Relaxed);
        flush(&tx);
        assert!(shared.lines.lock().unwrap().is_empty());
    }
}
