#![allow(clippy::pedantic, clippy::nursery)]

//! A32: one non-finite sample, from the host or from inside the chain, must not
//! silence the engine for good. It has to recover within two blocks.

use rustortion_core::amp::chain::AmplifierChain;
use rustortion_core::amp::stages::Stage;
use rustortion_core::amp::stages::clipper::ClipperType;
use rustortion_core::amp::stages::compressor::CompressorStage;
use rustortion_core::amp::stages::delay::{DelayConfig, DelayStage};
use rustortion_core::amp::stages::eq::{EqConfig, EqStage, NUM_BANDS};
use rustortion_core::amp::stages::filter::{FilterStage, FilterType};
use rustortion_core::amp::stages::level::LevelStage;
use rustortion_core::amp::stages::multiband_saturator::{
    MultibandSaturatorConfig, MultibandSaturatorStage,
};
use rustortion_core::amp::stages::nam::NamConfig;
use rustortion_core::amp::stages::noise_gate::NoiseGateStage;
use rustortion_core::amp::stages::poweramp::{PowerAmpConfig, PowerAmpStage, PowerAmpType};
use rustortion_core::amp::stages::preamp::{PreampConfig, PreampStage};
use rustortion_core::amp::stages::reverb::{ReverbConfig, ReverbStage};
use rustortion_core::amp::stages::tonestack::{ToneStackConfig, ToneStackModel, ToneStackStage};
use rustortion_core::amp::stages::tremolo::{TremoloConfig, TremoloStage};
use rustortion_core::audio::engine::{Engine, EngineHandle, PITCH_SHIFTER_LATENCY_FRAMES};
use rustortion_core::audio::rt_drop::RtDropReceiver;
use rustortion_core::audio::samplers::Samplers;
use rustortion_core::ir::cabinet::{ConvolverType, DEFAULT_MAX_IR_MS, IrCabinet};
use rustortion_core::ir::convolver::Convolver;
use rustortion_core::ir::load_service;
use rustortion_core::ir::loader::IrLoader;
use rustortion_core::metronome::Metronome;
use rustortion_core::preset::stage_config::{StageConfig, StageType};
use rustortion_core::preset::{InputFilterConfig, Preset};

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

/// With pitch shift on (now before the chain), a chain NaN is still caught by
/// the guard after the chain.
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

/// Emits `len` samples of `f32::MAX` from its `fire_at`-th sample, once. Finite,
/// so the post-chain guard lets it through; the cab's tap sum overflows it to inf.
struct HugeOnce {
    count: usize,
    fire_at: usize,
    len: usize,
}

impl Stage for HugeOnce {
    fn process(&mut self, input: f32) -> f32 {
        let fire = (self.fire_at..self.fire_at + self.len).contains(&self.count);
        self.count += 1;
        if fire { f32::MAX } else { input }
    }

    fn reset(&mut self) {}

    fn set_parameter(&mut self, _: &str, _: f32) -> Result<(), &'static str> {
        Err("no parameters")
    }

    fn get_parameter(&self, _: &str) -> Result<f32, &'static str> {
        Err("no parameters")
    }
}

/// Plugin engine with a 64-tap FIR cab (tap sum ~8) and the given chain, warmed up.
fn cab_engine(chain: AmplifierChain) -> (Engine, EngineHandle, RtDropReceiver, f32) {
    let mut convolver = Convolver::new_fir((SR * DEFAULT_MAX_IR_MS) / 1000);
    let ir: Vec<f32> = (0..64).map(|i| (-(i as f32) / 16.0).exp() * 0.5).collect();
    convolver.set_ir(&ir).unwrap();
    let mut cabinet = IrCabinet::new(ConvolverType::Fir, (SR * DEFAULT_MAX_IR_MS) / 1000);
    cabinet.set_convolver(convolver);
    let (mut engine, handle, rx) =
        Engine::new_for_plugin(SR, BLOCK, Some(cabinet), 1.0).expect("engine should construct");
    handle.set_amp_chain(chain);

    let mut output = vec![0.0_f32; BLOCK];
    for block in 0..WARMUP_BLOCKS {
        engine.process(&sine_block(block), &mut output).unwrap();
    }
    let reference = rms(&output);
    assert!(reference > 0.01, "warm-up produced no signal ({reference})");
    assert!(!engine.take_nonfinite_seen());
    (engine, handle, rx, reference)
}

