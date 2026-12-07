use iced::Task;
use iced::keyboard::Key;
use iced::keyboard::key::Named;

use super::{SharedApp, UpdateResult};
use crate::backend::ParamBackend;
use crate::messages::{HotkeyMessage, Message, PresetGuiMessage, PresetMessage, StatusMessage};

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
        // The plugin's sheet blocks keys as the standalone's dialogs do (D-2).
        if self.show_settings {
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

    /// Esc does what the topmost Close or Cancel does; with nothing open it does nothing.
    fn escape(&mut self) -> UpdateResult {
        let message = if self.show_settings {
            Message::CloseSettingsSheet
        } else if self.hotkey_handler.is_learning() {
            HotkeyMessage::CancelLearning.into()
        } else if self.hotkey_handler.is_visible() {
            HotkeyMessage::Close.into()
        } else if self.preset_handler.is_overwrite_confirmation_visible() {
            PresetMessage::Gui(PresetGuiMessage::CancelOverwrite).into()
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
