#![allow(clippy::pedantic, clippy::nursery)]

//! RL-4d2: an IR folder rescan reaches the load service — it lists from the new loader, reads
//! edited files again, and serves requests in the order they were sent.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rustortion_core::audio::engine::{Engine, EngineHandle, PreparedIr};
use rustortion_core::audio::rt_drop::RtDropReceiver;
use rustortion_core::ir::cabinet::{ConvolverType, DEFAULT_MAX_IR_MS, IrCabinet};
use rustortion_core::ir::convolver::Convolver;
use rustortion_core::ir::load_service;
use rustortion_core::ir::loader::IrLoader;

const SR: usize = 48_000;
const BLOCK: usize = 128;
/// Longer than the 512-sample test IRs, so one response leaves no tail for the next.
const RESPONSE_BLOCKS: usize = 8;

/// A scratch folder under the build directory (never /tmp), removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("ir-rescan-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    /// Write `<name>` as a 48 kHz float WAV holding a decaying `hz` burst (in band: a cab).
    fn write_burst(&self, name: &str, hz: f32) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: SR as u32,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(self.0.join(name), spec).unwrap();
        for n in 0..512 {
            let t = n as f32 / SR as f32;
            let sample = (-(n as f32) / 96.0).exp() * (std::f32::consts::TAU * hz * t).cos();
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An engine whose cabinet holds no IR yet.
fn engine() -> (Engine, EngineHandle, RtDropReceiver) {
    let cabinet = IrCabinet::new(ConvolverType::Fir, (SR * DEFAULT_MAX_IR_MS) / 1000);
    Engine::new_for_plugin(SR, BLOCK, Some(cabinet), 1.0).expect("engine should construct")
}

/// The engine's answer to one impulse: its cabinet's IR as it plays.
fn response(engine: &mut Engine) -> Vec<f32> {
    let mut played = Vec::with_capacity(RESPONSE_BLOCKS * BLOCK);
    let mut output = vec![0.0_f32; BLOCK];
    for block in 0..RESPONSE_BLOCKS {
        let mut input = vec![0.0_f32; BLOCK];
        if block == 0 {
            input[0] = 0.5;
        }
        engine.process(&input, &mut output).unwrap();
        played.extend_from_slice(&output);
    }
    played
}

/// What an engine plays with `dir`'s `name` installed directly, with no load service.
fn direct(dir: &Path, name: &str) -> Vec<f32> {
    let coefficients = IrLoader::new(dir, SR).unwrap().load_by_name(name).unwrap();
    let mut convolver = Convolver::new_fir(coefficients.len());
    convolver.set_ir(&coefficients).unwrap();
    let (mut engine, handle, _rx) = engine();
    handle.swap_ir_convolver(PreparedIr {
        name: name.to_owned(),
        convolver: Box::new(convolver),
    });
    response(&mut engine)
}

fn service(dir: &Path, handle: &EngineHandle) -> load_service::IrLoadHandle {
    let loader = IrLoader::new(dir, SR).unwrap();
    load_service::spawn(loader, handle.clone(), SR, ConvolverType::Fir)
}

#[test]
fn a_file_added_after_the_service_started_loads_once_the_loader_is_replaced() {
    let dir = Scratch::new("added");
    dir.write_burst("a.wav", 1_000.0);
    let (mut engine, handle, _rx) = engine();
    let service = service(dir.path(), &handle);
    service.request_load("a.wav");

    dir.write_burst("b.wav", 2_500.0);
    service.replace_loader(IrLoader::open_existing(dir.path(), SR).unwrap());
    service.request_load("b.wav");
    // Joins the thread: every swap it sent is queued.
    drop(service);

    let (a, b) = (direct(dir.path(), "a.wav"), direct(dir.path(), "b.wav"));
    assert_ne!(a, b, "the two files must be two cabs");
    assert_eq!(
        response(&mut engine),
        b,
        "the engine does not play the new file"
    );
}

#[test]
fn a_file_edited_in_place_is_read_again_after_the_loader_is_replaced() {
    let dir = Scratch::new("edited");
    dir.write_burst("a.wav", 1_000.0);
    let old = direct(dir.path(), "a.wav");
    let (mut engine, handle, _rx) = engine();
    let service = service(dir.path(), &handle);
    service.request_load("a.wav");
    // Wait (at most 10 s) until the old content plays, so it is in the service's cache.
    let mut cached = false;
    for _ in 0..1_000 {
        if response(&mut engine) == old {
            cached = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(cached, "the first load never reached the engine");

    dir.write_burst("a.wav", 2_500.0);
    service.replace_loader(IrLoader::open_existing(dir.path(), SR).unwrap());
    service.request_load("a.wav");
    drop(service);

    let new = direct(dir.path(), "a.wav");
    assert_ne!(new, old, "the edit must change the cab");
    assert_eq!(
        response(&mut engine),
        new,
        "the cached coefficients survived the rescan"
    );
}

#[test]
fn a_load_sent_before_the_replacement_is_served_by_the_old_loader() {
    let (old_dir, new_dir) = (Scratch::new("fifo-old"), Scratch::new("fifo-new"));
    old_dir.write_burst("x.wav", 1_000.0);
    let (mut engine, handle, _rx) = engine();
    let passthrough = response(&mut engine);
    let service = service(old_dir.path(), &handle);
    service.request_load("x.wav");
    // The new loader does not list `x.wav`: only the old one can serve the request above.
    service.replace_loader(IrLoader::open_existing(new_dir.path(), SR).unwrap());
    // After the replacement the name is gone, so this one installs nothing.
    service.request_load("x.wav");
    drop(service);

    let x = direct(old_dir.path(), "x.wav");
    assert_ne!(x, passthrough);
    assert_eq!(response(&mut engine), x);
}
