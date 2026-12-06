//! The plugin's settings: a ⚙ at the end of the preset row opens a 360 px sheet over a
//! scrim with the theme picker (RL-2 §P-3, §F-6). The standalone has its Settings dialog.

use iced::widget::{button, center, column, container, opaque, row, stack, text, tooltip};
use iced::{Alignment, Element, Length};

use crate::components::dialogs::common::dialog_title_row;
use crate::components::widgets::common::styled_pick_list;
use crate::font::{Icon, icon};
use crate::messages::Message;
use crate::theme::{self, ColorTheme, GUTTER, ICON_CELL, SPACE_L, SPACE_M, SPACE_S, SPACE_XS};
use crate::tr;

/// The narrow sheet width (H-13: sheets are 640 / 480 / 360).
pub const SHEET_WIDTH: f32 = 360.0;
/// The sheet's label column (P-3; H-13's pane label column).
const LABEL_COLUMN: f32 = 96.0;
/// The ⚙ glyph size (P-3).
const GEAR_SIZE: f32 = 22.0;

/// The ⚙ that opens the sheet: a 22 × 22 cell with a "Settings" tooltip.
pub fn glyph<'a>() -> Element<'a, Message> {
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
    .on_press(Message::OpenSettingsSheet);
    tooltip(
        cell,
        container(text(tr!(settings)).size(theme::TYPE_META))
            .padding([SPACE_XS, SPACE_S])
            .style(theme::panel),
        tooltip::Position::Bottom,
    )
    .into()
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
