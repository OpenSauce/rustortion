//! The standalone's Settings sheet (RL-2 §D-5, §D-11; RL-3 §SE). The standalone owns the
//! state and hands it over as a [`SettingsView`] each frame.

use iced::widget::{Space, container, row, space, text, text_input};
use iced::{Alignment, Element, Length, Padding};

use super::common::{FIELD_PAD_Y, ROW_INSET, SECTION_GAP, Sheet, field_pick_list, word};
use crate::components::nam_browser::status::{NamStatus, model_status};
use crate::i18n::{self, LANGUAGES};
use crate::messages::{HotkeyMessage, Message, MidiMessage, SettingsMessage};
use crate::stages::StageConfig;
use crate::theme::{
    self, ColorTheme, DIALOG_LABEL_COLUMN, FIELD_HEIGHT, ROW_GAP, SHEET_WIDTH, SPACE_M, SPACE_XS,
    TYPE_META,
};
use crate::tr;
use crate::zoom::{UiZoom, ZoomState};

const BUFFER_SIZES: [u32; 7] = [64, 128, 256, 512, 1024, 2048, 4096];
const SAMPLE_RATES: [u32; 6] = [44100, 48000, 88200, 96000, 176_400, 192_000];
pub const OVERSAMPLING_FACTORS: [u32; 5] = [1, 2, 4, 8, 16];
/// The JACK warning: two 11 px lines on a 15 px pitch, cut after the second (SE-3).
const WARNING_LINE: f32 = 15.0;
const WARNING_HEIGHT: f32 = 2.0 * WARNING_LINE;
/// The NAM note under the oversampling row (SE-6).
pub const NOTE_HEIGHT: f32 = 15.0;
pub const FACTOR_PICK_WIDTH: f32 = 96.0;

/// The scrolling body's id, for putting the scroll position back (SE-8).
pub const BODY_ID: &str = "settings-body";

/// The note under the oversampling row while the chain holds a NAM stage (SE-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamNote {
    /// "NAM models run only at their own rate."
    Info,
    /// A NAM stage's model runs at another rate than the engine.
    Bypassed,
}

/// `None` without a NAM stage; `Bypassed` when a loaded model's rate is not `engine_rate`
/// (device rate × factor) by the NAM tab's rule, so an unknown rate (0) never warns.
pub fn nam_note(
    stages: &[StageConfig],
    engine_rate: u32,
    model_rate: &dyn Fn(&str) -> Option<u32>,
) -> Option<NamNote> {
    let mut models = stages
        .iter()
        .filter_map(|stage| match stage {
            StageConfig::Nam(cfg) => Some(cfg.model_name.as_deref()),
            _ => None,
        })
        .peekable();
    models.peek()?;
    let bypassed = models.flatten().any(|key| {
        matches!(
            model_status(model_rate(key), engine_rate),
            NamStatus::RateMismatch { .. }
        )
    });
    Some(if bypassed {
        NamNote::Bypassed
    } else {
        NamNote::Info
    })
}

/// "48", "88.2": kHz without a trailing ".0".
fn khz(hz: u32) -> String {
    if hz.is_multiple_of(1000) {
        (hz / 1000).to_string()
    } else {
        format!("{:.1}", f64::from(hz) / 1000.0)
    }
}

/// `(2x · 96 kHz)` beside the factor pick; `(2x)` alone while the device rate is 0 (unknown).
pub fn rate_meta(factor: u32, device_rate: u32) -> String {
    if device_rate == 0 {
        format!("({factor}x)")
    } else {
        let engine = device_rate.saturating_mul(factor);
        format!("({factor}x \u{b7} {} kHz)", khz(engine))
    }
}

/// The NAM note under the oversampling row, from the field's left edge (SE-6, PL-3).
pub fn nam_note_row<'a, M: 'a>(note: NamNote, label_column: f32) -> Element<'a, M> {
    let note = match note {
        NamNote::Info => meta(tr!(nam_rate_note)),
        NamNote::Bypassed => text(format!("\u{26a0} {}", tr!(nam_rate_bypassed)))
            .size(TYPE_META)
            .wrapping(text::Wrapping::None)
            .style(theme::text_warning),
    };
    container(note)
        .padding(Padding {
            left: ROW_INSET + label_column,
            ..Padding::ZERO
        })
        .height(Length::Fill)
        .align_y(Alignment::Center)
        .into()
}

