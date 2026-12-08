use serde::{Deserialize, Serialize};

mod atomic;
pub mod factory;
pub mod library;
pub mod manager;
pub mod migrate;
pub mod seed;
pub mod stage_config;

use crate::amp::stages::common::finite_or;
use crate::ir::cabinet::DEFAULT_IR_GAIN;

pub use factory::{FACTORY_MANIFEST, LEGACY_FACTORY_ORDER, load_factory_presets};
pub use library::{
    LibraryError, PRESET_DIR_ENV, PresetEntry, PresetLibrary, PresetList, PresetRef, Source,
    user_preset_dir, user_preset_dir_from,
};
pub use manager::{Manager, SaveError, SaveMode};
pub use migrate::{MigrationReport, default_sources, migrate};
pub use seed::{SeedError, SeedReport, seed};
pub use stage_config::{StageCategory, StageConfig, StageType};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct InputFilterConfig {
    pub hp_enabled: bool,
    pub hp_cutoff: f32,
    pub lp_enabled: bool,
    pub lp_cutoff: f32,
}

impl Default for InputFilterConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl InputFilterConfig {
    pub const DEFAULT: Self = Self {
        hp_enabled: true,
        hp_cutoff: 100.0,
        lp_enabled: true,
        lp_cutoff: 8000.0,
    };
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    pub description: Option<String>,
    pub author: Option<String>,
    pub stages: Vec<StageConfig>,
    pub ir_name: Option<String>,
    /// Linear cab level. Stored as `ir_level`: the old `ir_gain` key held make-up values
    /// (~0.1) for peak-normalised IRs and is deliberately ignored.
    #[serde(rename = "ir_level", default = "default_ir_gain")]
    pub ir_gain: f32,
    #[serde(default)]
    pub pitch_shift_semitones: i32,
    #[serde(default)]
    pub input_filters: InputFilterConfig,
    /// IR on/off. `None` (files written before this field) leaves the IR state unchanged on
    /// load; skipped when `None` so re-saving such a preset adds no `null`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ir_enabled: Option<bool>,
}

const fn default_ir_gain() -> f32 {
    DEFAULT_IR_GAIN
}

impl Default for Preset {
    fn default() -> Self {
        Self {
            name: "New Preset".to_string(),
            author: None,
            description: None,
            stages: Vec::new(),
            ir_name: None,
            ir_gain: DEFAULT_IR_GAIN,
            pitch_shift_semitones: 0,
            input_filters: InputFilterConfig::default(),
            ir_enabled: None,
        }
    }
}

impl Preset {
    pub const fn new(
        name: String,
        stages: Vec<StageConfig>,
        ir_name: Option<String>,
        ir_gain: f32,
        pitch_shift_semitones: i32,
        input_filters: InputFilterConfig,
    ) -> Self {
        Self {
            name,
            description: None,
            author: None,
            stages,
            ir_name,
            // serde_json writes NaN/inf as `null`, which would make the saved preset unloadable.
            ir_gain: finite_or(ir_gain, DEFAULT_IR_GAIN),
            pitch_shift_semitones,
            input_filters,
            ir_enabled: None,
        }
    }

    /// Records whether the IR is on, as every save does.
    #[must_use]
    pub const fn with_ir_enabled(mut self, enabled: bool) -> Self {
        self.ir_enabled = Some(enabled);
        self
    }

    pub fn with_description(mut self, description: &str) -> Self {
        self.description = Some(description.to_string());
        self
    }

