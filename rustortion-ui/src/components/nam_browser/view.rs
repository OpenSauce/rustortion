//! The NAM tab: every model in a list on the left, the selected NAM stage on the right (N-1).

use std::path::PathBuf;

use iced::widget::text::{Span, Wrapping};
use iced::widget::{
    Space, button, column, container, rich_text, row, scrollable, span, text, text_input, tooltip,
};
use iced::{Alignment, Background, Border, Element, Font, Length, Padding, Theme, border};

use rustortion_core::nam::registry;

use super::look::text_body;
use super::pane::stage_pane;
use super::selection::{PaneState, pane_state};
use super::status::model_status;
use super::tree::{ListRow, ir_tree, model_tree, visible_rows};
use super::{ListMode, NamBrowser};
use crate::backend::NamCatalog;
use crate::components::ir_cabinet_control::IrCabinetControl;
use crate::components::widgets::common::{TEXT_BUTTON_PADDING, caret, icon_button, tip};
use crate::font::{EMBEDDED_FONT, HEAD_FONT};
use crate::i18n::{Translations, translations};
use crate::messages::{Message, NamTabMessage};
use crate::stages::StageConfig;
use crate::theme::{
    self, FIELD_HEIGHT, GUTTER, HEADER_HEIGHT, Palette, RADIUS, RAIL_GAP, RAIL_WIDTH, ROW_PITCH,
    SPACE_M, SPACE_S, SPACE_XS, TYPE_BODY, TYPE_HEAD, TYPE_META,
};
use crate::tr;

/// The filter field's id, so the undo keys can tell it has focus (UN-1).
pub const FILTER_ID: &str = "nam-filter";

