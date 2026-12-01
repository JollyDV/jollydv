//! File bridge (spec/protocol.md §4.4): a thread of its own, never the control or
//! frame loop, runs files.rs's `Inbox` and files_out.rs's `Outbox` and talks to control.rs through
//! bounded channels only, as clip_bridge.rs does for the clipboard.

use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::time::Duration;

use jdv_proto::file;

use crate::clip_bridge::Out;
use crate::files::{FILE_DONE, Inbox};
use crate::files_out::Outbox;
use crate::io::Message;
use crate::storage::Storage;

/// Depth of each channel to and from control.rs.
const DEPTH: usize = 64;
/// How long the bridge waits for control.rs while attached before it rescans or sends again.
const POLL: Duration = Duration::from_millis(10);
/// The listing is rescanned this often while attached (2 s), in microseconds.
const RESCAN_US: u64 = 2_000_000;

/// What control.rs tells the bridge.
pub enum Cmd {
    Jdvd(Message),
    /// `start` of this epoch, after `started` is written, and whether file transfer is on (its
    /// `files` isn't false).
    Start(u64, bool),
    Pause,
    Shutdown,
}

/// One message for jdvd, tagged with the epoch it belongs to; control.rs drops older ones.
pub type Tagged = (u64, Out);

/// control.rs's ends of the bridge.
pub struct Link {
    pub tx: SyncSender<Cmd>,
    pub rx: Receiver<Tagged>,
    /// Set by control.rs when `tx` was full and a message was dropped: the transfers end with `io`.
    pub full: Arc<AtomicBool>,
}

/// Opens (and creates) the storage folder; called at most once, on the bridge's thread.
pub type Opener = Box<dyn FnOnce() -> Result<Storage, String> + Send>;

/// Starts the bridge without storage. It calls `open` at the first `start` while file transfer is
/// on; until then, or when the open fails, every client offer gets
/// `unavailable` and nothing is offered.
pub fn spawn(open: Opener) -> Link {
    spawn_with(open, crate::io::monotonic_us)
}

/// `spawn` with the clock (microseconds) injected.
fn spawn_with(open: Opener, clock: impl Fn() -> u64 + Send + 'static) -> Link {
    let (tx, cmds) = sync_channel(DEPTH);
    let (out, rx) = sync_channel(DEPTH);
    let full = Arc::new(AtomicBool::new(false));
    let flag = full.clone();
    // The bridge is made on its own thread: a Windows host's storage impersonates the user on
    // the thread that holds it, and never leaves that thread.
    std::thread::spawn(move || {
        let mut bridge = Bridge {
            inbox: Inbox::new(None),
            outbox: Outbox::new(None),
            open: Some(open),
            epoch: None,
            last_scan: 0,
            pending: None,
        };
        bridge.run(&cmds, &out, &flag, clock);
    });
    Link { tx, rx, full }
}

struct Bridge {
    inbox: Inbox<Storage>,
    outbox: Outbox,
    /// The storage opener, until the first `start` with file transfer on takes it.
    open: Option<Opener>,
    /// The current epoch while attached (between `start` and `pause`).
    epoch: Option<u64>,
    last_scan: u64,
    /// A message control.rs's channel had no room for, sent first next time.
    pending: Option<Tagged>,
}