/// The master-bus guard is the only one behind the cab.
/// A huge but finite chain output passes the post-chain guard and overflows in the cab.
#[test]
fn overflow_in_the_cab_is_caught_on_the_master_bus() {
    let mut chain = AmplifierChain::new();
    chain.add_stage(Box::new(HugeOnce {
        count: 0,
        fire_at: WARMUP_BLOCKS * BLOCK + 40,
        len: 4,
    }));
    let (mut engine, _handle, _rx, reference) = cab_engine(chain);

    let mut output = vec![0.0_f32; BLOCK];
    engine
        .process(&sine_block(WARMUP_BLOCKS), &mut output)
        .unwrap();
    assert!(
        output.iter().all(|s| s.is_finite()),
        "a non-finite sample from the cab reached the output"
    );
    assert!(
        engine.take_nonfinite_seen(),
        "the master-bus guard should flag the cab overflow"
    );

    let levels = run_blocks(&mut engine, WARMUP_BLOCKS + 1, 4);
    println!("cab overflow: normal {reference}, levels after it {levels:?}");
    assert!(levels.iter().all(|&l| l > 0.1 * reference), "{levels:?}");
}

/// NaN/±inf IR gain is ignored: the cab keeps its gain, so nothing is flagged
/// and the output matches an engine that never saw the bad values.
#[test]
fn nonfinite_ir_gain_is_ignored() {
    let (mut engine, handle, _rx, _) = cab_engine(AmplifierChain::new());
    let (mut control, control_handle, _control_rx, _) = cab_engine(AmplifierChain::new());
    handle.set_ir_gain(0.5);
    control_handle.set_ir_gain(0.5);

    for (i, bad) in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY]
        .into_iter()
        .enumerate()
    {
        handle.set_ir_gain(bad);
        let first = WARMUP_BLOCKS + 2 * i;
        let levels = run_blocks(&mut engine, first, 2);
        let expected = run_blocks(&mut control, first, 2);
        assert!(
            !engine.take_nonfinite_seen(),
            "IR gain {bad} made the engine non-finite"
        );
        assert_eq!(levels, expected, "IR gain {bad} changed the output");
    }
}

/// A NaN/±inf stage parameter sent through the engine never reaches the audio.
#[test]
fn nonfinite_stage_parameter_through_the_engine_is_ignored() {
    let mut chain = AmplifierChain::new();
    chain.add_stage(StageConfig::from(StageType::ToneStack).to_runtime(SR_F32));
    let (mut engine, handle, _rx, reference) = cab_engine(chain);

    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for name in ["bass", "mid", "treble", "presence"] {
            handle.set_parameter(0, name, bad);
        }
    }
    let levels = run_blocks(&mut engine, WARMUP_BLOCKS, 4);
    assert!(
        !engine.take_nonfinite_seen(),
        "a non-finite tone stack setting made the engine non-finite"
    );
    assert!(levels.iter().all(|&l| l > 0.5 * reference), "{levels:?}");
}

