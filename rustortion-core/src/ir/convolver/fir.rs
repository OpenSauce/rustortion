use crate::math::MulAdd;
use anyhow::Result;

/// Independent partial sums in the dot product, so LLVM can vectorise it (SSE2 on
/// baseline x86-64, NEON on aarch64) instead of chaining every add.
const LANES: usize = 16;

/// Time-domain FIR convolver.
///
/// The input history is mirrored (each sample written twice, `taps` apart), so the
/// newest `taps` inputs are one contiguous slice and each output is a dot product.
pub struct FirConvolver {
    /// IR reversed (oldest tap first), front-padded with zeros to a multiple of `LANES`.
    taps: Vec<f32>,
    /// Mirrored history, `2 * taps.len()` long.
    history: Vec<f32>,
    /// Next write slot in the first half of `history`.
    write_pos: usize,
    /// Loaded IR length before padding.
    ir_len: usize,
    /// Maximum IR length this convolver supports
    max_length: usize,
}

impl FirConvolver {
    pub const fn new(max_length: usize) -> Self {
        Self {
            taps: Vec::new(),
            history: Vec::new(),
            write_pos: 0,
            ir_len: 0,
            max_length,
        }
    }

    pub fn set_ir(&mut self, ir: &[f32]) -> Result<()> {
        super::ensure_finite(ir)?;
        let ir = &ir[..ir.len().min(self.max_length)];
        let padded = ir.len().div_ceil(LANES) * LANES;

        let mut taps = vec![0.0; padded];
        for (dst, &h) in taps.iter_mut().rev().zip(ir) {
            *dst = h;
        }
        self.taps = taps;
        self.history = vec![0.0; 2 * padded];
        self.write_pos = 0;
        self.ir_len = ir.len();

        Ok(())
    }

    #[inline]
    pub fn process_sample(&mut self, input: f32) -> f32 {
        let len = self.taps.len();
        if len == 0 {
            return input;
        }

        self.history[self.write_pos] = input;
        self.history[self.write_pos + len] = input;
        // Oldest..newest input, in the same order as `taps`.
        let start = self.write_pos + 1;
        let output = dot(&self.taps, &self.history[start..start + len]);
        self.write_pos = if start == len { 0 } else { start };

        output
    }

    pub fn process_block(&mut self, samples: &mut [f32]) {
        for sample in samples.iter_mut() {
            *sample = self.process_sample(*sample);
        }
    }

    /// Drops the loaded IR entirely, leaving the convolver in a pass-through
    /// state.
    ///
    /// RT-safe: `Vec::clear` keeps the allocation and `f32` has no destructor,
    /// so nothing is freed here.
    pub fn clear_ir(&mut self) {
        self.taps.clear();
        self.ir_len = 0;
        self.reset();
    }

    /// Whether an IR is currently loaded.
    pub const fn has_ir(&self) -> bool {
        self.ir_len != 0
    }

    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.write_pos = 0;
    }

    /// Returns the current IR length
    pub const fn ir_length(&self) -> usize {
        self.ir_len
    }
}

