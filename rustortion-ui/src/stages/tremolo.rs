use iced::Element;
use iced::widget::column;

use crate::components::widgets::common::{
    SPACING_TIGHT, SliderSpec, StageViewState, labeled_slider_tip, stage_card,
};
use crate::messages::Message;
use crate::tr;
use rustortion_core::amp::stages::tremolo::TremoloConfig;

use super::{tip_for, ParamUpdate, StageMessage, Tip};

// --- Message ---

#[derive(Debug, Clone)]
pub enum TremoloMessage {
    RateChanged(f32),
    DepthChanged(f32),
    ShapeChanged(f32),
}

// --- Apply ---

pub const fn apply(cfg: &mut TremoloConfig, msg: TremoloMessage) -> Option<ParamUpdate> {
    match msg {
        TremoloMessage::RateChanged(v) => {
            cfg.rate_hz = v;
            Some(ParamUpdate::Changed("rate", v))
        }
        TremoloMessage::DepthChanged(v) => {
            cfg.depth = v;
            Some(ParamUpdate::Changed("depth", v))
        }
        TremoloMessage::ShapeChanged(v) => {
            cfg.shape = v;
            Some(ParamUpdate::Changed("shape", v))
        }
    }
}

// --- View ---

const D: TremoloConfig = TremoloConfig::DEFAULT;
const RATE: SliderSpec = SliderSpec::new("/rate_hz", 0.1, 20.0, D.rate_hz, 0.01);
const DEPTH: SliderSpec = SliderSpec::new("/depth", 0.0, 1.0, D.depth, 0.01);
const SHAPE: SliderSpec = SliderSpec::new("/shape", 0.0, 1.0, D.shape, 0.01);
/// Every slider the card draws.
pub const SLIDERS: [SliderSpec; 3] = [RATE, DEPTH, SHAPE];
/// Each slider's label tooltip, by field.
pub const TIPS: [(&str, Tip); 3] = [
    (RATE.field, |t| t.tip_tremolo_rate),
    (DEPTH.field, |t| t.tip_tremolo_depth),
    (SHAPE.field, |t| t.tip_tremolo_shape),
];

pub fn view(idx: usize, cfg: &TremoloConfig, state: StageViewState) -> Element<'_, Message> {
    stage_card(tr!(stage_tremolo), idx, state, || {
        column![
            labeled_slider_tip(
                tr!(rate),
                tip_for(&TIPS, RATE),
                RATE,
                cfg.rate_hz,
                move |v| Message::Stage(idx, StageMessage::Tremolo(TremoloMessage::RateChanged(v))),
                |v| format!("{v:.2} {}", tr!(hz)),
            ),
            labeled_slider_tip(
                tr!(depth),
                tip_for(&TIPS, DEPTH),
                DEPTH,
                cfg.depth,
                move |v| Message::Stage(idx, StageMessage::Tremolo(TremoloMessage::DepthChanged(v))),
                |v| format!("{:.0}%", v * 100.0),
            ),
            labeled_slider_tip(
                tr!(shape),
                tip_for(&TIPS, SHAPE),
                SHAPE,
                cfg.shape,
                move |v| Message::Stage(idx, StageMessage::Tremolo(TremoloMessage::ShapeChanged(v))),
                |v| format!("{:.0}%", v * 100.0),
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