    pub fn with_author(mut self, author: &str) -> Self {
        self.author = Some(author.to_string());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Presets saved before IRs were level-matched carry `ir_gain` ≈ 0.1; reading
    /// that as the new level would leave the cab 20 dB down.
    #[test]
    fn legacy_ir_gain_key_is_ignored() {
        let preset: Preset = serde_json::from_str(
            r#"{"name": "Old", "stages": [], "ir_name": null, "ir_gain": 0.1}"#,
        )
        .unwrap();
        assert_eq!(preset.ir_gain, DEFAULT_IR_GAIN);
    }

    #[test]
    fn ir_level_round_trips() {
        let preset = Preset {
            ir_gain: 0.5,
            ..Preset::default()
        };
        let json = serde_json::to_string(&preset).unwrap();
        assert!(json.contains(r#""ir_level":0.5"#), "{json}");
        assert_eq!(serde_json::from_str::<Preset>(&json).unwrap().ir_gain, 0.5);
    }

    #[test]
    fn default_cab_level_is_unity() {
        assert_eq!(Preset::default().ir_gain, 1.0);
        let preset: Preset =
            serde_json::from_str(r#"{"name": "Bare", "stages": [], "ir_name": null}"#).unwrap();
        assert_eq!(preset.ir_gain, 1.0);
    }

    /// A preset as written before `ir_enabled` existed: `to_string_pretty` output, byte for byte.
    const LEGACY_FILE: &str = r#"{
  "name": "Legacy",
  "description": "Written before the IR switch was stored",
  "author": null,
  "stages": [],
  "ir_name": "cab.wav",
  "ir_level": 0.5,
  "pitch_shift_semitones": -2,
  "input_filters": {
    "hp_enabled": true,
    "hp_cutoff": 100.0,
    "lp_enabled": false,
    "lp_cutoff": 8000.0
  }
}"#;

    #[test]
    fn legacy_file_loads_with_ir_enabled_absent() {
        let preset: Preset = serde_json::from_str(LEGACY_FILE).unwrap();
        assert_eq!(preset.ir_enabled, None);
        assert_eq!(Preset::default().ir_enabled, None);
    }

    #[test]
    fn legacy_preset_reserialises_without_null() {
        let preset: Preset = serde_json::from_str(LEGACY_FILE).unwrap();
        let json = serde_json::to_string_pretty(&preset).unwrap();
        assert!(!json.contains("ir_enabled"), "{json}");
        assert_eq!(json, LEGACY_FILE);
    }

    /// Through the real save path: re-saving an old preset rewrites the same bytes.
    #[test]
    fn legacy_file_resaves_byte_identical() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Legacy.json");
        std::fs::write(&path, LEGACY_FILE).unwrap();

        let mut manager = Manager::new(dir.path()).unwrap();
        let preset = manager.get_preset_by_name("Legacy").unwrap().clone();
        manager.save_preset(&preset, SaveMode::Update).unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), LEGACY_FILE);
    }

    #[test]
    fn ir_enabled_round_trips() {
        for enabled in [true, false] {
            let preset = Preset::default().with_ir_enabled(enabled);
            let json = serde_json::to_string(&preset).unwrap();
            assert!(
                json.contains(&format!(r#""ir_enabled":{enabled}"#)),
                "{json}"
            );
            let back: Preset = serde_json::from_str(&json).unwrap();
            assert_eq!(back.ir_enabled, Some(enabled));
        }
    }

    #[test]
    fn no_ir_preset_with_ir_off_parses() {
        let preset: Preset = serde_json::from_str(
            r#"{"name": "DI", "stages": [], "ir_name": null, "ir_enabled": false}"#,
        )
        .unwrap();
        assert_eq!(preset.ir_name, None);
        assert_eq!(preset.ir_enabled, Some(false));
    }

    /// DEF-1: every shipped preset stores its IR switch, so picking one sets the cab: NAM
    /// Starter off (no cabinet), the rest on. A re-save writes the legacy keys plus `ir_enabled`.
    #[test]
    fn shipped_presets_store_their_ir_switch() {
        const KEYS: [&str; 9] = [
            "author",
            "description",
            "input_filters",
            "ir_enabled",
            "ir_level",
            "ir_name",
            "name",
            "pitch_shift_semitones",
            "stages",
        ];
        for file in FACTORY_MANIFEST {
            let (stem, content) = (file.stem, file.json);
            let expected = stem != "NAM_Starter";
            let file: serde_json::Value = serde_json::from_str(content).unwrap();
            assert_eq!(file["ir_enabled"], expected, "{stem}");

            let preset: Preset = serde_json::from_str(content).unwrap();
            assert_eq!(preset.ir_enabled, Some(expected), "{stem}");

            let resaved = serde_json::to_value(&preset).unwrap();
            let keys: Vec<&str> = resaved
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(keys, KEYS, "{stem}");
        }
        assert_eq!(FACTORY_MANIFEST.len(), 12, "every shipped preset checked");
    }
}
