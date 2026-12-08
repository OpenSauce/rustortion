#![allow(clippy::pedantic, clippy::nursery, clippy::type_complexity)]

//! Real-time path allocation audit.
//!
//! Each test exercises a slice of the engine inside `assert_no_alloc(...)` so
//! that any unexpected heap traffic on the audio thread will panic.
//!
//! Tests that legitimately panic from allocations on the hot loop are marked
//! `#[ignore = "FIXME: ..."]` with a `file:line` pointer to the offender so we
//! have a paper trail of every known issue. Setup-time allocation (constructor
//! work that runs *before* the assert scope) is fine and noted in the per-test
//! comment.

use assert_no_alloc::{AllocDisabler, assert_no_alloc, reset_violation_count, violation_count};
use hound::{WavSpec, WavWriter};

use rustortion_core::amp::chain::{AmplifierChain, DEFAULT_CHAIN_CAPACITY};
use rustortion_core::amp::stages::Stage;
use rustortion_core::amp::stages::clipper::ClipperType;
use rustortion_core::amp::stages::compressor::CompressorStage;
use rustortion_core::amp::stages::delay::DelayStage;
use rustortion_core::amp::stages::eq::{EqStage, NUM_BANDS};
use rustortion_core::amp::stages::filter::{FilterStage, FilterType};
use rustortion_core::amp::stages::level::LevelStage;
use rustortion_core::amp::stages::multiband_saturator::MultibandSaturatorStage;
use rustortion_core::amp::stages::noise_gate::NoiseGateStage;
use rustortion_core::amp::stages::poweramp::{PowerAmpStage, PowerAmpType};
use rustortion_core::amp::stages::preamp::PreampStage;
use rustortion_core::amp::stages::reverb::ReverbStage;
use rustortion_core::amp::stages::tonestack::{ToneStackModel, ToneStackStage};
use rustortion_core::amp::stages::tremolo::TremoloStage;
use rustortion_core::audio::engine::{Engine, EngineHandle, EngineMessage, PreparedIr};
use rustortion_core::audio::peak_meter::PeakMeter;
use rustortion_core::audio::rt_drop::{RtDropHandle, RtDropReceiver};
use rustortion_core::audio::samplers::Samplers;
use rustortion_core::audio::stage_meters::STAGE_METER_SLOTS;
use rustortion_core::ir::cabinet::{ConvolverType, DEFAULT_MAX_IR_MS, IrCabinet};
use rustortion_core::ir::convolver::Convolver;
use rustortion_core::ir::loader::IrLoader;
use rustortion_core::metronome::Metronome;
use rustortion_core::tuner::Tuner;

#[global_allocator]
static A: AllocDisabler = AllocDisabler;

const SAMPLE_RATE: usize = 48_000;
const SAMPLE_RATE_F32: f32 = 48_000.0;
const BUFFER_SIZE: usize = 128;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Run `body` inside `assert_no_alloc` and return the number of violations
/// that were recorded. With the `warn_debug` feature on, `assert_no_alloc`
/// counts allocation attempts instead of aborting — so we can panic with a
/// useful message at the test boundary instead of killing the test binary.
///
/// Always check the returned count and panic if non-zero — calling
/// `assert_no_alloc` directly would silently swallow regressions.
fn check_no_alloc<F: FnOnce()>(body: F) -> u32 {
    reset_violation_count();
    assert_no_alloc(body);
    violation_count()
}

/// Run `engine.process()` `iters` times inside an `assert_no_alloc` scope
/// after one warm-up call. Panics if any allocation was observed.
///
/// Tests using this helper should ensure the message channel is fully drained
/// before calling: the warm-up `process()` happens *outside* the assertion,
/// so any allocation triggered while draining a queued `EngineMessage` (e.g.
/// `PitchShifter::new` from `SetPitchShift`) is invisible to the audit. Send
/// such messages inside the asserted scope instead.
fn assert_engine_alloc_free(engine: &mut Engine, input: &[f32], output: &mut [f32], iters: usize) {
    // Warm up once outside the assertion to amortise any first-call setup
    // (also drains any pending crossbeam message — see doc comment above).
    engine.process(input, output).unwrap();

    let violations = check_no_alloc(|| {
        for _ in 0..iters {
            engine.process(input, output).unwrap();
        }
    });
    assert_eq!(
        violations, 0,
        "engine.process() allocated {violations} time(s) on the RT path"
    );
}

/// Build a plugin-style engine plus the standard input/output buffers.
fn plugin_engine(oversample: f64) -> (Engine, EngineHandle, RtDropReceiver) {
    Engine::new_for_plugin(SAMPLE_RATE, BUFFER_SIZE, None, oversample)
        .expect("engine should construct")
}

/// Plugin-style engine with an IR cabinet attached. No peak meter / tuner /
/// metronome / recorder, so the IR convolver is the only thing under test.
fn plugin_engine_with_ir(
    oversample: f64,
    cabinet: IrCabinet,
) -> (Engine, EngineHandle, RtDropReceiver) {
    Engine::new_for_plugin(SAMPLE_RATE, BUFFER_SIZE, Some(cabinet), oversample)
        .expect("engine should construct")
}

/// Build the full standalone-style engine (tuner + peak meter + metronome
/// present, but disabled). Allows exercising every code path that's gated
/// behind `lightweight = false`.
fn full_engine(oversample: f64, ir_cabinet: Option<IrCabinet>) -> (Engine, EngineHandle) {
    let (tuner, _) = Tuner::new(SAMPLE_RATE);
    let (peak_meter, _) = PeakMeter::new(SAMPLE_RATE);
    let samplers = Samplers::new(BUFFER_SIZE, oversample, SAMPLE_RATE).unwrap();
    let metronome = Metronome::new(120.0, SAMPLE_RATE);
    let (engine, handle) = Engine::new(
        tuner,
        samplers,
        ir_cabinet,
        peak_meter,
        metronome,
        RtDropHandle::new().0,
    )
    .unwrap();
    (engine, handle)
}

/// [`full_engine`] with the drop-thread receiver kept, so `retire` succeeds
/// instead of leaking into a disconnected channel.
fn full_engine_with_drop_rx() -> (Engine, EngineHandle, RtDropReceiver) {
    let (tuner, _) = Tuner::new(SAMPLE_RATE);
    let (peak_meter, _) = PeakMeter::new(SAMPLE_RATE);
    let samplers = Samplers::new(BUFFER_SIZE, 1.0, SAMPLE_RATE).unwrap();
    let metronome = Metronome::new(120.0, SAMPLE_RATE);
    let (rt_drop, rt_drop_rx) = RtDropHandle::new();
    let (engine, handle) =
        Engine::new(tuner, samplers, None, peak_meter, metronome, rt_drop).unwrap();
    (engine, handle, rt_drop_rx)
}

fn buffers() -> (Vec<f32>, Vec<f32>) {
    (vec![0.5_f32; BUFFER_SIZE], vec![0.0_f32; BUFFER_SIZE])
}

/// Build an in-memory FIR convolver loaded with a tiny synthetic IR. Avoids
/// touching the filesystem so tests stay hermetic.
fn make_fir_convolver() -> Convolver {
    let max_ir_samples = (SAMPLE_RATE * DEFAULT_MAX_IR_MS) / 1000;
    let mut conv = Convolver::new_fir(max_ir_samples);
    let ir: Vec<f32> = (0..256).map(|i| (-(i as f32) / 64.0).exp() * 0.5).collect();
    conv.set_ir(&ir).unwrap();
    conv
}

fn make_two_stage_convolver() -> Convolver {
    let mut conv = Convolver::new_two_stage();
    let ir: Vec<f32> = (0..2048)
        .map(|i| (-(i as f32) / 256.0).exp() * 0.3)
        .collect();
    conv.set_ir(&ir).unwrap();
    conv
}

/// Materialise a tiny WAV on disk so the loader path can also be exercised.
/// Used by the IR-cabinet tests that validate loading via `IrLoader`.
fn write_test_ir(dir: &std::path::Path, name: &str, length: usize) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    let spec = WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = WavWriter::create(&path, spec).unwrap();
    for i in 0..length {
        let t = i as f32 / SAMPLE_RATE as f32;
        let decay = (-t * 5.0).exp();
        let s = (440.0 * std::f32::consts::TAU * t).sin() * decay;
        writer.write_sample((s * i16::MAX as f32) as i16).unwrap();
    }
    writer.finalize().unwrap();
    path
}

