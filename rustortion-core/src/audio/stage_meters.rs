//! Per-chain-position stage readings, written by the audio thread and taken by the GUI.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::amp::chain::DEFAULT_CHAIN_CAPACITY;
use crate::amp::stages::StageMeter;

/// Chain positions with a slot. A longer chain (a hand-edited preset) has no reading past it.
pub const STAGE_METER_SLOTS: usize = DEFAULT_CHAIN_CAPACITY;

/// One word per slot: gain bits high, `open` in bit 31, level bits low (sanitised level ≥ +0.0,
/// so its sign bit is free). Gain +∞ means "nothing since the last take".
const OPEN_BIT: u64 = 1 << 31;
const LEVEL_MASK: u64 = OPEN_BIT - 1;
const EMPTY_GAIN: u32 = 0x7F80_0000; // f32::INFINITY
const EMPTY: u64 = (EMPTY_GAIN as u64) << 32;

struct Slots {
    words: [AtomicU64; STAGE_METER_SLOTS],
    generation: AtomicU32,
}

/// Shared slots for one engine. Clones share the slots; one consumer takes from them.
#[derive(Clone)]
pub struct StageMetersHandle(Arc<Slots>);

impl Default for StageMetersHandle {
    fn default() -> Self {
        Self::new()
    }
}

/// Bits of a value that orders like an integer: +0.0 for −0.0, negatives and NaN, finite above.
fn ordered_bits(x: f32) -> u32 {
    (if x > 0.0 { x.min(f32::MAX) } else { 0.0 }).to_bits()
}

fn merge(old: u64, new: u64) -> u64 {
    let gain = (old >> 32).min(new >> 32);
    let level = (old & LEVEL_MASK).max(new & LEVEL_MASK);
    (gain << 32) | ((old | new) & OPEN_BIT) | level
}

impl StageMetersHandle {
    /// Allocates; call off the audio thread.
    pub fn new() -> Self {
        Self(Arc::new(Slots {
            words: std::array::from_fn(|_| AtomicU64::new(EMPTY)),
            generation: AtomicU32::new(0),
        }))
    }

    /// Merge `m` into slot `idx` (min gain, max level, OR open). Audio thread; lock-free.
    /// Ignores `idx >= STAGE_METER_SLOTS`, and a NaN gain (no honest reading to show).
    pub fn publish(&self, idx: usize, m: StageMeter) {
        let Some(word) = self.0.words.get(idx) else {
            return;
        };
        if m.gain.is_nan() {
            return;
        }
        let new = (u64::from(ordered_bits(m.gain)) << 32)
            | if m.open { OPEN_BIT } else { 0 }
            | u64::from(ordered_bits(m.level));
        // Release: a reader that sees this publish also sees the clear before it.
        let _ = word.fetch_update(Ordering::Release, Ordering::Relaxed, |old| {
            Some(merge(old, new))
        });
    }

    /// Empty every slot, then bump the generation. Call after a structural chain edit.
    pub fn clear(&self) {
        for word in &self.0.words {
            word.store(EMPTY, Ordering::Relaxed);
        }
        self.0.generation.fetch_add(1, Ordering::Release);
    }

