//! The file relay's per-transfer checks (protocol §4.4). No I/O and no
//! filesystem access: jdvd decodes each file message with [`crate::file`], passes it here with `now`, and
//! forwards the re-encoded body only on [`Verdict::Forward`].
//!
//! Per transfer: the accept and the chunk sequence, progress acks, `file_cancel`, the stall, `file_done`,
//! the receipt and the audit [`Record`]. [`FileRelay`], the connection's policy over its transfers, takes
//! the raw bodies and returns [`Action`]s: uploads, the agent's offers and downloads, the stall timer,
//! jdvd's own cancel and the detach, the rate caps and the session's quota.

use std::fmt;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::control::Control;
use crate::file_name;
use crate::file_quota::Quota;

use crate::file::{
    ACK_EVERY, BAD_HASH, BAD_NAME, BUSY, CANCELLED, CHUNK, DENIED, EXISTS, FileAccept, FileCancel,
    FileChunk, FileDone, FileOffer, GONE, IO, MAX_FILE, MAX_OFFERS, NO_SPACE, QUOTA, SEQUENCE,
    SPACE_FLOOR, STALL_SECS, TIMEOUT, TOO_LARGE, UNAVAILABLE, WINDOW, quota_cancel,
};

/// At most one audit line a minute for the agent's dropped file messages, and for the client's
/// refused offers folded.
const SUMMARY_EVERY: Duration = Duration::from_secs(60);

/// The refused client offers that get their own Record in a `SUMMARY_EVERY` window; past
/// that they are folded.
const RECORDED_REFUSALS: u32 = 10;

/// The client's file messages a second other than chunks and full acks; over it,
/// `bad_message`.
pub const CLIENT_PER_SECOND: u32 = 100;

/// The client's ignored file messages a second; over it, `bad_message`.
pub const IGNORED_PER_SECOND: u32 = 100;

/// A second's cap on the agent's file messages other than chunks and the upload's
/// acks advancing ≥ 262144 bytes or to all the bytes sent; over it, dropped and counted.
pub const AGENT_PER_SECOND: u32 = 200;

/// A fixed one-second window of counted messages: its start and the count in it.
#[derive(Debug, Default)]
struct Rate(Option<(Instant, u32)>);

impl Rate {
    /// Counts one message at `now`; true when it is over `cap` in its second.
    fn over(&mut self, now: Instant, cap: u32) -> bool {
        self.over_in(now, cap, Duration::from_secs(1))
    }

    /// As [`Rate::over`], in a window `len` long from its first message.
    fn over_in(&mut self, now: Instant, cap: u32, len: Duration) -> bool {
        if self
            .0
            .is_some_and(|(t, _)| now.saturating_duration_since(t) >= len)
        {
            self.0 = None;
        }
        let (_, n) = self.0.get_or_insert((now, 0));
        *n = n.saturating_add(1);
        *n > cap
    }
}

/// A count written as one audit line at most once every `SUMMARY_EVERY`.
#[derive(Debug, Default)]
struct Tally {
    n: u64,
    /// When the last line was written.
    last: Option<Instant>,
}

impl Tally {
    fn add(&mut self) {
        self.n = self.n.saturating_add(1);
    }

    /// The count, taken, when it is non-zero and the line is due at `now` (or `now_anyway`).
    fn take(&mut self, now: Instant, now_anyway: bool) -> Option<u64> {
        let due = now_anyway
            || self
                .last
                .is_none_or(|t| now.saturating_duration_since(t) >= SUMMARY_EVERY);
        if self.n == 0 || !due {
            return None;
        }
        self.last = Some(now);
        Some(std::mem::take(&mut self.n))
    }
}

/// The outcome of a transfer that ended with its receipt (the audit line's `outcome=done`).
pub const DONE: &str = "done";

/// The outcome of a transfer its connection's detach ended; not a `file_cancel` reason, never sent.
pub const DETACHED: &str = "detached";

/// The `file_cancel` reasons; any other reads as [`CANCELLED`].
const REASONS: [&str; 15] = [
    CANCELLED,
    BAD_NAME,
    TOO_LARGE,
    EXISTS,
    NO_SPACE,
    SPACE_FLOOR,
    BUSY,
    SEQUENCE,
    BAD_HASH,
    TIMEOUT,
    GONE,
    IO,
    DENIED,
    UNAVAILABLE,
    QUOTA,
];

/// A `file_cancel` reason as `REASONS` reads it.
pub fn reason(r: &str) -> &'static str {
    REASONS.into_iter().find(|k| *k == r).unwrap_or(CANCELLED)
}

/// A decoded file message, borrowed so a chunk's data is never copied.
#[derive(Debug, Clone, Copy)]
pub enum Msg<'a> {
    Offer(&'a FileOffer),
    Accept(&'a FileAccept),
    Chunk(&'a FileChunk),
    Done(&'a FileDone),
    Cancel(&'a FileCancel),
}

impl Msg<'_> {
    fn id(&self) -> u64 {
        match self {
            Msg::Offer(m) => m.id,
            Msg::Accept(m) => m.id,
            Msg::Chunk(m) => m.id,
            Msg::Done(m) => m.id,
            Msg::Cancel(m) => m.id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Send the message on to the other side. `full_ack` is true only for a progress `file_accept` that
    /// advanced the offset by at least `ACK_EVERY` or to all the bytes sent (the client's rate cap counts the others).
    Forward { full_ack: bool },
    /// Send nothing; the transfer goes on.
    Ignore,
    /// End the transfer with `file_cancel` to both sides with this reason (a [`crate::file`] constant).
    Cancel(&'static str),
    /// The message was a `file_cancel`: the transfer is over with this reason, read as `reason` says. Send the
    /// other side a `file_cancel` with it.
    Ended(&'static str),
    /// The message was the receiver's receipt, its hash equal to the sender's: forward it; the transfer is
    /// over with [`DONE`].
    Done,
}

/// Any forwarded message but a full progress ack.
const FORWARD: Verdict = Verdict::Forward { full_ack: false };

/// One transfer, an upload or a download: the same rules hold in either direction.
#[derive(Debug)]
pub struct Transfer {
    id: u64,
    name: String,
    size: u64,
    accepted: bool,
    /// Bytes the sender has sent, the next chunk's `offset`.
    sent: u64,
    /// The receiver's last acknowledged offset.
    acked: u64,
    /// The hash of the sender's `file_done`, once it has been sent.
    sha256: Option<Vec<u8>>,
    /// jdvd's own hash of the chunks it forwarded.
    relayed: Sha256,
    /// The name the accepted receipt gave the stored file; only an upload's has one.
    stored: Option<String>,
    /// When the offer arrived, for the Record's milliseconds.
    started: Instant,
    /// When the last message for this transfer arrived.
    last: Instant,
    /// [`DONE`] or the reason it ended with, once it has; every later message is ignored.
    ended: Option<&'static str>,
}

/// Which way the file goes, read from the offer's id: odd from the client, even from the server (§4.4 Ids).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Upload,
    Download,
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Direction::Upload => "upload",
            Direction::Download => "download",
        })
    }
}

/// The audit line for one ended transfer; its `Display` is the line jdvd writes to `jdv::file`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub session: String,
    pub user: String,
    pub direction: Direction,
    pub name: String,
    /// The name the receipt says the upload was stored as, `None` (written `-`) if none did.
    pub stored: Option<String>,
    pub size: u64,
    /// Bytes the sender sent.
    pub bytes: u64,
    /// The sender's hash in lowercase hex, `None` (written `-`) if its `file_done` never came.
    pub sha256: Option<String>,
    /// jdvd's own hash of the bytes it forwarded, in lowercase hex: `None` (written `-`) unless the
    /// transfer was accepted and every byte went through, the last to a client queue that took it.
    pub relay_sha256: Option<String>,
    /// [`DONE`], a [`crate::file`] reason, or `detached`.
    pub outcome: &'static str,
    /// From the offer to the end.
    pub ms: u64,
}

impl fmt::Display for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "file session={} user=\"{}\" dir={} name=\"{}\" ",
            self.session,
            self.user.escape_debug(),
            self.direction,
            self.name.escape_debug(),
        )?;
        match &self.stored {
            Some(s) => write!(f, "stored=\"{}\" ", s.escape_debug())?,
            None => f.write_str("stored=- ")?,
        }
        write!(
            f,
            "size={} bytes={} sha256={} relay_sha256={} outcome={} ms={}",
            self.size,
            self.bytes,
            self.sha256.as_deref().unwrap_or("-"),
            self.relay_sha256.as_deref().unwrap_or("-"),
            self.outcome,
            self.ms,
        )
    }
}

/// Lowercase hex.
fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

impl Transfer {
    /// From an offer the caller has already checked (its name, `MAX_FILE`, one in flight).
    pub fn new(offer: &FileOffer, now: Instant) -> Self {
        Transfer {
            id: offer.id,
            name: offer.name.clone(),
            size: offer.size,
            accepted: false,
            sent: 0,
            acked: 0,
            sha256: None,
            relayed: Sha256::new(),
            stored: None,
            started: now,
            last: now,
            ended: None,
        }
    }

    pub fn direction(&self) -> Direction {
        if self.id % 2 == 1 {
            Direction::Upload
        } else {
            Direction::Download
        }
    }

    /// Ends the transfer with `outcome` unless it has already ended (a [`Verdict::Done`] or
    /// [`Verdict::Ended`] keeps its own), and returns its audit Record. For a [`Verdict::Cancel`], a
    /// stall, a refused offer or a detach, `outcome` is the reason.
    pub fn finish(
        &mut self,
        outcome: &'static str,
        session: &str,
        user: &str,
        now: Instant,
    ) -> Record {
        let outcome = *self.ended.get_or_insert(outcome);
        let ms = now.saturating_duration_since(self.started).as_millis();
        Record {
            session: session.into(),
            user: user.into(),
            direction: self.direction(),
            name: self.name.clone(),
            stored: self.stored.clone(),
            size: self.size,
            bytes: self.sent,
            sha256: self.sha256.as_deref().map(hex),
            relay_sha256: (self.accepted && self.sent == self.size)
                .then(|| hex(&self.relayed.clone().finalize())),
            outcome,
            ms: u64::try_from(ms).unwrap_or(u64::MAX),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Bytes sent so far.
    pub fn sent(&self) -> u64 {
        self.sent
    }

    pub fn accepted(&self) -> bool {
        self.accepted
    }

    /// When the last message for this transfer arrived.
    pub fn last(&self) -> Instant {
        self.last
    }

    /// The hash of the sender's `file_done`, once it has been sent.
    pub fn sha256(&self) -> Option<&[u8]> {
        self.sha256.as_deref()
    }

    /// [`DONE`] after the receipt, or the reason of the `file_cancel` that ended the transfer. A
    /// [`Verdict::Cancel`] isn't recorded here: the caller ends the transfer itself.
    pub fn ended(&self) -> Option<&'static str> {
        self.ended
    }

    /// `STALL_SECS` without a message, for a transfer that hasn't ended.
    pub fn stalled(&self, now: Instant) -> bool {
        self.ended.is_none()
            && now.saturating_duration_since(self.last) >= Duration::from_secs(STALL_SECS)
    }

    /// Either side's `file_cancel` ends the transfer with its reason.
    fn cancel(&mut self, c: &FileCancel) -> Verdict {
        let r = reason(&c.reason);
        self.ended = Some(r);
        Verdict::Ended(r)
    }

    /// §4.4 Window: a progress ack advances the offset, never past the bytes sent.
    fn ack(&mut self, a: &FileAccept) -> Verdict {
        let offset = a.offset.unwrap_or(0);
        if offset == self.acked {
            return Verdict::Ignore;
        }
        if offset < self.acked || offset > self.sent {
            return Verdict::Cancel(SEQUENCE);
        }
        let full_ack = self.full_ack(offset);
        self.acked = offset;
        Verdict::Forward { full_ack }
    }

    /// Whether a progress ack to `offset` would be forwarded as advancing the offset by at least
    /// `ACK_EVERY` or to all the bytes sent, the acks the rate cap doesn't count.
    pub fn full_ack(&self, offset: u64) -> bool {
        self.accepted
            && self.ended.is_none()
            && offset > self.acked
            && offset <= self.sent
            && (offset - self.acked >= ACK_EVERY || offset == self.sent)
    }

    /// A message from the offer's receiver.
    pub fn from_receiver(&mut self, msg: Msg<'_>, now: Instant) -> Verdict {
        if msg.id() != self.id || self.ended.is_some() {
            return Verdict::Ignore;
        }
        self.last = now;
        match msg {
            Msg::Accept(a) if !self.accepted => {
                if a.offset.unwrap_or(0) != 0 {
                    // An offset beyond the 0 bytes sent (§4.4 Window).
                    return Verdict::Cancel(SEQUENCE);
                }
                self.accepted = true;
                FORWARD
            }
            Msg::Accept(a) => self.ack(a),
            Msg::Cancel(c) => self.cancel(c),
            Msg::Done(d) => self.receipt(d),
            // Only the sender sends chunks.
            Msg::Chunk(_) => Verdict::Cancel(SEQUENCE),
            Msg::Offer(_) => Verdict::Ignore,
        }
    }

    /// A message from the offer's sender.
    pub fn from_sender(&mut self, msg: Msg<'_>, now: Instant) -> Verdict {
        if msg.id() != self.id || self.ended.is_some() {
            return Verdict::Ignore;
        }
        self.last = now;
        match msg {
            Msg::Chunk(c) => self.chunk(c),
            Msg::Cancel(c) => self.cancel(c),
            Msg::Done(d) => self.done(d),
            // Only the receiver accepts.
            Msg::Accept(_) => Verdict::Cancel(SEQUENCE),
            Msg::Offer(_) => Verdict::Ignore,
        }
    }

    /// §4.4 Order: the sender's `file_done` once, after the accept, with all `size` bytes sent.
    fn done(&mut self, d: &FileDone) -> Verdict {
        if !self.accepted || self.sent != self.size || self.sha256.is_some() {
            return Verdict::Cancel(SEQUENCE);
        }
        self.sha256 = Some(d.sha256.0.clone());
        FORWARD
    }

    /// The receipt, only after the sender's `file_done`, with its hash and, if it names the stored
    /// file, a name `file_name::check` allows.
    fn receipt(&mut self, d: &FileDone) -> Verdict {
        let Some(sent) = &self.sha256 else {
            return Verdict::Cancel(SEQUENCE);
        };
        if d.sha256.0 != *sent {
            return Verdict::Cancel(BAD_HASH);
        }
        if d.name
            .as_deref()
            .is_some_and(|n| file_name::check(n).is_err())
        {
            return Verdict::Cancel(BAD_NAME);
        }
        self.stored = d.name.clone();
        self.ended = Some(DONE);
        Verdict::Done
    }

    /// §4.4 Order and Window: after the accept, from the bytes sent so far, exactly `CHUNK` bytes except
    /// the last, which carries 1..=`CHUNK` and ends at `size`, never more than `WINDOW` beyond the ack.
    fn chunk(&mut self, c: &FileChunk) -> Verdict {
        let len = c.data.0.len();
        let end = self.sent.saturating_add(len as u64);
        let sized = len == CHUNK || ((1..=CHUNK).contains(&len) && end == self.size);
        if !self.accepted
            || c.offset != self.sent
            || !sized
            || end > self.size
            || end > self.acked.saturating_add(WINDOW)
        {
            return Verdict::Cancel(SEQUENCE);
        }
        self.sent = end;
        self.relayed.update(&c.data.0);
        FORWARD
    }
}

/// The file-channel message types (protocol §2).
pub const FILE_OFFER: u16 = 0x0500;
pub const FILE_ACCEPT: u16 = 0x0501;
pub const FILE_CHUNK: u16 = 0x0502;
pub const FILE_DONE: u16 = 0x0503;
pub const FILE_CANCEL: u16 = 0x0504;

/// What jdvd does with one file message; [`FileRelay`] returns them in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Send this type and re-encoded body to the agent.
    ToAgent(u16, Vec<u8>),
    /// Send this type and re-encoded body to the client.
    ToClient(u16, Vec<u8>),
    /// Close the client with `error bad_message` (protocol §1.1).
    BadMessage,
    /// The agent broke a fatal rule (local-channel §2).
    AgentFatal,
    /// A transfer or a refused offer ended: write its audit line.
    Record(Record),
    /// Write this audit line, the count of the agent's dropped file messages or of the client's
    /// refused offers folded, or the quota's "reached" line, to `jdv::file`.
    Summary(String),
    /// Nothing sent: the message named no live offer or transfer, or changed nothing (the client's rate cap counts these).
    Ignored,
}

