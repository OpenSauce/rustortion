#![allow(clippy::pedantic, clippy::nursery)]

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use rustortion_core::ir::loader::IrLoader;
use std::hint::black_box;

const TARGET_RATE: usize = 48_000;

/// A long room IR: `seconds` of noise (fixed seed) decaying with a 1 s time constant,
/// encoded as a 32-bit float WAV.
fn room_ir_wav(sample_rate: u32, seconds: u32) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut cursor = std::io::Cursor::new(Vec::new());
    let mut writer = hound::WavWriter::new(&mut cursor, spec).unwrap();
    let mut seed = 0x2545_f491_u32;
    for n in 0..sample_rate * seconds {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (seed >> 8) as f32 / (1 << 23) as f32 - 1.0;
        writer
            .write_sample(noise * (-(n as f32) / sample_rate as f32).exp())
            .unwrap();
    }
    writer.finalize().unwrap();
    cursor.into_inner()
}

pub fn long_ir_load_benchmark(c: &mut Criterion) {
    let dir = tempfile::TempDir::new().unwrap();
    let loader = IrLoader::new(dir.path(), TARGET_RATE).unwrap();

    let mut group = c.benchmark_group("IR load, 5 s source to 48 kHz");
    group.sample_size(20);
    for source_rate in [44_100, 96_000] {
        let wav = room_ir_wav(source_rate, 5);
        group.bench_with_input(
            BenchmarkId::from_parameter(format!("{source_rate} Hz")),
            &wav,
            |b, wav| b.iter(|| loader.load_ir_from_bytes(black_box(wav)).unwrap()),
        );
    }
    group.finish();
}

criterion_group!(benches, long_ir_load_benchmark);
criterion_main!(benches);
