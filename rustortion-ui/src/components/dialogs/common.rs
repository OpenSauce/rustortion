//! Sheet parts every dialog shares: the scrim, the sheet, bands, rows on the 176 label
//! column and word buttons (RL-2 §D-1 … §D-4).

use iced::widget::{
    Id, Space, button, center, column, container, mouse_area, opaque, pick_list, row, scrollable,
    space, stack, text,
};
use iced::{Alignment, Element, Length, Padding};

use crate::components::widgets::common::{TEXT_BUTTON_PADDING, column_label};
use crate::font::{EMBEDDED_FONT, HEAD_FONT};
use crate::theme::{
    self, DIALOG_LABEL_COLUMN, FIELD_HEIGHT, GLYPH_SIZE, GUTTER, HEADER_HEIGHT, ICON_CELL,
    ROW_HEIGHT, ROW_PITCH, SCROLLBAR_WIDTH, SPACE_L, SPACE_M, SPACE_S, SPACE_XS, SPACE_XXS,
    TYPE_BODY, TYPE_HEAD, TYPE_META,
};
use crate::tr;

use super::{DIALOG_TITLE_ROW_SPACING, DIALOG_TITLE_SIZE};

/// Rows sit this far inside the band on both sides (D-3).
pub const ROW_INSET: f32 = SPACE_M;
/// Between two sections of a sheet (D-3).
pub const SECTION_GAP: f32 = SPACE_L;
/// A word's text ends on an edge; its button padding runs past it.
pub const WORD_PAD: f32 = TEXT_BUTTON_PADDING[1];
/// The title row: a word button's height at the body size.
const TITLE_ROW_HEIGHT: f32 = 25.0;
/// A one-line message such as the capture prompt.
const LINE_HEIGHT: f32 = 20.0;
/// Debug-log lines: 11 px on a 16 px pitch.
pub const LOG_LINE_HEIGHT: f32 = 16.0;
/// Between the capture block and the mapping rows (D-12).
const CAPTURE_GAP: f32 = 8.0;
/// Vertical padding that makes a 13 px pick list [`FIELD_HEIGHT`] tall.
pub const FIELD_PAD_Y: f32 = (FIELD_HEIGHT - TYPE_BODY * 1.3) / 2.0;
/// A scrolling body's thumb and the 2 px before it, taken from the sheet's right padding (SE-12).
const BAR_LANE: f32 = SCROLLBAR_WIDTH + SPACE_XXS;

/// Standard dialog title row: title text + spacer + close button.
pub fn dialog_title_row<'a, M: Clone + 'a>(title: &'a str, close_msg: M) -> Element<'a, M> {
    row![
        text(title)
            .size(DIALOG_TITLE_SIZE)
            .font(HEAD_FONT)
            .style(theme::text_title),
        space::horizontal(),
        word(tr!(close), Some(close_msg), theme::text_button),
    ]
    .spacing(DIALOG_TITLE_ROW_SPACING)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .into()
}

/// `main` under a black 60 % scrim that takes every click, `sheet` centred on it (D-1, D-2).
/// A click on the scrim sends `close`, which is what Esc does in that sheet (SE-9a).
pub fn over<'a, M: Clone + 'a>(
    main: impl Into<Element<'a, M>>,
    sheet: impl Into<Element<'a, M>>,
    close: M,
) -> Element<'a, M> {
    // The inner `opaque` keeps clicks inside the sheet from reaching the scrim (F-15a).
    let scrim =
        mouse_area(center(opaque(sheet)).padding(GUTTER).style(theme::scrim)).on_press(close);
    stack![main.into(), opaque(scrim)].into()
}

/// A word button: Apply, Close, Disconnect. Disabled (and in the disabled colour) without a message.
pub fn word<'a, M: Clone + 'a>(
    label: &'a str,
    message: Option<M>,
    style: fn(&iced::Theme, button::Status) -> button::Style,
) -> button::Button<'a, M> {
    button(text(label))
        .padding(TEXT_BUTTON_PADDING)
        .style(style)
        .on_press_maybe(message)
}

/// A 22 px pick list in the field colour, value in the title colour.
pub fn field_pick_list<'a, T, M>(
    options: Vec<T>,
    selected: Option<T>,
    on_change: impl Fn(T) -> M + 'a,
) -> pick_list::PickList<'a, T, Vec<T>, T, M>
where
    T: ToString + PartialEq + Clone + 'a,
    M: Clone + 'a,
{
    pick_list(options, selected, on_change)
        .text_size(TYPE_BODY)
        .padding([FIELD_PAD_Y, SPACE_M])
        .width(Length::Fill)
        .handle(pick_list::Handle::Static(pick_list::Icon {
            font: EMBEDDED_FONT,
            code_point: '\u{2304}',
            size: Some(GLYPH_SIZE.into()),
            line_height: text::LineHeight::default(),
            shaping: text::Shaping::Basic,
        }))
        .style(theme::pick_list)
        .menu_style(theme::menu)
}