impl Bridge {
    fn run(
        &mut self,
        cmds: &Receiver<Cmd>,
        out: &SyncSender<Tagged>,
        full: &AtomicBool,
        clock: impl Fn() -> u64,
    ) {
        loop {
            // Paused, there is nothing to send or scan: block until control.rs says something.
            let mut next = match self.epoch {
                Some(_) => cmds.recv_timeout(POLL),
                None => cmds.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            if let Err(RecvTimeoutError::Disconnected) = next {
                break;
            }
            while let Ok(c) = next {
                // Before the message: one sent after a drop finds the transfers already ended.
                self.check_full(full);
                if !self.on(c, clock()) {
                    return;
                }
                next = cmds.try_recv().map_err(|_| RecvTimeoutError::Timeout);
            }
            self.check_full(full);
            let now = clock();
            if self.epoch.is_some() && now.saturating_sub(self.last_scan) >= RESCAN_US {
                self.inbox.tick();
                self.outbox.rescan();
                self.last_scan = now;
            }
            if !self.feed(out) {
                break;
            }
        }
        self.reset(); // a closed channel: the agent is going
    }

    /// One command; false on `shutdown`.
    fn on(&mut self, c: Cmd, now: u64) -> bool {
        if !matches!(c, Cmd::Jdvd(_)) {
            self.reset(); // `start`, `pause` and `shutdown`
        }
        match c {
            // Paused, no client is attached and a file message has nobody to answer.
            Cmd::Jdvd(m) if self.epoch.is_some() => {
                self.inbox.on_jdvd(&m);
                self.outbox.on_jdvd(&m);
            }
            Cmd::Jdvd(_) => {}
            Cmd::Start(epoch, files) => {
                if let Some(open) = self.open.take_if(|_| files) {
                    self.open_storage(open);
                }
                self.epoch = Some(epoch);
                self.outbox.rescan();
                self.last_scan = now;
            }
            Cmd::Pause => self.epoch = None,
            Cmd::Shutdown => return false,
        }
        true
    }

    /// Opens the storage and hands the `Inbox` and `Outbox` their handles; a failed open leaves
    /// both without storage, logged once.
    fn open_storage(&mut self, open: Opener) {
        let store = open().map_err(|e| eprintln!("jdv-agent: file storage off: {e}"));
        // A second handle on the same two directory fds, for the `Outbox`.
        let dup = |s: Storage| -> io::Result<_> {
            let d = s.try_clone()?;
            Ok((s, d))
        };
        let pair = store.ok().map(dup).transpose();
        let pair = pair.map_err(|e| eprintln!("jdv-agent: file transfer off: {e}"));
        let (up, down) = pair.ok().flatten().unzip();
        self.inbox = Inbox::new(up);
        self.outbox = Outbox::new(down);
    }

    /// A message to the bridge was dropped: both transfers end with `io`.
    fn check_full(&mut self, full: &AtomicBool) {
        if full.swap(false, Ordering::SeqCst) {
            self.inbox.fail(file::IO);
            self.outbox.fail(file::IO);
        }
    }

    fn reset(&mut self) {
        self.inbox.reset();
        self.outbox.reset();
        self.pending = None;
    }

    /// Hands messages to `out`, the upload's first, until it is full; false once control.rs has
    /// gone. A stored upload's receipt is followed by a rescan, so the new file is offered.
    fn feed(&mut self, out: &SyncSender<Tagged>) -> bool {
        let epoch = self.epoch.unwrap_or_default(); // paused, nothing is queued: `reset` cleared it
        while let Some(m) = (self.pending.take()).or_else(|| Some(epoch).zip(self.next_out())) {
            match out.try_send(m) {
                Ok(()) => {}
                Err(TrySendError::Full(m)) => {
                    self.pending = Some(m);
                    return true;
                }
                Err(TrySendError::Disconnected(_)) => return false,
            }
        }
        true
    }

    fn next_out(&mut self) -> Option<Out> {
        let m = self.inbox.next_out();
        if m.as_ref().is_some_and(|m| m.0 == FILE_DONE) {
            self.outbox.rescan();
        }
        m.or_else(|| self.outbox.next_out())
    }
}

/// Protocol §1.1: the bridge's file messages written a second, other than `file_chunk`s and acks.
/// jdvd drops the agent's over 200 in any second (spec/local-channel.md §2); two of these fixed
/// seconds never exceed that.
pub const PER_SECOND: u32 = 100;
/// Held messages beyond which control.rs stops taking from the bridge. A rescan gives at most 64
/// withdrawals and 64 offers, so this fills only under a flood the client keeps up.
const HELD: usize = 2 * DEPTH;
const SECOND_US: u64 = 1_000_000;

/// What control.rs writes from the bridge (protocol §1.1): at most `PER_SECOND` messages a second
/// other than chunks and acks (`file_accept`s with an offset past 0), in order; the rest wait for
/// the next second. Chunks are bounded by the window and acks by one per `ACK_EVERY` stored, so
/// neither is ever held, nor queued behind a held message.
#[derive(Default)]
pub struct Limiter {
    /// The current second's start and the messages counted in it.
    second: Option<(u64, u32)>,
    held: VecDeque<Tagged>,
}

impl Limiter {
    /// Hands `write` the held messages whose turn has come, then what `rx` has, holding those over
    /// the cap; at `HELD` held it leaves the rest in `rx`.
    pub fn drain<E>(
        &mut self,
        rx: &Receiver<Tagged>,
        now: u64,
        mut write: impl FnMut(Tagged) -> Result<(), E>,
    ) -> Result<(), E> {
        if self
            .second
            .is_some_and(|(t, _)| now.saturating_sub(t) >= SECOND_US)
        {
            self.second = None;
        }
        while !self.held.is_empty() && self.count(now) {
            write(self.held.pop_front().expect("not empty"))?;
        }
        while self.held.len() < HELD {
            let Ok(m) = rx.try_recv() else { break };
            // An other behind a held one waits too, so the others keep their order.
            if exempt(&m.1) || (self.held.is_empty() && self.count(now)) {
                write(m)?;
            } else {
                self.held.push_back(m);
            }
        }
        Ok(())
    }

