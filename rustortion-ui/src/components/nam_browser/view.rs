//! The NAM tab: every model in a list on the left, the selected NAM stage on the right (N-1).

use std::path::PathBuf;

use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{Space, button, column, container, row, scrollable, text, text_input, tooltip};
use iced::{Alignment, Background, Element, Length, Padding, Theme};

use rustortion_core::nam::registry;

use super::NamBrowser;
use super::pane::stage_pane;
use super::selection::{PaneState, pane_state};
use super::status::model_status;
use super::tree::{ListRow, model_tree, visible_rows};
use crate::components::widgets::common::{TEXT_BUTTON_PADDING, icon_button, tip};
use crate::font::EMBEDDED_FONT;
use crate::messages::{Message, NamTabMessage};
use crate::stages::StageConfig;
use crate::theme::{
    self, FIELD_HEIGHT, GLYPH_SIZE, GUTTER, HEADER_HEIGHT, Palette, RAIL_GAP, RAIL_WIDTH,
    ROW_PITCH, SPACE_M, SPACE_XS, TYPE_BODY, TYPE_META,
};
use crate::tr;

/// The filter field's id, so the undo keys can tell it has focus (UN-1).
pub const FILTER_ID: &str = "nam-filter";

/// The two panes share the row 9 : 11, a gutter apart, with no rule between (N-1).
pub(super) const LIST_PORTION: u16 = 9;
pub(super) const STAGE_PORTION: u16 = 11;
pub(super) const PANE_GAP: f32 = GUTTER;

/// iced's default line height, as a factor of the text size.
pub(super) const LINE_HEIGHT: f32 = 1.3;
/// Folder caret cell, and the indent per folder level, so models sit under their folder's name.
const INDENT_PER_LEVEL: f32 = 18.0;
/// Vertical padding that puts a one-line row on the 22 px pitch (N-3).
const LIST_ROW_PAD_Y: f32 = (ROW_PITCH - TYPE_BODY * LINE_HEIGHT) / 2.0;
/// Vertical padding that makes the filter field 22 px.
const FIELD_PAD_Y: f32 = (FIELD_HEIGHT - TYPE_BODY * LINE_HEIGHT) / 2.0;
/// Gap between a model's name and its rate (the mockup's 8 px).
const RATE_GAP: f32 = 8.0;

#[allow(clippy::struct_excessive_bools)]
pub struct NamViewContext<'a> {
    pub stages: &'a [StageConfig],
    pub device_sample_rate: u32,
    pub oversampling: u32,
    pub models_dir: Option<PathBuf>,
    pub ir_bypassed: bool,
    /// The chain is at `DEFAULT_CHAIN_CAPACITY`.
    pub chain_full: bool,
    // RL-4b: what the stage unit's neighbours line and rate notice say (NU-4, RM-2, RM-3).
    /// HP or LP is on: the first stage comes after Input Filters.
    pub input_filters_on: bool,
    pub pitch_semitones: i32,
    /// An IR is chosen (not `NoneSelected`).
    pub ir_selected: bool,
    /// What ⚙ sends in this host: the rate notice's `Open Settings`.
    pub open_settings: Message,
    /// The plugin: the host owns the sample rate, so the fix names the host, not Settings.
    pub host_owns_rate: bool,
}

impl NamViewContext<'_> {
    /// Device rate × oversampling: the rate stages are built at.
    pub(super) const fn engine_sample_rate(&self) -> u32 {
        self.device_sample_rate * self.oversampling
    }
}

impl NamBrowser {
    pub fn view<'a>(&'a self, ctx: &NamViewContext<'a>) -> Element<'a, Message> {
        let pane = pane_state(ctx.stages, self.focus, |k| registry::get(k).is_some());
        row![
            container(self.list_pane(ctx, &pane))
                .width(Length::FillPortion(LIST_PORTION))
                .height(Length::Fill),
            container(stage_pane(ctx, &pane))
                .width(Length::FillPortion(STAGE_PORTION))
                .height(Length::Fill),
        ]
        .spacing(PANE_GAP)
        .height(Length::Fill)
        .into()
    }

