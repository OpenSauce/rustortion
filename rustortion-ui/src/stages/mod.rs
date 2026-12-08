pub use rustortion_core::preset::stage_config::{StageCategory, StageConfig, StageType};

use crate::components::widgets::common::SliderSpec;
use crate::messages::Message;
use iced::Element;

/// Result of applying a stage message to a config.
#[derive(Debug, Clone)]
pub enum ParamUpdate {
    /// A float parameter changed -- forward via `SetParameter` message.
    Changed(&'static str, f32),
    /// A non-float parameter changed -- rebuild this stage only.
    NeedsStageRebuild,
}

/// A label tooltip, read off the current language's translations (TT-2a).
pub type Tip = fn(&crate::i18n::Translations) -> &'static str;

/// The tooltip `tips` gives `spec`'s field, in the current language.
pub fn tip_for(tips: &[(&str, Tip)], spec: SliderSpec) -> Option<&'static str> {
    tips.iter()
        .find(|(field, _)| *field == spec.field)
        .map(|(_, get)| get(crate::i18n::translations()))
}

/// Panics unless every slider in `sliders` has exactly one tooltip in `tips`, and `tips` names
/// no other field.
#[cfg(test)]
pub fn assert_tips_cover(sliders: &[SliderSpec], tips: &[(&str, Tip)]) {
    for s in sliders {
        let n = tips.iter().filter(|(field, _)| *field == s.field).count();
        assert_eq!(n, 1, "{} has {n} tooltips", s.field);
    }
    assert_eq!(
        tips.len(),
        sliders.len(),
        "a tooltip names a field with no slider"
    );
}

macro_rules! gui_stage_registry {
    (
        $( $Variant:ident => $module:ident, $Msg:ident, $tr_key:ident );+ $(;)?
    ) => {
        // --- Module declarations ---
        $( pub mod $module; )+

        // --- Re-exports ---
        $( pub use $module::$Msg; )+

        // --- StageMessage ---
        #[derive(Debug, Clone)]
        pub enum StageMessage {
            $( $Variant($Msg), )+
        }

        pub fn stage_type_label(st: &StageType) -> String {
            match st {
                $( StageType::$Variant => crate::tr!($tr_key).to_string(), )+
            }
        }

        pub fn apply_stage_config(cfg: &mut StageConfig, msg: StageMessage) -> Option<ParamUpdate> {
            match (cfg, msg) {
                $(
                    (StageConfig::$Variant(c), StageMessage::$Variant(m)) => {
                        $module::apply(c, m)
                    }
                )+
                _ => None,
            }
        }

        pub fn view_stage_config(cfg: &StageConfig, idx: usize, state: crate::components::widgets::common::StageViewState) -> Element<'_, Message> {
            match cfg {
                $( StageConfig::$Variant(c) => $module::view(idx, c, state), )+
            }
        }
    };
}

