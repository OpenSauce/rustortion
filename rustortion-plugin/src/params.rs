use nice_plug::prelude::*;
use rustortion_core::audio::engine::{TRIM_MAX_DB, TRIM_MIN_DB};
use rustortion_core::ir::cabinet::{DEFAULT_IR_GAIN, IR_GAIN_MAX_DB, IR_GAIN_MIN_DB};
use rustortion_core::preset::InputFilterConfig;
use rustortion_ui::tabs::Tab;
use rustortion_ui::theme::ColorTheme;
use rustortion_ui::zoom::UiZoom;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU32;

use crate::host_state::PersistedChain;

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

    /// Gain ahead of the engine. Declared last so no existing param index moves.
    #[id = "input_level"]
    pub input_level: FloatParam,

    #[persist = "oversampling_factor"]
    pub oversampling_factor: Arc<AtomicU32>,

    /// Cabinet IR the user selected, persisted with DAW project state.
    ///
    /// An IR is identified by name, so unlike cabinet level and bypass this
    /// cannot be a nice-plug parameter — and it is not part of the stage chain
    /// either, since the cabinet is not a chain stage. Without this field a
    /// user-chosen cabinet silently reverted to the preset's own on every
    /// reactivation and every project reload.
    #[persist = "ir_name"]
    pub ir_name: Arc<Mutex<Option<String>>>,

    /// Stage chain, persisted under the key `chain_state`. Nested rather than
    /// `#[persist]` so its load-detecting bump runs after every persisted field.
    #[nested]
    pub chain_state: PersistedChain,

    /// Editor tab, so reopening the editor (or the project) lands where it closed.
    #[persist = "active_tab"]
    pub active_tab: Arc<Mutex<Tab>>,

    /// Editor size (width, height) the user resized to, in layout px (before the zoom); `None` =
    /// the 900×700 default.
    #[persist = "editor_size"]
    pub editor_size: Arc<Mutex<Option<(f32, f32)>>>,

    /// The editor's palette, per instance; an unknown stored name loads as the default.
    #[persist = "color_theme"]
    pub color_theme: Arc<Mutex<ColorTheme>>,

    /// The editor's zoom, per instance; an unknown stored value loads as 100 %.
    #[persist = "ui_zoom"]
    pub ui_zoom: Arc<Mutex<UiZoom>>,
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

            input_level: FloatParam::new(
                "Input Level",
                util::db_to_gain(0.0),
                FloatRange::Skewed {
                    min: util::db_to_gain(TRIM_MIN_DB),
                    max: util::db_to_gain(TRIM_MAX_DB),
                    factor: FloatRange::gain_skew_factor(TRIM_MIN_DB, TRIM_MAX_DB),
                },
            )
            .with_smoother(SmoothingStyle::Logarithmic(50.0))
            .with_unit(" dB")
            .with_value_to_string(formatters::v2s_f32_gain_to_db(2))
            .with_string_to_value(formatters::s2v_f32_gain_to_db()),

            oversampling_factor: Arc::new(AtomicU32::new(1)), // 1 = 1x (no oversampling)
            ir_name: Arc::new(Mutex::new(None)),
            chain_state: PersistedChain::default(),
            active_tab: Arc::new(Mutex::new(Tab::default())),
            editor_size: Arc::new(Mutex::new(None)),
            color_theme: Arc::new(Mutex::new(ColorTheme::DEFAULT)),
            ui_zoom: Arc::new(Mutex::new(UiZoom::default())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_state::CurrentPreset;
    use rustortion_core::amp::stages::level::LevelConfig;
    use rustortion_core::preset::stage_config::StageConfig;
    use rustortion_core::preset::{Preset, PresetRef};
    use std::collections::BTreeMap;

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

    #[test]
    fn param_ids_are_unchanged() {
        let mut ids: Vec<String> = RustortionParams::default()
            .param_map()
            .into_iter()
            .map(|(id, ..)| id)
            .collect();
        ids.sort();
        let expected = [
            "hp_cutoff",
            "hp_enabled",
            "input_level",
            "ir_bypass",
            "ir_level",
            "lp_cutoff",
            "lp_enabled",
            "output_level",
            "pitch_shift",
            "preset_idx",
        ];
        assert_eq!(ids, expected);
    }

    /// `nice_plug::wrapper::util::hash_param_id` (nice-plug 0.4.2 `src/wrapper/util.rs:35-43`),
    /// copied: hosts address a param by this hash, so two ids must never share one.
    fn host_hash(id: &str) -> u32 {
        let mut hash: u32 = 0;
        for byte in id.bytes() {
            hash = hash.wrapping_mul(31).wrapping_add(u32::from(byte));
        }
        hash & !(1 << 31)
    }

    #[test]
    fn every_param_id_hashes_distinctly() {
        let ids: Vec<String> = RustortionParams::default()
            .param_map()
            .into_iter()
            .map(|(id, ..)| id)
            .collect();
        assert_eq!(ids.len(), 10);
        let hashes: std::collections::BTreeSet<u32> = ids.iter().map(|id| host_hash(id)).collect();
        assert_eq!(hashes.len(), ids.len(), "{ids:?}");
    }

    /// The existing indices stay put: `input_level` is the tenth param.
    #[test]
    fn input_level_is_appended_after_preset_idx() {
        let ids: Vec<String> = RustortionParams::default()
            .param_map()
            .into_iter()
            .map(|(id, ..)| id)
            .collect();
        assert_eq!(ids[8], "preset_idx");
        assert_eq!(ids[9], "input_level");
    }

    /// SG-6: -30…+12 dB, unity default, automatable, two-decimal dB text.
    #[test]
    fn input_level_is_a_unity_host_param() {
        let params = RustortionParams::default();
        let p = &params.input_level;
        assert!((p.value() - 1.0).abs() < f32::EPSILON);
        assert!((p.preview_plain(0.0) - 0.031_622_8).abs() < 1e-5);
        assert!((p.preview_plain(1.0) - 3.981_07).abs() < 1e-4);
        let at = p.preview_normalized(util::db_to_gain(-12.5));
        assert_eq!(p.normalized_value_to_string(at, true), "-12.50 dB");
        assert!(!p.flags().contains(ParamFlags::NON_AUTOMATABLE));
        assert_eq!(p.name(), "Input Level");
    }

    /// Q3: the range stays 0..=255, and the host-number rule stops where it does.
    #[test]
    fn preset_idx_range_is_0_to_255() {
        let param = &RustortionParams::default().preset_idx;
        assert_eq!(param.preview_plain(0.0), 0);
        assert_eq!(param.preview_plain(1.0), 255);
        assert_eq!(crate::factory::MAX_HOST_NUMBER, 255);
    }

    #[test]
    fn persisted_keys_and_chain_bytes_are_unchanged() {
        let params = RustortionParams::default();
        let fields = params.serialize_fields();
        let keys: Vec<&str> = fields.keys().map(String::as_str).collect();
        // DEF-1: a never-activated, never-loaded instance adds the fresh marker.
        assert_eq!(
            keys,
            [
                "active_tab",
                "chain_state",
                "color_theme",
                "editor_size",
                "fresh_insert",
                "ir_name",
                "oversampling_factor",
                "ui_zoom"
            ]
        );
        assert_eq!(fields["fresh_insert"], "true");
        assert_eq!(fields["chain_state"], "null");
        assert_eq!(fields["editor_size"], "null");
        // A fresh instance stores the default theme (Sauce Dark since 2026-12-08).
        assert_eq!(fields["color_theme"], r#""sauce_dark""#);
        assert_eq!(fields["ui_zoom"], "100");

        let revision = params.chain_state.revision();
        assert!(params.chain_state.store_from_editor(
            &[StageConfig::Level(LevelConfig {
                gain: 0.5,
                bypassed: false,
            })],
            revision
        ));
        assert_eq!(
            params.serialize_fields()["chain_state"],
            r#"[{"Level":{"gain":0.5,"bypassed":false}}]"#
        );

        // A recorded current preset adds its own key; the others are unchanged.
        assert!(
            params
                .chain_state
                .store_current_from_editor(crunch_at_4(), params.chain_state.revision())
        );
        let fields = params.serialize_fields();
        let keys: Vec<&str> = fields.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "active_tab",
                "chain_state",
                "color_theme",
                "current_preset",
                "editor_size",
                "ir_name",
                "oversampling_factor",
                "ui_zoom"
            ]
        );
        let current: serde_json::Value = serde_json::from_str(&fields["current_preset"]).unwrap();
        assert_eq!(
            current["preset_ref"],
            serde_json::json!({"source": "Factory", "name": "Crunch"})
        );
        assert_eq!(current["host_idx"], 4);
        assert_eq!(current["preset"]["name"], "Crunch");
    }

    fn crunch_at_4() -> CurrentPreset {
        CurrentPreset {
            preset_ref: PresetRef::factory("Crunch"),
            host_idx: 4,
            preset: Preset {
                name: "Crunch".to_owned(),
                ..Preset::default()
            },
        }
    }

    /// Through the real derive: a bad `current_preset` costs only itself.
    #[test]
    fn unreadable_current_preset_loads_rest_of_state() {
        let params = RustortionParams::default();
        let fields: BTreeMap<String, String> = [
            ("chain_state", r#"[{"Level":{"gain":0.25}}]"#),
            ("current_preset", r#"{"preset_ref":"Crunch","host_idx":4}"#),
            ("ir_name", r#""Loaded Cab""#),
            ("oversampling_factor", "4"),
            ("active_tab", r#""Cabinet""#),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();

        params.deserialize_fields(&fields);
        assert!(params.chain_state.current().is_none());
        assert_eq!(params.chain_state.generation(), 1);
        assert_eq!(params.chain_state.get().map(|s| s.len()), Some(1));
        assert_eq!(params.saved_ir_or(None).as_deref(), Some("Loaded Cab"));
        assert_eq!(
            params
                .oversampling_factor
                .load(std::sync::atomic::Ordering::Relaxed),
            4
        );
        assert_eq!(*params.active_tab.lock().unwrap(), Tab::Cabinet);
    }

    /// Through the real derive, with the other persisted fields beside it.
    #[test]
    fn current_preset_round_trips_through_the_params() {
        let saved = RustortionParams::default();
        assert!(saved.chain_state.clear_for_preset(0, crunch_at_4()));
        let restored = RustortionParams::default();
        restored.deserialize_fields(&saved.serialize_fields());
        let current = restored.chain_state.current().expect("restored");
        assert_eq!(current.preset_ref, PresetRef::factory("Crunch"));
        assert_eq!(current.host_idx, 4);
        assert!(restored.chain_state.get().is_none());
    }

    /// Through the real derive: one load is one bump, and the cabinet is in place by then.
    #[test]
    fn a_state_load_bumps_the_chain_generation_once() {
        let params = RustortionParams::default();
        let fields: BTreeMap<String, String> = [
            ("chain_state", r#"[{"Level":{"gain":0.25}}]"#),
            ("ir_name", r#""Loaded Cab""#),
            ("oversampling_factor", "4"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();

        params.deserialize_fields(&fields);
        assert_eq!(params.chain_state.generation(), 1);
        assert_eq!(params.chain_state.get().map(|s| s.len()), Some(1));
        assert_eq!(params.saved_ir_or(None).as_deref(), Some("Loaded Cab"));

        // A state saved before chain persistence: no key, still a load.
        let without_chain: BTreeMap<String, String> =
            [("ir_name".to_owned(), "null".to_owned())].into();
        params.deserialize_fields(&without_chain);
        assert_eq!(params.chain_state.generation(), 2);
        assert!(params.chain_state.get().is_none());
    }

    #[test]
    fn editor_size_round_trips_through_persisted_state() {
        let saved = RustortionParams::default();
        *saved.editor_size.lock().unwrap() = Some((1200.0, 950.5));
        let fields = saved.serialize_fields();
        assert_eq!(fields["editor_size"], "[1200.0,950.5]");

        let restored = RustortionParams::default();
        restored.deserialize_fields(&fields);
        assert_eq!(*restored.editor_size.lock().unwrap(), Some((1200.0, 950.5)));
    }

    #[test]
    fn a_state_without_editor_size_leaves_the_current_size_untouched() {
        // nice-plug only visits keys present in the state, so an absent key keeps the instance's value.
        let params = RustortionParams::default();
        *params.editor_size.lock().unwrap() = Some((1200.0, 900.0));
        let old_state: BTreeMap<String, String> = [
            ("active_tab".to_owned(), r#""Cabinet""#.to_owned()),
            ("ir_name".to_owned(), "null".to_owned()),
        ]
        .into();
        params.deserialize_fields(&old_state);
        assert_eq!(*params.active_tab.lock().unwrap(), Tab::Cabinet);
        assert_eq!(*params.editor_size.lock().unwrap(), Some((1200.0, 900.0)));
    }

    #[test]
    fn color_theme_round_trips_through_persisted_state() {
        let saved = RustortionParams::default();
        *saved.color_theme.lock().unwrap() = ColorTheme::Rail;
        let fields = saved.serialize_fields();
        assert_eq!(fields["color_theme"], r#""rail""#);

        let restored = RustortionParams::default();
        restored.deserialize_fields(&fields);
        assert_eq!(*restored.color_theme.lock().unwrap(), ColorTheme::Rail);
    }

    #[test]
    fn a_project_saved_before_the_theme_picker_opens_in_tokyo_night() {
        let params = RustortionParams::default();
        let old_state: BTreeMap<String, String> = [
            ("active_tab".to_owned(), r#""Nam""#.to_owned()),
            (
                "chain_state".to_owned(),
                r#"[{"Level":{"gain":0.25}}]"#.to_owned(),
            ),
            ("ir_name".to_owned(), r#""Old Cab""#.to_owned()),
        ]
        .into();
        params.deserialize_fields(&old_state);
        assert_eq!(*params.color_theme.lock().unwrap(), ColorTheme::DEFAULT);
        assert_eq!(*params.active_tab.lock().unwrap(), Tab::Nam);
        assert_eq!(params.chain_state.get().map(|s| s.len()), Some(1));
    }

    /// A newer build's theme name must not fail the load (nice-plug asserts on a failed field in tests).
    #[test]
    fn an_unknown_stored_theme_loads_as_the_default_and_the_rest_still_loads() {
        let params = RustortionParams::default();
        *params.color_theme.lock().unwrap() = ColorTheme::Rail;
        let newer_state: BTreeMap<String, String> = [
            ("color_theme".to_owned(), r#""solarized""#.to_owned()),
            (
                "chain_state".to_owned(),
                r#"[{"Level":{"gain":0.25}}]"#.to_owned(),
            ),
            ("ir_name".to_owned(), r#""Loaded Cab""#.to_owned()),
            ("oversampling_factor".to_owned(), "4".to_owned()),
        ]
        .into();
        params.deserialize_fields(&newer_state);
        assert_eq!(*params.color_theme.lock().unwrap(), ColorTheme::DEFAULT);
        assert_eq!(params.chain_state.get().map(|s| s.len()), Some(1));
        assert_eq!(params.saved_ir_or(None).as_deref(), Some("Loaded Cab"));
        assert_eq!(
            params
                .oversampling_factor
                .load(std::sync::atomic::Ordering::Relaxed),
            4
        );
    }

    #[test]
    fn ui_zoom_round_trips_through_persisted_state() {
        let saved = RustortionParams::default();
        *saved.ui_zoom.lock().unwrap() = UiZoom::P150;
        let fields = saved.serialize_fields();
        assert_eq!(fields["ui_zoom"], "150");

        let restored = RustortionParams::default();
        restored.deserialize_fields(&fields);
        assert_eq!(*restored.ui_zoom.lock().unwrap(), UiZoom::P150);
    }

    /// M1 (accepted drift): nice-plug visits only the keys present, so an old state keeps the zoom.
    #[test]
    fn a_state_without_ui_zoom_leaves_the_current_zoom() {
        let params = RustortionParams::default();
        *params.ui_zoom.lock().unwrap() = UiZoom::P150;
        let old_state: BTreeMap<String, String> = [
            ("active_tab".to_owned(), r#""Cabinet""#.to_owned()),
            ("ir_name".to_owned(), "null".to_owned()),
        ]
        .into();
        params.deserialize_fields(&old_state);
        assert_eq!(*params.active_tab.lock().unwrap(), Tab::Cabinet);
        assert_eq!(*params.ui_zoom.lock().unwrap(), UiZoom::P150);
        assert_eq!(
            *RustortionParams::default().ui_zoom.lock().unwrap(),
            UiZoom::P100
        );
    }

    /// An unknown zoom must not fail the load (nice-plug asserts on a failed field in tests).
    #[test]
    fn an_unknown_stored_zoom_loads_as_100_and_the_rest_still_loads() {
        for bad in ["175", r#""big""#, "125.0", "null"] {
            let params = RustortionParams::default();
            *params.ui_zoom.lock().unwrap() = UiZoom::P200;
            let state: BTreeMap<String, String> = [
                ("ui_zoom".to_owned(), bad.to_owned()),
                (
                    "chain_state".to_owned(),
                    r#"[{"Level":{"gain":0.25}}]"#.to_owned(),
                ),
                ("ir_name".to_owned(), r#""Loaded Cab""#.to_owned()),
                ("oversampling_factor".to_owned(), "4".to_owned()),
            ]
            .into();
            params.deserialize_fields(&state);
            assert_eq!(*params.ui_zoom.lock().unwrap(), UiZoom::P100, "{bad}");
            assert_eq!(params.chain_state.get().map(|s| s.len()), Some(1), "{bad}");
            assert_eq!(
                params.saved_ir_or(None).as_deref(),
                Some("Loaded Cab"),
                "{bad}"
            );
            assert_eq!(
                params
                    .oversampling_factor
                    .load(std::sync::atomic::Ordering::Relaxed),
                4,
                "{bad}"
            );
        }
    }
}
