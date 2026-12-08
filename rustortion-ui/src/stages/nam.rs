use iced::Element;

use rustortion_core::amp::stages::nam::NamConfig;

use crate::components::nam_browser::status::{self, NamStatus};
use crate::components::nam_browser::tree::leaf_label;
use crate::components::widgets::common::{SliderSpec, StageViewState, stage_link_row};
use crate::messages::{Message, NamTabMessage};
use crate::tr;

use super::{ParamUpdate, Tip};

// --- Message ---

#[derive(Debug, Clone)]
pub enum NamMessage {
    ModelSelected(String),
    InputGainChanged(f32),
    OutputGainChanged(f32),
    MixChanged(f32),
    NormalizeToggled(bool),
}

pub fn apply(cfg: &mut NamConfig, msg: NamMessage) -> Option<ParamUpdate> {
    match msg {
        NamMessage::ModelSelected(key) => {
            cfg.model_name = Some(key);
            // Selecting a model is a non-float change: rebuild the stage.
            Some(ParamUpdate::NeedsStageRebuild)
        }
        NamMessage::InputGainChanged(v) => {
            cfg.input_gain_db = v;
            Some(ParamUpdate::Changed("input_gain_db", v))
        }
        NamMessage::OutputGainChanged(v) => {
            cfg.output_gain_db = v;
            Some(ParamUpdate::Changed("output_gain_db", v))
        }
        NamMessage::MixChanged(v) => {
            cfg.mix = v;
            Some(ParamUpdate::Changed("mix", v))
        }
        NamMessage::NormalizeToggled(on) => {
            cfg.normalize = on;
            // The gain is resolved from metadata at build time.
            Some(ParamUpdate::NeedsStageRebuild)
        }
    }
}

// --- View ---

const D: NamConfig = NamConfig::DEFAULT;
/// The NAM tab pane's gain and mix sliders (`nam_browser/pane.rs`).
pub const INPUT_GAIN: SliderSpec =
    SliderSpec::new("/input_gain_db", -24.0, 24.0, D.input_gain_db, 0.1);
pub const OUTPUT_GAIN: SliderSpec =
    SliderSpec::new("/output_gain_db", -24.0, 24.0, D.output_gain_db, 0.1);
pub const MIX: SliderSpec = SliderSpec::new("/mix", 0.0, 1.0, D.mix, 0.01);
/// Every slider the pane draws.
pub const SLIDERS: [SliderSpec; 3] = [INPUT_GAIN, OUTPUT_GAIN, MIX];
/// The pane's label tooltips by field (TT-1); the AMP tab's card is a link row with no labels.
/// Mirrors the keys `nam_browser/pane.rs` renders directly; keep the two in step.
pub const TIPS: [(&str, Tip); 3] = [
    (INPUT_GAIN.field, |t| t.nam_input_gain_tip),
    (OUTPUT_GAIN.field, |t| t.nam_output_gain_tip),
    (MIX.field, |t| t.nam_mix_tip),
];

/// "NAM 2 · leaf"; an empty stage is "NAM 1" alone, since its tag says why (AM-5).
fn row_label(idx: usize, cfg: &NamConfig) -> String {
    let stage = format!("{} {}", tr!(stage_nam), idx + 1);
    match cfg.model_name.as_deref() {
        Some(key) => format!("{stage} · {}", leaf_label(key)),
        None => stage,
    }
}

/// The link row's warning tag: the status's words in capitals (AM-5).
pub(crate) fn row_tag(status: NamStatus) -> Option<String> {
    status.reason().map(str::to_uppercase)
}

pub fn view(idx: usize, cfg: &NamConfig, state: StageViewState) -> Element<'_, Message> {
    stage_link_row(
        row_label(idx, cfg),
        row_tag(status::of_config(cfg, state.engine_rate)),
        idx,
        &state,
        tr!(nam_open),
        Message::Nam(NamTabMessage::OpenStage(idx)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_slider_has_a_label_tooltip() {
        crate::stages::assert_tips_cover(&SLIDERS, &TIPS);
    }

    #[test]
    fn the_amp_tab_row_names_the_stage_and_its_model() {
        let with_model = NamConfig {
            model_name: Some("Pack/Deep/leaf".into()),
            ..NamConfig::default()
        };
        assert_eq!(
            row_label(1, &with_model),
            format!("{} 2 · leaf", tr!(stage_nam))
        );
        assert_eq!(
            row_label(0, &NamConfig::default()),
            format!("{} 1", tr!(stage_nam))
        );
    }

    #[test]
    fn the_row_tag_is_the_reason_in_capitals() {
        crate::i18n::set_language(crate::i18n::Language::English);
        assert_eq!(row_tag(NamStatus::Ready), None);
        assert_eq!(
            row_tag(NamStatus::Empty).as_deref(),
            Some("NO MODEL LOADED")
        );
        assert_eq!(
            row_tag(NamStatus::Missing).as_deref(),
            Some("MODEL NOT FOUND")
        );
        assert_eq!(
            row_tag(NamStatus::RateMismatch { model_hz: 44_100 }).as_deref(),
            Some("BYPASSED: SAMPLE RATE MISMATCH")
        );
    }

    #[test]
    fn selecting_a_model_rebuilds_the_stage() {
        let mut cfg = NamConfig::default();
        let update = apply(&mut cfg, NamMessage::ModelSelected("a".into()));
        assert_eq!(cfg.model_name.as_deref(), Some("a"));
        assert!(matches!(update, Some(ParamUpdate::NeedsStageRebuild)));
    }

    #[test]
    fn toggling_normalize_rebuilds_the_stage() {
        let mut cfg = NamConfig::default();
        let update = apply(&mut cfg, NamMessage::NormalizeToggled(false));
        assert!(!cfg.normalize);
        assert!(matches!(update, Some(ParamUpdate::NeedsStageRebuild)));
    }
}
