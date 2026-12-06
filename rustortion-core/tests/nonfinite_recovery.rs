#![allow(clippy::pedantic, clippy::nursery)]

//! A32: one non-finite sample, from the host or from inside the chain, must not
//! silence the engine for good. It has to recover within two blocks.

use rustortion_core::amp::chain::AmplifierChain;
use rustortion_core::amp::stages::Stage;
use rustortion_core::amp::stages::clipper::ClipperType;
use rustortion_core::amp::stages::delay::DelayStage;
use rustortion_core::amp::stages::filter::{FilterStage, FilterType};
use rustortion_core::amp::stages::preamp::PreampStage;
use rustortion_core::amp::stages::reverb::ReverbStage;
use rustortion_core::audio::engine::{Engine, EngineHandle, PITCH_SHIFTER_LATENCY_FRAMES};
use rustortion_core::audio::rt_drop::RtDropReceiver;
use rustortion_core::audio::samplers::Samplers;
use rustortion_core::ir::cabinet::{ConvolverType, DEFAULT_MAX_IR_MS, IrCabinet};
use rustortion_core::ir::convolver::Convolver;

const SR: usize = 48_000;
const SR_F32: f32 = 48_000.0;
const BLOCK: usize = 128;
const WARMUP_BLOCKS: usize = 4;

/// Passthrough that emits a single NaN on its `fire_at`-th sample. Reset does
/// not re-arm it, so recovery is not undone by the reset it triggers.
struct NanOnce {
    count: usize,
    fire_at: usize,
}

impl Stage for NanOnce {
    fn process(&mut self, input: f32) -> f32 {
        let fire = self.count == self.fire_at;
        self.count += 1;
        if fire { f32::NAN } else { input }
    }

    fn reset(&mut self) {}

    fn set_parameter(&mut self, _: &str, _: f32) -> Result<(), &'static str> {
        Err("no parameters")
    }

    fn get_parameter(&self, _: &str) -> Result<f32, &'static str> {
        Err("no parameters")
    }
}

fn sine_block(block: usize) -> Vec<f32> {
    (0..BLOCK)
        .map(|i| {
            let n = (block * BLOCK + i) as f32;
            0.25 * (std::f32::consts::TAU * 220.0 * n / SR_F32).sin()
        })
        .collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
}

/// Plugin engine with input filters and a chain whose stages all hold state
/// (filter memory, DC blockers, delay line, reverb tanks), warmed up on a sine.
/// Returns the RMS of the last warm-up block as the "normal" level.
fn stateful_engine(head: Option<Box<dyn Stage>>) -> (Engine, EngineHandle, RtDropReceiver, f32) {
    stateful_engine_with(head, Oversampling::Off, 0, WARMUP_BLOCKS)
}

/// Which of the engine's three oversampling paths to drive (all at 4x).
#[derive(Clone, Copy, Debug)]
enum Oversampling {
    Off,
    /// Plugin samplers, whole chunks straight through.
    FastPath,
    /// Plugin samplers with the FIFO engaged.
    Fifo,
    /// Standalone fixed-block samplers.
    FixedBlock,
}