// ---------------------------------------------------------------------------
// Baseline engine tests (kept from the seed file)
// ---------------------------------------------------------------------------

#[test]
fn engine_process_does_not_allocate_with_empty_chain() {
    // Covers: Engine::process with no chain, no IR, no extras.
    let (mut engine, _handle, _rx) = plugin_engine(1.0);
    let (input, mut output) = buffers();
    assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
}

#[test]
fn engine_process_does_not_allocate_with_chain() {
    // Covers: SetAmpChain warm-up + steady-state processing through one stage.
    let (mut engine, handle, _rx) = plugin_engine(1.0);

    let mut chain = AmplifierChain::new();
    chain.add_stage(Box::new(LevelStage::new(0.5)));
    handle.set_amp_chain(chain);

    let (input, mut output) = buffers();
    assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
}

#[test]
fn engine_process_does_not_allocate_with_oversampling() {
    // Covers: rubato FftFixedInOut up/downsampler hot path at 4x.
    let (mut engine, handle, _rx) = plugin_engine(4.0);

    let mut chain = AmplifierChain::new();
    chain.add_stage(Box::new(LevelStage::new(0.5)));
    handle.set_amp_chain(chain);

    let (input, mut output) = buffers();
    assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
}

#[test]
fn engine_process_with_stage_meters_does_not_allocate() {
    // Covers: the per-block publish (take_meter on every stage, packed CAS per reading), the
    // clear on a structural edit, and the clear in Engine::reset, at 1x and through the 4x FIFO.
    for factor in [1.0, 4.0] {
        let (mut engine, handle, _rx) = plugin_engine(factor);
        let meters = engine.stage_meters_handle();
        let rate = SAMPLE_RATE_F32 * factor as f32;
        let mut chain = AmplifierChain::new();
        chain.add_stage(Box::new(LevelStage::new(0.5)));
        chain.add_stage(Box::new(NoiseGateStage::new(
            -40.0, -20.0, 0.5, 10.0, 100.0, rate,
        )));
        chain.add_stage(Box::new(NoiseGateStage::new(
            -40.0, -90.0, 0.5, 10.0, 100.0, rate,
        )));
        chain.set_bypassed(2, true);
        handle.set_amp_chain(chain);

        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        let input: Vec<f32> = (0..BUFFER_SIZE).map(|_| noise()).collect();
        let mut output = vec![0.0_f32; BUFFER_SIZE];
        engine.process(&input, &mut output).unwrap();

        let violations = check_no_alloc(|| {
            for i in 0..50 {
                match i {
                    10 => handle.swap_stages(0, 1),
                    20 => handle.set_stage_bypassed(2, false),
                    _ => {}
                }
                // From block 30, ragged blocks (the FIFO engages at 4x).
                let n = if i < 30 { BUFFER_SIZE } else { 100 };
                engine.process(&input[..n], &mut output[..n]).unwrap();
            }
            engine.reset();
            for _ in 0..8 {
                engine.process(&input[..100], &mut output[..100]).unwrap();
            }
        });
        assert_eq!(
            violations, 0,
            "stage meters at {factor}x allocated {violations} time(s) on the RT path"
        );

        let mut out = [None; STAGE_METER_SLOTS];
        assert!(meters.take_into(&mut out).is_some());
        assert!(
            out[0].is_some() && out[2].is_some(),
            "both gates published: {out:?}"
        );
        assert!(out[1].is_none(), "the level stage has no meter");
    }
}

// ---------------------------------------------------------------------------
// Per-stage tests
// ---------------------------------------------------------------------------

mod stages {
    //! One test per registered stage type. Each adds the stage via
    //! `EngineHandle::add_stage`, drains the message with one warm-up call,
    //! then asserts the hot loop is allocation-free.

    use super::*;

    fn run_with_stage(stage: Box<dyn Stage>) {
        let (mut engine, handle, _rx) = plugin_engine(1.0);
        handle.add_stage(0, stage);
        let (input, mut output) = buffers();
        assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
    }

    #[test]
    fn preamp_stage_does_not_allocate() {
        // Covers: PreampStage process (asym tanh + interstage LP + DC blocker).
        run_with_stage(Box::new(PreampStage::new(
            5.0,
            0.0,
            ClipperType::Soft,
            SAMPLE_RATE_F32,
        )));
    }

    #[test]
    fn compressor_stage_does_not_allocate() {
        // Covers: CompressorStage envelope follower + gain reduction.
        run_with_stage(Box::new(CompressorStage::new(
            1.0,
            50.0,
            -20.0,
            4.0,
            0.0,
            SAMPLE_RATE_F32,
        )));
    }

    #[test]
    fn noise_gate_stage_does_not_allocate() {
        // Covers: NoiseGateStage envelope + gate state smoothing.
        run_with_stage(Box::new(NoiseGateStage::new(
            -30.0,
            -20.0,
            1.0,
            50.0,
            50.0,
            SAMPLE_RATE_F32,
        )));
    }

    #[test]
    fn noise_gate_close_to_mute_and_setters_do_not_allocate() {
        // Covers: gate open → close, the dB ramp and the mute snap, plus "range"/"release"
        // setters (powf/exp) applied on the RT thread from handle_messages.
        let (mut engine, handle, _rx) = plugin_engine(1.0);
        handle.add_stage(
            0,
            Box::new(NoiseGateStage::new(
                -40.0,
                -40.0,
                0.5,
                0.0,
                50.0,
                SAMPLE_RATE_F32,
            )),
        );
        let loud = vec![0.5_f32; BUFFER_SIZE];
        // −80 dB: below the close threshold, but nonzero so a zero output proves mute.
        let quiet = vec![1e-4_f32; BUFFER_SIZE];
        let mut output = vec![0.0_f32; BUFFER_SIZE];
        engine.process(&quiet, &mut output).unwrap();

        let violations = check_no_alloc(|| {
            for _ in 0..16 {
                engine.process(&loud, &mut output).unwrap();
            }
            handle.set_parameter(0, "range", -90.0);
            handle.set_parameter(0, "release", 30.0);
            // ~50 ms detector decay + 30 ms ramp: 80 blocks of 128 at 48 kHz is ~213 ms.
            for _ in 0..80 {
                engine.process(&quiet, &mut output).unwrap();
            }
        });
        assert_eq!(
            violations, 0,
            "gate close/setters allocated {violations} time(s) on the RT path"
        );
        assert!(output.iter().all(|&s| s == 0.0), "gate did not reach mute");
    }

    /// `[Level(0.5), keyed gate]` at the given stage rate.
    fn keyed_gate_chain(stage_rate: f32) -> AmplifierChain {
        let mut gate = NoiseGateStage::new(-30.0, -40.0, 0.5, 10.0, 50.0, stage_rate);
        gate.set_parameter("key_from_input", 1.0).unwrap();
        let mut chain = AmplifierChain::new();
        chain.add_stage(Box::new(LevelStage::new(0.5)));
        chain.add_stage(Box::new(gate));
        chain
    }

    #[test]
    fn keyed_noise_gate_chain_does_not_allocate() {
        // Covers: the chain's keyed chunk loop, directly (600 samples cross the 512 key chunk) and
        // through the engine at 1x and 16x (1024-sample chain calls), with the key toggled live.
        let mut chain = keyed_gate_chain(SAMPLE_RATE_F32);
        let mut block: Vec<f32> = (0..600).map(|i| (i as f32 * 0.07).sin() * 0.5).collect();
        let violations = check_no_alloc(|| {
            for _ in 0..8 {
                chain.process_block(&mut block);
            }
            let _ = chain.set_parameter(1, "key_from_input", 0.0);
            chain.process_block(&mut block);
            let _ = chain.set_parameter(1, "key_from_input", 1.0);
            chain.process_block(&mut block);
        });
        assert_eq!(violations, 0, "keyed chain allocated {violations} time(s)");

        for factor in [1.0, 16.0] {
            let (mut engine, handle, _rx) = plugin_engine(factor);
            handle.set_amp_chain(keyed_gate_chain(SAMPLE_RATE_F32 * factor as f32));
            let (input, mut output) = buffers();
            engine.process(&input, &mut output).unwrap();
            let violations = check_no_alloc(|| {
                for i in 0..32 {
                    if i % 8 == 0 {
                        handle.set_parameter(1, "key_from_input", ((i / 8) % 2) as f32);
                    }
                    engine.process(&input, &mut output).unwrap();
                }
            });
            assert_eq!(
                violations, 0,
                "keyed gate at {factor}x allocated {violations} time(s) on the RT path"
            );
        }
    }

