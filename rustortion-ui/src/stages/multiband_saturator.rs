use iced::widget::column;
use iced::Element;

use rustortion_core::amp::stages::multiband_saturator::MultibandSaturatorConfig;
use crate::components::widgets::common::{labeled_slider_tip, stage_card, sub_head, SliderSpec, StageViewState};
use crate::messages::Message;
use crate::theme::{ROW_GAP, SPACE_S};
use crate::tr;

use super::{tip_for, ParamUpdate, StageMessage, Tip};

/// S-10: 6 px more than the row gap above each sub-head after the first (72 px head to head).
const GROUP_GAP: f32 = ROW_GAP + SPACE_S;

// --- Message ---

#[derive(Debug, Clone)]
pub enum MultibandSaturatorMessage {
    LowDriveChanged(f32),
    MidDriveChanged(f32),
    HighDriveChanged(f32),
    LowLevelChanged(f32),
    MidLevelChanged(f32),
    HighLevelChanged(f32),
    LowFreqChanged(f32),
    HighFreqChanged(f32),
}

// --- Apply ---

pub const fn apply(cfg: &mut MultibandSaturatorConfig, msg: MultibandSaturatorMessage) -> Option<ParamUpdate> {
    match msg {
        MultibandSaturatorMessage::LowDriveChanged(v) => { cfg.low_drive = v; Some(ParamUpdate::Changed("low_drive", v)) }
        MultibandSaturatorMessage::MidDriveChanged(v) => { cfg.mid_drive = v; Some(ParamUpdate::Changed("mid_drive", v)) }
        MultibandSaturatorMessage::HighDriveChanged(v) => { cfg.high_drive = v; Some(ParamUpdate::Changed("high_drive", v)) }
        MultibandSaturatorMessage::LowLevelChanged(v) => { cfg.low_level = v; Some(ParamUpdate::Changed("low_level", v)) }
        MultibandSaturatorMessage::MidLevelChanged(v) => { cfg.mid_level = v; Some(ParamUpdate::Changed("mid_level", v)) }
        MultibandSaturatorMessage::HighLevelChanged(v) => { cfg.high_level = v; Some(ParamUpdate::Changed("high_level", v)) }
        MultibandSaturatorMessage::LowFreqChanged(v) => { cfg.low_freq = v; Some(ParamUpdate::Changed("low_freq", v)) }
        MultibandSaturatorMessage::HighFreqChanged(v) => { cfg.high_freq = v; Some(ParamUpdate::Changed("high_freq", v)) }
    }
}

// --- View ---

const fn msg(idx: usize, m: MultibandSaturatorMessage) -> Message {
    Message::Stage(idx, StageMessage::MultibandSaturator(m))
}