fn stateful_engine_with(
    head: Option<Box<dyn Stage>>,
    oversampling: Oversampling,
    pitch_shift: i32,
    warmup_blocks: usize,
) -> (Engine, EngineHandle, RtDropReceiver, f32) {
    let factor = if matches!(oversampling, Oversampling::Off) {
        1.0
    } else {
        4.0
    };
    let (mut engine, handle, rx) =
        Engine::new_for_plugin(SR, BLOCK, None, factor).expect("engine should construct");
    match oversampling {
        Oversampling::Fifo => engine.engage_fifo(),
        Oversampling::FixedBlock => {
            handle.set_samplers(Samplers::new(BLOCK, factor, SR).expect("samplers"));
        }
        Oversampling::Off | Oversampling::FastPath => {}
    }

    let mut chain = AmplifierChain::new();
    if let Some(stage) = head {
        chain.add_stage(stage);
    }
    chain.add_stage(Box::new(PreampStage::new(
        3.0,
        0.0,
        ClipperType::Soft,
        SR_F32,
    )));
    chain.add_stage(Box::new(DelayStage::new(120.0, 0.5, 0.4, SR_F32)));
    chain.add_stage(Box::new(ReverbStage::new(0.6, 0.4, 0.3, SR_F32)));
    handle.set_amp_chain(chain);
    handle.set_input_filters(
        Some(Box::new(FilterStage::new(
            FilterType::Highpass,
            80.0,
            SR_F32,
        ))),
        Some(Box::new(FilterStage::new(
            FilterType::Lowpass,
            8_000.0,
            SR_F32,
        ))),
    );
    if pitch_shift != 0 {
        handle.set_pitch_shift(pitch_shift);
    }

    let mut output = vec![0.0_f32; BLOCK];
    for block in 0..warmup_blocks {
        engine.process(&sine_block(block), &mut output).unwrap();
    }
    let reference = rms(&output);
    assert!(reference > 0.01, "warm-up produced no signal ({reference})");
    (engine, handle, rx, reference)
}

/// Process `count` sine blocks starting at `first`; returns each block's RMS.
fn run_blocks(engine: &mut Engine, first: usize, count: usize) -> Vec<f32> {
    let mut output = vec![0.0_f32; BLOCK];
    (first..first + count)
        .map(|block| {
            engine.process(&sine_block(block), &mut output).unwrap();
            assert!(
                output.iter().all(|s| s.is_finite()),
                "block {block} reached the output non-finite"
            );
            rms(&output)
        })
        .collect()
}

fn assert_recovered(levels: &[f32], reference: f32, what: &str) {
    // Blocks 1 and 2 after the bad one, and every block after that.
    for (i, &level) in levels.iter().enumerate().skip(1) {
        assert!(
            level > 0.1 * reference,
            "{what}: block {i} after the bad one is silent (rms {level}, normal {reference}); levels {levels:?}"
        );
    }
}

#[test]
fn nan_in_the_input_does_not_silence_the_engine() {
    let (mut engine, _handle, _rx, reference) = stateful_engine(None);

    let mut bad = sine_block(WARMUP_BLOCKS);
    bad[7] = f32::NAN;
    bad[50] = f32::INFINITY;
    let mut output = vec![0.0_f32; BLOCK];
    engine.process(&bad, &mut output).unwrap();
    assert!(output.iter().all(|s| s.is_finite()));
    let bad_level = rms(&output);

    let mut levels = vec![bad_level];
    levels.extend(run_blocks(&mut engine, WARMUP_BLOCKS + 1, 8));
    println!("input NaN: normal {reference}, levels from the bad block on {levels:?}");
    assert_recovered(&levels, reference, "input NaN");
}

#[test]
fn nan_inside_the_chain_does_not_silence_the_engine() {
    // Fires mid-way through the first block after warm-up, behind the input sanitiser.
    let nan = NanOnce {
        count: 0,
        fire_at: WARMUP_BLOCKS * BLOCK + 40,
    };
    let (mut engine, _handle, _rx, reference) = stateful_engine(Some(Box::new(nan)));
    assert!(
        !engine.take_nonfinite_seen(),
        "nothing fired during warm-up"
    );

    let levels = run_blocks(&mut engine, WARMUP_BLOCKS, 9);
    println!("chain NaN: normal {reference}, levels from the bad block on {levels:?}");
    assert!(
        engine.take_nonfinite_seen(),
        "the post-chain guard should flag the chain NaN"
    );
    assert_recovered(&levels, reference, "chain NaN");
}

