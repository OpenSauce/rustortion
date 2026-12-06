use nih_plug::prelude::*;
use rustortion_core::ir::cabinet::{DEFAULT_IR_GAIN, IR_GAIN_MAX_DB, IR_GAIN_MIN_DB};
use rustortion_core::preset::InputFilterConfig;
use rustortion_core::preset::stage_config::StageConfig;
use rustortion_ui::tabs::Tab;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU32;

// ---------------------------------------------------------------------------
// Main plugin parameters
// ---------------------------------------------------------------------------

#[derive(Params)]
pub struct RustortionParams {
    // Global parameters
    #[id = "output_level"]
    pub output_level: FloatParam,

    // Not `ir_gain`: projects saved under that id hold make-up values (-20 dB) for
    // peak-normalised IRs, which must not be restored onto level-matched ones.
    #[id = "ir_level"]
    pub ir_gain: FloatParam,

    #[id = "ir_bypass"]
    pub ir_bypass: BoolParam,

    #[id = "pitch_shift"]
    pub pitch_shift: IntParam,

    #[id = "hp_enabled"]
    pub hp_enabled: BoolParam,

    #[id = "hp_cutoff"]
    pub hp_cutoff: FloatParam,

    #[id = "lp_enabled"]
    pub lp_enabled: BoolParam,

    #[id = "lp_cutoff"]
    pub lp_cutoff: FloatParam,

    #[id = "preset_idx"]
    pub preset_idx: IntParam,

    #[persist = "oversampling_factor"]
    pub oversampling_factor: Arc<AtomicU32>,

    /// Cabinet IR the user selected, persisted with DAW project state.
    ///
    /// An IR is identified by name, so unlike cabinet level and bypass this
    /// cannot be a nih-plug parameter — and it is not part of the stage chain
    /// either, since the cabinet is not a chain stage. Without this field a
    /// user-chosen cabinet silently reverted to the preset's own on every
    /// reactivation and every project reload.
    #[persist = "ir_name"]
    pub ir_name: Arc<Mutex<Option<String>>>,

    /// Serialized stage chain — persisted with DAW project state so user
    /// modifications (add/remove/reorder stages) survive save/restore.
    #[persist = "chain_state"]
    pub chain_state: Arc<Mutex<Option<Vec<StageConfig>>>>,

    /// Editor tab, so reopening the editor (or the project) lands where it closed.
    #[persist = "active_tab"]
    pub active_tab: Arc<Mutex<Tab>>,
}

impl RustortionParams {
    /// The input filter settings the host currently holds.
    pub fn input_filters(&self) -> InputFilterConfig {
        InputFilterConfig {
            hp_enabled: self.hp_enabled.value(),
            hp_cutoff: self.hp_cutoff.value(),
            lp_enabled: self.lp_enabled.value(),
            lp_cutoff: self.lp_cutoff.value(),
        }
    }

    /// The IR a restored plugin runs: the user's pick, else the preset's.
    pub fn saved_ir_or(&self, preset_ir: Option<String>) -> Option<String> {
        self.ir_name
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .or(preset_ir)
    }
}

impl Default for RustortionParams {
    fn default() -> Self {
        Self {
            output_level: FloatParam::new(
                "Output Level",
                util::db_to_gain(0.0),
                FloatRange::Skewed {
                    min: util::db_to_gain(-30.0),
                    max: util::db_to_gain(12.0),
                    factor: FloatRange::gain_skew_factor(-30.0, 12.0),
                },
            )
            .with_smoother(SmoothingStyle::Logarithmic(50.0))
            .with_unit(" dB")
            .with_value_to_string(formatters::v2s_f32_gain_to_db(2))
            .with_string_to_value(formatters::s2v_f32_gain_to_db()),

            ir_gain: FloatParam::new(
                "Cabinet Level",
                DEFAULT_IR_GAIN,
                FloatRange::Skewed {
                    min: util::db_to_gain(IR_GAIN_MIN_DB),
                    max: util::db_to_gain(IR_GAIN_MAX_DB),
                    factor: FloatRange::gain_skew_factor(IR_GAIN_MIN_DB, IR_GAIN_MAX_DB),
                },
            )
            .with_smoother(SmoothingStyle::Logarithmic(50.0))
            .with_unit(" dB")
            .with_value_to_string(formatters::v2s_f32_gain_to_db(2))
            .with_string_to_value(formatters::s2v_f32_gain_to_db()),

            ir_bypass: BoolParam::new("IR Bypass", false),

            pitch_shift: IntParam::new("Pitch Shift", 0, IntRange::Linear { min: -24, max: 24 })
                .with_unit(" st"),

            hp_enabled: BoolParam::new("HP Enabled", true),

            hp_cutoff: FloatParam::new(
                "HP Cutoff",
                100.0,
                FloatRange::Linear {
                    min: 0.0,
                    max: 1000.0,
                },
            )
            .with_unit(" Hz"),

            lp_enabled: BoolParam::new("LP Enabled", true),

            lp_cutoff: FloatParam::new(
                "LP Cutoff",
                8000.0,
                FloatRange::Linear {
                    min: 1000.0,
                    max: 20000.0,
                },
            )
            .with_unit(" Hz"),

            preset_idx: IntParam::new("Preset", 0, IntRange::Linear { min: 0, max: 255 })
                .non_automatable(),

            oversampling_factor: Arc::new(AtomicU32::new(1)), // 1 = 1x (no oversampling)
            ir_name: Arc::new(Mutex::new(None)),
            chain_state: Arc::new(Mutex::new(None)),
            active_tab: Arc::new(Mutex::new(Tab::default())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_filters_map_each_param_to_its_field() {
        // HP and LP defaults all differ, so a swapped field fails this.
        let config = RustortionParams::default().input_filters();
        let expected = InputFilterConfig::default();
        assert_eq!(config.hp_enabled, expected.hp_enabled);
        assert!((config.hp_cutoff - expected.hp_cutoff).abs() < f32::EPSILON);
        assert_eq!(config.lp_enabled, expected.lp_enabled);
        assert!((config.lp_cutoff - expected.lp_cutoff).abs() < f32::EPSILON);
    }

    /// The id must not be `ir_gain`: hosts would restore old make-up values onto it.
    #[test]
    fn cab_level_is_a_fresh_param_at_unity() {
        let params = RustortionParams::default();
        let ids: Vec<String> = params.param_map().into_iter().map(|(id, ..)| id).collect();
        assert!(ids.iter().any(|id| id == "ir_level"), "{ids:?}");
        assert!(!ids.iter().any(|id| id == "ir_gain"), "{ids:?}");
        assert!((params.ir_gain.value() - 1.0).abs() < f32::EPSILON);
        assert!(
            (params.ir_gain.preview_plain(1.0) - util::db_to_gain(IR_GAIN_MAX_DB)).abs() < 1e-4
        );
        assert!(
            (params.ir_gain.preview_plain(0.0) - util::db_to_gain(IR_GAIN_MIN_DB)).abs() < 1e-4
        );
    }

    #[test]
    fn saved_ir_takes_precedence_over_the_preset() {
        let params = RustortionParams::default();
        let preset_ir = || Some("preset".to_owned());
        assert_eq!(params.saved_ir_or(preset_ir()), preset_ir());
        assert_eq!(params.saved_ir_or(None), None);

        *params.ir_name.lock().unwrap() = Some("picked".to_owned());
        assert_eq!(params.saved_ir_or(preset_ir()).as_deref(), Some("picked"));
    }
}
