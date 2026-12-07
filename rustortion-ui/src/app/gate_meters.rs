//! The GUI's side of the stage meters (NG-4, DESIGN §R): one destructive take per poll, kept per
//! chain position, with the NG-2 review's C3 rules on when a poll can be trusted.

use iced::time::{Duration, Instant};
use rustortion_core::amp::chain::DEFAULT_CHAIN_CAPACITY;
use rustortion_core::amp::stages::StageMeter;

use crate::backend::ParamBackend;

/// Chain positions with a reading; the engine keeps none past its 64 slots.
pub const SLOTS: usize = DEFAULT_CHAIN_CAPACITY;
/// The poll's own tick, not the peak meter's (R-3).
pub const POLL_INTERVAL: Duration = Duration::from_millis(33);
/// No reading for this long is "no data" (R-5, C3c): a host block of 8192 frames is 186 ms.
pub const NO_DATA_AFTER: Duration = Duration::from_millis(250);
/// How long polls wait for a structural edit to move the generation (C3a).
pub const EDIT_TIMEOUT: Duration = Duration::from_millis(250);

/// The last reading at a chain position and when it came.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GateView {
    pub meter: StageMeter,
    pub seen: Instant,
}

/// The generation as known before a structural edit was sent, and when (C3b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditMark {
    generation: Option<u32>,
    at: Instant,
}

/// Readings per chain position. Fixed arrays, so a poll never allocates.
#[derive(Debug, Clone)]
pub struct GateMeters {
    buf: [Option<StageMeter>; SLOTS],
    views: [Option<GateView>; SLOTS],
    /// Learnt only from `take_stage_meters`' return.
    generation: Option<u32>,
    pending: Option<EditMark>,
    /// False until the first poll since the subscription (re)started (C3d).
    primed: bool,
}

impl Default for GateMeters {
    fn default() -> Self {
        Self {
            buf: [None; SLOTS],
            views: [None; SLOTS],
            generation: None,
            pending: None,
            primed: false,
        }
    }
}

impl GateMeters {
    /// One poll: a single take into the reused buffer, then the readings it can trust.
    pub fn poll<B: ParamBackend + ?Sized>(&mut self, backend: &B, now: Instant) {
        let generation = backend.take_stage_meters(&mut self.buf);
        self.absorb(generation, now);
    }

    fn absorb(&mut self, generation: Option<u32>, now: Instant) {
        // An untrusted take counts as empty: each dot keeps its state until 250 ms pass (C1).
        let trusted = self.trusts(generation, now);
        for (view, reading) in self.views.iter_mut().zip(&self.buf) {
            match reading.filter(|_| trusted) {
                Some(meter) => {
                    *view = Some(GateView { meter, seen: now });
                }
                // C3c: an empty poll keeps the last reading until it is 250 ms old.
                None => {
                    if view.is_some_and(|v| now.saturating_duration_since(v.seen) >= NO_DATA_AFTER)
                    {
                        *view = None;
                    }
                }
            }
        }
    }

    /// Whether a take that returned `generation` at `now` can be shown (C3a, C3d).
    fn trusts(&mut self, generation: Option<u32>, now: Instant) -> bool {
        // A clear landed during the take.
        let Some(generation) = generation else {
            return false;
        };
        let first = !std::mem::replace(&mut self.primed, true);
        let moved = self.generation.replace(generation) != Some(generation);
        if moved {
            self.pending = None;
        }
        if first || moved {
            return false;
        }
        if let Some(mark) = self.pending {
            let waiting = mark.generation == Some(generation)
                && now.saturating_duration_since(mark.at) < EDIT_TIMEOUT;
            if waiting {
                return false;
            }
            self.pending = None;
        }
        true
    }

    /// The last reading at `idx`, or `None` for no data.
    pub fn reading(&self, idx: usize) -> Option<StageMeter> {
        self.views.get(idx).copied().flatten().map(|v| v.meter)
    }

