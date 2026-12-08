//! The plugin's ⚙ settings sheet (RL-3 §PL); the standalone's ⚙ opens its Settings dialog.
//!
//! 480 px: General (Language, Theme, Zoom), then Engine (oversampling and its NAM note).

use iced::widget::{Space, button, row, text, tooltip};
use iced::{Alignment, Element, Length};

use crate::components::dialogs::common::{self, SECTION_GAP, Sheet, field_pick_list};
use crate::components::dialogs::settings::{
    FACTOR_PICK_WIDTH, NOTE_HEIGHT, NamNote, OVERSAMPLING_FACTORS, nam_note, nam_note_row,
    rate_meta, zoom_field,
};
use crate::components::nam_browser::status::registry_rate;
use crate::components::widgets::common::tip;
use crate::font::{Icon, icon};
use crate::i18n::{self, LANGUAGES};
use crate::messages::Message;
use crate::stages::StageConfig;
use crate::theme::{self, ColorTheme, ICON_CELL, LABEL_COLUMN, ROW_GAP, SPACE_M};
use crate::tr;
use crate::zoom::{UiZoom, ZoomState};

/// The plugin sheet's width (PL-1; H-13: sheets are 640 / 480 / 360).
pub const SHEET_WIDTH: f32 = 480.0;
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

/// What the sheet shows, taken from the app each frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SheetView {
    pub theme: ColorTheme,
    /// The chosen zoom; the plugin never draws a smaller one, so the row has no note (C8b).
    pub zoom: UiZoom,
    pub oversampling_factor: u32,
    /// The host's rate; 0 before the host activates the plugin.
    pub sample_rate: u32,
    pub nam_note: Option<NamNote>,
}

impl SheetView {
    /// The view for `stages`, with the NAM note against the registry's model rates.
    pub fn of(
        stages: &[StageConfig],
        theme: ColorTheme,
        zoom: UiZoom,
        oversampling_factor: u32,
        sample_rate: u32,
    ) -> Self {
        let engine_rate = sample_rate.saturating_mul(oversampling_factor);
        Self {
            theme,
            zoom,
            oversampling_factor,
            sample_rate,
            nam_note: nam_note(stages, engine_rate, &registry_rate),
        }
    }
}

/// The sheet: title and `close`, General (Language, Theme, Zoom), then Engine (PL-1 … PL-3).
pub fn sheet<'a>(view: SheetView, close: Message) -> Element<'a, Message> {
    let factor = view.oversampling_factor;
    let oversampling = row![
        field_pick_list(
            OVERSAMPLING_FACTORS.to_vec(),
            Some(factor),
            Message::OversamplingChanged,
        )
        .width(FACTOR_PICK_WIDTH),
        Space::new().width(SPACE_M),
        text(rate_meta(factor, view.sample_rate)).style(theme::text_meta),
    ]
    .align_y(Alignment::Center);

    let sheet = Sheet::new(SHEET_WIDTH, tr!(settings), close)
        .label_column(LABEL_COLUMN)
        .band(tr!(general_section), None)
        .row(
            tr!(language),
            field_pick_list(
                LANGUAGES.to_vec(),
                Some(i18n::get_language()),
                Message::LanguageChanged,
            ),
        )
        .gap(ROW_GAP)
        .row(
            tr!(theme),
            field_pick_list(
                ColorTheme::ALL.to_vec(),
                Some(view.theme),
                Message::ThemeChanged,
            ),
        )
        .gap(ROW_GAP)
        .row(tr!(ui_zoom), zoom_field(ZoomState::new(view.zoom)))
        .gap(SECTION_GAP)
        .band(tr!(engine_section), None)
        .row(tr!(oversampling_factor), oversampling);
    let sheet = match view.nam_note {
        Some(note) => sheet
            .gap(ROW_GAP)
            .part(nam_note_row(note, LABEL_COLUMN), NOTE_HEIGHT),
        None => sheet,
    };
    sheet.into_element()
}

/// `main` under the scrim with the sheet centred on it; a scrim click sends `close`, as Esc
/// does (SE-9a).
pub fn over<'a>(
    main: impl Into<Element<'a, Message>>,
    view: SheetView,
    close: Message,
) -> Element<'a, Message> {
    common::over(main, sheet(view, close.clone()), close)
}
