#![allow(clippy::pedantic, clippy::nursery)]

//! Pitch-correctness tests for `PitchShifter`: frequency, level, envelope
//! ripple and spurious energy of a shifted sine or sawtooth, measured at 48 kHz.

use std::f64::consts::PI;

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use rustortion_core::audio::pitch_shifter::PitchShifter;

const SAMPLE_RATE: f64 = 48_000.0;
const BLOCK: usize = 64;
const SIGNAL_LEN: usize = 144_000; // 3 s
const START: usize = 24_000; // discard 0.5 s (latency + settling)
const REGION: usize = 65_536;
const ENVELOPE_TRIM: usize = 2_048;
const RIPPLE_WINDOW: usize = 480; // 10 ms

const SINE_FREQS: [f64; 4] = [82.41, 196.0, 440.0, 1000.0];
const SAW_FREQ: f64 = 82.41;
const SAW_HARMONICS: usize = 97; // up to 8 kHz

const MAX_FREQ_ERROR_HZ: f64 = 0.5;
const MAX_LEVEL_ERROR_DB: f64 = 1.5;
const MAX_RIPPLE_DB: f64 = 3.0;
const MAX_SPURIOUS_DB: f64 = -18.0;
const SPURIOUS_BAND_HZ: f64 = 10.0;
const MAX_INHARMONIC_DB: f64 = -18.0;
const HARMONIC_BAND_HZ: f64 = 5.0;

// ---------------------------------------------------------------------------
// Signal generation and processing
// ---------------------------------------------------------------------------

fn sine(freq: f64) -> Vec<f32> {
    (0..SIGNAL_LEN)
        .map(|i| (0.5 * (2.0 * PI * freq * i as f64 / SAMPLE_RATE).sin()) as f32)
        .collect()
}

/// Additive band-limited sawtooth (1/n harmonics), normalised to a 0.5 peak.
fn sawtooth(freq: f64) -> Vec<f32> {
    let raw: Vec<f64> = (0..SIGNAL_LEN)
        .map(|i| {
            let t = i as f64 / SAMPLE_RATE;
            (1..=SAW_HARMONICS)
                .map(|n| (2.0 * PI * freq * n as f64 * t).sin() / n as f64)
                .sum()
        })
        .collect();
    let peak = raw.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
    raw.iter().map(|v| (0.5 * v / peak) as f32).collect()
}

fn shift(input: &[f32], semitones: f32) -> Vec<f32> {
    let mut shifter = PitchShifter::new(semitones);
    let mut out = input.to_vec();
    for block in out.chunks_mut(BLOCK) {
        shifter.process_block(block);
    }
    out
}

fn target_freq(freq: f64, semitones: f32) -> f64 {
    freq * (f64::from(semitones) / 12.0).exp2()
}

// ---------------------------------------------------------------------------
// Measurement helpers (all on samples START..START + REGION)
// ---------------------------------------------------------------------------

fn region(x: &[f32]) -> Vec<f64> {
    x[START..START + REGION]
        .iter()
        .map(|&v| f64::from(v))
        .collect()
}

fn rms(x: &[f64]) -> f64 {
    (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt()
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}

/// Power spectrum (bins 0..=N/2) of the Hann-windowed region.
fn hann_power_spectrum(x: &[f64]) -> Vec<f64> {
    let n = x.len();
    let mut buf: Vec<Complex<f64>> = x
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let w = 0.5 * (1.0 - (2.0 * PI * i as f64 / n as f64).cos());
            Complex::new(v * w, 0.0)
        })
        .collect();
    FftPlanner::new().plan_fft_forward(n).process(&mut buf);
    buf[..=n / 2].iter().map(Complex::norm_sqr).collect()
}

fn bin_hz(k: f64) -> f64 {
    k * SAMPLE_RATE / REGION as f64
}

/// Peak frequency: strongest bin, refined by parabolic interpolation on log magnitude.
fn peak_frequency(power: &[f64]) -> f64 {
    let k = (1..power.len() - 1)
        .max_by(|&a, &b| power[a].total_cmp(&power[b]))
        .unwrap();
    // ln(power) = 2·ln(mag); the vertex offset is scale-invariant.
    let (a, b, c) = (power[k - 1].ln(), power[k].ln(), power[k + 1].ln());
    let denom = a - 2.0 * b + c;
    let delta = if denom == 0.0 {
        0.0
    } else {
        0.5 * (a - c) / denom
    };
    bin_hz(k as f64 + delta)
}

/// Energy outside `is_wanted` bins relative to energy inside, in dB.
fn unwanted_energy_db(power: &[f64], is_wanted: impl Fn(f64) -> bool) -> f64 {
    let (mut wanted, mut unwanted) = (0.0, 0.0);
    for (k, &p) in power.iter().enumerate() {
        if is_wanted(bin_hz(k as f64)) {
            wanted += p;
        } else {
            unwanted += p;
        }
    }
    10.0 * (unwanted / wanted).log10()
}