    /// Capture the generation before sending a structural edit (C3b).
    pub fn mark(&self) -> EditMark {
        self.mark_at(Instant::now())
    }

    pub const fn mark_at(&self, at: Instant) -> EditMark {
        EditMark {
            generation: self.generation,
            at,
        }
    }

    /// A structural edit went out after `mark`: wait for the generation to move (C3a) and
    /// show no data meanwhile, since positions may have shifted (R-4).
    pub const fn edit_sent(&mut self, mark: EditMark) {
        self.pending = Some(mark);
        self.clear();
    }

    /// A rebuild went out after `mark`: wait for its bump (C3a), keeping every state, since
    /// no stage moved.
    pub const fn rebuild_sent(&mut self, mark: EditMark) {
        self.pending = Some(mark);
    }

    /// Every position to no data (R-4; C3e when the GUI's stage list is replaced).
    pub const fn clear(&mut self) {
        self.views = [None; SLOTS];
    }

    /// The subscription is off; its next first poll is discarded (C3d).
    pub const fn stopped(&mut self) {
        self.primed = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: StageMeter = StageMeter {
        gain: 1.0,
        level: 0.3,
        open: true,
    };

    fn ms(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
    }

    const CLOSED: StageMeter = StageMeter {
        gain: 0.0,
        level: 0.001,
        open: false,
    };

    /// A poll whose take returned `generation`, with `OPEN` at position 0 or nothing.
    fn poll(m: &mut GateMeters, generation: Option<u32>, reading: bool, now: Instant) {
        poll_with(m, generation, reading.then_some(OPEN), now);
    }

    fn poll_with(
        m: &mut GateMeters,
        generation: Option<u32>,
        reading: Option<StageMeter>,
        now: Instant,
    ) {
        m.buf = [None; SLOTS];
        if generation.is_some() {
            m.buf[0] = reading;
        }
        m.absorb(generation, now);
    }

    /// Primed at generation 7 with `OPEN` showing at position 0, as of `t0 + 33 ms`.
    fn showing_open(t0: Instant) -> GateMeters {
        let mut m = GateMeters::default();
        poll(&mut m, Some(7), true, t0);
        poll(&mut m, Some(7), true, ms(t0, 33));
        assert_eq!(m.reading(0), Some(OPEN));
        m
    }

    /// C3d: the first take after the subscription starts is a window of unknown age.
    #[test]
    fn the_first_poll_after_a_start_or_restart_is_discarded() {
        let t0 = Instant::now();
        let mut m = GateMeters::default();
        poll(&mut m, Some(7), true, t0);
        assert_eq!(m.reading(0), None);
        poll(&mut m, Some(7), true, ms(t0, 33));
        assert_eq!(m.reading(0), Some(OPEN));

        m.stopped();
        m.clear();
        poll(&mut m, Some(7), true, ms(t0, 1000));
        assert_eq!(m.reading(0), None, "first poll after a restart");
        poll(&mut m, Some(7), true, ms(t0, 1033));
        assert_eq!(m.reading(0), Some(OPEN));
    }

    /// C3c: an empty poll keeps the last reading; only 250 ms of them is no data.
    #[test]
    fn no_reading_is_no_data_after_250_ms_not_before() {
        let t0 = Instant::now();
        let mut m = showing_open(t0);
        for n in [66, 99, 132, 165, 198, 231, 282] {
            poll(&mut m, Some(7), false, ms(t0, n));
            assert_eq!(
                m.reading(0),
                Some(OPEN),
                "{n} ms: {} since the reading",
                n - 33
            );
        }
        poll(&mut m, Some(7), false, ms(t0, 283));
        assert_eq!(m.reading(0), None, "250 ms since the reading");
    }

    /// R-4: a generation that moved since the last poll, or moved mid-poll, is discarded.
    #[test]
    fn a_moved_generation_discards_the_poll_but_keeps_the_state() {
        let t0 = Instant::now();
        let mut m = showing_open(t0);
        // A host reset or a rebuild: the take is not trusted, the dot keeps its state (D-6).
        poll_with(&mut m, Some(8), Some(CLOSED), ms(t0, 66));
        assert_eq!(m.reading(0), Some(OPEN));
        poll_with(&mut m, Some(8), Some(CLOSED), ms(t0, 99));
        assert_eq!(m.reading(0), Some(CLOSED), "the next poll is trusted");
        poll_with(&mut m, None, None, ms(t0, 132));
        assert_eq!(m.reading(0), Some(CLOSED), "a clear landed mid-poll");
    }

    /// C1: untrusted polls age the views as empty ones do; 250 ms without a trusted reading is
    /// no data.
    #[test]
    fn untrusted_polls_reach_no_data_at_250_ms_not_249() {
        let t0 = Instant::now();
        let mut m = showing_open(t0);
        for (generation, n) in (8..).zip([66, 99, 132, 165, 198, 231, 264, 282]) {
            poll(&mut m, Some(generation), true, ms(t0, n));
            assert_eq!(m.reading(0), Some(OPEN), "{n} ms");
        }
        poll(&mut m, Some(20), true, ms(t0, 283));
        assert_eq!(m.reading(0), None, "250 ms since the last trusted reading");
    }

    /// A rebuild waits for its bump like an edit (C3a) but shows no dash: positions stay.
    #[test]
    fn a_rebuild_waits_for_its_bump_without_clearing() {
        let t0 = Instant::now();
        let mut m = showing_open(t0);
        m.rebuild_sent(m.mark_at(ms(t0, 40)));
        assert_eq!(m.reading(0), Some(OPEN));
        poll_with(&mut m, Some(7), Some(CLOSED), ms(t0, 66));
        assert_eq!(m.reading(0), Some(OPEN), "not applied yet");
        poll_with(&mut m, Some(8), Some(CLOSED), ms(t0, 99));
        assert_eq!(m.reading(0), Some(OPEN), "the bump's own poll");
        poll_with(&mut m, Some(8), Some(CLOSED), ms(t0, 132));
        assert_eq!(m.reading(0), Some(CLOSED));
    }

    /// C3a: polls wait for the edit's generation bump, but not past 250 ms.
    #[test]
    fn an_edit_that_never_moves_the_generation_stops_being_waited_for() {
        let t0 = Instant::now();
        let mut m = showing_open(t0);
        m.edit_sent(m.mark_at(ms(t0, 40)));
        assert_eq!(m.reading(0), None, "positions may have shifted");
        for n in [66, 99, 132, 165, 198, 231, 264, 289] {
            poll(&mut m, Some(7), true, ms(t0, n));
            assert_eq!(m.reading(0), None, "{n} ms: still waiting");
        }
        poll(&mut m, Some(7), true, ms(t0, 290));
        assert_eq!(m.reading(0), Some(OPEN), "250 ms after the send");
    }

    /// C3a/b: the bump ends the wait; the poll that sees it is discarded, the next one counts.
    #[test]
    fn the_generation_moving_after_an_edit_ends_the_wait() {
        let t0 = Instant::now();
        let mut m = showing_open(t0);
        m.edit_sent(m.mark_at(ms(t0, 40)));
        poll(&mut m, Some(7), true, ms(t0, 66));
        assert_eq!(m.reading(0), None, "not applied yet");
        poll(&mut m, Some(8), true, ms(t0, 99));
        assert_eq!(m.reading(0), None, "the bump's own poll");
        poll(&mut m, Some(8), true, ms(t0, 132));
        assert_eq!(m.reading(0), Some(OPEN));
    }

    #[test]
    fn clear_shows_no_data_at_once() {
        let t0 = Instant::now();
        let mut m = showing_open(t0);
        m.clear();
        assert_eq!(m.reading(0), None);
    }
}