/// A decoded file message, owned.
enum Body {
    Offer(FileOffer),
    Accept(FileAccept),
    Chunk(FileChunk),
    Done(FileDone),
    Cancel(FileCancel),
}

impl Body {
    fn decode(ty: u16, body: &[u8]) -> Option<Body> {
        match ty {
            FILE_OFFER => FileOffer::decode(body).ok().map(Body::Offer),
            FILE_ACCEPT => FileAccept::decode(body).ok().map(Body::Accept),
            FILE_CHUNK => FileChunk::decode(body).ok().map(Body::Chunk),
            FILE_DONE => FileDone::decode(body).ok().map(Body::Done),
            FILE_CANCEL => FileCancel::decode(body).ok().map(Body::Cancel),
            _ => None,
        }
    }

    fn msg(&self) -> Msg<'_> {
        match self {
            Body::Offer(m) => Msg::Offer(m),
            Body::Accept(m) => Msg::Accept(m),
            Body::Chunk(m) => Msg::Chunk(m),
            Body::Done(m) => Msg::Done(m),
            Body::Cancel(m) => Msg::Cancel(m),
        }
    }

    /// The re-encoded body: unknown keys are not carried.
    fn encode(&self) -> Vec<u8> {
        match self {
            Body::Offer(m) => m.encode(),
            Body::Accept(m) => m.encode(),
            Body::Chunk(m) => m.encode(),
            Body::Done(m) => m.encode(),
            Body::Cancel(m) => m.encode(),
        }
    }
}

fn cancel_body(id: u64, reason: &str) -> Vec<u8> {
    let reason = reason.into();
    FileCancel { id, reason }.encode()
}

/// One attached connection's file state: fresh at each attach.
#[derive(Debug)]
pub struct FileRelay {
    session: String,
    user: String,
    /// `jdvd --file-transfer`.
    enabled: bool,
    /// The client's offer, pending until the agent accepts it, then in flight: one at a time.
    upload: Option<Transfer>,
    /// The agent's live offers, at most `MAX_OFFERS`; an offer stays live after its download's receipt.
    offers: Vec<FileOffer>,
    /// The download in flight, from the client's accept of a live offer: one at a time.
    download: Option<Transfer>,
    /// Agent file messages dropped since their last [`Action::Summary`].
    dropped: Tally,
    /// The client's refused offers in the current window, and those past `RECORDED_REFUSALS` in it,
    /// folded since their last [`Action::Summary`].
    refusals: Rate,
    folded: Tally,
    /// The session's quota, handed from one attach's relay to the next.
    quota: Quota,
    /// The client's counted file messages, its ignored ones, and the agent's file messages
    /// other than chunks and the upload's acks advancing ≥ 262144 bytes or to all the bytes sent.
    client_rate: Rate,
    client_ignored: Rate,
    agent_rate: Rate,
}

impl FileRelay {
    pub fn new(session: &str, user: &str, enabled: bool) -> Self {
        FileRelay {
            session: session.into(),
            user: user.into(),
            enabled,
            upload: None,
            offers: Vec::new(),
            download: None,
            dropped: Tally::default(),
            refusals: Rate::default(),
            folded: Tally::default(),
            quota: Quota::default(),
            client_rate: Rate::default(),
            client_ignored: Rate::default(),
            agent_rate: Rate::default(),
        }
    }

    /// This relay with the session's quota `q`, taken from the relay before it.
    pub fn with_quota(mut self, q: Quota) -> Self {
        self.quota = q;
        self
    }

    /// The session's quota, taken for the next relay; this one is left an empty one.
    pub fn take_quota(&mut self) -> Quota {
        std::mem::take(&mut self.quota)
    }

    /// Drops the agent's offer `id` as if it had never been made (one the client's queue refused).
    pub fn forget(&mut self, id: u64) {
        self.withdraw(id);
    }

    /// Each transfer `STALL_SECS` without a message is cancelled `timeout` to both sides, with its
    /// Record; then the summary of the agent's messages dropped since the last one, and its fold
    /// line of the client's refused offers, each once a minute is up (never at once: only `detach`
    /// writes them early).
    pub fn tick(&mut self, now: Instant) -> Vec<Action> {
        let mut out = Vec::new();
        for d in [Direction::Upload, Direction::Download] {
            let slot = self.slot(d == Direction::Upload);
            if slot.as_ref().is_some_and(|t| t.stalled(now)) {
                out.extend(self.cancel(d, TIMEOUT, now, None));
            }
        }
        out.extend(self.summary(now, false));
        out.extend(self.fold(now, false));
        out
    }

    /// jdvd's own cancel (a client queue that refused the transfer's message: `io`): ends the transfer
    /// going `d`, if any, with `reason` to both sides and its Record; a download's offer is withdrawn
    /// as well. `refused` is the type of the message the client's queue refused, if that is why: a
    /// refused chunk never reached the client, so the Record has no `relay_sha256`.
    pub fn cancel(
        &mut self,
        d: Direction,
        reason: &'static str,
        now: Instant,
        refused: Option<u16>,
    ) -> Vec<Action> {
        let Some(mut t) = self.slot(d == Direction::Upload).take() else {
            return Vec::new();
        };
        let id = t.id();
        self.withdraw(id);
        let mut rec = t.finish(reason, &self.session, &self.user, now);
        if refused == Some(FILE_CHUNK) {
            rec.relay_sha256 = None;
        }
        vec![
            Action::ToClient(FILE_CANCEL, cancel_body(id, reason)),
            Action::ToAgent(FILE_CANCEL, cancel_body(id, reason)),
            Action::Record(rec),
        ]
    }

    /// The connection is gone. Every transfer ends with [`DETACHED`] and its Record, and the offers
    /// with it; nothing is sent (the agent's `pause` discards its side). The agent's pending
    /// dropped-message line, then the client's pending fold line of refused offers, are written at
    /// once, as `tick` and `drop_agent` write theirs only when a minute is up.
    pub fn detach(&mut self, now: Instant) -> Vec<Action> {
        self.offers.clear();
        let mut out: Vec<_> = [self.upload.take(), self.download.take()]
            .into_iter()
            .flatten()
            .map(|mut t| Action::Record(t.finish(DETACHED, &self.session, &self.user, now)))
            .collect();
        out.extend(self.summary(now, true));
        out.extend(self.fold(now, true));
        out
    }

    /// The agent ended under a client that stays attached (a console host's sign-out): each
    /// transfer ends `io` and each other live offer is withdrawn `gone`, to the client alone, with each transfer's
    /// Record. Nothing goes to the agent, which is gone.
    pub fn agent_ended(&mut self, now: Instant) -> Vec<Action> {
        let mut out = Vec::new();
        for mut t in [self.upload.take(), self.download.take()]
            .into_iter()
            .flatten()
        {
            self.withdraw(t.id());
            out.push(Action::ToClient(FILE_CANCEL, cancel_body(t.id(), IO)));
            out.push(Action::Record(t.finish(IO, &self.session, &self.user, now)));
        }
        let offers = std::mem::take(&mut self.offers);
        out.extend(
            offers
                .iter()
                .map(|o| Action::ToClient(FILE_CANCEL, cancel_body(o.id, GONE))),
        );
        out
    }

    fn live(&self, id: u64) -> bool {
        self.offers.iter().any(|o| o.id == id)
    }

    fn withdraw(&mut self, id: u64) {
        self.offers.retain(|o| o.id != id);
    }

    fn slot(&mut self, upload: bool) -> &mut Option<Transfer> {
        if upload {
            &mut self.upload
        } else {
            &mut self.download
        }
    }

    /// An agent offer: forwarded to the client and kept live, or dropped and counted.
    fn server_offer(&mut self, o: &FileOffer, now: Instant, epoch_open: bool) -> Vec<Action> {
        let drop = !epoch_open
            || file_name::check(&o.name).is_err()
            || o.size > MAX_FILE
            || self.live(o.id)
            || self.offers.len() >= MAX_OFFERS;
        if drop {
            return self.drop_agent(now);
        }
        self.offers.push(o.clone());
        vec![Action::ToClient(FILE_OFFER, o.encode())]
    }

    /// Counts a dropped agent message, with the summary line at most once a minute.
    fn drop_agent(&mut self, now: Instant) -> Vec<Action> {
        self.dropped.add();
        let mut out = vec![Action::Ignored];
        out.extend(self.summary(now, false));
        out
    }

    /// The audit line for the agent's dropped messages, if there are any and a minute has passed since
    /// the last, or at once when `detached`.
    fn summary(&mut self, now: Instant, detached: bool) -> Option<Action> {
        let n = self.dropped.take(now, detached)?;
        let line = format!("agent[{}]: {n} file messages dropped", self.session);
        Some(Action::Summary(line))
    }

    /// The fold line for the client's refused offers past `RECORDED_REFUSALS` a minute, if there
    /// are any and a minute has passed since the last, or at once when `detached`.
    fn fold(&mut self, now: Instant, detached: bool) -> Option<Action> {
        let n = self.folded.take(now, detached)?;
        let line = format!("client[{}]: {n} refused file offers folded", self.session);
        Some(Action::Summary(line))
    }

    /// A refused client offer's, or quota-refused client accept's, Record; past `RECORDED_REFUSALS` in
    /// its minute none, and it is folded.
    fn refusal(&mut self, mut t: Transfer, r: &'static str, now: Instant) -> Option<Action> {
        if self.refusals.over_in(now, RECORDED_REFUSALS, SUMMARY_EVERY) {
            self.folded.add();
            return None;
        }
        Some(Action::Record(t.finish(r, &self.session, &self.user, now)))
    }

    /// A quota refusal of transfer `id` of `size` bytes: the client's cancel with its retry time
    /// (`retry_s`), and the session's "reached" line when it is due, which the
    /// caller puts last, outside the fold.
    fn quota_refused(&mut self, id: u64, size: u64, now: Instant) -> (Action, Option<Action>) {
        let retry_s = self.quota.retry_s(now, size);
        let cancel = Action::ToClient(FILE_CANCEL, quota_cancel(id, retry_s));
        let reached = self.quota.reached(now).then(|| {
            let (q, l) = (&self.quota, self.quota.limits());
            Action::Summary(format!(
                "file quota session={} user=\"{}\" reached held={} held_bytes={} limit={} \
                 limit_bytes={} retry_s={retry_s}",
                self.session,
                self.user.escape_debug(),
                q.held(),
                q.bytes(),
                l.transfers(),
                l.bytes(),
            ))
        });
        (cancel, reached)
    }

    /// A client accept of a live offer other than the download's: starts that download, counted by the
    /// quota, or, while one is in flight (`busy`, uncounted) or over the quota, cancels it to both sides,
    /// withdraws the offer and records it, a `quota` one through the fold.
    fn start(&mut self, m: &Body, now: Instant) -> Option<Vec<Action>> {
        let Body::Accept(a) = m else { return None };
        if self.download.as_ref().is_some_and(|t| t.id() == a.id) {
            return None;
        }
        let mut t = Transfer::new(self.offers.iter().find(|o| o.id == a.id)?, now);
        let r = if self.download.is_some() {
            BUSY
        } else if self.quota.take(now, t.size()) {
            self.download = Some(t);
            return None;
        } else {
            QUOTA
        };
        self.withdraw(a.id);
        let (client, reached) = if r == BUSY {
            (Action::ToClient(FILE_CANCEL, cancel_body(a.id, r)), None)
        } else {
            self.quota_refused(a.id, t.size(), now)
        };
        let mut out = vec![client, Action::ToAgent(FILE_CANCEL, cancel_body(a.id, r))];
        if r == BUSY {
            out.push(Action::Record(t.finish(
                BUSY,
                &self.session,
                &self.user,
                now,
            )));
        } else {
            out.extend(self.refusal(t, QUOTA, now));
        }
        out.extend(reached);
        Some(out)
    }

    /// Whether `m` is a full progress ack (`Transfer::full_ack`) of the live upload, or download, the
    /// acks neither side's rate cap counts.
    fn full_ack(&self, m: &Body, upload: bool) -> bool {
        let Body::Accept(a) = m else { return false };
        let t = if upload { &self.upload } else { &self.download };
        t.as_ref()
            .is_some_and(|t| t.id() == a.id && t.full_ack(a.offset.unwrap_or(0)))
    }

    /// A message naming no transfer: the agent's `file_cancel` of a live offer withdraws it; anything
    /// else, a client's cancel of an offer it hasn't accepted included, is ignored.
    fn no_transfer(&mut self, m: &Body, from_client: bool) -> Vec<Action> {
        match m {
            Body::Cancel(c) if !from_client && self.live(c.id) => {
                self.withdraw(c.id);
                let body = cancel_body(c.id, reason(&c.reason));
                vec![Action::ToClient(FILE_CANCEL, body)]
            }
            _ => vec![Action::Ignored],
        }
    }

    /// One client file message of type `ty`. Over `CLIENT_PER_SECOND` messages a second other than
    /// chunks and full acks, or over `IGNORED_PER_SECOND` ignored ones, is `bad_message`.
    pub fn from_client(&mut self, ty: u16, b: &[u8], now: Instant) -> Vec<Action> {
        let Some(mut m) = Body::decode(ty, b) else {
            return vec![Action::BadMessage];
        };
        // The client acks only downloads.
        let exempt = matches!(m, Body::Chunk(_)) || self.full_ack(&m, false);
        if !exempt && self.client_rate.over(now, CLIENT_PER_SECOND) {
            return vec![Action::BadMessage];
        }
        let out = match &mut m {
            Body::Offer(o) => self.offer(o, now),
            Body::Done(d) => {
                // Only the agent's receipt for an upload names the stored file.
                d.name = None;
                self.step(ty, &m, true, now)
            }
            _ => self.step(ty, &m, true, now),
        };
        if out == [Action::Ignored] && self.client_ignored.over(now, IGNORED_PER_SECOND) {
            return vec![Action::BadMessage];
        }
        out
    }

    /// One agent file message of type `ty`; `epoch_open` is whether the agent's epoch has started.
    pub fn from_agent(&mut self, ty: u16, b: &[u8], now: Instant, epoch_open: bool) -> Vec<Action> {
        let Some(mut m) = Body::decode(ty, b) else {
            return vec![Action::AgentFatal];
        };
        match &m {
            // An agent offer with an odd id: fatal, as for clipboard.
            Body::Offer(o) if !o.id.is_multiple_of(2) => return vec![Action::AgentFatal],
            // Chunks and the upload's full acks pass; over the cap, the rest is dropped and
            // counted. The agent acks only uploads.
            Body::Chunk(_) => {}
            _ if self.full_ack(&m, true) => {}
            _ if self.agent_rate.over(now, AGENT_PER_SECOND) => return self.drop_agent(now),
            _ => {}
        }
        match &mut m {
            Body::Offer(o) if self.enabled => return self.server_offer(o, now, epoch_open),
            // Only the agent's receipt for an upload names the stored file.
            Body::Done(d) if d.id.is_multiple_of(2) => d.name = None,
            _ => {}
        }
        // Dropped outside an open epoch (local-channel §3) or with transfers off.
        if !epoch_open || !self.enabled {
            return vec![Action::Ignored];
        }
        self.step(ty, &m, false, now)
    }

