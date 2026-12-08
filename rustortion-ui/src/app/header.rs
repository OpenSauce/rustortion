use iced::widget::{row, space, text};
use iced::{Alignment, Element};

use super::SharedApp;
use crate::backend::ParamBackend;
use crate::components::preset_bar;
use crate::components::settings_sheet;
use crate::components::widgets::common::{SPACING_NORMAL, text_button};
use crate::messages::{Message, SettingsMessage, TunerMessage};
use crate::theme::{self, SPACE_XS, TOP_ROW_HEIGHT, TYPE_TITLE};
use crate::tr;

impl<B: ParamBackend> SharedApp<B> {
    /// The ⚙ at the end of the bar: Settings in the standalone, the sheet in the plugin (TB-6).
    pub(super) fn settings_glyph(&self) -> Element<'static, Message> {
        let message = if self.backend.capabilities().has_settings_dialog {
            Message::Settings(SettingsMessage::Open)
        } else {
            Message::OpenSettingsSheet
        };
        settings_sheet::glyph(message)
    }

    /// Row 1, the preset bar: the bar's left group, the row's one Fill, then the tail:
    /// `Tuner` · Record · ⚙ in the standalone, `Tuner` · ⚙ in the plugin (TB-2, TB-6).
    pub(super) fn view_header(&self) -> Element<'_, Message> {
        let caps = self.backend.capabilities();

        let mut tail = row![].spacing(SPACE_XS).align_y(Alignment::Center);
        if caps.has_tuner {
            tail = tail.push(text_button(
                text(tr!(tuner)),
                Some(Message::Tuner(TunerMessage::Toggle)),
            ));
        }
        if caps.has_recorder {
            tail = tail.push(preset_bar::record_button(self.recording));
        }
        tail = tail.push(self.settings_glyph());

        row![
            self.preset_handler
                .view(caps.has_preset_management, self.history.names()),
            space::horizontal(),
            tail,
        ]
        .height(TOP_ROW_HEIGHT)
        .align_y(Alignment::Center)
        .into()
    }

    /// Row 2, the levels row (layout C, user 2026-12-08): a left end and a right end, each
    /// level's word → bar → value.
    pub(super) fn view_meter_row(&self) -> Option<Element<'_, Message>> {
        self.backend.capabilities().has_peak_meter.then(|| {
            row![
                levels_left_end(),
                space::horizontal(),
                self.levels_right_end()
            ]
            .height(TOP_ROW_HEIGHT)
            .align_y(Alignment::Center)
            .into()
        })
    }

    /// `OUT`, the built bar and its value, the value's last ink on the column's right edge.
    /// RL-3i replaces it with the OUT level block.
    fn levels_right_end(&self) -> Element<'_, Message> {
        row![
            text(tr!(meter_out))
                .size(TYPE_TITLE)
                .style(theme::text_meta),
            self.peak_meter_display.view()
        ]
        .spacing(SPACING_NORMAL)
        .align_y(Alignment::Center)
        .into()
    }
}

/// Empty today, so nothing is drawn. RL-3i replaces it with the IN level block.
fn levels_left_end() -> Element<'static, Message> {
    space().into()
}
