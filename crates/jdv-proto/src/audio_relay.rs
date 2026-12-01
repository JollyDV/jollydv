//! The audio relay's per-session state. No I/O and no
//! clock: jdvd passes each event here, with the time in microseconds for the agent's packets, writes
//! `audio_on` to the agent only when [`AudioRelay::client_request`] returns a value, and forwards an
//! agent `audio` body only on [`Outcome::Forward`]. An agent `audio_state` goes through
//! [`AudioRelay::agent_state`], and `stats.audio` is [`AudioRelay::stat`]. A packet before its
//! epoch's `started` goes through [`AudioRelay::agent_audio_early`].

use crate::audio::Audio;
use crate::control::AudioStat;
use crate::local::AudioState;

/// The agent's `audio` messages a second; past it, dropped and counted.
pub const AUDIO_PER_SECOND: u32 = 100;

/// The agent's `audio_state` messages a second; past it, dropped without being counted.
pub const STATE_PER_SECOND: u32 = 10;

/// What jdvd does with one agent `audio_state` body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateOutcome {
    /// Fatal: the field that failed; jdvd ends the agent's session.
    Fatal(&'static str),
    /// Dropped by the rate, uncounted.
    Drop,
    /// Accepted: now the latest report.
    Keep(AudioState),
}

const SECOND_US: u64 = 1_000_000;

/// At most one `jdv::audio` drop line a minute per session.
pub const LINE_EVERY_US: u64 = 60_000_000;

/// What jdvd does with one agent `audio` body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Fatal: the field that failed; jdvd ends the agent's session.
    Fatal(&'static str),
    /// Dropped silently.
    Drop,
    /// The body re-encoded: the 18 header bytes rebuilt with the reserved flag bits 0, the payload
    /// as it came.
    Forward(Vec<u8>),
}

/// A fixed one-second window: its start and the packets counted in it.
#[derive(Debug, Default)]
struct Rate(Option<(u64, u32)>);

impl Rate {
    /// Counts one packet at `now_us`; true when it is past `cap` in its second.
    fn over(&mut self, now_us: u64, cap: u32) -> bool {
        if self
            .0
            .is_some_and(|(t, _)| now_us.saturating_sub(t) >= SECOND_US)
        {
            self.0 = None;
        }
        let (_, n) = self.0.get_or_insert((now_us, 0));
        *n = n.saturating_add(1);
        *n > cap
    }
}

/// One session's audio relay: the host's switch, what the agent can, the epoch, the attached
/// client's wish and the agent's packets.
#[derive(Debug)]
pub struct AudioRelay {
    /// The host's switch.
    enabled: bool,
    /// `ready.audio` lists `opus`.
    can: bool,
    /// Between an `on_start` and the next `on_pause`.
    epoch: bool,
    /// The attached client's wish.
    wish: bool,
    /// The last `audio_seq` seen, kept for the session.
    last_seq: Option<u64>,
    rate: Rate,
    /// The agent's `audio_state` rate.
    state_rate: Rate,
    /// The latest `audio_state` accepted since the last `on_start`.
    state: Option<AudioState>,
    /// `audio` packets dropped by the rate, for `stats.audio_drops`.
    dropped: u64,
    /// `audio` packets dropped by the rate since the last drop line.
    unlogged: u64,
    /// When [`AudioRelay::drop_line`] last returned a count.
    last_line: Option<u64>,
}