    fn list_pane<'a>(&'a self, ctx: &NamViewContext<'a>, pane: &PaneState) -> Element<'a, Message> {
        let catalog = registry::catalog();
        let dir = ctx.models_dir.as_ref().map(|p| p.display().to_string());

        let input = text_input(tr!(nam_filter_placeholder), &self.filter)
            .id(FILTER_ID)
            .on_input(|f| Message::Nam(NamTabMessage::FilterChanged(f)))
            .padding([FIELD_PAD_Y, SPACE_M])
            .style(theme::text_input)
            // A no-op resend: without `on_submit` the field lets Enter through to the hotkeys.
            .on_submit(Message::Nam(NamTabMessage::FilterChanged(
                self.filter.clone(),
            )));
        // Clearing must not need the keyboard, which some plugin hosts swallow.
        let clear = (!self.filter.is_empty()).then(|| {
            icon_button(
                "×",
                Some(Message::Nam(NamTabMessage::FilterChanged(String::new()))),
                theme::remove_button,
            )
        });
        // Always a row, so the input keeps its focus when the button appears. 24 px tall, so
        // the field lines up with the stage's band (N-2).
        let filter = row![input, clear]
            .spacing(theme::SPACE_XXS)
            .height(HEADER_HEIGHT)
            .align_y(Alignment::Center);

        let list = if catalog.is_empty() {
            empty_folder_hint(dir.as_deref())
        } else {
            let loaded = loaded_key(pane);
            let clickable = models_clickable(ctx.chain_full, pane);
            let rows = visible_rows(
                &model_tree(&catalog),
                &self.filter,
                &self.open_folders,
                loaded,
            )
            .into_iter()
            .map(|r| list_row(r, loaded, ctx.engine_sample_rate(), clickable));
            scrollable(column(rows).width(Length::Fill))
                .direction(theme::scrollbar(SPACE_XS))
                .style(theme::scrollable)
                .height(Length::Fill)
                .into()
        };

        column![filter, list, list_footer(dir.as_deref(), catalog.len())]
            .spacing(SPACE_M)
            .height(Length::Fill)
            .into()
    }
}

/// The model the selected NAM stage names, whether or not it is registered.
fn loaded_key(pane: &PaneState) -> Option<&str> {
    match pane {
        PaneState::Loaded { key, .. } | PaneState::Missing { key, .. } => Some(key),
        PaneState::NoStage | PaneState::Empty { .. } => None,
    }
}

/// A click adds a NAM stage when there is none; with the chain full there is no room (N-8).
fn models_clickable(chain_full: bool, pane: &PaneState) -> bool {
    !(chain_full && *pane == PaneState::NoStage)
}

/// A list row's rate marker: the model's rate when a stage holding it would mismatch (SG-13).
pub(super) const fn list_marker(model_hz: u32, engine_hz: u32) -> Option<u32> {
    model_status(Some(model_hz), engine_hz).mismatch_rate()
}

// --- Left pane ---

/// Where a row's first glyph starts inside the row: past the loaded mark, then one caret
/// cell per folder level (N-3: folder caret 30, its name 48, a model 30 + 18 per depth).
fn row_inset(depth: usize) -> f32 {
    (depth as f32).mul_add(INDENT_PER_LEVEL, RAIL_WIDTH + RAIL_GAP)
}

fn empty_folder_hint<'a>(dir: Option<&str>) -> Element<'a, Message> {
    container(
        column![
            text(tr!(nam_empty_folder_hint)).wrapping(Wrapping::WordOrGlyph),
            text(dir.unwrap_or("—").to_owned())
                .style(theme::text_title)
                .wrapping(Wrapping::WordOrGlyph),
        ]
        .spacing(theme::SPACE_XXS),
    )
    .padding(Padding {
        left: RAIL_WIDTH + RAIL_GAP,
        ..Padding::ZERO
    })
    .height(Length::Fill)
    .into()
}

fn list_footer<'a>(dir: Option<&str>, count: usize) -> Element<'a, Message> {
    let summary = format!("{} · {count} {}", dir.unwrap_or("—"), tr!(nam_models_count));
    let word = |label: &'a str, message: Option<Message>| {
        button(text(label))
            .padding(TEXT_BUTTON_PADDING)
            .style(theme::text_button)
            .on_press_maybe(message)
    };
    let text_edge = RAIL_WIDTH + RAIL_GAP;
    let from = |left: f32| Padding {
        left,
        ..Padding::ZERO
    };
    // The summary gets its own line: beside the buttons a long path wraps glyph by glyph.
    // Both start on the text edge; a word's padding overhangs it.
    column![
        container(
            text(summary)
                .size(TYPE_META)
                .style(theme::text_meta)
                .wrapping(Wrapping::WordOrGlyph)
                .width(Length::Fill)
        )
        .padding(from(text_edge)),
        row![
            // With no directory there is nothing to open, so the button renders disabled.
            tip(
                word(
                    tr!(nam_open_folder),
                    dir.is_some()
                        .then_some(Message::Nam(NamTabMessage::OpenFolder)),
                ),
                tr!(nam_open_folder_tip),
                tooltip::Position::Top,
            ),
            tip(
                word(
                    tr!(nam_rescan_models),
                    Some(Message::Nam(NamTabMessage::Rescan))
                ),
                tr!(nam_rescan_tip),
                tooltip::Position::Top,
            ),
        ]
        .padding(from(text_edge - TEXT_BUTTON_PADDING[1])),
    ]
    .spacing(theme::SPACE_XXS)
    .into()
}

