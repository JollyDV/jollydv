//! Connection limits of spec/protocol.md §3 step 1. No I/O and no clock: the caller passes `now`.
//!
//! [`Limits`] counts every connection from accept until it authenticates. At accept the caller
//! makes a `oneshot` pair, hands the sender to `auth::authenticate` (or keeps it for a plain HTTP
//! connection) and runs [`release_on`] with the receiver: the slot is freed when the signal fires
//! or the sender is dropped with the connection. [`Timers`] holds one connection's HTTP deadlines;
//! the caller closes the connection once `now` reaches [`Timers::deadline`].

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use crate::login::lock;

const TOTAL: usize = 64;
const PER_SOURCE: usize = 8;
const REQUEST: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(5);
const RESPONSE: Duration = Duration::from_secs(10);

/// An IPv4 address or an IPv6 /48. IPv4-mapped IPv6 addresses count as IPv4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    V4([u8; 4]),
    V6([u8; 6]),
}

impl From<IpAddr> for Source {
    fn from(ip: IpAddr) -> Self {
        match ip.to_canonical() {
            IpAddr::V4(a) => Source::V4(a.octets()),
            IpAddr::V6(a) => {
                let o = a.octets();
                Source::V6([o[0], o[1], o[2], o[3], o[4], o[5]])
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admit {
    /// The source already holds 8, or the cap is full and no holder is larger than the source.
    Refused,
    /// Accepted as `id`; the caller must close the `evicted` connection.
    Accepted { id: u64, evicted: Option<u64> },
}

/// Unauthenticated connections, oldest first; never more than 64.
#[derive(Default)]
pub struct Limits {
    conns: Vec<(u64, Source)>,
    next_id: u64,
}

impl Limits {
    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.conns.len()
    }

    fn held(&self, s: Source) -> usize {
        self.conns.iter().filter(|c| c.1 == s).count()
    }

    pub fn admit(&mut self, src: Source) -> Admit {
        let mine = self.held(src);
        if mine >= PER_SOURCE {
            return Admit::Refused;
        }
        let mut evicted = None;
        if self.conns.len() >= TOTAL {
            // The largest holder. Scanning oldest first with a strict `>`, the first entry seen at
            // the top count is both the tie-break (the oldest connection) and its source's oldest.
            let mut best: Option<(usize, usize)> = None; // (count, index)
            for (i, &(_, s)) in self.conns.iter().enumerate() {
                let n = self.held(s);
                if best.is_none_or(|b| n > b.0) {
                    best = Some((n, i));
                }
            }
            match best {
                Some((n, i)) if mine < n => evicted = Some(self.conns.remove(i).0),
                _ => return Admit::Refused,
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        self.conns.push((id, src));
        Admit::Accepted { id, evicted }
    }

    /// Frees the slot: the connection authenticated or closed. Unknown ids (evicted) are ignored.
    pub fn release(&mut self, id: u64) {
        self.conns.retain(|c| c.0 != id);
    }
}

/// Holds `id`'s slot until `authenticate`'s `authenticated_tx` fires, or is dropped because the connection
/// ended, then frees it.
pub async fn release_on(limits: Arc<Mutex<Limits>>, id: u64, authenticated: oneshot::Receiver<()>) {
    let _ = authenticated.await;
    lock(&limits).release(id);
}

#[derive(Clone, Copy, Debug)]
enum State {
    /// Until the first request is complete: 5 s from accept, whatever arrives.
    First(Instant),
    /// Keep-alive between requests: 5 s.
    Idle(Instant),
    /// A later request: 5 s from its first byte.
    Reading(Instant),
    /// Request complete. `deadline`: 10 s after the last write, none before the response's first
    /// byte (a queued `/login` attempt is bounded by its queue). `next`: the first byte of a
    /// pipelined request, whose 5 s start when this response is done. `queued`: pipelined
    /// requests already complete, each waiting for the response before it to be flushed.
    Responding {
        deadline: Option<Instant>,
        next: Option<Instant>,
        queued: usize,
    },
    /// Upgraded to WebSocket: `authenticate`'s 5 s `auth` deadline takes over.
    Upgraded,
}

/// A request just completed: no deadline before its response's first byte.
fn responding() -> State {
    State::Responding {
        deadline: None,
        next: None,
        queued: 0,
    }
}

pub struct Timers {
    state: State,
}

impl Timers {
    pub fn new(accepted: Instant) -> Self {
        Timers {
            state: State::First(accepted + REQUEST),
        }
    }

    /// When the connection must be closed, if ever.
    pub fn deadline(&self) -> Option<Instant> {
        match self.state {
            State::First(d) | State::Idle(d) | State::Reading(d) => Some(d),
            State::Responding { deadline, .. } => deadline,
            State::Upgraded => None,
        }
    }

    /// Bytes arrived. Only the first byte of a later request starts its 5 s.
    pub fn read(&mut self, now: Instant) {
        match &mut self.state {
            State::Idle(_) => self.state = State::Reading(now + REQUEST),
            State::Responding { next, .. } => *next = next.or(Some(now)),
            _ => {}
        }
    }

    /// The request's headers and body are complete.
    pub fn request_done(&mut self) {
        match &mut self.state {
            // The previous response isn't flushed yet: keep its deadline, and queue this request.
            State::Responding { queued, .. } => *queued += 1,
            State::Upgraded => {}
            _ => self.state = responding(),
        }
    }

    /// The response wrote bytes: 10 s more without progress closes.
    pub fn wrote(&mut self, now: Instant) {
        if let State::Responding { deadline, .. } = &mut self.state {
            *deadline = Some(now + RESPONSE);
        }
    }

    /// The response is complete: the next queued request's response, idle keep-alive, or the
    /// pipelined request's 5 s. Called once per response, in order.
    pub fn response_done(&mut self, now: Instant) {
        self.state = match self.state {
            // The bytes that set `next` may be the queued request's own; a later request's next
            // byte starts its 5 s again.
            State::Responding {
                queued: q @ 1.., ..
            } => State::Responding {
                deadline: None,
                next: None,
                queued: q - 1,
            },
            State::Responding { next: Some(t), .. } => State::Reading(t + REQUEST),
            State::Upgraded => State::Upgraded,
            _ => State::Idle(now + IDLE),
        };
    }

    pub fn upgraded(&mut self) {
        self.state = State::Upgraded;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    // Synthetic sources from small numbers, never a real address.
    fn src(n: u32) -> Source {
        Source::from(IpAddr::V4(Ipv4Addr::from(n)))
    }
    fn v6(a: u16, b: u16, c: u16, d: u16) -> Source {
        Source::from(IpAddr::V6(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 1)))
    }
    fn at(t0: Instant, s: u64) -> Instant {
        t0 + Duration::from_secs(s)
    }
    fn id(a: Admit) -> u64 {
        match a {
            Admit::Accepted { id, .. } => id,
            Admit::Refused => panic!("refused"),
        }
    }
    /// Eight sources holding eight each, oldest first as (source, id).
    fn full() -> (Limits, Vec<(u32, u64)>) {
        let mut l = Limits::default();
        let mut ids = vec![];
        for s in 1..=8 {
            for _ in 0..8 {
                ids.push((s, id(l.admit(src(s)))));
            }
        }
        (l, ids)
    }

    #[test]
    fn per_source_cap_is_eight() {
        let mut l = Limits::default();
        for _ in 0..8 {
            id(l.admit(src(1)));
        }
        assert_eq!(l.admit(src(1)), Admit::Refused);
        id(l.admit(src(2)));
        assert_eq!(l.count(), 9);
    }

    #[test]
    fn ipv6_counts_per_48_and_mapped_ipv4_as_ipv4() {
        assert_eq!(v6(1, 2, 3, 4), v6(1, 2, 3, 0xffff));
        assert_ne!(v6(1, 2, 3, 4), v6(1, 2, 4, 4));
        let mapped = Ipv4Addr::from(7u32).to_ipv6_mapped();
        assert_eq!(Source::from(IpAddr::V6(mapped)), src(7));
        let mut l = Limits::default();
        for d in 0..8 {
            id(l.admit(v6(1, 2, 3, d)));
        }
        assert_eq!(l.admit(v6(1, 2, 3, 99)), Admit::Refused);
    }

    #[test]
    fn total_cap_is_64_and_evicts_the_largest_holders_oldest() {
        let (mut l, ids) = full();
        assert_eq!(l.count(), 64);
        // A tie at 8: a newcomer holding none evicts the oldest connection of all.
        let a = l.admit(src(9));
        assert_eq!(
            a,
            Admit::Accepted {
                id: 64,
                evicted: Some(ids[0].1)
            }
        );
        // Source 1 now holds 7; sources 2..=8 hold 8, so source 2's oldest goes next.
        let a = l.admit(src(9));
        assert_eq!(
            a,
            Admit::Accepted {
                id: 65,
                evicted: Some(ids[8].1)
            }
        );
        assert_eq!(l.count(), 64);
        // One largest holder: source 5 holds two, everyone else one; it loses its oldest (id 4).
        let mut l = Limits::default();
        for s in 1..=32 {
            id(l.admit(src(s)));
        }
        let second5 = id(l.admit(src(5)));
        for s in 33..=63 {
            id(l.admit(src(s)));
        }
        assert_eq!(l.count(), 64);
        assert_eq!(
            l.admit(src(100)),
            Admit::Accepted {
                id: 64,
                evicted: Some(4)
            }
        );
        // Now all hold one: the next newcomer evicts the oldest of all (id 0), not source 5's.
        assert_eq!(
            l.admit(src(101)),
            Admit::Accepted {
                id: 65,
                evicted: Some(0)
            }
        );
        assert!(l.conns.iter().any(|c| c.0 == second5));
    }

    #[test]
    fn a_full_cap_refuses_a_source_as_large_as_the_largest() {
        let mut l = Limits::default();
        for s in 1..=32 {
            id(l.admit(src(s)));
            id(l.admit(src(s)));
        }
        id(l.admit(src(33)));
        id(l.admit(src(33)));
        assert_eq!(l.count(), 64);
        assert_eq!(l.admit(src(33)), Admit::Refused);
        assert_eq!(l.count(), 64);
    }

    #[tokio::test(start_paused = true)]
    async fn slot_is_released_on_the_authenticated_signal() {
        let limits = Arc::new(Mutex::new(Limits::default()));
        let mut held = vec![];
        for _ in 0..2 {
            let c = id(lock(&limits).admit(src(1)));
            let (tx, rx) = oneshot::channel();
            held.push((tokio::spawn(release_on(limits.clone(), c, rx)), tx));
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(lock(&limits).count(), 2, "held until authenticated");
        let (task, tx) = held.remove(0);
        tx.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(lock(&limits).count(), 1);
        // A connection that ends without authenticating drops its sender: the slot goes too.
        let (task, tx) = held.remove(0);
        drop(tx);
        task.await.unwrap();
        assert_eq!(lock(&limits).count(), 0);
    }

    #[test]
    fn first_request_must_finish_within_5_s_of_accept() {
        let t0 = Instant::now();
        let mut t = Timers::new(t0);
        t.read(at(t0, 1));
        t.read(at(t0, 4));
        assert_eq!(t.deadline(), Some(at(t0, 5)));
    }

    #[test]
    fn later_request_must_finish_within_5_s_of_its_first_byte() {
        let t0 = Instant::now();
        let mut t = Timers::new(t0);
        t.request_done();
        t.wrote(at(t0, 1));
        t.response_done(at(t0, 2));
        t.read(at(t0, 4));
        assert_eq!(t.deadline(), Some(at(t0, 9)));
        t.read(at(t0, 8));
        assert_eq!(t.deadline(), Some(at(t0, 9)));
        // A request pipelined behind a response: its 5 s run from its first byte, not from idle.
        t.request_done();
        t.read(at(t0, 9));
        t.wrote(at(t0, 10));
        t.response_done(at(t0, 11));
        assert_eq!(t.deadline(), Some(at(t0, 14)));
    }

    #[test]
    fn idle_keep_alive_closes_after_5_s() {
        let t0 = Instant::now();
        let mut t = Timers::new(t0);
        t.request_done();
        t.wrote(t0);
        t.response_done(at(t0, 3));
        assert_eq!(t.deadline(), Some(at(t0, 8)));
    }

    #[test]
    fn response_without_progress_for_10_s_after_its_first_byte_closes() {
        let t0 = Instant::now();
        let mut t = Timers::new(t0);
        t.request_done();
        t.wrote(at(t0, 20));
        assert_eq!(t.deadline(), Some(at(t0, 30)));
        t.wrote(at(t0, 28));
        assert_eq!(t.deadline(), Some(at(t0, 38)));
    }

    /// A `/login` attempt queued behind other sources
    /// writes nothing for over 10 s; the timer must not close it before its first byte.
    #[test]
    fn queued_response_has_no_deadline_before_its_first_byte() {
        let t0 = Instant::now();
        let mut t = Timers::new(t0);
        t.request_done();
        assert_eq!(t.deadline(), None);
        t.read(at(t0, 2)); // pipelined bytes don't start a deadline either
        assert_eq!(t.deadline(), None);
    }

    /// A pipelined request reaching the service while the previous
    /// response is still unflushed must not wipe that response's progress deadline.
    #[test]
    fn pipelined_request_keeps_the_unflushed_responses_deadline() {
        let t0 = Instant::now();
        let mut t = Timers::new(t0);
        t.request_done();
        t.wrote(t0);
        t.read(at(t0, 1));
        t.request_done(); // the next request, before the first response's flush
        assert_eq!(t.deadline(), Some(at(t0, 10)));
    }

    /// The request that waited behind an unflushed response is responding once that response is
    /// done, not on the 5 s of an idle or reading connection.
    #[test]
    fn a_queued_request_is_responding_after_the_previous_response_is_done() {
        let t0 = Instant::now();
        let mut t = Timers::new(t0);
        t.request_done();
        t.wrote(t0);
        t.read(at(t0, 1));
        t.request_done(); // queued behind the unflushed response
        t.response_done(at(t0, 2));
        assert_eq!(t.deadline(), None); // none before its first byte: a queued `/login`
        t.wrote(at(t0, 30));
        assert_eq!(t.deadline(), Some(at(t0, 40))); // its writes extend it: a download
        t.response_done(at(t0, 31));
        assert_eq!(t.deadline(), Some(at(t0, 36)));
    }

    /// With two requests queued, each response done moves on to the next one.
    #[test]
    fn two_queued_requests_are_answered_in_turn() {
        let t0 = Instant::now();
        let mut t = Timers::new(t0);
        t.request_done();
        t.wrote(t0);
        t.request_done();
        t.request_done();
        t.response_done(at(t0, 1));
        assert_eq!(t.deadline(), None);
        t.wrote(at(t0, 2));
        assert_eq!(t.deadline(), Some(at(t0, 12)));
        t.response_done(at(t0, 3));
        assert_eq!(t.deadline(), None, "the third response hasn't started");
        t.wrote(at(t0, 4));
        t.read(at(t0, 4)); // a fourth request's first byte
        assert_eq!(t.deadline(), Some(at(t0, 14)));
        t.response_done(at(t0, 5));
        assert_eq!(t.deadline(), Some(at(t0, 9)));
        // One flush can end several bodies: the responses are done back to back.
        t.request_done();
        t.wrote(at(t0, 6));
        t.request_done();
        t.response_done(at(t0, 7));
        t.response_done(at(t0, 7));
        assert_eq!(t.deadline(), Some(at(t0, 12)));
    }

    #[test]
    fn upgrade_hands_the_deadline_to_auth() {
        let t0 = Instant::now();
        let mut t = Timers::new(t0);
        t.request_done();
        t.wrote(t0);
        t.upgraded();
        assert_eq!(t.deadline(), None);
    }
}
