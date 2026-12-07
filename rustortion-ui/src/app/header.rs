use iced::widget::{container, row, space, text};
use iced::{Alignment, Element, Padding};

use super::SharedApp;
use crate::backend::ParamBackend;
use crate::components::settings_sheet;
use crate::components::widgets::common::{TEXT_BUTTON_PADDING, text_button};
use crate::messages::{HotkeyMessage, Message};
use crate::theme::{self, SPACE_S, SPACE_XS, TOP_ROW_HEIGHT};
use crate::tr;

impl<B: ParamBackend> SharedApp<B> {
    /// The ⚙ at the end of the preset row, for a shell with no Settings button (P-3).
    pub(super) fn settings_glyph(&self) -> Option<Element<'static, Message>> {
        (!self.backend.capabilities().has_settings_dialog).then(settings_sheet::glyph)
    }

    pub(super) fn view_header(&self) -> Element<'_, Message> {
        let caps = self.backend.capabilities();

        let mut header_row = row![]
            .spacing(SPACE_XS)
            .height(TOP_ROW_HEIGHT)
            .align_y(Alignment::Center);

        if caps.has_peak_meter {
            header_row = header_row.push(self.peak_meter_display.view());
        }
        header_row = header_row.push(space::horizontal());

        // Standalone-only buttons are guarded by capabilities
        if caps.has_midi_config {
            header_row = header_row
                .push(text_button(
                    text(tr!(hotkeys)),
                    Some(Message::Hotkey(HotkeyMessage::Open)),
                ))
                .push(text_button(
                    text(tr!(midi)),
                    Some(Message::Midi(crate::messages::MidiMessage::Open)),
                ));
        }
        if caps.has_tuner {
            header_row = header_row.push(text_button(
                text(tr!(tuner)),
                Some(Message::Tuner(crate::messages::TunerMessage::Toggle)),
            ));
        }
        if caps.has_settings_dialog {
            header_row = header_row.push(text_button(
                text(tr!(settings)),
                Some(Message::Settings(crate::messages::SettingsMessage::Open)),
            ));
        }

        if caps.has_recorder {
            // A red dot to start; a red square and red words while recording.
            let (mark, label, message) = if self.is_recording {
                ("\u{25a0}", tr!(stop_recording), Message::StopRecording)
            } else {
                ("\u{25cf}", tr!(start_recording), Message::StartRecording)
            };
            let mut label = text(label).wrapping(text::Wrapping::None);
            if self.is_recording {
                label = label.style(theme::text_danger);
            }
            let content = row![text(mark).style(theme::text_danger), label]
                .spacing(SPACE_S)
                .align_y(Alignment::Center);
            header_row = header_row.push(text_button(content, Some(message)));
            if self.is_recording {
                // Plain words, so pad back the overhang a last word button would carry.
                header_row = header_row.push(
                    container(text(tr!(recording)).style(theme::text_danger)).padding(Padding {
                        right: TEXT_BUTTON_PADDING[1],
                        ..Padding::ZERO
                    }),
                );
            }
        }

        header_row.into()
    }
}
