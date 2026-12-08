use iced::Task;
use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};
use iced::widget::{Id, operation};
use log::warn;

use super::{SharedApp, UpdateResult};
use crate::backend::ParamBackend;
use crate::components::status_slot::StatusKind;
use crate::components::{nam_browser, preset_bar};
use crate::hotkey;
use crate::i18n::fill;
use crate::messages::{
    HotkeyMessage, Message, PresetGuiMessage, PresetMessage, StatusMessage, TunerMessage,
};
use crate::tr;

/// The main window's text fields; an undo key does nothing while one has focus (UN-1).
pub const TEXT_FIELDS: [&str; 2] = [nam_browser::FILTER_ID, preset_bar::NAME_FIELD_ID];

/// `message` (an undo key's), unless a text field has focus when the runtime asks: iced's
/// fields let Ctrl+Z through, so the NAM filter would otherwise undo while typing (UN-1).
pub fn unless_typing(message: Message) -> Task<Message> {
    // A field not in the tree answers nothing, so the answers are collected, never awaited.
    Task::batch(TEXT_FIELDS.map(|id| operation::is_focused(Id::new(id))))
        .collect()
        .then(move |focused| {
            if focused.contains(&true) {
                Task::none()
            } else {
                Task::done(message.clone())
            }
        })
}

/// Ctrl/Cmd+Z is Undo, Ctrl/Cmd+Shift+Z Redo (UN-1).
pub fn history_key(key: &Key, modifiers: Modifiers) -> Option<Message> {
    hotkey::is_reserved(key, modifiers).then(|| {
        if modifiers.shift() {
            Message::Redo
        } else {
            Message::Undo
        }
    })
}

impl<B: ParamBackend> SharedApp<B> {
    pub(super) fn handle_hotkey(&mut self, msg: HotkeyMessage) -> UpdateResult {
        if matches!(msg, HotkeyMessage::Open) {
            let presets = self.preset_handler.get_available_presets().to_vec();
            self.hotkey_handler.open(presets);
            return UpdateResult::Handled(Task::none());
        }

        let task = self.hotkey_handler.handle(msg);
        UpdateResult::Handled(task)
    }

    pub(super) fn handle_key_pressed(
        &mut self,
        key: &iced::keyboard::Key,
        modifiers: iced::keyboard::Modifiers,
    ) -> UpdateResult {
        if matches!(key, Key::Named(Named::Escape)) {
            return self.escape();
        }
        // The shared sheets block keys as the standalone's dialogs do (D-2).
        if self.show_settings || self.tuner.is_open() {
            return UpdateResult::Handled(Task::none());
        }
        if self.hotkey_handler.is_learning() {
            self.hotkey_handler.on_key_input(key, modifiers);
            return UpdateResult::Handled(Task::none());
        }

        // If the outer shell has dialogs open, it should intercept KeyPressed
        // before calling SharedApp::update(). But as a safety net, hotkey
        // mapping check still runs here.
        if let Some(preset_name) = self.hotkey_handler.check_mapping(key, modifiers) {
            return UpdateResult::Handled(Task::done(Message::Preset(PresetMessage::Select(
                preset_name,
            ))));
        }

        UpdateResult::Handled(Task::none())
    }

    /// The standalone's undo keys (the plugin has the glyphs only: hosts take those keys).
    /// None while the name field, a prompt or a sheet has the keys.
    pub fn history_key_message(&self, key: &Key, modifiers: Modifiers) -> Option<Message> {
        let busy = self.show_settings
            || self.tuner.is_open()
            || self.hotkey_handler.is_visible()
            || self.preset_handler.is_save_input_visible()
            || self.preset_handler.is_prompt_visible();
        if busy {
            return None;
        }
        history_key(key, modifiers)
    }

    /// Say once that hotkeys on Undo's keys were dropped as the settings loaded (UN-1, SS-2).
    /// Returns whether any were, so the shell can save the settings without them.
    pub fn report_reserved_hotkeys(&mut self) -> bool {
        let dropped = self.hotkey_handler.take_dropped();
        if dropped.is_empty() {
            return false;
        }
        for mapping in &dropped {
            warn!(
                "Hotkey {} for '{}' removed: the keys are now Undo / Redo",
                mapping.description, mapping.preset_name
            );
        }
        let keys: Vec<&str> = dropped.iter().map(|m| m.description.as_str()).collect();
        let line = fill(tr!(status_hotkey_reserved), &[&keys.join(", ")]);
        self.status.report(StatusKind::Warning, line, None);
        true
    }

    /// Esc does what the topmost Close or Cancel does; with nothing open it does nothing.
    fn escape(&mut self) -> UpdateResult {
        let message = if self.show_settings {
            Message::CloseSettingsSheet
        } else if self.tuner.is_open() {
            TunerMessage::Toggle.into()
        } else if self.hotkey_handler.is_learning() {
            HotkeyMessage::CancelLearning.into()
        } else if self.hotkey_handler.is_visible() {
            HotkeyMessage::Close.into()
        } else if self.preset_handler.is_prompt_visible() {
            PresetMessage::Gui(PresetGuiMessage::PromptNo).into()
        } else if self.preset_handler.is_save_input_visible() {
            PresetMessage::Gui(PresetGuiMessage::CancelSave).into()
        } else if self.status.is_dismissable() {
            // SS-4: last, so a sheet or field always takes Esc first.
            StatusMessage::Dismiss.into()
        } else {
            return UpdateResult::Handled(Task::none());
        };
        self.update(message)
    }
}