fn list_row<'a>(
    row_data: ListRow,
    loaded: Option<&str>,
    engine_rate: u32,
    models_clickable: bool,
) -> Element<'a, Message> {
    match row_data {
        ListRow::Folder {
            depth,
            label,
            path,
            open,
        } => folder_row(depth, label, path, open),
        ListRow::Model {
            depth,
            label,
            key,
            folder,
            rate_hz,
        } => {
            let is_loaded = loaded == Some(key.as_str());
            let on_press =
                models_clickable.then_some(Message::Nam(NamTabMessage::ModelClicked(key)));
            model_row(
                depth,
                label,
                folder,
                list_marker(rate_hz, engine_rate),
                is_loaded,
                on_press,
            )
        }
    }
}

/// ⌄ open, › closed, in Inter (not the icon font's ▾ ▸).
const fn folder_glyph(open: bool) -> &'static str {
    if open { "\u{2304}" } else { "\u{203a}" }
}

fn folder_row<'a>(depth: usize, label: String, path: String, open: bool) -> Element<'a, Message> {
    let caret = text(folder_glyph(open))
        .font(EMBEDDED_FONT)
        .size(GLYPH_SIZE)
        // The body line, so the glyph sits on the name's first line.
        .line_height(LineHeight::Absolute((TYPE_BODY * LINE_HEIGHT).into()))
        .style(theme::text_meta)
        .width(INDENT_PER_LEVEL);
    list_button(
        row![
            caret,
            text(label)
                .wrapping(Wrapping::WordOrGlyph)
                .width(Length::Fill),
        ],
        depth,
        false,
    )
    .on_press(Message::Nam(NamTabMessage::FolderToggled(path)))
    .into()
}

/// `mismatch_rate` is the model's rate when it differs from the engine's (N-5).
fn model_row<'a>(
    depth: usize,
    label: String,
    folder: Option<String>,
    mismatch_rate: Option<u32>,
    is_loaded: bool,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    let mut label = text(label)
        .wrapping(Wrapping::WordOrGlyph)
        .width(Length::Fill);
    if mismatch_rate.is_some() {
        label = label.style(theme::text_meta);
    }
    // The rate sits on the name's line, below the folder line a filtered row adds.
    let mut name_line = row![label].spacing(RATE_GAP);
    if let Some(rate_hz) = mismatch_rate {
        name_line = name_line.push(tip(
            text(format_khz(rate_hz))
                .style(theme::text_warning)
                .wrapping(Wrapping::None),
            tr!(nam_rate_mismatch_tooltip),
            tooltip::Position::Left,
        ));
    }
    let mut content = column![];
    if let Some(folder) = folder {
        content = content.push(
            text(folder)
                .size(TYPE_META)
                .style(theme::text_meta)
                .wrapping(Wrapping::WordOrGlyph),
        );
    }

    list_button(content.push(name_line), depth, is_loaded)
        .on_press_maybe(on_press)
        .into()
}

/// A flat, full-width list row: the 3 px loaded mark, then `content` indented by depth.
fn list_button<'a>(
    content: impl Into<Element<'a, Message>>,
    depth: usize,
    is_loaded: bool,
) -> button::Button<'a, Message> {
    // Fixed width, fill height: flex sizes it once the row's height is known.
    let mark = container(Space::new())
        .width(RAIL_WIDTH)
        .height(Length::Fill)
        .style(move |t| {
            if is_loaded {
                theme::rail_on(t)
            } else {
                container::Style::default()
            }
        });
    let body = container(content).width(Length::Fill).padding(Padding {
        top: LIST_ROW_PAD_Y,
        right: SPACE_M,
        bottom: LIST_ROW_PAD_Y,
        left: row_inset(depth) - RAIL_WIDTH,
    });
    button(row![mark, body].height(Length::Shrink))
        .width(Length::Fill)
        .padding(0)
        .style(move |t, status| list_row_style(t, status, is_loaded))
}

/// Flat at rest, so the rows read as one list. Hover is the field colour; the loaded row
/// sits on the band colour with its name in the title colour (N-3, N-4). Disabled is a
/// model row that cannot load because the chain is full: no hover.
fn list_row_style(theme: &Theme, status: button::Status, is_loaded: bool) -> button::Style {
    let p = Palette::of(theme);
    let background = match status {
        button::Status::Hovered => Some(p.field),
        button::Status::Pressed => Some(p.raised),
        button::Status::Active | button::Status::Disabled => is_loaded.then_some(p.band),
    };
    button::Style {
        background: background.map(Background::Color),
        text_color: if is_loaded { p.title } else { p.text },
        ..button::Style::default()
    }
}

