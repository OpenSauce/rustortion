pub use rustortion_core::preset::InputFilterConfig;

use iced::widget::text::Wrapping;
use iced::widget::{checkbox, column, row};
use iced::{Alignment, Element};

use crate::components::widgets::common::{
    SliderSpec, dimmed_if, slider_with_value, switchless_rail_unit,
};
use crate::messages::Message;
use crate::theme::{self, ColorTheme, FIELD_HEIGHT, LABEL_COLUMN, ROW_GAP};
use crate::tr;

/// One filter on one row (I-2): checkbox and name in the label column, then cutoff and value.
struct FilterRow {
    name: &'static str,
    enabled: bool,
    on_toggle: fn(bool) -> Message,
    /// Cutoff range and step; Ctrl/Cmd-click puts the cutoff at `spec.default`.
    spec: SliderSpec,
    cutoff: f32,
    on_cutoff: fn(f32) -> Message,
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
        let cutoff = slider_with_value(self.spec, self.cutoff, self.on_cutoff, shown);
        // Field height, as `input-800x600.png` draws it: the 24 px pitch of a pick-list row.
        row![toggle, dimmed_if(!self.enabled, theme, cutoff)]
            .height(FIELD_HEIGHT)
            .align_y(Alignment::Center)
            .into()
    }
}

const SHIPPED: InputFilterConfig = InputFilterConfig::DEFAULT;
const HP_CUTOFF: SliderSpec = SliderSpec::new("/hp_cutoff", 0.0, 1000.0, SHIPPED.hp_cutoff, 1.0);
const LP_CUTOFF: SliderSpec =
    SliderSpec::new("/lp_cutoff", 1000.0, 20000.0, SHIPPED.lp_cutoff, 1.0);

/// Highpass then Lowpass, each resetting to the shipped `InputFilterConfig` default.
fn filter_rows(config: &InputFilterConfig) -> [FilterRow; 2] {
    [
        FilterRow {
            name: tr!(highpass),
            enabled: config.hp_enabled,
            on_toggle: Message::InputFilterHighpassToggle,
            spec: HP_CUTOFF,
            cutoff: config.hp_cutoff,
            on_cutoff: Message::InputFilterHighpassCutoff,
        },
        FilterRow {
            name: tr!(lowpass),
            enabled: config.lp_enabled,
            on_toggle: Message::InputFilterLowpassToggle,
            spec: LP_CUTOFF,
            cutoff: config.lp_cutoff,
            on_cutoff: Message::InputFilterLowpassCutoff,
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

/// Both filters off: the unit is out of the signal path (IN-4).
pub const fn is_off(config: &InputFilterConfig) -> bool {
    !config.hp_enabled && !config.lp_enabled
}

/// The Input Filters rail unit: no power glyph, the two rows as built (IN-4).
pub fn unit<'a>(config: &InputFilterConfig, theme: ColorTheme) -> Element<'a, Message> {
    switchless_rail_unit(
        tr!(input_filters),
        is_off(config),
        theme,
        view(config, theme),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_is_off_only_while_both_filters_are() {
        // IN-4: accent while either filter is on, grey with a dim title when both are off.
        let with = |hp_enabled, lp_enabled| InputFilterConfig {
            hp_enabled,
            lp_enabled,
            ..InputFilterConfig::default()
        };
        assert!(is_off(&with(false, false)));
        assert!(!is_off(&with(true, false)));
        assert!(!is_off(&with(false, true)));
        assert!(!is_off(&with(true, true)));
    }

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
        assert_eq!(hp.spec.default, shipped.hp_cutoff);
        assert_eq!(lp.spec.default, shipped.lp_cutoff);
        assert!(hp.spec.range().contains(&hp.spec.default));
        assert!(lp.spec.range().contains(&lp.spec.default));
    }
}
