use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use jack::{AsyncClient, Client, ClientOptions};
use log::{error, info, warn};

use crate::audio::ir_folder::{self, IrFolder};
use crate::audio::jack::{NotificationHandler, ProcessHandler};
use crate::settings::{AudioSettings, Settings};
use rustortion_core::amp::stages::{StageMeter, clipper};
use rustortion_core::audio::engine::Engine;
use rustortion_core::audio::engine::EngineHandle;
use rustortion_core::audio::engine::clamp_trim_db;
use rustortion_core::audio::peak_meter::{PeakMeter, PeakMeterHandle};
use rustortion_core::audio::rt_drop::RtDropHandle;
use rustortion_core::audio::samplers::Samplers;
use rustortion_core::audio::stage_meters::StageMetersHandle;
use rustortion_core::ir::cabinet::{ConvolverType, DEFAULT_MAX_IR_MS, IrCabinet};
use rustortion_core::metronome::Metronome;
use rustortion_core::nam::{NamLoader, registry as nam_registry};
use rustortion_core::tuner::{Tuner, TunerHandle};

pub struct Manager {
    active_client: AsyncClient<NotificationHandler, ProcessHandler>,
    current_settings: Settings,
    tuner_handle: TunerHandle,
    engine_handle: EngineHandle,
    peak_meter_handle: PeakMeterHandle,
    input_meter_handle: PeakMeterHandle,
    stage_meters: StageMetersHandle,
    xrun_count: Arc<AtomicU64>,
    ir_folder: IrFolder,
    /// Live NAM models directory — the single source of truth the NAM tab
    /// displays and rescans. Updated whenever a rescan succeeds (from the
    /// settings dialog or the NAM tab) so the displayed path never drifts.
    nam_dir: Mutex<NamDir>,
}

/// The NAM models folder two ways: as stored in settings (what a rescan scans) and as the
/// NAM tab shows and opens it, absolute (N-1).
struct NamDir {
    stored: String,
    shown: PathBuf,
}

impl NamDir {
    /// Resolve after the scan, which creates a missing folder: only an existing one canonicalises.
    fn new(stored: &str) -> Self {
        Self {
            stored: stored.to_owned(),
            shown: ir_folder::resolved(Path::new(stored)),
        }
    }
}

impl Manager {
    pub fn new(settings: Settings) -> Result<Self> {
        clipper::init();

        // A hint, not an assertion: this also fires when libjack is missing
        // entirely, or on a version mismatch where a server *is* running.
        let (client, _) = Client::new("rustortion", ClientOptions::NO_START_SERVER).context(
            "could not connect to a JACK server — is PipeWire/JACK installed and running?",
        )?;

        let sample_rate = client.sample_rate() as usize;
        let buffer_size = client.buffer_size() as usize;

        let (tuner, tuner_handle) = Tuner::new(sample_rate);
        let (peak_meter, peak_meter_handle) = PeakMeter::new(sample_rate);
        let samplers = Samplers::new(
            buffer_size,
            settings.audio.oversampling_factor.into(),
            sample_rate,
        )?;
        let mut metronome = Metronome::new(120.0, sample_rate);
        metronome.load_wav_file("click.wav");

        let convolver_type = ConvolverType::default();
        let max_ir_samples = (sample_rate * DEFAULT_MAX_IR_MS) / 1000;

        match load_nam_models(&settings.nam_dir) {
            Ok(count) => info!("Loaded {count} NAM model(s)"),
            Err(e) => warn!("Failed to load NAM directory: {e}"),
        }

        let ir_cabinet = Some(IrCabinet::new(convolver_type, max_ir_samples));

        let (rt_drop_handle, rt_drop_rx) = RtDropHandle::new();

        let (mut engine, engine_handle) = Engine::new(
            tuner,
            samplers,
            ir_cabinet,
            peak_meter,
            metronome,
            rt_drop_handle,
        )?;
        // Before the engine moves to the audio thread, so the saved trims apply with no fade-in.
        let (input_trim_db, output_trim_db) = settings_trims_db(&settings);
        engine.set_trims_db(input_trim_db, output_trim_db);
        let (input_meter_handle, stage_meters) = engine_meters(&engine)?;

        let _rt_drop_thread = std::thread::Builder::new()
            .name("rt-drop-service".into())
            .spawn(move || rt_drop_rx.run())
            .expect("Failed to spawn RT drop service thread");

        let ir_folder = IrFolder::open(
            std::path::Path::new(&settings.ir_dir),
            sample_rate,
            convolver_type,
            engine_handle.clone(),
        );

        let jack_handler =
            ProcessHandler::new(&client, engine).context("failed to create process handler")?;

        let xrun_count = Arc::new(AtomicU64::new(0));
        let notification_handler = NotificationHandler::new(xrun_count.clone());

        let active_client = client
            .activate_async(notification_handler, jack_handler)
            .context("failed to activate async client")?;

        let manager = Self {
            active_client,
            nam_dir: Mutex::new(NamDir::new(&settings.nam_dir)),
            current_settings: settings.clone(),
            tuner_handle,
            engine_handle,
            peak_meter_handle,
            input_meter_handle,
            stage_meters,
            xrun_count,
            ir_folder,
        };

        manager.connect_ports(&settings.audio);

        Ok(manager)
    }