/// Every parameter of every registered stage ignores NaN/±inf: the value reads
/// back unchanged and the stage's output stays finite.
#[test]
fn every_stage_parameter_ignores_nonfinite_values() {
    // Names taken from each stage's `set_parameter` match.
    let params: &[(StageType, &[&str])] = &[
        (StageType::Preamp, &["gain", "bias"]),
        (
            StageType::Compressor,
            &["threshold", "ratio", "attack", "release", "makeup"],
        ),
        (StageType::ToneStack, &["bass", "mid", "treble", "presence"]),
        (StageType::PowerAmp, &["drive", "sag", "sag_release"]),
        (StageType::Level, &["gain"]),
        (
            StageType::NoiseGate,
            &[
                "threshold",
                "range",
                "attack",
                "hold",
                "release",
                "key_from_input",
            ],
        ),
        (
            StageType::MultibandSaturator,
            &[
                "low_drive",
                "mid_drive",
                "high_drive",
                "low_level",
                "mid_level",
                "high_level",
                "low_freq",
                "high_freq",
            ],
        ),
        (StageType::Nam, &["input_gain_db", "output_gain_db", "mix"]),
        (StageType::Delay, &["delay_time", "feedback", "mix"]),
        (StageType::Reverb, &["room_size", "damping", "mix"]),
        (StageType::Eq, &["band_0", "band_7", "band_15"]),
        (StageType::Tremolo, &["rate", "depth", "shape"]),
    ];
    assert_eq!(params.len(), StageType::ALL.len(), "a stage is missing");

    let stages = params
        .iter()
        .map(|&(kind, names)| {
            (
                format!("{kind:?}"),
                StageConfig::from(kind).to_runtime(SR_F32),
                names,
            )
        })
        // The input filters are not chain stages; the host automates their cutoff.
        .chain([FilterType::Highpass, FilterType::Lowpass].map(|ft| {
            let stage: Box<dyn Stage> = Box::new(FilterStage::new(ft, 1_000.0, SR_F32));
            (format!("{ft:?}"), stage, &["cutoff"][..])
        }));

    for (kind, mut stage, names) in stages {
        for &name in names {
            let before = stage
                .get_parameter(name)
                .unwrap_or_else(|e| panic!("{kind}.{name}: {e}"));
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert!(
                    stage.set_parameter(name, bad).is_err(),
                    "{kind}.{name} accepted {bad}"
                );
                let after = stage.get_parameter(name).unwrap();
                assert!(
                    after == before,
                    "{kind}.{name} = {bad} changed it from {before} to {after}"
                );
            }
            let mut block = sine_block(0);
            stage.process_block(&mut block);
            assert!(
                block.iter().all(|s| s.is_finite()),
                "{kind} went non-finite after {name} was set non-finite"
            );
        }
    }
}

/// Stage name, the stage built from non-finite arguments, and `(param, default)` pairs.
type ConstructorCase = (&'static str, Box<dyn Stage>, Vec<(&'static str, f32)>);

