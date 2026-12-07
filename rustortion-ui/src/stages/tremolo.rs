use iced::Element;
use iced::widget::column;

use crate::components::widgets::common::{
    SPACING_TIGHT, SliderSpec, StageViewState, labeled_slider, stage_card,
};
use crate::messages::Message;
use crate::tr;
use rustortion_core::amp::stages::tremolo::TremoloConfig;

use super::{ParamUpdate, StageMessage};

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

pub fn view(idx: usize, cfg: &TremoloConfig, state: StageViewState) -> Element<'_, Message> {
    stage_card(tr!(stage_tremolo), idx, state, || {
        column![
            labeled_slider(
                tr!(rate),
                RATE.range(),
                cfg.rate_hz,
                move |v| Message::Stage(idx, StageMessage::Tremolo(TremoloMessage::RateChanged(v))),
                |v| format!("{v:.2} {}", tr!(hz)),
                RATE.step,
                RATE.default,
            ),
            labeled_slider(
                tr!(depth),
                DEPTH.range(),
                cfg.depth,
                move |v| Message::Stage(idx, StageMessage::Tremolo(TremoloMessage::DepthChanged(v))),
                |v| format!("{:.0}%", v * 100.0),
                DEPTH.step,
                DEPTH.default,
            ),
            labeled_slider(
                tr!(shape),
                SHAPE.range(),
                cfg.shape,
                move |v| Message::Stage(idx, StageMessage::Tremolo(TremoloMessage::ShapeChanged(v))),
                |v| format!("{:.0}%", v * 100.0),
                SHAPE.step,
                SHAPE.default,
            ),
        ]
        .spacing(SPACING_TIGHT)
        .into()
    })
}