/// What the Settings sheet shows: JACK's actual values beside the requested ones.
#[derive(Debug, Clone)]
pub struct SettingsView {
    pub jack_sample_rate: usize,
    pub jack_buffer_size: usize,
    /// The applied request, which JACK's values are compared with.
    pub requested_sample_rate: u32,
    pub requested_buffer_size: u32,
    /// The Audio rows as edited, applied or not.
    pub sample_rate: u32,
    pub buffer_size: u32,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub input_port: String,
    pub output_left_port: String,
    pub output_right_port: String,
    /// An Audio row differs from what is applied (SE-4).
    pub audio_dirty: bool,
    pub oversampling_factor: u32,
    pub nam_note: Option<NamNote>,
    pub nam_dir: String,
    /// The typed models path differs from the saved one (SE-10).
    pub nam_dir_dirty: bool,
    pub recording_dir: String,
    pub theme: ColorTheme,
    /// The Zoom row's pick and the step drawn; the note shows while they differ (ZM-4).
    pub zoom: ZoomState,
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

/// A path shown in the field colour that cannot be edited.
fn path_box(path: String) -> Element<'static, Message> {
    container(
        text(path)
            .wrapping(text::Wrapping::None)
            .style(theme::text_title),
    )
    .padding([FIELD_PAD_Y, SPACE_M])
    .width(Length::Fill)
    .height(FIELD_HEIGHT)
    .align_y(Alignment::Center)
    .clip(true)
    .style(theme::track)
    .into()
}

/// 11 px text in the meta colour.
fn meta(label: &str) -> text::Text<'_> {
    text(label)
        .size(TYPE_META)
        .wrapping(text::Wrapping::None)
        .style(theme::text_meta)
}

