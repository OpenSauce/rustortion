//! A [`ParamBackend`] serving fixed data, so scene renders never touch an engine, a disk or a clock.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use rustortion_core::amp::stages::StageMeter;
use rustortion_core::audio::peak_meter::PeakMeterInfo;
use rustortion_core::preset::InputFilterConfig;
use rustortion_core::preset::stage_config::StageConfig;
use rustortion_core::tuner::TunerInfo;

use crate::backend::{Capabilities, ExternalEvent, NamCatalog, ParamBackend};

/// Device rate every scene runs at.
pub const SCENE_SAMPLE_RATE: u32 = 48_000;

/// The IR list every scene offers, in the order a real scan returns it.
pub const SCENE_IRS: &[&str] = &[
    "Jesterdyne/AX1500g/4x12-classic",
    "Jesterdyne/AX1500g/4x12-vintage",
    "Jesterdyne/Engl/e606-center-02",
    "Misc/Small Room 2x12",
    "Science Amplification/V30 Blend",
    // Factory preset "Bitey"'s IR, which ships in `impulse_responses/`.
    "Jesterdyne/Engl/sm57-right-01.wav",
];

/// The standalone scenes' IR folder: an absolute path, as the standalone resolves its own.
pub const SCENE_STANDALONE_IR_DIR: &str = "/home/player/rustortion/impulse_responses";

/// The standalone scenes' models folder: absolute too, as the standalone shows its own.
pub const SCENE_STANDALONE_NAM_DIR: &str = "/home/player/rustortion/nam";

/// A models folder long enough to wrap in the how-to block at 800 (NE-25).
pub const SCENE_LONG_NAM_DIR: &str =
    "/run/media/player/Samsung T7/Guitar/Neural Amp Modeler/Captures 2026/TONE3000 downloads";

/// An IR a preset names that [`SCENE_IRS`] lacks, as after a rename in the IR folder.
pub const SCENE_MISSING_IR: &str = "Jesterdyne/AX1500g/4x12-old-name";

/// OUT peak reading the scenes show: −12.5 dBFS, not clipping.
pub const SCENE_PEAK_DB: f32 = -12.5;
/// IN peak reading the scenes show (SG-2's example).
pub const SCENE_IN_PEAK_DB: f32 = -18.4;

/// D-8: what every tuner poll reads, A 3 cents sharp, in tune.
pub fn scene_tuner_info() -> TunerInfo {
    TunerInfo {
        frequency: Some(110.3),
        note: Some("A".to_owned()),
        cents_off: Some(3.0),
        in_tune: true,
    }
}

/// Answers every query from constants and ignores every command but the trims, which it
/// holds so a scene can move them.
pub struct SceneBackend {
    capabilities: Capabilities,
    models_dir: &'static str,
    ir_dir: &'static str,
    /// Readings every take returns, by chain position (NG-4).
    stage_meters: &'static [Option<StageMeter>],
    /// The IN and OUT peaks every poll reads, in dBFS.
    peaks_db: (f32, f32),
    /// The trims in dB, as `f32` bits.
    input_trim: AtomicU32,
    output_trim: AtomicU32,
    /// The catalog state a scene shows in place of the process-wide registry's; `None` reads it.
    nam_catalog: Option<NamCatalog>,
}

/// A meter reading at `db`.
fn reading(db: f32) -> PeakMeterInfo {
    PeakMeterInfo {
        peak_db: db,
        peak_linear: 10f32.powf(db / 20.0),
        is_clipping: db >= -0.45,
    }
}

impl SceneBackend {
    /// The plugin's capabilities and the plugin's NAM and IR folders as a user would see them.
    pub const fn plugin() -> Self {
        Self::new(
            Capabilities::plugin(),
            "~/.config/rustortion/nam",
            "~/.config/rustortion/impulse_responses",
        )
    }

    /// The standalone's capabilities, and its NAM and IR folders as the standalone shows
    /// them: absolute.
    pub const fn standalone() -> Self {
        Self::new(
            Capabilities::standalone(),
            SCENE_STANDALONE_NAM_DIR,
            SCENE_STANDALONE_IR_DIR,
        )
    }

    const fn new(
        capabilities: Capabilities,
        models_dir: &'static str,
        ir_dir: &'static str,
    ) -> Self {
        Self {
            capabilities,
            models_dir,
            ir_dir,
            stage_meters: &[],
            peaks_db: (SCENE_IN_PEAK_DB, SCENE_PEAK_DB),
            input_trim: AtomicU32::new(0),
            output_trim: AtomicU32::new(0),
            nam_catalog: None,
        }
        .without_stage_meters()
    }

    /// Every poll from now on reads these IN and OUT peaks, in dBFS.
    pub const fn set_peaks_db(&mut self, input: f32, output: f32) {
        self.peaks_db = (input, output);
    }

    /// Every `nam_catalog` from now on answers `catalog`, whatever the registry holds; `None`
    /// goes back to the registry.
    pub const fn set_nam_catalog(&mut self, catalog: Option<NamCatalog>) {
        self.nam_catalog = catalog;
    }

