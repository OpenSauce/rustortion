use iced::widget::text::Wrapping;
use iced::widget::{checkbox, column, tooltip};
use iced::Element;

use rustortion_core::amp::stages::noise_gate::{NoiseGateConfig, MUTE_DB};
use crate::components::widgets::common::{labeled_row, labeled_slider_tip, tip, stage_card, SliderSpec, StageViewState, SPACING_TIGHT};
use crate::messages::Message;
use crate::theme::{self, ROW_HEIGHT};
use crate::tr;

use super::{tip_for, ParamUpdate, StageMessage, Tip};

// --- Message ---

#[derive(Debug, Clone)]
pub enum NoiseGateMessage {
    ThresholdChanged(f32),
    RangeChanged(f32),
    AttackChanged(f32),
    HoldChanged(f32),
    ReleaseChanged(f32),
    KeyFromInputToggled(bool),
}

// --- Apply ---

pub const fn apply(cfg: &mut NoiseGateConfig, msg: NoiseGateMessage) -> Option<ParamUpdate> {
    match msg {
        NoiseGateMessage::ThresholdChanged(v) => { cfg.threshold_db = v; Some(ParamUpdate::Changed("threshold", v)) }
        NoiseGateMessage::RangeChanged(v) => { cfg.range_db = v; Some(ParamUpdate::Changed("range", v)) }
        NoiseGateMessage::AttackChanged(v) => { cfg.attack_ms = v; Some(ParamUpdate::Changed("attack", v)) }
        NoiseGateMessage::HoldChanged(v) => { cfg.hold_ms = v; Some(ParamUpdate::Changed("hold", v)) }
        NoiseGateMessage::ReleaseChanged(v) => { cfg.release_ms = v; Some(ParamUpdate::Changed("release", v)) }
        NoiseGateMessage::KeyFromInputToggled(on) => {
            cfg.key_from_input = on;
            Some(ParamUpdate::Changed("key_from_input", if on { 1.0 } else { 0.0 }))
        }
    }
}

// --- View ---

const D: NoiseGateConfig = NoiseGateConfig::DEFAULT;
const THRESHOLD: SliderSpec = SliderSpec::new("/threshold_db", -80.0, 0.0, D.threshold_db, 1.0);
// −90 is mute; −89 dB is the last finite stop.
const RANGE: SliderSpec = SliderSpec::new("/range_db", MUTE_DB, 0.0, D.range_db, 1.0);
const ATTACK: SliderSpec = SliderSpec::new("/attack_ms", 0.1, 100.0, D.attack_ms, 0.1);
const HOLD: SliderSpec = SliderSpec::new("/hold_ms", 0.0, 500.0, D.hold_ms, 1.0);
// The stage takes up to 10 s; a converted preset past 2 s keeps its value, thumb at the end.
const RELEASE: SliderSpec = SliderSpec::new("/release_ms", 1.0, 2000.0, D.release_ms, 1.0);
/// Every slider the card draws.
pub const SLIDERS: [SliderSpec; 5] = [THRESHOLD, RANGE, ATTACK, HOLD, RELEASE];
/// Each slider's label tooltip, by field.
pub const TIPS: [(&str, Tip); 5] = [
    (THRESHOLD.field, |t| t.tip_noise_gate_threshold),
    (RANGE.field, |t| t.tip_noise_gate_range),
    (ATTACK.field, |t| t.tip_noise_gate_attack),
    (HOLD.field, |t| t.tip_noise_gate_hold),
    (RELEASE.field, |t| t.tip_noise_gate_release),
];

/// Range readout: the mute label at the bottom stop, else whole dB (never "-0 dB").
fn range_label(v: f32, mute: &str, db: &str) -> String {
    if v <= MUTE_DB {
        mute.to_owned()
    } else {
        format!("{:.0} {db}", v.round() + 0.0)
    }
}

