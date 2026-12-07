//! The standalone's Settings sheet (RL-2 §D-5, §D-11). The standalone owns the state and
//! hands it over as a [`SettingsView`] each frame.

use iced::widget::{container, row, space, text, text_input};
use iced::{Alignment, Element, Length};

use super::common::{FIELD_PAD_Y, ROW_INSET, SECTION_GAP, Sheet, field_pick_list, word};
use crate::i18n::{self, LANGUAGES};
use crate::messages::{Message, SettingsMessage};
use crate::theme::{
    self, ColorTheme, DIALOG_LABEL_COLUMN, FIELD_HEIGHT, ROW_GAP, SHEET_WIDTH, SPACE_M, SPACE_XS,
    TYPE_META,
};
use crate::tr;

const BUFFER_SIZES: [u32; 7] = [64, 128, 256, 512, 1024, 2048, 4096];
const SAMPLE_RATES: [u32; 6] = [44100, 48000, 88200, 96000, 176_400, 192_000];
/// The JACK warning: 11 px lines, 4 px under the status rows (D-11).
const WARNING_LINE: f32 = 15.0;

/// What the Settings sheet shows: JACK's actual values beside the requested ones.
#[derive(Debug, Clone)]
pub struct SettingsView {
    pub jack_sample_rate: usize,
    pub jack_buffer_size: usize,
    pub sample_rate: u32,
    pub buffer_size: u32,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub input_port: String,
    pub output_left_port: String,
    pub output_right_port: String,
    pub nam_dir: String,
    pub theme: ColorTheme,
}

fn settings<'a>(part: impl Into<Element<'a, SettingsMessage>>) -> Element<'a, Message> {
    part.into().map(Message::Settings)
}

/// One JACK status value: green when it matches the request, else warning + "(requested: N)".
fn status(actual: usize, requested: u32, unit: &str) -> (String, bool) {
    if actual == requested as usize {
        (format!("{actual} {unit}"), true)
    } else {
        (
            format!("{actual} {unit} ({} {requested})", tr!(requested)),
            false,
        )
    }
}

fn status_text(value: (String, bool)) -> Element<'static, Message> {
    let style = if value.1 {
        theme::text_success
    } else {
        theme::text_warning
    };
    text(value.0).style(style).into()
}

impl SettingsView {
    /// The sheet; the Theme row sends the shared `ThemeChanged`, so it applies at once (P-2).
    pub fn view(self) -> Element<'static, Message> {
        let rate = status(self.jack_sample_rate, self.sample_rate, tr!(hz));
        let buffer = status(self.jack_buffer_size, self.buffer_size, tr!(samples));
        let mismatch = !(rate.1 && buffer.1);

        let mut sheet = Sheet::new(
            SHEET_WIDTH,
            tr!(settings),
            Message::Settings(SettingsMessage::Close),
        )
        .band(tr!(jack_server_status), None)
        .row(tr!(sample_rate), status_text(rate))
        .row(tr!(buffer_size), status_text(buffer));
        if mismatch {
            // Two lines in EN, one in ZH_CN (D-11).
            let warning = text(tr!(jack_different_settings))
                .size(TYPE_META)
                .line_height(text::LineHeight::Absolute(WARNING_LINE.into()))
                .style(theme::text_warning);
            sheet = sheet
                .gap(SPACE_XS)
                .flowing(container(warning).padding([0.0, ROW_INSET]));
        }

        let pick = |options: &[String], selected: &str, on: fn(String) -> SettingsMessage| {
            settings(field_pick_list(
                options.to_vec(),
                Some(selected.to_owned()),
                on,
            ))
        };
        // Actual latency from JACK's values; the restart note on the same line (D-5).
        let latency = self.jack_buffer_size as f32 / self.jack_sample_rate as f32 * 1000.0;
        let latency_row = row![
            space::horizontal().width(DIALOG_LABEL_COLUMN),
            text(format!("{} {latency:.2} {}", tr!(actual_latency), tr!(ms)))
                .style(theme::text_meta),
            space::horizontal(),
            text(tr!(changes_require_restart))
                .size(TYPE_META)
                .style(theme::text_warning),
        ]
        .align_y(Alignment::Center)
        .height(Length::Fill)
        .padding([0.0, ROW_INSET]);

        let nam_dir = text_input(tr!(nam_models_dir), &self.nam_dir)
            .on_input(SettingsMessage::NamDirChanged)
            .padding([FIELD_PAD_Y, SPACE_M])
            .style(theme::text_input);

        sheet
            .gap(SECTION_GAP)
            .band(tr!(audio_settings), None)
            .row(
                tr!(input_port),
                pick(
                    &self.inputs,
                    &self.input_port,
                    SettingsMessage::InputPortChanged,
                ),
            )
            .gap(ROW_GAP)
            .row(
                tr!(output_left_port),
                pick(
                    &self.outputs,
                    &self.output_left_port,
                    SettingsMessage::OutputLeftPortChanged,
                ),
            )
            .gap(ROW_GAP)
            .row(
                tr!(output_right_port),
                pick(
                    &self.outputs,
                    &self.output_right_port,
                    SettingsMessage::OutputRightPortChanged,
                ),
            )
            .gap(ROW_GAP)
            .row(
                tr!(buffer_size_requested),
                settings(field_pick_list(
                    BUFFER_SIZES.to_vec(),
                    Some(self.buffer_size),
                    SettingsMessage::BufferSizeChanged,
                )),
            )
            .gap(ROW_GAP)
            .row(
                tr!(sample_rate_requested),
                settings(field_pick_list(
                    SAMPLE_RATES.to_vec(),
                    Some(self.sample_rate),
                    SettingsMessage::SampleRateChanged,
                )),
            )
            .gap(ROW_GAP)
            .part(latency_row, FIELD_HEIGHT)
            .gap(SECTION_GAP)
            .band(tr!(general_section), None)
            .row(
                tr!(language),
                settings(field_pick_list(
                    LANGUAGES.to_vec(),
                    Some(i18n::get_language()),
                    SettingsMessage::LanguageChanged,
                )),
            )
            .gap(ROW_GAP)
            .row(
                tr!(theme),
                field_pick_list(
                    ColorTheme::ALL.to_vec(),
                    Some(self.theme),
                    Message::ThemeChanged,
                ),
            )
            .gap(ROW_GAP)
            .row_with_action(
                tr!(nam_models_dir),
                settings(nam_dir),
                settings(word(
                    tr!(nam_rescan_models),
                    Some(SettingsMessage::RescanNamModels),
                    theme::text_button,
                )),
            )
            .gap(SECTION_GAP)
            .words(settings(row![
                word(
                    tr!(refresh_ports),
                    Some(SettingsMessage::RefreshPorts),
                    theme::text_button
                ),
                space::horizontal(),
                word(
                    tr!(apply),
                    Some(SettingsMessage::Apply),
                    theme::confirm_button
                ),
            ]))
            .into_element()
    }
}