/// The rows' scrollable, one id for both modes: the app puts its offset back (LM-1, LM-2).
pub const LIST_SCROLL_ID: &str = "nam-list";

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
    /// The folder IR files go in, for the IRs footer (N-1).
    pub ir_dir: Option<PathBuf>,
    pub ir_bypassed: bool,
    /// The chain is at `DEFAULT_CHAIN_CAPACITY`.
    pub chain_full: bool,
    // What the stage unit's neighbours line and rate notice say (NU-4, RM-2, RM-3).
    /// HP or LP is on: the first stage comes after Input Filters.
    pub input_filters_on: bool,
    pub pitch_semitones: i32,
    /// What ⚙ sends in this host: the rate notice's `Open Settings`.
    pub open_settings: Message,
    /// The plugin: the host owns the sample rate, so the fix names the host, not Settings.
    pub host_owns_rate: bool,
    // The IRs list mode (LS-4).
    /// The IR folder's names, as the cabinet's pick list holds them.
    pub irs: &'a [String],
    /// The cabinet's IR, whether or not it is in `irs`.
    pub selected_ir: Option<String>,
    /// The rig's one cabinet, drawn again as the Cabinet IR unit (CB-1).
    pub cabinet: &'a IrCabinetControl,
    /// Where a clicked model's stage lands with no NAM stage (`nam_insert_index`, NU-9).
    pub nam_insert_at: usize,
    /// The backend's word on the model catalog: the list's place and the stage line follow
    /// it, never the registry (NE-1).
    pub catalog: NamCatalog,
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
            container(stage_pane(ctx, &pane, self.mode))
                .width(Length::FillPortion(STAGE_PORTION))
                .height(Length::Fill),
        ]
        .spacing(PANE_GAP)
        .height(Length::Fill)
        .into()
    }

    fn list_pane<'a>(&'a self, ctx: &NamViewContext<'a>, pane: &PaneState) -> Element<'a, Message> {
        let filter_text = self.filter();
        let placeholder = match self.mode {
            ListMode::Models => tr!(nam_filter_placeholder),
            ListMode::Irs => tr!(ir_filter_placeholder),
        };
        // One field for both modes, so the undo keys' focus check keeps finding it (UN-1).
        let input = text_input(placeholder, filter_text)
            .id(FILTER_ID)
            .on_input(|f| Message::Nam(NamTabMessage::FilterChanged(f)))
            .padding([FIELD_PAD_Y, SPACE_M])
            .style(theme::text_input)
            // A no-op resend: without `on_submit` the field lets Enter through to the hotkeys.
            .on_submit(Message::Nam(NamTabMessage::FilterChanged(
                filter_text.to_owned(),
            )));
        // Clearing must not need the keyboard, which some plugin hosts swallow.
        let clear = (!filter_text.is_empty()).then(|| {
            icon_button(
                "×",
                Some(Message::Nam(NamTabMessage::FilterChanged(String::new()))),
                theme::remove_button,
            )
        });
        // Always a row, so the input keeps its focus when the button appears. 24 px tall, so
        // the field lines up with the stage's band (N-2); the mode switch 6 px past it (LS-1).
        let toolbar = row![
            row![input, clear]
                .spacing(theme::SPACE_XXS)
                .width(Length::Fill)
                .align_y(Alignment::Center),
            mode_switch(self.mode),
        ]
        .spacing(SPACE_S)
        .height(HEADER_HEIGHT)
        .align_y(Alignment::Center);

        let place = list_place(self.mode, ctx.catalog);
        // Read once per frame, and only where the rows or the count are models.
        let models = match self.mode {
            ListMode::Models => registry::catalog(),
            ListMode::Irs => Vec::new(),
        };
        let list = match place {
            ListPlace::HowTo => {
                let dir = ctx.models_dir.as_ref().map(|p| p.display().to_string());
                how_to_block(how_to_steps(dir.as_deref(), translations()))
            }
            ListPlace::NotScanned => list_note(tr!(nam_not_scanned)),
            ListPlace::Irs if ctx.irs.is_empty() => list_note(tr!(ir_empty_hint)),
            ListPlace::Models | ListPlace::Irs => {
                lines_view(self.mode, self.lines(&ListSource::of(ctx, pane, &models)))
            }
        };
        let footer = place
            .has_footer()
            .then(|| list_footer(self.footer_spec(ctx, models.len())));

        column![toolbar, list, footer]
            .spacing(SPACE_M)
            .height(Length::Fill)
            .into()
    }

    /// The open mode's footer: its folder and count, and what its two words send (LS-6).
    /// `model_count` is the registry's size, read only in Models mode.
    pub(crate) fn footer_spec(&self, ctx: &NamViewContext<'_>, model_count: usize) -> FooterSpec {
        let shown = |dir: &Option<PathBuf>| dir.as_ref().map(|p| p.display().to_string());
        match self.mode {
            ListMode::Models => FooterSpec::models(
                shown(&ctx.models_dir).as_deref(),
                model_count,
                translations(),
            ),
            ListMode::Irs => {
                FooterSpec::irs(shown(&ctx.ir_dir).as_deref(), ctx.irs.len(), translations())
            }
        }
    }

    /// The labels of the IRs rows `ctx` marks, as `view` builds them (the scene tests' check).
    #[cfg(all(test, feature = "render"))]
    pub(crate) fn marked_ir_rows(&self, ctx: &NamViewContext<'_>) -> Vec<String> {
        let pane = pane_state(ctx.stages, self.focus, |k| registry::get(k).is_some());
        self.lines(&ListSource::of(ctx, &pane, &[]))
            .into_iter()
            .filter_map(|line| match line {
                Line::Leaf(leaf) if leaf.loaded => Some(leaf.label),
                _ => None,
            })
            .collect()
    }

    /// The open mode's rows as data: what each says and sends.
    fn lines(&self, src: &ListSource<'_>) -> Vec<Line> {
        let list = self.list();
        match self.mode {
            ListMode::Models => {
                let loaded = loaded_key(src.pane);
                let clickable = models_clickable(src.chain_full, src.pane);
                visible_rows(
                    &model_tree(src.catalog),
                    &list.filter,
                    &list.open_folders,
                    loaded,
                )
                .into_iter()
                .map(|row| match row {
                    ListRow::Folder {
                        depth,
                        label,
                        path,
                        open,
                    } => Line::Folder {
                        depth,
                        label,
                        path,
                        open,
                    },
                    ListRow::Model {
                        depth,
                        label,
                        key,
                        folder,
                        rate_hz,
                    } => Line::Leaf(Leaf {
                        depth,
                        label,
                        folder,
                        marker: list_marker(rate_hz, src.engine_hz),
                        loaded: loaded == Some(key.as_str()),
                        on_press: clickable
                            .then_some(Message::Nam(NamTabMessage::ModelClicked(key))),
                    }),
                })
                .collect()
            }
            // Picking an IR needs no NAM stage and no room in the chain (LS-4).
            ListMode::Irs => visible_rows(
                &ir_tree(src.irs),
                &list.filter,
                &list.open_folders,
                src.selected_ir,
            )
            .into_iter()
            .map(|row| match row {
                ListRow::Folder {
                    depth,
                    label,
                    path,
                    open,
                } => Line::Folder {
                    depth,
                    label,
                    path,
                    open,
                },
                ListRow::Model {
                    depth,
                    label,
                    key,
                    folder,
                    rate_hz: (),
                } => {
                    let selected = src.selected_ir == Some(key.as_str());
                    Line::Leaf(Leaf {
                        depth,
                        label,
                        folder,
                        marker: None,
                        loaded: selected,
                        on_press: (!selected).then_some(Message::IrSelected(key)),
                    })
                }
            })
            .collect(),
        }
    }
}

