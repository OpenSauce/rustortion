use iced::widget::column;
use iced::Element;

use rustortion_core::amp::stages::delay::DelayConfig;
use crate::components::widgets::common::{labeled_slider_tip, stage_card, SliderSpec, StageViewState, SPACING_TIGHT};
use crate::messages::Message;
use crate::tr;

use super::{tip_for, ParamUpdate, StageMessage, Tip};

// --- Message ---

#[derive(Debug, Clone)]
pub enum DelayMessage {
    DelayTimeChanged(f32),
    FeedbackChanged(f32),
    MixChanged(f32),
}

// --- Apply ---

pub const fn apply(cfg: &mut DelayConfig, msg: DelayMessage) -> Option<ParamUpdate> {
    match msg {
        DelayMessage::DelayTimeChanged(v) => { cfg.delay_ms = v; Some(ParamUpdate::Changed("delay_time", v)) }
        DelayMessage::FeedbackChanged(v) => { cfg.feedback = v; Some(ParamUpdate::Changed("feedback", v)) }
        DelayMessage::MixChanged(v) => { cfg.mix = v; Some(ParamUpdate::Changed("mix", v)) }
    }
}

// --- View ---

const D: DelayConfig = DelayConfig::DEFAULT;
const DELAY: SliderSpec = SliderSpec::new("/delay_ms", 0.0, 2000.0, D.delay_ms, 1.0);
const FEEDBACK: SliderSpec = SliderSpec::new("/feedback", 0.0, 0.95, D.feedback, 0.01);
const MIX: SliderSpec = SliderSpec::new("/mix", 0.0, 1.0, D.mix, 0.01);
/// Every slider the card draws.
pub const SLIDERS: [SliderSpec; 3] = [DELAY, FEEDBACK, MIX];
/// Each slider's label tooltip, by field.
pub const TIPS: [(&str, Tip); 3] = [
    (DELAY.field, |t| t.tip_delay_time),
    (FEEDBACK.field, |t| t.tip_delay_feedback),
    (MIX.field, |t| t.tip_delay_mix),
];

pub fn view(
    idx: usize,
    cfg: &DelayConfig,
    state: StageViewState,
) -> Element<'_, Message> {
    stage_card(
        tr!(stage_delay),
        idx,
        state,
        || {
            column![
                labeled_slider_tip(
                    tr!(delay_time),
                    tip_for(&TIPS, DELAY),
                    DELAY,
                    cfg.delay_ms,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Delay(DelayMessage::DelayTimeChanged(v))
                    ),
                    |v| format!("{v:.0} {}", tr!(ms)),
                ),
                labeled_slider_tip(
                    tr!(feedback),
                    tip_for(&TIPS, FEEDBACK),
                    FEEDBACK,
                    cfg.feedback,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Delay(DelayMessage::FeedbackChanged(v))
                    ),
                    |v| format!("{v:.2}"),
                ),
                labeled_slider_tip(
                    tr!(dry_wet),
                    tip_for(&TIPS, MIX),
                    MIX,
                    cfg.mix,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Delay(DelayMessage::MixChanged(v))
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
