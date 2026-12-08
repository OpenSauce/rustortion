use iced::Element;

use rustortion_core::amp::stages::eq::{BAND_FREQS, EqConfig, MAX_GAIN_DB, MIN_GAIN_DB, NUM_BANDS};
use crate::components::widgets::common::{
    fader_bank, labeled_vertical_slider, stage_card, SliderSpec, StageViewState,
};
use crate::messages::Message;
use crate::tr;

use super::{tip_for, ParamUpdate, StageMessage, Tip};

const BAND_NAMES: [&str; 16] = [
    "band_0", "band_1", "band_2", "band_3",
    "band_4", "band_5", "band_6", "band_7",
    "band_8", "band_9", "band_10", "band_11",
    "band_12", "band_13", "band_14", "band_15",
];

/// S-8: each fader's travel.
const FADER_HEIGHT: f32 = 150.0;

const BAND_FIELDS: [&str; NUM_BANDS] = [
    "/gains/0", "/gains/1", "/gains/2", "/gains/3",
    "/gains/4", "/gains/5", "/gains/6", "/gains/7",
    "/gains/8", "/gains/9", "/gains/10", "/gains/11",
    "/gains/12", "/gains/13", "/gains/14", "/gains/15",
];

/// One fader per band, in band order.
pub const SLIDERS: [SliderSpec; NUM_BANDS] = {
    let mut out = [SliderSpec::new("", MIN_GAIN_DB, MAX_GAIN_DB, 0.0, 0.1); NUM_BANDS];
    let mut band = 0;
    while band < NUM_BANDS {
        out[band] = SliderSpec::new(BAND_FIELDS[band], MIN_GAIN_DB, MAX_GAIN_DB, EqConfig::DEFAULT.gains[band], 0.1);
        band += 1;
    }
    out
};

/// Each fader's tooltip, on its band name: one sentence for every band.
pub const TIPS: [(&str, Tip); NUM_BANDS] = {
    let mut out: [(&str, Tip); NUM_BANDS] = [("", |t| t.tip_eq_band); NUM_BANDS];
    let mut band = 0;
    while band < NUM_BANDS {
        out[band].0 = BAND_FIELDS[band];
        band += 1;
    }
    out
};

// --- Message ---

#[derive(Debug, Clone, Copy)]
pub enum EqMessage {
    GainChanged(usize, f32),
}

// --- Apply ---

pub const fn apply(cfg: &mut EqConfig, msg: EqMessage) -> Option<ParamUpdate> {
    match msg {
        EqMessage::GainChanged(band, value) => {
            if band < NUM_BANDS {
                let clamped = if value < MIN_GAIN_DB {
                    MIN_GAIN_DB
                } else if value > MAX_GAIN_DB {
                    MAX_GAIN_DB
                } else {
                    value
                };
                cfg.gains[band] = clamped;
                Some(ParamUpdate::Changed(BAND_NAMES[band], clamped))
            } else {
                None
            }
        }
    }
}

// --- Helpers ---

fn format_freq(hz: f64) -> String {
    if hz >= 1000.0 {
        let k = hz / 1000.0;
        if (k - k.round()).abs() < 0.01 {
            format!("{}k", k as u32)
        } else {
            format!("{k:.1}k")
        }
    } else {
        format!("{}", hz as u32)
    }
}

// --- View ---

pub fn view(
    idx: usize,
    cfg: &EqConfig,
    state: StageViewState,
) -> Element<'_, Message> {
    stage_card(
        tr!(stage_eq),
        idx,
        state,
        || {
            fader_bank(BAND_FREQS.iter().zip(SLIDERS).enumerate().map(|(band, (&freq, spec))| {
                labeled_vertical_slider(
                    format_freq(freq),
                    tip_for(&TIPS, spec),
                    spec,
                    cfg.gains[band],
                    move |v| {
                        Message::Stage(idx, StageMessage::Eq(EqMessage::GainChanged(band, v)))
                    },
                    |v| format!("{v:+.1}"),
                    FADER_HEIGHT,
                )
            }))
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