/// What the list's rows are built from, beyond the browser's own state.
struct ListSource<'s> {
    catalog: &'s [(String, u32)],
    irs: &'s [String],
    selected_ir: Option<&'s str>,
    pane: &'s PaneState,
    chain_full: bool,
    engine_hz: u32,
}

impl<'s> ListSource<'s> {
    fn of(ctx: &'s NamViewContext<'_>, pane: &'s PaneState, catalog: &'s [(String, u32)]) -> Self {
        Self {
            catalog,
            irs: ctx.irs,
            selected_ir: ctx.selected_ir.as_deref(),
            pane,
            chain_full: ctx.chain_full,
            engine_hz: ctx.engine_sample_rate(),
        }
    }
}

/// A list row as data, before it is drawn.
#[derive(Debug)]
enum Line {
    Folder {
        depth: usize,
        label: String,
        path: String,
        open: bool,
    },
    Leaf(Leaf),
}

/// A model or IR row: `marker` is a model's mismatching rate, `loaded` the 3 px mark.
#[derive(Debug)]
struct Leaf {
    depth: usize,
    label: String,
    folder: Option<String>,
    marker: Option<u32>,
    loaded: bool,
    on_press: Option<Message>,
}

fn lines_view<'a>(mode: ListMode, lines: Vec<Line>) -> Element<'a, Message> {
    let rows = lines.into_iter().map(|line| match line {
        Line::Folder {
            depth,
            label,
            path,
            open,
        } => folder_row(depth, label, path, open),
        Line::Leaf(leaf) => leaf_row(leaf),
    });
    scrollable(column(rows).width(Length::Fill))
        .id(LIST_SCROLL_ID)
        // The player's own scrolling; a report after a mode switch still names its list.
        .on_scroll(move |v| Message::Nam(NamTabMessage::ListScrolled(mode, v.absolute_offset().y)))
        .direction(theme::scrollbar(SPACE_XS))
        .style(theme::scrollable)
        .height(Length::Fill)
        .into()
}

/// Horizontal padding of a mode switch part (LS-1).
const SWITCH_PAD_X: f32 = 9.0;

/// `Models | IRs`: two parts in one 22 px field; the open part is raised (LS-1, F-4).
fn mode_switch<'a>(open: ListMode) -> Element<'a, Message> {
    let part = |mode: ListMode, label: &'a str, radius: border::Radius| {
        let is_open = mode == open;
        button(text(label).size(TYPE_BODY))
            .padding([FIELD_PAD_Y, SWITCH_PAD_X])
            .height(FIELD_HEIGHT)
            .on_press_maybe((!is_open).then_some(Message::Nam(NamTabMessage::ListModeChosen(mode))))
            .style(move |t, status| mode_part_style(t, status, is_open, radius))
    };
    container(row![
        part(ListMode::Models, tr!(list_models), border::left(RADIUS)),
        part(ListMode::Irs, tr!(list_irs), border::right(RADIUS)),
    ])
    .clip(true)
    .into()
}

