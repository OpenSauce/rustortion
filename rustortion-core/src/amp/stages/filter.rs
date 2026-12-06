use crate::amp::stages::Stage;
use crate::amp::stages::common::finite_or;
use crate::preset::InputFilterConfig;
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

#[derive(ValueEnum, Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum FilterType {
    Highpass,
    Lowpass,
}

impl std::fmt::Display for FilterType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Highpass => write!(f, "Highpass"),
            Self::Lowpass => write!(f, "Lowpass"),
        }
    }
}

/// First-order TPT (zero-delay-feedback) one-pole: the bilinear transform of
/// an analog RC with `g = tan(π·fc/fs)` prewarping, so −3 dB lands exactly on `cutoff`.
pub struct FilterStage {
    filter_type: FilterType,
    cutoff: f32,
    /// `g / (1 + g)`, the TPT integrator gain.
    coeff: f32,
    /// Trapezoidal integrator state.
    state: f32,
    sample_rate: f32,
}

impl FilterStage {
    /// Minimum cutoff frequency; 0.1 Hz makes a highpass effectively a passthrough.
    const MIN_CUTOFF_HZ: f32 = 0.1;
    /// Highest cutoff as a fraction of the rate; `tan` diverges at Nyquist.
    const MAX_CUTOFF_RATIO: f32 = 0.49;

    fn compute_coeff(cutoff: f32, sample_rate: f32) -> f32 {
        // A non-positive or non-finite rate would make `tan` NaN; a zero gain
        // keeps the output finite instead (LP silent, HP passthrough).
        if !(sample_rate.is_finite() && sample_rate > 0.0) {
            return 0.0;
        }
        let fc = cutoff
            .min(Self::MAX_CUTOFF_RATIO * sample_rate)
            .max(Self::MIN_CUTOFF_HZ);
        let g = (PI * fc / sample_rate).tan();
        g / (1.0 + g)
    }

    pub fn new(filter_type: FilterType, cutoff: f32, sample_rate: f32) -> Self {
        let d = InputFilterConfig::DEFAULT;
        let fallback = match filter_type {
            FilterType::Highpass => d.hp_cutoff,
            FilterType::Lowpass => d.lp_cutoff,
        };
        let cutoff = finite_or(cutoff, fallback);
        Self {
            filter_type,
            cutoff,
            coeff: Self::compute_coeff(cutoff, sample_rate),
            state: 0.0,
            sample_rate,
        }
    }

    fn update_coefficients(&mut self) {
        self.coeff = Self::compute_coeff(self.cutoff, self.sample_rate);
    }
}