/// `label` on a `column` wide label column, then `field` (D-3). Labels lose their trailing
/// colon (§L).
fn label_row<'a, M: 'a>(
    label: &'a str,
    column: f32,
    field: impl Into<Element<'a, M>>,
) -> iced::widget::Row<'a, M> {
    row![
        text(column_label(label))
            .width(column)
            .wrapping(text::Wrapping::None)
            .style(theme::text_label),
        field.into(),
    ]
    .align_y(Alignment::Center)
    .height(Length::Fill)
}

/// A dialog under construction. Every part has a fixed height, so the sheet knows its content
/// height; lists take what is left of the window and so shrink first (D-1).
pub struct Sheet<'a, M> {
    width: f32,
    label_column: f32,
    parts: Vec<Element<'a, M>>,
    natural: f32,
    has_list: bool,
    has_flowing: bool,
    body: Option<Body<'a, M>>,
}

/// Where the scrolling body starts, and what it reports (F-9).
struct Body<'a, M> {
    start: usize,
    id: Id,
    on_scroll: Box<dyn Fn(scrollable::Viewport) -> M + 'a>,
}

impl<'a, M: Clone + 'a> Sheet<'a, M> {
    pub fn new(width: f32, title: &'a str, close: M) -> Self {
        let sheet = Self {
            width,
            label_column: DIALOG_LABEL_COLUMN,
            parts: Vec::new(),
            natural: 0.0,
            has_list: false,
            has_flowing: false,
            body: None,
        };
        // The title row alone reaches the sheet's padding edge, so Close ends on it.
        sheet
            .push(dialog_title_row(title, close), TITLE_ROW_HEIGHT, 0.0)
            .gap(SPACE_M)
    }

    /// Labels on a `width` column instead of [`DIALOG_LABEL_COLUMN`] (the plugin sheet's 144, PL-1).
    pub const fn label_column(mut self, width: f32) -> Self {
        self.label_column = width;
        self
    }

    fn push(mut self, part: impl Into<Element<'a, M>>, height: f32, right: f32) -> Self {
        self.parts.push(
            container(part)
                .width(Length::Fill)
                .height(height)
                .padding(Padding {
                    right,
                    ..Padding::ZERO
                })
                .into(),
        );
        self.natural += height;
        self
    }

    /// A part at its own height (wrapping text, the tuner). Only for sheets without a list,
    /// which are as tall as their content anyway.
    pub fn flowing(mut self, part: impl Into<Element<'a, M>>) -> Self {
        debug_assert!(
            !self.has_list && self.body.is_none(),
            "a list would take the slack"
        );
        self.has_flowing = true;
        self.parts.push(
            container(part)
                .width(Length::Fill)
                .padding(Padding {
                    right: WORD_PAD,
                    ..Padding::ZERO
                })
                .into(),
        );
        self
    }

    /// `part` at a fixed height, from the band's left edge to its right edge.
    pub fn part(self, part: impl Into<Element<'a, M>>, height: f32) -> Self {
        self.push(part, height, WORD_PAD)
    }

    pub fn gap(self, height: f32) -> Self {
        self.push(Space::new(), height, 0.0)
    }

    /// A section head: a band edge to edge, title at the row inset, `trailing` word at the
    /// right inset (D-3).
    pub fn band(self, title: &'a str, trailing: Option<Element<'a, M>>) -> Self {
        let mut head = row![
            text(title)
                .size(TYPE_HEAD)
                .font(HEAD_FONT)
                .style(theme::text_title),
            space::horizontal(),
        ]
        .align_y(Alignment::Center);
        if let Some(trailing) = trailing {
            head = head.push(trailing);
        }
        let band = container(head)
            .padding(Padding {
                left: ROW_INSET,
                right: ROW_INSET - WORD_PAD,
                ..Padding::ZERO
            })
            .height(Length::Fill)
            .align_y(Alignment::Center)
            .style(theme::band);
        self.part(band, HEADER_HEIGHT).gap(SPACE_XS)
    }

    /// `label` | `field`, the field ending on the right inset.
    pub fn row(self, label: &'a str, field: impl Into<Element<'a, M>>) -> Self {
        let row = label_row(label, self.label_column, field).padding([0.0, ROW_INSET]);
        self.part(row, FIELD_HEIGHT)
    }

    /// `label` | a value without a field, on a 20 px body row (the JACK status rows).
    pub fn text_row(self, label: &'a str, value: impl Into<Element<'a, M>>) -> Self {
        let row = label_row(label, self.label_column, value).padding([0.0, ROW_INSET]);
        self.part(row, ROW_HEIGHT)
    }

    /// `label` | `field` | `action`, the action's word ending on the right inset.
    pub fn row_with_action(
        self,
        label: &'a str,
        field: impl Into<Element<'a, M>>,
        action: impl Into<Element<'a, M>>,
    ) -> Self {
        let field = row![field.into(), action.into()].spacing(SPACE_XS);
        let row = label_row(label, self.label_column, field).padding(Padding {
            left: ROW_INSET,
            right: ROW_INSET - WORD_PAD,
            ..Padding::ZERO
        });
        self.part(row, FIELD_HEIGHT)
    }

    /// One line of text at the row inset (a prompt, a status line).
    pub fn line(self, line: impl Into<Element<'a, M>>) -> Self {
        let line = container(line)
            .padding([0.0, ROW_INSET])
            .height(Length::Fill)
            .align_y(Alignment::Center);
        self.part(line, LINE_HEIGHT)
    }

    /// Word buttons whose text starts and ends on the row insets: `Refresh Ports … Apply`.
    pub fn words(self, words: impl Into<Element<'a, M>>) -> Self {
        let words = container(words)
            .padding([0.0, ROW_INSET - WORD_PAD])
            .height(Length::Fill)
            .align_y(Alignment::Center);
        self.part(words, FIELD_HEIGHT)
    }

    /// Every part after this scrolls under the parts before it; the sheet is capped at its
    /// natural height, so nothing scrolls while the window fits it (SE-2, F-9).
    pub fn scroll_body(
        mut self,
        id: impl Into<Id>,
        on_scroll: impl Fn(scrollable::Viewport) -> M + 'a,
    ) -> Self {
        debug_assert!(
            !self.has_list && !self.has_flowing && self.body.is_none(),
            "a scrolling body needs every part at a known height"
        );
        self.body = Some(Body {
            start: self.parts.len(),
            id: id.into(),
            on_scroll: Box::new(on_scroll),
        });
        self
    }

    /// A list that scrolls, shown whole when it fits and giving up height first when not.
    pub fn list(mut self, list: impl Into<Element<'a, M>>, natural: f32) -> Self {
        // A flowing part has no known height, so the sheet's cap would squeeze the list.
        debug_assert!(
            !self.has_flowing && self.body.is_none(),
            "a flowing part makes the content height unknown"
        );
        let list = scrollable(list)
            .direction(theme::scrollbar(SPACE_XS))
            .style(theme::scrollable)
            .height(Length::Fill);
        // Lists share what the window leaves in proportion to their length.
        let portion = natural.round().clamp(1.0, f32::from(u16::MAX)) as u16;
        self.parts.push(
            container(list)
                .width(Length::Fill)
                .height(Length::FillPortion(portion))
                .padding(Padding {
                    right: WORD_PAD,
                    ..Padding::ZERO
                })
                .into(),
        );
        self.natural += natural;
        self.has_list = true;
        self
    }

    /// The prompt while waiting for a key or a control (D-7, D-12).
    pub fn waiting(self, prompt: &'a str) -> Self {
        self.line(text(prompt).style(theme::text_warning))
            .gap(CAPTURE_GAP)
    }

    /// "Captured: …" in green, then "Assign to" with `Confirm Mapping`, disabled until a
    /// preset is chosen (D-7, D-12).
    pub fn captured(
        self,
        description: &str,
        presets: &[String],
        selected: Option<String>,
        on_select: impl Fn(String) -> M + 'a,
        confirm: M,
    ) -> Self {
        let confirm = selected.is_some().then_some(confirm);
        let picker =
            field_pick_list(presets.to_vec(), selected, on_select).placeholder(tr!(select_preset));
        self.line(text(format!("{} {description}", tr!(captured))).style(theme::text_success))
            .gap(SPACE_XXS)
            .row_with_action(
                tr!(assign_to),
                picker,
                word(tr!(confirm_mapping), confirm, theme::confirm_button),
            )
            .gap(CAPTURE_GAP)
    }

    /// Mapping rows: input on the label column, preset in the title colour, × at the right (D-6).
    pub fn mappings(
        self,
        mappings: Vec<(String, String)>,
        on_remove: impl Fn(usize) -> M + 'a,
    ) -> Self {
        if mappings.is_empty() {
            return self.line(text(tr!(no_mappings_configured)).style(theme::text_meta));
        }
        let natural = mappings.len() as f32 * ROW_PITCH;
        let label_column = self.label_column;
        let rows = mappings
            .into_iter()
            .enumerate()
            .map(|(idx, (input, preset))| {
                row![
                    text(input)
                        .width(label_column)
                        .wrapping(text::Wrapping::None)
                        .style(theme::text_label),
                    text(preset)
                        .width(Length::Fill)
                        .wrapping(text::Wrapping::None)
                        .style(theme::text_title),
                    button(text("\u{00d7}").center().width(Length::Fill))
                        .width(ICON_CELL)
                        .height(ICON_CELL)
                        .padding(0)
                        .style(theme::remove_button)
                        .on_press(on_remove(idx)),
                ]
                .align_y(Alignment::Center)
                .height(ROW_PITCH)
                .padding(Padding {
                    left: ROW_INSET,
                    right: ROW_INSET - SPACE_S,
                    ..Padding::ZERO
                })
                .into()
            });
        self.list(column(rows), natural)
    }

    /// The sheet: window colour, radius 2, shadow, `width` wide, content height (D-1).
    pub fn into_element(mut self) -> Element<'a, M> {
        if let Some(body) = self.body.take() {
            return self.with_scroll_body(body);
        }
        let body = column(self.parts).width(Length::Fill);
        let padding = Padding {
            right: GUTTER - WORD_PAD,
            ..Padding::new(GUTTER)
        };
        if self.has_list {
            // Capped at the content height, so lists get exactly their length when it fits.
            container(body)
                .padding(padding)
                .width(self.width)
                .max_height(2.0f32.mul_add(GUTTER, self.natural))
                .style(theme::sheet)
                .into()
        } else {
            // Nothing can shrink, so a too-short window scrolls the whole body.
            let body = scrollable(body)
                .direction(theme::scrollbar(SPACE_XS))
                .style(theme::scrollable);
            container(body)
                .padding(padding)
                .width(self.width)
                .style(theme::sheet)
                .into()
        }
    }
}

