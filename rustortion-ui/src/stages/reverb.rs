use iced::widget::column;
use iced::Element;

use rustortion_core::amp::stages::reverb::ReverbConfig;
use crate::components::widgets::common::{labeled_slider, stage_card, SliderSpec, StageViewState, SPACING_TIGHT};
use crate::messages::Message;
use crate::tr;

use super::{ParamUpdate, StageMessage};

// --- Message ---

#[derive(Debug, Clone)]
pub enum ReverbMessage {
    RoomSizeChanged(f32),
    DampingChanged(f32),
    MixChanged(f32),
}

// --- Apply ---

pub const fn apply(cfg: &mut ReverbConfig, msg: ReverbMessage) -> Option<ParamUpdate> {
    match msg {
        ReverbMessage::RoomSizeChanged(v) => { cfg.room_size = v; Some(ParamUpdate::Changed("room_size", v)) }
        ReverbMessage::DampingChanged(v) => { cfg.damping = v; Some(ParamUpdate::Changed("damping", v)) }
        ReverbMessage::MixChanged(v) => { cfg.mix = v; Some(ParamUpdate::Changed("mix", v)) }
    }
}

// --- View ---

const D: ReverbConfig = ReverbConfig::DEFAULT;
const ROOM_SIZE: SliderSpec = SliderSpec::new("/room_size", 0.0, 1.0, D.room_size, 0.01);
const DAMPING: SliderSpec = SliderSpec::new("/damping", 0.0, 1.0, D.damping, 0.01);
const MIX: SliderSpec = SliderSpec::new("/mix", 0.0, 1.0, D.mix, 0.01);
/// Every slider the card draws.
pub const SLIDERS: [SliderSpec; 3] = [ROOM_SIZE, DAMPING, MIX];

pub fn view(
    idx: usize,
    cfg: &ReverbConfig,
    state: StageViewState,
) -> Element<'_, Message> {
    stage_card(
        tr!(stage_reverb),
        idx,
        state,
        || {
            column![
                labeled_slider(
                    tr!(room_size),
                    ROOM_SIZE.range(),
                    cfg.room_size,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Reverb(ReverbMessage::RoomSizeChanged(v))
                    ),
                    |v| format!("{:.0}%", v * 100.0),
                    ROOM_SIZE.step,
                    ROOM_SIZE.default,
                ),
                labeled_slider(
                    tr!(damping),
                    DAMPING.range(),
                    cfg.damping,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Reverb(ReverbMessage::DampingChanged(v))
                    ),
                    |v| format!("{:.0}%", v * 100.0),
                    DAMPING.step,
                    DAMPING.default,
                ),
                labeled_slider(
                    tr!(dry_wet),
                    MIX.range(),
                    cfg.mix,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Reverb(ReverbMessage::MixChanged(v))
                    ),
                    |v| format!("{:.0}%", v * 100.0),
                    MIX.step,
                    MIX.default,
                ),
            ]
            .spacing(SPACING_TIGHT)
            .into()
        },
    )
}