/// The pitch shifter drops NaN bins, so a chain NaN never reaches the master
/// bus behind it; the guard after the chain has to catch it.
#[test]
fn nan_inside_the_chain_recovers_with_pitch_shift_on() {
    // Long enough to fill the shifter's 2048-frame latency before measuring.
    const WARMUP: usize = 40;
    let latency_blocks = PITCH_SHIFTER_LATENCY_FRAMES.div_ceil(BLOCK);
    let nan = NanOnce {
        count: 0,
        fire_at: WARMUP * BLOCK + 40,
    };
    let (mut engine, _handle, _rx, reference) =
        stateful_engine_with(Some(Box::new(nan)), Oversampling::Off, 7, WARMUP);

    let levels = run_blocks(&mut engine, WARMUP, latency_blocks + 12);
    println!(
        "chain NaN + pitch shift: normal {reference}, levels from the bad block on {levels:?}"
    );
    assert!(engine.take_nonfinite_seen(), "the NaN should be flagged");
    // A reset empties the shifter, so allow its latency, then two blocks.
    assert_recovered(
        &levels[latency_blocks..],
        reference,
        "chain NaN + pitch shift",
    );
}

/// Oversampled, a chain NaN reached rubato's FFT downsampler, which panics on
/// it. Covers all three oversampled paths.
#[test]
fn nan_inside_the_oversampled_chain_neither_panics_nor_silences() {
    for oversampling in [
        Oversampling::FastPath,
        Oversampling::Fifo,
        Oversampling::FixedBlock,
    ] {
        // The FIFO path adds a few blocks of prefill latency; warm up past it.
        const WARMUP: usize = 16;
        let nan = NanOnce {
            count: 0,
            // Counted at the oversampled rate.
            fire_at: (WARMUP * BLOCK + 40) * 4,
        };
        let (mut engine, _handle, _rx, reference) =
            stateful_engine_with(Some(Box::new(nan)), oversampling, 0, WARMUP);

        let levels = run_blocks(&mut engine, WARMUP, 12);
        println!(
            "chain NaN, {oversampling:?}: normal {reference}, levels from the bad block on {levels:?}"
        );
        assert!(
            engine.take_nonfinite_seen(),
            "the NaN should be flagged ({oversampling:?})"
        );
        // The FIFO reprimes its prefill on reset, so allow that latency too.
        let settle = engine.latency_frames().div_ceil(BLOCK);
        assert_recovered(&levels[settle..], reference, "oversampled chain NaN");
    }
}

/// The master-bus guard is the only one behind the pitch shifter and the cab.
/// A NaN IR gain (`clamp` passes NaN through) makes the cab emit NaN there.
#[test]
fn nan_from_the_cab_is_caught_on_the_master_bus() {
    let mut convolver = Convolver::new_fir((SR * DEFAULT_MAX_IR_MS) / 1000);
    let ir: Vec<f32> = (0..64).map(|i| (-(i as f32) / 16.0).exp() * 0.5).collect();
    convolver.set_ir(&ir).unwrap();
    let mut cabinet = IrCabinet::new(ConvolverType::Fir, (SR * DEFAULT_MAX_IR_MS) / 1000);
    cabinet.set_convolver(convolver);
    let (mut engine, handle, _rx) =
        Engine::new_for_plugin(SR, BLOCK, Some(cabinet), 1.0).expect("engine should construct");

    let mut output = vec![0.0_f32; BLOCK];
    for block in 0..WARMUP_BLOCKS {
        engine.process(&sine_block(block), &mut output).unwrap();
    }
    let reference = rms(&output);
    assert!(reference > 0.01, "warm-up produced no signal ({reference})");
    assert!(!engine.take_nonfinite_seen());

    handle.set_ir_gain(f32::NAN);
    engine
        .process(&sine_block(WARMUP_BLOCKS), &mut output)
        .unwrap();
    assert!(
        output.iter().all(|s| s.is_finite()),
        "a NaN from the cab reached the output"
    );
    assert!(
        engine.take_nonfinite_seen(),
        "the master-bus guard should flag the cab NaN"
    );

    handle.set_ir_gain(1.0);
    let levels = run_blocks(&mut engine, WARMUP_BLOCKS + 1, 4);
    println!("cab NaN: normal {reference}, levels after the gain is restored {levels:?}");
    assert!(levels.iter().all(|&l| l > 0.1 * reference), "{levels:?}");
}