    #[test]
    fn tonestack_stage_does_not_allocate() {
        // Covers: ToneStackStage 3-band first-order filters + presence shelf.
        run_with_stage(Box::new(ToneStackStage::new(
            ToneStackModel::Modern,
            1.0,
            1.0,
            1.0,
            1.0,
            SAMPLE_RATE_F32,
        )));
    }

    #[test]
    fn poweramp_stage_does_not_allocate() {
        // Covers: PowerAmpStage class-A tanh + sag envelope + DC blocker.
        run_with_stage(Box::new(PowerAmpStage::new(
            0.5,
            PowerAmpType::ClassA,
            0.3,
            80.0,
            SAMPLE_RATE_F32,
        )));
    }

    #[test]
    fn multiband_saturator_stage_does_not_allocate() {
        // Covers: MultibandSaturatorStage three LR4 bands + per-band saturation.
        run_with_stage(Box::new(MultibandSaturatorStage::new(
            0.5,
            0.5,
            0.5,
            1.0,
            1.0,
            1.0,
            200.0,
            2000.0,
            SAMPLE_RATE_F32,
        )));
    }

    #[test]
    fn level_stage_does_not_allocate() {
        // Covers: LevelStage trivial gain multiply (already in baseline but
        // kept here for symmetry with the other stage entries).
        run_with_stage(Box::new(LevelStage::new(0.5)));
    }

    #[test]
    fn delay_stage_does_not_allocate() {
        // Covers: DelayStage ring buffer read + smoothing. Buffer is
        // pre-allocated to MAX_DELAY_MS in DelayStage::new (init-only, fine).
        run_with_stage(Box::new(DelayStage::new(250.0, 0.4, 0.5, SAMPLE_RATE_F32)));
    }

    #[test]
    fn reverb_stage_does_not_allocate() {
        // Covers: ReverbStage Schroeder bank (8 combs + 4 allpasses).
        run_with_stage(Box::new(ReverbStage::new(0.5, 0.5, 0.3, SAMPLE_RATE_F32)));
    }

    #[test]
    fn eq_stage_does_not_allocate() {
        // Covers: EqStage 16-band cascaded biquads.
        run_with_stage(Box::new(EqStage::new([0.0; NUM_BANDS], SAMPLE_RATE_F32)));
    }

    #[test]
    fn tremolo_stage_does_not_allocate() {
        // Covers: TremoloStage sine LFO + tanh shape morph + depth smoothing.
        run_with_stage(Box::new(TremoloStage::new(5.0, 0.7, 0.5, SAMPLE_RATE_F32)));
    }
}

// ---------------------------------------------------------------------------
// Reset path (PLUG-2)
// ---------------------------------------------------------------------------

mod reset {
    //! `Stage::reset` and `Engine::reset` exist because nih-plug calls
    //! `Plugin::reset` on transport locate — and it documents that as callable
    //! "at any other time from the audio thread". So the whole reset path is RT
    //! path: it must zero state **in place** and must never be wired to the
    //! engine-rebuild machinery, which allocates.
    //!
    //! Every stage is exercised with real audio *before* the audit, so each one
    //! has genuine state to clear rather than trivially-already-zero buffers.

    use super::*;
    use rustortion_core::amp::stages::nam::NamConfig;

    /// One live instance of every `Stage` impl in the workspace. Kept exhaustive
    /// by hand; `Stage::reset` is a required trait method, so a new stage cannot
    /// silently skip `reset` itself, but it *can* skip this audit — hence the
    /// count assertion below.
    fn all_stages() -> Vec<Box<dyn Stage>> {
        vec![
            Box::new(PreampStage::new(
                5.0,
                0.2,
                ClipperType::Asymmetric,
                SAMPLE_RATE_F32,
            )),
            Box::new(CompressorStage::new(
                1.0,
                50.0,
                -20.0,
                4.0,
                0.0,
                SAMPLE_RATE_F32,
            )),
            Box::new(ToneStackStage::new(
                ToneStackModel::British,
                1.2,
                0.8,
                1.4,
                1.0,
                SAMPLE_RATE_F32,
            )),
            Box::new(PowerAmpStage::new(
                0.5,
                PowerAmpType::ClassAB,
                0.6,
                80.0,
                SAMPLE_RATE_F32,
            )),
            Box::new(LevelStage::new(0.5)),
            Box::new(NoiseGateStage::new(
                -30.0,
                -20.0,
                1.0,
                50.0,
                50.0,
                SAMPLE_RATE_F32,
            )),
            Box::new(MultibandSaturatorStage::new(
                0.5,
                0.5,
                0.5,
                1.0,
                1.0,
                1.0,
                200.0,
                2000.0,
                SAMPLE_RATE_F32,
            )),
            // Passthrough NAM stage covers the `model: None` arm; the loaded
            // arm's reset is audited in the `nam` module below.
            Box::new(NamConfig::default().to_stage(SAMPLE_RATE_F32)),
            Box::new(DelayStage::new(250.0, 0.4, 0.5, SAMPLE_RATE_F32)),
            Box::new(ReverbStage::new(0.7, 0.4, 0.5, SAMPLE_RATE_F32)),
            Box::new(EqStage::new([3.0; NUM_BANDS], SAMPLE_RATE_F32)),
            Box::new(TremoloStage::new(5.0, 0.7, 0.5, SAMPLE_RATE_F32)),
            // Not in the GUI stage registry, but it is a `Stage` impl and the
            // engine runs two of them as the input filters.
            Box::new(FilterStage::new(
                FilterType::Highpass,
                80.0,
                SAMPLE_RATE_F32,
            )),
        ]
    }

    #[test]
    fn stage_reset_does_not_allocate() {
        // Covers: `Stage::reset` on every impl. Buffer-backed stages (delay
        // ring, reverb combs/allpasses) must `fill(0.0)` rather than
        // reallocate; the rest are field assignments.
        let mut stages = all_stages();
        assert_eq!(
            stages.len(),
            13,
            "all_stages() is out of date — every `impl Stage` must be audited here"
        );

        // Load every stage up with real state first, so `reset` has something
        // to clear. Done outside the audit: `process_block` is covered by the
        // per-stage tests above.
        let mut block: Vec<f32> = (0..BUFFER_SIZE)
            .map(|i| (i as f32 * 0.11).sin() * 0.8)
            .collect();
        for stage in &mut stages {
            for _ in 0..8 {
                stage.process_block(&mut block);
            }
        }

        let violations = check_no_alloc(|| {
            for stage in &mut stages {
                let _ = stage.take_meter();
                stage.reset();
            }
        });
        assert_eq!(
            violations, 0,
            "Stage::reset allocated {violations} time(s) on the RT path"
        );
    }

    #[test]
    fn chain_reset_does_not_allocate() {
        // Covers: AmplifierChain::reset walking every stage, bypassed included.
        let mut chain = AmplifierChain::new();
        for stage in all_stages() {
            chain.add_stage(stage);
        }
        chain.set_bypassed(0, true);
        // A keyed gate sends `process_block` down the key chunk loop.
        let keyed = chain.set_parameter(5, "key_from_input", 1.0);
        assert_eq!(keyed, Some(Ok(())), "stage 5 should be the noise gate");

        let mut block = vec![0.4_f32; BUFFER_SIZE];
        chain.process_block(&mut block);

        let violations = check_no_alloc(|| chain.reset());
        assert_eq!(
            violations, 0,
            "AmplifierChain::reset allocated {violations} time(s) on the RT path"
        );
    }

