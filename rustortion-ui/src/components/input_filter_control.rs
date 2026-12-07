pub use rustortion_core::preset::InputFilterConfig;

use iced::widget::text::Wrapping;
use iced::widget::{checkbox, column, row};
use iced::{Alignment, Element};

use crate::components::widgets::common::{dimmed_if, slider_with_value};
use crate::messages::Message;
use crate::theme::{self, ColorTheme, FIELD_HEIGHT, LABEL_COLUMN, ROW_GAP};
use crate::tr;

/// One filter on one row (I-2): checkbox and name in the label column, then cutoff and value.
struct FilterRow {
    name: &'static str,
    enabled: bool,
    on_toggle: fn(bool) -> Message,
    range: std::ops::RangeInclusive<f32>,
    cutoff: f32,
    on_cutoff: fn(f32) -> Message,
    /// Where Ctrl/Cmd-click puts the cutoff.
    default: f32,
}

impl FilterRow {
    /// A filter that is off dims its slider and value, which stay draggable; the checkbox and
    /// name keep full contrast (I-3).
    fn view<'a>(self, theme: ColorTheme) -> Element<'a, Message> {
        let toggle = checkbox(self.enabled)
            .label(self.name)
            .on_toggle(self.on_toggle)
            .width(LABEL_COLUMN)
            .text_wrapping(Wrapping::None)
            .style(theme::checkbox);
        let shown = format!("{:.0} {}", self.cutoff, tr!(hz));
        let cutoff = slider_with_value(
            self.range,
            self.cutoff,
            self.on_cutoff,
            shown,
            1.0,
            self.default,
        );
        // Field height, as `input-800x600.png` draws it: the 24 px pitch of a pick-list row.
        row![toggle, dimmed_if(!self.enabled, theme, cutoff)]
            .height(FIELD_HEIGHT)
            .align_y(Alignment::Center)
            .into()
    }
}

/// Highpass then Lowpass, each resetting to the shipped `InputFilterConfig` default.
fn filter_rows(config: &InputFilterConfig) -> [FilterRow; 2] {
    let shipped = InputFilterConfig::DEFAULT;
    [
        FilterRow {
            name: tr!(highpass),
            enabled: config.hp_enabled,
            on_toggle: Message::InputFilterHighpassToggle,
            range: 0.0..=1000.0,
            cutoff: config.hp_cutoff,
            on_cutoff: Message::InputFilterHighpassCutoff,
            default: shipped.hp_cutoff,
        },
        FilterRow {
            name: tr!(lowpass),
            enabled: config.lp_enabled,
            on_toggle: Message::InputFilterLowpassToggle,
            range: 1000.0..=20000.0,
            cutoff: config.lp_cutoff,
            on_cutoff: Message::InputFilterLowpassCutoff,
            default: shipped.lp_cutoff,
        },
    ]
}

/// The "Input Filters" body: Highpass then Lowpass, one 22 px row each, 24 px apart.
pub fn view<'a>(config: &InputFilterConfig, theme: ColorTheme) -> Element<'a, Message> {
    let [highpass, lowpass] = filter_rows(config);
    column![highpass.view(theme), lowpass.view(theme)]
        .spacing(ROW_GAP)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutoffs_reset_to_the_shipped_defaults_whatever_the_current_config() {
        // A config far from the defaults: the reset target must not follow it.
        let edited = InputFilterConfig {
            hp_cutoff: 900.0,
            lp_cutoff: 1500.0,
            ..InputFilterConfig::default()
        };
        let [hp, lp] = filter_rows(&edited);
        let shipped = InputFilterConfig::default();
        assert_eq!(hp.default, shipped.hp_cutoff);
        assert_eq!(lp.default, shipped.lp_cutoff);
        assert!(hp.range.contains(&hp.default) && lp.range.contains(&lp.default));
    }
}