    /// Connect audio ports based on settings
    fn connect_ports(&self, settings: &AudioSettings) {
        let client = self.active_client.as_client();

        try_connect(client, &settings.input_port, "rustortion:in_port");
        try_connect(
            client,
            "rustortion:out_port_left",
            &settings.output_left_port,
        );
        try_connect(
            client,
            "rustortion:out_port_right",
            &settings.output_right_port,
        );
        try_connect(
            client,
            "rustortion:metronome_out_port",
            &settings.metronome_out_port,
        );
    }

    pub const fn engine(&self) -> &EngineHandle {
        &self.engine_handle
    }

    pub const fn tuner(&self) -> &TunerHandle {
        &self.tuner_handle
    }

    pub const fn peak_meter(&self) -> &PeakMeterHandle {
        &self.peak_meter_handle
    }

    /// Input level after the input trim (the tuner taps before it), before the input filters.
    pub const fn input_meter(&self) -> &PeakMeterHandle {
        &self.input_meter_handle
    }

    /// Take the stage readings into `out`; see [`StageMetersHandle::take_into`]. Destructive.
    pub fn take_stage_meters(&self, out: &mut [Option<StageMeter>]) -> Option<u32> {
        self.stage_meters.take_into(out)
    }

    pub fn xrun_count(&self) -> u64 {
        self.xrun_count.load(Ordering::Relaxed)
    }

    pub fn cpu_load(&self) -> f32 {
        self.active_client.as_client().cpu_load()
    }

    /// Reconnect with new settings
    pub fn apply_settings(&mut self, new_settings: AudioSettings) -> Result<()> {
        info!("Applying new audio settings");

        // Disconnect existing connections
        self.disconnect_all();

        // Update settings
        self.current_settings.audio = new_settings.clone();

        self.connect_ports(&new_settings);

        Ok(())
    }

    /// Disconnect all audio connections
    pub fn disconnect_all(&self) {
        let client = self.active_client.as_client();

        try_disconnect(client, "rustortion:in_port");
        try_disconnect(client, "rustortion:out_port_left");
        try_disconnect(client, "rustortion:out_port_right");
        try_disconnect(client, "rustortion:metronome_out_port");
    }

    /// Get available input ports
    pub fn get_available_inputs(&self) -> Vec<String> {
        self.active_client
            .as_client()
            .ports(None, Some("audio"), jack::PortFlags::IS_OUTPUT)
            .into_iter()
            .filter(|p| !p.starts_with("rustortion:"))
            .collect()
    }

    /// Get available output ports
    pub fn get_available_outputs(&self) -> Vec<String> {
        self.active_client
            .as_client()
            .ports(None, Some("audio"), jack::PortFlags::IS_INPUT)
            .into_iter()
            .filter(|p| !p.starts_with("rustortion:"))
            .collect()
    }

