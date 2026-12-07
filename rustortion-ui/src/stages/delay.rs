use iced::widget::column;
use iced::Element;

use rustortion_core::amp::stages::delay::DelayConfig;
use crate::components::widgets::common::{labeled_slider, stage_card, SliderSpec, StageViewState, SPACING_TIGHT};
use crate::messages::Message;
use crate::tr;

use super::{ParamUpdate, StageMessage};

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
                labeled_slider(
                    tr!(delay_time),
                    DELAY.range(),
                    cfg.delay_ms,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Delay(DelayMessage::DelayTimeChanged(v))
                    ),
                    |v| format!("{v:.0} {}", tr!(ms)),
                    DELAY.step,
                    DELAY.default,
                ),
                labeled_slider(
                    tr!(feedback),
                    FEEDBACK.range(),
                    cfg.feedback,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Delay(DelayMessage::FeedbackChanged(v))
                    ),
                    |v| format!("{v:.2}"),
                    FEEDBACK.step,
                    FEEDBACK.default,
                ),
                labeled_slider(
                    tr!(dry_wet),
                    MIX.range(),
                    cfg.mix,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Delay(DelayMessage::MixChanged(v))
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
