use iced::widget::column;
use iced::Element;

use rustortion_core::amp::stages::tonestack::{ToneStackConfig, ToneStackModel};
use crate::components::widgets::common::{
    labeled_picker_tip, labeled_slider_tip, stage_card, SliderSpec, StageViewState, SPACING_TIGHT,
};
use crate::messages::Message;
use crate::tr;

use super::{tip_for, ParamUpdate, StageMessage, Tip};

// --- Message ---

#[derive(Debug, Clone)]
pub enum ToneStackMessage {
    ModelChanged(ToneStackModel),
    BassChanged(f32),
    MidChanged(f32),
    TrebleChanged(f32),
    PresenceChanged(f32),
}

// --- Apply ---

pub const fn apply(cfg: &mut ToneStackConfig, msg: ToneStackMessage) -> Option<ParamUpdate> {
    match msg {
        ToneStackMessage::ModelChanged(mo) => { cfg.model = mo; Some(ParamUpdate::NeedsStageRebuild) }
        ToneStackMessage::BassChanged(v) => { cfg.bass = v; Some(ParamUpdate::Changed("bass", v)) }
        ToneStackMessage::MidChanged(v) => { cfg.mid = v; Some(ParamUpdate::Changed("mid", v)) }
        ToneStackMessage::TrebleChanged(v) => { cfg.treble = v; Some(ParamUpdate::Changed("treble", v)) }
        ToneStackMessage::PresenceChanged(v) => { cfg.presence = v; Some(ParamUpdate::Changed("presence", v)) }
    }
}

// --- View ---

const TONE_STACK_MODELS: [ToneStackModel; 4] = [
    ToneStackModel::Modern,
    ToneStackModel::British,
    ToneStackModel::American,
    ToneStackModel::Flat,
];

const D: ToneStackConfig = ToneStackConfig::DEFAULT;
const BASS: SliderSpec = SliderSpec::new("/bass", 0.0, 2.0, D.bass, 0.05);
const MID: SliderSpec = SliderSpec::new("/mid", 0.0, 2.0, D.mid, 0.05);
const TREBLE: SliderSpec = SliderSpec::new("/treble", 0.0, 2.0, D.treble, 0.05);
const PRESENCE: SliderSpec = SliderSpec::new("/presence", 0.0, 2.0, D.presence, 0.05);
/// Every slider the card draws.
pub const SLIDERS: [SliderSpec; 4] = [BASS, MID, TREBLE, PRESENCE];
/// Each slider's label tooltip, by field.
pub const TIPS: [(&str, Tip); 4] = [
    (BASS.field, |t| t.tip_tonestack_bass),
    (MID.field, |t| t.tip_tonestack_mid),
    (TREBLE.field, |t| t.tip_tonestack_treble),
    (PRESENCE.field, |t| t.tip_tonestack_presence),
];

pub fn view(
    idx: usize,
    cfg: &ToneStackConfig,
    state: StageViewState,
) -> Element<'_, Message> {
    stage_card(
        tr!(stage_tone_stack),
        idx,
        state,
        || {
            column![
                labeled_picker_tip(tr!(model), Some(tr!(tip_tonestack_model)), TONE_STACK_MODELS, Some(cfg.model), move |m| {
                    Message::Stage(
                        idx,
                        StageMessage::ToneStack(ToneStackMessage::ModelChanged(m)),
                    )
                }),
                labeled_slider_tip(
                    tr!(bass),
                    tip_for(&TIPS, BASS),
                    BASS,
                    cfg.bass,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::ToneStack(ToneStackMessage::BassChanged(v))
                    ),
                    |v| format!("{v:.2}"),
                ),
                labeled_slider_tip(
                    tr!(mid),
                    tip_for(&TIPS, MID),
                    MID,
                    cfg.mid,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::ToneStack(ToneStackMessage::MidChanged(v))
                    ),
                    |v| format!("{v:.2}"),
                ),
                labeled_slider_tip(
                    tr!(treble),
                    tip_for(&TIPS, TREBLE),
                    TREBLE,
                    cfg.treble,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::ToneStack(ToneStackMessage::TrebleChanged(v))
                    ),
                    |v| format!("{v:.2}"),
                ),
                labeled_slider_tip(
                    tr!(presence),
                    tip_for(&TIPS, PRESENCE),
                    PRESENCE,
                    cfg.presence,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::ToneStack(ToneStackMessage::PresenceChanged(v))
                    ),
                    |v| format!("{v:.2}"),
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
