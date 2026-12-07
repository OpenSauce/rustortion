//! The noise gate's activity dot in its card header (NG-4, DESIGN §D).

use iced::widget::{Space, container};
use iced::{Alignment, Border, Color, Element, Theme};
use rustortion_core::amp::stages::StageMeter;

use crate::components::status_slot::HintKey;
use crate::components::widgets::common::hint;
use crate::messages::Message;
use crate::theme::{Palette, TARGET_CELL};
use crate::tr;

/// The dot's side (Q3: 8 px).
pub const DOT: f32 = 8.0;
const RING: f32 = 1.5;

/// What the dot shows (D-3); shape carries the state, colour confirms it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DotState {
    /// Filled disc, `success`.
    Open,
    /// Ring, `success`: not open, the Release ramp still above the floor.
    Closing,
    /// Ring, `meta`: not open, gain within 1 dB of the floor.
    Closed,
    /// Dash, `meta`: no reading (R-5).
    NoData,
}

/// D-3 from the last reading (`None` = no data) and the gate's own `range_db` (−90 = mute).
pub fn dot_state(reading: Option<StageMeter>, range_db: f32) -> DotState {
    match reading {
        None => DotState::NoData,
        Some(m) if m.open => DotState::Open,
        // A gain of 0 (mute) is −∞ dB: closed.
        Some(m) if 20.0 * m.gain.log10() > range_db + 1.0 => DotState::Closing,
        Some(_) => DotState::Closed,
    }
}

/// The status-slot sentence for `state` (L-1…L-4).
pub fn hint_text(state: DotState) -> &'static str {
    match state {
        DotState::Open => tr!(hint_gate_open),
        DotState::Closing => tr!(hint_gate_closing),
        DotState::Closed => tr!(hint_gate_closed),
        DotState::NoData => tr!(hint_gate_no_data),
    }
}

fn mark(state: DotState) -> Element<'static, Message> {
    let colour = move |t: &Theme| {
        let p = Palette::of(t);
        match state {
            DotState::Open | DotState::Closing => p.success,
            DotState::Closed | DotState::NoData => p.meta,
        }
    };
    let (height, filled, ring, radius) = match state {
        DotState::Open => (DOT, true, 0.0, DOT / 2.0),
        DotState::Closing | DotState::Closed => (DOT, false, RING, DOT / 2.0),
        DotState::NoData => (RING, true, 0.0, 0.0),
    };
    container(Space::new())
        .width(DOT)
        .height(height)
        .style(move |t: &Theme| {
            let c = colour(t);
            container::Style {
                background: filled.then(|| c.into()),
                border: Border {
                    color: if ring > 0.0 { c } else { Color::TRANSPARENT },
                    width: ring,
                    radius: radius.into(),
                },
                ..container::Style::default()
            }
        })
        .into()
}

/// The dot centred in an 8 × 24 cell (the band's height), which puts its sentence in the status
/// slot while the pointer is on it (D-7). Not a control: no press, no tooltip.
pub fn view(stage: usize, state: DotState) -> Element<'static, Message> {
    let cell = container(mark(state))
        .width(DOT)
        .height(TARGET_CELL)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);
    hint(cell, HintKey::GateDot { stage }, hint_text(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn reading(gain: f32, open: bool) -> Option<StageMeter> {
        Some(StageMeter {
            gain,
            level: 0.01,
            open,
        })
    }

    /// The D-3 table: open wins; else closing while 20·log10(gain) > range + 1, else closed.
    #[test]
    fn each_dot_state_comes_from_the_reading_and_the_range() {
        // −20 dB floor: closing above −19 dB.
        assert_eq!(dot_state(reading(1.0, true), -20.0), DotState::Open);
        // Open wins even with the gain at the floor (the attack has not lifted it yet).
        assert_eq!(dot_state(reading(0.1, true), -20.0), DotState::Open);
        assert_eq!(dot_state(reading(0.5, false), -20.0), DotState::Closing); // −6.02 dB
        assert_eq!(dot_state(reading(0.115, false), -20.0), DotState::Closing); // −18.79 dB
        assert_eq!(dot_state(reading(0.11, false), -20.0), DotState::Closed); // −19.17 dB
        assert_eq!(dot_state(reading(0.1, false), -20.0), DotState::Closed); // −20 dB
        // Mute (−90): the floor is gain 0; −85 dB is still ramping, 0 is closed.
        assert_eq!(dot_state(reading(5.6e-5, false), -90.0), DotState::Closing); // −85 dB
        assert_eq!(dot_state(reading(0.0, false), -90.0), DotState::Closed);
        // Range above −1 dB: Closing never shows.
        assert_eq!(dot_state(reading(0.97, false), -0.5), DotState::Closed); // −0.26 dB
        assert_eq!(dot_state(None, -20.0), DotState::NoData);
    }

    #[test]
    fn dot_hints_are_translated() {
        use crate::i18n::{EN, ZH_CN};
        assert_eq!(
            EN.hint_gate_open,
            "Gate open: the signal is above the threshold."
        );
        assert_eq!(
            EN.hint_gate_closing,
            "Gate closing: fading out over the Release time."
        );
        assert_eq!(
            EN.hint_gate_closed,
            "Gate closed: below the threshold, so turned down."
        );
        assert_eq!(EN.hint_gate_no_data, "No audio is reaching the gate.");
        assert_eq!(ZH_CN.hint_gate_open, "门已打开：信号高于阈值。");
        assert_eq!(ZH_CN.hint_gate_closing, "门正在关闭：在释放时间内淡出。");
        assert_eq!(ZH_CN.hint_gate_closed, "门已关闭：低于阈值，已被压低。");
        assert_eq!(ZH_CN.hint_gate_no_data, "没有音频到达噪声门。");
    }
}