    /// Build a plugin engine with as much stateful machinery installed as
    /// possible — oversampling resamplers, a loaded IR cabinet, a pitch shifter,
    /// input filters and a chain of buffer-backed stages — then run audio
    /// through it so every buffer holds something.
    fn loaded_engine(
        oversample: f64,
    ) -> (Engine, EngineHandle, RtDropReceiver, Vec<f32>, Vec<f32>) {
        let max_ir_samples = (SAMPLE_RATE * DEFAULT_MAX_IR_MS) / 1000;
        let mut cabinet = IrCabinet::new(ConvolverType::Fir, max_ir_samples);
        cabinet.set_convolver(make_fir_convolver());

        let (mut engine, handle, rx) = plugin_engine_with_ir(oversample, cabinet);

        let mut chain = AmplifierChain::new();
        for stage in all_stages() {
            chain.add_stage(stage);
        }
        handle.set_amp_chain(chain);
        handle.set_input_filters(
            Some(Box::new(FilterStage::new(
                FilterType::Highpass,
                80.0,
                SAMPLE_RATE_F32,
            ))),
            Some(Box::new(FilterStage::new(
                FilterType::Lowpass,
                8000.0,
                SAMPLE_RATE_F32,
            ))),
        );
        // Built off the RT thread inside the handle, like the GUI would.
        handle.set_pitch_shift(7);

        let (input, mut output) = buffers();
        // Drain the queued messages and fill every buffer with real audio,
        // outside any audit.
        for _ in 0..8 {
            engine.process(&input, &mut output).unwrap();
        }
        (engine, handle, rx, input, output)
    }

    #[test]
    fn engine_reset_does_not_allocate() {
        // Covers: the full Engine::reset fan-out — input filters, samplers
        // (rubato resampler state + staging buffers), chain, pitch shifter
        // (STFT ring + overlap-add + phase state), IR cabinet delay line.
        // Asserted at 1x so the resamplers are bypassed by the engine but
        // still reset, and with several blocks of steady state afterwards so a
        // reset that left the engine in a state needing re-allocation on the
        // next block would still be caught.
        let (mut engine, _handle, _rx, input, mut output) = loaded_engine(1.0);

        let violations = check_no_alloc(|| {
            for _ in 0..4 {
                engine.reset();
                for _ in 0..4 {
                    engine.process(&input, &mut output).unwrap();
                }
            }
        });
        assert_eq!(
            violations, 0,
            "Engine::reset allocated {violations} time(s) on the RT path"
        );
    }

    #[test]
    fn engine_reset_with_oversampling_does_not_allocate() {
        // Covers: `Samplers::reset` for real — `rubato`'s `Fft::reset` zeroes
        // overlap/scratch buffers it already owns, and `update_chunk_sizes` is
        // a no-op for the `FixedSync::Both` resamplers built here.
        let (mut engine, _handle, _rx, input, mut output) = loaded_engine(4.0);

        let violations = check_no_alloc(|| {
            for _ in 0..4 {
                engine.reset();
                for _ in 0..4 {
                    engine.process(&input, &mut output).unwrap();
                }
            }
        });
        assert_eq!(
            violations, 0,
            "Engine::reset at 4x allocated {violations} time(s) on the RT path"
        );
    }

    #[test]
    fn engine_reset_with_engaged_fifo_does_not_allocate() {
        // Covers: `BlockFifo::reset`, which re-primes the pre-fill (a fill of
        // memory owned since `new_variable_block`) rather than emptying the
        // FIFO, so the latency it implies survives the reset.
        let (mut engine, _handle, _rx, _input, _output) = loaded_engine(4.0);

        // A ragged block engages the FIFO permanently — outside the audit,
        // since engagement itself is covered by its own test above.
        let ragged = vec![0.5_f32; 37];
        let mut ragged_out = vec![0.0_f32; 37];
        for _ in 0..4 {
            engine.process(&ragged, &mut ragged_out).unwrap();
        }
        assert!(
            engine.fifo_engaged(),
            "the ragged block should have engaged"
        );

        let latency_before = engine.latency_frames();
        let violations = check_no_alloc(|| {
            for _ in 0..4 {
                engine.reset();
                for _ in 0..4 {
                    engine.process(&ragged, &mut ragged_out).unwrap();
                }
            }
        });
        assert_eq!(
            violations, 0,
            "Engine::reset with an engaged FIFO allocated {violations} time(s) on the RT path"
        );
        assert!(engine.fifo_engaged(), "reset must not disengage the FIFO");
        assert_eq!(
            engine.latency_frames(),
            latency_before,
            "reset must not change the latency the host was told about — the \
             audio thread has no way to re-report it"
        );
    }

    /// Passthrough that emits a NaN every `period` samples and counts the
    /// resets it receives, so the test can see the recovery path ran.
    struct NanEvery {
        count: usize,
        period: usize,
        resets: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Stage for NanEvery {
        fn process(&mut self, input: f32) -> f32 {
            self.count += 1;
            if self.count.is_multiple_of(self.period) {
                f32::NAN
            } else {
                input
            }
        }

        fn reset(&mut self) {
            self.resets
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }

        fn set_parameter(&mut self, _: &str, _: f32) -> Result<(), &'static str> {
            Err("no parameters")
        }

        fn get_parameter(&self, _: &str) -> Result<f32, &'static str> {
            Err("no parameters")
        }
    }

    #[test]
    fn nonfinite_recovery_does_not_allocate() {
        // Covers A32's recovery path: the input sanitiser, and the post-chain
        // guard's `Engine::reset` when a NaN is made inside the chain.
        for oversample in [1.0, 4.0] {
            let (mut engine, handle, _rx, mut input, mut output) = loaded_engine(oversample);
            let resets = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            handle.add_stage(
                0,
                Box::new(NanEvery {
                    count: 0,
                    period: 3 * BUFFER_SIZE + 17,
                    resets: resets.clone(),
                }),
            );
            // Drain the AddStage message outside the audit.
            engine.process(&input, &mut output).unwrap();
            let _ = engine.take_nonfinite_seen();
            let resets_before = resets.load(std::sync::atomic::Ordering::Relaxed);
            input[5] = f32::NAN;
            input[9] = f32::INFINITY;

            // Several 401-sample NaN periods, each caught by the post-chain guard
            // in its own block. At 4x this is the fast path only; the FIFO path
            // adds nothing but `replace_nonfinite` + `Engine::reset`, and that
            // reset is audited by `engine_reset_with_engaged_fifo_does_not_allocate`.
            let violations = check_no_alloc(|| {
                for _ in 0..48 {
                    engine.process(&input, &mut output).unwrap();
                }
            });
            assert_eq!(
                violations, 0,
                "non-finite recovery allocated {violations} time(s) at {oversample}x"
            );
            assert!(engine.take_nonfinite_seen());
            assert!(
                resets.load(std::sync::atomic::Ordering::Relaxed) > resets_before,
                "the post-chain guard never reset the chain at {oversample}x"
            );
            assert!(output.iter().all(|s| s.is_finite()));
        }
    }
}

// ---------------------------------------------------------------------------
// IR cabinet tests
// ---------------------------------------------------------------------------

mod ir_cabinet {
    //! Both convolver implementations exercised end-to-end through the engine.
    //! IRs are synthesised in memory; the convolver allocates its working
    //! buffers in `set_ir`, which runs at construction time (init-only, fine).

    use super::*;

    #[test]
    fn fir_convolver_does_not_allocate() {
        // Covers: IrCabinet + FirConvolver process_block on the hot path.
        // Uses the plugin engine so the IR convolver is the only thing under
        // test; the meters are covered by extras::full_engine_does_not_allocate.
        let max_ir_samples = (SAMPLE_RATE * DEFAULT_MAX_IR_MS) / 1000;
        let mut cabinet = IrCabinet::new(ConvolverType::Fir, max_ir_samples);
        cabinet.set_convolver(make_fir_convolver());

        let (mut engine, _handle, _rx) = plugin_engine_with_ir(1.0, cabinet);
        let (input, mut output) = buffers();
        assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
    }

