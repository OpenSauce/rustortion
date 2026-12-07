use iced::widget::{Button, Id, button, operation, row, space, text, text_input};
use iced::{Alignment, Element, Length, Task};

use crate::components::peak_meter::header_label;
use crate::components::widgets::common::{
    SPACING_NORMAL, SPACING_TIGHT, TEXT_BUTTON_PADDING, styled_pick_list,
};
use crate::messages::{Message, PresetGuiMessage, PresetMessage};
use crate::theme;
use crate::tr;

/// As wide as the meter above it (T-1).
const PRESET_LIST_WIDTH: f32 = 200.0;
/// The save prompt's name field (D-9).
const NAME_FIELD_WIDTH: f32 = 150.0;
/// The name field, focused when Save As... opens it (D-9).
const NAME_FIELD_ID: &str = "preset-name";

/// A word button with no background at rest.
fn word(label: &'static str) -> Button<'static, Message> {
    button(text(label))
        .padding(TEXT_BUTTON_PADDING)
        .style(theme::text_button)
}

pub struct PresetBar {
    preset_name_input: String,
    show_save_input: bool,
    show_overwrite_confirmation: bool,
    overwrite_target: String,
}

impl Default for PresetBar {
    fn default() -> Self {
        Self::new()
    }
}

impl PresetBar {
    pub const fn new() -> Self {
        Self {
            preset_name_input: String::new(),
            show_save_input: false,
            show_overwrite_confirmation: false,
            overwrite_target: String::new(),
        }
    }

    pub fn handle(&mut self, message: PresetGuiMessage) -> Task<Message> {
        match message {
            PresetGuiMessage::ShowSave => {
                self.show_save_input(true);
                return operation::focus(Id::new(NAME_FIELD_ID));
            }
            PresetGuiMessage::CancelSave => {
                self.show_save_input(false);
            }
            PresetGuiMessage::NameChanged(name) => {
                self.set_new_preset_name(name);
            }
            PresetGuiMessage::ConfirmOverwrite => {
                let name = std::mem::take(&mut self.overwrite_target);
                self.hide_overwrite_confirmation();
                return Task::done(Message::Preset(PresetMessage::SaveConfirmed(name)));
            }
            PresetGuiMessage::CancelOverwrite => {
                self.hide_overwrite_confirmation();
            }
        }

        Task::none()
    }

    pub fn set_new_preset_name(&mut self, name: String) {
        self.preset_name_input = name;
    }

    pub fn show_save_input(&mut self, show: bool) {
        self.show_save_input = show;
        if !show {
            self.preset_name_input.clear();
            self.show_overwrite_confirmation = false;
            self.overwrite_target.clear();
        }
    }

    pub fn show_overwrite_confirmation(&mut self, preset_name: String) {
        self.show_overwrite_confirmation = true;
        self.overwrite_target = preset_name;
    }

    /// Is the overwrite prompt currently up? Hosts block key events while a
    /// dialog is open, and this one is modal in every way that matters.
    pub const fn is_overwrite_confirmation_visible(&self) -> bool {
        self.show_overwrite_confirmation
    }

    /// Is the Save As name field open (the overwrite prompt may be over it)?
    pub const fn is_save_input_visible(&self) -> bool {
        self.show_save_input
    }

    /// What Save, and Enter in the name field, send.
    fn save_message(&self) -> Message {
        PresetMessage::Save(self.preset_name_input.clone()).into()
    }

    pub fn hide_overwrite_confirmation(&mut self) {
        self.show_overwrite_confirmation = false;
        self.overwrite_target.clear();
    }

    /// The preset row; the save and overwrite prompts are states of it (D-9).
    pub fn view(
        &self,
        selected_preset: Option<String>,
        available_presets: Vec<String>,
        read_only: bool,
    ) -> Element<'static, Message> {
        // T-1: the pick list starts on 74, like the meter above it.
        let preset_selector = row![
            header_label(tr!(preset)),
            styled_pick_list(available_presets, selected_preset.clone(), |p| {
                PresetMessage::Select(p).into()
            })
            .font(crate::font::HEAD_FONT)
            .width(Length::Fixed(PRESET_LIST_WIDTH)),
        ]
        .align_y(Alignment::Center);

        // T-4: the plugin's row is the pick list alone (the shell adds its ⚙).
        if read_only {
            return row![preset_selector, space::horizontal()]
                .align_y(Alignment::Center)
                .into();
        }

        let controls = if self.show_overwrite_confirmation {
            row![
                text(format!(
                    "{} '{}'?",
                    tr!(overwrite_preset),
                    self.overwrite_target
                )),
                word(tr!(yes))
                    .on_press(PresetMessage::Gui(PresetGuiMessage::ConfirmOverwrite).into())
                    .style(theme::danger_button),
                word(tr!(no))
                    .on_press(PresetMessage::Gui(PresetGuiMessage::CancelOverwrite).into()),
            ]
        } else if self.show_save_input {
            row![
                text_input(tr!(preset_name_placeholder), &self.preset_name_input)
                    .id(NAME_FIELD_ID)
                    .on_input(|p| PresetMessage::Gui(PresetGuiMessage::NameChanged(p)).into())
                    .on_submit(self.save_message())
                    .style(theme::text_input)
                    .width(Length::Fixed(NAME_FIELD_WIDTH)),
                word(tr!(save))
                    .on_press(self.save_message())
                    .style(theme::confirm_button),
                word(tr!(cancel)).on_press(PresetMessage::Gui(PresetGuiMessage::CancelSave).into()),
            ]
        } else {
            let mut controls = row![
                word(tr!(save_as)).on_press(PresetMessage::Gui(PresetGuiMessage::ShowSave).into()),
            ];
            if let Some(ref preset_name) = selected_preset {
                controls = controls
                    .push(word(tr!(update)).on_press(PresetMessage::Update.into()))
                    .push(
                        word(tr!(delete))
                            .on_press(PresetMessage::Delete(preset_name.clone()).into())
                            .style(theme::danger_button),
                    );
            }
            controls
        };

        row![
            preset_selector,
            space::horizontal(),
            controls.spacing(SPACING_TIGHT).align_y(Alignment::Center),
        ]
        .spacing(SPACING_NORMAL)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_as_opens_the_field_and_focuses_it() {
        let mut bar = PresetBar::new();
        let task = bar.handle(PresetGuiMessage::ShowSave);
        assert!(bar.show_save_input);
        assert_eq!(task.units(), 1, "the focus operation");
        assert_eq!(bar.handle(PresetGuiMessage::CancelSave).units(), 0);
    }

    #[test]
    fn save_sends_the_typed_name() {
        let mut bar = PresetBar::new();
        let _ = bar.handle(PresetGuiMessage::ShowSave);
        let _ = bar.handle(PresetGuiMessage::NameChanged("Lead".into()));
        assert!(matches!(
            bar.save_message(),
            Message::Preset(PresetMessage::Save(name)) if name == "Lead"
        ));
    }

    #[test]
    fn cancel_closes_the_field_and_clears_the_name() {
        let mut bar = PresetBar::new();
        let _ = bar.handle(PresetGuiMessage::ShowSave);
        let _ = bar.handle(PresetGuiMessage::NameChanged("Lead".into()));
        assert!(bar.is_save_input_visible());
        let _ = bar.handle(PresetGuiMessage::CancelSave);
        assert!(!bar.is_save_input_visible());
        assert!(bar.preset_name_input.is_empty());
    }

    /// Drives the real widget tree: Enter in the focused name field, and Esc's capture.
    #[cfg(feature = "render")]
    mod keys {
        use iced::advanced::clipboard;
        use iced::advanced::renderer::Headless;
        use iced::advanced::widget::operation::focusable;
        use iced::event::Status;
        use iced::keyboard::{Key, key::Named};
        use iced::{Renderer, Size, mouse};
        use iced_test::runtime::UserInterface;
        use iced_test::runtime::user_interface::Cache;
        use iced_test::simulator::press_key;

        use super::*;
        use crate::scenes::render::{FontSet, install_fonts};

        /// The messages and event status of `key` pressed in the focused name field.
        fn press_in_focused_field(bar: &PresetBar, key: Key) -> (Vec<Message>, Status) {
            install_fonts(FontSet::Embedded).unwrap();
            let mut renderer = iced::futures::executor::block_on(<Renderer as Headless>::new(
                crate::font::EMBEDDED_FONT,
                iced::Pixels(crate::theme::TYPE_BODY),
                Some("tiny-skia"),
            ))
            .expect("headless tiny-skia renderer");
            let root = bar.view(Some("Clean".into()), vec!["Clean".into()], false);
            let mut ui = UserInterface::build(
                root,
                Size::new(900.0, 40.0),
                Cache::default(),
                &mut renderer,
            );
            ui.operate(&renderer, &mut focusable::focus(Id::new(NAME_FIELD_ID)));
            let mut messages = Vec::new();
            let (_, statuses) = ui.update(
                &[press_key(key, None)],
                mouse::Cursor::Unavailable,
                &mut renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            (messages, statuses[0])
        }

        fn open_with(name: &str) -> PresetBar {
            let mut bar = PresetBar::new();
            let _ = bar.handle(PresetGuiMessage::ShowSave);
            let _ = bar.handle(PresetGuiMessage::NameChanged(name.into()));
            bar
        }

        #[test]
        fn enter_in_the_name_field_saves() {
            let (messages, _) =
                press_in_focused_field(&open_with("Lead"), Key::Named(Named::Enter));
            assert!(
                matches!(
                    messages.as_slice(),
                    [Message::Preset(PresetMessage::Save(name))] if name == "Lead"
                ),
                "{messages:?}"
            );
        }

        /// The field takes Esc to blur itself, so the key subscription must pass a captured Esc.
        #[test]
        fn the_focused_field_captures_esc() {
            let (messages, status) =
                press_in_focused_field(&open_with("Lead"), Key::Named(Named::Escape));
            assert!(messages.is_empty(), "{messages:?}");
            assert_eq!(status, Status::Captured);
        }
    }
}