/// A sub-head and its two rows (S-9).
fn group<'a>(head: &'a str, rows: [Element<'a, Message>; 2]) -> Element<'a, Message> {
    let [a, b] = rows;
    column![sub_head(head), a, b].spacing(ROW_GAP).into()
}

const D: MultibandSaturatorConfig = MultibandSaturatorConfig::DEFAULT;
const LOW_FREQ: SliderSpec = SliderSpec::new("/low_freq", 50.0, 500.0, D.low_freq, 1.0);
const HIGH_FREQ: SliderSpec = SliderSpec::new("/high_freq", 1000.0, 6000.0, D.high_freq, 10.0);
const fn band_drive(field: &'static str, default: f32) -> SliderSpec {
    SliderSpec::new(field, 0.0, 1.0, default, 0.01)
}
const fn band_level(field: &'static str, default: f32) -> SliderSpec {
    SliderSpec::new(field, 0.0, 2.0, default, 0.01)
}
const LOW: [SliderSpec; 2] = [band_drive("/low_drive", D.low_drive), band_level("/low_level", D.low_level)];
const MID: [SliderSpec; 2] = [band_drive("/mid_drive", D.mid_drive), band_level("/mid_level", D.mid_level)];
const HIGH: [SliderSpec; 2] = [band_drive("/high_drive", D.high_drive), band_level("/high_level", D.high_level)];
/// Every slider the card draws.
pub const SLIDERS: [SliderSpec; 8] = [LOW_FREQ, HIGH_FREQ, LOW[0], LOW[1], MID[0], MID[1], HIGH[0], HIGH[1]];
/// Each slider's label tooltip, by field; the three bands share Drive's and Level's.
pub const TIPS: [(&str, Tip); 8] = [
    (LOW_FREQ.field, |t| t.tip_multiband_saturator_low_freq),
    (HIGH_FREQ.field, |t| t.tip_multiband_saturator_high_freq),
    (LOW[0].field, |t| t.tip_multiband_saturator_drive),
    (LOW[1].field, |t| t.tip_multiband_saturator_level),
    (MID[0].field, |t| t.tip_multiband_saturator_drive),
    (MID[1].field, |t| t.tip_multiband_saturator_level),
    (HIGH[0].field, |t| t.tip_multiband_saturator_drive),
    (HIGH[1].field, |t| t.tip_multiband_saturator_level),
];

/// Drive (0–100 %) and Level (0–2) of one band, on the band's `[drive, level]` specs.
fn band_rows<'a>(
    drive: f32,
    level: f32,
    [drive_spec, level_spec]: [SliderSpec; 2],
    on_drive: impl Fn(f32) -> Message + 'a,
    on_level: impl Fn(f32) -> Message + 'a,
) -> [Element<'a, Message>; 2] {
    [
        labeled_slider_tip(
            tr!(drive),
            tip_for(&TIPS, drive_spec),
            drive_spec,
            drive,
            on_drive,
            |v| format!("{:.0}%", v * 100.0),
        ),
        labeled_slider_tip(
            tr!(level),
            tip_for(&TIPS, level_spec),
            level_spec,
            level,
            on_level,
            |v| format!("{v:.2}"),
        ),
    ]
}

/// Crossover, Low, Mid and High Band stacked on the shared columns (S-10).
pub fn view(
    idx: usize,
    cfg: &MultibandSaturatorConfig,
    state: StageViewState,
) -> Element<'_, Message> {
    use MultibandSaturatorMessage as M;
    stage_card(
        tr!(stage_multiband_saturator),
        idx,
        state,
        || {
            let crossover = group(
                tr!(crossover),
                [
                    labeled_slider_tip(
                        tr!(low_freq),
                        tip_for(&TIPS, LOW_FREQ),
                        LOW_FREQ,
                        cfg.low_freq,
                        move |v| msg(idx, M::LowFreqChanged(v)),
                        |v| format!("{v:.0} {}", tr!(hz)),
                    ),
                    labeled_slider_tip(
                        tr!(high_freq),
                        tip_for(&TIPS, HIGH_FREQ),
                        HIGH_FREQ,
                        cfg.high_freq,
                        move |v| msg(idx, M::HighFreqChanged(v)),
                        |v| format!("{v:.0} {}", tr!(hz)),
                    ),
                ],
            );
            let low = group(
                tr!(low_band),
                band_rows(
                    cfg.low_drive,
                    cfg.low_level,
                    LOW,
                    move |v| msg(idx, M::LowDriveChanged(v)),
                    move |v| msg(idx, M::LowLevelChanged(v)),
                ),
            );
            let mid = group(
                tr!(mid_band),
                band_rows(
                    cfg.mid_drive,
                    cfg.mid_level,
                    MID,
                    move |v| msg(idx, M::MidDriveChanged(v)),
                    move |v| msg(idx, M::MidLevelChanged(v)),
                ),
            );
            let high = group(
                tr!(high_band),
                band_rows(
                    cfg.high_drive,
                    cfg.high_level,
                    HIGH,
                    move |v| msg(idx, M::HighDriveChanged(v)),
                    move |v| msg(idx, M::HighLevelChanged(v)),
                ),
            );

            column![crossover, low, mid, high].spacing(GROUP_GAP).into()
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