/// The open part: raised, title colour. The other: field, label, text colour under the pointer.
fn mode_part_style(
    theme: &Theme,
    status: button::Status,
    is_open: bool,
    radius: border::Radius,
) -> button::Style {
    let p = Palette::of(theme);
    let (background, text_color) = if is_open {
        (p.raised, p.title)
    } else {
        match status {
            button::Status::Hovered | button::Status::Pressed => (p.field, p.text),
            button::Status::Active | button::Status::Disabled => (p.field, p.label),
        }
    };
    button::Style {
        background: Some(Background::Color(background)),
        text_color,
        border: Border {
            radius,
            ..Border::default()
        },
        ..button::Style::default()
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

/// What the list's place holds (NE-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListPlace {
    /// A scanned folder with no model: the how-to block.
    HowTo,
    /// The folder is not read yet: one line saying so.
    NotScanned,
    Models,
    Irs,
}

impl ListPlace {
    /// The how-to block holds the path and both actions itself, so it has no footer (NE-16).
    const fn has_footer(self) -> bool {
        !matches!(self, Self::HowTo)
    }
}

/// The IRs list never depends on the model catalog (NE-27).
const fn list_place(mode: ListMode, catalog: NamCatalog) -> ListPlace {
    match (mode, catalog) {
        (ListMode::Irs, _) => ListPlace::Irs,
        (ListMode::Models, NamCatalog::Empty) => ListPlace::HowTo,
        (ListMode::Models, NamCatalog::NotScanned) => ListPlace::NotScanned,
        (ListMode::Models, NamCatalog::Listed) => ListPlace::Models,
    }
}

/// The link's label: the host it opens, the same in every language (NE-12).
const LINK_HOST: &str = "tone3000.com";

/// What a step's action word shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordLabel {
    /// [`LINK_HOST`] underlined, then ↗: it leaves the app.
    Link,
    Plain(&'static str),
}

/// One step of the how-to block as data (NE-4): its sentence, what it needs, its action word.
#[derive(Debug, Clone)]
struct Step {
    sentence: &'static str,
    /// The models folder, under the step that names it.
    path: Option<String>,
    word: WordLabel,
    tip: &'static str,
    /// `None` draws the word disabled.
    on_press: Option<NamTabMessage>,
}

/// Get models, put them in `dir`, rescan (NE-5…NE-7). With no folder known there is no
/// path line and nothing to open (NE-24).
fn how_to_steps(dir: Option<&str>, t: &Translations) -> [Step; 3] {
    [
        Step {
            sentence: t.nam_empty_step_get,
            path: None,
            word: WordLabel::Link,
            tip: t.nam_models_link_tip,
            on_press: Some(NamTabMessage::OpenModelSource),
        },
        Step {
            sentence: t.nam_empty_step_put,
            path: dir.map(str::to_owned),
            word: WordLabel::Plain(t.nam_open_folder),
            tip: t.nam_open_folder_tip,
            on_press: dir.is_some().then_some(NamTabMessage::OpenFolder),
        },
        Step {
            sentence: t.nam_empty_step_scan,
            path: None,
            word: WordLabel::Plain(t.nam_rescan_models),
            tip: t.nam_rescan_tip,
            on_press: Some(NamTabMessage::Rescan),
        },
    ]
}

/// `No models yet.` over the numbered steps, on the list's text edge and in its scrollable,
/// so a long path can never clip it (NE-2…NE-4).
fn how_to_block<'a>(steps: [Step; 3]) -> Element<'a, Message> {
    let rows = steps
        .into_iter()
        .zip(1..)
        .map(|(step, number)| step_row(number, step));
    let block = column![
        text(tr!(nam_empty_head))
            .size(TYPE_HEAD)
            .font(HEAD_FONT)
            .style(theme::text_title),
        column(rows).spacing(SPACE_S),
    ]
    .spacing(SPACE_M)
    .width(Length::Fill);
    scrollable(container(block).padding(Padding {
        top: SPACE_XS,
        right: SPACE_M,
        bottom: 0.0,
        left: RAIL_WIDTH + RAIL_GAP,
    }))
    .direction(theme::scrollbar(SPACE_XS))
    .style(theme::scrollable)
    .height(Length::Fill)
    .into()
}

/// A step: its number in the folder caret's cell, then sentence, path and word on the
/// folder-name edge; the word's box overhangs that edge by its padding (NE-4, NE-9).
fn step_row<'a>(number: u8, step: Step) -> Element<'a, Message> {
    let label: Element<'a, Message> = match step.word {
        WordLabel::Link => {
            // The arrow is Inter's in both hosts; the host name keeps the body face.
            let spans: [Span<'static, (), Font>; 2] = [
                span(LINK_HOST).underline(true),
                span(" \u{2197}").font(EMBEDDED_FONT),
            ];
            rich_text(spans)
                .size(TYPE_BODY)
                .wrapping(Wrapping::None)
                .into()
        }
        WordLabel::Plain(word) => text(word).size(TYPE_BODY).wrapping(Wrapping::None).into(),
    };
    let word = tip(
        button(label)
            .padding(TEXT_BUTTON_PADDING)
            .style(theme::confirm_button)
            .on_press_maybe(step.on_press.map(Message::Nam)),
        step.tip,
        tooltip::Position::Bottom,
    );
    let from = |left: f32| Padding {
        left,
        ..Padding::ZERO
    };
    let path = step.path.map(|path| {
        container(
            text(path)
                .size(TYPE_META)
                .style(text_body)
                .wrapping(Wrapping::WordOrGlyph),
        )
        .padding(from(INDENT_PER_LEVEL))
    });
    column![
        row![
            text(number.to_string())
                .size(TYPE_BODY)
                .style(theme::text_meta)
                .width(INDENT_PER_LEVEL),
            text(step.sentence)
                .size(TYPE_BODY)
                .style(text_body)
                .wrapping(Wrapping::Word)
                .width(Length::Fill),
        ],
        path,
        container(word).padding(from(INDENT_PER_LEVEL - TEXT_BUTTON_PADDING[1])),
    ]
    .into()
}

