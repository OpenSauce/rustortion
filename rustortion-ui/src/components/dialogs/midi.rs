//! The standalone's MIDI sheet (RL-2 §D-6, §D-12). The standalone owns the state and hands
//! it over as a [`MidiView`] each frame.

use iced::Element;
use iced::widget::{row, space, text};

use super::common::{
    LOG_LINE_HEIGHT, SECTION_GAP, Sheet, band_status, field_pick_list, log_lines, word,
};
use crate::messages::MidiMessage;
use crate::theme::{self, SHEET_WIDTH};
use crate::tr;

/// The debug log shows this many lines before it scrolls.
const LOG_LINES_SHOWN: usize = 5;

/// Where Add Mapping is: not learning, waiting for a control, or holding one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Capture {
    Idle,
    Waiting,
    Captured(String),
}

/// What the MIDI sheet shows.
#[derive(Debug, Clone)]
pub struct MidiView {
    pub controllers: Vec<String>,
    pub controller: Option<String>,
    pub capture: Capture,
    pub presets: Vec<String>,
    pub preset_for_mapping: Option<String>,
    /// (input, preset) pairs.
    pub mappings: Vec<(String, String)>,
    /// Newest first.
    pub log: Vec<String>,
}

impl MidiView {
    pub fn view(self) -> Element<'static, MidiMessage> {
        let connected = self.controller.is_some();
        let status = if connected {
            text(tr!(connected)).style(theme::text_success)
        } else {
            text(tr!(not_connected)).style(theme::text_meta)
        };
        let device = field_pick_list(
            self.controllers,
            self.controller,
            MidiMessage::ControllerSelected,
        )
        .placeholder(tr!(select_midi_controller));
        let disconnect = word(
            tr!(disconnect),
            connected.then_some(MidiMessage::Disconnect),
            theme::danger_button,
        );
        let learn = if self.capture == Capture::Idle {
            word(
                tr!(add_mapping),
                Some(MidiMessage::StartLearning),
                theme::text_button,
            )
        } else {
            word(
                tr!(cancel),
                Some(MidiMessage::CancelLearning),
                theme::danger_button,
            )
        };

        let sheet = Sheet::new(SHEET_WIDTH, tr!(midi_settings), MidiMessage::Close)
            .band(tr!(controller), Some(band_status(status)))
            .row_with_action(tr!(device), device, disconnect)
            .gap(SECTION_GAP)
            .band(tr!(input_mappings), Some(learn.into()));
        let sheet = match &self.capture {
            Capture::Idle => sheet,
            Capture::Waiting => sheet.waiting(tr!(press_midi_device)),
            Capture::Captured(description) => sheet.captured(
                description,
                &self.presets,
                self.preset_for_mapping,
                MidiMessage::PresetForMappingSelected,
                MidiMessage::ConfirmMapping,
            ),
        };
        let sheet = sheet
            .mappings(self.mappings, MidiMessage::RemoveMapping)
            .gap(SECTION_GAP)
            .band(tr!(debug_log), None);
        let sheet = if self.log.is_empty() {
            sheet.line(
                text(tr!(no_midi_messages))
                    .size(theme::TYPE_META)
                    .style(theme::text_meta),
            )
        } else {
            let shown = self.log.len().min(LOG_LINES_SHOWN) as f32 * LOG_LINE_HEIGHT;
            sheet.list(log_lines(self.log), shown)
        };
        sheet
            .gap(SECTION_GAP)
            .words(row![
                word(
                    tr!(refresh_controllers),
                    Some(MidiMessage::RefreshControllers),
                    theme::text_button,
                ),
                space::horizontal(),
            ])
            .into_element()
    }
}
