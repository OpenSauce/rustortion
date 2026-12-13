//! The standalone's IR folder: its file list, the off-RT load service, and the rescan (N-1).
//! Free of JACK, so the rescan is tested against a plain core `Engine`.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use log::warn;
use rustortion_core::audio::engine::EngineHandle;
use rustortion_core::ir::cabinet::ConvolverType;
use rustortion_core::ir::load_service::{self, IrLoadHandle};
use rustortion_core::ir::loader::IrLoader;

pub struct IrFolder {
    /// Absolute, resolved once at start: the path shown, opened and rescanned.
    dir: PathBuf,
    sample_rate: usize,
    convolver_type: ConvolverType,
    engine: EngineHandle,
    /// `None` until a scan succeeds: a start with an unreadable folder has no service.
    /// Both locks are taken on the GUI thread only.
    service: Mutex<Option<IrLoadHandle>>,
    names: Mutex<Vec<String>>,
}

impl IrFolder {
    /// Scan `dir` (created if missing) and start the load service over it.
    pub fn open(
        dir: &Path,
        sample_rate: usize,
        convolver_type: ConvolverType,
        engine: EngineHandle,
    ) -> Self {
        let (service, names) = match IrLoader::new(dir, sample_rate) {
            Ok(loader) => {
                let names = loader.available_ir_names();
                let service =
                    load_service::spawn(loader, engine.clone(), sample_rate, convolver_type);
                (Some(service), names)
            }
            Err(e) => {
                warn!("Failed to load IR directory: {e}");
                (None, Vec::new())
            }
        };
        Self {
            // After the scan, which creates a missing folder: only an existing one canonicalises.
            dir: resolved(dir),
            sample_rate,
            convolver_type,
            engine,
            service: Mutex::new(service),
            names: Mutex::new(names),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The IR names of the last successful scan.
    pub fn names(&self) -> Vec<String> {
        self.lock_names().clone()
    }

    pub fn request_load(&self, name: &str) {
        if let Some(service) = self.lock_service().as_ref() {
            service.request_load(name);
        }
    }

    pub fn preload(&self, names: &[String]) {
        if let Some(service) = self.lock_service().as_ref() {
            for name in names {
                service.preload(name);
            }
        }
    }

    /// Scan the folder again and hand the service the new list; a start that had no service
    /// gets one here. Returns the number of IRs listed; a missing folder is an error.
    pub fn rescan(&self) -> Result<usize, String> {
        let loader =
            IrLoader::open_existing(&self.dir, self.sample_rate).map_err(|e| format!("{e:#}"))?;
        let names = loader.available_ir_names();
        {
            let mut service = self.lock_service();
            match service.as_ref() {
                Some(running) => running.replace_loader(loader),
                None => {
                    *service = Some(load_service::spawn(
                        loader,
                        self.engine.clone(),
                        self.sample_rate,
                        self.convolver_type,
                    ));
                }
            }
        }
        // Published after the service has the loader, so a pick from the new list finds its file.
        let count = names.len();
        *self.lock_names() = names;
        Ok(count)
    }

    fn lock_service(&self) -> MutexGuard<'_, Option<IrLoadHandle>> {
        self.service.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_names(&self) -> MutexGuard<'_, Vec<String>> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `dir` as an absolute path: canonical when it exists, else joined to the working directory.
pub(crate) fn resolved(dir: &Path) -> PathBuf {
    dir.canonicalize()
        .or_else(|_| std::path::absolute(dir))
        .unwrap_or_else(|_| dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustortion_core::audio::engine::{Engine, PreparedIr};
    use rustortion_core::audio::peak_meter::PeakMeter;
    use rustortion_core::audio::rt_drop::RtDropHandle;
    use rustortion_core::audio::samplers::Samplers;
    use rustortion_core::ir::cabinet::{DEFAULT_MAX_IR_MS, IrCabinet};
    use rustortion_core::ir::convolver::Convolver;
    use rustortion_core::metronome::Metronome;
    use rustortion_core::tuner::Tuner;
    use std::fs;

    const SR: usize = 48_000;
    const BLOCK: usize = 128;
    /// Longer than the 512-sample test IRs, so one response holds a whole IR.
    const RESPONSE_BLOCKS: usize = 8;
    const KIND: ConvolverType = ConvolverType::Fir;

    /// The scratch root, relative to the crate directory tests run in.
    const SCRATCH_ROOT: &str = "../target/ir-folder-tests";

    /// A scratch folder under the build directory (never /tmp), removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(SCRATCH_ROOT)
                .join(Self::leaf(name));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn leaf(name: &str) -> String {
            format!("{name}-{}", std::process::id())
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Write `path` as a 48 kHz float WAV holding a decaying `hz` burst (in band: a cab).
    fn write_burst(path: &Path, hz: f32) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: SR as u32,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for n in 0..512 {
            let t = n as f32 / SR as f32;
            let sample = (-(n as f32) / 96.0).exp() * (std::f32::consts::TAU * hz * t).cos();
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
    }

    /// An engine as `Manager::new` builds it, its cabinet holding no IR yet.
    fn engine() -> (Engine, EngineHandle) {
        let (tuner, _) = Tuner::new(SR);
        let (peak_meter, _) = PeakMeter::new(SR);
        Engine::new(
            tuner,
            Samplers::new(BLOCK, 1.0, SR).unwrap(),
            Some(IrCabinet::new(KIND, (SR * DEFAULT_MAX_IR_MS) / 1000)),
            peak_meter,
            Metronome::new(120.0, SR),
            RtDropHandle::new().0,
        )
        .unwrap()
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

    /// What an engine plays with the file at `path` installed directly, with no load service.
    fn direct(path: &Path) -> Vec<f32> {
        let loader = IrLoader::new(path.parent().unwrap(), SR).unwrap();
        let coefficients = loader.load_ir(path).unwrap();
        let mut convolver = Convolver::new_fir(coefficients.len());
        convolver.set_ir(&coefficients).unwrap();
        let (mut engine, handle) = engine();
        handle.swap_ir_convolver(PreparedIr {
            name: String::new(),
            convolver: Box::new(convolver),
        });
        response(&mut engine)
    }

    #[test]
    fn a_rescan_lists_a_file_added_after_start_and_the_service_can_load_it() {
        let dir = Scratch::new("added");
        write_burst(&dir.path().join("a.wav"), 1_000.0);
        let (mut engine, handle) = engine();
        let folder = IrFolder::open(dir.path(), SR, KIND, handle);
        assert_eq!(folder.names(), ["a.wav"]);

        write_burst(&dir.path().join("b.wav"), 2_500.0);
        assert_eq!(folder.names(), ["a.wav"], "the list moves only on a rescan");
        assert_eq!(folder.rescan(), Ok(2));
        assert_eq!(folder.names(), ["a.wav", "b.wav"]);

        folder.request_load("b.wav");
        // Dropping the folder joins the service: every swap it sent is queued.
        drop(folder);
        let (a, b) = (
            direct(&dir.path().join("a.wav")),
            direct(&dir.path().join("b.wav")),
        );
        assert_ne!(a, b, "the two files must be two cabs");
        assert_eq!(response(&mut engine), b, "the listed file did not load");
    }

    #[test]
    fn a_start_with_no_readable_folder_gets_its_service_from_the_first_good_rescan() {
        let scratch = Scratch::new("late");
        // The folder's parent is a file, so the start-up scan can neither read nor create it.
        let parent = scratch.path().join("parent");
        fs::write(&parent, "").unwrap();
        let ir_dir = parent.join("irs");
        let (mut engine, handle) = engine();
        let passthrough = response(&mut engine);
        let folder = IrFolder::open(&ir_dir, SR, KIND, handle);
        assert!(folder.names().is_empty());
        assert!(folder.dir().is_absolute());
        // No service: the load is dropped, and the rescan says the folder is not there.
        folder.request_load("a.wav");
        let err = folder.rescan().unwrap_err();
        assert!(err.contains("not found"), "{err}");
        assert!(err.contains("irs"), "{err}");

        fs::remove_file(&parent).unwrap();
        fs::create_dir_all(&ir_dir).unwrap();
        write_burst(&ir_dir.join("a.wav"), 1_000.0);
        assert_eq!(folder.rescan(), Ok(1));
        assert_eq!(folder.names(), ["a.wav"]);
        folder.request_load("a.wav");
        drop(folder);

        let a = direct(&ir_dir.join("a.wav"));
        assert_ne!(a, passthrough);
        assert_eq!(response(&mut engine), a, "no service was started");
    }

    #[test]
    fn a_rescan_of_a_folder_that_is_gone_is_an_error_and_keeps_the_list() {
        let scratch = Scratch::new("gone");
        let ir_dir = scratch.path().join("impulse_responses");
        fs::create_dir(&ir_dir).unwrap();
        write_burst(&ir_dir.join("a.wav"), 1_000.0);
        let folder = IrFolder::open(&ir_dir, SR, KIND, engine().1);
        fs::remove_dir_all(&ir_dir).unwrap();

        let err = folder.rescan().unwrap_err();
        assert!(err.contains("impulse_responses"), "{err}");
        assert!(err.contains("not found"), "{err}");
        assert!(!ir_dir.exists(), "the rescan created the folder");
        assert_eq!(folder.names(), ["a.wav"]);
    }

    #[test]
    fn the_folder_is_shown_as_an_absolute_canonical_path() {
        // As the default `./impulse_responses` is: relative to the working directory.
        let scratch = Scratch::new("shown");
        let relative = Path::new(SCRATCH_ROOT).join(Scratch::leaf("shown"));
        assert!(relative.is_relative());
        let folder = IrFolder::open(&relative, SR, KIND, engine().1);
        assert!(folder.dir().is_absolute());
        assert_eq!(folder.dir(), scratch.path().canonicalize().unwrap());
        // No `..` left for the player to work out.
        assert!(!folder.dir().to_string_lossy().contains(".."));
    }
}