    /// A client offer: an even id is `bad_message`; a refused one is answered, never
    /// forwarded, and recorded, or past `RECORDED_REFUSALS` in its minute folded. The
    /// order: `denied` (uncounted), a full quota (`quota`, uncounted), `bad_name`, `too_large` and
    /// `busy` (each counted, 0 bytes), then the size past the quota's bytes (`quota`, uncounted); a
    /// forwarded offer counts its size.
    fn offer(&mut self, o: &FileOffer, now: Instant) -> Vec<Action> {
        if o.id.is_multiple_of(2) {
            return vec![Action::BadMessage];
        }
        let counted = [
            (file_name::check(&o.name).is_err(), BAD_NAME),
            (o.size > MAX_FILE, TOO_LARGE),
            (self.upload.is_some(), BUSY),
        ];
        let refused = if !self.enabled {
            Some(DENIED)
        } else if self.quota.full(now) {
            Some(QUOTA)
        } else if let Some((_, r)) = counted.into_iter().find(|(no, _)| *no) {
            // Not full, so a 0-byte take passes.
            self.quota.take(now, 0);
            Some(r)
        } else if !self.quota.take(now, o.size) {
            Some(QUOTA)
        } else {
            None
        };
        if let Some(r) = refused {
            let (cancel, reached) = if r == QUOTA {
                self.quota_refused(o.id, o.size, now)
            } else {
                (Action::ToClient(FILE_CANCEL, cancel_body(o.id, r)), None)
            };
            let rec = self.refusal(Transfer::new(o, now), r, now);
            return [cancel].into_iter().chain(rec).chain(reached).collect();
        }
        self.upload = Some(Transfer::new(o, now));
        vec![Action::ToAgent(FILE_OFFER, o.encode())]
    }

    /// Passes `m` to the transfer it names, an upload (odd id, sent by the client) or a download (even
    /// id, sent by the agent), and carries out `Transfer`'s verdict; a forwarded message goes to the other
    /// side. A download that ends other than with its receipt withdraws its offer.
    fn step(&mut self, ty: u16, m: &Body, from_client: bool, now: Instant) -> Vec<Action> {
        let id = m.msg().id();
        let upload = !id.is_multiple_of(2);
        if !upload
            && from_client
            && let Some(out) = self.start(m, now)
        {
            return out;
        }
        let Some(mut t) = self.slot(upload).take_if(|t| t.id() == id) else {
            return self.no_transfer(m, from_client);
        };
        let v = if from_client == upload {
            t.from_sender(m.msg(), now)
        } else {
            t.from_receiver(m.msg(), now)
        };
        let to: fn(u16, Vec<u8>) -> Action = if from_client {
            Action::ToAgent
        } else {
            Action::ToClient
        };
        let c = |r: &str| cancel_body(id, r);
        let (mut out, ended) = match v {
            Verdict::Forward { .. } => (vec![to(ty, m.encode())], None),
            Verdict::Ignore => (vec![Action::Ignored], None),
            Verdict::Cancel(r) => {
                let client = Action::ToClient(FILE_CANCEL, c(r));
                (vec![client, Action::ToAgent(FILE_CANCEL, c(r))], Some(r))
            }
            Verdict::Ended(r) => (vec![to(FILE_CANCEL, c(r))], Some(r)),
            Verdict::Done => (vec![to(ty, m.encode())], Some(DONE)),
        };
        if let Some(outcome) = ended {
            let rec = t.finish(outcome, &self.session, &self.user, now);
            out.push(Action::Record(rec));
            if outcome != DONE {
                self.withdraw(id);
            }
        } else {
            *self.slot(upload) = Some(t);
        }
        out
    }

    /// Fuzzing's bounds: at most `MAX_OFFERS` live offers, and each slot empty or holding one
    /// live transfer going its own way.
    #[cfg(any(test, feature = "fuzzing"))]
    pub(crate) fn check_bounds(&self) {
        assert!(
            self.offers.len() <= MAX_OFFERS,
            "more than MAX_OFFERS offers"
        );
        for (t, d) in [
            (&self.upload, Direction::Upload),
            (&self.download, Direction::Download),
        ] {
            let live = t
                .as_ref()
                .is_none_or(|t| t.direction() == d && t.ended().is_none());
            assert!(live, "the {d} slot holds an ended or wrong-way transfer");
        }
    }