/// Max − min (dB) of the 10 ms RMS of the analytic-signal envelope.
fn envelope_ripple_db(x: &[f64]) -> f64 {
    let n = x.len();
    let mut buf: Vec<Complex<f64>> = x.iter().map(|&v| Complex::new(v, 0.0)).collect();
    let mut planner = FftPlanner::new();
    planner.plan_fft_forward(n).process(&mut buf);
    for (k, c) in buf.iter_mut().enumerate() {
        if k == 0 || k == n / 2 {
            continue;
        }
        if k < n / 2 {
            *c *= 2.0;
        } else {
            *c = Complex::new(0.0, 0.0);
        }
    }
    planner.plan_fft_inverse(n).process(&mut buf);
    let envelope: Vec<f64> = buf[ENVELOPE_TRIM..n - ENVELOPE_TRIM]
        .iter()
        .map(|c| c.norm() / n as f64)
        .collect();

    let levels: Vec<f64> = envelope
        .chunks_exact(RIPPLE_WINDOW)
        .map(|w| db(rms(w)))
        .collect();
    let max = levels.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min = levels.iter().copied().fold(f64::INFINITY, f64::min);
    max - min
}

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

/// Run every sine assertion at `semitones` for each test frequency, printing all
/// measurements, then fail with every miss listed.
fn check_sine(semitones: f32) {
    let mut failures = Vec::new();
    for &freq in &SINE_FREQS {
        let input = sine(freq);
        let output = shift(&input, semitones);
        let f_t = target_freq(freq, semitones);

        let out = region(&output);
        let power = hann_power_spectrum(&out);
        let measured_f = peak_frequency(&power);
        let level = db(rms(&out) / rms(&region(&input)));
        let ripple = envelope_ripple_db(&out);
        let spurious = unwanted_energy_db(&power, |hz| (hz - f_t).abs() <= SPURIOUS_BAND_HZ);

        println!(
            "{semitones:+} st @ {freq} Hz: f = {measured_f:.3} Hz (target {f_t:.3}), \
             level {level:+.2} dB, ripple {ripple:.2} dB, spurious {spurious:.1} dB"
        );

        let ctx = format!("{semitones:+} st @ {freq} Hz");
        if (measured_f - f_t).abs() > MAX_FREQ_ERROR_HZ {
            failures.push(format!(
                "{ctx}: frequency {measured_f:.3} Hz, target {f_t:.3} ± {MAX_FREQ_ERROR_HZ} Hz"
            ));
        }
        if level.abs() > MAX_LEVEL_ERROR_DB {
            failures.push(format!(
                "{ctx}: level {level:+.2} dB, limit ±{MAX_LEVEL_ERROR_DB} dB"
            ));
        }
        if ripple > MAX_RIPPLE_DB {
            failures.push(format!(
                "{ctx}: envelope ripple {ripple:.2} dB, limit {MAX_RIPPLE_DB} dB"
            ));
        }
        if spurious > MAX_SPURIOUS_DB {
            failures.push(format!(
                "{ctx}: spurious energy {spurious:.1} dB, limit {MAX_SPURIOUS_DB} dB"
            ));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

fn check_sawtooth(semitones: f32) {
    let output = shift(&sawtooth(SAW_FREQ), semitones);
    let f_t = target_freq(SAW_FREQ, semitones);
    let power = hann_power_spectrum(&region(&output));
    let inharmonic = unwanted_energy_db(&power, |hz| {
        (1..=SAW_HARMONICS).any(|n| (hz - n as f64 * f_t).abs() <= HARMONIC_BAND_HZ)
    });

    println!("sawtooth {semitones:+} st @ {SAW_FREQ} Hz: inharmonic {inharmonic:.1} dB");
    assert!(
        inharmonic <= MAX_INHARMONIC_DB,
        "sawtooth {semitones:+} st @ {SAW_FREQ} Hz: inharmonic energy {inharmonic:.1} dB, \
         limit {MAX_INHARMONIC_DB} dB"
    );
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// 0 st is a pure delay, so this proves the measurement code. Its level check is
/// also the only guard against a misaligned zero-phase rotation (−9.54 dB).
#[test]
fn zero_semitones_self_check() {
    check_sine(0.0);
}

#[test]
fn minus_one_semitone_sine() {
    check_sine(-1.0);
}

#[test]
fn minus_two_semitones_sine() {
    check_sine(-2.0);
}

#[test]
fn plus_twelve_semitones_sine() {
    check_sine(12.0);
}

#[test]
#[ignore = "octave-down level loss needs peak-region translation (PS-2)"]
fn minus_twelve_semitones_sine() {
    check_sine(-12.0);
}

#[test]
fn sawtooth_minus_one_semitone() {
    check_sawtooth(-1.0);
}

#[test]
fn sawtooth_minus_two_semitones() {
    check_sawtooth(-2.0);
}