impl Stage for FilterStage {
    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let v = (input - self.state) * self.coeff;
        let lowpass = v + self.state;
        self.state = lowpass + v;
        match self.filter_type {
            FilterType::Lowpass => lowpass,
            FilterType::Highpass => input - lowpass,
        }
    }

    /// Clears the integrator state of the first-order section.
    fn reset(&mut self) {
        self.state = 0.0;
    }

    fn set_parameter(&mut self, name: &str, value: f32) -> Result<(), &'static str> {
        match name {
            "cutoff" => {
                if (0.0..=20000.0).contains(&value) {
                    self.cutoff = value;
                    self.update_coefficients();
                    Ok(())
                } else {
                    Err("Cutoff must be between 0Hz and 20kHz")
                }
            }
            _ => Err("Unknown parameter name"),
        }
    }

    fn get_parameter(&self, name: &str) -> Result<f32, &'static str> {
        match name {
            "cutoff" => Ok(self.cutoff),
            _ => Err("Unknown parameter name"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::amp::stages::Stage;

    #[test]
    fn highpass_blocks_low_frequencies_and_passes_high() {
        let sr = 48_000.0;
        let cutoff = 1_000.0;

        // ---------- DC rejection ----------
        let mut hp = FilterStage::new(FilterType::Highpass, cutoff, sr);

        // Warm up on DC to let the step transient decay.
        for _ in 0..512 {
            hp.process(1.0);
        }

        // Now measure on DC after warm-up.
        let mut dc_sum = 0.0;
        let n = 256;
        for _ in 0..n {
            dc_sum += hp.process(1.0);
        }
        let dc_avg = dc_sum / n as f32;
        assert!(
            dc_avg.abs() < 1e-3,
            "DC not attenuated enough after warm-up: avg={dc_avg}"
        );

        // ---------- High-frequency passthrough ----------
        // Recreate to reset state.
        let mut hp = FilterStage::new(FilterType::Highpass, cutoff, sr);

        // Use a very high-frequency square (~24 kHz): alternating +1/-1.
        // Warm up a little (filters have transients even with HF).
        for i in 0..64 {
            let s = if i % 2 == 0 { 1.0 } else { -1.0 };
            hp.process(s);
        }

        let mut acc = 0.0;
        for i in 0..256 {
            let s = if i % 2 == 0 { 1.0 } else { -1.0 };
            acc += hp.process(s).abs();
        }
        let hf_avg_abs = acc / 256.0;

        // Should be largely passed (don’t demand unity; first-order HPF still shapes HF).
        assert!(
            hf_avg_abs > 0.5,
            "High-frequency attenuated too much: avg_abs={hf_avg_abs}"
        );
    }

    /// PLUG-2: the engine runs two of these as input filters, so their one-pole
    /// memory has to clear on a seek like everything else.
    #[test]
    fn reset_clears_filter_memory() {
        for filter_type in [FilterType::Highpass, FilterType::Lowpass] {
            let mut used = FilterStage::new(filter_type, 1_000.0, 48_000.0);
            for _ in 0..1000 {
                used.process(1.0);
            }
            used.reset();

            let mut fresh = FilterStage::new(filter_type, 1_000.0, 48_000.0);
            for i in 0..256 {
                let input = (i as f32 * 0.1).sin();
                let a = used.process(input);
                let b = fresh.process(input);
                assert!(
                    (a - b).abs() < 1e-9,
                    "{filter_type:?} sample {i}: reset gave {a}, fresh {b}"
                );
            }

            // Cutoff is a parameter, not state.
            assert!((used.get_parameter("cutoff").unwrap() - 1_000.0).abs() < 1e-6);
        }
    }

    /// |H(f)| of a filter, from the DFT of its measured impulse response.
    fn measured_magnitude(impulse_response: &[f32], freq: f64, sr: f64) -> f64 {
        let w = 2.0 * std::f64::consts::PI * freq / sr;
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for (n, &h) in impulse_response.iter().enumerate() {
            let phase = w * n as f64;
            re += f64::from(h) * phase.cos();
            im -= f64::from(h) * phase.sin();
        }
        re.hypot(im)
    }

    /// Frequency where the measured response crosses −3 dB (1/√2), by bisection.
    fn measured_minus_3db_hz(filter_type: FilterType, cutoff: f32, sr: f32) -> f64 {
        let mut filter = FilterStage::new(filter_type, cutoff, sr);
        let ir: Vec<f32> = (0..65_536)
            .map(|n| filter.process(if n == 0 { 1.0 } else { 0.0 }))
            .collect();
        let sr = f64::from(sr);
        let target = std::f64::consts::FRAC_1_SQRT_2;
        // Magnitude falls with frequency for LP and rises for HP.
        let above = |f: f64| match filter_type {
            FilterType::Lowpass => measured_magnitude(&ir, f, sr) > target,
            FilterType::Highpass => measured_magnitude(&ir, f, sr) < target,
        };
        let (mut lo, mut hi) = (1.0_f64, sr * 0.499);
        for _ in 0..50 {
            let mid = 0.5 * (lo + hi);
            if above(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        0.5 * (lo + hi)
    }

    /// A27: the −3 dB point must land on the dialled cutoff at every common rate.
    #[test]
    fn minus_3db_point_matches_cutoff() {
        let mut failures = Vec::new();
        for sr in [44_100.0_f32, 48_000.0, 96_000.0] {
            for fc in [100.0_f32, 1_000.0, 8_000.0, 15_000.0] {
                if fc >= 0.45 * sr {
                    continue;
                }
                for filter_type in [FilterType::Lowpass, FilterType::Highpass] {
                    let measured = measured_minus_3db_hz(filter_type, fc, sr);
                    let err = measured / f64::from(fc) - 1.0;
                    let line = format!(
                        "{filter_type:?} fc={fc} sr={sr}: −3 dB at {measured:.1} Hz ({:+.2}%)",
                        err * 100.0
                    );
                    println!("{line}");
                    if err.abs() > 0.03 {
                        failures.push(line);
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// 20 kHz is above 0.49·fs at 32 kHz, so it clamps there instead of nearing `tan`'s pole.
    #[test]
    fn cutoff_above_clamp_lands_on_clamp() {
        let sr = 32_000.0_f32;
        let measured = measured_minus_3db_hz(FilterType::Lowpass, 20_000.0, sr);
        let clamp = f64::from(0.49 * sr);
        assert!(
            (measured / clamp - 1.0).abs() < 0.01,
            "expected −3 dB at {clamp:.1} Hz, measured {measured:.1} Hz"
        );
    }

    #[test]
    fn zero_sample_rate_stays_finite() {
        for filter_type in [FilterType::Lowpass, FilterType::Highpass] {
            let mut filter = FilterStage::new(filter_type, 8_000.0, 0.0);
            assert!(filter.process(1.0).is_finite(), "{filter_type:?} at 0 Hz");
        }
    }

    #[test]
    fn highpass_zero_cutoff_produces_finite_output() {
        let mut hp = FilterStage::new(FilterType::Highpass, 0.0, 48_000.0);
        for _ in 0..256 {
            let out = hp.process(1.0);
            assert!(
                out.is_finite(),
                "zero-cutoff highpass produced non-finite output"
            );
        }
    }
}
