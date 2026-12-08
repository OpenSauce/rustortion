use iced::widget::column;
use iced::Element;

use rustortion_core::amp::stages::poweramp::{PowerAmpConfig, PowerAmpType};
use crate::components::widgets::common::{
    labeled_picker_tip, labeled_slider_tip, stage_card, SliderSpec, StageViewState, SPACING_TIGHT,
};
use crate::messages::Message;
use crate::tr;

use super::{tip_for, ParamUpdate, StageMessage, Tip};

// --- Message ---

#[derive(Debug, Clone)]
pub enum PowerAmpMessage {
    TypeChanged(PowerAmpType),
    DriveChanged(f32),
    SagChanged(f32),
    SagReleaseChanged(f32),
}

// --- Apply ---

pub const fn apply(cfg: &mut PowerAmpConfig, msg: PowerAmpMessage) -> Option<ParamUpdate> {
    match msg {
        PowerAmpMessage::TypeChanged(t) => { cfg.amp_type = t; Some(ParamUpdate::NeedsStageRebuild) }
        PowerAmpMessage::DriveChanged(v) => { cfg.drive = v; Some(ParamUpdate::Changed("drive", v)) }
        PowerAmpMessage::SagChanged(v) => { cfg.sag = v; Some(ParamUpdate::Changed("sag", v)) }
        PowerAmpMessage::SagReleaseChanged(v) => { cfg.sag_release = v; Some(ParamUpdate::Changed("sag_release", v)) }
    }
}

// --- View ---

const POWER_AMP_TYPES: [PowerAmpType; 3] = [
    PowerAmpType::ClassA,
    PowerAmpType::ClassAB,
    PowerAmpType::ClassB,
];

const D: PowerAmpConfig = PowerAmpConfig::DEFAULT;
const DRIVE: SliderSpec = SliderSpec::new("/drive", 0.0, 1.0, D.drive, 0.05);
const SAG: SliderSpec = SliderSpec::new("/sag", 0.0, 1.0, D.sag, 0.05);
const SAG_RELEASE: SliderSpec = SliderSpec::new("/sag_release", 40.0, 200.0, D.sag_release, 5.0);
/// Every slider the card draws.
pub const SLIDERS: [SliderSpec; 3] = [DRIVE, SAG, SAG_RELEASE];
/// Each slider's label tooltip, by field.
pub const TIPS: [(&str, Tip); 3] = [
    (DRIVE.field, |t| t.tip_poweramp_drive),
    (SAG.field, |t| t.tip_poweramp_sag),
    (SAG_RELEASE.field, |t| t.tip_poweramp_sag_release),
];

pub fn view(
    idx: usize,
    cfg: &PowerAmpConfig,
    state: StageViewState,
) -> Element<'_, Message> {
    stage_card(
        tr!(stage_power_amp),
        idx,
        state,
        || {
            column![
                labeled_picker_tip(tr!(type_label), Some(tr!(tip_poweramp_type)), POWER_AMP_TYPES, Some(cfg.amp_type), move |t| {
                    Message::Stage(idx, StageMessage::PowerAmp(PowerAmpMessage::TypeChanged(t)))
                }),
                labeled_slider_tip(
                    tr!(drive),
                    tip_for(&TIPS, DRIVE),
                    DRIVE,
                    cfg.drive,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::PowerAmp(PowerAmpMessage::DriveChanged(v))
                    ),
                    |v| format!("{v:.2}"),
                ),
                labeled_slider_tip(
                    tr!(sag),
                    tip_for(&TIPS, SAG),
                    SAG,
                    cfg.sag,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::PowerAmp(PowerAmpMessage::SagChanged(v))
                    ),
                    |v| format!("{v:.2}"),
                ),
                labeled_slider_tip(
                    tr!(sag_release),
                    tip_for(&TIPS, SAG_RELEASE),
                    SAG_RELEASE,
                    cfg.sag_release,
                    move |v| Message::Stage(
                        idx,
                        StageMessage::PowerAmp(PowerAmpMessage::SagReleaseChanged(v))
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
    use rustortion_core::amp::stages::poweramp::PowerAmpConfig;

    #[test]
    fn every_slider_has_a_label_tooltip() {
        crate::stages::assert_tips_cover(&super::SLIDERS, &super::TIPS);
    }

    #[test]
    fn test_preset_backward_compat() {
        let json = r#"{"drive":0.5,"amp_type":"ClassAB","sag":0.3}"#;
        let cfg: PowerAmpConfig = serde_json::from_str(json).unwrap();
        assert!(
            (cfg.sag_release - 120.0).abs() < 1e-6,
            "missing sag_release should default to 120.0, got {}",
            cfg.sag_release
        );
    }
}
