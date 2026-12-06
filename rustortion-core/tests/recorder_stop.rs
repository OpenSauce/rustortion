//! Stopping a recording through the engine must still finalise a valid WAV, off
//! the audio thread, whether or not the retired recorder reaches the drop thread.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hound::{SampleFormat, WavReader};
use rustortion_core::audio::engine::{Engine, EngineHandle};
use rustortion_core::audio::peak_meter::PeakMeter;
use rustortion_core::audio::rt_drop::RtDropHandle;
use rustortion_core::audio::samplers::Samplers;
use rustortion_core::metronome::Metronome;
use rustortion_core::tuner::Tuner;

const SAMPLE_RATE: usize = 48_000;
const SAMPLE_RATE_U32: u32 = 48_000;
const BLOCK: usize = 128;
const BLOCKS: usize = 20;

fn engine(rt_drop: RtDropHandle) -> (Engine, EngineHandle) {
    let (tuner, _) = Tuner::new(SAMPLE_RATE);
    let (peak_meter, _) = PeakMeter::new(SAMPLE_RATE);
    let samplers = Samplers::new(BLOCK, 1.0, SAMPLE_RATE).unwrap();
    let metronome = Metronome::new(120.0, SAMPLE_RATE);
    Engine::new(tuner, samplers, None, peak_meter, metronome, rt_drop).unwrap()
}

/// A ramp in [-0.5, 0.5) so every sample is distinct from its neighbours.
fn known_samples() -> Vec<f32> {
    (0..BLOCK * BLOCKS)
        .map(|i| f32::from(u8::try_from(i % 200).unwrap()) / 200.0 - 0.5)
        .collect()
}

/// Polls up to 5 s for the single WAV in `dir` to report `expected` samples.
fn wait_for_finalised_wav(dir: &Path, expected: usize) -> PathBuf {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let wav = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x == "wav"));
        if let Some(path) = wav
            && WavReader::open(&path).is_ok_and(|r| r.len() as usize == expected)
        {
            return path;
        }
        assert!(
            Instant::now() < deadline,
            "WAV in {} not finalised with {expected} samples within 5 s",
            dir.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn record_and_stop(rt_drop: RtDropHandle) {
    let tmp = tempfile::tempdir().unwrap();
    let (mut engine, handle) = engine(rt_drop);
    handle
        .start_recording(SAMPLE_RATE, tmp.path().to_str().unwrap(), BLOCK)
        .unwrap();

    let input = known_samples();
    let mut output = vec![0.0; BLOCK];
    for block in input.chunks(BLOCK) {
        engine.process(block, &mut output).unwrap();
    }
    handle.stop_recording();
    engine.process(&input[..BLOCK], &mut output).unwrap();

    // The writer emits interleaved stereo, the mono signal on both channels.
    let path = wait_for_finalised_wav(tmp.path(), 2 * input.len());
    let mut reader = WavReader::open(path).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.channels, 2);
    assert_eq!(spec.sample_rate, SAMPLE_RATE_U32);
    assert_eq!(spec.bits_per_sample, 16);
    assert_eq!(spec.sample_format, SampleFormat::Int);

    let samples: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
    for (i, (frame, &x)) in samples.chunks_exact(2).zip(&input).enumerate() {
        assert_eq!(frame[0], frame[1], "frame {i}: channels differ");
        let expected = x * f32::from(i16::MAX);
        assert!(
            (f32::from(frame[0]) - expected).abs() <= 1.0,
            "frame {i}: recorded {} expected {expected}",
            frame[0]
        );
    }
}

#[test]
fn stop_recording_finalises_wav_via_drop_thread() {
    let (rt_drop, rt_drop_rx) = RtDropHandle::new();
    let drop_thread = std::thread::spawn(move || rt_drop_rx.run());
    record_and_stop(rt_drop);
    // `record_and_stop` dropped the engine, which disconnects the drop channel.
    drop_thread.join().unwrap();
}

#[test]
fn stop_recording_finalises_wav_even_when_retire_leaks() {
    // Receiver dropped: `retire` leaks the recorder, so its `Drop` never runs.
    let (rt_drop, _) = RtDropHandle::new();
    record_and_stop(rt_drop);
}