/// What a list footer says and sends; the Models and IRs footers differ only in this (LS-6).
#[derive(Debug, Clone)]
pub(crate) struct FooterSpec {
    /// `<folder> · <count>`, or `—` for no folder.
    pub summary: String,
    /// `None` with no folder: there is nothing to open, so the word draws disabled.
    pub open: Option<NamTabMessage>,
    pub open_label: &'static str,
    pub open_tip: &'static str,
    pub rescan: NamTabMessage,
    pub rescan_label: &'static str,
    pub rescan_tip: &'static str,
}

impl FooterSpec {
    fn models(dir: Option<&str>, count: usize, t: &Translations) -> Self {
        Self {
            summary: format!("{} · {count} {}", dir.unwrap_or("—"), t.nam_models_count),
            open: dir.is_some().then_some(NamTabMessage::OpenFolder),
            open_label: t.nam_open_folder,
            open_tip: t.nam_open_folder_tip,
            rescan: NamTabMessage::Rescan,
            rescan_label: t.nam_rescan_models,
            rescan_tip: t.nam_rescan_tip,
        }
    }

    fn irs(dir: Option<&str>, count: usize, t: &Translations) -> Self {
        Self {
            summary: format!("{} · {}", dir.unwrap_or("—"), ir_count_text(count, t)),
            open: dir.is_some().then_some(NamTabMessage::OpenIrFolder),
            open_label: t.nam_open_folder,
            open_tip: t.ir_open_folder_tip,
            rescan: NamTabMessage::RescanIrs,
            rescan_label: t.ir_rescan,
            rescan_tip: t.ir_rescan_tip,
        }
    }
}

fn list_footer<'a>(spec: FooterSpec) -> Element<'a, Message> {
    let word = |label: &'a str, message: Option<NamTabMessage>| {
        button(text(label))
            .padding(TEXT_BUTTON_PADDING)
            .style(theme::text_button)
            .on_press_maybe(message.map(Message::Nam))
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
            text(spec.summary)
                .size(TYPE_META)
                .style(theme::text_meta)
                .wrapping(Wrapping::WordOrGlyph)
                .width(Length::Fill)
        )
        .padding(from(text_edge)),
        row![
            tip(
                word(spec.open_label, spec.open),
                spec.open_tip,
                tooltip::Position::Top,
            ),
            tip(
                word(spec.rescan_label, Some(spec.rescan)),
                spec.rescan_tip,
                tooltip::Position::Top,
            ),
        ]
        .padding(from(text_edge - TEXT_BUTTON_PADDING[1])),
    ]
    .spacing(theme::SPACE_XXS)
    .into()
}

/// One meta line at the list's top, on its text edge: `No IRs found.` (LS-7), or that the
/// models folder is not read yet.
fn list_note(words: &str) -> Element<'_, Message> {
    container(
        text(words)
            .size(TYPE_BODY)
            .style(theme::text_meta)
            .wrapping(Wrapping::WordOrGlyph),
    )
    .padding(Padding {
        left: RAIL_WIDTH + RAIL_GAP,
        ..Padding::ZERO
    })
    .height(Length::Fill)
    .into()
}

/// `82 IRs` (LS-6): the count in the IRs footer's summary.
fn ir_count_text(count: usize, t: &Translations) -> String {
    format!("{count} {}", t.ir_count)
}

/// ⌄ open, › closed, in Inter (not the icon font's ▾ ▸).
const fn folder_glyph(open: bool) -> &'static str {
    if open { "\u{2304}" } else { "\u{203a}" }
}