    /// Fuzzing's view of the upload, or the download, once accepted: its id, bytes sent and size.
    #[cfg(any(test, feature = "fuzzing"))]
    pub(crate) fn accepted_transfer(&self, upload: bool) -> Option<(u64, u64, u64)> {
        let t = if upload { &self.upload } else { &self.download };
        t.as_ref()
            .filter(|t| t.accepted())
            .map(|t| (t.id(), t.sent(), t.size()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Bstr;
    use crate::file_quota::{QUOTA_BYTES, QUOTA_TRANSFERS, QuotaLimits};
    use std::time::Duration;

    const ID: u64 = 3;
    const C: u64 = CHUNK as u64;

    /// The fake clock: a fixed origin and offsets from it; the code under test never reads the real clock.
    fn at(t0: Instant, secs: u64) -> Instant {
        t0 + Duration::from_secs(secs)
    }

    fn transfer(size: u64, t0: Instant) -> Transfer {
        let offer = FileOffer {
            id: ID,
            name: "report.txt".into(),
            size,
        };
        Transfer::new(&offer, t0)
    }

    fn accept(offset: Option<u64>) -> FileAccept {
        FileAccept { id: ID, offset }
    }

    fn chunk(offset: u64, len: usize) -> FileChunk {
        FileChunk {
            id: ID,
            offset,
            data: Bstr(vec![0x5a; len]),
        }
    }

    /// An accepted transfer of `size` bytes, as the receiver's first `file_accept` leaves it.
    fn accepted(size: u64, t0: Instant) -> Transfer {
        let mut t = transfer(size, t0);
        assert_eq!(t.from_receiver(Msg::Accept(&accept(None)), t0), FORWARD);
        t
    }

    /// Sends full chunks from `sent` while they stay inside the size and the window.
    fn send_full(t: &mut Transfer, n: u64, now: Instant) {
        for _ in 0..n {
            let c = chunk(t.sent(), CHUNK);
            assert_eq!(t.from_sender(Msg::Chunk(&c), now), FORWARD);
        }
    }

    #[test]
    fn upload_chunks_forwarded_after_accept() {
        // An upload: the client sends, the agent receives; the last chunk is short and ends at size.
        let t0 = Instant::now();
        let mut t = transfer(2 * C + 5, t0);
        let a = accept(None);
        assert_eq!(t.from_receiver(Msg::Accept(&a), at(t0, 1)), FORWARD);
        assert!(t.accepted());
        send_full(&mut t, 2, at(t0, 2));
        let last = chunk(2 * C, 5);
        assert_eq!(t.from_sender(Msg::Chunk(&last), at(t0, 3)), FORWARD);
        assert_eq!(t.sent(), 2 * C + 5);
        assert_eq!(t.last(), at(t0, 3));
    }

    #[test]
    fn download_chunks_forwarded_after_accept() {
        // A download: an even server id, accepted by the client with offset 0, a single exact chunk.
        let t0 = Instant::now();
        let offer = FileOffer {
            id: 4,
            name: "notes.md".into(),
            size: C,
        };
        let mut t = Transfer::new(&offer, t0);
        let a = FileAccept {
            id: 4,
            offset: Some(0),
        };
        assert_eq!(t.from_receiver(Msg::Accept(&a), at(t0, 1)), FORWARD);
        let c = FileChunk {
            id: 4,
            offset: 0,
            data: Bstr(vec![1; CHUNK]),
        };
        assert_eq!(t.from_sender(Msg::Chunk(&c), at(t0, 2)), FORWARD);
        assert_eq!(
            (t.id(), t.name(), t.size(), t.sent()),
            (4, "notes.md", C, C)
        );
    }

    #[test]
    fn first_accept_with_an_offset_is_sequence() {
        let t0 = Instant::now();
        let mut t = transfer(C, t0);
        let a = accept(Some(1));
        assert_eq!(
            t.from_receiver(Msg::Accept(&a), t0),
            Verdict::Cancel(SEQUENCE)
        );
        assert!(!t.accepted());
    }

    #[test]
    fn chunk_before_accept_is_sequence() {
        let t0 = Instant::now();
        let mut t = transfer(C, t0);
        let c = chunk(0, CHUNK);
        assert_eq!(t.from_sender(Msg::Chunk(&c), t0), Verdict::Cancel(SEQUENCE));
    }

    #[test]
    fn chunk_at_wrong_offset_is_sequence() {
        let t0 = Instant::now();
        // A repeat of the first chunk, a skipped chunk and a misaligned one.
        for bad in [0, 2 * C, C + 1] {
            let mut t = accepted(4 * C, t0);
            send_full(&mut t, 1, t0);
            let c = chunk(bad, CHUNK);
            assert_eq!(t.from_sender(Msg::Chunk(&c), t0), Verdict::Cancel(SEQUENCE));
        }
    }

    #[test]
    fn short_chunk_that_is_not_the_last_is_sequence() {
        let t0 = Instant::now();
        let mut t = accepted(3 * C, t0);
        let c = chunk(0, CHUNK - 1);
        assert_eq!(t.from_sender(Msg::Chunk(&c), t0), Verdict::Cancel(SEQUENCE));
    }

    #[test]
    fn empty_chunk_is_sequence() {
        let t0 = Instant::now();
        let mut t = accepted(C, t0);
        let c = chunk(0, 0);
        assert_eq!(t.from_sender(Msg::Chunk(&c), t0), Verdict::Cancel(SEQUENCE));
        // Not even for an empty file, which has no chunks at all.
        let mut t = accepted(0, t0);
        assert_eq!(t.from_sender(Msg::Chunk(&c), t0), Verdict::Cancel(SEQUENCE));
    }

    #[test]
    fn oversized_chunk_is_sequence() {
        // The schema refuses it already; the relay doesn't rely on that.
        let t0 = Instant::now();
        let mut t = accepted(4 * C, t0);
        let c = chunk(0, CHUNK + 1);
        assert_eq!(t.from_sender(Msg::Chunk(&c), t0), Verdict::Cancel(SEQUENCE));
    }

    #[test]
    fn chunk_past_size_is_sequence() {
        let t0 = Instant::now();
        // A full chunk where only 5 bytes are left.
        let mut t = accepted(C + 5, t0);
        send_full(&mut t, 1, t0);
        let c = chunk(C, CHUNK);
        assert_eq!(t.from_sender(Msg::Chunk(&c), t0), Verdict::Cancel(SEQUENCE));
        // A short chunk that ends past size.
        let c = chunk(C, 6);
        assert_eq!(t.from_sender(Msg::Chunk(&c), t0), Verdict::Cancel(SEQUENCE));
        // Any chunk after the last one.
        let c = chunk(C, 5);
        assert_eq!(t.from_sender(Msg::Chunk(&c), t0), FORWARD);
        let c = chunk(C + 5, 1);
        assert_eq!(t.from_sender(Msg::Chunk(&c), t0), Verdict::Cancel(SEQUENCE));
    }

    #[test]
    fn chunk_beyond_window_is_sequence() {
        let t0 = Instant::now();
        let mut t = accepted(64 * C, t0);
        // With nothing acknowledged, exactly WINDOW bytes may be sent, and not one chunk more.
        send_full(&mut t, WINDOW / C, t0);
        assert_eq!(t.sent(), WINDOW);
        let c = chunk(WINDOW, CHUNK);
        assert_eq!(t.from_sender(Msg::Chunk(&c), t0), Verdict::Cancel(SEQUENCE));
    }

    #[test]
    fn wrong_direction_is_sequence() {
        let t0 = Instant::now();
        let mut t = accepted(4 * C, t0);
        let c = chunk(0, CHUNK);
        assert_eq!(
            t.from_receiver(Msg::Chunk(&c), t0),
            Verdict::Cancel(SEQUENCE)
        );
        let a = accept(None);
        assert_eq!(
            t.from_sender(Msg::Accept(&a), t0),
            Verdict::Cancel(SEQUENCE)
        );
    }

    #[test]
    fn other_id_is_ignored_and_not_counted_as_activity() {
        let t0 = Instant::now();
        let mut t = transfer(C, t0);
        let a = FileAccept {
            id: ID + 2,
            offset: None,
        };
        assert_eq!(t.from_receiver(Msg::Accept(&a), at(t0, 5)), Verdict::Ignore);
        assert!(!t.accepted());
        assert_eq!(t.last(), t0);
    }

    fn ack(t: &mut Transfer, offset: u64, now: Instant) -> Verdict {
        t.from_receiver(Msg::Accept(&accept(Some(offset))), now)
    }

    fn cancel(reason: &str) -> FileCancel {
        FileCancel {
            id: ID,
            reason: reason.into(),
        }
    }

    #[test]
    fn non_advancing_ack_is_ignored() {
        let t0 = Instant::now();
        let mut t = accepted(4 * C, t0);
        send_full(&mut t, 2, t0);
        assert_eq!(ack(&mut t, 0, at(t0, 1)), Verdict::Ignore);
        let none = accept(None);
        assert_eq!(t.from_receiver(Msg::Accept(&none), t0), Verdict::Ignore);
        assert_eq!(ack(&mut t, C, t0), FORWARD);
        assert_eq!(ack(&mut t, C, t0), Verdict::Ignore);
        assert_eq!(t.ended(), None);
        // An ignored ack is still a message for the stall.
        assert_eq!(t.last(), t0);
        assert_eq!(ack(&mut t, C, at(t0, 2)), Verdict::Ignore);
        assert_eq!(t.last(), at(t0, 2));
    }

    #[test]
    fn backwards_ack_is_sequence() {
        let t0 = Instant::now();
        let mut t = accepted(4 * C, t0);
        send_full(&mut t, 2, t0);
        assert_eq!(ack(&mut t, C, t0), FORWARD);
        assert_eq!(ack(&mut t, C - 1, t0), Verdict::Cancel(SEQUENCE));
        assert_eq!(ack(&mut t, 0, t0), Verdict::Cancel(SEQUENCE));
    }

    #[test]
    fn ack_past_the_bytes_sent_is_sequence() {
        let t0 = Instant::now();
        let mut t = accepted(64 * C, t0);
        send_full(&mut t, 2, t0);
        assert_eq!(ack(&mut t, 2 * C + 1, t0), Verdict::Cancel(SEQUENCE));
        // The offset stayed where it was: the window didn't move.
        send_full(&mut t, WINDOW / C - 2, t0);
        let c = chunk(WINDOW, CHUNK);
        assert_eq!(t.from_sender(Msg::Chunk(&c), t0), Verdict::Cancel(SEQUENCE));
    }

    #[test]
    fn small_and_large_advancing_acks_reported_apart() {
        let t0 = Instant::now();
        let mut t = accepted(64 * C, t0);
        send_full(&mut t, WINDOW / C, t0);
        let every = ACK_EVERY / C;
        // Less than ACK_EVERY and short of the bytes sent: counted by the rate cap.
        assert_eq!(ack(&mut t, C, t0), FORWARD);
        // Exactly ACK_EVERY more.
        assert_eq!(
            ack(&mut t, C + every * C, t0),
            Verdict::Forward { full_ack: true }
        );
        assert_eq!(ack(&mut t, 2 * C + every * C, t0), FORWARD);
        assert_eq!(
            ack(&mut t, WINDOW - C, t0),
            Verdict::Forward { full_ack: true }
        );
        // A small step that reaches all the bytes sent.
        assert_eq!(ack(&mut t, WINDOW, t0), Verdict::Forward { full_ack: true });
        // The window moved with the acks.
        send_full(&mut t, WINDOW / C, t0);
        assert_eq!(t.sent(), 2 * WINDOW);
    }

    #[test]
    fn cancel_from_the_receiver_ends_it() {
        // A refused offer: the receiver cancels before any accept.
        let t0 = Instant::now();
        let mut t = transfer(C, t0);
        let c = cancel(NO_SPACE);
        assert_eq!(
            t.from_receiver(Msg::Cancel(&c), at(t0, 1)),
            Verdict::Ended(NO_SPACE)
        );
        assert_eq!(t.ended(), Some(NO_SPACE));
        assert_eq!(
            t.from_receiver(Msg::Accept(&accept(None)), t0),
            Verdict::Ignore
        );
        assert!(!t.accepted());
    }

    #[test]
    fn cancel_from_the_sender_ends_it() {
        let t0 = Instant::now();
        let mut t = accepted(4 * C, t0);
        send_full(&mut t, 1, t0);
        let c = cancel(GONE);
        assert_eq!(t.from_sender(Msg::Cancel(&c), t0), Verdict::Ended(GONE));
        assert_eq!(t.ended(), Some(GONE));
        let next = chunk(C, CHUNK);
        assert_eq!(t.from_sender(Msg::Chunk(&next), t0), Verdict::Ignore);
        assert_eq!(ack(&mut t, C, t0), Verdict::Ignore);
        // An ended transfer never stalls.
        assert!(!t.stalled(at(t0, STALL_SECS * 2)));
    }

    #[test]
    fn unknown_reason_reads_as_cancelled() {
        let t0 = Instant::now();
        let mut t = accepted(4 * C, t0);
        let c = cancel("disk_on_fire");
        assert_eq!(
            t.from_receiver(Msg::Cancel(&c), t0),
            Verdict::Ended(CANCELLED)
        );
        for r in REASONS {
            assert_eq!(reason(r), r);
        }
        assert_eq!(reason("Busy"), CANCELLED);
        assert_eq!(reason("space_floor"), SPACE_FLOOR);
        assert_eq!(reason("Space_floor"), CANCELLED);
    }

    #[test]
    fn stalls_after_sixty_seconds_without_a_message() {
        let t0 = Instant::now();
        let mut t = accepted(4 * C, t0);
        assert_eq!(STALL_SECS, 60);
        assert!(!t.stalled(at(t0, 59)));
        assert!(t.stalled(at(t0, 60)));
        // Any message for the transfer restarts the count; one for another id doesn't.
        send_full(&mut t, 1, at(t0, 30));
        let other = FileChunk {
            id: ID + 2,
            offset: C,
            data: Bstr(vec![0; CHUNK]),
        };
        assert_eq!(
            t.from_sender(Msg::Chunk(&other), at(t0, 50)),
            Verdict::Ignore
        );
        assert!(!t.stalled(at(t0, 89)));
        assert!(t.stalled(at(t0, 90)));
        // A clock that reads earlier than the last message is not a stall.
        assert!(!t.stalled(t0));
    }

    fn done(id: u64, hash: u8, name: Option<&str>) -> FileDone {
        FileDone {
            id,
            sha256: Bstr(vec![hash; 32]),
            name: name.map(Into::into),
        }
    }

    /// An accepted transfer with all its `size` bytes sent and the sender's `file_done` forwarded.
    fn sent_all(size: u64, t0: Instant) -> Transfer {
        let mut t = accepted(size, t0);
        send_full(&mut t, size / C, t0);
        if !size.is_multiple_of(C) {
            let c = chunk(t.sent(), (size % C) as usize);
            assert_eq!(t.from_sender(Msg::Chunk(&c), t0), FORWARD);
        }
        assert_eq!(t.from_sender(Msg::Done(&done(ID, 7, None)), t0), FORWARD);
        t
    }

    #[test]
    fn upload_to_done() {
        // The agent's receipt names the stored file.
        let t0 = Instant::now();
        let mut t = sent_all(2 * C + 5, t0);
        assert_eq!(t.sha256(), Some(&[7; 32][..]));
        let r = done(ID, 7, Some("report (1).txt"));
        assert_eq!(t.from_receiver(Msg::Done(&r), at(t0, 1)), Verdict::Done);
        assert_eq!(t.ended(), Some(DONE));
        assert!(!t.stalled(at(t0, STALL_SECS * 2)));
        // Nothing more for it: a second receipt, or a late cancel.
        assert_eq!(t.from_receiver(Msg::Done(&r), t0), Verdict::Ignore);
        let c = cancel(IO);
        assert_eq!(t.from_sender(Msg::Cancel(&c), t0), Verdict::Ignore);
        assert_eq!(t.ended(), Some(DONE));
    }

    #[test]
    fn download_to_done() {
        // An even server id; the client's receipt carries no name.
        let t0 = Instant::now();
        let offer = FileOffer {
            id: 4,
            name: "notes.md".into(),
            size: C + 1,
        };
        let mut t = Transfer::new(&offer, t0);
        let a = FileAccept {
            id: 4,
            offset: None,
        };
        assert_eq!(t.from_receiver(Msg::Accept(&a), t0), FORWARD);
        for (offset, len) in [(0, CHUNK), (C, 1)] {
            let c = FileChunk {
                id: 4,
                offset,
                data: Bstr(vec![2; len]),
            };
            assert_eq!(t.from_sender(Msg::Chunk(&c), at(t0, 1)), FORWARD);
        }
        assert_eq!(
            t.from_sender(Msg::Done(&done(4, 9, None)), at(t0, 2)),
            FORWARD
        );
        assert_eq!(
            t.from_receiver(Msg::Done(&done(4, 9, None)), at(t0, 3)),
            Verdict::Done
        );
        assert_eq!(t.ended(), Some(DONE));
        assert_eq!(t.last(), at(t0, 3));
    }

    #[test]
    fn empty_file_to_done() {
        // No chunks at all: the sender's file_done right after the accept.
        let t0 = Instant::now();
        let mut t = sent_all(0, t0);
        assert_eq!(
            t.from_receiver(Msg::Done(&done(ID, 7, Some("empty"))), t0),
            Verdict::Done
        );
    }

    #[test]
    fn file_done_before_size_is_sequence() {
        let t0 = Instant::now();
        let d = done(ID, 7, None);
        // Before the accept, even for an empty file.
        let mut t = transfer(0, t0);
        assert_eq!(t.from_sender(Msg::Done(&d), t0), Verdict::Cancel(SEQUENCE));
        // With no bytes sent, and one byte short.
        let mut t = accepted(C + 1, t0);
        assert_eq!(t.from_sender(Msg::Done(&d), t0), Verdict::Cancel(SEQUENCE));
        send_full(&mut t, 1, t0);
        assert_eq!(t.from_sender(Msg::Done(&d), t0), Verdict::Cancel(SEQUENCE));
        assert_eq!(t.sha256(), None);
        // A second file_done from the sender.
        let mut t = sent_all(C, t0);
        assert_eq!(t.from_sender(Msg::Done(&d), t0), Verdict::Cancel(SEQUENCE));
    }

    #[test]
    fn receipt_before_the_senders_file_done_is_sequence() {
        let t0 = Instant::now();
        let mut t = accepted(C, t0);
        send_full(&mut t, 1, t0);
        let r = done(ID, 7, None);
        assert_eq!(
            t.from_receiver(Msg::Done(&r), t0),
            Verdict::Cancel(SEQUENCE)
        );
        assert_eq!(t.ended(), None);
    }

    #[test]
    fn wrong_receipt_hash_is_bad_hash() {
        let t0 = Instant::now();
        let mut t = sent_all(C, t0);
        let r = done(ID, 8, Some("report.txt"));
        assert_eq!(
            t.from_receiver(Msg::Done(&r), t0),
            Verdict::Cancel(BAD_HASH)
        );
        assert_eq!(t.ended(), None);
    }

    #[test]
    fn refused_receipt_name_is_bad_name() {
        let t0 = Instant::now();
        for bad in [
            "../etc/passwd",
            ".partial",
            "con.txt",
            "a\u{202e}txt.exe",
            "",
        ] {
            let mut t = sent_all(C, t0);
            let r = done(ID, 7, Some(bad));
            assert_eq!(
                t.from_receiver(Msg::Done(&r), t0),
                Verdict::Cancel(BAD_NAME),
                "{bad:?}"
            );
            assert_eq!(t.ended(), None);
        }
    }

    #[test]
    fn record_of_a_done_upload() {
        let t0 = Instant::now();
        let mut t = sent_all(2 * C + 5, t0);
        let r = done(ID, 7, Some("report (1).txt"));
        assert_eq!(t.from_receiver(Msg::Done(&r), at(t0, 1)), Verdict::Done);
        // The outcome it ended with stays, whatever the caller passes.
        let rec = t.finish(IO, "s1", "alice", at(t0, 2));
        assert_eq!(
            rec.to_string(),
            format!(
                "file session=s1 user=\"alice\" dir=upload name=\"report.txt\" \
                 stored=\"report (1).txt\" size={n} bytes={n} sha256={} relay_sha256={} \
                 outcome=done ms=2000",
                "07".repeat(32),
                hash_of(&[0x5a; 2 * CHUNK + 5]),
                n = 2 * C + 5,
            )
        );
        assert_eq!(t.ended(), Some(DONE));
    }

    #[test]
    fn record_of_a_cancelled_transfer() {
        // An upload cancelled by jdvd: the caller ends it with the Cancel's reason; no hash yet.
        let t0 = Instant::now();
        let mut t = accepted(4 * C, t0);
        send_full(&mut t, 1, t0);
        let bad = chunk(0, CHUNK);
        let v = t.from_sender(Msg::Chunk(&bad), t0);
        assert_eq!(v, Verdict::Cancel(SEQUENCE));
        let rec = t.finish(SEQUENCE, "s1", "alice", t0 + Duration::from_millis(1500));
        assert_eq!(
            rec.to_string(),
            format!(
                "file session=s1 user=\"alice\" dir=upload name=\"report.txt\" stored=- size={} \
                 bytes={C} sha256=- relay_sha256=- outcome=sequence ms=1500",
                4 * C
            )
        );
        assert_eq!(t.ended(), Some(SEQUENCE));
        // A download its receiver cancelled: dir=download, the cancel's own reason.
        let offer = FileOffer {
            id: 4,
            name: "notes.md".into(),
            size: 10,
        };
        let mut t = Transfer::new(&offer, t0);
        let c = FileCancel {
            id: 4,
            reason: GONE.into(),
        };
        assert_eq!(t.from_receiver(Msg::Cancel(&c), t0), Verdict::Ended(GONE));
        assert_eq!(
            t.finish(GONE, "s2", "bob", t0).to_string(),
            "file session=s2 user=\"bob\" dir=download name=\"notes.md\" stored=- size=10 bytes=0 \
             sha256=- relay_sha256=- outcome=gone ms=0"
        );
    }

    #[test]
    fn stored_is_absent_unless_a_receipt_names_the_file() {
        // An upload whose receipt names nothing.
        let t0 = Instant::now();
        let mut t = sent_all(C, t0);
        assert_eq!(
            t.from_receiver(Msg::Done(&done(ID, 7, None)), t0),
            Verdict::Done
        );
        let rec = t.finish(DONE, "s1", "alice", t0);
        assert_eq!(rec.stored, None);
        assert!(
            rec.to_string()
                .contains(" name=\"report.txt\" stored=- size=")
        );
        // A download to done: the relay drops the names of both file_dones, the client's receipt too.
        let mut r = downloaded(t0);
        ag(&mut r, FILE_DONE, &done(DL, 9, Some("x.txt")), t0);
        let rec = only_record(&cl(&mut r, FILE_DONE, &done(DL, 9, Some("y.txt")), t0));
        assert_eq!((rec.outcome, rec.stored.as_deref()), (DONE, None));
        assert!(rec.to_string().contains(" stored=- size="), "{rec}");
        // A refused offer.
        let out = cl(&mut relay(), FILE_OFFER, &offer(ID, "../x", 0), t0);
        assert_eq!(only_record(&out).stored, None);
    }

    #[test]
    fn name_cannot_forge_a_field() {
        let t0 = Instant::now();
        let offer = FileOffer {
            id: ID,
            name: "x outcome=done ms=1 \"y\n".into(),
            size: 1,
        };
        let line = Transfer::new(&offer, t0)
            .finish(CANCELLED, "s1", "alice", t0)
            .to_string();
        assert_eq!(
            line,
            "file session=s1 user=\"alice\" dir=upload name=\"x outcome=done ms=1 \\\"y\\n\" \
             stored=- size=1 bytes=0 sha256=- relay_sha256=- outcome=cancelled ms=0"
        );
        // Outside the quotes there is exactly one outcome field, the real one.
        let (head, rest) = line.split_once("name=\"").unwrap();
        let (_, tail) = rest.rsplit_once("\" ").unwrap();
        assert!(!head.contains("outcome="));
        assert_eq!(tail.matches("outcome=").count(), 1);
        assert!(tail.contains(" outcome=cancelled "));
    }

    #[test]
    fn user_cannot_forge_a_field() {
        // The user is the name as typed at sign-in: quoted and escaped like the name.
        let t0 = Instant::now();
        let offer = FileOffer {
            id: ID,
            name: "report.txt".into(),
            size: 1,
        };
        let line = Transfer::new(&offer, t0)
            .finish(CANCELLED, "s1", "al ice dir=download \"x\ny", t0)
            .to_string();
        assert_eq!(
            line,
            "file session=s1 user=\"al ice dir=download \\\"x\\ny\" dir=upload \
             name=\"report.txt\" stored=- size=1 bytes=0 sha256=- relay_sha256=- outcome=cancelled \
             ms=0"
        );
        assert_eq!(line.lines().count(), 1);
        // Outside the quotes there is exactly one dir field, the real one.
        let (head, rest) = line.split_once("user=\"").unwrap();
        let (user, tail) = rest.split_once("\" dir=").unwrap();
        assert_eq!(user, "al ice dir=download \\\"x\\ny");
        assert!(!head.contains("dir="));
        assert!(!tail.contains("dir="));
        assert!(tail.starts_with("upload "));
    }

    fn relay() -> FileRelay {
        FileRelay::new("s1", "alice", true)
    }

    fn offer(id: u64, name: &str, size: u64) -> FileOffer {
        let name = name.into();
        FileOffer { id, name, size }
    }

    /// `m`'s body with an unknown key added, which re-encoding drops.
    fn with_extra<T: Control>(m: &T) -> Vec<u8> {
        let ciborium::Value::Map(mut v) = ciborium::from_reader(&m.encode()[..]).unwrap() else {
            unreachable!()
        };
        v.push(("future".into(), ciborium::Value::Null));
        let mut b = Vec::new();
        ciborium::into_writer(&ciborium::Value::Map(v), &mut b).unwrap();
        b
    }

    /// The client's message, and the agent's in an open epoch.
    fn cl(r: &mut FileRelay, ty: u16, m: &impl Control, now: Instant) -> Vec<Action> {
        r.from_client(ty, &m.encode(), now)
    }

    fn ag(r: &mut FileRelay, ty: u16, m: &impl Control, now: Instant) -> Vec<Action> {
        r.from_agent(ty, &m.encode(), now, true)
    }

    const IGN: &[Action] = &[Action::Ignored];

    /// A `file_cancel` to the client, or to the agent.
    fn client_gets(id: u64, r: &str) -> Action {
        Action::ToClient(FILE_CANCEL, cancel_body(id, r))
    }

    fn agent_gets(id: u64, r: &str) -> Action {
        Action::ToAgent(FILE_CANCEL, cancel_body(id, r))
    }

    /// jdvd's `quota` cancel to the client, with its retry time.
    fn client_quota(id: u64, retry_s: u64) -> Action {
        Action::ToClient(FILE_CANCEL, quota_cancel(id, retry_s))
    }

    fn record(a: &Action) -> &Record {
        match a {
            Action::Record(r) => r,
            other => panic!("not a Record: {other:?}"),
        }
    }

    /// A client offer refused: `file_cancel` to the client and a Record with `reason`, nothing more.
    fn refused(r: &mut FileRelay, o: &FileOffer, reason: &str) {
        let out = cl(r, FILE_OFFER, o, Instant::now());
        assert_eq!(out[0], client_gets(o.id, reason));
        assert_eq!(record(&out[1]).outcome, reason);
        assert_eq!(out.len(), 2);
    }

    /// A relay with the client's upload of `size` bytes offered and accepted by the agent.
    fn uploading(size: u64, t0: Instant) -> FileRelay {
        let mut r = relay();
        cl(&mut r, FILE_OFFER, &offer(ID, "report.txt", size), t0);
        ag(&mut r, FILE_ACCEPT, &accept(None), t0);
        r
    }

    #[test]
    fn relay_upload_end_to_end_re_encodes_every_body() {
        let t0 = Instant::now();
        let mut r = relay();
        let o = offer(ID, "report.txt", C + 1);
        let out = r.from_client(FILE_OFFER, &with_extra(&o), t0);
        assert_eq!(out, [Action::ToAgent(FILE_OFFER, o.encode())]);
        let a = accept(None);
        let out = r.from_agent(FILE_ACCEPT, &with_extra(&a), t0, true);
        assert_eq!(out, [Action::ToClient(FILE_ACCEPT, a.encode())]);
        for c in [chunk(0, CHUNK), chunk(C, 1)] {
            let out = r.from_client(FILE_CHUNK, &with_extra(&c), t0);
            assert_eq!(out, [Action::ToAgent(FILE_CHUNK, c.encode())]);
        }
        // The client's file_done loses its name; the agent's receipt keeps it.
        let out = cl(&mut r, FILE_DONE, &done(ID, 7, Some("x.txt")), t0);
        let plain = done(ID, 7, None).encode();
        assert_eq!(out, [Action::ToAgent(FILE_DONE, plain)]);
        let receipt = done(ID, 7, Some("report (1).txt"));
        let out = r.from_agent(FILE_DONE, &with_extra(&receipt), at(t0, 2), true);
        assert_eq!(out[0], Action::ToClient(FILE_DONE, receipt.encode()));
        let rec = record(&out[1]);
        assert_eq!((rec.outcome, rec.bytes, rec.ms), (DONE, C + 1, 2000));
        assert_eq!(out.len(), 2);
        // The upload is over: a new one may start.
        let next = offer(ID + 2, "b.txt", 1);
        let out = cl(&mut r, FILE_OFFER, &next, t0);
        assert_eq!(out, [Action::ToAgent(FILE_OFFER, next.encode())]);
    }

    #[test]
    fn relay_even_offer_id_or_undecodable_body_is_bad_message() {
        let t0 = Instant::now();
        let mut r = relay();
        let even = cl(&mut r, FILE_OFFER, &offer(4, "a.txt", 1), t0);
        assert_eq!(even, [Action::BadMessage]);
        // A chunk body as an offer or a cancel, and a type off the file channel; fatal from the agent.
        let c = chunk(0, 1).encode();
        for ty in [FILE_OFFER, FILE_CANCEL, 0x0400] {
            assert_eq!(r.from_client(ty, &c, t0), [Action::BadMessage]);
            assert_eq!(r.from_agent(ty, &c, t0, true), [Action::AgentFatal]);
        }
    }

    #[test]
    fn relay_refused_name_is_bad_name_and_never_forwarded() {
        let t0 = Instant::now();
        let mut r = relay();
        for bad in ["../x", ".partial", "con.txt", "a\u{202e}txt.exe"] {
            refused(&mut r, &offer(ID, bad, 1), BAD_NAME);
        }
        // Nothing was taken as the upload.
        let ok = offer(ID, "a.txt", 1);
        let out = cl(&mut r, FILE_OFFER, &ok, t0);
        assert_eq!(out, [Action::ToAgent(FILE_OFFER, ok.encode())]);
    }

    #[test]
    fn relay_offer_over_max_file_is_too_large() {
        let mut r = relay();
        refused(&mut r, &offer(ID, "a.txt", MAX_FILE + 1), TOO_LARGE);
        let at_cap = offer(ID, "a.txt", MAX_FILE);
        let out = cl(&mut r, FILE_OFFER, &at_cap, Instant::now());
        assert_eq!(out, [Action::ToAgent(FILE_OFFER, at_cap.encode())]);
    }

    #[test]
    fn relay_second_offer_while_pending_or_in_flight_is_busy() {
        let t0 = Instant::now();
        let mut r = relay();
        cl(&mut r, FILE_OFFER, &offer(ID, "a.txt", C), t0);
        // Pending: the agent hasn't accepted yet.
        refused(&mut r, &offer(ID + 2, "b.txt", 1), BUSY);
        // In flight, and the first upload goes on untouched.
        ag(&mut r, FILE_ACCEPT, &accept(None), t0);
        refused(&mut r, &offer(ID + 2, "b.txt", 1), BUSY);
        let c = chunk(0, CHUNK);
        let fwd = [Action::ToAgent(FILE_CHUNK, c.encode())];
        assert_eq!(cl(&mut r, FILE_CHUNK, &c, t0), fwd);
    }

    #[test]
    fn relay_transfers_off_is_denied() {
        let mut r = FileRelay::new("s1", "alice", false);
        refused(&mut r, &offer(ID, "a.txt", 1), DENIED);
        // The agent's file messages are dropped.
        let a = accept(None);
        assert_eq!(ag(&mut r, FILE_ACCEPT, &a, Instant::now()), IGN);
    }

    #[test]
    fn relay_transfer_cancel_goes_to_both_sides_with_a_record() {
        let t0 = Instant::now();
        let mut r = uploading(4 * C, t0);
        // A repeat of offset 0 after the first chunk is `sequence`.
        cl(&mut r, FILE_CHUNK, &chunk(0, CHUNK), t0);
        let out = cl(&mut r, FILE_CHUNK, &chunk(0, CHUNK), at(t0, 1));
        let both = [client_gets(ID, SEQUENCE), agent_gets(ID, SEQUENCE)];
        assert_eq!(out[..2], both);
        let rec = record(&out[2]);
        assert_eq!((rec.outcome, rec.bytes, rec.ms), (SEQUENCE, C, 1000));
        assert_eq!(out.len(), 3);
        // The transfer is gone.
        assert_eq!(cl(&mut r, FILE_CHUNK, &chunk(C, CHUNK), t0), IGN);
        // The same from the agent's side: a chunk from the receiver.
        let mut r = uploading(4 * C, t0);
        let out = ag(&mut r, FILE_CHUNK, &chunk(0, CHUNK), t0);
        assert_eq!(out[..2], both);
        assert_eq!(record(&out[2]).outcome, SEQUENCE);
    }

    #[test]
    fn relay_cancel_from_either_side_goes_to_the_other_with_a_record() {
        let t0 = Instant::now();
        // The agent refuses the offer; an unknown reason reads as `cancelled`.
        let mut r = relay();
        cl(&mut r, FILE_OFFER, &offer(ID, "a.txt", 1), t0);
        let out = ag(&mut r, FILE_CANCEL, &cancel(NO_SPACE), t0);
        assert_eq!(out[0], client_gets(ID, NO_SPACE));
        assert_eq!(record(&out[1]).outcome, NO_SPACE);
        // The agent's floor cancel of a pending upload reaches the client as itself.
        let mut r = uploading(C, t0);
        let out = ag(&mut r, FILE_CANCEL, &cancel(SPACE_FLOOR), t0);
        assert_eq!(out[0], client_gets(ID, SPACE_FLOOR));
        assert_eq!(record(&out[1]).outcome, SPACE_FLOOR);
        let mut r = uploading(C, t0);
        let out = ag(&mut r, FILE_CANCEL, &cancel("disk_on_fire"), t0);
        assert_eq!(out[0], client_gets(ID, CANCELLED));
        // The client cancels its upload.
        let mut r = uploading(C, t0);
        let out = r.from_client(FILE_CANCEL, &with_extra(&cancel(CANCELLED)), t0);
        assert_eq!(out[0], agent_gets(ID, CANCELLED));
        assert_eq!(record(&out[1]).outcome, CANCELLED);
        assert_eq!(out.len(), 2);
        assert_eq!(ag(&mut r, FILE_ACCEPT, &accept(Some(0)), t0), IGN);
    }

    #[test]
    fn relay_messages_naming_no_live_transfer_are_ignored() {
        let t0 = Instant::now();
        // No upload at all, from either side.
        let mut r = relay();
        let c = chunk(0, CHUNK);
        assert_eq!(cl(&mut r, FILE_CHUNK, &c, t0), IGN);
        assert_eq!(ag(&mut r, FILE_ACCEPT, &accept(None), t0), IGN);
        // Another id than the upload's, and a non-advancing ack for it.
        let mut r = uploading(4 * C, t0);
        let mut other = chunk(0, CHUNK);
        other.id += 2;
        assert_eq!(cl(&mut r, FILE_CHUNK, &other, t0), IGN);
        assert_eq!(ag(&mut r, FILE_ACCEPT, &accept(Some(0)), t0), IGN);
        // The agent's messages outside an open epoch; the upload goes on.
        let out = r.from_agent(FILE_CANCEL, &cancel(IO).encode(), t0, false);
        assert_eq!(out, IGN);
        let fwd = [Action::ToAgent(FILE_CHUNK, c.encode())];
        assert_eq!(cl(&mut r, FILE_CHUNK, &c, t0), fwd);
    }

    const DL: u64 = 4;

    fn dl_accept(id: u64, offset: Option<u64>) -> FileAccept {
        FileAccept { id, offset }
    }

    fn dl_cancel(id: u64, reason: &str) -> FileCancel {
        let reason = reason.into();
        FileCancel { id, reason }
    }

    /// The agent's offer `id` forwarded to the client.
    fn offered(r: &mut FileRelay, id: u64, t0: Instant) {
        let o = offer(id, "notes.md", 4 * C);
        assert_eq!(
            ag(r, FILE_OFFER, &o, t0),
            [Action::ToClient(FILE_OFFER, o.encode())]
        );
    }

    /// A relay with the agent's offer `DL` accepted by the client.
    fn downloading(t0: Instant) -> FileRelay {
        let mut r = relay();
        offered(&mut r, DL, t0);
        let a = dl_accept(DL, Some(0));
        assert_eq!(
            cl(&mut r, FILE_ACCEPT, &a, t0),
            [Action::ToAgent(FILE_ACCEPT, a.encode())]
        );
        r
    }

    #[test]
    fn relay_agent_offer_with_odd_id_is_fatal() {
        let t0 = Instant::now();
        let mut r = relay();
        let odd = offer(5, "a.txt", 1);
        assert_eq!(ag(&mut r, FILE_OFFER, &odd, t0), [Action::AgentFatal]);
        // Before the epoch is open too.
        let out = r.from_agent(FILE_OFFER, &odd.encode(), t0, false);
        assert_eq!(out, [Action::AgentFatal]);
    }

    #[test]
    fn relay_bad_agent_offers_are_dropped_with_one_summary_a_minute() {
        let t0 = Instant::now();
        let mut r = relay();
        offered(&mut r, 2, t0);
        let line = |n: u64| Action::Summary(format!("agent[s1]: {n} file messages dropped"));
        // Before the epoch: dropped, and the first drop is summarised at once.
        let early = offer(DL, "notes.md", 1).encode();
        let out = r.from_agent(FILE_OFFER, &early, t0, false);
        assert_eq!(out, [Action::Ignored, line(1)]);
        // A refused name, over MAX_FILE, a live id again: dropped, counted, no line within the minute.
        for o in [
            offer(DL, "../x", 1),
            offer(DL, "a.txt", MAX_FILE + 1),
            offer(2, "b.txt", 1),
        ] {
            assert_eq!(ag(&mut r, FILE_OFFER, &o, at(t0, 30)), IGN);
        }
        // The minute is up: one line for the three since.
        assert_eq!(
            ag(&mut r, FILE_OFFER, &offer(2, "c.txt", 1), at(t0, 60)),
            [Action::Ignored, line(4)]
        );
        // Nothing dropped was taken as an offer: a good one with the same id is forwarded.
        offered(&mut r, DL, t0);
    }

    #[test]
    fn relay_agent_offer_beyond_max_offers_is_dropped() {
        let t0 = Instant::now();
        let mut r = relay();
        for i in 1..=MAX_OFFERS as u64 {
            offered(&mut r, 2 * i, t0);
        }
        let extra = offer(2 * MAX_OFFERS as u64 + 2, "x.txt", 1);
        assert_eq!(ag(&mut r, FILE_OFFER, &extra, t0)[0], Action::Ignored);
        // A withdrawal makes room.
        let w = dl_cancel(2, GONE);
        assert_eq!(ag(&mut r, FILE_CANCEL, &w, t0), [client_gets(2, GONE)]);
        offered(&mut r, 2 * MAX_OFFERS as u64 + 2, t0);
    }

    #[test]
    fn relay_download_end_to_end_keeps_its_offer() {
        let t0 = Instant::now();
        let mut r = relay();
        let o = offer(DL, "notes.md", C + 1);
        assert_eq!(
            ag(&mut r, FILE_OFFER, &o, t0),
            [Action::ToClient(FILE_OFFER, o.encode())]
        );
        let a = dl_accept(DL, None);
        assert_eq!(
            cl(&mut r, FILE_ACCEPT, &a, t0),
            [Action::ToAgent(FILE_ACCEPT, a.encode())]
        );
        for (offset, len) in [(0, CHUNK), (C, 1)] {
            let data = Bstr(vec![1; len]);
            let c = FileChunk {
                id: DL,
                offset,
                data,
            };
            assert_eq!(
                ag(&mut r, FILE_CHUNK, &c, t0),
                [Action::ToClient(FILE_CHUNK, c.encode())]
            );
        }
        // The agent's file_done loses any name; the client's receipt ends it with a Record.
        let out = ag(&mut r, FILE_DONE, &done(DL, 9, Some("x.txt")), t0);
        assert_eq!(
            out,
            [Action::ToClient(FILE_DONE, done(DL, 9, None).encode())]
        );
        let out = cl(&mut r, FILE_DONE, &done(DL, 9, None), at(t0, 2));
        assert_eq!(
            out[0],
            Action::ToAgent(FILE_DONE, done(DL, 9, None).encode())
        );
        let rec = record(&out[1]);
        assert_eq!(
            (rec.direction, rec.outcome, rec.bytes),
            (Direction::Download, DONE, C + 1)
        );
        assert_eq!(out.len(), 2);
        // The offer stays live and may be accepted again.
        assert_eq!(
            cl(&mut r, FILE_ACCEPT, &a, t0),
            [Action::ToAgent(FILE_ACCEPT, a.encode())]
        );
    }

    #[test]
    fn relay_second_download_accept_is_busy_and_withdraws_that_offer() {
        let t0 = Instant::now();
        let mut r = downloading(t0);
        offered(&mut r, 6, t0);
        let out = cl(&mut r, FILE_ACCEPT, &dl_accept(6, None), t0);
        assert_eq!(out[..2], [client_gets(6, BUSY), agent_gets(6, BUSY)]);
        assert_eq!(record(&out[2]).outcome, BUSY);
        assert_eq!(out.len(), 3);
        assert_eq!(cl(&mut r, FILE_ACCEPT, &dl_accept(6, None), t0), IGN);
        // The first download goes on.
        let c = FileChunk {
            id: DL,
            offset: 0,
            data: Bstr(vec![1; CHUNK]),
        };
        assert_eq!(
            ag(&mut r, FILE_CHUNK, &c, t0),
            [Action::ToClient(FILE_CHUNK, c.encode())]
        );
    }

    #[test]
    fn relay_any_cancel_of_a_download_ends_it_and_withdraws_its_offer() {
        let t0 = Instant::now();
        let both = [client_gets(DL, SEQUENCE), agent_gets(DL, SEQUENCE)];
        // The agent's, the client's, and jdvd's own (a chunk from the receiver).
        let cases: [(bool, u16, Vec<u8>, &[Action]); 3] = [
            (
                false,
                FILE_CANCEL,
                dl_cancel(DL, GONE).encode(),
                &[client_gets(DL, GONE)],
            ),
            (
                true,
                FILE_CANCEL,
                dl_cancel(DL, CANCELLED).encode(),
                &[agent_gets(DL, CANCELLED)],
            ),
            (
                true,
                FILE_CHUNK,
                FileChunk {
                    id: DL,
                    offset: 0,
                    data: Bstr(vec![0; 1]),
                }
                .encode(),
                &both,
            ),
        ];
        for (from_client, ty, body, sent) in cases {
            let mut r = downloading(t0);
            let out = if from_client {
                r.from_client(ty, &body, t0)
            } else {
                r.from_agent(ty, &body, t0, true)
            };
            assert_eq!(out[..sent.len()], *sent);
            assert_eq!(record(&out[sent.len()]).direction, Direction::Download);
            assert_eq!(out.len(), sent.len() + 1);
            // The offer is gone: an accept is ignored and the agent may offer the id again.
            assert_eq!(cl(&mut r, FILE_ACCEPT, &dl_accept(DL, None), t0), IGN);
            offered(&mut r, DL, t0);
        }
    }

    #[test]
    fn relay_client_cancel_of_an_unaccepted_offer_is_ignored() {
        let t0 = Instant::now();
        let mut r = relay();
        offered(&mut r, DL, t0);
        assert_eq!(cl(&mut r, FILE_CANCEL, &dl_cancel(DL, CANCELLED), t0), IGN);
        // Still live.
        let a = dl_accept(DL, None);
        assert_eq!(
            cl(&mut r, FILE_ACCEPT, &a, t0),
            [Action::ToAgent(FILE_ACCEPT, a.encode())]
        );
    }

    #[test]
    fn relay_accept_of_no_live_offer_is_ignored() {
        let t0 = Instant::now();
        let mut r = relay();
        assert_eq!(cl(&mut r, FILE_ACCEPT, &dl_accept(DL, None), t0), IGN);
        // A first accept with an offset is the download's own `sequence`, and withdraws the offer.
        offered(&mut r, DL, t0);
        let out = cl(&mut r, FILE_ACCEPT, &dl_accept(DL, Some(1)), t0);
        assert_eq!(
            out[..2],
            [client_gets(DL, SEQUENCE), agent_gets(DL, SEQUENCE)]
        );
        assert_eq!(cl(&mut r, FILE_ACCEPT, &dl_accept(DL, None), t0), IGN);
    }

    #[test]
    fn relay_forget_drops_an_offer_as_if_never_made() {
        let t0 = Instant::now();
        let mut r = relay();
        offered(&mut r, DL, t0);
        r.forget(DL);
        assert_eq!(cl(&mut r, FILE_ACCEPT, &dl_accept(DL, None), t0), IGN);
        // The agent's withdrawal of it is ignored too, and the id is free again.
        assert_eq!(ag(&mut r, FILE_CANCEL, &dl_cancel(DL, GONE), t0), IGN);
        offered(&mut r, DL, t0);
    }

    /// A download's chunk of `len` bytes at `offset`.
    fn dl_chunk(offset: u64, len: usize) -> FileChunk {
        let data = Bstr(vec![1; len]);
        FileChunk {
            id: DL,
            offset,
            data,
        }
    }

    /// `out` is `file_cancel` `reason` for `id` to both sides and a Record, returned.
    fn cancelled_both(out: &[Action], id: u64, reason: &str) -> Record {
        assert_eq!(out[..2], [client_gets(id, reason), agent_gets(id, reason)]);
        assert_eq!(out.len(), 3);
        let rec = record(&out[2]).clone();
        assert_eq!(rec.outcome, reason);
        rec
    }

    #[test]
    fn relay_tick_cancels_a_stalled_upload_with_timeout() {
        let t0 = Instant::now();
        let mut r = uploading(4 * C, t0);
        cl(&mut r, FILE_CHUNK, &chunk(0, CHUNK), at(t0, 10));
        // 60 s from the last message, not from the offer.
        assert_eq!(r.tick(at(t0, 69)), []);
        let rec = cancelled_both(&r.tick(at(t0, 70)), ID, TIMEOUT);
        assert_eq!(
            (rec.direction, rec.bytes, rec.ms),
            (Direction::Upload, C, 70_000)
        );
        // It is over: later ticks and messages find nothing.
        assert_eq!(r.tick(at(t0, 200)), []);
        assert_eq!(cl(&mut r, FILE_CHUNK, &chunk(C, CHUNK), at(t0, 71)), IGN);
    }

    #[test]
    fn relay_tick_cancels_a_stalled_download_with_timeout_and_withdraws_its_offer() {
        let t0 = Instant::now();
        let mut r = downloading(t0);
        ag(&mut r, FILE_CHUNK, &dl_chunk(0, CHUNK), at(t0, 5));
        assert_eq!(r.tick(at(t0, 64)), []);
        let rec = cancelled_both(&r.tick(at(t0, 65)), DL, TIMEOUT);
        assert_eq!((rec.direction, rec.bytes), (Direction::Download, C));
        assert_eq!(cl(&mut r, FILE_ACCEPT, &dl_accept(DL, None), t0), IGN);
    }

    #[test]
    fn relay_cancel_ends_a_transfer_with_its_reason_to_both_sides() {
        let t0 = Instant::now();
        let mut r = uploading(4 * C, t0);
        // Nothing to cancel the other way.
        assert_eq!(r.cancel(Direction::Download, IO, t0, None), []);
        let rec = cancelled_both(&r.cancel(Direction::Upload, IO, at(t0, 3), None), ID, IO);
        assert_eq!((rec.direction, rec.ms), (Direction::Upload, 3000));
        assert_eq!(r.cancel(Direction::Upload, IO, t0, None), []);
        assert_eq!(cl(&mut r, FILE_CHUNK, &chunk(0, CHUNK), t0), IGN);
        // A download: its offer is withdrawn too.
        let mut r = downloading(t0);
        let rec = cancelled_both(&r.cancel(Direction::Download, IO, t0, None), DL, IO);
        assert_eq!(rec.direction, Direction::Download);
        assert_eq!(cl(&mut r, FILE_ACCEPT, &dl_accept(DL, None), t0), IGN);
    }

    #[test]
    fn relay_detach_ends_every_transfer_as_detached() {
        let t0 = Instant::now();
        let mut r = uploading(4 * C, t0);
        cl(&mut r, FILE_CHUNK, &chunk(0, CHUNK), t0);
        offered(&mut r, DL, t0);
        offered(&mut r, DL + 2, t0);
        cl(&mut r, FILE_ACCEPT, &dl_accept(DL, None), t0);
        ag(&mut r, FILE_CHUNK, &dl_chunk(0, CHUNK), t0);
        let out = r.detach(at(t0, 4));
        // One Record each, and nothing sent to either side.
        assert_eq!(out.len(), 2);
        let (up, down) = (record(&out[0]), record(&out[1]));
        assert_eq!((up.direction, up.outcome), (Direction::Upload, DETACHED));
        assert_eq!(
            (down.direction, down.outcome),
            (Direction::Download, DETACHED)
        );
        assert_eq!((up.bytes, down.bytes, down.ms), (C, C, 4000));
        assert!(up.to_string().contains(" outcome=detached "));
        // Nothing is left: no transfer, no offer, nothing to stall.
        assert_eq!(cl(&mut r, FILE_CHUNK, &chunk(C, CHUNK), t0), IGN);
        assert_eq!(ag(&mut r, FILE_CHUNK, &dl_chunk(C, CHUNK), t0), IGN);
        assert_eq!(cl(&mut r, FILE_ACCEPT, &dl_accept(DL + 2, None), t0), IGN);
        assert_eq!(r.tick(at(t0, 120)), []);
        assert_eq!(r.detach(t0), []);
    }

    // A console host's agent ended under the attached client, whom the relay tells.
    #[test]
    fn relay_agent_ended_tells_the_client_io_and_gone_and_the_agent_nothing() {
        let t0 = Instant::now();
        let mut r = uploading(4 * C, t0);
        cl(&mut r, FILE_CHUNK, &chunk(0, CHUNK), t0);
        offered(&mut r, DL, t0);
        offered(&mut r, DL + 2, t0);
        cl(&mut r, FILE_ACCEPT, &dl_accept(DL, None), t0);
        ag(&mut r, FILE_CHUNK, &dl_chunk(0, CHUNK), t0);
        let out = r.agent_ended(at(t0, 4));
        let cancel = |id, reason: &str| Action::ToClient(FILE_CANCEL, cancel_body(id, reason));
        assert_eq!(out.len(), 5, "{out:?}");
        assert_eq!(
            (&out[0], &out[2], &out[4]),
            (&cancel(ID, IO), &cancel(DL, IO), &cancel(DL + 2, GONE))
        );
        let (up, down) = (record(&out[1]), record(&out[3]));
        assert_eq!((up.direction, up.outcome), (Direction::Upload, IO));
        assert_eq!(
            (down.direction, down.outcome, down.bytes),
            (Direction::Download, IO, C)
        );
        assert!(!out.iter().any(|a| matches!(a, Action::ToAgent(..))));
        // Nothing is left: no transfer, no offer, nothing to stall, and a second call has nothing to say.
        assert_eq!(ag(&mut r, FILE_CHUNK, &dl_chunk(C, CHUNK), t0), IGN);
        assert_eq!(cl(&mut r, FILE_ACCEPT, &dl_accept(DL + 2, None), t0), IGN);
        assert_eq!(r.tick(at(t0, 120)), []);
        assert_eq!(r.agent_ended(t0), []);
    }

    /// A client offer refused `bad_name`: counted by the client's rate cap, never ignored.
    fn refused_offer(r: &mut FileRelay, now: Instant) -> usize {
        cl(r, FILE_OFFER, &offer(5, "../x", 1), now).len()
    }

    #[test]
    fn relay_client_cap_is_100_counted_messages_a_second() {
        let t0 = Instant::now();
        let mut r = relay();
        // The first 10 refusals: the cancel and a Record; the rest the cancel alone, folded.
        for k in 0..CLIENT_PER_SECOND {
            let n = if k < RECORDED_REFUSALS { 2 } else { 1 };
            assert_eq!(refused_offer(&mut r, t0), n);
        }
        let late = t0 + Duration::from_millis(999);
        let out = cl(&mut r, FILE_OFFER, &offer(5, "../x", 1), late);
        assert_eq!(out, [Action::BadMessage]);
        // A new second, in the same minute: folded too; the bad_message one was never an offer.
        assert_eq!(refused_offer(&mut r, at(t0, 1)), 1);
        let folded = u64::from(CLIENT_PER_SECOND - RECORDED_REFUSALS) + 1;
        assert_eq!(r.tick(at(t0, 1)), [fold(folded)]);
    }

    #[test]
    fn relay_client_cap_skips_chunks_and_full_acks() {
        let t0 = Instant::now();
        // The client's accept and its offer are counted, then 98 refused offers.
        let mut r = downloading(t0);
        cl(&mut r, FILE_OFFER, &offer(ID, "report.txt", 4 * C), t0);
        ag(&mut r, FILE_ACCEPT, &accept(None), t0);
        for k in 2..CLIENT_PER_SECOND {
            let n = if k < 2 + RECORDED_REFUSALS { 2 } else { 1 };
            assert_eq!(refused_offer(&mut r, t0), n);
        }
        // At the cap, chunks and acks advancing to the bytes sent still pass.
        let c = chunk(0, CHUNK);
        let out = cl(&mut r, FILE_CHUNK, &c, t0);
        assert_eq!(out, [Action::ToAgent(FILE_CHUNK, c.encode())]);
        for k in 1..=3 {
            ag(&mut r, FILE_CHUNK, &dl_chunk((k - 1) * C, CHUNK), t0);
        }
        let full = dl_accept(DL, Some(3 * C));
        let out = cl(&mut r, FILE_ACCEPT, &full, t0);
        assert_eq!(out, [Action::ToAgent(FILE_ACCEPT, full.encode())]);
        // A small advancing ack is counted: one over.
        ag(&mut r, FILE_CHUNK, &dl_chunk(3 * C, CHUNK), t0);
        let small = dl_accept(DL, Some(3 * C + 1));
        assert_eq!(cl(&mut r, FILE_ACCEPT, &small, t0), [Action::BadMessage]);
    }

    #[test]
    fn relay_client_ignored_cap_is_100_a_second() {
        let t0 = Instant::now();
        let mut r = relay();
        // Chunks naming no transfer: ignored, and not counted by the other cap.
        let c = chunk(0, CHUNK);
        for _ in 0..IGNORED_PER_SECOND {
            assert_eq!(cl(&mut r, FILE_CHUNK, &c, t0), IGN);
        }
        assert_eq!(cl(&mut r, FILE_CHUNK, &c, t0), [Action::BadMessage]);
        assert_eq!(cl(&mut r, FILE_CHUNK, &c, at(t0, 1)), IGN);
    }

    #[test]
    fn relay_agent_cap_drops_other_messages_over_200_a_second() {
        let t0 = Instant::now();
        // The agent's offer, then 99 offers withdrawn at once and one more: 200.
        let mut r = downloading(t0);
        for _ in 0..(AGENT_PER_SECOND - 2) / 2 {
            offered(&mut r, 6, t0);
            let w = dl_cancel(6, GONE);
            assert_eq!(ag(&mut r, FILE_CANCEL, &w, t0), [client_gets(6, GONE)]);
        }
        offered(&mut r, 8, t0);
        // Over the cap, chunks still pass; anything else is dropped, counted and summarised.
        let c = dl_chunk(0, CHUNK);
        let out = ag(&mut r, FILE_CHUNK, &c, t0);
        assert_eq!(out, [Action::ToClient(FILE_CHUNK, c.encode())]);
        let line = Action::Summary("agent[s1]: 1 file messages dropped".into());
        let out = ag(&mut r, FILE_OFFER, &offer(10, "a.txt", 1), t0);
        assert_eq!(out, [Action::Ignored, line]);
        // The dropped offer was never taken: in the next second it is forwarded.
        offered(&mut r, 10, at(t0, 1));
    }

    #[test]
    fn relay_agent_cap_skips_full_acks() {
        let t0 = Instant::now();
        // 300 full acks of an upload in one second all reach the client.
        let mut r = uploading(300 * ACK_EVERY, t0);
        for k in 1..=300 {
            for i in 0..ACK_EVERY / C {
                cl(
                    &mut r,
                    FILE_CHUNK,
                    &chunk((k - 1) * ACK_EVERY + i * C, CHUNK),
                    t0,
                );
            }
            let a = accept(Some(k * ACK_EVERY));
            let out = ag(&mut r, FILE_ACCEPT, &a, t0);
            assert_eq!(out, [Action::ToClient(FILE_ACCEPT, a.encode())]);
        }
        // The agent's accept, 99 offers withdrawn and one more: 200, all forwarded.
        for _ in 0..(AGENT_PER_SECOND - 2) / 2 {
            offered(&mut r, 6, t0);
            let w = dl_cancel(6, GONE);
            assert_eq!(ag(&mut r, FILE_CANCEL, &w, t0), [client_gets(6, GONE)]);
        }
        offered(&mut r, 8, t0);
        let line = Action::Summary("agent[s1]: 1 file messages dropped".into());
        let out = ag(&mut r, FILE_OFFER, &offer(10, "a.txt", 1), t0);
        assert_eq!(out, [Action::Ignored, line]);
    }

    #[test]
    fn relay_tick_writes_the_dropped_summary_once_a_minute() {
        let t0 = Instant::now();
        let mut r = relay();
        let line = |n: u64| Action::Summary(format!("agent[s1]: {n} file messages dropped"));
        let stray = dl_cancel(2, GONE);
        for _ in 0..AGENT_PER_SECOND {
            assert_eq!(ag(&mut r, FILE_CANCEL, &stray, t0), IGN);
        }
        let out = ag(&mut r, FILE_CANCEL, &stray, t0);
        assert_eq!(out, [Action::Ignored, line(1)]);
        for _ in 0..2 {
            assert_eq!(ag(&mut r, FILE_CANCEL, &stray, t0), IGN);
        }
        // The two since are written by the first tick a minute after the last line, once.
        assert_eq!(r.tick(at(t0, 59)), []);
        assert_eq!(r.tick(at(t0, 60)), [line(2)]);
        assert_eq!(r.tick(at(t0, 180)), []);
    }

    /// The fold line for `n` refused client offers.
    fn fold(n: u64) -> Action {
        Action::Summary(format!("client[s1]: {n} refused file offers folded"))
    }

    /// A client offer `o` refused `reason`: the cancel (a `quota` one with its retry time) and a Record
    /// when `recorded`, else the cancel alone, past a last "reached" line, which is skipped.
    fn refused_at(r: &mut FileRelay, o: &FileOffer, reason: &str, now: Instant, recorded: bool) {
        let retry_s = r.quota.retry_s(now, o.size);
        let mut out = cl(r, FILE_OFFER, o, now);
        if out
            .last()
            .is_some_and(|a| matches!(a, Action::Summary(s) if s.starts_with("file quota ")))
        {
            out.pop();
        }
        if reason == QUOTA {
            assert_eq!(out[0], client_quota(o.id, retry_s));
        } else {
            assert_eq!(out[0], client_gets(o.id, reason));
        }
        if recorded {
            assert_eq!(record(&out[1]).outcome, reason);
        }
        assert_eq!(out.len(), if recorded { 2 } else { 1 });
    }

    #[test]
    fn relay_refused_offers_past_10_a_minute_are_folded() {
        let t0 = Instant::now();
        let mut r = relay();
        let bad = offer(5, "../x", 1);
        // 10 in a minute: 10 records.
        for s in 0..RECORDED_REFUSALS as u64 {
            refused_at(&mut r, &bad, BAD_NAME, at(t0, s), true);
        }
        assert_eq!(r.tick(at(t0, 10)), []);
        // The 11th to 30th: none, and one fold line of 20 at the next tick.
        for _ in 11..=30 {
            refused_at(&mut r, &bad, BAD_NAME, at(t0, 20), false);
        }
        assert_eq!(r.tick(at(t0, 20)), [fold(20)]);
        assert_eq!(r.tick(at(t0, 21)), []);
        // The last of the window's minute is folded; the next minute's first 10 are recorded again.
        refused_at(&mut r, &bad, BAD_NAME, at(t0, 59), false);
        for _ in 0..RECORDED_REFUSALS {
            refused_at(&mut r, &bad, BAD_NAME, at(t0, 60), true);
        }
        refused_at(&mut r, &bad, BAD_NAME, at(t0, 60), false);
        // A minute after the last fold line, its own count.
        assert_eq!(r.tick(at(t0, 79)), []);
        assert_eq!(r.tick(at(t0, 80)), [fold(2)]);
        assert_eq!(r.tick(at(t0, 200)), []);
    }

    #[test]
    fn relay_mixed_refusals_count_together() {
        let t0 = Instant::now();
        let mut r = relay();
        cl(&mut r, FILE_OFFER, &offer(ID, "a.txt", 1), t0);
        let mixed = [
            (offer(5, "../x", 1), BAD_NAME),
            (offer(5, "a.txt", MAX_FILE + 1), TOO_LARGE),
            (offer(5, "b.txt", 1), BUSY),
        ];
        for k in 0..12 {
            let (o, why) = &mixed[k % 3];
            refused_at(&mut r, o, why, t0, k < 10);
        }
        assert_eq!(r.tick(t0), [fold(2)]);
        // Transfers off: `denied` is folded the same way.
        let mut off = FileRelay::new("s1", "alice", false);
        for k in 0..11 {
            refused_at(&mut off, &offer(5, "a.txt", 1), DENIED, t0, k < 10);
        }
        assert_eq!(off.tick(t0), [fold(1)]);
    }

    #[test]
    fn relay_detach_writes_a_pending_fold_at_once() {
        let t0 = Instant::now();
        let mut r = relay();
        cl(&mut r, FILE_OFFER, &offer(ID, "a.txt", 1), t0);
        let busy = offer(5, "b.txt", 1);
        for k in 0..11 {
            refused_at(&mut r, &busy, BUSY, t0, k < 10);
        }
        assert_eq!(r.tick(t0), [fold(1)]);
        // Three more, not yet due; the detach writes them after the upload's Record, once.
        for _ in 0..3 {
            refused_at(&mut r, &busy, BUSY, at(t0, 1), false);
        }
        assert_eq!(r.tick(at(t0, 2)), []);
        let out = r.detach(at(t0, 3));
        assert_eq!(record(&out[0]).outcome, DETACHED);
        assert_eq!(out[1..], [fold(3)]);
        assert_eq!(r.detach(at(t0, 4)), []);
        assert_eq!(r.tick(at(t0, 120)), []);
    }

    #[test]
    fn relay_detach_writes_the_agents_pending_dropped_count_first() {
        let t0 = Instant::now();
        let mut r = relay();
        let line = |n: u64| Action::Summary(format!("agent[s1]: {n} file messages dropped"));
        // Nothing dropped: no agent line.
        assert_eq!(r.detach(t0), []);
        let early = offer(DL, "notes.md", 1).encode();
        // The first is summarised at once; four more wait for their minute.
        assert_eq!(
            r.from_agent(FILE_OFFER, &early, at(t0, 1), false),
            [Action::Ignored, line(1)]
        );
        for k in 2..6 {
            assert_eq!(
                r.from_agent(FILE_OFFER, &early, at(t0, k), false),
                [Action::Ignored]
            );
        }
        assert_eq!(r.tick(at(t0, 10)), []);
        assert_eq!(r.detach(at(t0, 11)), [line(4)]);
        assert_eq!(r.detach(at(t0, 12)), []);
        assert_eq!(r.tick(at(t0, 120)), []);
    }

    #[test]
    fn relay_refusal_fold_leaves_the_agent_dropped_line_alone() {
        let t0 = Instant::now();
        let mut r = relay();
        let line = |n: u64| Action::Summary(format!("agent[s1]: {n} file messages dropped"));
        let bad = offer(5, "../x", 1);
        for k in 0..11 {
            refused_at(&mut r, &bad, BAD_NAME, t0, k < 10);
        }
        let early = offer(DL, "notes.md", 1).encode();
        let out = r.from_agent(FILE_OFFER, &early, t0, false);
        assert_eq!(out, [Action::Ignored, line(1)]);
        assert_eq!(r.tick(t0), [fold(1)]);
        // Two of each since: one line each a minute later, each with its own count.
        for _ in 0..2 {
            refused_at(&mut r, &bad, BAD_NAME, at(t0, 1), false);
            assert_eq!(r.from_agent(FILE_OFFER, &early, at(t0, 1), false), IGN);
        }
        assert_eq!(r.tick(at(t0, 59)), []);
        assert_eq!(r.tick(at(t0, 60)), [line(2), fold(2)]);
    }

    #[test]
    fn relay_accepted_upload_past_10_refusals_still_gets_its_record() {
        let t0 = Instant::now();
        let mut r = relay();
        for k in 0..15 {
            refused_at(&mut r, &offer(5, "../x", 1), BAD_NAME, t0, k < 10);
        }
        let o = offer(ID, "report.txt", 1);
        assert_eq!(
            cl(&mut r, FILE_OFFER, &o, t0),
            [Action::ToAgent(FILE_OFFER, o.encode())]
        );
        ag(&mut r, FILE_ACCEPT, &accept(None), t0);
        cl(&mut r, FILE_CHUNK, &chunk(0, 1), t0);
        cl(&mut r, FILE_DONE, &done(ID, 7, None), t0);
        let out = ag(
            &mut r,
            FILE_DONE,
            &done(ID, 7, Some("report.txt")),
            at(t0, 1),
        );
        assert_eq!(record(&out[1]).outcome, DONE);
        assert_eq!(out.len(), 2);
        assert_eq!(r.tick(at(t0, 1)), [fold(5)]);
    }

    /// A relay whose session quota holds `n` transfers of `bytes` each, taken at `now`.
    fn quota_relay(n: usize, bytes: u64, now: Instant) -> FileRelay {
        let mut q = Quota::default();
        for _ in 0..n {
            assert!(q.take(now, bytes));
        }
        relay().with_quota(q)
    }

    #[test]
    fn relay_full_quota_refuses_a_valid_offer_with_nothing_to_the_agent() {
        let t0 = Instant::now();
        let mut r = quota_relay(QUOTA_TRANSFERS, 0, t0);
        let out = cl(&mut r, FILE_OFFER, &offer(ID, "a.txt", 1), t0);
        assert_eq!(out[0], client_quota(ID, 3600));
        let rec = record(&out[1]);
        assert_eq!((rec.outcome, rec.bytes), (QUOTA, 0));
        let line = rec.to_string();
        assert!(line.contains(" bytes=0 sha256=- relay_sha256=- outcome=quota "));
        assert!(matches!(&out[2], Action::Summary(s) if s.starts_with("file quota ")));
        assert_eq!(out.len(), 3);
        assert_eq!(r.quota.held(), QUOTA_TRANSFERS);
    }

    /// The "reached" line of session `s1`, user `alice`, full by count at the default limits.
    fn reached(held_bytes: u64, retry_s: u64) -> Action {
        Action::Summary(format!(
            "file quota session=s1 user=\"alice\" reached held=1000 held_bytes={held_bytes} \
             limit=1000 limit_bytes=17179869184 retry_s={retry_s}"
        ))
    }

    #[test]
    fn relay_offer_ten_minutes_into_a_full_quota_gets_retry_s_and_one_reached_line() {
        // Full at t0, so the first entry leaves at t0 + 3600 s.
        let t0 = Instant::now();
        let mut r = quota_relay(QUOTA_TRANSFERS, 0, t0);
        let out = cl(&mut r, FILE_OFFER, &offer(ID, "a.txt", 1), at(t0, 600));
        assert_eq!(out[0], client_quota(ID, 3000));
        assert_eq!(record(&out[1]).outcome, QUOTA);
        assert_eq!(out[2..], [reached(0, 3000)]);
        // The next refusal has no line of its own.
        let out = cl(&mut r, FILE_OFFER, &offer(ID, "a.txt", 1), at(t0, 601));
        assert_eq!(out[0], client_quota(ID, 2999));
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn relay_reached_line_escapes_the_user_as_the_record_does() {
        let t0 = Instant::now();
        let mut q = Quota::default();
        assert!((0..QUOTA_TRANSFERS).all(|_| q.take(t0, 1)));
        let mut r = FileRelay::new("s1", "al\"ice\n held=0", true).with_quota(q);
        let out = cl(&mut r, FILE_OFFER, &offer(ID, "a.txt", 1), t0);
        let user = "user=\"al\\\"ice\\n held=0\"";
        assert!(record(&out[1]).to_string().contains(user));
        let line = format!(
            "file quota session=s1 {user} reached held=1000 held_bytes=1000 limit=1000 \
             limit_bytes=17179869184 retry_s=3600"
        );
        assert_eq!(out[2..], [Action::Summary(line)]);
    }

    #[test]
    fn relay_30_quota_refusals_in_a_minute_give_one_reached_line_beside_the_fold() {
        let t0 = Instant::now();
        let mut r = quota_relay(QUOTA_TRANSFERS, 0, t0);
        let (mut records, mut lines) = (0, 0);
        for k in 0..30u64 {
            let out = cl(&mut r, FILE_OFFER, &offer(5, "a.txt", 1), at(t0, k * 2));
            assert_eq!(out[0], client_quota(5, 3600 - k * 2));
            records += out
                .iter()
                .filter(|a| matches!(a, Action::Record(_)))
                .count();
            lines += out
                .iter()
                .filter(|a| matches!(a, Action::Summary(s) if s.starts_with("file quota ")))
                .count();
        }
        assert_eq!((records, lines), (10, 1));
        assert_eq!(r.tick(at(t0, 60)), [fold(20)]);
    }

    #[test]
    fn relay_refused_accept_carries_retry_s_to_the_client_only() {
        let t0 = Instant::now();
        let mut r = quota_relay(QUOTA_TRANSFERS, 0, t0);
        offered(&mut r, DL, at(t0, 600));
        let out = cl(&mut r, FILE_ACCEPT, &dl_accept(DL, None), at(t0, 600));
        assert_eq!(out[..2], [client_quota(DL, 3000), agent_gets(DL, QUOTA)]);
        assert_eq!(record(&out[2]).outcome, QUOTA);
        assert_eq!(out[3..], [reached(0, 3000)]);
    }

    #[test]
    fn relay_quota_of_3_transfers_refuses_the_4th_valid_offer() {
        // Each offer on an attach of its own, the quota handed on.
        let t0 = Instant::now();
        let mut q = Quota::new(QuotaLimits::new(3, 2).unwrap());
        for id in [1, 3, 5] {
            let mut r = relay().with_quota(q);
            let o = offer(id, "a.txt", 1);
            let out = cl(&mut r, FILE_OFFER, &o, at(t0, id));
            assert_eq!(out, [Action::ToAgent(FILE_OFFER, o.encode())]);
            q = r.take_quota();
        }
        let mut r = relay().with_quota(q);
        let out = cl(&mut r, FILE_OFFER, &offer(7, "a.txt", 1), at(t0, 10));
        assert_eq!(out[0], client_quota(7, 3591));
        assert!(!out.iter().any(|a| matches!(a, Action::ToAgent(..))));
        let line = "file quota session=s1 user=\"alice\" reached held=3 held_bytes=3 limit=3 \
                    limit_bytes=2147483648 retry_s=3591";
        assert_eq!(out[2..], [Action::Summary(line.into())]);
    }

    #[test]
    fn relay_agents_cancel_with_retry_s_reaches_the_client_without_it() {
        // No peer's `retry_s` is forwarded; re-encoding drops it.
        let t0 = Instant::now();
        let mut r = relay();
        cl(&mut r, FILE_OFFER, &offer(ID, "a.txt", 1), t0);
        let out = r.from_agent(FILE_CANCEL, &quota_cancel(ID, 754), t0, true);
        assert_eq!(out[0], client_gets(ID, QUOTA));
        offered(&mut r, DL, t0);
        let out = r.from_agent(FILE_CANCEL, &quota_cancel(DL, 754), t0, true);
        assert_eq!(out, [client_gets(DL, QUOTA)]);
    }

    #[test]
    fn relay_refused_offers_count_until_the_quota_is_full() {
        let t0 = Instant::now();
        let mut r = quota_relay(QUOTA_TRANSFERS - 1, 0, t0);
        let bad = offer(5, "../x", 1);
        for why in [BAD_NAME, QUOTA, QUOTA] {
            refused_at(&mut r, &bad, why, t0, true);
        }
        assert_eq!(r.quota.held(), QUOTA_TRANSFERS);
    }

    #[test]
    fn relay_denied_offers_count_nothing() {
        let t0 = Instant::now();
        let mut r = FileRelay::new("s1", "alice", false);
        for k in 0..50 {
            refused_at(&mut r, &offer(5, "a.txt", 1), DENIED, t0, k < 10);
        }
        assert_eq!(r.quota.held(), 0);
    }

    #[test]
    fn relay_quota_moved_to_the_next_relay_keeps_its_count() {
        let t0 = Instant::now();
        let mut r = relay();
        let o = offer(ID, "a.txt", 7);
        assert_eq!(
            cl(&mut r, FILE_OFFER, &o, t0),
            [Action::ToAgent(FILE_OFFER, o.encode())]
        );
        let next = relay().with_quota(r.take_quota());
        assert_eq!((next.quota.held(), next.quota.bytes()), (1, 7));
        assert_eq!(r.quota.held(), 0);
    }

    #[test]
    fn relay_offer_past_the_held_bytes_is_quota() {
        let t0 = Instant::now();
        let mut r = quota_relay(16, MAX_FILE, t0);
        refused_at(&mut r, &offer(ID, "a.txt", 1), QUOTA, t0, true);
        assert_eq!((r.quota.held(), r.quota.bytes()), (16, QUOTA_BYTES));
        let empty = offer(ID, "a.txt", 0);
        let out = cl(&mut r, FILE_OFFER, &empty, t0);
        assert_eq!(out, [Action::ToAgent(FILE_OFFER, empty.encode())]);
        assert_eq!(r.quota.held(), 17);
    }

    #[test]
    fn relay_accept_over_the_quota_is_cancelled_both_ways_and_withdrawn() {
        let t0 = Instant::now();
        // Full by count, and full by bytes.
        for mut r in [
            quota_relay(QUOTA_TRANSFERS, 0, t0),
            quota_relay(16, MAX_FILE, t0),
        ] {
            let held = r.quota.held();
            offered(&mut r, DL, t0);
            let out = cl(&mut r, FILE_ACCEPT, &dl_accept(DL, Some(0)), t0);
            assert_eq!(out[..2], [client_quota(DL, 3600), agent_gets(DL, QUOTA)]);
            let rec = record(&out[2]);
            assert_eq!((rec.outcome, rec.bytes), (QUOTA, 0));
            assert!(rec.to_string().contains(" dir=download "));
            assert!(matches!(&out[3], Action::Summary(s) if s.starts_with("file quota ")));
            assert_eq!(out.len(), 4);
            assert_eq!(r.quota.held(), held);
            // The offer is withdrawn.
            assert_eq!(cl(&mut r, FILE_ACCEPT, &dl_accept(DL, Some(0)), t0), IGN);
        }
    }

    #[test]
    fn relay_download_start_counts_and_a_busy_accept_counts_nothing() {
        let t0 = Instant::now();
        let mut r = downloading(t0);
        assert_eq!((r.quota.held(), r.quota.bytes()), (1, 4 * C));
        offered(&mut r, 6, t0);
        let out = cl(&mut r, FILE_ACCEPT, &dl_accept(6, None), t0);
        assert_eq!(out[..2], [client_gets(6, BUSY), agent_gets(6, BUSY)]);
        assert_eq!((r.quota.held(), r.quota.bytes()), (1, 4 * C));
    }

    #[test]
    fn relay_quota_refusals_of_offers_and_accepts_are_folded() {
        let t0 = Instant::now();
        let mut r = quota_relay(QUOTA_TRANSFERS, 0, t0);
        let mut records = 0;
        for k in 0..15u64 {
            let out = cl(&mut r, FILE_OFFER, &offer(5, "a.txt", 1), at(t0, k));
            assert_eq!(out[0], client_quota(5, 3600 - k));
            records += out
                .iter()
                .filter(|a| matches!(a, Action::Record(_)))
                .count();
            let id = DL + 2 * k;
            offered(&mut r, id, at(t0, k));
            let out = cl(&mut r, FILE_ACCEPT, &dl_accept(id, None), at(t0, k));
            assert_eq!(
                out[..2],
                [client_quota(id, 3600 - k), agent_gets(id, QUOTA)]
            );
            records += out
                .iter()
                .filter(|a| matches!(a, Action::Record(_)))
                .count();
        }
        assert_eq!(records, 10);
        assert_eq!(r.tick(at(t0, 15)), [fold(20)]);
    }

    const GIB: u64 = 1 << 30;

    /// A relay with a 2 GiB quota (`QuotaLimits::new(1000, 2)`).
    fn two_gib_relay() -> FileRelay {
        let limits = QuotaLimits::new(1000, 2).unwrap();
        relay().with_quota(Quota::new(limits))
    }

    /// The client's 1 GiB upload `id`, forwarded to the agent.
    fn gib_upload(r: &mut FileRelay, id: u64, t0: Instant) {
        let o = offer(id, "big.bin", GIB);
        assert_eq!(
            cl(r, FILE_OFFER, &o, t0),
            [Action::ToAgent(FILE_OFFER, o.encode())]
        );
    }

    /// Nothing was refunded: 1 GiB is still held, a second 1 GiB offer passes (and is cancelled,
    /// so it does not make the third `busy`), and a third is refused `quota`.
    fn second_passes_third_refused(r: &mut FileRelay, t0: Instant) {
        assert_eq!((r.quota.held(), r.quota.bytes()), (1, GIB));
        gib_upload(r, 5, t0);
        cl(r, FILE_CANCEL, &dl_cancel(5, "cancelled"), t0);
        assert_eq!((r.quota.held(), r.quota.bytes()), (2, 2 * GIB));
        let third = offer(7, "big.bin", GIB);
        let out = cl(r, FILE_OFFER, &third, t0);
        assert!(matches!(&out[0], Action::ToClient(FILE_CANCEL, _)));
        assert_eq!(record(&out[1]).outcome, QUOTA);
        assert_eq!(r.quota.bytes(), 2 * GIB);
    }

    #[test]
    fn relay_ended_upload_keeps_its_gib_whoever_ends_it() {
        let t0 = Instant::now();
        for how in [
            "client", "no_space", "exists", "bad_hash", "stall", "detach",
        ] {
            let mut r = two_gib_relay();
            gib_upload(&mut r, ID, t0);
            ag(&mut r, FILE_ACCEPT, &accept(None), t0);
            match how {
                "client" => {
                    cl(&mut r, FILE_CANCEL, &dl_cancel(ID, "cancelled"), t0);
                }
                "stall" => {
                    let out = r.tick(at(t0, 61));
                    assert!(out.iter().any(|a| matches!(a, Action::Record(_))), "{how}");
                }
                "detach" => {
                    let out = r.detach(at(t0, 5));
                    assert_eq!(record(&out[0]).outcome, DETACHED);
                    let q = r.take_quota();
                    r = relay().with_quota(q);
                }
                reason => {
                    ag(&mut r, FILE_CANCEL, &dl_cancel(ID, reason), t0);
                }
            }
            // The upload is over: the slot is free again.
            let now = if how == "stall" { at(t0, 61) } else { t0 };
            second_passes_third_refused(&mut r, now);
        }
    }

    #[test]
    fn relay_same_file_offered_again_after_its_cancel_is_counted_again() {
        let t0 = Instant::now();
        let mut r = two_gib_relay();
        gib_upload(&mut r, ID, t0);
        cl(&mut r, FILE_CANCEL, &dl_cancel(ID, "cancelled"), t0);
        assert_eq!((r.quota.held(), r.quota.bytes()), (1, GIB));
        gib_upload(&mut r, ID + 2, t0);
        assert_eq!((r.quota.held(), r.quota.bytes()), (2, 2 * GIB));
    }

    #[test]
    fn relay_cancelled_download_keeps_its_gib_whoever_cancels() {
        let t0 = Instant::now();
        for by_client in [true, false] {
            let mut r = two_gib_relay();
            let o = offer(DL, "big.bin", GIB);
            ag(&mut r, FILE_OFFER, &o, t0);
            cl(&mut r, FILE_ACCEPT, &dl_accept(DL, Some(0)), t0);
            if by_client {
                cl(&mut r, FILE_CANCEL, &dl_cancel(DL, "cancelled"), t0);
            } else {
                ag(&mut r, FILE_CANCEL, &dl_cancel(DL, "cancelled"), t0);
            }
            second_passes_third_refused(&mut r, t0);
        }
    }

    /// Arbitrary message sequences from both sides.
    mod bounds {
        use super::*;
        use proptest::prelude::*;

        #[derive(Debug, Clone)]
        enum Op {
            Client(u16, Vec<u8>),
            Agent(u16, Vec<u8>, bool),
            Tick,
            Detach,
        }

        fn msg() -> impl Strategy<Value = (u16, Vec<u8>)> {
            let id = || 0u64..8;
            let off = || (0u64..5).prop_map(|k| k * C);
            let name = prop::sample::select(vec!["a.txt", "b.md", "../x", "con.txt"]);
            let size = prop::sample::select(vec![0, 1, C + 1, 4 * C, MAX_FILE + 1]);
            let len = prop::sample::select(vec![1usize, 7, CHUNK]);
            let why = prop::sample::select(vec![CANCELLED, BUSY, GONE, "other"]);
            prop_oneof![
                (id(), name, size).prop_map(|(i, n, s)| (FILE_OFFER, offer(i, n, s).encode())),
                (id(), prop::option::of(off()))
                    .prop_map(|(i, o)| (FILE_ACCEPT, dl_accept(i, o).encode())),
                (id(), off(), len).prop_map(|(id, offset, n)| {
                    let data = Bstr(vec![0; n]);
                    (FILE_CHUNK, FileChunk { id, offset, data }.encode())
                }),
                (id(), 0u8..2, prop::option::of(Just("a.txt")))
                    .prop_map(|(i, h, n)| (FILE_DONE, done(i, h, n).encode())),
                (id(), why).prop_map(|(i, w)| (FILE_CANCEL, dl_cancel(i, w).encode())),
                (
                    0x0500u16..=0x0505,
                    prop::collection::vec(any::<u8>(), 0..12)
                ),
            ]
        }

        fn op() -> impl Strategy<Value = Op> {
            prop_oneof![
                8 => msg().prop_map(|(t, b)| Op::Client(t, b)),
                8 => (msg(), prop::bool::weighted(0.9)).prop_map(|((t, b), e)| Op::Agent(t, b, e)),
                1 => Just(Op::Tick),
                1 => Just(Op::Detach),
            ]
        }

        fn dt() -> impl Strategy<Value = u64> {
            prop_oneof![4 => Just(0u64), 2 => 0u64..2000, 1 => Just(61_000u64)]
        }

        proptest! {
            #[test]
            fn relay_never_panics_and_keeps_its_bounds(
                ops in prop::collection::vec((op(), dt()), 0..300),
            ) {
                let mut now = Instant::now();
                let mut r = relay();
                for (op, dt) in ops {
                    now += Duration::from_millis(dt);
                    match op {
                        Op::Client(t, b) => drop(r.from_client(t, &b, now)),
                        Op::Agent(t, b, e) => drop(r.from_agent(t, &b, now, e)),
                        Op::Tick => drop(r.tick(now)),
                        Op::Detach => drop(r.detach(now)),
                    }
                    prop_assert!(r.offers.len() <= MAX_OFFERS);
                    let live = |t: &Option<Transfer>, d| {
                        t.as_ref().is_none_or(|t| t.direction() == d && t.ended().is_none())
                    };
                    prop_assert!(live(&r.upload, Direction::Upload));
                    prop_assert!(live(&r.download, Direction::Download));
                }
            }
        }
    }

    /// The SHA-256 of `data` in lowercase hex.
    fn hash_of(data: &[u8]) -> String {
        hex(&Sha256::digest(data))
    }

    fn only_record(out: &[Action]) -> Record {
        record(out.last().unwrap()).clone()
    }

    #[test]
    fn relay_hash_is_of_the_bytes_forwarded_not_the_claim() {
        // The sender's claim is `sha256=`, jdvd's own hash of the bytes `relay_sha256=`.
        let t0 = Instant::now();
        let mut r = uploading(3, t0);
        let c = FileChunk {
            id: ID,
            offset: 0,
            data: Bstr(b"abc".to_vec()),
        };
        cl(&mut r, FILE_CHUNK, &c, t0);
        cl(&mut r, FILE_DONE, &done(ID, 7, None), t0);
        let rec = only_record(&ag(&mut r, FILE_DONE, &done(ID, 7, None), t0));
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(rec.outcome, DONE);
        assert_eq!(rec.sha256, Some("07".repeat(32)));
        assert_eq!(rec.relay_sha256.as_deref(), Some(abc));
        let want = format!(
            "sha256={} relay_sha256={abc} outcome=done ",
            "07".repeat(32)
        );
        assert!(rec.to_string().contains(&want), "{rec}");
    }

    #[test]
    fn relay_hash_survives_a_last_chunk_done_and_cancel_race() {
        // The client's last chunk, its file_done and its file_cancel back to back.
        let t0 = Instant::now();
        let mut r = uploading(C + 1, t0);
        cl(&mut r, FILE_CHUNK, &chunk(0, CHUNK), t0);
        cl(&mut r, FILE_CHUNK, &chunk(C, 1), t0);
        cl(&mut r, FILE_DONE, &done(ID, 7, None), t0);
        let rec = only_record(&cl(&mut r, FILE_CANCEL, &cancel(CANCELLED), t0));
        assert_eq!((rec.outcome, rec.bytes), (CANCELLED, C + 1));
        assert_eq!(rec.relay_sha256, Some(hash_of(&[0x5a; CHUNK + 1])));
    }

    /// `downloading`, with all its 4 chunks forwarded to the client.
    fn downloaded(t0: Instant) -> FileRelay {
        let mut r = downloading(t0);
        for k in 0..4 {
            ag(&mut r, FILE_CHUNK, &dl_chunk(k * C, CHUNK), t0);
        }
        r
    }

    #[test]
    fn relay_hash_of_a_download_taken_in_full_then_cancelled() {
        let t0 = Instant::now();
        let all = hash_of(&[1; 4 * CHUNK]);
        // By the client, with no file_done from the agent yet, and with reason `io`.
        for why in [CANCELLED, IO] {
            let mut r = downloaded(t0);
            let out = cl(&mut r, FILE_CANCEL, &dl_cancel(DL, why), t0);
            let rec = only_record(&out);
            assert_eq!((rec.outcome, rec.bytes), (why, 4 * C));
            let hashes = (rec.sha256.as_deref(), rec.relay_sha256.as_deref());
            assert_eq!(hashes, (None, Some(&all[..])));
            assert!(
                rec.to_string()
                    .contains(&format!(" sha256=- relay_sha256={all} "))
            );
        }
        // The client's queue refused the agent's file_done after every chunk.
        let mut r = downloaded(t0);
        ag(&mut r, FILE_DONE, &done(DL, 9, None), t0);
        let rec = only_record(&r.cancel(Direction::Download, IO, t0, Some(FILE_DONE)));
        assert_eq!(rec.relay_sha256, Some(all));
    }

    #[test]
    fn relay_hash_is_absent_unless_every_byte_went_through() {
        let t0 = Instant::now();
        // Cancelled part-way.
        let mut r = downloading(t0);
        ag(&mut r, FILE_CHUNK, &dl_chunk(0, CHUNK), t0);
        let rec = only_record(&cl(&mut r, FILE_CANCEL, &dl_cancel(DL, CANCELLED), t0));
        assert_eq!(rec.relay_sha256, None);
        // The client's queue refused the last chunk: jdvd counted it, the client never had it.
        let mut r = downloaded(t0);
        let rec = only_record(&r.cancel(Direction::Download, IO, t0, Some(FILE_CHUNK)));
        assert_eq!((rec.bytes, rec.relay_sha256.as_deref()), (4 * C, None));
        assert!(
            rec.to_string()
                .contains(" sha256=- relay_sha256=- outcome=io ")
        );
        // A refused offer.
        let out = cl(&mut relay(), FILE_OFFER, &offer(ID, "../x", 0), t0);
        assert_eq!(only_record(&out).relay_sha256, None);
    }

    /// The first thing in `code` that could touch a file, if any: an identifier `fs` however
    /// it is reached (`std::fs`, `tokio::fs`, `rustix::fs`, `std::os::unix::fs`, `use std::{io,
    /// fs}`), `File::` or `OpenOptions`.
    fn filesystem_code(code: &str) -> Option<&'static str> {
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        let mut rest = code;
        while let Some(start) = rest.find(ident) {
            let tail = &rest[start..];
            let (word, after) = tail.split_at(tail.find(|c| !ident(c)).unwrap_or(tail.len()));
            match word {
                "fs" => return Some("fs"),
                "OpenOptions" => return Some("OpenOptions"),
                "File" if after.trim_start().starts_with("::") => return Some("File::"),
                _ => {}
            }
            rest = after;
        }
        None
    }

    #[test]
    fn filesystem_check_refuses_every_spelling() {
        for (src, found) in [
            ("use rustix::fs::openat;", "fs"),
            ("std::os::unix::fs::symlink(a, b)", "fs"),
            ("use std::{io, fs};", "fs"),
            ("std::fs::read(p)", "fs"),
            ("tokio::fs::write(p, b)", "fs"),
            ("File::open(p)", "File::"),
            ("OpenOptions::new()", "OpenOptions"),
        ] {
            assert_eq!(filesystem_code(src), Some(found), "{src}");
        }
        assert_eq!(filesystem_code("let fsync = Filed::x(offs);"), None);
    }

    #[test]
    fn module_has_no_filesystem_code() {
        // jdvd never touches the user's files. Only the code above the tests is checked.
        let src = include_str!("file_relay.rs");
        let code = src.split("#[cfg(test)]").next().unwrap();
        assert!(code.len() < src.len());
        assert_eq!(filesystem_code(code), None, "file_relay.rs names it");
    }
}