    /// Take every slot into `out` (entries past the slot count read `None`) and return the
    /// generation they belong to. Returns `None`, with `out` all `None`, if a clear landed
    /// during the poll. Destructive: there must be one poller per handle.
    pub fn take_into(&self, out: &mut [Option<StageMeter>]) -> Option<u32> {
        let before = self.generation();
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = self.take(i);
        }
        if self.generation() == before {
            Some(before)
        } else {
            out.fill(None);
            None
        }
    }

    pub(crate) fn take(&self, idx: usize) -> Option<StageMeter> {
        let word = self.0.words.get(idx)?.swap(EMPTY, Ordering::Acquire);
        let gain = (word >> 32) as u32;
        (gain != EMPTY_GAIN).then(|| StageMeter {
            gain: f32::from_bits(gain),
            level: f32::from_bits((word & LEVEL_MASK) as u32),
            open: word & OPEN_BIT != 0,
        })
    }

    pub(crate) fn generation(&self) -> u32 {
        self.0.generation.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::AtomicBool;

    const fn meter(gain: f32, level: f32, open: bool) -> StageMeter {
        StageMeter { gain, level, open }
    }

    /// Note test 1.
    #[test]
    fn fresh_slots_are_empty_and_out_of_range_is_ignored() {
        let h = StageMetersHandle::new();
        for i in 0..64 {
            assert_eq!(h.take(i), None, "slot {i}");
        }
        assert_eq!(h.take(64), None);
        h.publish(64, meter(0.5, 0.1, true));
        assert_eq!(h.take(64), None);
    }

    /// Note test 2.
    #[test]
    fn publishes_merge_until_taken() {
        let h = StageMetersHandle::new();
        h.publish(3, meter(0.5, 0.1, false));
        h.publish(3, meter(0.25, 0.05, true));
        assert_eq!(h.take(3), Some(meter(0.25, 0.1, true)));
        assert_eq!(h.take(3), None);
        assert_eq!(h.take(2), None, "other slots untouched");
    }

    /// Note test 3: −0.0 must not lose the integer min (its bits are 0x8000_0000).
    #[test]
    fn negative_zero_and_nan_are_sanitised() {
        let h = StageMetersHandle::new();
        h.publish(0, meter(-0.0, f32::NAN, false));
        h.publish(0, meter(0.5, 0.2, false));
        let m = h.take(0).unwrap();
        assert_eq!(m.gain.to_bits(), 0);
        assert_eq!(m.level, 0.2);

        h.publish(1, meter(0.5, -0.0, true));
        let m = h.take(1).unwrap();
        assert_eq!(m.level.to_bits(), 0, "−0.0 level would set the open bit");
        assert!(m.open);
    }

    /// m1: an infinite gain clamps to f32::MAX, so it can never be the empty sentinel.
    #[test]
    fn infinite_gain_still_reads() {
        let h = StageMetersHandle::new();
        h.publish(0, meter(f32::INFINITY, f32::INFINITY, false));
        let m = h.take(0).unwrap();
        assert_eq!(m.gain, f32::MAX);
        assert_eq!(m.level, f32::MAX);
    }

    /// m5: a NaN gain is not shown as "closed at mute"; the publish is dropped.
    #[test]
    fn nan_gain_publishes_nothing() {
        let h = StageMetersHandle::new();
        h.publish(0, meter(f32::NAN, 0.3, true));
        assert_eq!(h.take(0), None);
    }

    /// Note test 4.
    #[test]
    fn clear_empties_every_slot_and_bumps_the_generation() {
        let h = StageMetersHandle::new();
        for i in 0..64 {
            h.publish(i, meter(0.5, 0.5, true));
        }
        assert_eq!(h.generation(), 0);
        h.clear();
        assert_eq!(h.generation(), 1);
        for i in 0..64 {
            assert_eq!(h.take(i), None, "slot {i}");
        }
    }

    #[test]
    fn take_into_returns_the_generation_and_pads_with_none() {
        let h = StageMetersHandle::new();
        h.publish(0, meter(0.5, 0.1, true));
        h.publish(63, meter(0.25, 0.2, false));
        let mut out = vec![Some(meter(1.0, 1.0, true)); 70];
        assert_eq!(h.take_into(&mut out), Some(0));
        assert_eq!(out[0], Some(meter(0.5, 0.1, true)));
        assert_eq!(out[63], Some(meter(0.25, 0.2, false)));
        assert!(out[1..63].iter().chain(&out[64..]).all(Option::is_none));
        h.clear();
        assert_eq!(h.take_into(&mut out), Some(1));
    }

    /// C1: every take is the merge of a contiguous run of publishes, never gain from one run
    /// and level/open from another. Publish k: gain falls and level rises with k, open iff
    /// k % 7 == 0, so a take must decode to one k with the level of that same k.
    #[test]
    fn concurrent_takes_never_tear() {
        const N: u32 = 200_000;
        let gain = |k: u32| (N - k) as f32 / N as f32;
        let level = |k: u32| k as f32 / N as f32;
        let h = StageMetersHandle::new();
        let done = Arc::new(AtomicBool::new(false));
        let start = Arc::new(Barrier::new(2));
        let writer = {
            let (h, done, start) = (h.clone(), Arc::clone(&done), Arc::clone(&start));
            std::thread::spawn(move || {
                start.wait();
                for k in 0..N {
                    h.publish(5, meter(gain(k), level(k), k % 7 == 0));
                }
                done.store(true, Ordering::Release);
            })
        };

        start.wait();
        let (mut last_k, mut takes) = (None::<u32>, 0u32);
        let (mut min_gain, mut max_level, mut any_open) = (f32::INFINITY, 0.0f32, false);
        let mut check = |m: StageMeter| {
            let k = ((1.0 - m.gain) * N as f32).round() as u32;
            assert_eq!(m.gain, gain(k), "gain is not one publish's value");
            assert_eq!(
                m.level,
                level(k),
                "torn: level from another publish than gain"
            );
            let first = last_k.map_or(0, |l| l + 1);
            assert!(k >= first, "takes went backwards: {k} after {last_k:?}");
            let expect_open = (first..=k).any(|j| j % 7 == 0);
            assert_eq!(m.open, expect_open, "open for publishes {first}..={k}");
            last_k = Some(k);
            min_gain = min_gain.min(m.gain);
            max_level = max_level.max(m.level);
            any_open |= m.open;
        };
        // Bounded: the writer ends after N publishes; the cap only guards a stuck writer.
        for _ in 0..50_000_000u32 {
            if done.load(Ordering::Acquire) {
                break;
            }
            if let Some(m) = h.take(5) {
                takes += 1;
                check(m);
            }
        }
        writer.join().unwrap();
        if let Some(m) = h.take(5) {
            takes += 1;
            check(m);
        }
        assert_eq!(last_k, Some(N - 1), "the last publish was lost");
        assert_eq!(min_gain, gain(N - 1));
        assert_eq!(max_level, level(N - 1));
        assert!(any_open);
        assert!(takes >= 1);
    }

    /// C2: a poll that returns `Some(g)` holds only readings published after clear number `g`.
    /// The writer clears, then publishes level = its generation, like the engine after an edit.
    #[test]
    fn take_into_never_mixes_generations() {
        const EPOCHS: u32 = 20_000;
        let h = StageMetersHandle::new();
        let done = Arc::new(AtomicBool::new(false));
        let start = Arc::new(Barrier::new(2));
        let writer = {
            let (h, done, start) = (h.clone(), Arc::clone(&done), Arc::clone(&start));
            std::thread::spawn(move || {
                start.wait();
                for e in 1..=EPOCHS {
                    h.clear();
                    for _ in 0..4 {
                        for i in 0..8 {
                            h.publish(i, meter(0.5, e as f32, false));
                        }
                    }
                }
                done.store(true, Ordering::Release);
            })
        };

        let mut out = [None; 8];
        let (mut kept, mut dropped) = (0u32, 0u32);
        start.wait();
        for _ in 0..50_000_000u32 {
            if done.load(Ordering::Acquire) {
                break;
            }
            match h.take_into(&mut out) {
                Some(g) => {
                    kept += 1;
                    for m in out.iter().flatten() {
                        assert_eq!(m.level, g as f32, "reading from another generation");
                    }
                }
                None => {
                    dropped += 1;
                    assert!(out.iter().all(Option::is_none));
                }
            }
        }
        writer.join().unwrap();
        assert_eq!(h.take_into(&mut out), Some(EPOCHS));
        assert!(kept + dropped >= 1);
    }
}
