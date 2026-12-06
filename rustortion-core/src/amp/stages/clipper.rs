use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;
use std::sync::LazyLock;

#[derive(ValueEnum, Copy, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ClipperType {
    Soft,       // Smooth, tube-like saturation (similar to Tanh)
    Medium,     // Balanced clipping (similar to ArcTan)
    Hard,       // More aggressive clipping (similar to HardClip)
    Asymmetric, // Tube-like even harmonic generation
    ClassA,     // Classic Class A tube preamp behavior
    Triode,     // 12AX7 triode model via lookup table
}

impl std::fmt::Display for ClipperType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Soft => write!(f, "Soft"),
            Self::Medium => write!(f, "Medium"),
            Self::Hard => write!(f, "Hard"),
            Self::Asymmetric => write!(f, "Asymmetric"),
            Self::ClassA => write!(f, "Class A"),
            Self::Triode => write!(f, "Triode"),
        }
    }
}

impl ClipperType {
    #[inline]
    pub fn process(&self, input: f32, drive: f32) -> f32 {
        let driven = input * drive;

        match self {
            Self::Soft => {
                // Soft clipping using tanh for smooth tube-like saturation
                driven.tanh()
            }

            Self::Medium => {
                // Medium clipping using arctan for a balanced distortion
                driven.atan() * (2.0 / PI)
            }

            Self::Hard => {
                // Hard clipping with sharp cutoff
                driven.clamp(-1.0, 1.0)
            }

            Self::Asymmetric => {
                // Asymmetric clipping to model even harmonics from tubes
                // Positive: tanh saturation. Negative: softer x/(1+|x|) blend
                // for bounded output with even harmonic generation.
                if driven >= 0.0 {
                    driven.tanh()
                } else {
                    0.7f32.mul_add(driven.tanh(), 0.3 * (driven / (1.0 + driven.abs())))
                }
            }

            Self::ClassA => {
                // Class A tube preamp behavior
                // Combines soft clipping with subtle wave folding for complex harmonics
                let soft_clip = driven.tanh();
                let fold_amount: f32 = 0.3;
                let folded = if driven.abs() > 1.0 {
                    let fold_factor = 2.0 - driven.abs().min(2.0);
                    soft_clip * fold_factor
                } else {
                    soft_clip
                };

                (1.0 - fold_amount).mul_add(soft_clip, fold_amount * folded)
            }

            Self::Triode => TRIODE_TABLE.process(driven),
        }
    }
}

/// Pre-computed transfer curve for a 12AX7 triode using the Koren model.
///
/// The table is filled at init time from the Koren plate current equation
/// (Norman Koren, "Improved Vacuum Tube Models for SPICE Simulations")
/// and looked up at runtime via cubic Hermite (Catmull-Rom) interpolation.
struct TubeTable {
    table: [f32; Self::SIZE],
    input_min: f32,
    input_max: f32,
    /// The `[-1, 1]` normalisation shifted by the recentre, so not symmetric
    /// (≈ [−0.05, 1.95]); the clamp only trims interpolation overshoot.
    output_min: f32,
    output_max: f32,
}

impl TubeTable {
    const SIZE: usize = 256;
}

impl TubeTable {
    fn new() -> Self {
        // Koren 12AX7 triode parameters:
        const MU: f64 = 100.0; // amplification factor
        const KP: f64 = 600.0; // plate current coefficient
        const KVB: f64 = 300.0; // knee voltage coefficient
        const KG1: f64 = 1060.0; // grid current scaling
        const EX: f64 = 1.4; // plate current exponent
        const VP: f64 = 250.0; // plate voltage (operating point)
        const VG_SCALE: f64 = 4.0; // maps normalized input to grid voltage range

        let input_min: f64 = -10.0;
        let input_max: f64 = 10.0;

        let mut raw = [0.0f64; Self::SIZE];
        for (idx, sample) in raw.iter_mut().enumerate() {
            let t = idx as f64 / (Self::SIZE - 1) as f64;
            let input = t.mul_add(input_max - input_min, input_min);
            let vg = input * VG_SCALE;

            // Koren equation: E1 = (Vp/Kp) * ln(1 + exp(Kp * (1/mu + Vg/sqrt(Kvb + Vp²))))
            let inner = KP * (1.0 / MU + vg / VP.mul_add(VP, KVB).sqrt());
            let inner_clamped = inner.min(80.0);
            let e1 = inner_clamped.exp().ln_1p() * VP / KP;
            let e1_safe = e1.max(0.0);
            // Plate current: Ip = E1^Ex / Kg1
            *sample = e1_safe.powf(EX) / KG1;
        }

        let ip_min = raw.iter().copied().fold(f64::INFINITY, f64::min);
        let ip_max = raw.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let range = ip_max - ip_min;

        let mut table = [0.0f32; Self::SIZE];
        for (i, &ip) in raw.iter().enumerate() {
            table[i] = if range > 0.0 {
                (2.0 * (ip - ip_min) / range - 1.0) as f32
            } else {
                0.0
            };
        }

        let input_min = input_min as f32;
        let input_max = input_max as f32;

        // Recentre so f(0) = 0 (interpolator weights sum to 1, so this shifts the
        // whole curve). No rescale: the AC swing, and so the loudness, is unchanged.
        let idle = Self::interpolate(&table, input_min, input_max, 0.0);
        for v in &mut table {
            *v -= idle;
        }

        Self {
            table,
            input_min,
            input_max,
            output_min: -1.0 - idle,
            output_max: 1.0 - idle,
        }
    }

