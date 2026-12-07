//! The plugin's settings: a ⚙ at the end of the preset bar opens a 360 px sheet over a
//! scrim with the theme picker (RL-2 §P-3, §F-6). The standalone's ⚙ opens its Settings dialog.

use iced::widget::{button, center, column, container, opaque, row, stack, text, tooltip};
use iced::{Alignment, Element, Length};

use crate::components::dialogs::common::dialog_title_row;
use crate::components::widgets::common::{styled_pick_list, tip};
use crate::font::{Icon, icon};
use crate::messages::Message;
use crate::theme::{self, ColorTheme, GUTTER, ICON_CELL, SPACE_L, SPACE_M};
use crate::tr;

/// The narrow sheet width (H-13: sheets are 640 / 480 / 360).
pub const SHEET_WIDTH: f32 = 360.0;
/// The sheet's label column (P-3; H-13's pane label column).
const LABEL_COLUMN: f32 = 96.0;
/// The ⚙ glyph size (P-3).
const GEAR_SIZE: f32 = 22.0;

/// The ⚙ at the end of the preset bar: a 22 × 22 cell with a "Settings" tooltip that sends
/// `message` (the plugin's sheet, or the standalone's Settings dialog; TB-6).
pub fn glyph<'a>(message: Message) -> Element<'a, Message> {
    let cell = button(
        icon(Icon::Gear)
            .size(GEAR_SIZE)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(ICON_CELL)
    .height(ICON_CELL)
    .padding(0)
    .style(theme::icon_button)
    .on_press(message);
    tip(cell, tr!(settings), tooltip::Position::Bottom)
}

/// The sheet: title and Close, then one "Theme" row.
pub fn sheet<'a>(current: ColorTheme) -> Element<'a, Message> {
    let theme_row = row![
        text(tr!(theme))
            .width(LABEL_COLUMN)
            .wrapping(text::Wrapping::None)
            .style(theme::text_label),
        styled_pick_list(
            ColorTheme::ALL.to_vec(),
            Some(current),
            Message::ThemeChanged
        )
        .width(Length::Fill),
    ]
    .align_y(Alignment::Center)
    .padding([0.0, SPACE_M]);

    container(
        column![
            dialog_title_row(tr!(settings), Message::CloseSettingsSheet),
            theme_row
        ]
        .spacing(SPACE_L),
    )
    .padding(GUTTER)
    .width(SHEET_WIDTH)
    .style(theme::sheet)
    .into()
}

/// `main` under a scrim that takes every click, with the sheet centred on top.
pub fn over<'a>(
    main: impl Into<Element<'a, Message>>,
    current: ColorTheme,
) -> Element<'a, Message> {
    stack![
        main.into(),
        opaque(center(sheet(current)).style(theme::scrim))
    ]
    .into()
}
