use iced::widget::{column, container, row, rule, space, text};
use iced::{Alignment, Element, Length};

use crate::tr;
use rustortion_core::tuner::TunerInfo;
use rustortion_ui::components::dialogs::common::{dialog_container, dialog_title_row};
use rustortion_ui::components::dialogs::{DIALOG_CONTENT_PADDING, DIALOG_CONTENT_SPACING};
use rustortion_ui::components::widgets::common::{SPACING_NORMAL, SPACING_TIGHT, TEXT_SIZE_INFO};
use rustortion_ui::messages::TunerMessage;
use rustortion_ui::theme;

pub struct TunerDisplay {
    info: TunerInfo,
    show_dialog: bool,
}

impl Default for TunerDisplay {
    fn default() -> Self {
        Self::new()
    }
}

impl TunerDisplay {
    pub fn new() -> Self {
        Self {
            info: TunerInfo::default(),
            show_dialog: false,
        }
    }

    pub fn show(&mut self) {
        self.show_dialog = true;
        self.info = TunerInfo::default();
    }

    pub const fn hide(&mut self) {
        self.show_dialog = false;
    }

    pub const fn is_visible(&self) -> bool {
        self.show_dialog
    }

    pub fn update(&mut self, info: TunerInfo) {
        self.info = info;
    }

    pub fn view(&self) -> Option<Element<'_, TunerMessage>> {
        if !self.show_dialog {
            return None;
        }

        let title_row = dialog_title_row(tr!(tuner_title), TunerMessage::Toggle);

        let note_display = if let Some(ref note) = self.info.note {
            text(note).size(96).style(if self.info.in_tune {
                theme::text_success
            } else {
                theme::text_title
            })
        } else {
            text("--").size(96).style(theme::text_disabled)
        };

        let freq_text = if let Some(freq) = self.info.frequency {
            format!("{:.1} {}", freq, tr!(hz))
        } else {
            format!("--.- {}", tr!(hz))
        };

        let freq_display = text(freq_text).size(20).style(theme::text_meta);

        let cents_indicator = self.cents_display();

        let status_text = if self.info.in_tune {
            text(format!("{} \u{2713}", tr!(in_tune)))
                .size(24)
                .style(theme::text_success)
        } else if self.info.cents_off.is_some() {
            text(tr!(adjust)).size(20).style(theme::text_warning)
        } else {
            text(tr!(play_a_note)).size(20).style(theme::text_meta)
        };

        let tuner_display = column![note_display, freq_display, cents_indicator, status_text,]
            .spacing(SPACING_NORMAL)
            .align_x(Alignment::Center);

        let tuner_centered = container(tuner_display)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill);

        let dialog_content = column![
            title_row,
            rule::horizontal(1).style(theme::rule),
            tuner_centered,
        ]
        .spacing(DIALOG_CONTENT_SPACING)
        .padding(DIALOG_CONTENT_PADDING)
        .width(Length::Fill)
        .height(Length::Fill);

        Some(dialog_container(dialog_content.into()))
    }

    fn cents_display(&self) -> Element<'static, TunerMessage> {
        if let Some(cents) = self.info.cents_off {
            let width: usize = 50;
            let center = width / 2;

            let pos = ((cents / 50.0).clamp(-1.0, 1.0) * (width / 2) as f32) as i32;
            let marker = (center as i32 + pos).clamp(0, width as i32 - 1) as usize;

            let mut bar = vec![' '; width];
            bar[center] = '\u{2502}';
            bar[marker] = '\u{25cf}';

            let bar_str: String = bar.iter().collect();

            let cents_text = if cents >= 0.0 {
                format!("+{cents:.0}\u{00a2}")
            } else {
                format!("{cents:.0}\u{00a2}")
            };

            let color = if cents.abs() < 5.0 {
                theme::text_success
            } else if cents.abs() < 20.0 {
                theme::text_warning
            } else {
                theme::text_danger
            };

            let flat_label = format!("\u{266d} {}", tr!(flat));
            let sharp_label = format!("{} \u{266f}", tr!(sharp));

            column![
                text(bar_str).size(24).style(color),
                row![
                    text(flat_label)
                        .size(TEXT_SIZE_INFO)
                        .style(theme::text_meta),
                    space::horizontal(),
                    text(cents_text).size(22).style(color),
                    space::horizontal(),
                    text(sharp_label)
                        .size(TEXT_SIZE_INFO)
                        .style(theme::text_meta),
                ]
                .spacing(SPACING_NORMAL)
                .width(Length::Fill)
            ]
            .spacing(SPACING_TIGHT)
            .align_x(Alignment::Center)
            .into()
        } else {
            column![
                text("\u{2502}").size(24).style(theme::text_disabled),
                text("--\u{00a2}").size(22).style(theme::text_disabled),
            ]
            .spacing(SPACING_TIGHT)
            .align_x(Alignment::Center)
            .into()
        }
    }
}
