//! A [`ParamBackend`] serving fixed data, so scene renders never touch an engine, a disk or a clock.

use std::path::PathBuf;

use rustortion_core::audio::peak_meter::PeakMeterInfo;
use rustortion_core::preset::InputFilterConfig;
use rustortion_core::preset::stage_config::StageConfig;

use crate::backend::{Capabilities, ExternalEvent, ParamBackend};

/// Device rate every scene runs at.
pub const SCENE_SAMPLE_RATE: u32 = 48_000;

/// The IR list every scene offers, in the order a real scan returns it.
pub const SCENE_IRS: &[&str] = &[
    "Jesterdyne/AX1500g/4x12-classic",
    "Jesterdyne/AX1500g/4x12-vintage",
    "Jesterdyne/Engl/e606-center-02",
    "Misc/Small Room 2x12",
    "Science Amplification/V30 Blend",
];

/// Peak meter reading the standalone scenes show: −12.5 dBFS, not clipping.
pub const SCENE_PEAK_DB: f32 = -12.5;

/// Answers every query from constants and ignores every command.
pub struct SceneBackend {
    capabilities: Capabilities,
    models_dir: &'static str,
}

impl SceneBackend {
    /// The plugin's capabilities and the plugin's NAM folder as a user would see it.
    pub const fn plugin() -> Self {
        Self {
            capabilities: Capabilities::plugin(),
            models_dir: "~/.config/rustortion/nam",
        }
    }

    /// The standalone's capabilities and its default (CWD-relative) NAM folder.
    pub const fn standalone() -> Self {
        Self {
            capabilities: Capabilities::standalone(),
            models_dir: "./nam",
        }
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
                info: PeakMeterInfo {
                    peak_db: SCENE_PEAK_DB,
                    peak_linear: 10f32.powf(SCENE_PEAK_DB / 20.0),
                    is_clipping: false,
                },
                xrun_count: 0,
                // Percent, as JACK reports it.
                cpu_load: 18.0,
            })
    }

    fn nam_models_dir(&self) -> Option<PathBuf> {
        Some(PathBuf::from(self.models_dir))
    }

    fn rescan_nam_models(&self) -> Result<usize, String> {
        Err("scene backend has no models folder".to_owned())
    }
}
