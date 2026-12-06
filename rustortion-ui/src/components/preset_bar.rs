use iced::widget::{Button, button, container, row, space, text, text_input};
use iced::{Alignment, Element, Length, Task};

use crate::components::widgets::common::{
    BORDER_RADIUS_CARD, PADDING_NORMAL, SPACING_NORMAL, SPACING_TIGHT, TEXT_BUTTON_PADDING,
    styled_pick_list,
};
use crate::messages::{Message, PresetGuiMessage, PresetMessage};
use crate::theme;
use crate::tr;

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

    pub fn hide_overwrite_confirmation(&mut self) {
        self.show_overwrite_confirmation = false;
        self.overwrite_target.clear();
    }

    pub fn view(
        &self,
        selected_preset: Option<String>,
        available_presets: Vec<String>,
        read_only: bool,
    ) -> Element<'static, Message> {
        let preset_selector = row![
            text(tr!(preset))
                .width(Length::Fixed(80.0))
                .style(theme::text_label),
            styled_pick_list(available_presets, selected_preset.clone(), |p| {
                PresetMessage::Select(p).into()
            })
            .font(crate::font::HEAD_FONT)
            .width(Length::Fixed(200.0)),
        ]
        .spacing(SPACING_NORMAL)
        .align_y(Alignment::Center);

        if read_only {
            return container(
                row![preset_selector,]
                    .spacing(SPACING_NORMAL)
                    .align_y(Alignment::Center)
                    .width(Length::Fill),
            )
            .padding(PADDING_NORMAL)
            .style(|theme: &iced::Theme| {
                container::Style::default()
                    .background(theme.palette().background)
                    .border(iced::Border::default().rounded(BORDER_RADIUS_CARD))
            })
            .into();
        }

        if self.show_overwrite_confirmation {
            let confirmation_controls = row![
                text(format!(
                    "{} '{}'?",
                    tr!(overwrite_preset),
                    self.overwrite_target
                )),
                word(tr!(yes))
                    .on_press(PresetMessage::Gui(PresetGuiMessage::ConfirmOverwrite).into()),
                word(tr!(no))
                    .on_press(PresetMessage::Gui(PresetGuiMessage::CancelOverwrite).into()),
            ]
            .spacing(SPACING_TIGHT)
            .align_y(Alignment::Center);

            return container(
                row![preset_selector, space::horizontal(), confirmation_controls,]
                    .spacing(SPACING_NORMAL)
                    .align_y(Alignment::Center)
                    .width(Length::Fill),
            )
            .padding(PADDING_NORMAL)
            .style(|theme: &iced::Theme| {
                container::Style::default()
                    .background(theme.palette().background)
                    .border(iced::Border::default().rounded(BORDER_RADIUS_CARD))
            })
            .into();
        }

        let save_controls = if self.show_save_input {
            row![
                text_input(tr!(preset_name_placeholder), &self.preset_name_input)
                    .on_input(|p| PresetMessage::Gui(PresetGuiMessage::NameChanged(p)).into())
                    .style(theme::text_input)
                    .width(Length::Fixed(150.0)),
                word(tr!(save))
                    .on_press(PresetMessage::Save(self.preset_name_input.clone()).into())
                    .style(theme::confirm_button),
                word(tr!(cancel)).on_press(PresetMessage::Gui(PresetGuiMessage::CancelSave).into()),
            ]
            .spacing(SPACING_TIGHT)
            .align_y(Alignment::Center)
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

            controls.spacing(SPACING_TIGHT).align_y(Alignment::Center)
        };

        container(
            row![preset_selector, space::horizontal(), save_controls,]
                .spacing(SPACING_NORMAL)
                .align_y(Alignment::Center)
                .width(Length::Fill),
        )
        .style(|theme: &iced::Theme| {
            container::Style::default()
                .background(theme.palette().background)
                .border(iced::Border::default().rounded(BORDER_RADIUS_CARD))
        })
        .into()
    }
}
