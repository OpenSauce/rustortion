use iced::Task;

use super::{SharedApp, UpdateResult};
use crate::backend::ParamBackend;
use crate::messages::{HotkeyMessage, Message, PresetMessage};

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
}