    /// Counts one message in the second; false when the second's `PER_SECOND` are spent.
    fn count(&mut self, now: u64) -> bool {
        let (_, n) = self.second.get_or_insert((now, 0));
        if *n >= PER_SECOND {
            return false;
        }
        *n += 1;
        true
    }
}

/// A chunk, or one of the bridge's acks: a `file_accept` with an offset past 0.
fn exempt((ty, body): &Out) -> bool {
    use crate::files::{FILE_ACCEPT, FILE_CHUNK};
    use jdv_proto::control::Control;
    let ack = || file::FileAccept::decode(body).is_ok_and(|a| a.offset.unwrap_or(0) > 0);
    *ty == FILE_CHUNK || (*ty == FILE_ACCEPT && ack())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{FILE_ACCEPT, FILE_CANCEL, FILE_CHUNK, FILE_OFFER};
    use jdv_proto::control::{Bstr, Control};
    use jdv_proto::file::{ACK_EVERY, FileAccept, FileCancel, FileChunk, FileOffer};
    use jdv_proto::local::{self, Dir};
    use std::sync::atomic::AtomicU64;
    #[cfg(unix)]
    use {
        jdv_proto::file::{CHUNK, FileDone, WINDOW},
        sha2::{Digest, Sha256},
        std::path::PathBuf,
        std::time::Instant,
    };

    #[cfg(unix)]
    struct Home(PathBuf);
    #[cfg(unix)]
    impl Home {
        /// A temporary home with its storage folder made.
        fn new(tag: &str) -> Home {
            let h = Home::bare(tag);
            h.storage(); // makes the folder
            h
        }
        /// A temporary home without the folder.
        fn bare(tag: &str) -> Home {
            let p = std::env::temp_dir().join(format!("jdv-bridge-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Home(p)
        }
        fn storage(&self) -> Storage {
            Storage::open(&self.0, rustix::process::geteuid().as_raw()).unwrap()
        }
        /// The opener linux.rs passes, over this home; `calls` counts its calls.
        fn opener(&self, calls: &Arc<AtomicU64>) -> Opener {
            let (home, calls) = (self.0.clone(), calls.clone());
            Box::new(move || {
                calls.fetch_add(1, Ordering::SeqCst);
                let euid = rustix::process::geteuid().as_raw();
                Storage::open(&home, euid).map_err(|e| e.to_string())
            })
        }
        fn folder(&self) -> PathBuf {
            self.0.join("jdv-files")
        }
        fn file(&self, name: &str, body: &[u8]) {
            std::fs::write(self.0.join("jdv-files").join(name), body).unwrap();
        }
        fn partials(&self) -> usize {
            let d = self.0.join("jdv-files/.partial");
            std::fs::read_dir(d).unwrap().count()
        }
    }
    #[cfg(unix)]
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    /// No temporary home off Unix, where the storage is Unix-only: `bridge(None)` alone.
    #[cfg(not(unix))]
    enum Home {}
    #[cfg(not(unix))]
    impl Home {
        fn opener(&self, _: &Arc<AtomicU64>) -> Opener {
            match *self {}
        }
    }

    /// The bridge over `h`'s opener (none: an open that fails) and the clock it reads, at 0 until
    /// a test moves it.
    fn bridge(h: Option<&Home>) -> (Link, Arc<AtomicU64>) {
        let calls = Arc::new(AtomicU64::new(0));
        let open = match h {
            Some(h) => h.opener(&calls),
            None => Box::new(|| Err("no storage".into())),
        };
        let now = Arc::new(AtomicU64::new(0));
        let clock = now.clone();
        (spawn_with(open, move || clock.load(Ordering::SeqCst)), now)
    }
    fn start(l: &Link, epoch: u64) {
        l.tx.send(Cmd::Start(epoch, true)).unwrap();
    }

    fn jdvd(l: &Link, id: u16, body: Vec<u8>) {
        let t = local::table(Dir::JdvdToAgent);
        let ty = t.iter().find(|t| t.id == id).unwrap();
        l.tx.send(Cmd::Jdvd(Message { ty, body })).unwrap();
    }
    fn offer(l: &Link, id: u64, name: &str, size: u64) {
        let name = name.into();
        jdvd(l, FILE_OFFER, FileOffer { id, name, size }.encode());
    }
    #[cfg(unix)]
    fn accept(l: &Link, id: u64, offset: u64) {
        let offset = Some(offset);
        jdvd(l, FILE_ACCEPT, FileAccept { id, offset }.encode());
    }
    #[cfg(unix)]
    fn chunk(l: &Link, id: u64, offset: u64, data: &[u8]) {
        let data = Bstr(data.to_vec());
        jdvd(l, FILE_CHUNK, FileChunk { id, offset, data }.encode());
    }
    #[cfg(unix)]
    fn done(l: &Link, id: u64, data: &[u8]) {
        let (sha256, name) = (Bstr(Sha256::digest(data).to_vec()), None);
        jdvd(l, FILE_DONE, FileDone { id, sha256, name }.encode());
    }

    /// The bridge's next message, waited for at most 5 s.
    #[track_caller]
    fn next(l: &Link) -> Tagged {
        let wait = Duration::from_secs(5);
        l.rx.recv_timeout(wait).expect("a message")
    }
    /// The next message, which must be of type `want`: its epoch and body.
    #[track_caller]
    fn expect(l: &Link, want: u16) -> (u64, Vec<u8>) {
        let (epoch, (ty, b)) = next(l);
        assert_eq!(ty, want);
        (epoch, b)
    }
    /// Nothing from the bridge within 200 ms (it wakes every 10 ms).
    fn quiet(l: &Link) {
        let got = l.rx.recv_timeout(Duration::from_millis(200));
        assert!(got.is_err(), "unexpected type {:#x}", got.unwrap().1.0);
    }
    #[cfg(unix)]
    fn offered(l: &Link) -> (u64, FileOffer) {
        let (epoch, b) = expect(l, FILE_OFFER);
        (epoch, FileOffer::decode(&b).unwrap())
    }
    fn cancel(b: &[u8]) -> (u64, String) {
        let c = FileCancel::decode(b).unwrap();
        (c.id, c.reason)
    }

    #[cfg(unix)]
    #[test]
    fn an_upload_and_a_download_through_the_channels() {
        let h = Home::new("both");
        let down: Vec<u8> = (0..CHUNK + 100).map(|n| (n % 251) as u8).collect();
        h.file("down.bin", &down);
        let (l, _) = bridge(Some(&h));
        start(&l, 1);
        // The download: the start's rescan offers the file; accepted, it comes in two chunks.
        let (_, o) = offered(&l);
        assert_eq!((o.name.as_str(), o.size), ("down.bin", down.len() as u64));
        accept(&l, o.id, 0);
        let mut got = Vec::new();
        for _ in 0..2 {
            got.extend(FileChunk::decode(&expect(&l, FILE_CHUNK).1).unwrap().data.0);
        }
        assert_eq!(got, down);
        let d = FileDone::decode(&expect(&l, FILE_DONE).1).unwrap();
        assert_eq!(d.sha256.0, Sha256::digest(&down).to_vec());
        done(&l, o.id, &down); // the client's receipt
        // The upload: accepted, stored, the receipt names it, and a rescan offers it at once.
        offer(&l, 1, "up.txt", 5);
        expect(&l, FILE_ACCEPT);
        chunk(&l, 1, 0, b"hello");
        done(&l, 1, b"hello");
        let r = FileDone::decode(&expect(&l, FILE_DONE).1).unwrap();
        assert_eq!(r.name.as_deref(), Some("up.txt"));
        assert_eq!(offered(&l).1.name, "up.txt", "the clock never moved");
        let stored = std::fs::read(h.0.join("jdv-files/up.txt")).unwrap();
        assert_eq!((stored.as_slice(), h.partials()), (&b"hello"[..], 0));
    }

    #[cfg(unix)]
    #[test]
    fn pause_mid_upload_leaves_partial_empty() {
        let h = Home::new("pause");
        let (l, _) = bridge(Some(&h));
        start(&l, 1);
        offer(&l, 1, "a.bin", 2 * CHUNK as u64);
        expect(&l, FILE_ACCEPT);
        chunk(&l, 1, 0, &[7; CHUNK]);
        assert_eq!(h.partials(), 1);
        l.tx.send(Cmd::Pause).unwrap();
        let t = Instant::now();
        while h.partials() > 0 {
            assert!(t.elapsed() < Duration::from_secs(5), "the partial stays");
            std::thread::sleep(Duration::from_millis(5));
        }
        quiet(&l);
    }

    #[cfg(unix)]
    #[test]
    fn the_listing_is_rescanned_every_2_s_while_attached() {
        let h = Home::new("rescan");
        let (l, now) = bridge(Some(&h));
        start(&l, 1);
        quiet(&l); // an empty folder
        h.file("late.txt", b"x");
        now.store(RESCAN_US - 1, Ordering::SeqCst);
        quiet(&l);
        now.store(RESCAN_US, Ordering::SeqCst);
        assert_eq!(offered(&l).1.name, "late.txt");
        // Paused, nothing is scanned however long it is.
        l.tx.send(Cmd::Pause).unwrap();
        h.file("later.txt", b"x");
        now.store(10 * RESCAN_US, Ordering::SeqCst);
        quiet(&l);
    }

    #[cfg(unix)]
    #[test]
    fn each_message_is_tagged_with_its_epoch() {
        let h = Home::new("epoch");
        h.file("a.txt", b"x");
        let (l, _) = bridge(Some(&h));
        start(&l, 3);
        let (e3, first) = offered(&l);
        l.tx.send(Cmd::Pause).unwrap();
        start(&l, 4);
        let (e4, again) = offered(&l);
        assert_eq!((e3, e4, again.name.as_str()), (3, 4, "a.txt"));
        assert!(again.id > first.id, "a new id after the reset");
        offer(&l, 1, "b.txt", 1);
        let (epoch, b) = expect(&l, FILE_ACCEPT);
        assert_eq!((epoch, FileAccept::decode(&b).unwrap().id), (4, 1));
    }

    #[test]
    fn without_storage_offers_are_unavailable_and_nothing_is_offered() {
        let (l, now) = bridge(None);
        start(&l, 1);
        offer(&l, 1, "a.txt", 5);
        let (epoch, b) = expect(&l, FILE_CANCEL);
        assert_eq!((epoch, cancel(&b)), (1, (1, file::UNAVAILABLE.into())));
        now.store(RESCAN_US, Ordering::SeqCst);
        quiet(&l);
    }

    /// The folder is made at the first `start` with file transfer on, once.
    #[cfg(unix)]
    #[test]
    fn the_folder_is_made_at_the_first_start_and_the_opener_called_once() {
        use std::os::unix::fs::PermissionsExt;
        let h = Home::bare("lazy");
        let calls = Arc::new(AtomicU64::new(0));
        let l = spawn_with(h.opener(&calls), || 0);
        offer(&l, 1, "early.txt", 1); // paused: nobody to answer, and nothing opened
        quiet(&l);
        assert!(!h.folder().exists(), "a folder before the first start");
        start(&l, 1); // a `start` without `files`
        offer(&l, 3, "up.txt", 5);
        expect(&l, FILE_ACCEPT);
        let mode = std::fs::metadata(h.folder()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        chunk(&l, 3, 0, b"hello");
        done(&l, 3, b"hello");
        let r = FileDone::decode(&expect(&l, FILE_DONE).1).unwrap();
        assert_eq!(r.name.as_deref(), Some("up.txt"));
        assert_eq!(std::fs::read(h.folder().join("up.txt")).unwrap(), b"hello");
        assert_eq!(offered(&l).1.name, "up.txt"); // the receipt's rescan
        l.tx.send(Cmd::Pause).unwrap();
        start(&l, 2);
        let (epoch, again) = offered(&l);
        assert_eq!(
            (epoch, again.name.as_str()),
            (2, "up.txt"),
            "the storage is kept"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// Under `jdvd --file-transfer off` no folder is made.
    #[cfg(unix)]
    #[test]
    fn a_start_with_files_off_opens_nothing_and_offers_are_unavailable() {
        let h = Home::bare("off");
        let calls = Arc::new(AtomicU64::new(0));
        let l = spawn_with(h.opener(&calls), || 0);
        l.tx.send(Cmd::Start(1, false)).unwrap();
        offer(&l, 1, "a.txt", 5);
        let (epoch, b) = expect(&l, FILE_CANCEL);
        assert_eq!((epoch, cancel(&b)), (1, (1, file::UNAVAILABLE.into())));
        quiet(&l);
        assert!(!h.folder().exists(), "a folder with file transfer off");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[cfg(unix)]
    #[test]
    fn the_full_flag_cancels_both_transfers_with_io() {
        let h = Home::new("full");
        h.file("big.bin", &vec![1; 2 * WINDOW as usize]);
        let (l, _) = bridge(Some(&h));
        start(&l, 1);
        let (_, o) = offered(&l);
        accept(&l, o.id, 0); // the download stops at the window, unacknowledged
        offer(&l, 1, "up.bin", 2 * CHUNK as u64);
        while next(&l).1.0 != FILE_ACCEPT {} // the upload's, among the download's chunks
        assert_eq!(h.partials(), 1);
        l.full.store(true, Ordering::SeqCst);
        let cancels = std::iter::repeat_with(|| next(&l).1).filter(|m| m.0 == FILE_CANCEL);
        let cancels: Vec<_> = cancels.take(2).map(|m| cancel(&m.1)).collect();
        let io = file::IO.to_string();
        assert_eq!(cancels, [(1, io.clone()), (o.id, io)]);
        assert_eq!(h.partials(), 0);
    }

    /// A server offer, a chunk and an ack as the bridge sends them, the id telling them apart.
    fn an_offer(id: u64) -> Tagged {
        let o = FileOffer {
            id,
            name: format!("f{id}"),
            size: 1,
        };
        (1, (FILE_OFFER, o.encode()))
    }
    fn a_chunk(id: u64) -> Tagged {
        let c = FileChunk {
            id,
            offset: 0,
            data: Bstr(vec![0; 8]),
        };
        (1, (FILE_CHUNK, c.encode()))
    }
    fn an_ack(id: u64, offset: u64) -> Tagged {
        let offset = Some(offset);
        (1, (FILE_ACCEPT, FileAccept { id, offset }.encode()))
    }

    /// The channel from the bridge, a limiter, and the ids it writes at `now` after `sent`.
    struct Lim(SyncSender<Tagged>, Receiver<Tagged>, Limiter);
    impl Lim {
        fn new() -> Lim {
            let (tx, rx) = sync_channel(1024);
            Lim(tx, rx, Limiter::default())
        }
        fn drain(&mut self, now: u64, sent: impl IntoIterator<Item = Tagged>) -> Vec<(u16, u64)> {
            sent.into_iter().for_each(|m| self.0.send(m).unwrap());
            let mut got = Vec::new();
            let id = |(ty, b): &Out| match *ty {
                FILE_OFFER => FileOffer::decode(b).unwrap().id,
                FILE_CHUNK => FileChunk::decode(b).unwrap().id,
                _ => FileAccept::decode(b).unwrap().id,
            };
            let w = |m: Tagged| {
                got.push((m.1.0, id(&m.1)));
                Ok::<_, ()>(())
            };
            self.2.drain(&self.1, now, w).unwrap();
            got
        }
    }
    fn offers(ids: impl IntoIterator<Item = u64>) -> Vec<(u16, u64)> {
        ids.into_iter().map(|id| (FILE_OFFER, id)).collect()
    }

    #[test]
    fn the_101st_other_message_in_a_second_waits_for_the_next() {
        let mut l = Lim::new();
        let t = 5 * SECOND_US;
        assert_eq!(l.drain(t, (0..101).map(an_offer)), offers(0..100));
        // The upload's first accept, offset 0, is an other too: it waits behind the held one.
        assert_eq!(l.drain(t + SECOND_US - 1, [an_ack(1, 0)]), []);
        let next = l.drain(t + SECOND_US, [an_offer(101)]);
        assert_eq!(
            next,
            [(FILE_OFFER, 100), (FILE_ACCEPT, 1), (FILE_OFFER, 101)]
        );
    }

    #[test]
    fn chunks_and_acks_pass_at_any_rate() {
        let mut l = Lim::new();
        assert_eq!(l.drain(0, (0..100).map(an_offer)), offers(0..100));
        let fast = (0..500).flat_map(|n| [a_chunk(2), an_ack(1, (n + 1) * ACK_EVERY)]);
        let got = l.drain(1, fast);
        assert_eq!(got.len(), 1000);
        assert!(
            got.iter()
                .all(|&(ty, _)| ty == FILE_CHUNK || ty == FILE_ACCEPT)
        );
    }

    #[test]
    fn a_fast_uploads_acks_are_not_held_back_by_64_offers() {
        let mut l = Lim::new();
        // A rescan's 64 withdrawals spend most of the second; its 64 offers come with the acks.
        assert_eq!(l.drain(0, (100..164).map(an_offer)).len(), 64);
        let mut acked = 0;
        for id in (0..64).map(|n| 2 * n) {
            acked += ACK_EVERY;
            let got = l.drain(id + 1, [an_offer(id), an_ack(1, acked)]);
            // The ack is written in the same drain as it reaches the limiter, held offers or not.
            assert_eq!(got.last(), Some(&(FILE_ACCEPT, 1)), "ack {acked}");
        }
        let held: Vec<_> = (36..64).map(|n| 2 * n).collect();
        assert_eq!(l.drain(SECOND_US, []), offers(held));
    }
}
