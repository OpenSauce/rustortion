#![allow(clippy::pedantic, clippy::nursery)]

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use rustortion_core::audio::denormals::enable_flush_to_zero;
use rustortion_core::audio::pitch_shifter::PitchShifter;
use std::hint::black_box;

/// One hop of the shifter (FFT_SIZE / 4), so every iteration runs exactly one frame.
const HOP: usize = 512;

fn white_noise(len: usize) -> Vec<f32> {
    let mut seed = 0x1234_5678_u32;
    (0..len)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
        })
        .collect()
}

fn bench_pitch_shifter(c: &mut Criterion) {
    enable_flush_to_zero();

    let mut group = c.benchmark_group("Pitch Shifter -1 st");
    group.throughput(Throughput::Elements(HOP as u64));

    for &block_size in &[64_usize, 512] {
        group.bench_with_input(
            BenchmarkId::new("block", block_size),
            &block_size,
            |b, &block_size| {
                let mut shifter = PitchShifter::new(-1.0);
                // Warm up past the first frame so steady-state phase accumulation is measured.
                let mut warm = white_noise(8 * HOP);
                shifter.process_block(&mut warm);

                let input = white_noise(HOP);
                let mut buf = input.clone();
                b.iter(|| {
                    buf.copy_from_slice(&input);
                    for block in buf.chunks_mut(block_size) {
                        shifter.process_block(black_box(block));
                    }
                    black_box(&buf);
                });
            },
        );
    }

    group.finish();
}

criterion_group!(benches, bench_pitch_shifter);
criterion_main!(benches);