fn folder_row<'a>(depth: usize, label: String, path: String, open: bool) -> Element<'a, Message> {
    list_button(
        row![
            caret(folder_glyph(open)).width(INDENT_PER_LEVEL),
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

/// A model or IR row. `marker` is a model's rate when it differs from the engine's (N-5).
fn leaf_row<'a>(leaf: Leaf) -> Element<'a, Message> {
    let Leaf {
        depth,
        label,
        folder,
        marker: mismatch_rate,
        loaded: is_loaded,
        on_press,
    } = leaf;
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

    fn owned(names: &[&str]) -> Vec<String> {
        names.iter().map(|&n| n.to_owned()).collect()
    }

    /// The IR names `SceneBackend` serves (`scenes/backend.rs` `SCENE_IRS`).
    const IRS: [&str; 6] = [
        "Jesterdyne/AX1500g/4x12-classic",
        "Jesterdyne/AX1500g/4x12-vintage",
        "Jesterdyne/Engl/e606-center-02",
        "Misc/Small Room 2x12",
        "Science Amplification/V30 Blend",
        "Jesterdyne/Engl/sm57-right-01.wav",
    ];

    /// `src` with no model catalog, the chain full and no NAM stage: the worst case for a press.
    fn full_chain_no_stage<'s>(irs: &'s [String], selected: Option<&'s str>) -> ListSource<'s> {
        ListSource {
            catalog: &[],
            irs,
            selected_ir: selected,
            pane: &PaneState::NoStage,
            chain_full: true,
            engine_hz: 48_000,
        }
    }

    fn irs_browser() -> NamBrowser {
        let mut browser = NamBrowser::default();
        browser.set_mode(ListMode::Irs);
        browser
    }

    fn leaves(lines: &[Line]) -> Vec<&Leaf> {
        lines
            .iter()
            .filter_map(|l| match l {
                Line::Leaf(leaf) => Some(leaf),
                Line::Folder { .. } => None,
            })
            .collect()
    }

    fn presses_ir(leaf: &Leaf, name: &str) -> bool {
        matches!(&leaf.on_press, Some(Message::IrSelected(n)) if n == name)
    }

    #[test]
    fn the_selected_ir_is_marked_its_folders_open_and_its_row_takes_no_press() {
        let irs = owned(&IRS);
        let selected = "Jesterdyne/Engl/sm57-right-01.wav";
        let lines = irs_browser().lines(&full_chain_no_stage(&irs, Some(selected)));
        let open: Vec<&str> = lines
            .iter()
            .filter_map(|l| match l {
                Line::Folder {
                    path, open: true, ..
                } => Some(path.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(open, ["Jesterdyne", "Jesterdyne/Engl"]);

        let leaves = leaves(&lines);
        let labels: Vec<&str> = leaves.iter().map(|l| l.label.as_str()).collect();
        assert_eq!(labels, ["e606-center-02", "sm57-right-01"]);
        let (other, sel) = (leaves[0], leaves[1]);
        assert!(sel.loaded && sel.on_press.is_none(), "the selected row");
        assert!(!other.loaded);
        assert!(
            presses_ir(other, "Jesterdyne/Engl/e606-center-02"),
            "pressable with the chain full and no NAM stage"
        );
        assert!(leaves.iter().all(|l| l.marker.is_none()), "no rate marker");
    }

    #[test]
    fn an_ir_row_sends_its_stored_name_with_the_wav_and_shows_it_without() {
        let irs = owned(&IRS);
        let mut browser = irs_browser();
        browser.set_filter("sm57".into());
        let lines = browser.lines(&full_chain_no_stage(&irs, Some(IRS[0])));
        let [leaf] = leaves(&lines)[..] else {
            panic!("one match")
        };
        assert_eq!(leaf.label, "sm57-right-01");
        assert_eq!(leaf.folder.as_deref(), Some("Jesterdyne/Engl"));
        assert!(presses_ir(leaf, "Jesterdyne/Engl/sm57-right-01.wav"));
    }

    #[test]
    fn a_selected_ir_not_in_the_folder_marks_no_row() {
        let irs = owned(&IRS);
        let mut browser = irs_browser();
        browser.set_filter("e".into()); // Flat: every leaf is drawn.
        let lines = browser.lines(&full_chain_no_stage(&irs, Some("Jesterdyne/Engl/gone")));
        assert!(!leaves(&lines).is_empty());
        assert!(
            leaves(&lines)
                .iter()
                .all(|l| !l.loaded && l.on_press.is_some())
        );
    }

    #[test]
    fn model_rows_still_refuse_a_press_that_needs_room() {
        // The same source in Models mode: the full chain blocks the add an IR pick never needs.
        let catalog = vec![("Scene Amps/Plexi".to_owned(), 44_100)];
        let src = ListSource {
            catalog: &catalog,
            ..full_chain_no_stage(&[], None)
        };
        let mut browser = NamBrowser::default();
        browser.set_filter("plexi".into());
        let lines = browser.lines(&src);
        let [leaf] = leaves(&lines)[..] else {
            panic!("one match")
        };
        assert!(leaf.on_press.is_none());
        assert_eq!(leaf.marker, Some(44_100), "models keep their rate marker");
    }

    #[test]
    fn the_lists_place_follows_the_mode_and_the_backends_catalog() {
        use ListMode::{Irs, Models};
        use NamCatalog::{Empty, Listed, NotScanned};
        // NE-1, and the ruling for a folder not read yet.
        assert_eq!(list_place(Models, Empty), ListPlace::HowTo);
        assert_eq!(list_place(Models, NotScanned), ListPlace::NotScanned);
        assert_eq!(list_place(Models, Listed), ListPlace::Models);
        for catalog in [Empty, NotScanned, Listed] {
            // NE-27: the IRs list and its footer never depend on the model catalog.
            assert_eq!(list_place(Irs, catalog), ListPlace::Irs, "{catalog:?}");
            assert!(list_place(Irs, catalog).has_footer(), "{catalog:?}");
        }
        // NE-16 (Q2 B): no Models footer while the block shows; as built otherwise.
        assert!(!list_place(Models, Empty).has_footer());
        assert!(list_place(Models, NotScanned).has_footer());
        assert!(list_place(Models, Listed).has_footer());
    }

    #[test]
    fn the_how_to_steps_are_get_put_and_scan_each_with_its_action() {
        let en = Translations::for_language(crate::i18n::Language::English);
        let [get, put, scan] = how_to_steps(Some("/home/player/rustortion/nam"), en);
        // NE-5: the link, the same in every language.
        assert_eq!(get.sentence, "Get .nam models from TONE3000");
        assert_eq!(get.word, WordLabel::Link);
        assert_eq!(LINK_HOST, "tone3000.com");
        assert!(matches!(get.on_press, Some(NamTabMessage::OpenModelSource)));
        assert_eq!(get.path, None);
        // NE-6: the path, then `Open Folder`.
        assert_eq!(put.sentence, "Put the files in your models folder");
        assert_eq!(put.path.as_deref(), Some("/home/player/rustortion/nam"));
        assert_eq!(put.word, WordLabel::Plain("Open Folder"));
        assert_eq!(put.tip, "Open the models folder in your file manager.");
        assert!(matches!(put.on_press, Some(NamTabMessage::OpenFolder)));
        // NE-7.
        assert_eq!(scan.sentence, "Then scan the folder");
        assert_eq!(scan.word, WordLabel::Plain("Rescan Models"));
        assert!(matches!(scan.on_press, Some(NamTabMessage::Rescan)));
        assert_eq!(scan.path, None);

        let zh = Translations::for_language(crate::i18n::Language::ZhCn);
        let [get, put, _] = how_to_steps(Some("~/nam"), zh);
        assert_eq!(get.word, WordLabel::Link, "not translated");
        assert_eq!(put.word, WordLabel::Plain("打开文件夹"));
    }

    #[test]
    fn open_folder_in_the_block_has_no_press_without_a_folder() {
        // NE-24: no path line, the word disabled; the link and the rescan are unchanged.
        let en = Translations::for_language(crate::i18n::Language::English);
        let [get, put, scan] = how_to_steps(None, en);
        assert!(put.on_press.is_none());
        assert_eq!(put.path, None);
        assert_eq!(put.word, WordLabel::Plain("Open Folder"));
        assert!(matches!(get.on_press, Some(NamTabMessage::OpenModelSource)));
        assert!(matches!(scan.on_press, Some(NamTabMessage::Rescan)));
    }

    #[test]
    fn the_irs_footer_counts_the_folder() {
        use crate::i18n::Language::{English, ZhCn};
        let (en, zh) = (
            Translations::for_language(English),
            Translations::for_language(ZhCn),
        );
        assert_eq!(ir_count_text(IRS.len(), en), "6 IRs");
        assert_eq!(ir_count_text(0, en), "0 IRs");
        assert_eq!(en.ir_empty_hint, "No IRs found.");
        assert_eq!(ir_count_text(82, zh), "82 个 IR");
    }

    #[test]
    fn the_irs_footer_names_the_folder_counts_it_and_offers_both_actions() {
        use crate::i18n::Language::{English, ZhCn};
        let (en, zh) = (
            Translations::for_language(English),
            Translations::for_language(ZhCn),
        );
        // N-1 / LS-6: `<ir_dir> · <n> IRs`, then `Open Folder` · `Rescan IRs`, each with a tip.
        let spec = FooterSpec::irs(Some("/home/player/impulse_responses"), IRS.len(), en);
        assert_eq!(spec.summary, "/home/player/impulse_responses · 6 IRs");
        assert_eq!(spec.open_label, "Open Folder");
        assert_eq!(spec.rescan_label, "Rescan IRs");
        assert_eq!(spec.open_tip, "Open the IR folder in your file manager.");
        assert_eq!(
            spec.rescan_tip,
            "Look for new or removed IR files in the folder."
        );
        assert!(matches!(spec.open, Some(NamTabMessage::OpenIrFolder)));
        assert!(matches!(spec.rescan, NamTabMessage::RescanIrs));

        let spec = FooterSpec::irs(Some("~/irs"), 82, zh);
        assert_eq!(spec.summary, "~/irs · 82 个 IR");
        assert_eq!(spec.open_label, "打开文件夹");
        assert_eq!(spec.rescan_label, "重新扫描 IR");
        assert_eq!(spec.open_tip, "在文件管理器中打开 IR 文件夹。");
        assert_eq!(spec.rescan_tip, "重新查找文件夹中新增或删除的 IR 文件。");
    }

    #[test]
    fn a_footer_with_no_folder_has_no_open_press_and_still_rescans() {
        let en = Translations::for_language(crate::i18n::Language::English);
        let irs = FooterSpec::irs(None, 0, en);
        assert_eq!(irs.summary, "— · 0 IRs");
        assert!(irs.open.is_none());
        assert!(matches!(irs.rescan, NamTabMessage::RescanIrs));

        let models = FooterSpec::models(None, 0, en);
        assert_eq!(models.summary, "— · 0 models");
        assert!(models.open.is_none());
        assert!(matches!(models.rescan, NamTabMessage::Rescan));
    }

    #[test]
    fn the_models_footer_keeps_its_words_and_messages() {
        let en = Translations::for_language(crate::i18n::Language::English);
        let spec = FooterSpec::models(Some("./nam"), 13, en);
        assert_eq!(spec.summary, "./nam · 13 models");
        assert_eq!(spec.open_label, "Open Folder");
        assert_eq!(spec.rescan_label, "Rescan Models");
        assert_eq!(
            spec.open_tip,
            "Open the models folder in your file manager."
        );
        assert_eq!(
            spec.rescan_tip,
            "Look for new or changed .nam files in the folder and reload the models in use."
        );
        assert!(matches!(spec.open, Some(NamTabMessage::OpenFolder)));
        assert!(matches!(spec.rescan, NamTabMessage::Rescan));
    }

    #[test]
    fn the_open_switch_part_is_raised_and_the_other_is_the_field() {
        use button::Status::{Active, Disabled, Hovered};
        let r = border::left(RADIUS);
        for (c, p) in [
            (crate::theme::ColorTheme::Rail, RAIL),
            (crate::theme::ColorTheme::TokyoNight, TOKYO_NIGHT),
        ] {
            let t = c.theme();
            // The open part has no press, so it draws as Disabled.
            let open = mode_part_style(&t, Disabled, true, r);
            assert_eq!(open.background, Some(Background::Color(p.raised)));
            assert_eq!(open.text_color, p.title);
            let other = mode_part_style(&t, Active, false, r);
            assert_eq!(other.background, Some(Background::Color(p.field)));
            assert_eq!(other.text_color, p.label);
            assert_eq!(mode_part_style(&t, Hovered, false, r).text_color, p.text);
            assert_eq!(other.border.radius, r);
        }
    }

    #[test]
    fn no_rate_marker_while_the_engine_rate_is_unknown() {
        assert_eq!(list_marker(44_100, 48_000), Some(44_100));
        assert_eq!(list_marker(44_100, 0), None);
        assert_eq!(list_marker(48_000, 48_000), None);
    }
}
