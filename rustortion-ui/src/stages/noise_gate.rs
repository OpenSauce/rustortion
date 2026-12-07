use iced::widget::column;
use iced::Element;

use rustortion_core::amp::stages::noise_gate::NoiseGateConfig;
use crate::components::widgets::common::{labeled_slider, stage_card, SliderSpec, StageViewState, SPACING_TIGHT};
use crate::messages::Message;
use crate::tr;

use super::{ParamUpdate, StageMessage};

// --- Message ---

#[derive(Debug, Clone)]
pub enum NoiseGateMessage {
    ThresholdChanged(f32),
    RatioChanged(f32),
    AttackChanged(f32),
    HoldChanged(f32),
    ReleaseChanged(f32),
}

// --- Apply ---

pub const fn apply(cfg: &mut NoiseGateConfig, msg: NoiseGateMessage) -> Option<ParamUpdate> {
    match msg {
        NoiseGateMessage::ThresholdChanged(v) => { cfg.threshold_db = v; Some(ParamUpdate::Changed("threshold", v)) }
        NoiseGateMessage::RatioChanged(v) => { cfg.ratio = v; Some(ParamUpdate::Changed("ratio", v)) }
        NoiseGateMessage::AttackChanged(v) => { cfg.attack_ms = v; Some(ParamUpdate::Changed("attack", v)) }
        NoiseGateMessage::HoldChanged(v) => { cfg.hold_ms = v; Some(ParamUpdate::Changed("hold", v)) }
        NoiseGateMessage::ReleaseChanged(v) => { cfg.release_ms = v; Some(ParamUpdate::Changed("release", v)) }
    }
}

// --- View ---

const D: NoiseGateConfig = NoiseGateConfig::DEFAULT;
const THRESHOLD: SliderSpec = SliderSpec::new("/threshold_db", -80.0, 0.0, D.threshold_db, 1.0);
const RATIO: SliderSpec = SliderSpec::new("/ratio", 1.0, 100.0, D.ratio, 1.0);
const ATTACK: SliderSpec = SliderSpec::new("/attack_ms", 0.1, 100.0, D.attack_ms, 0.1);
const HOLD: SliderSpec = SliderSpec::new("/hold_ms", 0.0, 500.0, D.hold_ms, 1.0);
const RELEASE: SliderSpec = SliderSpec::new("/release_ms", 1.0, 1000.0, D.release_ms, 1.0);
/// Every slider the card draws.
pub const SLIDERS: [SliderSpec; 5] = [THRESHOLD, RATIO, ATTACK, HOLD, RELEASE];

pub fn view(
    idx: usize,
    cfg: &NoiseGateConfig,
    state: StageViewState,
) -> Element<'_, Message> {
    stage_card(
        tr!(stage_noise_gate),
        idx,
        state,
        || {
            column![
                labeled_slider(
                    tr!(threshold),
                    THRESHOLD.range(),
                    cfg.threshold_db,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::NoiseGate(NoiseGateMessage::ThresholdChanged(v))
                    ),
                    |v| format!("{v:.1} {}", tr!(db)),
                    THRESHOLD.step,
                    THRESHOLD.default,
                ),
                labeled_slider(
                    tr!(ratio),
                    RATIO.range(),
                    cfg.ratio,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::NoiseGate(NoiseGateMessage::RatioChanged(v))
                    ),
                    |v| format!("{v:.0}:1"),
                    RATIO.step,
                    RATIO.default,
                ),
                labeled_slider(
                    tr!(attack),
                    ATTACK.range(),
                    cfg.attack_ms,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::NoiseGate(NoiseGateMessage::AttackChanged(v))
                    ),
                    |v| format!("{v:.1} {}", tr!(ms)),
                    ATTACK.step,
                    ATTACK.default,
                ),
                labeled_slider(
                    tr!(hold),
                    HOLD.range(),
                    cfg.hold_ms,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::NoiseGate(NoiseGateMessage::HoldChanged(v))
                    ),
                    |v| format!("{v:.0} {}", tr!(ms)),
                    HOLD.step,
                    HOLD.default,
                ),
                labeled_slider(
                    tr!(release),
                    RELEASE.range(),
                    cfg.release_ms,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::NoiseGate(NoiseGateMessage::ReleaseChanged(v))
                    ),
                    |v| format!("{v:.0} {}", tr!(ms)),
                    RELEASE.step,
                    RELEASE.default,
                ),
            ]
            .spacing(SPACING_TIGHT)
            .into()
        },
    )
}