impl AudioRelay {
    /// A relay for the session; `enabled` is the host's switch.
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            can: false,
            epoch: false,
            wish: false,
            last_seq: None,
            rate: Rate::default(),
            state_rate: Rate::default(),
            state: None,
            dropped: 0,
            unlogged: 0,
            last_line: None,
        }
    }

    /// From `ready`: whether its `audio` lists `opus`.
    pub fn set_agent(&mut self, can: bool) {
        self.can = can;
    }

    /// A `start`: the epoch opens, the agent's audio is off and its last report is forgotten.
    pub fn on_start(&mut self) {
        self.epoch = true;
        self.wish = false;
        self.state = None;
    }

    /// A `pause`: the epoch closes and the agent's audio is off.
    pub fn on_pause(&mut self) {
        self.epoch = false;
        self.wish = false;
    }

    /// A client's `audio_request`: the value for `audio_on`, only when the wish changed and the
    /// agent can. Ignored when the switch is off or outside an open epoch.
    pub fn client_request(&mut self, on: bool) -> Option<bool> {
        if !self.enabled || !self.epoch || self.wish == on {
            return None;
        }
        self.wish = on;
        self.can.then_some(on)
    }

    /// One agent `audio` body at `now_us`.
    pub fn agent_audio(&mut self, body: &[u8], now_us: u64) -> Outcome {
        let a = match self.checked(body) {
            Ok(a) => a,
            Err(fatal) => return fatal,
        };
        // `can` too: an agent that can't was never sent `audio_on` 1, so its audio is off.
        if !self.enabled || !self.epoch || !self.wish || !self.can {
            return Outcome::Drop;
        }
        if self.rate.over(now_us, AUDIO_PER_SECOND) {
            self.dropped = self.dropped.saturating_add(1);
            self.unlogged = self.unlogged.saturating_add(1);
            return Outcome::Drop;
        }
        Outcome::Forward(a.encode())
    }

    /// One agent `audio` body before its epoch's `started`: the body checks alone (`checked`), else
    /// dropped, uncounted and without a place in the rate's second.
    pub fn agent_audio_early(&mut self, body: &[u8]) -> Outcome {
        match self.checked(body) {
            Ok(_) => Outcome::Drop,
            Err(fatal) => fatal,
        }
    }

    /// The body checks: the body decodes and its `audio_seq` increases; kept as the last seen.
    fn checked<'a>(&mut self, body: &'a [u8]) -> Result<Audio<'a>, Outcome> {
        let a = Audio::decode(body).map_err(|_| Outcome::Fatal("audio"))?;
        if self.last_seq.is_some_and(|s| a.audio_seq <= s) {
            return Err(Outcome::Fatal("audio_seq"));
        }
        self.last_seq = Some(a.audio_seq);
        Ok(a)
    }

    /// One agent `audio_state` body at `now_us`: fatal if it doesn't decode, dropped past
    /// [`STATE_PER_SECOND`] in its second, else kept as the latest.
    pub fn agent_state(&mut self, body: &[u8], now_us: u64) -> StateOutcome {
        let Ok(s) = AudioState::decode(body) else {
            return StateOutcome::Fatal("audio_state");
        };
        if self.state_rate.over(now_us, STATE_PER_SECOND) {
            return StateOutcome::Drop;
        }
        self.state = Some(s);
        StateOutcome::Keep(s)
    }

    /// `stats.audio`: `Off` with no wish; `None` when the agent can't or last reported no
    /// source; `Shed` when it last reported shed; else `On`.
    pub fn stat(&self) -> AudioStat {
        if !self.wish {
            AudioStat::Off
        } else if !self.can || self.state == Some(AudioState::NoSource) {
            AudioStat::None
        } else if self.state == Some(AudioState::Shed) {
            AudioStat::Shed
        } else {
            AudioStat::On
        }
    }

    /// The `audio` packets dropped by the rate since the last call (part of `stats.audio_drops`).
    pub fn take_dropped(&mut self) -> u64 {
        std::mem::take(&mut self.dropped)
    }

    /// The drop line at `now_us`: the `audio` packets the rate dropped since the last line,
    /// cleared, when there are any and no line was due in the last [`LINE_EVERY_US`].
    pub fn drop_line(&mut self, now_us: u64) -> Option<u64> {
        if self.unlogged == 0
            || self
                .last_line
                .is_some_and(|t| now_us.saturating_sub(t) < LINE_EVERY_US)
        {
            return None;
        }
        self.last_line = Some(now_us);
        Some(std::mem::take(&mut self.unlogged))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AUDIO_HEADER, CODEC_OPUS};
    use proptest::prelude::*;

    fn body(seq: u64, flags: u8) -> Vec<u8> {
        let mut b = Vec::with_capacity(AUDIO_HEADER + 3);
        b.extend_from_slice(&seq.to_le_bytes());
        b.extend_from_slice(&1_000u64.to_le_bytes());
        b.push(CODEC_OPUS);
        b.push(flags);
        b.extend_from_slice(&[1, 2, 3]);
        b
    }

    /// Enabled, an agent that can, an open epoch and the wish on.
    fn on() -> AudioRelay {
        let mut r = AudioRelay::new(true);
        r.set_agent(true);
        r.on_start();
        assert_eq!(r.client_request(true), Some(true));
        r
    }

    #[test]
    fn off_at_every_start() {
        let mut r = on();
        r.on_start();
        assert_eq!(r.agent_audio(&body(1, 0), 0), Outcome::Drop);
        assert_eq!(r.client_request(true), Some(true));
        r.on_pause();
        r.on_start();
        assert_eq!(r.agent_audio(&body(2, 0), 0), Outcome::Drop);
        assert_eq!(r.client_request(false), None);
        assert_eq!(r.client_request(true), Some(true));
    }

    #[test]
    fn a_request_forwards_once() {
        let mut r = AudioRelay::new(true);
        r.set_agent(true);
        r.on_start();
        assert_eq!(r.client_request(true), Some(true));
        assert_eq!(r.client_request(true), None);
        assert_eq!(r.client_request(false), Some(false));
        assert_eq!(r.client_request(false), None);
    }

    #[test]
    fn a_request_outside_an_epoch_is_ignored() {
        let mut r = AudioRelay::new(true);
        r.set_agent(true);
        assert_eq!(r.client_request(true), None);
        r.on_start();
        r.on_pause();
        assert_eq!(r.client_request(true), None);
        assert_eq!(r.agent_audio(&body(1, 0), 0), Outcome::Drop);
    }

    #[test]
    fn an_agent_that_cannot_gets_no_audio_on() {
        let mut r = AudioRelay::new(true);
        r.set_agent(false);
        r.on_start();
        assert_eq!(r.client_request(true), None);
        assert_eq!(r.client_request(false), None);
        assert_eq!(r.client_request(true), None);
        assert_eq!(r.agent_audio(&body(1, 0), 0), Outcome::Drop);
    }

    #[test]
    fn packets_forward_only_while_on() {
        let mut r = AudioRelay::new(true);
        r.set_agent(true);
        assert_eq!(r.agent_audio(&body(1, 0), 0), Outcome::Drop);
        r.on_start();
        assert_eq!(r.agent_audio(&body(2, 0), 0), Outcome::Drop);
        r.client_request(true);
        assert_eq!(r.agent_audio(&body(3, 1), 0), Outcome::Forward(body(3, 1)));
        r.client_request(false);
        assert_eq!(r.agent_audio(&body(4, 0), 0), Outcome::Drop);
        r.client_request(true);
        assert_eq!(r.agent_audio(&body(5, 0), 0), Outcome::Forward(body(5, 0)));
        r.on_pause();
        assert_eq!(r.agent_audio(&body(6, 0), 0), Outcome::Drop);
        assert_eq!(r.take_dropped(), 0);
    }

    #[test]
    fn forward_clears_the_reserved_flag_bits() {
        let mut r = on();
        assert_eq!(
            r.agent_audio(&body(1, 0xFF), 0),
            Outcome::Forward(body(1, 1))
        );
    }

    #[test]
    fn a_refused_body_is_fatal() {
        let mut r = AudioRelay::new(false);
        assert_eq!(r.agent_audio(&[], 0), Outcome::Fatal("audio"));
        let mut b = body(1, 0);
        b[16] = 2;
        assert_eq!(r.agent_audio(&b, 0), Outcome::Fatal("audio"));
        assert_eq!(
            r.agent_audio(&body(1, 0)[..AUDIO_HEADER], 0),
            Outcome::Fatal("audio")
        );
    }

    #[test]
    fn an_equal_or_lower_seq_is_fatal_even_while_off() {
        let mut r = AudioRelay::new(true);
        r.set_agent(true);
        assert_eq!(r.agent_audio(&body(5, 0), 0), Outcome::Drop);
        assert_eq!(r.agent_audio(&body(5, 0), 0), Outcome::Fatal("audio_seq"));
        assert_eq!(r.agent_audio(&body(4, 0), 0), Outcome::Fatal("audio_seq"));
        // Kept across epochs.
        r.on_start();
        r.client_request(true);
        assert_eq!(r.agent_audio(&body(3, 0), 0), Outcome::Fatal("audio_seq"));
        assert_eq!(r.agent_audio(&body(9, 0), 0), Outcome::Forward(body(9, 0)));
        r.on_pause();
        assert_eq!(r.agent_audio(&body(9, 0), 0), Outcome::Fatal("audio_seq"));
        let mut d = AudioRelay::new(false);
        assert_eq!(d.agent_audio(&body(0, 0), 0), Outcome::Drop);
        assert_eq!(d.agent_audio(&body(0, 0), 0), Outcome::Fatal("audio_seq"));
    }

    #[test]
    fn the_101st_packet_in_a_second_drops() {
        let mut r = on();
        let t0 = 5_000_000;
        for i in 0..AUDIO_PER_SECOND as u64 {
            assert!(matches!(
                r.agent_audio(&body(i + 1, 0), t0 + i * 9_000),
                Outcome::Forward(_)
            ));
        }
        assert_eq!(r.agent_audio(&body(101, 0), t0 + 999_999), Outcome::Drop);
        assert_eq!(r.agent_audio(&body(102, 0), t0 + 999_999), Outcome::Drop);
        assert_eq!(r.take_dropped(), 2);
        assert_eq!(r.take_dropped(), 0);
        assert_eq!(
            r.agent_audio(&body(103, 0), t0 + SECOND_US),
            Outcome::Forward(body(103, 0))
        );
    }

    #[test]
    fn disabled_never_forwards_and_never_returns_a_request() {
        let mut r = AudioRelay::new(false);
        r.set_agent(true);
        r.on_start();
        assert_eq!(r.client_request(true), None);
        assert_eq!(r.client_request(false), None);
        assert_eq!(r.client_request(true), None);
        for i in 1..=200 {
            assert_eq!(r.agent_audio(&body(i, 0), 0), Outcome::Drop);
        }
        assert_eq!(r.take_dropped(), 0);
    }

    #[test]
    fn stat_for_each_state() {
        let mut r = AudioRelay::new(true);
        r.set_agent(true);
        r.on_start();
        assert_eq!(r.stat(), AudioStat::Off);
        assert_eq!(
            r.agent_state(&[1], 0),
            StateOutcome::Keep(AudioState::Capturing)
        );
        assert_eq!(r.stat(), AudioStat::Off);
        r.client_request(true);
        assert_eq!(r.stat(), AudioStat::On);
        assert_eq!(
            r.agent_state(&[0], 1),
            StateOutcome::Keep(AudioState::NoSource)
        );
        assert_eq!(r.stat(), AudioStat::None);
        assert_eq!(r.agent_state(&[2], 2), StateOutcome::Keep(AudioState::Shed));
        assert_eq!(r.stat(), AudioStat::Shed);
        assert_eq!(
            r.agent_state(&[1], 3),
            StateOutcome::Keep(AudioState::Capturing)
        );
        assert_eq!(r.stat(), AudioStat::On);
        r.client_request(false);
        assert_eq!(r.stat(), AudioStat::Off);
        r.client_request(true);
        r.on_pause();
        assert_eq!(r.stat(), AudioStat::Off);
    }

    #[test]
    fn an_agent_that_cannot_is_none_without_a_report() {
        let mut r = AudioRelay::new(true);
        r.set_agent(false);
        r.on_start();
        assert_eq!(r.stat(), AudioStat::Off);
        assert_eq!(r.client_request(true), None);
        assert_eq!(r.stat(), AudioStat::None);
        r.agent_state(&[1], 0);
        assert_eq!(r.stat(), AudioStat::None);
    }

    #[test]
    fn the_11th_state_in_a_second_drops() {
        let mut r = on();
        let t0 = 7_000_000;
        for i in 0..STATE_PER_SECOND as u64 - 1 {
            assert_eq!(
                r.agent_state(&[1], t0 + i),
                StateOutcome::Keep(AudioState::Capturing)
            );
        }
        assert_eq!(
            r.agent_state(&[2], t0 + 500_000),
            StateOutcome::Keep(AudioState::Shed)
        );
        assert_eq!(r.agent_state(&[0], t0 + 999_999), StateOutcome::Drop);
        assert_eq!(r.stat(), AudioStat::Shed);
        // Not counted: `audio_drops` counts `audio` packets alone.
        for i in 1..=AUDIO_PER_SECOND as u64 + 1 {
            r.agent_audio(&body(i, 0), t0);
        }
        assert_eq!(r.take_dropped(), 1);
        assert_eq!(
            r.agent_state(&[0], t0 + SECOND_US),
            StateOutcome::Keep(AudioState::NoSource)
        );
        assert_eq!(r.stat(), AudioStat::None);
    }

    /// Drops `n` `audio` packets at `now_us` past the rate, from `seq` on; returns the next seq.
    fn drop_n(r: &mut AudioRelay, seq: u64, n: u64, now_us: u64) -> u64 {
        for i in 0..AUDIO_PER_SECOND as u64 + n {
            let out = r.agent_audio(&body(seq + i, 0), now_us);
            assert_eq!(matches!(out, Outcome::Drop), i >= AUDIO_PER_SECOND as u64);
        }
        seq + AUDIO_PER_SECOND as u64 + n
    }

    #[test]
    fn drop_line_at_most_once_a_minute() {
        let mut r = on();
        assert_eq!(r.drop_line(0), None);
        let t0 = 1_000_000;
        let seq = drop_n(&mut r, 1, 3, t0);
        assert_eq!(r.drop_line(t0), Some(3));
        assert_eq!(r.drop_line(t0), None);
        // Drops in each of the next 59 seconds: no line until 60 s have passed.
        let mut seq = seq;
        for s in 1..60 {
            seq = drop_n(&mut r, seq, 2, t0 + s * SECOND_US);
            assert_eq!(r.drop_line(t0 + s * SECOND_US), None);
        }
        assert_eq!(r.drop_line(t0 + LINE_EVERY_US - 1), None);
        assert_eq!(r.drop_line(t0 + LINE_EVERY_US), Some(59 * 2));
        assert_eq!(r.drop_line(t0 + 2 * LINE_EVERY_US), None);
        // `audio_drops` keeps its own count.
        assert_eq!(r.take_dropped(), 3 + 59 * 2);
    }

    #[test]
    fn state_drops_are_not_in_the_drop_line() {
        let mut r = on();
        for i in 0..3 * STATE_PER_SECOND as u64 {
            r.agent_state(&[1], i);
        }
        assert_eq!(r.drop_line(0), None);
        assert_eq!(r.drop_line(LINE_EVERY_US), None);
        assert_eq!(r.take_dropped(), 0);
    }

    #[test]
    fn early_packets_take_no_place_in_the_rate() {
        let mut r = on();
        let t0 = 3_000_000;
        for i in 0..200 {
            assert_eq!(r.agent_audio_early(&body(i + 1, 0)), Outcome::Drop);
        }
        for i in 0..AUDIO_PER_SECOND as u64 {
            assert_eq!(
                r.agent_audio(&body(201 + i, 0), t0 + i),
                Outcome::Forward(body(201 + i, 0))
            );
        }
        assert_eq!(r.take_dropped(), 0);
        assert_eq!(r.drop_line(t0), None);
    }

    #[test]
    fn an_early_packet_gets_a4s_checks() {
        let mut r = on();
        assert_eq!(r.agent_audio_early(&body(5, 0)), Outcome::Drop);
        assert_eq!(
            r.agent_audio_early(&body(5, 0)),
            Outcome::Fatal("audio_seq")
        );
        assert_eq!(
            r.agent_audio_early(&body(4, 0)),
            Outcome::Fatal("audio_seq")
        );
        assert_eq!(r.agent_audio_early(&[]), Outcome::Fatal("audio"));
        // `last_seq` is kept: the early 5 stays seen.
        assert_eq!(r.agent_audio(&body(5, 0), 0), Outcome::Fatal("audio_seq"));
        assert_eq!(r.agent_audio(&body(6, 0), 0), Outcome::Forward(body(6, 0)));
        assert_eq!(
            r.agent_audio_early(&body(6, 0)),
            Outcome::Fatal("audio_seq")
        );
    }

    #[test]
    fn a_bad_state_is_fatal() {
        let mut r = on();
        assert_eq!(r.agent_state(&[3], 0), StateOutcome::Fatal("audio_state"));
        assert_eq!(r.agent_state(&[], 0), StateOutcome::Fatal("audio_state"));
        assert_eq!(
            r.agent_state(&[1, 0], 0),
            StateOutcome::Fatal("audio_state")
        );
        assert_eq!(r.stat(), AudioStat::On);
        // Fatal even past the rate.
        for _ in 0..20 {
            r.agent_state(&[1], 0);
        }
        assert_eq!(r.agent_state(&[3], 0), StateOutcome::Fatal("audio_state"));
    }

    #[test]
    fn a_start_forgets_the_report() {
        let mut r = on();
        r.agent_state(&[2], 0);
        assert_eq!(r.stat(), AudioStat::Shed);
        r.on_start();
        r.client_request(true);
        assert_eq!(r.stat(), AudioStat::On);
        r.agent_state(&[0], 1);
        assert_eq!(r.stat(), AudioStat::None);
        r.on_pause();
        r.on_start();
        r.client_request(true);
        assert_eq!(r.stat(), AudioStat::On);
    }

    #[derive(Debug, Clone)]
    enum Event {
        Agent(bool),
        Start,
        Pause,
        Request(bool),
        Audio { body: Vec<u8>, dt: u64 },
        State { body: Vec<u8>, dt: u64 },
    }

    fn audio_body() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..1400),
            (
                0u64..64,
                any::<u8>(),
                0usize..1300,
                prop_oneof![Just(1u8), any::<u8>()]
            )
                .prop_map(|(seq, flags, n, codec)| {
                    let mut b = body(seq, flags);
                    b[16] = codec;
                    b.truncate(AUDIO_HEADER);
                    b.resize(AUDIO_HEADER + n, 7);
                    b
                }),
        ]
    }

    fn event() -> impl Strategy<Value = Event> {
        prop_oneof![
            any::<bool>().prop_map(Event::Agent),
            Just(Event::Start),
            Just(Event::Pause),
            any::<bool>().prop_map(Event::Request),
            (audio_body(), 0u64..30_000).prop_map(|(body, dt)| Event::Audio { body, dt }),
            (
                prop_oneof![
                    (0u8..4).prop_map(|s| vec![s]),
                    proptest::collection::vec(any::<u8>(), 0..3)
                ],
                0u64..200_000
            )
                .prop_map(|(body, dt)| Event::State { body, dt }),
        ]
    }

    proptest! {
        #[test]
        fn never_panics_and_never_forwards_while_off(
            enabled in any::<bool>(),
            events in proptest::collection::vec(event(), 0..300),
        ) {
            let mut r = AudioRelay::new(enabled);
            let (mut can, mut epoch, mut wish, mut now) = (false, false, false, 0u64);
            for e in events {
                match e {
                    Event::Agent(c) => { r.set_agent(c); can = c; }
                    Event::Start => { r.on_start(); epoch = true; wish = false; }
                    Event::Pause => { r.on_pause(); epoch = false; wish = false; }
                    Event::Request(on) => {
                        let out = r.client_request(on);
                        if out.is_some() {
                            prop_assert!(enabled && epoch && can && wish != on);
                            prop_assert_eq!(out, Some(on));
                        }
                        if enabled && epoch { wish = on; }
                    }
                    Event::Audio { body, dt } => {
                        now += dt;
                        if let Outcome::Forward(f) = r.agent_audio(&body, now) {
                            prop_assert!(enabled && epoch && wish && can);
                            let a = Audio::decode(&f).unwrap();
                            prop_assert_eq!(f[AUDIO_HEADER - 1] & !1, 0);
                            prop_assert_eq!(a.payload, &body[AUDIO_HEADER..]);
                        }
                    }
                    Event::State { body, dt } => {
                        now += dt;
                        let out = r.agent_state(&body, now);
                        prop_assert_eq!(
                            matches!(out, StateOutcome::Fatal(_)),
                            AudioState::decode(&body).is_err()
                        );
                    }
                }
                let s = r.stat();
                prop_assert_eq!(s == AudioStat::Off, !wish);
                if wish && !can { prop_assert_eq!(s, AudioStat::None); }
            }
            let _ = r.take_dropped();
        }
    }
}