    #[test]
    fn two_stage_fft_convolver_does_not_allocate() {
        // Covers: IrCabinet + TwoStageConvolver (FFT) process_block.
        let max_ir_samples = (SAMPLE_RATE * DEFAULT_MAX_IR_MS) / 1000;
        let mut cabinet = IrCabinet::new(ConvolverType::TwoStage, max_ir_samples);
        cabinet.set_convolver(make_two_stage_convolver());

        let (mut engine, _handle, _rx) = plugin_engine_with_ir(1.0, cabinet);
        let (input, mut output) = buffers();
        assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
    }

    #[test]
    fn nonfinite_setter_messages_do_not_allocate() {
        // Covers: the finiteness checks in SetIrGain, SetParameter and both trims, run from
        // handle_messages (raw trim messages too: the handle drops non-finite values off-RT).
        let max_ir_samples = (SAMPLE_RATE * DEFAULT_MAX_IR_MS) / 1000;
        let mut cabinet = IrCabinet::new(ConvolverType::Fir, max_ir_samples);
        cabinet.set_convolver(make_fir_convolver());
        let (mut engine, handle, _rx) = plugin_engine_with_ir(1.0, cabinet);
        let mut chain = AmplifierChain::new();
        chain.add_stage(Box::new(ToneStackStage::new(
            ToneStackModel::British,
            1.0,
            1.0,
            1.0,
            1.0,
            SAMPLE_RATE as f32,
        )));
        handle.set_amp_chain(chain);
        let (input, mut output) = buffers();
        engine.process(&input, &mut output).unwrap();

        let violations = check_no_alloc(|| {
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                handle.set_ir_gain(bad);
                handle.set_parameter(0, "bass", bad);
                handle.set_input_trim_db(bad);
                handle.set_output_trim_db(bad);
                handle.send(EngineMessage::SetInputTrim(bad));
                handle.send(EngineMessage::SetOutputTrim(bad));
                engine.process(&input, &mut output).unwrap();
            }
        });
        assert_eq!(
            violations, 0,
            "non-finite setter messages allocated {violations} time(s) on the RT path"
        );
    }

    #[test]
    fn clear_convolver_does_not_allocate() {
        // Covers: IrCabinet::clear_convolver (reachable from the RT thread via
        // EngineMessage::ClearIr). Must drop the IR without freeing anything.
        for convolver in [make_fir_convolver(), make_two_stage_convolver()] {
            let max_ir_samples = (SAMPLE_RATE * DEFAULT_MAX_IR_MS) / 1000;
            let mut cabinet = IrCabinet::new(ConvolverType::Fir, max_ir_samples);
            cabinet.set_convolver(convolver);

            let mut block = vec![0.25_f32; BUFFER_SIZE];
            cabinet.process_block(&mut block);

            let violations = check_no_alloc(|| {
                cabinet.clear_convolver();
                cabinet.process_block(&mut block);
            });
            assert_eq!(
                violations, 0,
                "clear_convolver allocated {violations} time(s) on the RT path"
            );
        }
    }

    #[test]
    fn ir_cabinet_via_loader_does_not_allocate() {
        // Sanity check: WAV-loaded FIR cabinet behaves the same as the
        // synthesised one. Loading happens before the assert scope.
        let dir = tempfile::tempdir().unwrap();
        let _ = write_test_ir(dir.path(), "tiny.wav", 1024);
        let loader = IrLoader::new(dir.path(), SAMPLE_RATE).unwrap();
        let ir_samples = loader.load_by_name("tiny.wav").unwrap();

        let max_ir_samples = (SAMPLE_RATE * DEFAULT_MAX_IR_MS) / 1000;
        let mut cabinet = IrCabinet::new(ConvolverType::Fir, max_ir_samples);
        let mut convolver = Convolver::new_fir(max_ir_samples);
        convolver.set_ir(&ir_samples).unwrap();
        cabinet.set_convolver(convolver);

        let (mut engine, _handle, _rx) = plugin_engine_with_ir(1.0, cabinet);
        let (input, mut output) = buffers();
        assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
    }
}

// ---------------------------------------------------------------------------
// Engine "extras" wired up via the full Engine::new constructor
// ---------------------------------------------------------------------------

mod extras {
    //! Tuner (disabled), metronome (disabled), peak meter (always on),
    //! input filters, pitch shifter — all wired to the standalone-style
    //! Engine to exercise the lightweight=false code path.

    use super::*;

    #[test]
    fn full_engine_does_not_allocate() {
        // Covers: Engine::new path with tuner (disabled), metronome
        // (disabled), and the output and input peak meters (always on).
        let (mut engine, _handle) = full_engine(1.0, None);
        let (input, mut output) = buffers();
        assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
    }

    #[test]
    fn input_filters_do_not_allocate() {
        // Covers: SetInputFilters + apply_input_filters on the hot path.
        // Uses plugin engine so the meters are out of scope (see
        // full_engine_does_not_allocate). FilterStage::new runs at
        // construction time (init-only, fine).
        let (mut engine, handle, _rx) = plugin_engine(1.0);
        let hp: Box<dyn Stage> = Box::new(FilterStage::new(
            FilterType::Highpass,
            80.0,
            SAMPLE_RATE_F32,
        ));
        let lp: Box<dyn Stage> = Box::new(FilterStage::new(
            FilterType::Lowpass,
            8000.0,
            SAMPLE_RATE_F32,
        ));
        handle.set_input_filters(Some(hp), Some(lp));

        let (input, mut output) = buffers();
        assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
    }

    #[test]
    fn pitch_shifter_does_not_allocate() {
        // Covers: the RT-side SetPitchShift drain (mem::replace + rt_drop.retire
        // of the previous shifter) AND PitchShifter::process_block (per audio
        // block). The shifter itself is now constructed off the RT thread inside
        // EngineHandle::set_pitch_shift, so we call that *before* the assert
        // scope (GUI-thread work) and assert that draining the message and
        // running the shifter on the hot path allocates nothing.
        let (mut engine, handle, _rx) = plugin_engine(1.0);
        let (input, mut output) = buffers();
        engine.process(&input, &mut output).unwrap();

        // Construct + queue the shifter off the asserted path.
        handle.set_pitch_shift(7);

        let violations = check_no_alloc(|| {
            for _ in 0..16 {
                engine.process(&input, &mut output).unwrap();
            }
        });
        assert_eq!(
            violations, 0,
            "pitch shifter path allocated {violations} time(s)"
        );
    }

    #[test]
    fn pitch_shifter_process_block_does_not_allocate_on_any_input() {
        // Noise yields a few hundred spectral peaks; one impulse (flat spectrum)
        // makes nearly every bin a peak, the worst case for `peaks`' capacity.
        use rustortion_core::audio::pitch_shifter::PitchShifter;

        let mut seed = 0x1234_5678_u32;
        let noise: Vec<f32> = (0..4096)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0
            })
            .collect();
        let mut impulse = vec![0.0_f32; 4096];
        impulse[0] = 1.0;

        let mut cases = [
            ("noise +7 st", PitchShifter::new(7.0), noise.clone()),
            ("noise -1 st", PitchShifter::new(-1.0), noise),
            ("impulse +7 st", PitchShifter::new(7.0), impulse),
        ];

        let violations: Vec<(&str, u32)> = cases
            .iter_mut()
            .map(|(name, shifter, buf)| {
                let count = check_no_alloc(|| {
                    for block in buf.chunks_mut(64) {
                        shifter.process_block(block);
                    }
                });
                (*name, count)
            })
            .collect();
        assert!(
            violations.iter().all(|&(_, count)| count == 0),
            "PitchShifter::process_block allocated (case, count): {violations:?}"
        );
    }

    #[test]
    fn recorder_record_block_does_not_allocate() {
        // Covers: Recorder::record_block called from Engine::process under
        // lightweight=false. The recorder reuses a pre-allocated buffer pool
        // (see recorder.rs) so the RT-thread call allocates nothing.
        let (mut engine, handle) = full_engine(1.0, None);
        let tmp = tempfile::tempdir().unwrap();
        handle
            .start_recording(SAMPLE_RATE, tmp.path().to_str().unwrap(), BUFFER_SIZE)
            .unwrap();

        let (input, mut output) = buffers();
        assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
    }

    /// Start a recording off-audit and record a few blocks into it.
    fn recording_engine(
        dir: &std::path::Path,
    ) -> (Engine, EngineHandle, RtDropReceiver, Vec<f32>, Vec<f32>) {
        let (mut engine, handle, rx) = full_engine_with_drop_rx();
        handle
            .start_recording(SAMPLE_RATE, dir.to_str().unwrap(), BUFFER_SIZE)
            .unwrap();
        let (input, mut output) = buffers();
        for _ in 0..8 {
            engine.process(&input, &mut output).unwrap();
        }
        (engine, handle, rx, input, output)
    }

    #[test]
    fn stop_recording_does_not_allocate_or_free() {
        // Covers: the StopRecording arm. It must end the stream and retire the
        // recorder, never join the writer or free its buffers on the RT thread.
        let tmp = tempfile::tempdir().unwrap();
        let (mut engine, handle, _rx, input, mut output) = recording_engine(tmp.path());
        handle.stop_recording();
        let violations = check_no_alloc(|| engine.process(&input, &mut output).unwrap());
        assert_eq!(
            violations, 0,
            "StopRecording allocated or freed {violations} time(s) on the RT path"
        );
    }

    #[test]
    fn rejected_start_recording_does_not_allocate_or_free() {
        // Covers: a second StartRecording while one is active. The rejected
        // recorder is retired, not dropped on the RT thread.
        let tmp = tempfile::tempdir().unwrap();
        let (mut engine, handle, _rx, input, mut output) = recording_engine(tmp.path());
        let second = tempfile::tempdir().unwrap();
        handle
            .start_recording(SAMPLE_RATE, second.path().to_str().unwrap(), BUFFER_SIZE)
            .unwrap();
        let violations = check_no_alloc(|| engine.process(&input, &mut output).unwrap());
        assert_eq!(
            violations, 0,
            "rejected StartRecording allocated or freed {violations} time(s) on the RT path"
        );
    }
}

