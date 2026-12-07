use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::amp::stages::common::{EnvelopeFollower, db_to_lin, finite_or};
use crate::amp::stages::{Stage, StageMeter};
use crate::math::MulAdd;

/// Range at this value is mute: the release ramps to −90 dB, then the gain steps to exactly 0.
pub const MUTE_DB: f32 = -90.0;
/// The gate closes this far below Threshold (fixed hysteresis, no control).
pub const HYSTERESIS_DB: f32 = 6.0;
pub const THRESHOLD_DB: RangeInclusive<f32> = -80.0..=0.0;
pub const RANGE_DB: RangeInclusive<f32> = MUTE_DB..=0.0;
pub const ATTACK_MS: RangeInclusive<f32> = 0.1..=100.0;
pub const HOLD_MS: RangeInclusive<f32> = 0.0..=500.0;
pub const RELEASE_MS: RangeInclusive<f32> = 1.0..=10_000.0;

/// Noise gate with 6 dB hysteresis, a Range floor and a timed release.
///
/// Opens at Threshold, closes 6 dB below it once Hold has run out. Closed gain is Range (down to mute). Release is the exact time from the close decision to
/// that floor (a dB-linear ramp). Attack is a one-pole towards full gain.
pub struct NoiseGateStage {
    threshold: f32,       // linear open level
    threshold_close: f32, // linear close level, HYSTERESIS_DB below
    range_db: f32,
    attack_ms: f32,
    hold_ms: f32,
    release_ms: f32,
    sample_rate: f32,
    /// Detector reads the chain's input (`process_block_keyed`) instead of the gated signal.
    key_from_input: bool,

    envelope: EnvelopeFollower,
    is_open: bool,
    hold_counter: usize,
    // f64: an f32 gain lands a 2 s ramp 0.55 % late at 768 kHz; f64 lands it to the sample.
    g: f64,

    // Precomputed on parameter change.
    hold_samples: usize,
    attack_coeff: f64,
    attack_gain: f64, // 1 − attack_coeff
    release_ratio: f64,
    floor: f64,
    ramp_end: f64,

    // Meter window since the last `take_meter`; gain ∞ means no sample yet.
    meter_gain: f64,
    meter_level: f32,
    meter_open: bool,
}

const fn clamp_to(value: f32, range: &RangeInclusive<f32>) -> f32 {
    value.clamp(*range.start(), *range.end())
}

impl NoiseGateStage {
    /// Out-of-range values are clamped (hand-edited presets); non-finite ones take the default.
    pub fn new(
        threshold_db: f32,
        range_db: f32,
        attack_ms: f32,
        hold_ms: f32,
        release_ms: f32,
        sample_rate: f32,
    ) -> Self {
        let d = NoiseGateConfig::DEFAULT;
        let mut gate = Self {
            threshold: 0.0,
            threshold_close: 0.0,
            range_db: clamp_to(finite_or(range_db, d.range_db), &RANGE_DB),
            attack_ms: clamp_to(finite_or(attack_ms, d.attack_ms), &ATTACK_MS),
            hold_ms: clamp_to(finite_or(hold_ms, d.hold_ms), &HOLD_MS),
            release_ms: clamp_to(finite_or(release_ms, d.release_ms), &RELEASE_MS),
            sample_rate,
            key_from_input: false,
            // Detector: fast attack (0.1 ms), moderate release (10 ms).
            envelope: EnvelopeFollower::from_ms(0.1, 10.0, sample_rate),
            is_open: false,
            hold_counter: 0,
            g: 0.0,
            hold_samples: 0,
            attack_coeff: 0.0,
            attack_gain: 0.0,
            release_ratio: 1.0,
            floor: 0.0,
            ramp_end: 0.0,
            meter_gain: f64::INFINITY,
            meter_level: 0.0,
            meter_open: false,
        };
        gate.set_threshold_db(finite_or(threshold_db, d.threshold_db));
        gate.update_attack();
        gate.update_hold();
        gate.update_release();
        gate.g = gate.floor;
        gate
    }

    fn set_threshold_db(&mut self, threshold_db: f32) {
        self.threshold = db_to_lin(threshold_db);
        self.threshold_close = db_to_lin(threshold_db - HYSTERESIS_DB);
    }

    fn update_attack(&mut self) {
        let samples = f64::from(self.attack_ms) * 0.001 * f64::from(self.sample_rate);
        self.attack_coeff = (-1.0 / samples).exp();
        self.attack_gain = 1.0 - self.attack_coeff;
    }

    fn update_hold(&mut self) {
        self.hold_samples = ((self.hold_ms * 0.001) * self.sample_rate) as usize;
    }

    /// Floor, ramp end and per-sample ratio: they depend on both Range and Release.
    fn update_release(&mut self) {
        let span = f64::from(self.range_db.max(MUTE_DB));
        self.ramp_end = 10f64.powf(span / 20.0);
        self.floor = if self.range_db <= MUTE_DB {
            0.0
        } else {
            self.ramp_end
        };
        let samples = f64::from(self.release_ms) * 0.001 * f64::from(self.sample_rate);
        self.release_ratio = 10f64.powf(span / (20.0 * samples));
    }

    /// Advance the detector on `detector` and return this sample's gain.
    #[inline]
    fn step(&mut self, detector: f32) -> f64 {
        let env = self.envelope.process(detector);

        if self.is_open {
            if env > self.threshold_close {
                self.hold_counter = self.hold_samples;
            } else if self.hold_counter > 0 {
                self.hold_counter -= 1;
            } else {
                self.is_open = false; // the close decision
            }
        } else if env > self.threshold {
            self.is_open = true;
            self.hold_counter = self.hold_samples;
        }

        let target = if self.is_open { 1.0 } else { self.floor };
        if self.g < target {
            self.g = self.attack_coeff.madd(self.g, self.attack_gain * target);
        } else if self.g > target {
            let next = self.g * self.release_ratio;
            self.g = if next <= self.ramp_end {
                self.floor
            } else {
                next
            };
        }

        self.meter_gain = self.meter_gain.min(self.g);
        self.meter_level = self.meter_level.max(env);
        self.meter_open |= self.is_open;
        self.g
    }

    const fn restart_meter(&mut self) {
        self.meter_gain = f64::INFINITY;
        self.meter_level = 0.0;
        self.meter_open = false;
    }
}