/// `sum(a[i] * b[i])` over equal-length slices whose length is a multiple of `LANES`.
#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let (a, _) = a.as_chunks::<LANES>();
    let (b, _) = b.as_chunks::<LANES>();
    let mut acc = [0.0f32; LANES];
    for (x, y) in a.iter().zip(b) {
        for ((s, &x), &y) in acc.iter_mut().zip(x).zip(y) {
            *s = x.madd(y, *s);
        }
    }
    // A sequential final sum keeps NEON at full 4-lane width (a pairwise tree drops it to 2).
    acc.iter().sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic uniform noise in [-1, 1) (xorshift32).
    fn noise(seed: u32, n: usize) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s >> 8) as f32 / (1u32 << 23) as f32 - 1.0
            })
            .collect()
    }

    /// Direct-form convolution in f64: y[n] = sum_k h[k] x[n-k]. Also returns
    /// sum_k |h[k] x[n-k]|, the scale f32 rounding error is relative to.
    fn reference(ir: &[f32], input: &[f32]) -> Vec<(f64, f64)> {
        (0..input.len())
            .map(|n| {
                let (mut y, mut l1) = (0.0f64, 0.0f64);
                for (k, &h) in ir.iter().enumerate().take(n + 1) {
                    let t = f64::from(h) * f64::from(input[n - k]);
                    y += t;
                    l1 += t.abs();
                }
                (y, l1)
            })
            .collect()
    }

    /// Run `input` through a fresh convolver in uneven blocks and check every
    /// output sample against the f64 reference.
    fn assert_matches_reference(max_len: usize, ir: &[f32], input: &[f32]) {
        let mut conv = FirConvolver::new(max_len);
        conv.set_ir(ir).unwrap();
        let mut out = input.to_vec();
        let mut start = 0;
        for size in [1, 7, 128, 64, 3, 256].iter().cycle() {
            if start >= out.len() {
                break;
            }
            let end = (start + size).min(out.len());
            conv.process_block(&mut out[start..end]);
            start = end;
        }
        let used = &ir[..ir.len().min(max_len)];
        for (n, (&got, (want, l1))) in out.iter().zip(reference(used, input)).enumerate() {
            let err = (f64::from(got) - want).abs();
            assert!(
                err <= 1e-6f64.mul_add(l1, 1e-9),
                "ir len {} sample {n}: got {got}, want {want}, err {err:e}, l1 {l1}",
                used.len()
            );
        }
    }

    #[test]
    fn matches_naive_convolution_for_random_irs() {
        // Lengths around the accumulator width and the shipped 50 ms / 48 kHz cab.
        for (i, &len) in [1usize, 5, 15, 16, 17, 100, 1000, 2400].iter().enumerate() {
            let ir = noise(0x9E37_79B9 ^ i as u32, len);
            let input = noise(0x1234_5678 + i as u32, 3 * len + 500);
            assert_matches_reference(4800, &ir, &input);
        }
    }

    #[test]
    fn truncated_ir_matches_naive_convolution_of_its_head() {
        let ir = noise(42, 500);
        let input = noise(7, 1200);
        assert_matches_reference(100, &ir, &input);
    }

    #[test]
    fn clear_then_reload_matches_naive_convolution() {
        let mut conv = FirConvolver::new(4800);
        conv.set_ir(&noise(1, 2400)).unwrap();
        let mut warm = noise(2, 700);
        conv.process_block(&mut warm);

        conv.clear_ir();
        assert!(!conv.has_ir());
        let mut pass = [0.25f32, -0.5, 1.0];
        conv.process_block(&mut pass);
        assert_eq!(pass, [0.25, -0.5, 1.0]);

        let ir = noise(3, 333);
        let input = noise(4, 900);
        conv.set_ir(&ir).unwrap();
        let mut out = input.clone();
        conv.process_block(&mut out);
        for (&got, (want, l1)) in out.iter().zip(reference(&ir, &input)) {
            assert!((f64::from(got) - want).abs() <= 1e-6f64.mul_add(l1, 1e-9));
        }
    }

    #[test]
    fn set_ir_over_a_loaded_ir_of_another_length_matches_naive_convolution() {
        // No clear_ir in between: shrink, then grow, with history from the previous IR.
        let mut conv = FirConvolver::new(4800);
        conv.set_ir(&noise(5, 1000)).unwrap();
        for (i, &len) in [37usize, 2400].iter().enumerate() {
            let mut warm = noise(6 + i as u32, 1500);
            conv.process_block(&mut warm);

            let ir = noise(10 + i as u32, len);
            let input = noise(20 + i as u32, len + 600);
            conv.set_ir(&ir).unwrap();
            assert_eq!(conv.ir_length(), len);
            let mut out = input.clone();
            conv.process_block(&mut out);
            for (n, (&got, (want, l1))) in out.iter().zip(reference(&ir, &input)).enumerate() {
                let err = (f64::from(got) - want).abs();
                assert!(
                    err <= 1e-6f64.mul_add(l1, 1e-9),
                    "len {len} sample {n}: got {got}, want {want}"
                );
            }
        }
    }

    #[test]
    fn test_fir_impulse_response() {
        // Test with a simple IR: [1.0, 0.5, 0.25]
        let mut conv = FirConvolver::new(1024);
        conv.set_ir(&[1.0, 0.5, 0.25]).unwrap();

        // Feed an impulse (1.0 followed by zeros)
        let y0 = conv.process_sample(1.0);
        let y1 = conv.process_sample(0.0);
        let y2 = conv.process_sample(0.0);
        let y3 = conv.process_sample(0.0);

        // Output should be the IR itself
        assert!((y0 - 1.0).abs() < 1e-6);
        assert!((y1 - 0.5).abs() < 1e-6);
        assert!((y2 - 0.25).abs() < 1e-6);
        assert!((y3 - 0.0).abs() < 1e-6);
    }

    #[test]
    fn test_fir_truncation() {
        let mut conv = FirConvolver::new(100);
        let long_ir: Vec<f32> = (0..500).map(|i| i as f32 * 0.001).collect();

        conv.set_ir(&long_ir).unwrap();

        assert_eq!(conv.ir_length(), 100);
    }

    #[test]
    fn test_fir_reset() {
        let mut conv = FirConvolver::new(1024);
        conv.set_ir(&[1.0, 0.5, 0.25]).unwrap();

        // Process some samples
        conv.process_sample(1.0);
        conv.process_sample(0.5);

        // Reset
        conv.reset();

        // After reset, processing zero should output zero
        let y = conv.process_sample(0.0);
        assert!((y - 0.0).abs() < 1e-6);
    }

    #[test]
    fn test_fir_block_processing() {
        let mut conv = FirConvolver::new(1024);
        conv.set_ir(&[1.0, 0.5]).unwrap();

        let mut block = [1.0, 0.0, 0.0, 0.0];
        conv.process_block(&mut block);

        assert!((block[0] - 1.0).abs() < 1e-6);
        assert!((block[1] - 0.5).abs() < 1e-6);
        assert!((block[2] - 0.0).abs() < 1e-6);
    }
}