/// The Key row under Threshold (product.md: outside "More"): an empty label cell, then the box at
/// the slider's left edge. The box has no label cell, so its tooltip explains keying (TT-2a).
fn key_row<'a>(idx: usize, keyed: bool) -> Element<'a, Message> {
    let toggle = checkbox(keyed)
        .label(tr!(gate_key_from_input))
        .on_toggle(move |on| Message::Stage(
            idx,
            StageMessage::NoiseGate(NoiseGateMessage::KeyFromInputToggled(on)),
        ))
        .text_wrapping(Wrapping::None)
        .style(theme::checkbox);
    labeled_row(
        "",
        tip(toggle, tr!(tip_noise_gate_key_from_input), tooltip::Position::Top),
    )
    .height(ROW_HEIGHT)
    .into()
}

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
                labeled_slider_tip(
                    tr!(threshold),
                    tip_for(&TIPS, THRESHOLD),
                    THRESHOLD,
                    cfg.threshold_db,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::NoiseGate(NoiseGateMessage::ThresholdChanged(v))
                    ),
                    |v| format!("{v:.1} {}", tr!(db)),
                ),
                key_row(idx, cfg.key_from_input),
                labeled_slider_tip(
                    tr!(range),
                    tip_for(&TIPS, RANGE),
                    RANGE,
                    cfg.range_db,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::NoiseGate(NoiseGateMessage::RangeChanged(v))
                    ),
                    |v| range_label(v, tr!(gate_mute), tr!(db)),
                ),
                labeled_slider_tip(
                    tr!(attack),
                    tip_for(&TIPS, ATTACK),
                    ATTACK,
                    cfg.attack_ms,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::NoiseGate(NoiseGateMessage::AttackChanged(v))
                    ),
                    |v| format!("{v:.1} {}", tr!(ms)),
                ),
                labeled_slider_tip(
                    tr!(hold),
                    tip_for(&TIPS, HOLD),
                    HOLD,
                    cfg.hold_ms,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::NoiseGate(NoiseGateMessage::HoldChanged(v))
                    ),
                    |v| format!("{v:.0} {}", tr!(ms)),
                ),
                labeled_slider_tip(
                    tr!(release),
                    tip_for(&TIPS, RELEASE),
                    RELEASE,
                    cfg.release_ms,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::NoiseGate(NoiseGateMessage::ReleaseChanged(v))
                    ),
                    |v| format!("{v:.0} {}", tr!(ms)),
                ),
            ]
            .spacing(SPACING_TIGHT)
            .into()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, ZH_CN};

    #[test]
    fn every_slider_has_a_label_tooltip() {
        crate::stages::assert_tips_cover(&super::SLIDERS, &super::TIPS);
    }

    #[test]
    fn range_slider_spans_mute_to_zero_and_defaults_to_mute() {
        assert_eq!((RANGE.min, RANGE.max, RANGE.step), (-90.0, 0.0, 1.0));
        assert_eq!(RANGE.default, -90.0);
        assert_eq!((RELEASE.min, RELEASE.max), (1.0, 2000.0));
        assert_eq!(RANGE.field, "/range_db");
    }

    #[test]
    fn range_label_shows_mute_at_the_bottom_stop() {
        assert_eq!(range_label(-90.0, EN.gate_mute, EN.db), "Mute");
        assert_eq!(range_label(-90.0, ZH_CN.gate_mute, ZH_CN.db), "静音");
        assert_eq!(range_label(-89.0, EN.gate_mute, EN.db), "-89 dB");
        assert_eq!(range_label(-20.0, EN.gate_mute, EN.db), "-20 dB");
        assert_eq!(range_label(-0.0, EN.gate_mute, EN.db), "0 dB");
        assert_eq!(range_label(-0.4, EN.gate_mute, EN.db), "0 dB");
    }

    #[test]
    fn range_keys_are_translated() {
        assert_eq!(EN.range, "Range");
        assert_eq!(ZH_CN.range, "范围");
        assert_eq!(EN.gate_mute, "Mute");
        assert_eq!(ZH_CN.gate_mute, "静音");
    }

    #[test]
    fn range_message_sends_the_range_parameter() {
        let mut cfg = NoiseGateConfig::DEFAULT;
        let update = apply(&mut cfg, NoiseGateMessage::RangeChanged(-30.0));
        assert_eq!(cfg.range_db, -30.0);
        assert!(matches!(update, Some(ParamUpdate::Changed("range", v)) if v == -30.0));
    }

    /// NG-6 test 12: a live parameter, no rebuild.
    #[test]
    fn key_toggle_sends_the_key_parameter() {
        let mut cfg = NoiseGateConfig::DEFAULT;
        let update = apply(&mut cfg, NoiseGateMessage::KeyFromInputToggled(true));
        assert!(cfg.key_from_input);
        assert!(matches!(update, Some(ParamUpdate::Changed("key_from_input", v)) if v == 1.0));
        let update = apply(&mut cfg, NoiseGateMessage::KeyFromInputToggled(false));
        assert!(!cfg.key_from_input);
        assert!(matches!(update, Some(ParamUpdate::Changed("key_from_input", v)) if v == 0.0));
    }

    #[test]
    fn key_keys_are_translated() {
        assert_eq!(EN.gate_key_from_input, "Key from input");
        assert_eq!(ZH_CN.gate_key_from_input, "从输入检测");
        assert_eq!(
            EN.tip_noise_gate_key_from_input,
            "The gate listens to your guitar as it enters the chain, not to the signal at this point. \
             Use it when a boost or NAM stage before the gate changes the level."
        );
        assert_eq!(
            ZH_CN.tip_noise_gate_key_from_input,
            "门限检测的是进入效果链时的吉他信号，而不是此处的信号。当噪声门之前的增益或 NAM 模块改变了电平时使用。"
        );
    }
}