impl Stage for NoiseGateStage {
    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        input * self.step(input) as f32
    }

    fn wants_key(&self) -> bool {
        self.key_from_input
    }

    /// Keyed, the detector follows `key` and the gain still multiplies `input`.
    fn process_block_keyed(&mut self, input: &mut [f32], key: &[f32]) {
        if !self.key_from_input {
            self.process_block(input);
            return;
        }
        for (x, &k) in input.iter_mut().zip(key) {
            *x *= self.step(k) as f32;
        }
    }

    /// Clears the envelope and shuts the gate with no hold left, exactly as a fresh gate starts.
    /// Carrying an open gate across a seek would leak the first moments of noise through.
    fn reset(&mut self) {
        self.envelope.reset();
        self.is_open = false;
        self.hold_counter = 0;
        self.g = self.floor;
        self.restart_meter();
    }

    fn take_meter(&mut self) -> Option<StageMeter> {
        if self.meter_gain.is_infinite() {
            return None;
        }
        let m = StageMeter {
            gain: self.meter_gain as f32,
            level: self.meter_level,
            open: self.meter_open,
        };
        self.restart_meter();
        Some(m)
    }

    fn set_parameter(&mut self, name: &str, value: f32) -> Result<(), &'static str> {
        match name {
            "threshold" => {
                if THRESHOLD_DB.contains(&value) {
                    self.set_threshold_db(value);
                    Ok(())
                } else {
                    Err("Threshold must be between -80 dB and 0 dB")
                }
            }
            "range" => {
                if RANGE_DB.contains(&value) {
                    self.range_db = value;
                    self.update_release();
                    Ok(())
                } else {
                    Err("Range must be between -90 dB (mute) and 0 dB")
                }
            }
            "attack" => {
                if ATTACK_MS.contains(&value) {
                    self.attack_ms = value;
                    self.update_attack();
                    Ok(())
                } else {
                    Err("Attack must be between 0.1 ms and 100 ms")
                }
            }
            "hold" => {
                if HOLD_MS.contains(&value) {
                    self.hold_ms = value;
                    self.update_hold();
                    Ok(())
                } else {
                    Err("Hold must be between 0 ms and 500 ms")
                }
            }
            "release" => {
                if RELEASE_MS.contains(&value) {
                    self.release_ms = value;
                    self.update_release();
                    Ok(())
                } else {
                    Err("Release must be between 1 ms and 10000 ms")
                }
            }
            // Live: the envelope and gain carry over, so the gain ramps rather than steps.
            "key_from_input" => {
                if value == 0.0 || value == 1.0 {
                    self.key_from_input = value == 1.0;
                    Ok(())
                } else {
                    Err("Key from input must be 0 or 1")
                }
            }
            _ => Err("Unknown parameter"),
        }
    }

    fn get_parameter(&self, name: &str) -> Result<f32, &'static str> {
        match name {
            "threshold" => Ok(if self.threshold > 1e-10 {
                20.0 * self.threshold.log10()
            } else {
                -200.0
            }),
            "range" => Ok(self.range_db),
            "attack" => Ok(self.attack_ms),
            "hold" => Ok(self.hold_ms),
            "release" => Ok(self.release_ms),
            "key_from_input" => Ok(if self.key_from_input { 1.0 } else { 0.0 }),
            _ => Err("Unknown parameter"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::amp::stages::filter::{FilterStage, FilterType};
    use crate::preset::StageConfig;

    const SR: f32 = 48_000.0;

    fn lin(db: f32) -> f32 {
        10f32.powf(db / 20.0)
    }

    fn db64(x: f64) -> f64 {
        20.0 * x.max(1e-300).log10()
    }

    /// The audit probe's LCG white noise, so the signals match its measurements.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 40) as f32 / (1u64 << 24) as f32).mul_add(2.0, -1.0)
        }

        fn white(&mut self, rms: f32) -> f32 {
            self.next() * rms * 3f32.sqrt()
        }
    }

    /// thr −40 dB gate, as in the probe.
    fn gate(
        range_db: f32,
        attack_ms: f32,
        hold_ms: f32,
        release_ms: f32,
        sr: f32,
    ) -> NoiseGateStage {
        NoiseGateStage::new(-40.0, range_db, attack_ms, hold_ms, release_ms, sr)
    }

    fn open(g: &mut NoiseGateStage, sr: f32) {
        for _ in 0..(sr as usize / 5) {
            g.process(0.5);
        }
        assert!(g.is_open);
        assert!(g.g >= 1.0 - 1e-12, "gate not fully open: {}", g.g);
    }

    /// Gains from the close decision (index 0) until the floor (inclusive) or `max_len` gains.
    fn release_trace(g: &mut NoiseGateStage, input: f32, max_len: usize) -> Vec<f64> {
        let mut trace = Vec::new();
        for _ in 0..4_000_000 {
            if trace.len() == max_len {
                break;
            }
            let was_open = g.is_open;
            g.process(input);
            assert!(was_open || !g.is_open, "gate re-opened during the release");
            if (was_open && !g.is_open) || !trace.is_empty() {
                trace.push(g.g);
                if g.g == g.floor {
                    break;
                }
            }
        }
        trace
    }

    #[derive(Clone, Copy, Debug)]
    enum Note {
        E2,
        E1,
        B0,
        Chord,
    }

    /// The probe's decaying notes at 0.3 peak with −66 dBFS RMS hiss.
    fn note(kind: Note, i: usize, decay_db_s: f32, noise: &mut Lcg) -> f32 {
        let secs = i as f32 / SR;
        let amp = 0.3 * lin(-decay_db_s * secs);
        let wave = |hz: f32| (2.0 * std::f32::consts::PI * hz * secs).sin();
        let tone = match kind {
            Note::E2 => 0.25f32.mul_add(
                wave(247.2 * 1.001),
                0.5f32.mul_add(wave(164.82 * 1.0005), wave(82.41)),
            ),
            Note::E1 => 0.5f32.mul_add(wave(82.4 * 1.0003), wave(41.2)),
            Note::B0 => 0.5f32.mul_add(wave(61.74 * 1.0003), wave(30.87)),
            Note::Chord => {
                let roots = wave(82.41) + wave(123.47);
                0.7f32.mul_add(wave(165.6), 0.7f32.mul_add(wave(164.81), roots)) / 2.0
            }
        };
        amp.mul_add(tone, noise.white(lin(-66.0)))
    }

    fn count_transitions(
        g: &mut NoiseGateStage,
        mut input: impl FnMut(usize) -> f32,
        n: usize,
    ) -> (usize, usize) {
        let (mut opens, mut closes) = (0, 0);
        let mut was = g.is_open;
        for i in 0..n {
            g.process(input(i));
            if g.is_open != was {
                if g.is_open {
                    opens += 1;
                } else {
                    closes += 1;
                }
                was = g.is_open;
            }
        }
        (opens, closes)
    }

    #[test]
    fn defaults_are_the_approved_values() {
        let d = NoiseGateConfig::DEFAULT;
        assert_eq!(d.threshold_db, -40.0);
        assert_eq!(d.range_db, -90.0);
        assert_eq!(d.attack_ms, 0.5);
        assert_eq!(d.hold_ms, 10.0);
        assert_eq!(d.release_ms, 100.0);
        assert!(!d.bypassed);
        assert!(!d.key_from_input);
        assert!(!d.to_stage(SR).wants_key());
        let keyed = NoiseGateConfig {
            key_from_input: true,
            ..d
        };
        assert!(keyed.to_stage(SR).wants_key());
    }

    /// Audit §7 / note test 1: today E1 gives 17 opens; hysteresis + 10 ms hold give one.
    #[test]
    fn decaying_notes_open_once_and_close_once() {
        for kind in [Note::E2, Note::E1, Note::B0, Note::Chord] {
            for decay in [8.0f32, 20.0] {
                let configs = [
                    ("default", NoiseGateConfig::DEFAULT.to_stage(SR)),
                    (
                        "converted",
                        NoiseGateStage::new(-40.0, -20.0, 1.0, 10.0, 430.08, SR),
                    ),
                ];
                for (label, mut g) in configs {
                    let mut noise = Lcg(42);
                    let n = SR as usize * 6;
                    let counts = count_transitions(&mut g, |i| note(kind, i, decay, &mut noise), n);
                    assert_eq!(
                        counts,
                        (1, 1),
                        "{kind:?} at {decay} dB/s, {label}: (opens, closes)"
                    );
                }
            }
        }
    }

    /// Note test 2: Sabbath's post-distortion gate on −68 dBFS idle hiss (today 29 opens).
    /// Today's upstream stages and input filters are inlined so the re-voice cannot move them.
    #[test]
    fn sabbath_gate_on_hiss_does_not_flutter() {
        const UPSTREAM: &str = r#"[
            {"Preamp": {"gain": 5.3, "bias": 1.4901161e-08, "clipper_type": "ClassA"}},
            {"ToneStack": {"model": "British", "bass": 0.55, "mid": 0.8, "treble": 0.7, "presence": 0.6}},
            {"Compressor": {"attack_ms": 1.0, "release_ms": 80.0, "threshold_db": -12.0, "ratio": 4.0, "makeup_db": 11.400001}},
            {"Preamp": {"gain": 4.2000003, "bias": 0.0, "clipper_type": "Soft"}}
        ]"#;
        const GATE: &str = r#"{"threshold_db": -9.0, "ratio": 10.0, "attack_ms": 1.0, "hold_ms": 10.0, "release_ms": 100.0}"#;

        let stages: Vec<StageConfig> = serde_json::from_str(UPSTREAM).unwrap();
        let mut pre: Vec<Box<dyn Stage>> = stages.iter().map(|s| s.to_runtime(SR)).collect();
        let cfg: NoiseGateConfig = serde_json::from_str(GATE).unwrap();
        let mut g = cfg.to_stage(SR);
        let mut hp = FilterStage::new(FilterType::Highpass, 131.0, SR);
        let mut lp = FilterStage::new(FilterType::Lowpass, 3295.0, SR);
        let mut noise = Lcg(5);
        let rms = lin(-68.0);

        let (opens, closes) = count_transitions(
            &mut g,
            |_| {
                let mut x = lp.process(hp.process(noise.white(rms)));
                for s in &mut pre {
                    x = s.process(x);
                }
                x
            },
            SR as usize * 2,
        );
        assert!(opens <= 1, "{opens} opens on idle hiss");
        assert_eq!(closes, 0, "{closes} closes on idle hiss");
    }

    /// Note test 3: the steady closed gain is Range.
    #[test]
    fn floor_depth_is_range() {
        let settle = |range_db: f32| {
            let mut g = gate(range_db, 0.5, 10.0, 100.0, SR);
            open(&mut g, SR);
            for _ in 0..(SR as usize * 3) {
                g.process(1e-3);
            }
            assert!(!g.is_open);
            g
        };
        let g = settle(-20.0);
        assert_eq!(g.g, g.floor);
        assert!((g.g - 0.1).abs() < 1e-4, "−20 dB floor {}", g.g);
        let g = settle(-89.0);
        assert!(
            (g.g - 3.548e-5).abs() < 3.548e-5 * 0.01,
            "−89 dB floor {}",
            g.g
        );
        let g = settle(-90.0);
        assert_eq!(g.g, 0.0, "mute must be exact zero");
        let g = settle(0.0);
        assert_eq!(g.g, 1.0);
    }

    /// Note test 4: Release lands on the floor N = release·sr samples after the close decision.
    #[test]
    fn release_lands_on_the_floor_on_time() {
        // (range, release ms, sr, samples to floor, gain at N/2 in dB)
        let cases = [
            (
                -20.0f32,
                430.08f32,
                48_000.0f32,
                20_644usize,
                -10.0f64,
                10_322usize,
            ),
            (-20.0, 430.08, 192_000.0, 82_576, -10.0, 41_288),
            (-90.0, 100.0, 48_000.0, 4_800, -45.0, 2_400),
            (-90.0, 100.0, 192_000.0, 19_200, -45.0, 9_600),
        ];
        for (range, rel, sr, landing, mid_db, half) in cases {
            let mut g = gate(range, 0.5, 10.0, rel, sr);
            open(&mut g, sr);
            let trace = release_trace(&mut g, 1e-3, sr as usize * 15);
            let len = trace.len();
            assert!(
                (landing..=landing + 1).contains(&len),
                "({range}, {rel}) at {sr}: floor after {len} samples, want {landing}"
            );
            let at_half = db64(trace[half - 1]);
            assert!(
                (at_half - mid_db).abs() < 0.01,
                "({range}, {rel}) at {sr}: {at_half} dB at N/2"
            );
        }

        // Mute at 100 ms crosses −20/−40/−60 dB at 22.22/44.44/66.67 ms.
        let mut g = gate(-90.0, 0.5, 10.0, 100.0, SR);
        open(&mut g, SR);
        let trace = release_trace(&mut g, 1e-3, SR as usize * 15);
        for (level, want_ms) in [(-20.0, 22.22), (-40.0, 44.44), (-60.0, 66.67)] {
            let idx = trace.iter().position(|&x| db64(x) <= level).unwrap();
            let ms = (idx + 1) as f64 / f64::from(SR) * 1000.0;
            assert!(
                (ms - want_ms).abs() < 0.1,
                "{level} dB at {ms} ms, want {want_ms}"
            );
        }
    }

    /// Note test 5 (with review C5): attack from mute on a DC step of 0.5 is the one-pole
    /// g[k] = 1 − a^(k+1), a = exp(−1/(0.5 ms·sr)). −6 dB at 1-based sample 17 and −1 dB at 54
    /// (16.69 and 53.25 samples), at 192 kHz 67 and 213 (66.77, 212.996) ± 1.
    #[test]
    fn attack_from_mute_follows_the_one_pole() {
        for (sr, n6, n1) in [(48_000.0f32, 17usize, 54usize), (192_000.0, 67, 213)] {
            let a = (-1.0 / (0.5e-3 * f64::from(sr))).exp();
            let mut g = gate(-90.0, 0.5, 10.0, 100.0, sr);
            let mut first6 = None;
            let mut first1 = None;
            for k in 0..(sr as usize / 100) {
                g.process(0.5);
                let want = 1.0 - a.powi(k as i32 + 1);
                assert!(
                    (g.g - want).abs() < 1e-9,
                    "sr {sr} k {k}: g {} want {want}",
                    g.g
                );
                if first6.is_none() && g.g >= 0.501_187 {
                    first6 = Some(k + 1);
                }
                if first1.is_none() && g.g >= 0.891_251 {
                    first1 = Some(k + 1);
                }
            }
            let (f6, f1) = (first6.unwrap(), first1.unwrap());
            assert!(
                f6.abs_diff(n6) <= 1,
                "sr {sr}: −6 dB at sample {f6}, want {n6}"
            );
            assert!(
                f1.abs_diff(n1) <= 1,
                "sr {sr}: −1 dB at sample {f1}, want {n1}"
            );
            if sr == 48_000.0 {
                assert_eq!((f6, f1), (17, 54));
            }
        }
    }

    /// Note test 6: Hold keeps the gate fully open for hold_samples after the envelope falls
    /// below the close threshold; the close decision is the sample after that.
    #[test]
    fn hold_counts_from_the_close_threshold() {
        for (sr, hold_samples) in [(48_000.0f32, 480usize), (192_000.0, 1_920)] {
            let mut g = gate(-90.0, 0.5, 10.0, 100.0, sr);
            assert_eq!(g.hold_samples, hold_samples);
            open(&mut g, sr);
            let mut below_at = None;
            let mut closed_at = None;
            for k in 0..(sr as usize) {
                g.process(0.0);
                if below_at.is_none() && g.envelope.value() <= g.threshold_close {
                    below_at = Some(k);
                }
                if !g.is_open {
                    closed_at = Some(k);
                    break;
                }
                assert!(
                    g.g >= 1.0 - 1e-9,
                    "sr {sr}: gain dipped to {} while held",
                    g.g
                );
            }
            let (below, closed) = (below_at.unwrap(), closed_at.unwrap());
            assert_eq!(closed - below, hold_samples, "sr {sr}");
        }
    }

    /// Review C4a: 6 dB hysteresis on DC levels, thr −40 → close at −46.02 dB.
    #[test]
    fn hysteresis_holds_between_the_two_thresholds() {
        let mut g = gate(-90.0, 0.5, 10.0, 100.0, SR);
        assert!((g.threshold_close - 0.005_011_9).abs() < 1e-6);
        for _ in 0..SR as usize {
            g.process(lin(-43.0));
            assert!(!g.is_open, "−43 dB opened a closed gate");
        }
        open(&mut g, SR);
        for _ in 0..(SR as usize * 2) {
            g.process(lin(-43.0));
            assert!(g.is_open, "−43 dB closed an open gate");
        }
        let mut below_at = None;
        let mut closed_at = None;
        for k in 0..(SR as usize) {
            g.process(lin(-47.0));
            if below_at.is_none() && g.envelope.value() <= g.threshold_close {
                below_at = Some(k);
            }
            if !g.is_open {
                closed_at = Some(k);
                break;
            }
        }
        assert_eq!(closed_at.unwrap() - below_at.unwrap(), 480);
    }

    /// Note test 7: a shallower Range while closed rises by the attack one-pole (no step larger
    /// than (1−a)·Δfloor); a deeper one ramps at r = 10^(range/(20·N)).
    #[test]
    fn range_change_while_closed_has_no_step() {
        let mut g = gate(-40.0, 0.5, 10.0, 100.0, SR);
        open(&mut g, SR);
        for _ in 0..(SR as usize) {
            g.process(1e-3);
        }
        assert_eq!(g.g, g.floor);

        let a = (-1.0 / (0.5e-3 * f64::from(SR))).exp();
        g.set_parameter("range", -20.0).unwrap();
        let mut prev = g.g;
        for _ in 0..(SR as usize / 10) {
            g.process(1e-3);
            let step = g.g - prev;
            assert!(
                step >= 0.0 && step <= (1.0 - a).mul_add(0.1 - 0.01, 1e-12),
                "step {step}"
            );
            prev = g.g;
        }
        assert!((g.g - 0.1).abs() < 1e-9);

        g.set_parameter("range", -40.0).unwrap();
        let r = 10f64.powf(-40.0 / (20.0 * 4_800.0));
        let mut prev = g.g;
        let mut steps = 0usize;
        while g.g != g.floor && steps < 10_000 {
            g.process(1e-3);
            steps += 1;
            if g.g != g.floor {
                assert!((g.g / prev - r).abs() < 1e-12, "ratio {}", g.g / prev);
            }
            prev = g.g;
        }
        assert!(
            steps.abs_diff(2_400) <= 1,
            "deeper floor reached after {steps} samples"
        );
    }

    /// Review C4b: re-open mid-release rises from the current gain; re-close mid-attack ramps
    /// from the current gain at r and lands after |dB(g) − range| / |range| · N samples.
    #[test]
    fn reopen_and_reclose_start_from_the_current_gain() {
        let mut g = gate(-90.0, 0.5, 10.0, 100.0, SR);
        open(&mut g, SR);
        let trace = release_trace(&mut g, 1e-3, 2_400);
        assert_eq!(trace.len(), 2_400);
        assert!(!g.is_open);
        let a = (-1.0 / (0.5e-3 * f64::from(SR))).exp();
        let mut prev = g.g;
        for _ in 0..(SR as usize / 10) {
            g.process(0.5);
            let step = g.g - prev;
            assert!(step >= 0.0, "downward step {step} on re-open");
            assert!(
                step <= (1.0 - a).mul_add(1.0 - prev, 1e-12),
                "step {step} from {prev}"
            );
            prev = g.g;
        }

        // Attack 100 ms and no hold, so the gate closes long before the attack finishes.
        let mut g = gate(-90.0, 100.0, 0.0, 100.0, SR);
        for _ in 0..(SR as usize / 100) {
            g.process(0.5);
        }
        let mut before = g.g;
        for _ in 0..(SR as usize) {
            let was_open = g.is_open;
            g.process(0.0);
            if was_open && !g.is_open {
                break;
            }
            before = g.g;
        }
        assert!(!g.is_open);
        assert!(before > 0.2 && before < 0.9, "not mid-attack: {before}");
        let r = 10f64.powf(-90.0 / (20.0 * 4_800.0));
        assert!((g.g / before - r).abs() < 1e-12);
        let want = (-90.0 - db64(before)) / -90.0 * 4_800.0;
        let mut steps = 1usize;
        while g.g != 0.0 && steps < 10_000 {
            g.process(0.0);
            steps += 1;
        }
        assert!(
            (steps as f64 - want).abs() <= 1.0,
            "landed after {steps}, want {want:.1}"
        );
    }

    /// Review C4c: a Release change mid-ramp switches the rate with no step.
    #[test]
    fn release_change_mid_ramp_switches_rate() {
        let mut g = gate(-90.0, 0.5, 10.0, 100.0, SR);
        open(&mut g, SR);
        let trace = release_trace(&mut g, 1e-3, 1_200);
        assert_eq!(trace.len(), 1_200);
        let r1 = 10f64.powf(-90.0 / (20.0 * 4_800.0));
        assert!((trace[1_199] / trace[1_198] - r1).abs() < 1e-12);
        g.set_parameter("release", 200.0).unwrap();
        let before = g.g;
        g.process(1e-3);
        let r2 = 10f64.powf(-90.0 / (20.0 * 9_600.0));
        assert!((g.g / before - r2).abs() < 1e-12, "ratio {}", g.g / before);
    }

    /// Note test 8: no subnormal gain after long silence.
    #[test]
    fn long_silence_ends_on_an_exact_floor() {
        for (range, want) in [(-90.0f32, 0.0f64), (-20.0, 0.1)] {
            let mut g = gate(range, 0.5, 10.0, 100.0, SR);
            open(&mut g, SR);
            for _ in 0..(SR as usize * 30) {
                g.process(0.0);
            }
            assert_eq!(g.g, g.floor);
            assert!(
                (g.floor - want).abs() < 1e-7,
                "range {range}: floor {}",
                g.floor
            );
            assert!(g.g == 0.0 || g.g.is_normal());
        }
    }

    #[test]
    fn never_amplifies() {
        for range in [-90.0, -20.0, 0.0] {
            let mut g = gate(range, 0.1, 0.0, 1.0, SR);
            let mut noise = Lcg(9);
            for i in 0..(SR as usize) {
                let burst = if (i / 4_000) % 2 == 0 { 2.0 } else { 0.001 };
                let input = noise.white(burst);
                let out = g.process(input);
                assert!(
                    out.is_finite() && out.abs() <= input.abs(),
                    "in {input}, out {out}"
                );
            }
        }
    }

    #[test]
    fn reset_matches_a_fresh_gate() {
        let make = || NoiseGateStage::new(-30.0, -20.0, 1.0, 50.0, 50.0, SR);
        let mut used = make();
        for _ in 0..(SR as usize / 10) {
            used.process(0.8);
        }
        assert!(used.is_open);
        used.reset();
        let mut fresh = make();
        assert_eq!(used.is_open, fresh.is_open);
        assert_eq!(used.hold_counter, fresh.hold_counter);
        assert_eq!(used.g, fresh.g);
        assert_eq!(used.envelope.value(), fresh.envelope.value());
        for i in 0..4096 {
            let input = (i as f32 * 0.05).sin() * 0.5;
            let (a, b) = (used.process(input), fresh.process(input));
            assert_eq!(a.to_bits(), b.to_bits(), "sample {i}: reset {a}, fresh {b}");
        }
    }

    /// PLUG-2: a gate left open before a seek would let the first noise through at full level.
    #[test]
    fn reset_closes_the_gate() {
        let mut g = NoiseGateStage::new(-30.0, -20.0, 1.0, 50.0, 50.0, SR);
        for _ in 0..(SR as usize / 10) {
            g.process(0.8);
        }
        assert!(g.process(0.8) > 0.7);
        g.reset();
        let out = g.process(0.001);
        assert!(
            out.abs() <= 0.001 / 10.0 + 1e-9,
            "gate leaked {out} after reset"
        );
    }

    /// Review C3: a 0 dB gate is transparent from sample 0, after a reset too.
    #[test]
    fn zero_db_range_is_bit_transparent() {
        let mut g = gate(0.0, 0.5, 10.0, 100.0, SR);
        let run = |g: &mut NoiseGateStage| {
            let mut noise = Lcg(3);
            for i in 0..(SR as usize / 2) {
                let x = if (i / 5_000) % 2 == 0 {
                    noise.white(0.3)
                } else {
                    noise.white(1e-4)
                };
                assert_eq!(g.process(x).to_bits(), x.to_bits(), "sample {i}");
            }
        };
        run(&mut g);
        g.reset();
        run(&mut g);
    }

    /// Review C1: hand-edited out-of-range values are clamped, never diverge.
    #[test]
    fn constructor_clamps_out_of_range_values() {
        for (range, want_range) in [(-200.0f32, -90.0f32), (10.0, 0.0)] {
            for (rel, want_rel) in [(-5.0f32, 1.0f32), (0.0, 1.0), (50_000.0, 10_000.0)] {
                let mut g = NoiseGateStage::new(-40.0, range, -1.0, -5.0, rel, SR);
                assert_eq!(g.get_parameter("range").unwrap(), want_range);
                assert_eq!(g.get_parameter("release").unwrap(), want_rel);
                assert_eq!(g.get_parameter("attack").unwrap(), 0.1);
                assert_eq!(g.get_parameter("hold").unwrap(), 0.0);
                for i in 0..(SR as usize / 2) {
                    let x = if (i / 6_000) % 2 == 0 { 0.5 } else { 1e-3 };
                    let y = g.process(x);
                    assert!(
                        y.is_finite() && y.abs() <= x,
                        "({range}, {rel}) in {x} out {y}"
                    );
                }
            }
        }
        let g = NoiseGateStage::new(-40.0, 0.0, 500.0, 900.0, 1.0, SR);
        assert_eq!(g.get_parameter("attack").unwrap(), 100.0);
        assert_eq!(g.get_parameter("hold").unwrap(), 500.0);
    }

    /// Review C4f: one NaN poisons the detector until the engine's reset restores gating.
    #[test]
    fn reset_recovers_from_a_nan_input() {
        let mut g = gate(-90.0, 0.5, 10.0, 100.0, SR);
        g.process(f32::NAN);
        for _ in 0..(SR as usize / 10) {
            assert!(g.process(0.5).is_finite());
        }
        g.reset();
        open(&mut g, SR);
        for _ in 0..(SR as usize) {
            g.process(1e-3);
        }
        assert!(!g.is_open);
        assert_eq!(g.g, 0.0);
    }

    #[test]
    fn loud_signal_passes_and_silence_is_silent() {
        let mut g = NoiseGateStage::new(-30.0, -20.0, 1.0, 50.0, 50.0, SR);
        for _ in 0..2000 {
            g.process(0.5);
        }
        assert!((g.process(0.5) - 0.5).abs() < 1e-6);
        let mut g = NoiseGateStage::new(-30.0, -20.0, 1.0, 50.0, 50.0, SR);
        for _ in 0..5000 {
            assert_eq!(g.process(0.0), 0.0);
        }
    }

    /// Note test 9.
    #[test]
    fn parameter_validation() {
        let mut g = gate(-20.0, 1.0, 10.0, 100.0, SR);
        assert!(g.set_parameter("threshold", -80.0).is_ok());
        assert!(g.set_parameter("threshold", 0.0).is_ok());
        assert!(g.set_parameter("threshold", -80.1).is_err());
        assert!(g.set_parameter("threshold", 0.1).is_err());
        assert!(g.set_parameter("range", -90.0).is_ok());
        assert!(g.set_parameter("range", 0.0).is_ok());
        assert!(g.set_parameter("range", -90.1).is_err());
        assert!(g.set_parameter("range", 0.1).is_err());
        assert!(g.set_parameter("range", f32::NAN).is_err());
        assert!(g.set_parameter("attack", 0.1).is_ok());
        assert!(g.set_parameter("attack", 100.0).is_ok());
        assert!(g.set_parameter("attack", 0.0).is_err());
        assert!(g.set_parameter("hold", 0.0).is_ok());
        assert!(g.set_parameter("hold", 500.0).is_ok());
        assert!(g.set_parameter("hold", -0.1).is_err());
        assert!(g.set_parameter("release", 1.0).is_ok());
        assert!(g.set_parameter("release", 10_000.0).is_ok());
        assert!(g.set_parameter("release", 0.9).is_err());
        assert!(g.set_parameter("release", 10_000.1).is_err());
        assert!(g.set_parameter("ratio", 10.0).is_err());
        assert!(g.get_parameter("ratio").is_err());
        assert!(g.set_parameter("unknown", 0.0).is_err());
    }

    #[test]
    fn parameter_roundtrip() {
        let mut g = gate(-20.0, 1.0, 10.0, 100.0, SR);
        for (name, v) in [
            ("range", -37.0),
            ("attack", 10.0),
            ("hold", 200.0),
            ("release", 6_698.7),
        ] {
            g.set_parameter(name, v).unwrap();
            assert_eq!(g.get_parameter(name).unwrap(), v, "{name}");
        }
        g.set_parameter("threshold", -40.0).unwrap();
        assert!((g.get_parameter("threshold").unwrap() + 40.0).abs() < 1e-4);
        assert!(g.get_parameter("unknown").is_err());
    }

    #[test]
    fn threshold_zero_returns_finite_floor() {
        let mut g = gate(-20.0, 1.0, 10.0, 100.0, SR);
        g.threshold = 0.0;
        assert_eq!(g.get_parameter("threshold").unwrap(), -200.0);
    }

    /// Note test 10: legacy (ratio, release τ) → (range dB, time to close ms).
    #[test]
    fn legacy_conversion_literals() {
        let cases = [
            (10.0f32, 100.0f32, -20.0f32, 430.08f32),
            (10.0, 150.0, -20.0, 645.12),
            (100.0, 100.0, -40.0, 669.87),
            (2.0, 100.0, -6.021, 210.36),
            (100.0, 1000.0, -40.0, 6_698.70),
            (1000.0, 100.0, -60.0, 901.03),
            (1.333, 100.0, -2.497, 100.40),
            (1.0, 100.0, 0.0, 100.0),
            (0.5, 100.0, 0.0, 100.0),
        ];
        for (ratio, tau, want_range, want_rel) in cases {
            let (range, rel) = legacy_range_release(ratio, tau);
            assert!(
                (range - want_range).abs() < 1e-3,
                "ratio {ratio}: range {range}"
            );
            assert!(
                (rel - want_rel).abs() < 0.01,
                "ratio {ratio} τ {tau}: release {rel}"
            );
            assert!(rel.is_finite());
        }
        // No "-0 dB" label for ratio 1, and a huge ratio stops at mute.
        assert!(legacy_range_release(1.0, 100.0).0.is_sign_positive());
        assert_eq!(legacy_range_release(1e6, 100.0).0, -90.0);
    }

    // --- NG-6: Key from input ---

    /// The NG-6 note's gate: −30 dB threshold, mute, 0.5 ms attack, 10 ms hold, 100 ms release.
    fn key_gate(keyed: bool) -> NoiseGateStage {
        let mut g = NoiseGateStage::new(-30.0, MUTE_DB, 0.5, 10.0, 100.0, SR);
        g.set_parameter("key_from_input", if keyed { 1.0 } else { 0.0 })
            .unwrap();
        g
    }

    /// Note test 1: a −60 dB input passes untouched while the key is at −6 dB.
    #[test]
    fn keyed_gate_opens_on_the_key() {
        let mut g = key_gate(true);
        assert!(g.wants_key());
        let mut buf = vec![0.001_f32; 2000];
        g.process_block_keyed(&mut buf, &[0.5; 2000]);
        assert!((buf[1999] - 0.001).abs() < 1e-9, "{}", buf[1999]);
    }

    /// Note test 2.
    #[test]
    fn keyed_gate_ignores_a_loud_input_when_the_key_is_quiet() {
        let mut g = key_gate(true);
        let mut buf = vec![0.5_f32; 2000];
        g.process_block_keyed(&mut buf, &[0.0; 2000]);
        assert!(buf.iter().all(|&x| x == 0.0));
    }

    /// Note test 3.
    #[test]
    fn key_off_ignores_the_key() {
        let mut keyed = key_gate(false);
        assert!(!keyed.wants_key());
        let mut plain = key_gate(false);
        let mut a = vec![0.5_f32; 2000];
        let mut b = a.clone();
        keyed.process_block_keyed(&mut a, &[0.0; 2000]);
        plain.process_block(&mut b);
        assert_eq!(a, b);
        assert!(
            (a[1999] - 0.5).abs() < 1e-9,
            "gate did not open: {}",
            a[1999]
        );
    }

    /// Note test 4: guards the `step` split.
    #[test]
    fn keyed_with_key_equal_to_input_is_bit_identical() {
        let mut noise = Lcg(7);
        // Burst at 1000..3000, then hiss past mute (decay, hold and release take ~6700 samples).
        let burst: Vec<f32> = (0..12_000)
            .map(|i| {
                let amp: f32 = if (1000..3000).contains(&i) { 0.3 } else { 0.0 };
                amp.mul_add(noise.next(), noise.white(lin(-66.0)))
            })
            .collect();
        let mut keyed = key_gate(true);
        let mut plain = key_gate(false);
        let mut a = burst.clone();
        keyed.process_block_keyed(&mut a, &burst);
        let b: Vec<f32> = burst.iter().map(|&x| plain.process(x)).collect();
        assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
        assert!(b.iter().any(|&x| x != 0.0) && b[11_999] == 0.0);
    }

    /// Note test 5.
    #[test]
    fn key_parameter_validation() {
        let mut g = key_gate(false);
        assert_eq!(g.get_parameter("key_from_input").unwrap(), 0.0);
        assert!(g.set_parameter("key_from_input", 1.0).is_ok());
        assert_eq!(g.get_parameter("key_from_input").unwrap(), 1.0);
        for bad in [0.5, 2.0, -1.0, f32::NAN] {
            assert!(g.set_parameter("key_from_input", bad).is_err(), "{bad}");
        }
        assert_eq!(g.get_parameter("key_from_input").unwrap(), 1.0);
        g.reset();
        assert_eq!(g.get_parameter("key_from_input").unwrap(), 1.0);
        assert!(g.wants_key());
    }

    /// Review C3a: switching the key on while a loud note holds the gate open falls only by the
    /// release ramp (−40 dB in 100 ms = 4800 samples), and switching it off rises by the attack.
    #[test]
    fn toggling_the_key_mid_note_gives_no_gain_step() {
        // A static, not a local: 9600 floats is past clippy's stack-array limit.
        static QUIET: [f32; 9600] = [0.0; 9600];
        let mut g = NoiseGateStage::new(-30.0, -40.0, 0.5, 10.0, 100.0, SR);
        let mut buf = vec![0.5_f32; 4800];
        g.process_block_keyed(&mut buf, &QUIET[..4800]);
        assert_eq!(buf[4799], 0.5, "unkeyed gate should be open");

        g.set_parameter("key_from_input", 1.0).unwrap();
        let mut buf = vec![0.5_f32; 9600];
        g.process_block_keyed(&mut buf, &QUIET);
        assert_eq!(buf[0], 0.5, "the toggle itself stepped");
        let r = 10f64.powf(-40.0 / 20.0 / 4800.0);
        for w in buf.windows(2) {
            let (a, b) = (f64::from(w[0]), f64::from(w[1]));
            assert!(b <= a && b >= a * r * (1.0 - 1e-6), "step {a} -> {b}");
        }
        assert!((buf[9599] - 0.005).abs() < 1e-6, "floor {}", buf[9599]);

        // Closed at −40 dB, then off again with the loud input: the one-pole attack (τ 24 samples).
        g.set_parameter("key_from_input", 0.0).unwrap();
        let mut buf = vec![0.5_f32; 4800];
        g.process_block_keyed(&mut buf, &QUIET[..4800]);
        let pole = (-1.0f64 / 24.0).exp();
        let mut prev = 0.005;
        for &x in &buf {
            let (g0, g1) = (prev / 0.5, f64::from(x) / 0.5);
            let max_rise = (1.0 - pole).mul_add(1.0 - g0, 1e-6);
            assert!(g1 >= g0 && g1 - g0 <= max_rise, "{g0} -> {g1}");
            prev = f64::from(x);
        }
        assert_eq!(buf[4799], 0.5);
    }

    // --- NG-2: stage meter ---

    fn default_gate() -> NoiseGateStage {
        NoiseGateConfig::DEFAULT.to_stage(SR)
    }

    /// Note test 5.
    #[test]
    fn meter_is_empty_until_a_sample_and_after_reset() {
        let mut g = default_gate();
        assert_eq!(g.take_meter(), None);
        g.process(0.0);
        assert!(g.take_meter().is_some());
        assert_eq!(g.take_meter(), None, "a take restarts the window");
        g.process(0.5);
        g.reset();
        assert_eq!(g.take_meter(), None);
    }

    /// Note test 6: the floor is 10^(−20/20).
    #[test]
    fn meter_reads_the_range_floor_on_silence() {
        let mut g = gate(-20.0, 0.5, 10.0, 100.0, SR);
        for _ in 0..4800 {
            g.process(0.0);
        }
        let m = g.take_meter().unwrap();
        assert!(!m.open);
        assert!((m.gain - 0.1).abs() < 1e-6, "{}", m.gain);
        assert_eq!(m.level, 0.0);
    }

    /// Note test 7: within 0.01 dB of unity, level the DC input.
    #[test]
    fn meter_reads_an_open_gate() {
        let mut g = default_gate();
        for _ in 0..4800 {
            g.process(0.5);
        }
        g.take_meter().unwrap();
        for _ in 0..480 {
            g.process(0.5);
        }
        let m = g.take_meter().unwrap();
        assert!(m.open);
        assert!(m.gain >= 0.9989, "{}", m.gain);
        assert!((m.level - 0.5).abs() < 1e-3, "{}", m.level);
    }

    /// Note test 8: hold 10 ms + release 100 ms ≪ 1 s, so one window holds the opening and mute.
    #[test]
    fn meter_window_keeps_both_the_opening_and_the_mute() {
        let mut g = default_gate();
        for _ in 0..4800 {
            g.process(0.5);
        }
        for _ in 0..48_000 {
            g.process(0.0);
        }
        let m = g.take_meter().unwrap();
        assert!(m.open);
        assert_eq!(m.gain, 0.0);
        assert!(m.level >= 0.499, "{}", m.level);
    }

    /// Note test 9: metering is read-only, plain and keyed.
    #[test]
    fn taking_the_meter_does_not_change_the_audio() {
        let mut noise = Lcg(11);
        let input: Vec<f32> = (0..20_000)
            .map(|i| {
                let amp: f32 = if (3000..9000).contains(&i) { 0.3 } else { 0.0 };
                amp.mul_add(noise.next(), noise.white(lin(-60.0)))
            })
            .collect();
        let key: Vec<f32> = input.iter().map(|x| x * 0.5).collect();
        for keyed in [false, true] {
            let (mut a, mut b) = (key_gate(keyed), key_gate(keyed));
            let (mut out_a, mut out_b) = (input.clone(), input.clone());
            a.process_block_keyed(&mut out_a, &key);
            for (chunk, k) in out_b.chunks_mut(64).zip(key.chunks(64)) {
                b.process_block_keyed(chunk, k);
                b.take_meter();
            }
            assert!(
                out_a
                    .iter()
                    .zip(&out_b)
                    .all(|(x, y)| x.to_bits() == y.to_bits()),
                "keyed {keyed}"
            );
            assert!(out_a.iter().any(|&x| x != 0.0));
        }
    }

    /// Keyed, the meter shows what decides the gate: the key's level, not the input's.
    #[test]
    fn keyed_meter_reads_the_key() {
        let mut g = key_gate(true);
        let mut buf = vec![0.001_f32; 4800];
        g.process_block_keyed(&mut buf, &vec![0.5; 4800]);
        let m = g.take_meter().unwrap();
        assert!(m.open);
        assert!((m.level - 0.5).abs() < 1e-3, "{}", m.level);
    }
}

