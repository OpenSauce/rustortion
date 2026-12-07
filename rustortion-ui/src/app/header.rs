use iced::widget::{row, space, text};
use iced::{Alignment, Element};

use super::SharedApp;
use crate::backend::ParamBackend;
use crate::components::preset_bar;
use crate::components::settings_sheet;
use crate::components::widgets::common::text_button;
use crate::messages::{Message, SettingsMessage, TunerMessage};
use crate::theme::{SPACE_XS, TOP_ROW_HEIGHT};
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
    /// `Tuner` · Record · ⚙ in the standalone, ⚙ in the plugin (TB-2, TB-6).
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

    /// Row 2 until the chain moves there (RL-3g): the built OUT meter, right-aligned.
    pub(super) fn view_meter_row(&self) -> Option<Element<'_, Message>> {
        self.backend.capabilities().has_peak_meter.then(|| {
            row![space::horizontal(), self.peak_meter_display.view()]
                .height(TOP_ROW_HEIGHT)
                .align_y(Alignment::Center)
                .into()
        })
    }
}
