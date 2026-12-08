use iced::widget::column;
use iced::Element;

use rustortion_core::amp::stages::clipper::ClipperType;
use rustortion_core::amp::stages::preamp::PreampConfig;
use crate::components::widgets::common::{
    labeled_picker_tip, labeled_slider_tip, stage_card, SliderSpec, StageViewState, SPACING_TIGHT,
};
use crate::messages::Message;
use crate::tr;

use super::{tip_for, ParamUpdate, StageMessage, Tip};

// --- Message ---

#[derive(Debug, Clone)]
pub enum PreampMessage {
    GainChanged(f32),
    BiasChanged(f32),
    ClipperChanged(ClipperType),
}

// --- Apply ---

pub const fn apply(cfg: &mut PreampConfig, msg: PreampMessage) -> Option<ParamUpdate> {
    match msg {
        PreampMessage::GainChanged(v) => { cfg.gain = v; Some(ParamUpdate::Changed("gain", v)) }
        PreampMessage::BiasChanged(v) => { cfg.bias = v; Some(ParamUpdate::Changed("bias", v)) }
        PreampMessage::ClipperChanged(c) => { cfg.clipper_type = c; Some(ParamUpdate::NeedsStageRebuild) }
    }
}

// --- View ---

const CLIPPER_TYPES: [ClipperType; 6] = [
    ClipperType::Soft,
    ClipperType::Medium,
    ClipperType::Hard,
    ClipperType::Asymmetric,
    ClipperType::ClassA,
    ClipperType::Triode,
];

const D: PreampConfig = PreampConfig::DEFAULT;
const GAIN: SliderSpec = SliderSpec::new("/gain", 0.0, 10.0, D.gain, 0.1);
const BIAS: SliderSpec = SliderSpec::new("/bias", -1.0, 1.0, D.bias, 0.1);
/// Every slider the card draws.
pub const SLIDERS: [SliderSpec; 2] = [GAIN, BIAS];
/// Each slider's label tooltip, by field.
pub const TIPS: [(&str, Tip); 2] = [
    (GAIN.field, |t| t.tip_preamp_gain),
    (BIAS.field, |t| t.tip_preamp_bias),
];

pub fn view(
    idx: usize,
    cfg: &PreampConfig,
    state: StageViewState,
) -> Element<'_, Message> {
    stage_card(tr!(stage_preamp), idx, state, || {
        column![
            labeled_picker_tip(tr!(clipper), Some(tr!(tip_preamp_clipper)), CLIPPER_TYPES, Some(cfg.clipper_type), move |t| {
                Message::Stage(idx, StageMessage::Preamp(PreampMessage::ClipperChanged(t)))
            }),
            labeled_slider_tip(
                tr!(gain),
                tip_for(&TIPS, GAIN),
                GAIN,
                cfg.gain,
                move |v| Message::Stage(idx, StageMessage::Preamp(PreampMessage::GainChanged(v))),
                |v| format!("{v:.1}"),
            ),
            labeled_slider_tip(
                tr!(bias),
                tip_for(&TIPS, BIAS),
                BIAS,
                cfg.bias,
                move |v| Message::Stage(idx, StageMessage::Preamp(PreampMessage::BiasChanged(v))),
                |v| format!("{v:.2}"),
            ),
        ]
        .spacing(SPACING_TIGHT)
        .into()
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_slider_has_a_label_tooltip() {
        crate::stages::assert_tips_cover(&super::SLIDERS, &super::TIPS);
    }
}
