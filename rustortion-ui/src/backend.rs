use rustortion_core::amp::stages::StageMeter;
use rustortion_core::audio::peak_meter::PeakMeterInfo;
use rustortion_core::nam::registry;
use rustortion_core::preset::InputFilterConfig;
use rustortion_core::preset::stage_config::StageConfig;
use rustortion_core::tuner::TunerInfo;

use crate::i18n::Language;

/// Capabilities of the current backend — controls which UI sections render.
#[allow(clippy::struct_excessive_bools)]
pub struct Capabilities {
    pub has_settings_dialog: bool,
    pub has_tuner: bool,
    pub has_recorder: bool,
    pub has_midi_config: bool,
    pub has_preset_management: bool,
    /// Whether the backend actually publishes peak-meter data. When false the
    /// GUI neither renders the meter nor runs its polling subscription.
    pub has_peak_meter: bool,
    /// Whether the tab row shows the engine's xrun and CPU readouts (TR-3).
    pub has_engine_status: bool,
    /// Whether [`ParamBackend::take_stage_meters`] can return readings.
    pub has_stage_meters: bool,
}

impl Capabilities {
    pub const fn standalone() -> Self {
        Self {
            has_settings_dialog: true,
            has_tuner: true,
            has_recorder: true,
            has_midi_config: true,
            has_preset_management: true,
            has_peak_meter: true,
            has_engine_status: true,
            has_stage_meters: true,
        }
    }

    pub const fn plugin() -> Self {
        Self {
            has_settings_dialog: false,
            has_tuner: true,
            has_recorder: false,
            has_midi_config: false,
            has_preset_management: false,
            has_peak_meter: true,
            has_engine_status: false,
            has_stage_meters: true,
        }
    }
}

/// Events originating outside the GUI.
#[derive(Debug, Clone)]
pub enum ExternalEvent {
    PeakMeterUpdate {
        info: PeakMeterInfo,
        xrun_count: u64,
        cpu_load: f32,
    },
    ParamsChanged,
}

/// Which level trim a whole-drag gesture belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trim {
    Input,
    Output,
}

/// What the backend knows of the NAM model catalog (N-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamCatalog {
    /// The models folder has not been read yet: an empty list says nothing about it.
    NotScanned,
    /// Scanned, and it holds no model.
    Empty,
    /// Scanned, with at least one model.
    Listed,
}

impl NamCatalog {
    /// The state for a folder that was `scanned` (or not) and the `count` models listed.
    pub const fn of(scanned: bool, count: usize) -> Self {
        match (scanned, count) {
            (false, _) => Self::NotScanned,
            (true, 0) => Self::Empty,
            (true, _) => Self::Listed,
        }
    }

    /// A scanned folder, counted from the process-wide registry as it is now.
    pub fn from_registry() -> Self {
        Self::of(true, registry::available_names().len())
    }
}

