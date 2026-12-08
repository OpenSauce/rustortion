use iced::widget::column;
use iced::Element;

use rustortion_core::amp::stages::reverb::ReverbConfig;
use crate::components::widgets::common::{labeled_slider_tip, stage_card, SliderSpec, StageViewState, SPACING_TIGHT};
use crate::messages::Message;
use crate::tr;

use super::{tip_for, ParamUpdate, StageMessage, Tip};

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
/// Each slider's label tooltip, by field.
pub const TIPS: [(&str, Tip); 3] = [
    (ROOM_SIZE.field, |t| t.tip_reverb_room_size),
    (DAMPING.field, |t| t.tip_reverb_damping),
    (MIX.field, |t| t.tip_reverb_mix),
];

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
                labeled_slider_tip(
                    tr!(room_size),
                    tip_for(&TIPS, ROOM_SIZE),
                    ROOM_SIZE,
                    cfg.room_size,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Reverb(ReverbMessage::RoomSizeChanged(v))
                    ),
                    |v| format!("{:.0}%", v * 100.0),
                ),
                labeled_slider_tip(
                    tr!(damping),
                    tip_for(&TIPS, DAMPING),
                    DAMPING,
                    cfg.damping,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Reverb(ReverbMessage::DampingChanged(v))
                    ),
                    |v| format!("{:.0}%", v * 100.0),
                ),
                labeled_slider_tip(
                    tr!(dry_wet),
                    tip_for(&TIPS, MIX),
                    MIX,
                    cfg.mix,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Reverb(ReverbMessage::MixChanged(v))
                    ),
                    |v| format!("{:.0}%", v * 100.0),
                ),
            ]
            .spacing(SPACING_TIGHT)
            .into()
        },
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_slider_has_a_label_tooltip() {
        crate::stages::assert_tips_cover(&super::SLIDERS, &super::TIPS);
    }
}