/// Every constructor that clamps takes a non-finite argument as that
/// parameter's default from the stage's config `Default`.
#[test]
fn clamping_constructors_fall_back_to_the_default() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let preamp = PreampConfig::default();
        let poweramp = PowerAmpConfig::default();
        let tonestack = ToneStackConfig::default();
        let multiband = MultibandSaturatorConfig::default();
        let delay = DelayConfig::default();
        let reverb = ReverbConfig::default();
        let tremolo = TremoloConfig::default();
        let eq = EqConfig::default();
        let nam = NamConfig::default();

        let cases: Vec<ConstructorCase> = vec![
            (
                "Preamp",
                Box::new(PreampStage::new(bad, bad, ClipperType::Soft, SR_F32)),
                vec![("gain", preamp.gain), ("bias", preamp.bias)],
            ),
            (
                "PowerAmp",
                Box::new(PowerAmpStage::new(
                    bad,
                    PowerAmpType::ClassAB,
                    bad,
                    bad,
                    SR_F32,
                )),
                vec![
                    ("drive", poweramp.drive),
                    ("sag", poweramp.sag),
                    ("sag_release", poweramp.sag_release),
                ],
            ),
            (
                "ToneStack",
                Box::new(ToneStackStage::new(
                    ToneStackModel::Modern,
                    bad,
                    bad,
                    bad,
                    bad,
                    SR_F32,
                )),
                vec![
                    ("bass", tonestack.bass),
                    ("mid", tonestack.mid),
                    ("treble", tonestack.treble),
                    ("presence", tonestack.presence),
                ],
            ),
            (
                "MultibandSaturator",
                Box::new(MultibandSaturatorStage::new(
                    bad, bad, bad, bad, bad, bad, bad, bad, SR_F32,
                )),
                vec![
                    ("low_drive", multiband.low_drive),
                    ("mid_drive", multiband.mid_drive),
                    ("high_drive", multiband.high_drive),
                    ("low_level", multiband.low_level),
                    ("mid_level", multiband.mid_level),
                    ("high_level", multiband.high_level),
                    ("low_freq", multiband.low_freq),
                    ("high_freq", multiband.high_freq),
                ],
            ),
            (
                "Delay",
                Box::new(DelayStage::new(bad, bad, bad, SR_F32)),
                vec![
                    ("delay_time", delay.delay_ms),
                    ("feedback", delay.feedback),
                    ("mix", delay.mix),
                ],
            ),
            (
                "Reverb",
                Box::new(ReverbStage::new(bad, bad, bad, SR_F32)),
                vec![
                    ("room_size", reverb.room_size),
                    ("damping", reverb.damping),
                    ("mix", reverb.mix),
                ],
            ),
            (
                "Tremolo",
                Box::new(TremoloStage::new(bad, bad, bad, SR_F32)),
                vec![
                    ("rate", tremolo.rate_hz),
                    ("depth", tremolo.depth),
                    ("shape", tremolo.shape),
                ],
            ),
            (
                "Eq",
                Box::new(EqStage::new([bad; NUM_BANDS], SR_F32)),
                vec![
                    ("band_0", eq.gains[0]),
                    ("band_7", eq.gains[7]),
                    ("band_15", eq.gains[15]),
                ],
            ),
            (
                "Nam",
                Box::new(
                    NamConfig {
                        input_gain_db: bad,
                        output_gain_db: bad,
                        mix: bad,
                        ..NamConfig::default()
                    }
                    .to_stage(SR_F32),
                ),
                vec![
                    ("input_gain_db", nam.input_gain_db),
                    ("output_gain_db", nam.output_gain_db),
                    ("mix", nam.mix),
                ],
            ),
        ];

        for (kind, mut stage, expected) in cases {
            for (name, want) in expected {
                let got = stage.get_parameter(name).unwrap();
                // NAM gains read back through 20·log10, hence the tolerance.
                assert!(
                    (got - want).abs() < 1e-4,
                    "{kind}::new({bad}) set {name} to {got}, default is {want}"
                );
            }
            let mut block = sine_block(0);
            stage.process_block(&mut block);
            assert!(
                block.iter().all(|s| s.is_finite()),
                "{kind}::new({bad}) produced non-finite output"
            );
        }
    }
}

/// The constructors that never clamped take a non-finite argument as the config default.
/// Expected values are the config literals at b5f67f9, so a wrong fallback constant fails.
#[test]
fn unclamped_constructors_fall_back_to_the_default() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let cases: Vec<ConstructorCase> = vec![
            (
                "Highpass",
                Box::new(FilterStage::new(FilterType::Highpass, bad, SR_F32)),
                vec![("cutoff", 100.0)],
            ),
            (
                "Lowpass",
                Box::new(FilterStage::new(FilterType::Lowpass, bad, SR_F32)),
                vec![("cutoff", 8_000.0)],
            ),
            ("Level", Box::new(LevelStage::new(bad)), vec![("gain", 1.0)]),
            (
                "Compressor",
                Box::new(CompressorStage::new(bad, bad, bad, bad, bad, SR_F32)),
                vec![
                    ("attack", 1.0),
                    ("release", 100.0),
                    ("threshold", -20.0),
                    ("ratio", 4.0),
                    ("makeup", 0.0),
                ],
            ),
            (
                "NoiseGate",
                Box::new(NoiseGateStage::new(bad, bad, bad, bad, bad, SR_F32)),
                vec![
                    ("threshold", -40.0),
                    ("range", -90.0),
                    ("attack", 0.5),
                    ("hold", 10.0),
                    ("release", 100.0),
                ],
            ),
        ];

        for (kind, mut stage, expected) in cases {
            for (name, want) in expected {
                let got = stage.get_parameter(name).unwrap();
                // dB parameters read back through 20·log10, hence the tolerance.
                assert!(
                    (got - want).abs() < 1e-4,
                    "{kind}::new({bad}) set {name} to {got}, default is {want}"
                );
            }
            let mut block = sine_block(0);
            stage.process_block(&mut block);
            assert!(
                block.iter().all(|s| s.is_finite()),
                "{kind}::new({bad}) produced non-finite output"
            );
        }

        // 120 bpm is what every caller passes; NaN used to give a tick every sample.
        assert_eq!(
            Metronome::new(bad, SR).bpm(),
            120.0,
            "Metronome::new({bad})"
        );
        let preset = Preset::new(
            "p".into(),
            Vec::new(),
            None,
            bad,
            0,
            InputFilterConfig::default(),
        );
        assert_eq!(preset.ir_gain, 1.0, "Preset::new(ir_gain = {bad})");
    }
}

