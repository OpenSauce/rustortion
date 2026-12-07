use iced::Element;
use iced::Task;
use iced::keyboard::{Key, Modifiers};
use log::debug;

use crate::components::dialogs::hotkey::HotkeyDialog;
use crate::hotkey::{self, HotkeyMapping, HotkeySettings};
use crate::messages::{HotkeyMessage, Message};

pub struct HotkeyHandler {
    dialog: HotkeyDialog,
    settings: HotkeySettings,
    /// Mappings on Undo's keys, dropped as the settings loaded, not yet reported (UN-1).
    dropped: Vec<HotkeyMapping>,
}

impl HotkeyHandler {
    /// A mapping on Undo's or Redo's keys is dropped here; [`Self::take_dropped`] has it.
    pub fn new(mut settings: HotkeySettings) -> Self {
        let dropped = settings.drop_reserved();
        Self {
            dialog: HotkeyDialog::new(),
            settings,
            dropped,
        }
    }

    /// The mappings `new` dropped, once.
    pub fn take_dropped(&mut self) -> Vec<HotkeyMapping> {
        std::mem::take(&mut self.dropped)
    }

    pub fn open(&mut self, presets: Vec<String>) {
        self.dialog.show(presets, self.settings.mappings.clone());
    }

    pub fn handle(&mut self, message: HotkeyMessage) -> Task<Message> {
        match message {
            HotkeyMessage::Open => {}
            HotkeyMessage::Close => {
                self.dialog.hide();
            }
            HotkeyMessage::StartLearning => {
                self.dialog.start_learning();
            }
            HotkeyMessage::CancelLearning => {
                self.dialog.cancel_learning();
            }
            HotkeyMessage::PresetSelected(preset) => {
                self.dialog.set_preset_for_mapping(preset);
            }
            HotkeyMessage::ConfirmMapping => {
                if self.dialog.complete_mapping().is_some() {
                    self.settings.mappings = self.dialog.get_mappings();
                    debug!("Hotkey mapping added and saved");
                }
            }
            HotkeyMessage::RemoveMapping(idx) => {
                self.dialog.remove_mapping(idx);
                self.settings.mappings = self.dialog.get_mappings();
                debug!("Hotkey mapping removed and saved");
            }
        }

        Task::none()
    }

    /// The capture sheet refuses Undo's and Redo's keys and keeps waiting (UN-1).
    pub fn on_key_input(&mut self, key: &Key, modifiers: Modifiers) {
        if hotkey::is_reserved(key, modifiers) {
            debug!("Hotkey capture refused: the keys are Undo / Redo");
            return;
        }
        self.dialog.on_key_input(key, modifiers);
    }

    pub const fn is_learning(&self) -> bool {
        self.dialog.is_learning()
    }

    pub const fn is_visible(&self) -> bool {
        self.dialog.is_visible()
    }

    /// Check if a key event matches any hotkey mapping, returning the preset name if so.
    pub fn check_mapping(&self, key: &Key, modifiers: Modifiers) -> Option<String> {
        self.settings
            .mappings
            .iter()
            .find(|m| m.matches(key, modifiers))
            .map(|m| m.preset_name.clone())
    }

    pub const fn settings(&self) -> &HotkeySettings {
        &self.settings
    }

    pub fn view(&self) -> Option<Element<'_, Message>> {
        self.dialog.view().map(|e| e.map(Message::Hotkey))
    }
}
