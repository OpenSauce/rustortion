use iced::widget::column;
use iced::Element;

use rustortion_core::amp::stages::compressor::CompressorConfig;
use crate::components::widgets::common::{labeled_slider_tip, stage_card, SliderSpec, StageViewState, SPACING_TIGHT};
use crate::messages::Message;
use crate::tr;

use super::{tip_for, ParamUpdate, StageMessage, Tip};

// --- Message ---

#[derive(Debug, Clone)]
pub enum CompressorMessage {
    ThresholdChanged(f32),
    RatioChanged(f32),
    AttackChanged(f32),
    ReleaseChanged(f32),
    MakeupChanged(f32),
}

// --- Apply ---

pub const fn apply(cfg: &mut CompressorConfig, msg: CompressorMessage) -> Option<ParamUpdate> {
    match msg {
        CompressorMessage::ThresholdChanged(v) => { cfg.threshold_db = v; Some(ParamUpdate::Changed("threshold", v)) }
        CompressorMessage::RatioChanged(v) => { cfg.ratio = v; Some(ParamUpdate::Changed("ratio", v)) }
        CompressorMessage::AttackChanged(v) => { cfg.attack_ms = v; Some(ParamUpdate::Changed("attack", v)) }
        CompressorMessage::ReleaseChanged(v) => { cfg.release_ms = v; Some(ParamUpdate::Changed("release", v)) }
        CompressorMessage::MakeupChanged(v) => { cfg.makeup_db = v; Some(ParamUpdate::Changed("makeup", v)) }
    }
}

// --- View ---

const D: CompressorConfig = CompressorConfig::DEFAULT;
const THRESHOLD: SliderSpec = SliderSpec::new("/threshold_db", -60.0, 0.0, D.threshold_db, 1.0);
const RATIO: SliderSpec = SliderSpec::new("/ratio", 1.0, 20.0, D.ratio, 0.1);
const ATTACK: SliderSpec = SliderSpec::new("/attack_ms", 0.1, 100.0, D.attack_ms, 0.1);
const RELEASE: SliderSpec = SliderSpec::new("/release_ms", 10.0, 1000.0, D.release_ms, 1.0);
const MAKEUP: SliderSpec = SliderSpec::new("/makeup_db", -12.0, 24.0, D.makeup_db, 0.1);
/// Every slider the card draws.
pub const SLIDERS: [SliderSpec; 5] = [THRESHOLD, RATIO, ATTACK, RELEASE, MAKEUP];
/// Each slider's label tooltip, by field.
pub const TIPS: [(&str, Tip); 5] = [
    (THRESHOLD.field, |t| t.tip_compressor_threshold),
    (RATIO.field, |t| t.tip_compressor_ratio),
    (ATTACK.field, |t| t.tip_compressor_attack),
    (RELEASE.field, |t| t.tip_compressor_release),
    (MAKEUP.field, |t| t.tip_compressor_makeup),
];

pub fn view(
    idx: usize,
    cfg: &CompressorConfig,
    state: StageViewState,
) -> Element<'_, Message> {
    stage_card(
        tr!(stage_compressor),
        idx,
        state,
        || {
            column![
                labeled_slider_tip(
                    tr!(threshold),
                    tip_for(&TIPS, THRESHOLD),
                    THRESHOLD,
                    cfg.threshold_db,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Compressor(CompressorMessage::ThresholdChanged(v))
                    ),
                    |v| format!("{v:.1} {}", tr!(db)),
                ),
                labeled_slider_tip(
                    tr!(ratio),
                    tip_for(&TIPS, RATIO),
                    RATIO,
                    cfg.ratio,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Compressor(CompressorMessage::RatioChanged(v))
                    ),
                    |v| format!("{v:.1}:1"),
                ),
                labeled_slider_tip(
                    tr!(attack),
                    tip_for(&TIPS, ATTACK),
                    ATTACK,
                    cfg.attack_ms,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Compressor(CompressorMessage::AttackChanged(v))
                    ),
                    |v| format!("{v:.1} {}", tr!(ms)),
                ),
                labeled_slider_tip(
                    tr!(release),
                    tip_for(&TIPS, RELEASE),
                    RELEASE,
                    cfg.release_ms,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Compressor(CompressorMessage::ReleaseChanged(v))
                    ),
                    |v| format!("{v:.0} {}", tr!(ms)),
                ),
                labeled_slider_tip(
                    tr!(makeup),
                    tip_for(&TIPS, MAKEUP),
                    MAKEUP,
                    cfg.makeup_db,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::Compressor(CompressorMessage::MakeupChanged(v))
                    ),
                    |v| format!("{v:.1} {}", tr!(db)),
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