    /// Catmull-Rom lookup over `table`, which spans `[input_min, input_max]`.
    #[inline]
    fn interpolate(table: &[f32; Self::SIZE], input_min: f32, input_max: f32, input: f32) -> f32 {
        let clamped = input.clamp(input_min, input_max);
        let normalized = (clamped - input_min) / (input_max - input_min);
        let index_f = normalized * (Self::SIZE - 1) as f32;
        let idx = (index_f as usize).min(Self::SIZE - 2);
        let frac = index_f - idx as f32;

        let p0 = table[idx.saturating_sub(1)];
        let p1 = table[idx];
        let p2 = table[(idx + 1).min(Self::SIZE - 1)];
        let p3 = table[(idx + 2).min(Self::SIZE - 1)];

        let coeff_a = (-0.5f32).mul_add(p0, 1.5 * p1) + (-1.5f32).mul_add(p2, 0.5 * p3);
        let coeff_b = 2.5f32.mul_add(-p1, p0) + 2.0f32.mul_add(p2, -0.5 * p3);
        let coeff_c = (-0.5f32).mul_add(p0, 0.5 * p2);

        coeff_a
            .mul_add(frac, coeff_b)
            .mul_add(frac, coeff_c)
            .mul_add(frac, p1)
    }

    #[inline]
    fn process(&self, input: f32) -> f32 {
        Self::interpolate(&self.table, self.input_min, self.input_max, input)
            .clamp(self.output_min, self.output_max)
    }
}

static TRIODE_TABLE: LazyLock<TubeTable> = LazyLock::new(TubeTable::new);