impl<'a, M: Clone + 'a> Sheet<'a, M> {
    /// The pinned parts over a body that scrolls; the thumb floats in the sheet's right
    /// padding, so bands keep their width whether or not it shows (SE-12).
    fn with_scroll_body(mut self, body: Body<'a, M>) -> Element<'a, M> {
        let scrolled: Vec<_> = self.parts.drain(body.start..).collect();
        let pinned = container(column(self.parts)).padding(Padding {
            right: BAR_LANE,
            ..Padding::ZERO
        });
        let bar = scrollable::Scrollbar::new()
            .width(SCROLLBAR_WIDTH)
            .scroller_width(SCROLLBAR_WIDTH);
        let scrolled = scrollable(container(column(scrolled)).padding(Padding {
            right: BAR_LANE,
            ..Padding::ZERO
        }))
        .id(body.id)
        .on_scroll(body.on_scroll)
        .direction(scrollable::Direction::Vertical(bar))
        .style(theme::scrollable)
        .height(Length::Fill);
        container(column![pinned, scrolled].width(Length::Fill))
            .padding(Padding {
                right: GUTTER - WORD_PAD - BAR_LANE,
                ..Padding::new(GUTTER)
            })
            .width(self.width)
            .max_height(2.0f32.mul_add(GUTTER, self.natural))
            .style(theme::sheet)
            .into()
    }
}

/// A status word in a band ("Connected"), ending on the right inset as a button's text would.
pub fn band_status<'a, M: 'a>(status: text::Text<'a>) -> Element<'a, M> {
    container(status.size(TYPE_BODY))
        .padding(Padding {
            right: WORD_PAD,
            ..Padding::ZERO
        })
        .into()
}

/// 11 px meta lines on a 16 px pitch (the MIDI debug log).
pub fn log_lines<'a, M: 'a>(
    lines: impl IntoIterator<Item = String>,
) -> iced::widget::Column<'a, M> {
    column(lines.into_iter().map(|line| {
        text(line)
            .size(TYPE_META)
            .height(LOG_LINE_HEIGHT)
            .align_y(Alignment::Center)
            .wrapping(text::Wrapping::None)
            .style(theme::text_meta)
            .into()
    }))
    .padding([0.0, ROW_INSET])
}