/// Deterministic broadband test signal (LCG white noise at -12 dBFS).
fn noise(len: usize) -> Vec<f32> {
    let mut state: u32 = 0x1234_5678;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            0.25 * ((state >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0)
        })
        .collect()
}

fn render(stage: &mut MultibandSaturatorStage, input: &[f32]) -> Vec<f32> {
    input.iter().map(|&x| stage.process(x)).collect()
}

fn multiband(low_freq: f32, high_freq: f32) -> MultibandSaturatorStage {
    MultibandSaturatorStage::new(0.3, 0.5, 0.4, 1.0, 1.0, 1.0, low_freq, high_freq, SR_F32)
}

/// An out-of-range crossover is clamped where the filters are built, so moving the other
/// crossover later (which rebuilds every section from the stored values) cannot move it.
#[test]
fn moving_one_multiband_crossover_does_not_move_the_other() {
    let input = noise(4_096);

    // High crossover given above its 6 kHz limit; then the low one moves.
    let mut stage = multiband(200.0, 20_000.0);
    assert_eq!(
        render(&mut stage, &input),
        render(&mut multiband(200.0, 6_000.0), &input),
        "the high crossover was not built at its clamped 6 kHz"
    );
    stage.set_parameter("low_freq", 300.0).unwrap();
    stage.reset();
    assert_eq!(
        render(&mut stage, &input),
        render(&mut multiband(300.0, 6_000.0), &input),
        "moving the low crossover changed the high one"
    );

    // Low crossover given below its 50 Hz limit; then the high one moves.
    let mut stage = multiband(20.0, 2_500.0);
    assert_eq!(
        render(&mut stage, &input),
        render(&mut multiband(50.0, 2_500.0), &input),
        "the low crossover was not built at its clamped 50 Hz"
    );
    stage.set_parameter("high_freq", 4_000.0).unwrap();
    stage.reset();
    assert_eq!(
        render(&mut stage, &input),
        render(&mut multiband(50.0, 4_000.0), &input),
        "moving the high crossover changed the low one"
    );
}

/// A finite 3000-tap IR, long enough to reach the two-stage convolver's FFT tail.
fn finite_ir() -> Vec<f32> {
    (0..3_000)
        .map(|n| (-(n as f32) / 400.0).exp() * if n % 2 == 0 { 0.5 } else { -0.3 })
        .collect()
}

fn impulse_response(convolver: &mut Convolver, len: usize) -> Vec<f32> {
    (0..len)
        .map(|n| convolver.process_sample(if n == 0 { 1.0 } else { 0.0 }))
        .collect()
}

type NewConvolver = fn() -> Convolver;

/// `Convolver::set_ir` refuses non-finite coefficients and keeps the IR it had.
#[test]
fn convolver_set_ir_rejects_nonfinite_and_keeps_the_previous_ir() {
    let kinds: [(&str, NewConvolver); 2] = [
        ("Fir", || Convolver::new_fir(4_096)),
        ("TwoStage", Convolver::new_two_stage),
    ];
    for (kind, new) in kinds {
        let mut reference = new();
        reference.set_ir(&finite_ir()).unwrap();
        let expected = impulse_response(&mut reference, 4_096);

        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for at in [0, 10, 2_999] {
                let mut convolver = new();
                convolver.set_ir(&finite_ir()).unwrap();
                let mut ir = finite_ir();
                ir[at] = bad;
                assert!(
                    convolver.set_ir(&ir).is_err(),
                    "{kind} accepted {bad} at tap {at}"
                );
                assert!(convolver.has_ir(), "{kind} dropped its IR on {bad}");
                assert_eq!(
                    impulse_response(&mut convolver, 4_096),
                    expected,
                    "{kind}: {bad} at tap {at} changed the IR"
                );
            }
        }
    }
}