gui_stage_registry! {
    Preamp             => preamp,               PreampMessage,             stage_preamp;
    Compressor         => compressor,           CompressorMessage,         stage_compressor;
    ToneStack          => tonestack,            ToneStackMessage,          stage_tone_stack;
    PowerAmp           => poweramp,             PowerAmpMessage,           stage_power_amp;
    Level              => level,                LevelMessage,              stage_level;
    NoiseGate          => noise_gate,           NoiseGateMessage,          stage_noise_gate;
    MultibandSaturator => multiband_saturator,  MultibandSaturatorMessage, stage_multiband_saturator;
    Nam                => nam,                  NamMessage,                stage_nam;
    Delay              => delay,                DelayMessage,              stage_delay;
    Reverb             => reverb,               ReverbMessage,             stage_reverb;
    Eq                 => eq,                   EqMessage,                 stage_eq;
    Tremolo            => tremolo,              TremoloMessage,            stage_tremolo;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::collections::BTreeSet;

    /// The sliders each stage draws; exhaustive, so a new stage has to list its own.
    const fn sliders(kind: StageType) -> &'static [SliderSpec] {
        match kind {
            StageType::Preamp => &preamp::SLIDERS,
            StageType::Compressor => &compressor::SLIDERS,
            StageType::ToneStack => &tonestack::SLIDERS,
            StageType::PowerAmp => &poweramp::SLIDERS,
            StageType::Level => &level::SLIDERS,
            StageType::NoiseGate => &noise_gate::SLIDERS,
            StageType::MultibandSaturator => &multiband_saturator::SLIDERS,
            StageType::Nam => &nam::SLIDERS,
            StageType::Delay => &delay::SLIDERS,
            StageType::Reverb => &reverb::SLIDERS,
            StageType::Eq => &eq::SLIDERS,
            StageType::Tremolo => &tremolo::SLIDERS,
        }
    }

    /// Each stage's label tooltips; exhaustive, so a new stage has to give its own.
    const fn tips(kind: StageType) -> &'static [(&'static str, Tip)] {
        match kind {
            StageType::Preamp => &preamp::TIPS,
            StageType::Compressor => &compressor::TIPS,
            StageType::ToneStack => &tonestack::TIPS,
            StageType::PowerAmp => &poweramp::TIPS,
            StageType::Level => &level::TIPS,
            StageType::NoiseGate => &noise_gate::TIPS,
            StageType::MultibandSaturator => &multiband_saturator::TIPS,
            StageType::Nam => &nam::TIPS,
            StageType::Delay => &delay::TIPS,
            StageType::Reverb => &reverb::TIPS,
            StageType::Eq => &eq::TIPS,
            StageType::Tremolo => &tremolo::TIPS,
        }
    }

    #[test]
    fn every_stage_slider_has_a_label_tooltip() {
        for &kind in StageType::ALL {
            assert_tips_cover(sliders(kind), tips(kind));
        }
    }

    /// The default config of `kind` as JSON, read by field name below.
    fn default_config(kind: StageType) -> Value {
        let tagged = serde_json::to_value(StageConfig::from(kind)).unwrap();
        tagged[format!("{kind:?}")].clone()
    }

    /// JSON pointers of every number in `value`, e.g. `/gain`, `/gains/3`.
    fn numeric_fields(value: &Value, at: &str, out: &mut BTreeSet<String>) {
        match value {
            Value::Number(_) => {
                out.insert(at.to_owned());
            }
            Value::Array(items) => {
                for (i, v) in items.iter().enumerate() {
                    numeric_fields(v, &format!("{at}/{i}"), out);
                }
            }
            Value::Object(map) => {
                for (k, v) in map {
                    numeric_fields(v, &format!("{at}/{k}"), out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn every_slider_resets_to_its_config_default() {
        for &kind in StageType::ALL {
            let config = default_config(kind);
            for s in sliders(kind) {
                let Some(expected) = config.pointer(s.field).and_then(Value::as_f64) else {
                    panic!("{kind:?}: the config has no number at {}", s.field);
                };
                assert_eq!(s.default, expected as f32, "{kind:?} {}", s.field);
                assert!(s.range().contains(&s.default), "{kind:?} {}", s.field);
                assert!(s.step > 0.0, "{kind:?} {}", s.field);
            }
        }
    }

    // Guards against a config field the card cannot edit or reset; a hidden field fails here.
    #[test]
    fn every_numeric_config_field_has_exactly_one_slider() {
        for &kind in StageType::ALL {
            let mut fields = BTreeSet::new();
            numeric_fields(&default_config(kind), "", &mut fields);
            let specs = sliders(kind);
            let listed: BTreeSet<String> = specs.iter().map(|s| s.field.to_owned()).collect();
            assert_eq!(
                listed.len(),
                specs.len(),
                "{kind:?}: a field has two sliders"
            );
            assert_eq!(listed, fields, "{kind:?}");
        }
    }
}