    /// The IR names of the last scan of the IR folder.
    pub fn get_available_irs(&self) -> Vec<String> {
        self.ir_folder.names()
    }

    /// The IR folder as an absolute path, resolved at start.
    pub fn ir_dir(&self) -> &std::path::Path {
        self.ir_folder.dir()
    }

    /// Re-scan the IR folder (GUI thread; the audio callback is not involved). Returns the
    /// number of IRs now listed, or an error string: a missing folder is one.
    pub fn rescan_irs(&self) -> Result<usize, String> {
        let dir = self.ir_folder.dir().display();
        match self.ir_folder.rescan() {
            Ok(count) => {
                info!("Rescanned IR folder '{dir}': {count} IR(s) listed");
                Ok(count)
            }
            Err(e) => {
                error!("Failed to rescan IR folder '{dir}': {e}");
                Err(e)
            }
        }
    }

    pub fn request_ir_load(&self, name: &str) {
        self.ir_folder.request_load(name);
    }

    pub fn clear_ir(&self) {
        self.engine_handle.clear_ir();
    }

    pub fn preload_irs(&self, names: &[String]) {
        self.ir_folder.preload(names);
    }

    pub const fn current_oversampling_factor(&self) -> u32 {
        self.current_settings.audio.oversampling_factor
    }

    /// The `(input, output)` trims in dB the engine started with, clamped to the trim range.
    pub const fn startup_trims_db(&self) -> (f32, f32) {
        settings_trims_db(&self.current_settings)
    }

    /// Re-scan `dir` for `*.nam` files and re-register them in the global NAM
    /// registry, replacing any previously loaded models. Runs off the real-time
    /// thread (settings dialog action), so scanning/parsing here is fine.
    ///
    /// Returns the number of models now available, or an error string on failure.
    pub fn rescan_nam_models(&self, dir: &str) -> Result<usize, String> {
        match load_nam_models(dir) {
            Ok(count) => {
                // Keep the live directory in sync so `nam_dir()` (the source of
                // truth the NAM tab displays/rescans) reflects the path
                // that was just scanned.
                if let Ok(mut d) = self.nam_dir.lock() {
                    *d = NamDir::new(dir);
                }
                info!("Rescanned NAM directory '{dir}': {count} model(s) loaded");
                Ok(count)
            }
            Err(e) => {
                error!("Failed to rescan NAM directory '{dir}': {e:#}");
                // The root cause alone: the status line already says what failed.
                Err(e.root_cause().to_string())
            }
        }
    }

    /// The NAM models directory currently in use — the same source of truth the
    /// settings dialog edits and rescans against. Returns the last successfully
    /// scanned directory (or the configured default if none has been scanned).
    pub fn nam_dir(&self) -> String {
        self.nam_dir.lock().map_or_else(
            |_| self.current_settings.nam_dir.clone(),
            |d| d.stored.clone(),
        )
    }

    /// [`Self::nam_dir`] as an absolute path, for the NAM tab to show and open (N-1).
    pub fn nam_dir_shown(&self) -> PathBuf {
        self.nam_dir.lock().map_or_else(
            |_| ir_folder::resolved(Path::new(&self.current_settings.nam_dir)),
            |d| d.shown.clone(),
        )
    }

    pub fn sample_rate(&self) -> usize {
        self.active_client.as_client().sample_rate() as usize
    }

    pub fn buffer_size(&self) -> usize {
        self.active_client.as_client().buffer_size() as usize
    }
}

/// The saved trims, clamped as the engine applies them (NaN reads as 0 dB).
const fn settings_trims_db(settings: &Settings) -> (f32, f32) {
    (
        clamp_trim_db(settings.input_trim_db),
        clamp_trim_db(settings.output_trim_db),
    )
}

/// The meters the GUI reads, taken before the engine moves to the audio thread.
fn engine_meters(engine: &Engine) -> Result<(PeakMeterHandle, StageMetersHandle)> {
    let input = engine
        .input_meter_handle()
        .context("standalone engine has no input meter")?;
    Ok((input, engine.stage_meters_handle()))
}

