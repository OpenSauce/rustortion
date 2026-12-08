use iced::widget::{responsive, row, space, text};
use iced::{Alignment, Element};

use super::SharedApp;
use crate::backend::{ParamBackend, Trim};
use crate::components::level_block;
use crate::components::preset_bar;
use crate::components::settings_sheet;
use crate::components::widgets::common::text_button;
use crate::messages::{Message, SettingsMessage, TunerMessage};
use crate::theme::{COLUMN_MAX, SPACE_XS, TOP_ROW_HEIGHT};
use crate::tr;

impl<B: ParamBackend> SharedApp<B> {
    /// The ⚙ at the end of the bar: Settings in the standalone, the sheet in the plugin (TB-6).
    pub(super) fn settings_glyph(&self) -> Element<'static, Message> {
        settings_sheet::glyph(self.open_settings_message())
    }

    /// What opens this host's settings: the standalone's dialog or the plugin's sheet.
    pub(super) fn open_settings_message(&self) -> Message {
        if self.backend.capabilities().has_settings_dialog {
            Message::Settings(SettingsMessage::Open)
        } else {
            Message::OpenSettingsSheet
        }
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

    /// Row 2, the levels row (layout C, user 2026-12-08): the IN block from the column's left
    /// edge, the OUT block ending on its right edge; the wide form once the column is 1040.
    pub(super) fn view_meter_row(&self) -> Option<Element<'_, Message>> {
        self.backend.capabilities().has_peak_meter.then(|| {
            responsive(move |size| {
                let wide = size.width >= COLUMN_MAX;
                row![
                    self.level_block(Trim::Input, wide),
                    space::horizontal(),
                    self.level_block(Trim::Output, wide),
                ]
                .height(TOP_ROW_HEIGHT)
                .align_y(Alignment::Center)
                .into()
            })
            .height(TOP_ROW_HEIGHT)
            .into()
        })
    }

    /// One level block; the trim is read from the backend on every view, so host automation
    /// moves the slider (SG-7).
    fn level_block(&self, trim: Trim, wide: bool) -> Element<'static, Message> {
        let trim_db = match trim {
            Trim::Input => self.backend.input_trim_db(),
            Trim::Output => self.backend.output_trim_db(),
        };
        level_block::view(trim, &self.peak_meter_display, trim_db, wide, tr!())
    }
}
