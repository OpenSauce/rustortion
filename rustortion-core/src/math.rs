//! Multiply-add for the audio path that never becomes a libm call.

/// `self * a + b`. Fused on aarch64 (native `fmadd`/`fmla`); plain on non-aarch64 targets,
/// where baseline x86-64 has no FMA and `mul_add` compiles to an `fmaf`/`fma` libcall.
pub trait MulAdd: Copy {
    fn madd(self, a: Self, b: Self) -> Self;
}

macro_rules! impl_mul_add {
    ($($t:ty),*) => {$(
        impl MulAdd for $t {
            #[inline(always)]
            #[allow(clippy::suboptimal_flops)]
            fn madd(self, a: Self, b: Self) -> Self {
                #[cfg(target_arch = "aarch64")]
                {
                    self.mul_add(a, b)
                }
                #[cfg(not(target_arch = "aarch64"))]
                {
                    self * a + b
                }
            }
        }
    )*};
}

impl_mul_add!(f32, f64);

#[cfg(test)]
mod tests {
    use super::MulAdd;

    // a*a = 1 + 2^-11 + 2^-24 is a rounding tie in f32: unfused it rounds to 1 + 2^-11,
    // so a*a + c is 0 when unfused and 2^-24 when fused.
    const A: f32 = 1.0 + 1.0 / 4096.0;
    const C: f32 = -(1.0 + 1.0 / 2048.0);

    #[test]
    #[cfg(not(target_arch = "aarch64"))]
    fn madd_is_unfused_off_aarch64() {
        assert_eq!(A.madd(A, C), 0.0);
    }

    #[test]
    #[cfg(target_arch = "aarch64")]
    fn madd_is_fused_on_aarch64() {
        assert_eq!(A.madd(A, C), 1.0 / 16_777_216.0);
    }

    #[test]
    fn madd_f64_matches_mul_then_add() {
        assert_eq!(1.5f64.madd(-2.0, 0.25), -2.75);
    }
}