    /// The models folder every `nam_models_dir` answers from now on.
    pub const fn set_models_dir(&mut self, dir: &'static str) {
        self.models_dir = dir;
    }

    /// No gate dot unless a scene sets readings (DESIGN D-4), so other scenes draw no dot.
    const fn without_stage_meters(mut self) -> Self {
        self.capabilities.has_stage_meters = false;
        self
    }

    /// Every take from now on returns `readings`, by chain position; empty entries are no data.
    pub const fn set_stage_meters(&mut self, readings: &'static [Option<StageMeter>]) {
        self.capabilities.has_stage_meters = true;
        self.stage_meters = readings;
    }
}

impl ParamBackend for SceneBackend {
    fn set_parameter(&self, _stage_idx: usize, _name: &'static str, _value: f32) {}
    fn rebuild_stage(&self, _stage_idx: usize, _config: &StageConfig) {}
    fn set_amp_chain(&self, _stages: &[StageConfig]) {}
    fn set_bypass(&self, _stage_idx: usize, _bypassed: bool) {}
    fn add_stage(&self, _idx: usize, _config: &StageConfig) {}
    fn remove_stage(&self, _idx: usize) {}
    fn swap_stages(&self, _a: usize, _b: usize) {}
    fn set_ir(&self, _path: &str) {}
    fn set_ir_bypass(&self, _bypassed: bool) {}
    fn set_ir_gain(&self, _gain: f32) {}
    fn set_input_filter(&self, _filter: &InputFilterConfig) {}
    fn set_pitch_shift(&self, _semitones: i32) {}
    fn set_oversampling(&self, _factor: u32) {}

    fn sample_rate(&self) -> u32 {
        SCENE_SAMPLE_RATE
    }

    fn oversampling_factor(&self) -> u32 {
        1
    }

    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn get_available_irs(&self) -> Vec<String> {
        SCENE_IRS.iter().map(|&s| s.to_owned()).collect()
    }

    fn get_peak_meter_info(&self) -> Option<ExternalEvent> {
        self.capabilities
            .has_peak_meter
            .then(|| ExternalEvent::PeakMeterUpdate {
                info: reading(self.peaks_db.1),
                xrun_count: 0,
                // Percent, as JACK reports it.
                cpu_load: 18.0,
            })
    }

    fn get_input_peak_info(&self) -> Option<PeakMeterInfo> {
        self.capabilities
            .has_peak_meter
            .then(|| reading(self.peaks_db.0))
    }

    fn set_input_trim_db(&self, db: f32) {
        self.input_trim.store(db.to_bits(), Ordering::Relaxed);
    }

    fn set_output_trim_db(&self, db: f32) {
        self.output_trim.store(db.to_bits(), Ordering::Relaxed);
    }

    fn input_trim_db(&self) -> f32 {
        f32::from_bits(self.input_trim.load(Ordering::Relaxed))
    }

    fn output_trim_db(&self) -> f32 {
        f32::from_bits(self.output_trim.load(Ordering::Relaxed))
    }

    fn nam_models_dir(&self) -> Option<PathBuf> {
        Some(PathBuf::from(self.models_dir))
    }

    fn rescan_nam_models(&self) -> Result<usize, String> {
        Err("scene backend has no models folder".to_owned())
    }

    fn nam_catalog(&self) -> NamCatalog {
        self.nam_catalog.unwrap_or_else(NamCatalog::from_registry)
    }

    fn ir_dir(&self) -> Option<PathBuf> {
        Some(PathBuf::from(self.ir_dir))
    }

    /// The list is fixed, so a rescan finds what was there.
    fn rescan_irs(&self) -> Result<usize, String> {
        Ok(SCENE_IRS.len())
    }

    fn tuner_info(&self) -> Option<TunerInfo> {
        Some(scene_tuner_info())
    }

    /// The fixed readings, never consumed; the generation never moves.
    fn take_stage_meters(&self, out: &mut [Option<StageMeter>]) -> Option<u32> {
        out.fill(None);
        for (slot, reading) in out.iter_mut().zip(self.stage_meters) {
            *slot = *reading;
        }
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NAM-EMPTY-a: a scene shows any catalog state without emptying the shared registry.
    #[test]
    fn a_set_catalog_state_wins_over_the_registry() {
        let mut backend = SceneBackend::plugin();
        // Unset, the registry answers as a scanned one: never `NotScanned`.
        assert_ne!(backend.nam_catalog(), NamCatalog::NotScanned);
        for state in [
            NamCatalog::NotScanned,
            NamCatalog::Empty,
            NamCatalog::Listed,
        ] {
            backend.set_nam_catalog(Some(state));
            assert_eq!(backend.nam_catalog(), state);
        }
        backend.set_nam_catalog(None);
        assert_ne!(backend.nam_catalog(), NamCatalog::NotScanned);
    }
}
