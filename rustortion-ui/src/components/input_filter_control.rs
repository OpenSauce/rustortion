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
        let cutoff = slider_with_value(self.range, self.cutoff, self.on_cutoff, shown, 1.0);
        // Field height, as `input-800x600.png` draws it: the 24 px pitch of a pick-list row.
        row![toggle, dimmed_if(!self.enabled, theme, cutoff)]
            .height(FIELD_HEIGHT)
            .align_y(Alignment::Center)
            .into()
    }
}

/// The "Input Filters" body: Highpass then Lowpass, one 22 px row each, 24 px apart.
pub fn view<'a>(config: &InputFilterConfig, theme: ColorTheme) -> Element<'a, Message> {
    let highpass = FilterRow {
        name: tr!(highpass),
        enabled: config.hp_enabled,
        on_toggle: Message::InputFilterHighpassToggle,
        range: 0.0..=1000.0,
        cutoff: config.hp_cutoff,
        on_cutoff: Message::InputFilterHighpassCutoff,
    };
    let lowpass = FilterRow {
        name: tr!(lowpass),
        enabled: config.lp_enabled,
        on_toggle: Message::InputFilterLowpassToggle,
        range: 1000.0..=20000.0,
        cutoff: config.lp_cutoff,
        on_cutoff: Message::InputFilterLowpassCutoff,
    };
    column![highpass.view(theme), lowpass.view(theme)]
        .spacing(ROW_GAP)
        .into()
}