// --- Config ---

/// Saved gate settings. Writes `range_db`; reads it, or converts a legacy `ratio` file.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "NoiseGateFile")]
pub struct NoiseGateConfig {
    pub threshold_db: f32,
    /// Closed gain in dB; `MUTE_DB` is mute.
    pub range_db: f32,
    pub attack_ms: f32,
    pub hold_ms: f32,
    /// Time from the close decision to the Range floor.
    pub release_ms: f32,
    pub bypassed: bool,
    /// Omitted when off, so an unkeyed gate saves what older builds wrote.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub key_from_input: bool,
}

impl Default for NoiseGateConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl NoiseGateConfig {
    pub const DEFAULT: Self = Self {
        threshold_db: -40.0,
        range_db: MUTE_DB,
        attack_ms: 0.5,
        hold_ms: 10.0,
        release_ms: 100.0,
        bypassed: false,
        key_from_input: false,
    };

    pub fn to_stage(&self, sample_rate: f32) -> NoiseGateStage {
        let mut gate = NoiseGateStage::new(
            self.threshold_db,
            self.range_db,
            self.attack_ms,
            self.hold_ms,
            self.release_ms,
            sample_rate,
        );
        gate.key_from_input = self.key_from_input;
        gate
    }
}

/// The on-disk gate. Old files have `ratio` and no `range_db`; a non-null `range_db` makes it
/// the current format. Which keys are present decides, never their values.
#[derive(Deserialize)]
struct NoiseGateFile {
    threshold_db: f32,
    range_db: Option<f32>,
    ratio: Option<f32>,
    attack_ms: f32,
    hold_ms: f32,
    release_ms: f32,
    #[serde(default)]
    bypassed: bool,
    #[serde(default)]
    key_from_input: bool,
}