impl SettingsView {
    /// The sheet: a pinned title over five sections that scroll (SE-1, SE-2).
    pub fn view(self) -> Element<'static, Message> {
        let sheet = Sheet::new(
            SHEET_WIDTH,
            tr!(settings),
            Message::Settings(SettingsMessage::Close),
        )
        .scroll_body(BODY_ID, |viewport| {
            Message::Settings(SettingsMessage::Scrolled(viewport.absolute_offset()))
        });
        let sheet = self.jack_section(sheet).gap(SECTION_GAP);
        let sheet = self.audio_section(sheet).gap(SECTION_GAP);
        let sheet = self.engine_section(sheet).gap(SECTION_GAP);
        let sheet = Self::controls_section(sheet).gap(SECTION_GAP);
        self.general_section(sheet).gap(SPACE_M).into_element()
    }

    /// SE-3: the two status rows, and on a mismatch the warning in a fixed 34 px box.
    fn jack_section<'a>(&self, sheet: Sheet<'a, Message>) -> Sheet<'a, Message> {
        let rate = status(self.jack_sample_rate, self.requested_sample_rate, tr!(hz));
        let buffer = status(
            self.jack_buffer_size,
            self.requested_buffer_size,
            tr!(samples),
        );
        let mismatch = !(rate.1 && buffer.1);
        let sheet = sheet
            .band(tr!(jack_server_status), None)
            .text_row(tr!(sample_rate), status_text(rate))
            .gap(ROW_GAP)
            .text_row(tr!(buffer_size), status_text(buffer));
        if !mismatch {
            return sheet;
        }
        let warning = text(tr!(jack_different_settings))
            .size(TYPE_META)
            .line_height(text::LineHeight::Absolute(WARNING_LINE.into()))
            .style(theme::text_warning);
        let warning = container(warning)
            .padding([0.0, ROW_INSET])
            .height(Length::Fill)
            .clip(true);
        sheet.gap(SPACE_XS).part(warning, WARNING_HEIGHT)
    }

    /// SE-4: the five rows, the latency line and the action row.
    fn audio_section<'a>(&self, sheet: Sheet<'a, Message>) -> Sheet<'a, Message> {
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

        let mut actions = row![space::horizontal().width(DIALOG_LABEL_COLUMN)];
        if self.audio_dirty {
            actions = actions.push(
                text(tr!(settings_unapplied))
                    .size(TYPE_META)
                    .wrapping(text::Wrapping::None)
                    .style(theme::text_warning),
            );
        }
        let apply = self.audio_dirty.then_some(SettingsMessage::Apply);
        let actions = actions
            .push(space::horizontal())
            .push(settings(word(
                tr!(refresh_ports),
                Some(SettingsMessage::RefreshPorts),
                theme::text_button,
            )))
            .push(Space::new().width(SPACE_XS))
            .push(settings(word(tr!(apply), apply, theme::confirm_button)))
            .align_y(Alignment::Center)
            .height(Length::Fill)
            .padding(Padding {
                left: ROW_INSET,
                right: ROW_INSET - super::common::WORD_PAD,
                ..Padding::ZERO
            });

        sheet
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
            .gap(ROW_GAP)
            .part(actions, FIELD_HEIGHT)
    }

    /// SE-6: the live oversampling row, and the NAM note while the chain holds a NAM stage.
    fn engine_section<'a>(&self, sheet: Sheet<'a, Message>) -> Sheet<'a, Message> {
        let factor = self.oversampling_factor;
        let field = row![
            field_pick_list(
                OVERSAMPLING_FACTORS.to_vec(),
                Some(factor),
                Message::OversamplingChanged,
            )
            .width(FACTOR_PICK_WIDTH),
            Space::new().width(SPACE_M),
            text(rate_meta(factor, self.jack_sample_rate as u32)).style(theme::text_meta),
            space::horizontal(),
            meta(tr!(applies_immediately)),
        ]
        .align_y(Alignment::Center);
        let sheet = sheet
            .band(tr!(engine_section), None)
            .row(tr!(oversampling_factor), field);
        let Some(note) = self.nam_note else {
            return sheet;
        };
        sheet
            .gap(ROW_GAP)
            .part(nam_note_row(note, DIALOG_LABEL_COLUMN), NOTE_HEIGHT)
    }

    /// SE-7: Hotkeys... and MIDI... from the row inset, the hint at the right inset.
    fn controls_section(sheet: Sheet<'_, Message>) -> Sheet<'_, Message> {
        let words = row![
            word(
                tr!(open_hotkeys),
                Some(Message::Hotkey(HotkeyMessage::Open)),
                theme::text_button,
            ),
            Space::new().width(SPACE_XS),
            word(
                tr!(open_midi),
                Some(Message::Midi(MidiMessage::Open)),
                theme::text_button,
            ),
            space::horizontal(),
            meta(tr!(controls_hint)),
        ]
        .align_y(Alignment::Center)
        .height(Length::Fill)
        .padding(Padding {
            left: ROW_INSET - super::common::WORD_PAD,
            right: ROW_INSET,
            ..Padding::ZERO
        });
        sheet
            .band(tr!(controls_section), None)
            .part(words, FIELD_HEIGHT)
    }
}

/// The 96 px Zoom pick, and at its right the note while the window cannot hold it (ZM-1, ZM-4).
pub fn zoom_field<'a>(zoom: ZoomState) -> Element<'a, Message> {
    let pick = field_pick_list(
        UiZoom::ALL.to_vec(),
        Some(zoom.chosen),
        Message::ZoomChanged,
    )
    .width(FACTOR_PICK_WIDTH);
    let mut field = row![pick].align_y(Alignment::Center);
    if let Some(note) = zoom.note(tr!(zoom_too_small)) {
        let note = text(note)
            .wrapping(text::Wrapping::None)
            .style(theme::text_warning);
        field = field.push(Space::new().width(SPACE_M)).push(note);
    }
    field.into()
}

