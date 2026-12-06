use iced::widget::column;
use iced::Element;

use rustortion_core::amp::stages::multiband_saturator::MultibandSaturatorConfig;
use crate::components::widgets::common::{labeled_slider, stage_card, sub_head, StageViewState};
use crate::messages::Message;
use crate::theme::{ROW_GAP, SPACE_S};
use crate::tr;

use super::{ParamUpdate, StageMessage};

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

/// Drive (0–100 %) and Level (0–2) of one band.
fn band_rows<'a>(
    drive: f32,
    level: f32,
    on_drive: impl Fn(f32) -> Message + 'a,
    on_level: impl Fn(f32) -> Message + 'a,
) -> [Element<'a, Message>; 2] {
    [
        labeled_slider(tr!(drive), 0.0..=1.0, drive, on_drive, |v| format!("{:.0}%", v * 100.0), 0.01),
        labeled_slider(tr!(level), 0.0..=2.0, level, on_level, |v| format!("{v:.2}"), 0.01),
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
                    labeled_slider(
                        tr!(low_freq),
                        50.0..=500.0,
                        cfg.low_freq,
                        move |v| msg(idx, M::LowFreqChanged(v)),
                        |v| format!("{v:.0} {}", tr!(hz)),
                        1.0,
                    ),
                    labeled_slider(
                        tr!(high_freq),
                        1000.0..=6000.0,
                        cfg.high_freq,
                        move |v| msg(idx, M::HighFreqChanged(v)),
                        |v| format!("{v:.0} {}", tr!(hz)),
                        10.0,
                    ),
                ],
            );
            let low = group(
                tr!(low_band),
                band_rows(
                    cfg.low_drive,
                    cfg.low_level,
                    move |v| msg(idx, M::LowDriveChanged(v)),
                    move |v| msg(idx, M::LowLevelChanged(v)),
                ),
            );
            let mid = group(
                tr!(mid_band),
                band_rows(
                    cfg.mid_drive,
                    cfg.mid_level,
                    move |v| msg(idx, M::MidDriveChanged(v)),
                    move |v| msg(idx, M::MidLevelChanged(v)),
                ),
            );
            let high = group(
                tr!(high_band),
                band_rows(
                    cfg.high_drive,
                    cfg.high_level,
                    move |v| msg(idx, M::HighDriveChanged(v)),
                    move |v| msg(idx, M::HighLevelChanged(v)),
                ),
            );

            column![crossover, low, mid, high].spacing(GROUP_GAP).into()
        },
    )
}
