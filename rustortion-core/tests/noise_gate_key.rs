#![allow(clippy::float_cmp, clippy::cast_precision_loss)]

//! NG-6 test 10: a keyed gate after a −40 dB level opens on the chain's input at 16x, where the
//! engine hands the chain 1024-sample blocks (64-frame chunks × 16), crossing the 512-sample key.

use rustortion_core::amp::chain::AmplifierChain;
use rustortion_core::amp::stages::Stage;
use rustortion_core::amp::stages::level::LevelStage;
use rustortion_core::amp::stages::noise_gate::{MUTE_DB, NoiseGateStage};
use rustortion_core::audio::engine::Engine;

const SR: usize = 48_000;
const BLOCK: usize = 128;
const FACTOR: f64 = 16.0;

fn run(keyed: bool) -> Vec<f32> {
    let (mut engine, handle, _rx) = Engine::new_for_plugin(SR, BLOCK, None, FACTOR).unwrap();
    // Stages run at the oversampled rate, as `to_runtime` builds them.
    let mut gate = NoiseGateStage::new(-30.0, MUTE_DB, 0.5, 10.0, 100.0, (SR * 16) as f32);
    gate.set_parameter("key_from_input", if keyed { 1.0 } else { 0.0 })
        .unwrap();
    let mut chain = AmplifierChain::new();
    chain.add_stage(Box::new(LevelStage::new(0.01)));
    chain.add_stage(Box::new(gate));
    handle.set_amp_chain(chain);

    // 1 kHz at 0.1 peak for 0.5 s.
    let total = SR / 2;
    let input: Vec<f32> = (0..total)
        .map(|i| 0.1 * (std::f32::consts::TAU * 1000.0 * i as f32 / SR as f32).sin())
        .collect();
    let mut out = vec![0.0_f32; total];
    for (i, o) in input.chunks(BLOCK).zip(out.chunks_mut(BLOCK)) {
        engine.process(i, o).unwrap();
    }
    out
}

#[test]
fn keyed_gate_at_16x_opens_on_the_di() {
    let out = run(true);
    let tail = &out[out.len() - 4096..];
    let rms = (tail.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / tail.len() as f64).sqrt();
    let db = 20.0 * rms.log10();
    // 0.1 · 0.01 / √2 = 7.07e-4 → −63.0 dBFS.
    assert!((db + 63.0).abs() < 0.5, "keyed RMS {db} dBFS");

    let peak = run(false).iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
    assert_eq!(peak, 0.0, "unkeyed gate should stay muted");
}