/// Trait abstracting how the GUI communicates with the audio engine.
/// Implemented by `StandaloneBackend` (over `Manager`/`Engine`) and
/// `PluginBackend` (over `GuiContext`).
pub trait ParamBackend: Send + Sync + 'static {
    fn set_parameter(&self, stage_idx: usize, name: &'static str, value: f32);
    fn begin_edit(&self, _stage_idx: usize, _name: &str) {}
    fn end_edit(&self, _stage_idx: usize, _name: &str) {}

    fn rebuild_stage(&self, stage_idx: usize, config: &StageConfig);
    fn set_amp_chain(&self, stages: &[StageConfig]);
    fn set_bypass(&self, stage_idx: usize, bypassed: bool);
    fn add_stage(&self, idx: usize, config: &StageConfig);
    fn remove_stage(&self, idx: usize);
    fn swap_stages(&self, a: usize, b: usize);

    fn set_ir(&self, path: &str);
    fn set_ir_bypass(&self, bypassed: bool);
    fn set_ir_gain(&self, gain: f32);

    fn set_input_filter(&self, filter: &InputFilterConfig);
    fn set_pitch_shift(&self, semitones: i32);
    fn set_oversampling(&self, factor: u32);
    /// Saves the per-user language (the plugin's sheet). The standalone saves through its
    /// Settings dialog instead, so the default writes nothing.
    fn save_language(&self, _language: Language) -> Result<(), String> {
        Ok(())
    }
    fn set_preset_index(&self, _index: usize) {}

    fn sample_rate(&self) -> u32;
    fn oversampling_factor(&self) -> u32;

    fn capabilities(&self) -> &Capabilities;

    fn get_available_irs(&self) -> Vec<String>;
    /// Whether `get_available_irs` now lists every IR the engine can load (C-10); read it
    /// before the list. The plugin overrides it: its user IRs arrive with the IR loader.
    fn ir_list_complete(&self) -> bool {
        self.sample_rate() != 0
    }
    fn get_peak_meter_info(&self) -> Option<ExternalEvent>;

    /// Directory the NAM stage loads `.nam` models from (for display), if any.
    fn nam_models_dir(&self) -> Option<std::path::PathBuf>;
    /// Re-scan the NAM models directory and re-register the global registry.
    /// Returns the number of models now available, or an error string.
    fn rescan_nam_models(&self) -> Result<usize, String>;
    /// Whether the model catalog is listed, empty, or not scanned yet. The default is a
    /// backend that scans at start; the plugin overrides it, scanning on activation.
    fn nam_catalog(&self) -> NamCatalog {
        NamCatalog::from_registry()
    }

    /// The folder the player adds IR files to (shown, and opened by Open Folder), if any.
    fn ir_dir(&self) -> Option<std::path::PathBuf>;
    /// Re-scan the IR folder, off the audio thread. Returns the number of IRs now listed,
    /// or an error string; `get_available_irs` then gives the new list.
    fn rescan_irs(&self) -> Result<usize, String>;

    /// Called by the shared GUI after any stage mutation (add, remove, reorder,
    /// param change, preset load) so the backend can persist the chain state.
    /// Default is a no-op (standalone doesn't need this).
    fn persist_chain_state(&self, _stages: &[StageConfig]) {}

    /// Input trim in dB (-30…+12, not in presets). Defaults are no-ops for backends without trims.
    fn set_input_trim_db(&self, _db: f32) {}
    /// Output trim in dB; same range and rules as [`ParamBackend::set_input_trim_db`].
    fn set_output_trim_db(&self, _db: f32) {}
    fn input_trim_db(&self) -> f32 {
        0.0
    }
    fn output_trim_db(&self) -> f32 {
        0.0
    }
    /// A trim drag starts: the setters that follow are one host gesture until `end_trim_edit`.
    fn begin_trim_edit(&self, _trim: Trim) {}
    fn end_trim_edit(&self, _trim: Trim) {}
    /// Input level after the input trim, if the backend meters it.
    fn get_input_peak_info(&self) -> Option<PeakMeterInfo> {
        None
    }
    /// Take every stage reading since the last call into `out`, indexed by chain position, and
    /// return their generation; `None` (with `out` all `None`) if the chain changed mid-poll.
    /// Destructive: poll once per tick and share the result with every consumer.
    fn take_stage_meters(&self, out: &mut [Option<StageMeter>]) -> Option<u32> {
        out.fill(None);
        None
    }

    /// Tuner on (the engine mutes and feeds the tuner) or off. No-op without a tuner.
    fn set_tuner_enabled(&self, _enabled: bool) {}
    /// Drop queued input and the last reading, before the tuner is turned on.
    fn reset_tuner(&self) {}
    /// The latest reading; runs pitch detection, so never on the audio thread.
    /// `None` without a running tuner (a plugin while deactivated).
    fn tuner_info(&self) -> Option<TunerInfo> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{Capabilities, NamCatalog};

    /// NAM-EMPTY-a: an unscanned folder is not an empty one, whatever the registry holds.
    #[test]
    fn the_catalog_state_is_not_scanned_until_the_folder_was_read() {
        assert_eq!(NamCatalog::of(false, 0), NamCatalog::NotScanned);
        assert_eq!(NamCatalog::of(false, 3), NamCatalog::NotScanned);
        assert_eq!(NamCatalog::of(true, 0), NamCatalog::Empty);
        assert_eq!(NamCatalog::of(true, 3), NamCatalog::Listed);
    }

    /// NG-2 note test 17: both hosts publish stage meters.
    #[test]
    fn both_hosts_have_stage_meters() {
        assert!(Capabilities::standalone().has_stage_meters);
        assert!(Capabilities::plugin().has_stage_meters);
    }

    /// RL-3j2 test 15: both hosts meter, so both show the level block (SG-18).
    #[test]
    fn both_hosts_have_peak_meters() {
        assert!(Capabilities::standalone().has_peak_meter);
        assert!(Capabilities::plugin().has_peak_meter);
    }

    /// TUNER-P: both hosts show `Tuner` in the preset bar.
    #[test]
    fn both_hosts_have_the_tuner() {
        assert!(Capabilities::standalone().has_tuner);
        assert!(Capabilities::plugin().has_tuner);
    }
}
