use serde::{Deserialize, Serialize};

pub mod manager;
pub mod stage_config;

use crate::ir::cabinet::DEFAULT_IR_GAIN;

pub use manager::Manager;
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
        Self {
            hp_enabled: true,
            hp_cutoff: 100.0,
            lp_enabled: true,
            lp_cutoff: 8000.0,
        }
    }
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
            ir_gain,
            pitch_shift_semitones,
            input_filters,
        }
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
}