impl SettingsView {
    /// SE-10: Language, Theme, Zoom, the models path and the recordings folder.
    fn general_section<'a>(&self, sheet: Sheet<'a, Message>) -> Sheet<'a, Message> {
        // Enter commits like Rescan Models; typing alone stores nothing.
        let nam_dir = text_input(tr!(nam_models_dir), &self.nam_dir)
            .on_input(SettingsMessage::NamDirChanged)
            .on_submit(SettingsMessage::RescanNamModels)
            .padding([FIELD_PAD_Y, SPACE_M])
            .style(theme::text_input);
        let rescan_style = if self.nam_dir_dirty {
            theme::confirm_button
        } else {
            theme::text_button
        };
        sheet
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
            .row(tr!(ui_zoom), zoom_field(self.zoom))
            .gap(ROW_GAP)
            .row_with_action(
                tr!(nam_models_dir),
                settings(nam_dir),
                settings(word(
                    tr!(nam_rescan_models),
                    Some(SettingsMessage::RescanNamModels),
                    rescan_style,
                )),
            )
            .gap(ROW_GAP)
            .row_with_action(
                tr!(recordings_dir),
                path_box(self.recording_dir.clone()),
                settings(word(
                    tr!(nam_open_folder),
                    Some(SettingsMessage::OpenRecordingsFolder),
                    theme::text_button,
                )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustortion_core::amp::stages::nam::NamConfig;

    use crate::stages::StageType;

    fn nam(model: Option<&str>) -> StageConfig {
        StageConfig::Nam(NamConfig {
            model_name: model.map(str::to_owned),
            ..NamConfig::default()
        })
    }

    /// Models "a" at 48 kHz and "b" at 44.1 kHz; anything else is not loaded.
    fn rate(key: &str) -> Option<u32> {
        match key {
            "a" => Some(48_000),
            "b" => Some(44_100),
            _ => None,
        }
    }

    #[test]
    fn no_nam_stage_no_note() {
        let chain = [
            StageConfig::from(StageType::Preamp),
            StageConfig::from(StageType::Delay),
        ];
        assert_eq!(nam_note(&chain, 48_000, &rate), None);
        assert_eq!(nam_note(&[], 96_000, &rate), None);
    }

    #[test]
    fn a_nam_stage_at_its_own_rate_shows_the_plain_note() {
        let chain = [StageConfig::from(StageType::Preamp), nam(Some("a"))];
        assert_eq!(nam_note(&chain, 48_000, &rate), Some(NamNote::Info));
        // An empty stage or a model that is not loaded has no rate to mismatch.
        assert_eq!(nam_note(&[nam(None)], 96_000, &rate), Some(NamNote::Info));
        assert_eq!(
            nam_note(&[nam(Some("gone"))], 96_000, &rate),
            Some(NamNote::Info)
        );
    }

    #[test]
    fn a_pick_that_moves_the_engine_off_a_models_rate_warns() {
        // SE-6 / `settings-unapplied`: 2x with a 48 kHz model.
        let chain = [nam(Some("a")), nam(Some("b"))];
        assert_eq!(nam_note(&chain, 96_000, &rate), Some(NamNote::Bypassed));
        assert_eq!(
            nam_note(&[nam(Some("b"))], 44_100, &rate),
            Some(NamNote::Info)
        );
        assert_eq!(
            nam_note(&[nam(Some("a"))], 44_100, &rate),
            Some(NamNote::Bypassed)
        );
    }

    #[test]
    fn an_unknown_engine_rate_never_warns() {
        // The plugin before the host activates it reports rate 0 (SG-13's rule).
        let chain = [nam(Some("a")), nam(Some("b"))];
        assert_eq!(nam_note(&chain, 0, &rate), Some(NamNote::Info));
        assert_eq!(
            nam_note(&[StageConfig::from(StageType::Preamp)], 0, &rate),
            None
        );
    }

    #[test]
    fn the_factor_meta_gives_the_engine_rate_once_it_is_known() {
        // PL-3 and the approach review's C9: `(Nx)` alone until the host gives a rate.
        assert_eq!(rate_meta(2, 0), "(2x)");
        assert_eq!(rate_meta(2, 48_000), "(2x \u{b7} 96 kHz)");
        assert_eq!(rate_meta(1, 44_100), "(1x \u{b7} 44.1 kHz)");
    }

    #[test]
    fn rate_readout_is_khz_without_a_trailing_zero() {
        assert_eq!(khz(48_000), "48");
        assert_eq!(khz(96_000), "96");
        assert_eq!(khz(88_200), "88.2");
        assert_eq!(khz(705_600), "705.6");
    }
}
