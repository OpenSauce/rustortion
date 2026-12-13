use std::sync::atomic::{AtomicU32, Ordering};

use log::error;
use rustortion_core::amp::chain::AmplifierChain;
use rustortion_core::amp::stages::filter::{FilterStage, FilterType};
use rustortion_core::amp::stages::{Stage, StageMeter};
use rustortion_core::audio::engine::{TRIM_MAX_DB, TRIM_MIN_DB};
use rustortion_core::audio::peak_meter::PeakMeterInfo;
use rustortion_core::audio::samplers::Samplers;
use rustortion_core::preset::InputFilterConfig;
use rustortion_core::preset::stage_config::StageConfig;
use rustortion_core::tuner::TunerInfo;
use rustortion_ui::backend::{Capabilities, ExternalEvent, ParamBackend};

use crate::audio::manager::Manager;

pub struct StandaloneBackend {
    manager: Manager,
    capabilities: Capabilities,
    oversampling_factor: AtomicU32,
    /// Trims in dB as `f32` bits: what the engine was last told, for the GUI and settings.
    input_trim_db: AtomicU32,
    output_trim_db: AtomicU32,
}

/// A trim from the GUI, clamped to the range; NaN/±inf is dropped.
fn accept_trim_db(db: f32) -> Option<f32> {
    db.is_finite().then(|| db.clamp(TRIM_MIN_DB, TRIM_MAX_DB))
}

impl StandaloneBackend {
    pub const fn new(manager: Manager) -> Self {
        let factor = manager.current_oversampling_factor();
        let (input_trim_db, output_trim_db) = manager.startup_trims_db();
        Self {
            manager,
            capabilities: Capabilities::standalone(),
            oversampling_factor: AtomicU32::new(factor),
            input_trim_db: AtomicU32::new(input_trim_db.to_bits()),
            output_trim_db: AtomicU32::new(output_trim_db.to_bits()),
        }
    }

    pub const fn manager(&self) -> &Manager {
        &self.manager
    }

    pub const fn manager_mut(&mut self) -> &mut Manager {
        &mut self.manager
    }

    fn effective_sample_rate(&self) -> usize {
        self.manager.sample_rate() * self.oversampling_factor() as usize
    }
}

impl ParamBackend for StandaloneBackend {
    fn set_parameter(&self, stage_idx: usize, name: &'static str, value: f32) {
        self.manager.engine().set_parameter(stage_idx, name, value);
    }

    fn rebuild_stage(&self, stage_idx: usize, config: &StageConfig) {
        let sr = self.effective_sample_rate() as f32;
        let runtime_stage = config.to_runtime(sr);
        self.manager
            .engine()
            .replace_stage(stage_idx, runtime_stage);
    }

    fn set_amp_chain(&self, stages: &[StageConfig]) {
        let sr = self.effective_sample_rate();
        let mut chain = AmplifierChain::new();
        for cfg in stages {
            chain.add_stage(cfg.to_runtime(sr as f32));
        }
        for (i, cfg) in stages.iter().enumerate() {
            if cfg.bypassed() {
                chain.set_bypassed(i, true);
            }
        }
        self.manager.engine().set_amp_chain(chain);
    }

    fn set_bypass(&self, stage_idx: usize, bypassed: bool) {
        self.manager
            .engine()
            .set_stage_bypassed(stage_idx, bypassed);
    }

    fn add_stage(&self, idx: usize, config: &StageConfig) {
        let sr = self.effective_sample_rate() as f32;
        let runtime_stage = config.to_runtime(sr);
        self.manager.engine().add_stage(idx, runtime_stage);
    }

    fn remove_stage(&self, idx: usize) {
        self.manager.engine().remove_stage(idx);
    }

    fn swap_stages(&self, a: usize, b: usize) {
        self.manager.engine().swap_stages(a, b);
    }

    fn set_ir(&self, name: &str) {
        self.manager.request_ir_load(name);
    }

    fn set_ir_bypass(&self, bypassed: bool) {
        self.manager.engine().set_ir_bypass(bypassed);
    }

    fn set_ir_gain(&self, gain: f32) {
        self.manager.engine().set_ir_gain(gain);
    }

