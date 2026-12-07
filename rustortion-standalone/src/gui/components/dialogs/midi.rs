use iced::Element;

use crate::midi::{MidiInputEvent, MidiManager, MidiMapping};
use rustortion_ui::components::dialogs::midi::{Capture, MidiView};
use rustortion_ui::messages::MidiMessage;

const MAX_DEBUG_MESSAGES: usize = 20;

/// State for the "learning" mode where we wait for a MIDI input
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LearningState {
    /// Not learning, normal operation
    Idle,
    /// Waiting for user to select a MIDI input
    WaitingForInput,
    /// Input captured, waiting for preset selection
    InputCaptured {
        channel: u8,
        control: u8,
        description: String,
    },
}

pub struct MidiDialog {
    show_dialog: bool,
    available_controllers: Vec<String>,
    selected_controller: Option<String>,
    mappings: Vec<MidiMapping>,
    available_presets: Vec<String>,
    learning_state: LearningState,
    debug_messages: Vec<String>,
    /// Preset selected for new mapping
    selected_preset_for_mapping: Option<String>,
}

impl Default for MidiDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiDialog {
    pub const fn new() -> Self {
        Self {
            show_dialog: false,
            available_controllers: Vec::new(),
            selected_controller: None,
            mappings: Vec::new(),
            available_presets: Vec::new(),
            learning_state: LearningState::Idle,
            debug_messages: Vec::new(),
            selected_preset_for_mapping: None,
        }
    }

    pub fn show(&mut self, presets: Vec<String>, mappings: Vec<MidiMapping>) {
        self.show_dialog = true;
        self.available_presets = presets;
        self.mappings = mappings;
        self.learning_state = LearningState::Idle;
        self.refresh_controllers();
    }

    pub fn hide(&mut self) {
        self.show_dialog = false;
        self.learning_state = LearningState::Idle;
    }

    pub const fn is_visible(&self) -> bool {
        self.show_dialog
    }

    pub fn refresh_controllers(&mut self) {
        self.available_controllers = MidiManager::list_devices();
    }

    pub fn set_selected_controller(&mut self, controller: Option<String>) {
        self.selected_controller = controller;
    }

    pub fn get_selected_controller(&self) -> Option<String> {
        self.selected_controller.clone()
    }

    pub fn set_mappings(&mut self, mappings: Vec<MidiMapping>) {
        self.mappings = mappings;
    }

    pub fn get_mappings(&self) -> Vec<MidiMapping> {
        self.mappings.clone()
    }

    pub fn start_learning(&mut self) {
        self.learning_state = LearningState::WaitingForInput;
        self.selected_preset_for_mapping = None;
    }

    pub fn cancel_learning(&mut self) {
        self.learning_state = LearningState::Idle;
        self.selected_preset_for_mapping = None;
    }

    pub const fn is_learning(&self) -> bool {
        matches!(
            self.learning_state,
            LearningState::WaitingForInput | LearningState::InputCaptured { .. }
        )
    }

    /// Called when a MIDI input is received
    pub fn on_midi_input(&mut self, event: &MidiInputEvent) {
        // Add to debug log
        let debug_msg = format!("{event}");
        self.debug_messages.insert(0, debug_msg);
        if self.debug_messages.len() > MAX_DEBUG_MESSAGES {
            self.debug_messages.pop();
        }

        // If we're waiting for input, capture it
        if self.learning_state == LearningState::WaitingForInput {
            self.learning_state = LearningState::InputCaptured {
                channel: event.channel,
                control: event.control,
                description: format!("{event}"),
            };
        }
    }

    /// Set the preset for the new mapping
    pub fn set_preset_for_mapping(&mut self, preset: String) {
        self.selected_preset_for_mapping = Some(preset);
    }

    /// Complete adding a new mapping
    pub fn complete_mapping(&mut self) -> Option<MidiMapping> {
        let LearningState::InputCaptured {
            channel, control, ..
        } = self.learning_state
        else {
            return None;
        };

        let preset_name = self.selected_preset_for_mapping.as_ref()?;

        let mapping = MidiMapping::new(channel, control, preset_name.clone());

        // Remove any existing mapping for the same input
        self.mappings
            .retain(|m| !(m.channel == channel && m.control == control));

        self.mappings.push(mapping.clone());
        self.learning_state = LearningState::Idle;
        self.selected_preset_for_mapping = None;

        Some(mapping)
    }

    pub fn remove_mapping(&mut self, index: usize) {
        if index < self.mappings.len() {
            self.mappings.remove(index);
        }
    }

    pub fn view(&self) -> Option<Element<'static, MidiMessage>> {
        if !self.show_dialog {
            return None;
        }
        let capture = match &self.learning_state {
            LearningState::Idle => Capture::Idle,
            LearningState::WaitingForInput => Capture::Waiting,
            LearningState::InputCaptured { description, .. } => {
                Capture::Captured(description.clone())
            }
        };
        let view = MidiView {
            controllers: self.available_controllers.clone(),
            controller: self.selected_controller.clone(),
            capture,
            presets: self.available_presets.clone(),
            preset_for_mapping: self.selected_preset_for_mapping.clone(),
            mappings: self
                .mappings
                .iter()
                .map(|m| (m.description.clone(), m.preset_name.clone()))
                .collect(),
            log: self.debug_messages.clone(),
        };
        Some(view.view())
    }
}