/// Build a fresh [`NamLoader`] from `dir` and re-populate the global NAM
/// registry. Rebuilding the loader is the rescan idiom: `init_from_loader`
/// clears and repopulates the registry. Returns the number of models loaded.
fn load_nam_models(dir: &str) -> Result<usize> {
    let loader = NamLoader::new(std::path::Path::new(dir))?;
    let count = loader.available_names().len();
    nam_registry::init_from_loader(&loader);
    Ok(count)
}

fn try_connect(client: &Client, src: &str, dst: &str) {
    if let Err(e) = client.connect_ports_by_name(src, dst) {
        warn!("Failed to connect '{src}' -> '{dst}': {e}");
    } else {
        info!("Connected: {src} -> {dst}");
    }
}

fn try_disconnect(client: &Client, port_name: &str) {
    if let Some(port) = client.port_by_name(port_name) {
        client.disconnect(&port).unwrap_or_else(|e| {
            error!("Failed to disconnect {port_name}: {e}");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustortion_core::amp::chain::AmplifierChain;
    use rustortion_core::amp::stages::noise_gate::NoiseGateStage;

    /// The handle `Manager::new` keeps, read after the engine has moved to another thread (as
    /// under JACK) through the `take_into` the backend forwards.
    #[test]
    fn the_kept_handle_reads_the_gate_meter_the_moved_engine_publishes() {
        const SR: usize = 48_000;
        const BLOCK: usize = 256;
        let (tuner, _) = Tuner::new(SR);
        let (peak_meter, _) = PeakMeter::new(SR);
        let (mut engine, handle) = Engine::new(
            tuner,
            Samplers::new(BLOCK, 1.0, SR).unwrap(),
            None,
            peak_meter,
            Metronome::new(120.0, SR),
            RtDropHandle::new().0,
        )
        .unwrap();
        let (_, stage_meters) = engine_meters(&engine).unwrap();
        let mut chain = AmplifierChain::new();
        // thr −40 dB, range −20 dB: silence holds it closed at 10^(−20/20) = 0.1.
        chain.add_stage(Box::new(NoiseGateStage::new(
            -40.0, -20.0, 1.0, 10.0, 100.0, SR as f32,
        )));
        handle.set_amp_chain(chain);
        std::thread::spawn(move || {
            let input = vec![0.0; BLOCK];
            let mut output = vec![0.0; BLOCK];
            engine.process(&input, &mut output).unwrap();
        })
        .join()
        .unwrap();

        let mut out = [None; 2];
        // One structural edit (the SetAmpChain) since the engine was built.
        assert_eq!(stage_meters.take_into(&mut out), Some(1));
        let gate = out[0].expect("the gate published");
        assert!((gate.gain - 0.1).abs() < 1e-6, "gain {}", gate.gain);
        assert_eq!(gate.level, 0.0);
        assert!(!gate.open);
        assert_eq!(out[1], None);
    }

    /// N-1: the default `./nam` is relative to the working directory; the NAM tab shows
    /// where that is, and the rescan keeps scanning the folder as stored.
    #[test]
    fn a_relative_models_folder_is_shown_absolute_and_stored_as_typed() {
        // Tests run in the crate directory; the scratch folder is under the build directory.
        let relative = format!("../target/nam-dir-tests/shown-{}", std::process::id());
        let on_disk = Path::new(env!("CARGO_MANIFEST_DIR")).join(&relative);
        std::fs::create_dir_all(&on_disk).unwrap();
        let dir = NamDir::new(&relative);
        let canonical = on_disk.canonicalize().unwrap();
        std::fs::remove_dir_all(&on_disk).unwrap();

        assert_eq!(dir.stored, relative);
        assert!(dir.shown.is_absolute());
        assert_eq!(dir.shown, canonical);
        assert!(!dir.shown.to_string_lossy().contains(".."));

        // Not there (and not created by this): still absolute, under the working directory.
        let missing = NamDir::new("./nam-dir-tests-not-here");
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(missing.shown, cwd.join("nam-dir-tests-not-here"));
    }
}
