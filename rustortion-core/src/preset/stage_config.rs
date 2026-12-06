use std::fmt::Display;

use serde::{Deserialize, Serialize};

use crate::amp::stages::Stage;
use crate::amp::stages::compressor::CompressorConfig;
use crate::amp::stages::delay::DelayConfig;
use crate::amp::stages::eq::EqConfig;
use crate::amp::stages::level::LevelConfig;
use crate::amp::stages::multiband_saturator::MultibandSaturatorConfig;
use crate::amp::stages::nam::NamConfig;
use crate::amp::stages::noise_gate::NoiseGateConfig;
use crate::amp::stages::poweramp::PowerAmpConfig;
use crate::amp::stages::preamp::PreampConfig;
use crate::amp::stages::reverb::ReverbConfig;
use crate::amp::stages::tonestack::ToneStackConfig;
use crate::amp::stages::tremolo::TremoloConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StageCategory {
    Amp,
    Effect,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StageType {
    #[default]
    Preamp,
    Compressor,
    ToneStack,
    PowerAmp,
    Level,
    NoiseGate,
    MultibandSaturator,
    Nam,
    Delay,
    Reverb,
    Eq,
    Tremolo,
}

impl StageType {
    pub const ALL: &[Self] = &[
        Self::Preamp,
        Self::Compressor,
        Self::ToneStack,
        Self::PowerAmp,
        Self::Level,
        Self::NoiseGate,
        Self::MultibandSaturator,
        Self::Nam,
        Self::Delay,
        Self::Reverb,
        Self::Eq,
        Self::Tremolo,
    ];

    pub const fn category(self) -> StageCategory {
        match self {
            Self::Preamp
            | Self::Compressor
            | Self::ToneStack
            | Self::PowerAmp
            | Self::Level
            | Self::NoiseGate
            | Self::MultibandSaturator
            | Self::Nam => StageCategory::Amp,
            Self::Delay | Self::Reverb | Self::Eq | Self::Tremolo => StageCategory::Effect,
        }
    }

    pub fn for_category(cat: StageCategory) -> Vec<Self> {
        Self::ALL
            .iter()
            .copied()
            .filter(|s| s.category() == cat)
            .collect()
    }
}

impl Display for StageType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Preamp => write!(f, "Preamp"),
            Self::Compressor => write!(f, "Compressor"),
            Self::ToneStack => write!(f, "Tone Stack"),
            Self::PowerAmp => write!(f, "Power Amp"),
            Self::Level => write!(f, "Level"),
            Self::NoiseGate => write!(f, "Noise Gate"),
            Self::MultibandSaturator => write!(f, "Multiband Saturator"),
            Self::Nam => write!(f, "NAM"),
            Self::Delay => write!(f, "Delay"),
            Self::Reverb => write!(f, "Reverb"),
            Self::Eq => write!(f, "EQ"),
            Self::Tremolo => write!(f, "Tremolo"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StageConfig {
    Preamp(PreampConfig),
    Compressor(CompressorConfig),
    ToneStack(ToneStackConfig),
    PowerAmp(PowerAmpConfig),
    Level(LevelConfig),
    NoiseGate(NoiseGateConfig),
    MultibandSaturator(MultibandSaturatorConfig),
    Nam(NamConfig),
    Delay(DelayConfig),
    Reverb(ReverbConfig),
    Eq(EqConfig),
    Tremolo(TremoloConfig),
}

impl From<StageType> for StageConfig {
    fn from(kind: StageType) -> Self {
        match kind {
            StageType::Preamp => Self::Preamp(PreampConfig::default()),
            StageType::Compressor => Self::Compressor(CompressorConfig::default()),
            StageType::ToneStack => Self::ToneStack(ToneStackConfig::default()),
            StageType::PowerAmp => Self::PowerAmp(PowerAmpConfig::default()),
            StageType::Level => Self::Level(LevelConfig::default()),
            StageType::NoiseGate => Self::NoiseGate(NoiseGateConfig::default()),
            StageType::MultibandSaturator => {
                Self::MultibandSaturator(MultibandSaturatorConfig::default())
            }
            StageType::Nam => Self::Nam(NamConfig::default()),
            StageType::Delay => Self::Delay(DelayConfig::default()),
            StageType::Reverb => Self::Reverb(ReverbConfig::default()),
            StageType::Eq => Self::Eq(EqConfig::default()),
            StageType::Tremolo => Self::Tremolo(TremoloConfig::default()),
        }
    }
}

impl StageConfig {
    pub fn to_runtime(&self, sample_rate: f32) -> Box<dyn Stage> {
        match self {
            Self::Preamp(cfg) => Box::new(cfg.to_stage(sample_rate)),
            Self::Compressor(cfg) => Box::new(cfg.to_stage(sample_rate)),
            Self::ToneStack(cfg) => Box::new(cfg.to_stage(sample_rate)),
            Self::PowerAmp(cfg) => Box::new(cfg.to_stage(sample_rate)),
            Self::Level(cfg) => Box::new(cfg.to_stage(sample_rate)),
            Self::NoiseGate(cfg) => Box::new(cfg.to_stage(sample_rate)),
            Self::MultibandSaturator(cfg) => Box::new(cfg.to_stage(sample_rate)),
            Self::Nam(cfg) => Box::new(cfg.to_stage(sample_rate)),
            Self::Delay(cfg) => Box::new(cfg.to_stage(sample_rate)),
            Self::Reverb(cfg) => Box::new(cfg.to_stage(sample_rate)),
            Self::Eq(cfg) => Box::new(cfg.to_stage(sample_rate)),
            Self::Tremolo(cfg) => Box::new(cfg.to_stage(sample_rate)),
        }
    }

    pub const fn stage_type(&self) -> StageType {
        match self {
            Self::Preamp(_) => StageType::Preamp,
            Self::Compressor(_) => StageType::Compressor,
            Self::ToneStack(_) => StageType::ToneStack,
            Self::PowerAmp(_) => StageType::PowerAmp,
            Self::Level(_) => StageType::Level,
            Self::NoiseGate(_) => StageType::NoiseGate,
            Self::MultibandSaturator(_) => StageType::MultibandSaturator,
            Self::Nam(_) => StageType::Nam,
            Self::Delay(_) => StageType::Delay,
            Self::Reverb(_) => StageType::Reverb,
            Self::Eq(_) => StageType::Eq,
            Self::Tremolo(_) => StageType::Tremolo,
        }
    }

    pub const fn category(&self) -> StageCategory {
        self.stage_type().category()
    }

    pub const fn bypassed(&self) -> bool {
        match self {
            Self::Preamp(cfg) => cfg.bypassed,
            Self::Compressor(cfg) => cfg.bypassed,
            Self::ToneStack(cfg) => cfg.bypassed,
            Self::PowerAmp(cfg) => cfg.bypassed,
            Self::Level(cfg) => cfg.bypassed,
            Self::NoiseGate(cfg) => cfg.bypassed,
            Self::MultibandSaturator(cfg) => cfg.bypassed,
            Self::Nam(cfg) => cfg.bypassed,
            Self::Delay(cfg) => cfg.bypassed,
            Self::Reverb(cfg) => cfg.bypassed,
            Self::Eq(cfg) => cfg.bypassed,
            Self::Tremolo(cfg) => cfg.bypassed,
        }
    }

    pub const fn set_bypassed(&mut self, bypassed: bool) {
        match self {
            Self::Preamp(cfg) => cfg.bypassed = bypassed,
            Self::Compressor(cfg) => cfg.bypassed = bypassed,
            Self::ToneStack(cfg) => cfg.bypassed = bypassed,
            Self::PowerAmp(cfg) => cfg.bypassed = bypassed,
            Self::Level(cfg) => cfg.bypassed = bypassed,
            Self::NoiseGate(cfg) => cfg.bypassed = bypassed,
            Self::MultibandSaturator(cfg) => cfg.bypassed = bypassed,
            Self::Nam(cfg) => cfg.bypassed = bypassed,
            Self::Delay(cfg) => cfg.bypassed = bypassed,
            Self::Reverb(cfg) => cfg.bypassed = bypassed,
            Self::Eq(cfg) => cfg.bypassed = bypassed,
            Self::Tremolo(cfg) => cfg.bypassed = bypassed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The externally-tagged JSON key each `StageConfig` variant serializes to.
    ///
    /// These strings are a **file format**: they appear in every preset in
    /// `~/.config/rustortion/presets/` and in every DAW project that persisted a
    /// plugin chain. Renaming a variant (or adding `#[serde(rename)]`) would
    /// silently make every existing preset unreadable, so they are pinned here
    /// as literals rather than derived from the enum.
    const WIRE_NAMES: &[(StageType, &str)] = &[
        (StageType::Preamp, "Preamp"),
        (StageType::Compressor, "Compressor"),
        (StageType::ToneStack, "ToneStack"),
        (StageType::PowerAmp, "PowerAmp"),
        (StageType::Level, "Level"),
        (StageType::NoiseGate, "NoiseGate"),
        (StageType::MultibandSaturator, "MultibandSaturator"),
        (StageType::Nam, "Nam"),
        (StageType::Delay, "Delay"),
        (StageType::Reverb, "Reverb"),
        (StageType::Eq, "Eq"),
        (StageType::Tremolo, "Tremolo"),
    ];

    /// Fails if a stage is registered in `StageType::ALL` but not pinned above,
    /// so adding a 13th stage forces its wire name into the guard below.
    #[test]
    fn every_registered_stage_has_a_pinned_wire_name() {
        assert_eq!(WIRE_NAMES.len(), StageType::ALL.len());
        for stage_type in StageType::ALL {
            assert!(
                WIRE_NAMES.iter().any(|(t, _)| t == stage_type),
                "{stage_type} is registered but has no pinned wire name"
            );
        }
    }

    #[test]
    fn every_stage_config_variant_round_trips_under_a_stable_name() {
        for (stage_type, wire_name) in WIRE_NAMES {
            let config = StageConfig::from(*stage_type);

            let value = serde_json::to_value(&config)
                .unwrap_or_else(|e| panic!("serialize {stage_type}: {e}"));
            let obj = value
                .as_object()
                .unwrap_or_else(|| panic!("{stage_type} did not serialize as a tagged object"));
            assert_eq!(obj.len(), 1, "{stage_type} serialized to more than one key");
            assert_eq!(
                obj.keys().next().unwrap(),
                wire_name,
                "{stage_type} changed its on-disk key — this breaks existing presets"
            );

            let restored: StageConfig = serde_json::from_value(value.clone())
                .unwrap_or_else(|e| panic!("deserialize {stage_type}: {e}"));
            assert_eq!(restored.stage_type(), *stage_type);
            assert_eq!(
                serde_json::to_value(&restored).unwrap(),
                value,
                "{stage_type} lost or renamed a field across the round trip"
            );
        }
    }

    /// The default configs are mostly zeroes and falses, which would hide a
    /// field rename that happens to share a default. Flip a field that every
    /// variant has and prove it survives.
    #[test]
    fn every_stage_config_variant_round_trips_a_non_default_field() {
        for (stage_type, _) in WIRE_NAMES {
            let mut config = StageConfig::from(*stage_type);
            assert!(!config.bypassed(), "{stage_type} defaults to bypassed");
            config.set_bypassed(true);

            let json = serde_json::to_string(&config).unwrap();
            let restored: StageConfig = serde_json::from_str(&json)
                .unwrap_or_else(|e| panic!("deserialize {stage_type}: {e}"));

            assert_eq!(restored.stage_type(), *stage_type);
            assert!(restored.bypassed(), "{stage_type} lost its bypass flag");
        }
    }

    /// The plugin persists its chain as `Vec<StageConfig>` JSON in `chain_state`
    /// (nih-plug `#[persist]`), and a NAM stage stores its model BY NAME. This is
    /// the exact path that recalls a selected model when a DAW project reopens, so
    /// guard it: the model name (and the other NAM fields) must survive a JSON
    /// round-trip.
    #[test]
    fn nam_model_name_survives_chain_state_round_trip() {
        let chain = vec![
            StageConfig::Nam(NamConfig {
                model_name: Some("S-[AMP] Divine Sheep #04".to_owned()),
                input_gain_db: 3.0,
                output_gain_db: -2.0,
                mix: 0.75,
                bypassed: true,
                normalize: false,
            }),
            // A passthrough NAM stage (no model) must round-trip as `None`, not "".
            StageConfig::Nam(NamConfig::default()),
        ];

        let json = serde_json::to_string(&chain).expect("serialize chain_state");
        let restored: Vec<StageConfig> =
            serde_json::from_str(&json).expect("deserialize chain_state");

        assert_eq!(restored.len(), 2);
        let StageConfig::Nam(cfg) = &restored[0] else {
            panic!("expected a NAM stage at index 0");
        };
        assert_eq!(cfg.model_name.as_deref(), Some("S-[AMP] Divine Sheep #04"));
        // Small fixed tolerance — `f32::EPSILON` is the spacing near 1.0, not a
        // general-purpose comparison bound.
        const TOL: f32 = 1e-6;
        assert!((cfg.input_gain_db - 3.0).abs() < TOL);
        assert!((cfg.output_gain_db - (-2.0)).abs() < TOL);
        assert!((cfg.mix - 0.75).abs() < TOL);
        assert!(cfg.bypassed);
        assert!(!cfg.normalize);

        let StageConfig::Nam(cfg) = &restored[1] else {
            panic!("expected a NAM stage at index 1");
        };
        assert_eq!(cfg.model_name, None);
    }
}