// ---------------------------------------------------------------------------
// NAM stage with a real model
// ---------------------------------------------------------------------------

mod nam {
    //! Uses the vendored `tests/fixtures/reference_standard.nam` (a standard
    //! WaveNet), so the loaded-model arm is audited in CI.

    use super::*;
    use rustortion_core::amp::stages::nam::{NamConfig, NamStage};
    use rustortion_core::nam::{NamLoader, registry};

    fn loaded_nam_stage() -> NamStage {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let loader = NamLoader::new(&dir).expect("fixture dir readable");
        registry::init_from_loader(&loader);
        let stage = NamConfig {
            model_name: Some("reference_standard".to_string()),
            input_gain_db: 6.0,
            output_gain_db: -3.0,
            mix: 0.5,
            ..NamConfig::default()
        }
        .to_stage(SAMPLE_RATE_F32);
        assert!(stage.is_active(), "fixture model did not load");
        stage
    }

    #[test]
    fn first_block_after_construction_does_not_allocate() {
        // Covers: NamStage::process_block on a freshly built stage (as after an
        // add/replace), at host and oversampled block sizes, then reset.
        let violations: Vec<(usize, u32)> = [64, 512, 513, 4096]
            .into_iter()
            .map(|n| {
                let mut stage = loaded_nam_stage();
                let mut block: Vec<f32> = (0..n).map(|i| (i as f32 * 0.05).sin() * 0.3).collect();
                let count = check_no_alloc(|| {
                    stage.process_block(&mut block);
                    stage.reset();
                    stage.process_block(&mut block);
                });
                (n, count)
            })
            .collect();
        assert!(
            violations.iter().all(|&(_, count)| count == 0),
            "NamStage::process_block allocated (block size, count): {violations:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Message-handler arms exercised *inside* the asserted scope
// ---------------------------------------------------------------------------

mod message_arms {
    //! Each test queues an `EngineMessage` and then drains it via
    //! `engine.handle_messages()` *inside* `check_no_alloc`, so any allocation
    //! or deallocation performed by the message handler on the RT thread is
    //! caught.
    //!
    //! This guards against "warm-up blindness": the shared
    //! `assert_engine_alloc_free` helper drains pending messages in its
    //! pre-assertion warm-up `process()` call, which would hide allocations in
    //! `handle_messages`.
    //!
    //! Building and *sending* the message (`EngineHandle::*`) is GUI-thread work
    //! — it boxes the payload and `try_send`s it — and so is done *before* the
    //! scope. Only the RT-side drain is asserted. We drain via
    //! `handle_messages()` rather than `process()` so the audit is scoped to the
    //! handlers and isn't perturbed by a freshly swapped-in samplers/convolver's
    //! first-`process()` cold-start (a separate, pre-existing cost covered by
    //! the steady-state hot-path tests).

    use super::*;

    /// Queue `setup` messages, drain + warm up outside the audit, then drain
    /// `body`'s queued message under `check_no_alloc`. Returns the violations.
    fn assert_drain_alloc_free(
        engine: &mut Engine,
        input: &[f32],
        output: &mut [f32],
        queue: impl FnOnce(),
    ) -> u32 {
        // Drain any setup messages and amortise first-call work outside the
        // audit.
        engine.process(input, output).unwrap();
        // GUI-thread work: build + send the message under test.
        queue();
        // Assert only the RT-side drain.
        check_no_alloc(|| engine.handle_messages())
    }

    #[test]
    fn add_stage_drain_does_not_allocate() {
        // AddStage inserts into AmplifierChain.stages. The chain reserves
        // DEFAULT_CHAIN_CAPACITY up front so the insert does not reallocate.
        let (mut engine, handle, _rx) = plugin_engine(1.0);
        let (input, mut output) = buffers();
        let violations = assert_drain_alloc_free(&mut engine, &input, &mut output, || {
            handle.add_stage(0, Box::new(LevelStage::new(0.5)));
        });
        assert_eq!(
            violations, 0,
            "AddStage drain allocated {violations} time(s)"
        );
    }

    #[test]
    fn add_stage_at_capacity_does_not_allocate() {
        // Fill the chain to its reserved capacity (off-audit), then assert the
        // capacity-crossing AddStage drain neither reallocates nor deallocates:
        // the chain rejects the stage instead of growing its Vec, and the engine
        // retires the rejected box via rt_drop rather than freeing it on RT.
        let (mut engine, handle, _rx) = plugin_engine(1.0);
        let (input, mut output) = buffers();
        for _ in 0..DEFAULT_CHAIN_CAPACITY {
            handle.add_stage(0, Box::new(LevelStage::new(1.0)));
            engine.process(&input, &mut output).unwrap();
        }
        let violations = assert_drain_alloc_free(&mut engine, &input, &mut output, || {
            handle.add_stage(0, Box::new(LevelStage::new(0.5)));
        });
        assert_eq!(
            violations, 0,
            "at-capacity AddStage drain allocated {violations} time(s)"
        );
    }

    #[test]
    fn replace_stage_drain_does_not_allocate() {
        // ReplaceStage swaps the stage in place and retires the old one via
        // rt_drop (a non-allocating try_send).
        let (mut engine, handle, _rx) = plugin_engine(1.0);
        let (input, mut output) = buffers();
        handle.add_stage(0, Box::new(LevelStage::new(0.5)));
        let violations = assert_drain_alloc_free(&mut engine, &input, &mut output, || {
            handle.replace_stage(0, Box::new(LevelStage::new(0.25)));
        });
        assert_eq!(
            violations, 0,
            "ReplaceStage drain allocated {violations} time(s)"
        );
    }

    #[test]
    fn rejected_message_drain_does_not_allocate_or_free() {
        // Rejected messages are counted, not logged; an out-of-range ReplaceStage
        // retires the stage it carried instead of dropping it on the RT thread.
        let (mut engine, handle, _rx) = plugin_engine(1.0);
        let (input, mut output) = buffers();
        handle.add_stage(0, Box::new(LevelStage::new(0.5)));
        let violations = assert_drain_alloc_free(&mut engine, &input, &mut output, || {
            handle.set_parameter(0, "gain", f32::NAN);
            handle.set_parameter(0, "gain", 5.0);
            handle.set_parameter(7, "gain", 0.5);
            handle.replace_stage(7, Box::new(LevelStage::new(0.25)));
            handle.remove_stage(7);
            handle.set_stage_bypassed(7, true);
        });
        assert_eq!(
            violations, 0,
            "rejected-message drain allocated or freed {violations} time(s)"
        );
        assert_eq!(handle.rejected_messages(), 6);
    }

    /// Counts log records made on the calling thread; never formats, so it never allocates.
    struct ThreadLogCounter;

    thread_local! {
        static LOG_RECORDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    impl log::Log for ThreadLogCounter {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, _: &log::Record<'_>) {
            LOG_RECORDS.with(|n| n.set(n.get() + 1));
        }
        fn flush(&self) {}
    }

    static LOG_COUNTER: ThreadLogCounter = ThreadLogCounter;

    /// Log records this thread makes during `body`, with every level enabled.
    fn log_records(body: impl FnOnce()) -> usize {
        // Only this test installs a logger; it counts per thread, so parallel tests can't leak in.
        let _ = log::set_logger(&LOG_COUNTER);
        log::set_max_level(log::LevelFilter::Trace);
        // If another logger got in first, every count would read 0 and the guard would pass blind.
        LOG_RECORDS.with(|n| n.set(0));
        log::trace!("probe");
        assert_eq!(
            LOG_RECORDS.with(std::cell::Cell::get),
            1,
            "counting logger not installed"
        );
        LOG_RECORDS.with(|n| n.set(0));
        body();
        LOG_RECORDS.with(std::cell::Cell::get)
    }

    #[test]
    fn every_message_kind_drains_without_allocating_or_logging() {
        // A burst of every `EngineMessage` variant (accepted and refused arms, both recorder
        // arms) on a standalone engine at full debug logging: nothing may allocate or log.
        let max_ir_samples = (SAMPLE_RATE * DEFAULT_MAX_IR_MS) / 1000;
        let mut cabinet = IrCabinet::new(ConvolverType::Fir, max_ir_samples);
        cabinet.set_convolver(make_fir_convolver());
        let (tuner, _) = Tuner::new(SAMPLE_RATE);
        let (peak_meter, _) = PeakMeter::new(SAMPLE_RATE);
        let samplers = Samplers::new(BUFFER_SIZE, 1.0, SAMPLE_RATE).unwrap();
        let metronome = Metronome::new(120.0, SAMPLE_RATE);
        let (rt_drop, _rt_drop_rx) = RtDropHandle::new();
        let (mut engine, handle) = Engine::new(
            tuner,
            samplers,
            Some(cabinet),
            peak_meter,
            metronome,
            rt_drop,
        )
        .unwrap();
        let (input, mut output) = buffers();
        handle.add_stage(0, Box::new(LevelStage::new(0.5)));
        engine.process(&input, &mut output).unwrap();

        let rec_a = tempfile::tempdir().unwrap();
        let rec_b = tempfile::tempdir().unwrap();
        let level = || -> Box<dyn Stage> { Box::new(LevelStage::new(0.5)) };
        let filter = |kind, hz| -> Option<Box<dyn Stage>> {
            Some(Box::new(FilterStage::new(kind, hz, SAMPLE_RATE_F32)))
        };
        // GUI-thread work: build and queue every message.
        let mut chain = AmplifierChain::new();
        chain.add_stage(level());
        chain.add_stage(level());
        handle.set_amp_chain(chain);
        handle.set_input_filters(
            filter(FilterType::Highpass, 80.0),
            filter(FilterType::Lowpass, 8000.0),
        );
        handle.set_parameter(0, "gain", 0.25);
        handle.set_parameter(0, "gain", f32::NAN); // refused
        handle.replace_stage(0, level());
        handle.replace_stage(9, level()); // refused
        handle.add_stage(1, level());
        handle.remove_stage(1);
        handle.remove_stage(9); // refused
        handle.swap_stages(0, 1);
        handle.set_stage_bypassed(0, true);
        handle.set_stage_bypassed(9, true); // refused
        handle
            .start_recording(SAMPLE_RATE, rec_a.path().to_str().unwrap(), BUFFER_SIZE)
            .unwrap();
        handle
            .start_recording(SAMPLE_RATE, rec_b.path().to_str().unwrap(), BUFFER_SIZE)
            .unwrap(); // refused: already recording
        handle.stop_recording();
        handle.stop_recording(); // nothing to stop
        handle.swap_ir_convolver(PreparedIr {
            name: "burst".to_string(),
            convolver: Box::new(make_fir_convolver()),
        });
        handle.clear_ir();
        handle.set_ir_bypass(true);
        handle.set_ir_gain(0.5);
        handle.set_tuner_enabled(true);
        handle.set_pitch_shift(5);
        handle.set_pitch_shift(0);
        handle.set_samplers(Samplers::new(BUFFER_SIZE, 1.0, SAMPLE_RATE).unwrap());
        handle.set_input_trim_db(-6.0);
        handle.set_output_trim_db(3.0);
        handle.send(EngineMessage::SetInputTrim(f32::NAN)); // ignored, not counted
        handle.send(EngineMessage::SetOutputTrim(f32::INFINITY)); // ignored, not counted

        let mut violations = 0;
        let records = log_records(|| violations = check_no_alloc(|| engine.handle_messages()));
        assert_eq!(
            violations, 0,
            "message burst allocated {violations} time(s)"
        );
        assert_eq!(
            records, 0,
            "handle_messages logged {records} record(s) on the RT thread"
        );
        assert_eq!(handle.rejected_messages(), 4);
    }

    #[test]
    fn remove_stage_drain_does_not_allocate() {
        // RemoveStage removes from the Vec and retires the old stage via
        // rt_drop. Vec::remove does not reallocate.
        let (mut engine, handle, _rx) = plugin_engine(1.0);
        let (input, mut output) = buffers();
        handle.add_stage(0, Box::new(LevelStage::new(0.5)));
        let violations = assert_drain_alloc_free(&mut engine, &input, &mut output, || {
            handle.remove_stage(0);
        });
        assert_eq!(
            violations, 0,
            "RemoveStage drain allocated {violations} time(s)"
        );
    }

    #[test]
    fn set_input_filters_drain_does_not_allocate() {
        // SetInputFilters now retires the previous filters via rt_drop rather
        // than dropping them on assignment. Install filters first so the
        // asserted swap exercises the retire path with non-None old values.
        let (mut engine, handle, _rx) = plugin_engine(1.0);
        let (input, mut output) = buffers();
        handle.set_input_filters(
            Some(Box::new(FilterStage::new(
                FilterType::Highpass,
                80.0,
                SAMPLE_RATE_F32,
            ))),
            Some(Box::new(FilterStage::new(
                FilterType::Lowpass,
                8000.0,
                SAMPLE_RATE_F32,
            ))),
        );
        let violations = assert_drain_alloc_free(&mut engine, &input, &mut output, || {
            handle.set_input_filters(
                Some(Box::new(FilterStage::new(
                    FilterType::Highpass,
                    100.0,
                    SAMPLE_RATE_F32,
                ))),
                Some(Box::new(FilterStage::new(
                    FilterType::Lowpass,
                    6000.0,
                    SAMPLE_RATE_F32,
                ))),
            );
        });
        assert_eq!(
            violations, 0,
            "SetInputFilters drain allocated {violations} time(s)"
        );
    }

    #[test]
    fn set_samplers_drain_does_not_allocate() {
        // SetSamplers swaps the boxed samplers and retires the old box directly
        // (no Box::new type-erasure on the RT thread).
        let (mut engine, handle, _rx) = plugin_engine(1.0);
        let (input, mut output) = buffers();
        let samplers = Samplers::new(BUFFER_SIZE, 2.0, SAMPLE_RATE).unwrap();
        let violations = assert_drain_alloc_free(&mut engine, &input, &mut output, || {
            handle.set_samplers(samplers);
        });
        assert_eq!(
            violations, 0,
            "SetSamplers drain allocated {violations} time(s)"
        );
    }

    #[test]
    fn swap_ir_convolver_drain_does_not_allocate() {
        // SwapIrConvolver swaps the boxed convolver in place and retires the
        // whole PreparedIr (old convolver + name String) via rt_drop.
        let max_ir_samples = (SAMPLE_RATE * DEFAULT_MAX_IR_MS) / 1000;
        let mut cabinet = IrCabinet::new(ConvolverType::Fir, max_ir_samples);
        cabinet.set_convolver(make_fir_convolver());
        let (mut engine, handle, _rx) = plugin_engine_with_ir(1.0, cabinet);
        let (input, mut output) = buffers();
        let prepared = PreparedIr {
            name: "swap-test".to_string(),
            convolver: Box::new(make_fir_convolver()),
        };
        let violations = assert_drain_alloc_free(&mut engine, &input, &mut output, || {
            handle.swap_ir_convolver(prepared);
        });
        assert_eq!(
            violations, 0,
            "SwapIrConvolver drain allocated {violations} time(s)"
        );
    }

    #[test]
    fn tuner_does_not_allocate() {
        // Drives the tuner well past its 4096-sample analysis window with a
        // detectable signal — pitch detection must never run on the RT thread.
        let (mut engine, handle) = full_engine(1.0, None);
        let input: Vec<f32> = (0..BUFFER_SIZE)
            .map(|i| (i as f32 * 0.05).sin() * 0.5)
            .collect();
        let mut output = vec![0.0_f32; BUFFER_SIZE];
        engine.process(&input, &mut output).unwrap();

        let violations = check_no_alloc(|| {
            handle.set_tuner_enabled(true);
            for _ in 0..128 {
                engine.process(&input, &mut output).unwrap();
            }
        });
        assert_eq!(violations, 0, "tuner allocated {violations} time(s)");
    }

    #[test]
    fn plugin_tuner_tap_does_not_allocate_past_a_full_queue() {
        // TUNER-P: the plugin drives `Tuner::process` itself. A block longer than the queue
        // (2 × 4096 at 48 kHz) takes the evicting `force_push` path within one call.
        let (mut tuner, _handle) = Tuner::new(SAMPLE_RATE);
        let input: Vec<f32> = (0..20_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();

        let violations = check_no_alloc(|| {
            tuner.set_enabled(true);
            for _ in 0..4 {
                tuner.process(&input);
            }
            tuner.set_enabled(false);
            tuner.process(&input);
        });
        assert_eq!(
            violations, 0,
            "plugin tuner tap allocated {violations} time(s)"
        );
    }

    #[test]
    fn input_meter_does_not_allocate_with_tuner_off_or_on() {
        let (mut engine, handle) = full_engine(1.0, None);
        let input_meter = engine.input_meter_handle().expect("Engine::new builds it");
        let (input, mut output) = buffers();
        engine.process(&input, &mut output).unwrap();

        let violations = check_no_alloc(|| {
            for _ in 0..32 {
                engine.process(&input, &mut output).unwrap();
            }
            handle.set_tuner_enabled(true);
            for _ in 0..32 {
                engine.process(&input, &mut output).unwrap();
            }
            engine.reset();
            engine.process(&input, &mut output).unwrap();
        });
        assert_eq!(violations, 0, "input meter allocated {violations} time(s)");
        // The meter really ran (0.5 in -> ~-6 dB), not silently skipped.
        assert!((input_meter.get_info().peak_linear - 0.5).abs() < 1e-6);
    }

    #[test]
    fn trims_do_not_allocate() {
        // Covers: both trims' messages (incl. non-finite, raw), ramps across blocks, the
        // overflow guard at +12 dB, the tuner on and off, and reset() snapping a ramp.
        let (mut engine, handle) = full_engine(1.0, None);
        let (input, mut output) = buffers();
        let loud = vec![1e38_f32; BUFFER_SIZE];
        engine.process(&input, &mut output).unwrap();

        let violations = check_no_alloc(|| {
            handle.set_input_trim_db(-12.0);
            handle.set_output_trim_db(6.0);
            handle.send(EngineMessage::SetInputTrim(f32::NAN));
            handle.send(EngineMessage::SetOutputTrim(f32::NEG_INFINITY));
            for _ in 0..8 {
                engine.process(&input, &mut output).unwrap();
            }
            handle.set_tuner_enabled(true);
            for _ in 0..8 {
                engine.process(&input, &mut output).unwrap();
            }
            handle.set_tuner_enabled(false);
            handle.set_input_trim_db(12.0);
            for _ in 0..32 {
                engine.process(&loud, &mut output).unwrap();
            }
            handle.set_output_trim_db(-30.0);
            engine.process(&input, &mut output).unwrap();
            engine.reset();
            engine.set_trims_db(0.0, 0.0);
            engine.process(&input, &mut output).unwrap();
        });
        assert_eq!(violations, 0, "trims allocated {violations} time(s)");
        assert!(engine.take_nonfinite_seen(), "the overflow path ran");
        assert_eq!(output, input, "back at unity after the snap");
    }
}

// ---------------------------------------------------------------------------
// Metronome
// ---------------------------------------------------------------------------

#[test]
fn metronome_processing_does_not_allocate() {
    // Covers: Metronome::process_block, the per-block work behind
    // Engine::process_metronome (driven on the RT thread for the standalone
    // metronome output port).
    let mut metronome = Metronome::new(120.0, SAMPLE_RATE);
    metronome.toggle_metronome(); // enable
    let mut output = vec![0.0_f32; BUFFER_SIZE];

    let violations = check_no_alloc(|| {
        for _ in 0..32 {
            metronome.process_block(&mut output);
        }
    });
    assert_eq!(
        violations, 0,
        "metronome processing allocated {violations} time(s)"
    );
}

// ---------------------------------------------------------------------------
// Variable-block (plugin) path
// ---------------------------------------------------------------------------

/// Covers the FIFO path taken when the host block is shorter than the
/// resampler chunk: `fifo_push_input` / `fifo_load_chunk` /
/// `downsample_into_fifo` / `fifo_pop_output`, plus the master-bus non-finite
/// guard. All of these run on the audio thread, so none of them may allocate.
#[test]
fn engine_process_does_not_allocate_with_short_blocks_and_oversampling() {
    let (mut engine, handle, _rx) = plugin_engine(4.0);

    let mut chain = AmplifierChain::new();
    chain.add_stage(Box::new(LevelStage::new(0.5)));
    handle.set_amp_chain(chain);

    // Deliberately shorter than BUFFER_SIZE, and not a divisor of it, so the
    // FIFO carries a different remainder on every call.
    let short = BUFFER_SIZE / 3 + 1;
    let input = vec![0.5_f32; short];
    let mut output = vec![0.0_f32; short];
    assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
}

/// The non-finite guard must stay allocation-free on the sample path too.
#[test]
fn nonfinite_guard_does_not_allocate() {
    let (mut engine, _handle, _rx) = plugin_engine(1.0);

    let mut input = vec![0.5_f32; BUFFER_SIZE];
    input[7] = f32::NAN;
    let mut output = vec![0.0_f32; BUFFER_SIZE];
    assert_engine_alloc_free(&mut engine, &input, &mut output, 32);
    assert!(engine.take_nonfinite_seen());
}

/// The adaptive FIFO must be able to *engage* on the audio thread without
/// allocating: its buffers are sized up front in `new_variable_block` and
/// engaging is only a flag flip plus a `fill(0.0)` of memory already owned.
#[test]
fn engaging_the_oversampling_fifo_does_not_allocate() {
    let (mut engine, handle, _rx) = plugin_engine(4.0);

    let mut chain = AmplifierChain::new();
    chain.add_stage(Box::new(LevelStage::new(0.5)));
    handle.set_amp_chain(chain);

    // Warm up on the fast path: drains the queued message and amortises any
    // first-call cold start, both outside the audit.
    let (input, mut output) = buffers();
    engine.process(&input, &mut output).unwrap();
    assert!(
        !engine.fifo_engaged(),
        "a full {BUFFER_SIZE}-frame block should stay on the fast path"
    );

    // A block that is not a multiple of the chunk engages the FIFO — under the
    // allocation audit, along with several blocks of steady state after it.
    let ragged = vec![0.5_f32; 37];
    let mut ragged_out = vec![0.0_f32; 37];
    let violations = check_no_alloc(|| {
        for _ in 0..16 {
            engine.process(&ragged, &mut ragged_out).unwrap();
        }
    });
    assert_eq!(
        violations, 0,
        "engaging the oversampling FIFO allocated {violations} time(s) on the RT path"
    );
    assert!(
        engine.fifo_engaged(),
        "the ragged block should have engaged"
    );
}