    fn set_input_filter(&self, filter: &InputFilterConfig) {
        let sample_rate = self.manager.sample_rate() as f32;
        let hp: Option<Box<dyn Stage>> = if filter.hp_enabled {
            Some(Box::new(FilterStage::new(
                FilterType::Highpass,
                filter.hp_cutoff,
                sample_rate,
            )))
        } else {
            None
        };
        let lp: Option<Box<dyn Stage>> = if filter.lp_enabled {
            Some(Box::new(FilterStage::new(
                FilterType::Lowpass,
                filter.lp_cutoff,
                sample_rate,
            )))
        } else {
            None
        };
        self.manager.engine().set_input_filters(hp, lp);
    }

    fn set_pitch_shift(&self, semitones: i32) {
        self.manager.engine().set_pitch_shift(semitones);
    }

    fn set_oversampling(&self, factor: u32) {
        let sample_rate = self.manager.sample_rate();
        let buffer_size = self.manager.buffer_size();
        match Samplers::new(buffer_size, f64::from(factor), sample_rate) {
            Ok(samplers) => {
                self.manager.engine().set_samplers(samplers);
                self.oversampling_factor.store(factor, Ordering::Relaxed);
            }
            Err(e) => error!("Failed to create samplers for {factor}x oversampling: {e}"),
        }
    }

    fn sample_rate(&self) -> u32 {
        self.manager.sample_rate() as u32
    }

    fn oversampling_factor(&self) -> u32 {
        self.oversampling_factor.load(Ordering::Relaxed)
    }

    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn get_available_irs(&self) -> Vec<String> {
        self.manager.get_available_irs()
    }

    fn nam_models_dir(&self) -> Option<std::path::PathBuf> {
        Some(std::path::PathBuf::from(self.manager.nam_dir()))
    }

    fn rescan_nam_models(&self) -> Result<usize, String> {
        let dir = self.manager.nam_dir();
        self.manager.rescan_nam_models(&dir)
    }

    fn ir_dir(&self) -> Option<std::path::PathBuf> {
        Some(self.manager.ir_dir().to_path_buf())
    }

    fn rescan_irs(&self) -> Result<usize, String> {
        self.manager.rescan_irs()
    }

    fn set_input_trim_db(&self, db: f32) {
        if let Some(db) = accept_trim_db(db) {
            self.input_trim_db.store(db.to_bits(), Ordering::Relaxed);
            self.manager.engine().set_input_trim_db(db);
        }
    }

    fn set_output_trim_db(&self, db: f32) {
        if let Some(db) = accept_trim_db(db) {
            self.output_trim_db.store(db.to_bits(), Ordering::Relaxed);
            self.manager.engine().set_output_trim_db(db);
        }
    }

    fn input_trim_db(&self) -> f32 {
        f32::from_bits(self.input_trim_db.load(Ordering::Relaxed))
    }

    fn output_trim_db(&self) -> f32 {
        f32::from_bits(self.output_trim_db.load(Ordering::Relaxed))
    }

    fn get_input_peak_info(&self) -> Option<PeakMeterInfo> {
        Some(self.manager.input_meter().get_info())
    }

    fn take_stage_meters(&self, out: &mut [Option<StageMeter>]) -> Option<u32> {
        self.manager.take_stage_meters(out)
    }

    fn get_peak_meter_info(&self) -> Option<ExternalEvent> {
        let info = self.manager.peak_meter().get_info();
        let xrun_count = self.manager.xrun_count();
        let cpu_load = self.manager.cpu_load();
        Some(ExternalEvent::PeakMeterUpdate {
            info,
            xrun_count,
            cpu_load,
        })
    }

    fn set_tuner_enabled(&self, enabled: bool) {
        self.manager.engine().set_tuner_enabled(enabled);
    }

    fn reset_tuner(&self) {
        self.manager.tuner().reset();
    }

    fn tuner_info(&self) -> Option<TunerInfo> {
        Some(self.manager.tuner().get_tuner_info())
    }
}

#[cfg(test)]
mod tests {
    use super::accept_trim_db;

    #[test]
    fn trims_clamp_to_the_range_and_drop_non_finite() {
        // SG-6: -30 ... +12 dB.
        assert_eq!(accept_trim_db(-12.5), Some(-12.5));
        assert_eq!(accept_trim_db(50.0), Some(12.0));
        assert_eq!(accept_trim_db(-100.0), Some(-30.0));
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(accept_trim_db(bad), None);
        }
    }
}