fn write_float_wav(path: &std::path::Path, samples: &[f32]) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SR as u32,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for &s in samples {
        writer.write_sample(s).unwrap();
    }
    writer.finalize().unwrap();
}

/// Run the IR load service over `dir`, ask it for `names`, and wait for it to finish:
/// dropping the handle joins the thread, so every swap it sent is already queued.
fn load_through_service(dir: &std::path::Path, handle: &EngineHandle, names: &[&str]) {
    let loader = IrLoader::new(dir, SR).unwrap();
    let service = load_service::spawn(loader, handle.clone(), SR, ConvolverType::Fir);
    for name in names {
        service.request_load(name);
    }
    drop(service);
}

/// A user WAV holding NaN or ±inf is rejected at load, off the RT thread, and the
/// engine keeps the IR it already had.
#[test]
fn nonfinite_ir_wav_keeps_the_previous_ir() {
    let dir = tempfile::TempDir::new().unwrap();
    // A 1 kHz decaying burst: in band, so the loader accepts the finite version.
    let good: Vec<f32> = (0..512)
        .map(|n| {
            let t = n as f32 / SR_F32;
            (-(n as f32) / 96.0).exp() * (std::f32::consts::TAU * 1_000.0 * t).sin()
        })
        .collect();
    write_float_wav(&dir.path().join("good.wav"), &good);
    let mut bad_names = Vec::new();
    for (tag, bad) in [
        ("nan", f32::NAN),
        ("inf", f32::INFINITY),
        ("neginf", f32::NEG_INFINITY),
    ] {
        let mut samples = good.clone();
        samples[10] = bad;
        let name = format!("bad_{tag}.wav");
        write_float_wav(&dir.path().join(&name), &samples);
        bad_names.push(name);
    }
    let bad_names: Vec<&str> = bad_names.iter().map(String::as_str).collect();

    let (mut engine, handle, _rx, _) = cab_engine(AmplifierChain::new());
    let (mut control, _control_handle, _control_rx, _) = cab_engine(AmplifierChain::new());

    load_through_service(dir.path(), &handle, &bad_names);
    let levels = run_blocks(&mut engine, WARMUP_BLOCKS, 4);
    let expected = run_blocks(&mut control, WARMUP_BLOCKS, 4);
    assert!(!engine.take_nonfinite_seen(), "a bad IR reached the engine");
    assert_eq!(
        levels, expected,
        "a non-finite IR replaced the previous one"
    );

    // The same path does swap a finite IR in, so the check above is not vacuous.
    load_through_service(dir.path(), &handle, &["good.wav"]);
    let levels = run_blocks(&mut engine, WARMUP_BLOCKS + 4, 4);
    let expected = run_blocks(&mut control, WARMUP_BLOCKS + 4, 4);
    assert_ne!(levels, expected, "the finite IR was never swapped in");
}

/// Rejected engine messages are counted for the GUI to read instead of logged on the
/// audio thread; accepted ones are not counted.
#[test]
fn rejected_engine_messages_are_counted() {
    let mut chain = AmplifierChain::new();
    chain.add_stage(Box::new(LevelStage::new(1.0)));
    let (mut engine, handle, _rx, _) = cab_engine(chain);
    assert_eq!(handle.rejected_messages(), 0);

    handle.set_parameter(0, "gain", 0.5); // accepted
    handle.set_parameter(0, "gain", f32::NAN); // non-finite
    handle.set_parameter(0, "gain", 5.0); // out of range
    handle.set_parameter(0, "nope", 0.5); // unknown name
    handle.set_parameter(3, "gain", 0.5); // no stage 3
    handle.replace_stage(3, Box::new(LevelStage::new(0.5)));
    handle.remove_stage(3);
    handle.set_stage_bypassed(3, true);
    run_blocks(&mut engine, WARMUP_BLOCKS, 1);

    assert_eq!(handle.rejected_messages(), 7);
}