/// `44100` → "44.1 kHz", `48000` → "48 kHz". Integer maths, so nothing rounds.
pub(super) fn format_khz(rate_hz: u32) -> String {
    let (whole, frac) = (rate_hz / 1000, rate_hz % 1000);
    if frac == 0 {
        format!("{whole} kHz")
    } else {
        let frac = format!("{frac:03}");
        format!("{whole}.{} kHz", frac.trim_end_matches('0'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{RAIL, TOKYO_NIGHT};

    #[test]
    fn rates_are_shown_in_khz_without_trailing_zeros() {
        assert_eq!(format_khz(44_100), "44.1 kHz");
        assert_eq!(format_khz(48_000), "48 kHz");
        assert_eq!(format_khz(96_000), "96 kHz");
        assert_eq!(format_khz(88_200), "88.2 kHz");
    }

    #[test]
    fn panes_split_9_to_11_a_gutter_apart() {
        // N-1: at 800 the list is 20–353 and the stage 373–780; at 900, 20–398 and 418–880.
        let edges = |window: f32| {
            let (left, right) = (GUTTER, window - GUTTER);
            let share = (right - left - PANE_GAP) / f32::from(LIST_PORTION + STAGE_PORTION);
            let list_end = share.mul_add(f32::from(LIST_PORTION), left);
            (list_end, list_end + PANE_GAP)
        };
        assert_eq!(edges(800.0), (353.0, 373.0));
        assert_eq!(edges(900.0), (398.0, 418.0));
    }

    #[test]
    fn list_rows_sit_on_the_folder_grid() {
        // N-3, from the list edge at 20: folder caret 30, folder name 48, model 30 + 18 per depth.
        assert!((GUTTER + row_inset(0) - 30.0).abs() < f32::EPSILON);
        assert!((GUTTER + row_inset(0) + INDENT_PER_LEVEL - 48.0).abs() < f32::EPSILON);
        assert!((GUTTER + row_inset(1) - 48.0).abs() < f32::EPSILON);
        assert!((GUTTER + row_inset(2) - 66.0).abs() < f32::EPSILON);
    }

    #[test]
    fn list_rows_are_on_a_22_px_pitch_and_the_field_is_22() {
        // N-3 and N-2.
        assert!((2.0f32.mul_add(LIST_ROW_PAD_Y, TYPE_BODY * LINE_HEIGHT) - 22.0).abs() < 1e-4);
        assert!((2.0f32.mul_add(FIELD_PAD_Y, TYPE_BODY * LINE_HEIGHT) - 22.0).abs() < 1e-4);
    }

    #[test]
    fn folder_glyphs_are_the_inter_chevrons() {
        assert_eq!(folder_glyph(true), "⌄");
        assert_eq!(folder_glyph(false), "›");
    }

    #[test]
    fn the_loaded_row_is_on_the_band_and_hover_is_the_field() {
        use button::Status::{Active, Disabled, Hovered};
        for (c, p) in [
            (crate::theme::ColorTheme::Rail, RAIL),
            (crate::theme::ColorTheme::TokyoNight, TOKYO_NIGHT),
        ] {
            let t = c.theme();
            let bg = |s, loaded| list_row_style(&t, s, loaded).background;
            assert_eq!(bg(Active, true), Some(Background::Color(p.band)));
            assert_eq!(bg(Active, false), None);
            assert_eq!(bg(Hovered, false), Some(Background::Color(p.field)));
            // Chain full: rows cannot be clicked, so they show no hover.
            assert_eq!(bg(Disabled, false), None);
            assert_eq!(list_row_style(&t, Active, true).text_color, p.title);
            assert_eq!(list_row_style(&t, Active, false).text_color, p.text);
        }
    }

    #[test]
    fn rows_only_stop_taking_clicks_when_a_click_would_need_room() {
        assert!(!models_clickable(true, &PaneState::NoStage));
        assert!(models_clickable(false, &PaneState::NoStage));
        // A click replaces the selected stage's model, which needs no room.
        assert!(models_clickable(true, &PaneState::Empty { idx: 0 }));
    }

    #[test]
    fn no_rate_marker_while_the_engine_rate_is_unknown() {
        assert_eq!(list_marker(44_100, 48_000), Some(44_100));
        assert_eq!(list_marker(44_100, 0), None);
        assert_eq!(list_marker(48_000, 48_000), None);
    }
}