impl TryFrom<NoiseGateFile> for NoiseGateConfig {
    type Error = &'static str;

    fn try_from(file: NoiseGateFile) -> Result<Self, Self::Error> {
        let (range_db, release_ms) = match (file.range_db, file.ratio) {
            (Some(range_db), _) => (range_db, file.release_ms),
            (None, Some(ratio)) => legacy_range_release(ratio, file.release_ms),
            (None, None) => return Err("NoiseGate needs `range_db` (or a legacy `ratio`)"),
        };
        Ok(Self {
            threshold_db: file.threshold_db,
            range_db,
            attack_ms: file.attack_ms,
            hold_ms: file.hold_ms,
            release_ms,
            bypassed: file.bypassed,
            key_from_input: file.key_from_input,
        })
    }
}

/// Legacy `ratio` → Range (the old floor 1/ratio), and the old one-pole τ → the time it took to
/// get within 1 dB of that floor: τ·ln((1 − f) / (f·(10^(1/20) − 1))) with f = 1/ratio, K ≥ 1.
fn legacy_range_release(ratio: f32, release_ms: f32) -> (f32, f32) {
    // f64::max drops NaN. Ratio < 1 boosted the closed signal, which Range cannot do.
    let ratio = f64::from(ratio).max(1.0);
    let range_db = (-20.0 * ratio.log10()).max(f64::from(MUTE_DB)) + 0.0; // + 0.0: never −0
    let f = 1.0 / ratio;
    let k = ((1.0 - f) / (f * (10f64.powf(0.05) - 1.0))).ln().max(1.0);
    let release = (f64::from(release_ms) * k)
        .max(f64::from(*RELEASE_MS.start()))
        .min(f64::from(*RELEASE_MS.end()));
    (range_db as f32, release as f32)
}