/// Force initialization of the triode lookup table.
/// Call during app startup to avoid lazy init on the RT audio thread.
pub fn init() {
    LazyLock::force(&TRIODE_TABLE);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Triode output must stay inside its (recentred, asymmetric) range.
    fn in_triode_range(output: f32) -> bool {
        (TRIODE_TABLE.output_min - 1e-6..=TRIODE_TABLE.output_max + 1e-6).contains(&output)
    }

    #[test]
    fn test_triode_zero_input() {
        let output = ClipperType::Triode.process(0.0, 1.0);
        assert!(
            output.is_finite() && in_triode_range(output),
            "expected finite bounded output for zero input, got {output}"
        );
    }

    #[test]
    fn test_triode_bounded_output() {
        for drive in [1.0, 3.0, 5.0, 10.0] {
            for i in -20..=20 {
                let input = i as f32 * 0.1;
                let output = ClipperType::Triode.process(input, drive);
                assert!(
                    in_triode_range(output),
                    "output {output} out of bounds for input={input}, drive={drive}"
                );
            }
        }
    }

    #[test]
    fn test_triode_asymmetric() {
        let pos = ClipperType::Triode.process(0.5, 1.0);
        let neg = ClipperType::Triode.process(-0.5, 1.0);
        assert!(
            (pos.abs() - neg.abs()).abs() > 1e-6,
            "expected asymmetric response, got pos={pos}, neg={neg}"
        );
    }

    #[test]
    fn test_triode_monotonic() {
        let mut prev = ClipperType::Triode.process(-2.0, 1.0);
        for i in -19..=20 {
            let input = i as f32 * 0.1;
            let output = ClipperType::Triode.process(input, 1.0);
            assert!(
                output >= prev - 1e-6,
                "non-monotonic at input={input}: prev={prev}, current={output}"
            );
            prev = output;
        }
    }

    /// A12: zero in must be zero out, or the preamp's DC blocker passes a step.
    #[test]
    fn test_triode_zero_maps_to_zero() {
        for drive in [0.5, 1.0, 4.0, 10.0] {
            let output = ClipperType::Triode.process(0.0, drive);
            assert!(output.abs() <= 1e-6, "f(0) = {output} at drive={drive}");
        }
    }

    #[test]
    fn test_triode_table_monotonic() {
        for (i, pair) in TRIODE_TABLE.table.windows(2).enumerate() {
            assert!(
                pair[1] >= pair[0],
                "table falls at {i}: {} -> {}",
                pair[0],
                pair[1]
            );
        }
    }

    /// The recentre is a pure shift: the table still spans 2.0 (the old
    /// `[-1, 1]` normalisation), so the AC swing and loudness are unchanged.
    #[test]
    fn test_triode_recentre_keeps_swing() {
        let table = &TRIODE_TABLE.table;
        let min = table.iter().copied().fold(f32::INFINITY, f32::min);
        let max = table.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (max - min - 2.0).abs() < 1e-5,
            "table should span 2.0, got min={min} max={max}"
        );
        assert!(min < 0.0 && max > 0.0, "zero must sit inside the curve");
        for i in -2000..=2000 {
            let input = i as f32 * 0.006;
            let output = ClipperType::Triode.process(input, 1.0);
            assert!(
                in_triode_range(output),
                "f({input}) = {output} out of range"
            );
        }
    }

    #[test]
    fn test_asymmetric_bounded_output() {
        // TUBE-3: Asymmetric clipper must be bounded for all inputs
        for drive in [1.0, 5.0, 10.0, 20.0] {
            for i in -100..=100 {
                let input = i as f32 * 0.1;
                let output = ClipperType::Asymmetric.process(input, drive);
                assert!(
                    (-1.05..=1.05).contains(&output),
                    "Asymmetric output {output} out of bounds for input={input}, drive={drive}"
                );
            }
        }
    }

    #[test]
    fn test_asymmetric_preserves_asymmetry() {
        let pos = ClipperType::Asymmetric.process(0.5, 3.0);
        let neg = ClipperType::Asymmetric.process(-0.5, 3.0);
        assert!(
            (pos.abs() - neg.abs()).abs() > 0.01,
            "Asymmetric clipper should produce different magnitudes for +/- input, pos={pos}, neg={neg}"
        );
    }

    #[test]
    fn test_all_clippers_bounded() {
        let types = [
            ClipperType::Soft,
            ClipperType::Medium,
            ClipperType::Hard,
            ClipperType::Asymmetric,
            ClipperType::ClassA,
            ClipperType::Triode,
        ];
        for clipper in &types {
            for drive in [1.0, 5.0, 10.0, 20.0] {
                for i in -50..=50 {
                    let input = i as f32 * 0.2;
                    let output = clipper.process(input, drive);
                    // Triode is recentred, so its positive side reaches ≈ 1.95.
                    let bound = if *clipper == ClipperType::Triode {
                        -1.5..=2.0
                    } else {
                        -1.5..=1.5
                    };
                    assert!(
                        bound.contains(&output),
                        "{clipper:?} output {output} out of bounds for input={input}, drive={drive}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_triode_monotonic_extended_range() {
        // TUBE-4: Monotonic across full [-10, 10] range
        let mut prev = ClipperType::Triode.process(-10.0, 1.0);
        let steps = 2000;
        for i in 1..=steps {
            let input = 20.0f32.mul_add(i as f32 / steps as f32, -10.0);
            let output = ClipperType::Triode.process(input, 1.0);
            assert!(
                output >= prev - 1e-5,
                "non-monotonic at input={input}: prev={prev}, current={output}"
            );
            prev = output;
        }
    }

    #[test]
    fn test_triode_no_hard_clip_at_boundary() {
        // TUBE-4: Derivative must be non-zero at +5.0 (old boundary in active region)
        // At -5.0 the tube is in cutoff so the derivative is physically zero.
        // Use central finite difference: (f(x+h) - f(x-h)) / 2h
        let h = 0.01_f32;
        let boundary = 5.0_f32;
        let y_plus = ClipperType::Triode.process(boundary + h, 1.0);
        let y_minus = ClipperType::Triode.process(boundary - h, 1.0);
        let derivative = (y_plus - y_minus) / (2.0 * h);
        assert!(
            derivative.abs() > 1e-4,
            "derivative at old boundary {boundary} should be non-zero, got {derivative}"
        );
    }

    #[test]
    fn test_triode_bounded_extended() {
        // TUBE-4: Output bounded for inputs beyond old ±5.0 range
        for input in [-9.0_f32, -7.0, -5.5, 5.5, 7.0, 9.0] {
            let output = ClipperType::Triode.process(input, 1.0);
            assert!(
                in_triode_range(output),
                "output {output} out of bounds for input={input}"
            );
        }
    }
}
