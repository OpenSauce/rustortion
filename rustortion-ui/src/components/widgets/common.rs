use crate::font::{EMBEDDED_FONT, HEAD_FONT, Icon, icon};
use crate::messages::Message;
use crate::theme::{
    self, BODY_INSET, ColorTheme, GLYPH_OVERHANG, GLYPH_SIZE, GUTTER, HEADER_HEIGHT, ICON_CELL,
    ICON_FONT_SIZE, LABEL_COLUMN, RAIL_GAP, RAIL_WIDTH, ROW_GAP, ROW_HEIGHT, SLIDER_HEIGHT,
    SPACE_L, SPACE_M, SPACE_S, SPACE_XS, TITLE_EDGE, TYPE_BODY, TYPE_HEAD, TYPE_META, TYPE_TITLE,
    VALUE_COLUMN,
};
use crate::tr;
use iced::widget::text::Wrapping;
use iced::widget::{
    Space, button, column, container, pick_list, row, slider, text, themer, tooltip,
    vertical_slider,
};
use iced::{Alignment, Element, Length, Padding};

// ── Older token names, kept as aliases of the theme tokens ──────────────────
pub const TEXT_SIZE_SECTION_TITLE: f32 = TYPE_BODY;
pub const TEXT_SIZE_LABEL: f32 = TYPE_BODY;
pub const TEXT_SIZE_TAB: f32 = TYPE_TITLE;
pub const TEXT_SIZE_INFO: f32 = TYPE_BODY;
pub const TEXT_SIZE_SMALL: f32 = TYPE_META;

pub const SPACING_TIGHT: f32 = ROW_GAP;
pub const SPACING_NORMAL: f32 = SPACE_M;
pub const SPACING_WIDE: f32 = SPACE_L;
pub const SPACING_SECTION: f32 = GUTTER;

pub const PADDING_SMALL: f32 = SPACE_XS;
pub const PADDING_NORMAL: f32 = SPACE_M;
pub const PADDING_LARGE: f32 = GUTTER;

pub const BORDER_RADIUS_CARD: f32 = theme::RADIUS;
pub const BORDER_RADIUS_DIALOG: f32 = theme::RADIUS;

pub const TAB_BUTTON_PADDING: [f32; 2] = [SPACE_XS, SPACE_M];

/// Padding of a word button: its box overhangs the grid by this much, so the word sits on it.
pub const TEXT_BUTTON_PADDING: [f32; 2] = [SPACE_XS, SPACE_S];

/// Collapse cell, bypass cell and a small gap end on [`TITLE_EDGE`]; this is what is left.
pub const HEADER_LEAD: f32 = TITLE_EDGE - GUTTER - 2.0 * ICON_CELL - SPACE_S;

/// `label` | slider | value on the shared columns: the label from the text edge, the value
/// right-aligned to the right edge.
pub fn labeled_slider<'a, F: 'a + Fn(f32) -> Message>(
    label: &'a str,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    on_change: F,
    format: impl Fn(f32) -> String + 'a,
    step: f32,
) -> Element<'a, Message> {
    row![
        text(label)
            .width(LABEL_COLUMN)
            .wrapping(Wrapping::None)
            .style(theme::text_label),
        slider(range, value, on_change)
            .width(Length::Fill)
            .height(SLIDER_HEIGHT)
            .step(step)
            .style(theme::slider),
        text(format(value))
            .width(VALUE_COLUMN)
            .align_x(Alignment::End)
            .wrapping(Wrapping::None)
            .style(theme::text_title),
    ]
    .height(ROW_HEIGHT)
    .align_y(Alignment::Center)
    .into()
}

pub fn labeled_vertical_slider<'a, F: 'a + Fn(f32) -> Message>(
    label: String,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    on_change: F,
    format: impl Fn(f32) -> String + 'a,
    step: f32,
    height: f32,
) -> Element<'a, Message> {
    column![
        text(label).size(TYPE_META).style(theme::text_label),
        vertical_slider(range, value, on_change)
            .height(height)
            .width(SLIDER_HEIGHT)
            .step(step)
            .style(theme::slider),
        text(format(value)).size(TYPE_META).style(theme::text_title),
    ]
    .spacing(SPACE_XS)
    .align_x(Alignment::Center)
    .into()
}

/// A glyph centred in a 22 × 22 cell, with no background at rest.
pub fn icon_button(
    icon: &str,
    message: Option<Message>,
    style: fn(&iced::Theme, button::Status) -> button::Style,
) -> Element<'_, Message> {
    icon_cell(text(icon).size(GLYPH_SIZE), message, style)
}

fn icon_cell(
    glyph: text::Text<'_>,
    message: Option<Message>,
    style: fn(&iced::Theme, button::Status) -> button::Style,
) -> Element<'_, Message> {
    button(
        glyph
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(ICON_CELL)
    .height(ICON_CELL)
    .padding(0)
    .style(style)
    .on_press_maybe(message)
    .into()
}

/// A word with no background at rest; its box overhangs the grid by [`TEXT_BUTTON_PADDING`].
pub fn text_button<'a>(
    label: impl Into<Element<'a, Message>>,
    message: Option<Message>,
) -> button::Button<'a, Message> {
    button(label)
        .padding(TEXT_BUTTON_PADDING)
        .style(theme::text_button)
        .on_press_maybe(message)
}

/// View state for a stage — groups the boolean flags to avoid excessive parameters.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct StageViewState {
    pub is_collapsed: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub bypassed: bool,
    /// The app's palette, which picks the matching dim theme.
    pub theme: ColorTheme,
}

// ── Bypass dimming (Design A K-5) ───────────────────────────────────────────

/// `content` drawn through the dim theme; it stays interactive. The `text_color` makes
/// unstyled labels dim too, which `Themer` would otherwise inherit from the parent.
pub fn dimmed<'a>(
    theme: ColorTheme,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    themer(Some(theme.dimmed().clone()), content)
        .text_color(|t| t.palette().text)
        .into()
}

fn dimmed_if<'a>(
    dim: bool,
    theme: ColorTheme,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    if dim {
        dimmed(theme, content)
    } else {
        content.into()
    }
}

// ── The rail ────────────────────────────────────────────────────────────────

/// A 3 px bar down the left of `content`, as tall as it: accent when on, grey when bypassed.
/// The bar's width must be `Fixed`: flex lays a fixed-width, fill-height child out last,
/// once the row's height is known; a `Shrink`-wide one is laid out at height 0.
fn with_rail<'a>(bypassed: bool, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let content: Element<'a, Message> = content.into();
    let rail = container(Space::new())
        .width(RAIL_WIDTH)
        .height(Length::Fill)
        .style(if bypassed {
            theme::rail_off
        } else {
            theme::rail_on
        });
    row![rail, content].height(Length::Shrink).into()
}

// ── Shared stage header (Design A K-2, K-3) ─────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeaderSlot {
    Collapse,
    Bypass,
    Title,
    MoveUp,
    MoveDown,
    Remove,
}

/// Which stage header to build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderKind {
    /// K-2: [⌄/›] [⏻] title · [↑] [↓] [×].
    Card,
    /// K-3: the card header without the collapse button.
    NamPane,
}

const fn header_slots(kind: HeaderKind) -> &'static [HeaderSlot] {
    use HeaderSlot::{Bypass, Collapse, MoveDown, MoveUp, Remove, Title};
    match kind {
        HeaderKind::Card => &[Collapse, Bypass, Title, MoveUp, MoveDown, Remove],
        HeaderKind::NamPane => &[Bypass, Title, MoveUp, MoveDown, Remove],
    }
}

/// The collapse glyph: ⌄ when open, › when collapsed (Inter, not the icon font).
const fn collapse_glyph(collapsed: bool) -> &'static str {
    if collapsed { "\u{203a}" } else { "\u{2304}" }
}

fn bypass_button<'a>(idx: usize, bypassed: bool) -> Element<'a, Message> {
    let style = if bypassed {
        theme::bypass_off_button
    } else {
        theme::bypass_on_button
    };
    tooltip(
        icon_cell(
            icon(Icon::Power).size(ICON_FONT_SIZE),
            Some(Message::ToggleStageBypass(idx)),
            style,
        ),
        container(text(tr!(stage_bypass_tooltip)).size(TYPE_META))
            .padding([SPACE_XS, SPACE_S])
            .style(theme::panel),
        tooltip::Position::Bottom,
    )
    .into()
}

/// The title in natural case, 14 px SemiBold (H-2), then "BYPASSED" in the meta colour.
fn stage_title<'a>(title: &str, bypassed: bool, theme: ColorTheme) -> Element<'a, Message> {
    let name = text(title.to_owned())
        .size(TYPE_HEAD)
        .font(HEAD_FONT)
        .style(theme::text_title)
        .wrapping(Wrapping::WordOrGlyph);
    titled(name, bypassed, theme)
}

/// The "BYPASSED" tag shown after a bypassed stage's title, so bypass is not colour alone.
fn bypassed_tag(bypassed: bool) -> Option<String> {
    bypassed.then(|| tr!(bypassed).to_uppercase())
}

/// `name` (dimmed if bypassed) then the bypassed tag in the meta colour; fills the row.
fn titled<'a>(
    name: impl Into<Element<'a, Message>>,
    bypassed: bool,
    theme: ColorTheme,
) -> Element<'a, Message> {
    let mut title_row = row![dimmed_if(bypassed, theme, name)]
        .spacing(SPACE_M)
        .align_y(Alignment::Center);
    if let Some(tag) = bypassed_tag(bypassed) {
        title_row = title_row.push(
            text(tag)
                .size(TYPE_META)
                .style(theme::text_meta)
                .wrapping(Wrapping::None),
        );
    }
    container(title_row).width(Length::Fill).into()
}

fn move_button(glyph: &str, message: Option<Message>) -> Element<'_, Message> {
    icon_button(glyph, message, theme::icon_button)
}

fn header_slot<'a>(
    slot: HeaderSlot,
    title: &str,
    idx: usize,
    state: &StageViewState,
) -> Element<'a, Message> {
    match slot {
        HeaderSlot::Collapse => icon_button(
            collapse_glyph(state.is_collapsed),
            Some(Message::ToggleStageCollapse(idx)),
            theme::icon_button,
        ),
        HeaderSlot::Bypass => bypass_button(idx, state.bypassed),
        HeaderSlot::Title => row![
            Space::new().width(SPACE_S),
            stage_title(title, state.bypassed, state.theme)
        ]
        .align_y(Alignment::Center)
        .into(),
        HeaderSlot::MoveUp => {
            move_button("↑", state.can_move_up.then_some(Message::MoveStageUp(idx)))
        }
        HeaderSlot::MoveDown => move_button(
            "↓",
            state.can_move_down.then_some(Message::MoveStageDown(idx)),
        ),
        HeaderSlot::Remove => {
            icon_button("×", Some(Message::RemoveStage(idx)), theme::remove_button)
        }
    }
}

/// The shared stage header (K-2 for stages, K-3 for the NAM pane), icon cells on the grid.
/// Only the title dims when bypassed; the controls keep full contrast (K-5).
pub fn stage_header<'a>(
    title: &str,
    idx: usize,
    state: &StageViewState,
    kind: HeaderKind,
) -> Element<'a, Message> {
    row(header_slots(kind)
        .iter()
        .map(|&slot| header_slot(slot, title, idx, state)))
    .height(ICON_CELL)
    .align_y(Alignment::Center)
    .into()
}

/// Rail, then the header's lead-in, so the collapse cell starts where every header's does.
const fn header_padding() -> Padding {
    Padding {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: HEADER_LEAD - RAIL_WIDTH,
    }
}

/// Body rows start on the text edge and end [`BODY_INSET`] inside the band's right edge.
const fn body_padding() -> Padding {
    Padding {
        top: 0.0,
        right: BODY_INSET,
        bottom: 0.0,
        left: RAIL_GAP,
    }
}

/// A list's content runs [`GLYPH_OVERHANG`] past the list edge; a stage gives it back, so
/// its band and × cell end on that edge (780 at 800 wide).
fn on_band_edge<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(Padding {
            right: GLYPH_OVERHANG,
            ..Padding::ZERO
        })
        .into()
}

/// `header` on the stage band: [`HEADER_HEIGHT`] tall, from the rail to the band edge.
fn on_stage_band<'a>(header: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(header)
        .padding(header_padding())
        .width(Length::Fill)
        .height(HEADER_HEIGHT)
        .align_y(Alignment::Center)
        .style(theme::band_on_rail)
        .into()
}

/// A stage drawn as one row with no body: [⏻] label [Open ›] [↑] [↓] [×], with the
/// collapse cell left empty so ⏻ and the label line up with every stage header. The rail
/// plus its band (H-10).
pub fn stage_link_row<'a>(
    label: String,
    idx: usize,
    state: &StageViewState,
    open_label: &'a str,
    on_open: Message,
) -> Element<'a, Message> {
    let content = row![
        Space::new().width(ICON_CELL),
        bypass_button(idx, state.bypassed),
        Space::new().width(SPACE_S),
        titled(
            text(label)
                .font(HEAD_FONT)
                .style(theme::text_title)
                .wrapping(Wrapping::WordOrGlyph),
            state.bypassed,
            state.theme,
        ),
        // Thinner than a word button's padding, so it fits the 24 px band.
        text_button(text(format!("{open_label} \u{203a}")), Some(on_open))
            .padding([theme::SPACE_XXS, SPACE_S]),
        header_slot(HeaderSlot::MoveUp, "", idx, state),
        header_slot(HeaderSlot::MoveDown, "", idx, state),
        header_slot(HeaderSlot::Remove, "", idx, state),
    ]
    .align_y(Alignment::Center);

    on_band_edge(with_rail(state.bypassed, on_stage_band(content)))
}

/// A stage: rail, the K-2 header on its band, then the body unless collapsed (K-4). A
/// bypassed stage draws its body through the dim theme (K-5).
pub fn stage_card<'a>(
    stage_name: &'a str,
    idx: usize,
    state: StageViewState,
    body: impl FnOnce() -> Element<'a, Message>,
) -> Element<'a, Message> {
    let title = format!("{} {}", stage_name, idx + 1);
    let mut content = column![on_stage_band(stage_header(
        &title,
        idx,
        &state,
        HeaderKind::Card
    ))]
    .spacing(SPACE_XS);

    if !state.is_collapsed {
        content = content.push(
            container(dimmed_if(state.bypassed, state.theme, body())).padding(body_padding()),
        );
    }

    on_band_edge(with_rail(state.bypassed, content))
}

// ── Shared helpers ──────────────────────────────────────────────────────────

/// Section head: 14 px SemiBold, natural case, in the title colour (H-2).
/// Used for IO tab sections, IR cabinet, dialog sub-sections, etc.
pub fn section_title(label: &str) -> Element<'_, Message> {
    text(label)
        .size(TYPE_HEAD)
        .font(HEAD_FONT)
        .style(theme::text_title)
        .into()
}

/// A section in variant B: its head on a band from the gutter to the band edge, the body
/// below on the text edge, ending [`BODY_INSET`] inside the band (H-10).
pub fn section<'a>(title: &'a str, body: Element<'a, Message>) -> Element<'a, Message> {
    let text_edge = RAIL_WIDTH + RAIL_GAP;
    let head = container(section_title(title))
        .padding(Padding {
            left: text_edge,
            ..Padding::ZERO
        })
        .width(Length::Fill)
        .height(HEADER_HEIGHT)
        .align_y(Alignment::Center)
        .style(theme::band);
    let body = container(body).width(Length::Fill).padding(Padding {
        left: text_edge,
        right: BODY_INSET,
        ..Padding::ZERO
    });
    on_band_edge(column![head, body].spacing(SPACE_XS))
}

/// A section with no surface: content on the stage text edge, ending on the value edge.
/// No rail, since a section has no on/off state for it to show.
pub fn section_container(content: Element<'_, Message>) -> Element<'_, Message> {
    container(content)
        .width(Length::Fill)
        .padding(section_padding())
        .into()
}

/// RL-1's section: the text edge on the left, the list's overhang on the right ([`section`]
/// is the banded form).
const fn section_padding() -> Padding {
    Padding {
        top: 0.0,
        right: GLYPH_OVERHANG,
        bottom: 0.0,
        left: RAIL_GAP + RAIL_WIDTH,
    }
}

/// Vertical padding that makes a 13 px pick list 22 px tall (`FIELD_HEIGHT`).
const PICK_LIST_PAD_Y: f32 = (theme::FIELD_HEIGHT - TYPE_BODY * 1.3) / 2.0;

/// The pick list every tab uses: a field with a ⌄ handle and the theme's menu.
pub fn styled_pick_list<'a, T>(
    options: impl Into<Vec<T>>,
    selected: Option<T>,
    on_change: impl Fn(T) -> Message + 'a,
) -> pick_list::PickList<'a, T, Vec<T>, T, Message>
where
    T: ToString + PartialEq + Clone + 'a,
{
    pick_list(options.into(), selected, on_change)
        .text_size(TYPE_BODY)
        .padding([PICK_LIST_PAD_Y, SPACE_M])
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

/// Labeled pick list on the same columns as `labeled_slider`; the field runs to the value edge.
pub fn labeled_picker<'a, T>(
    label: &'a str,
    options: impl Into<Vec<T>>,
    selected: Option<T>,
    on_change: impl Fn(T) -> Message + 'a,
) -> Element<'a, Message>
where
    T: ToString + PartialEq + Clone + 'a,
{
    row![
        text(label)
            .width(LABEL_COLUMN)
            .wrapping(Wrapping::None)
            .style(theme::text_label),
        styled_pick_list(options, selected, on_change).width(Length::Fill),
    ]
    .align_y(Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_glyphs_centre_where_the_mockup_draws_them() {
        // Measured in DS-1 3-amp-stage1-800x600.png: ⌄ centred at x 35, ⏻ at 57.
        let cells_start = GUTTER + RAIL_WIDTH + header_padding().left;
        assert!((ICON_CELL.mul_add(0.5, cells_start) - 35.0).abs() < 0.5);
        assert!((ICON_CELL.mul_add(1.5, cells_start) - 57.0).abs() < 0.5);
    }

    #[test]
    fn bodies_and_sections_start_on_the_text_edge() {
        // §3: stage text starts at 30, the same edge as text inside a field. A section has no
        // rail but keeps the edge.
        assert!((GUTTER + RAIL_WIDTH + body_padding().left - 30.0).abs() < f32::EPSILON);
        assert!((GUTTER + section_padding().left - 30.0).abs() < f32::EPSILON);
    }

    #[test]
    fn bands_end_on_780_and_values_on_773() {
        // H-10/H-13 at 800 wide: a list's content runs to 786 (RL-1's × overhang); the band
        // ends on 780 and body values 7 px inside it, at 773.
        let list_content_edge = 800.0 - GUTTER + GLYPH_OVERHANG;
        let band_edge = list_content_edge - GLYPH_OVERHANG;
        assert!((band_edge - 780.0).abs() < f32::EPSILON);
        assert!((band_edge - body_padding().right - 773.0).abs() < f32::EPSILON);
    }

    #[test]
    fn stage_header_cells_fit_the_band() {
        // H-10: a 24 px band holds the 22 px icon cells.
        const { assert!(HEADER_HEIGHT >= ICON_CELL) };
        assert!((HEADER_HEIGHT - 24.0).abs() < f32::EPSILON);
    }

    #[test]
    fn pick_list_in_a_row_is_22_px() {
        // §3: controls in a row are 22 px; iced's default line height is 1.3.
        assert!((2.0f32.mul_add(PICK_LIST_PAD_Y, TYPE_BODY * 1.3) - 22.0).abs() < 1e-4);
    }

    #[test]
    fn only_bypassed_stages_get_the_bypassed_tag() {
        // DS-1 §0 and H-2: the word after a bypassed title stays in capitals.
        crate::i18n::set_language(crate::i18n::Language::English);
        assert_eq!(bypassed_tag(true).as_deref(), Some("BYPASSED"));
        assert_eq!(bypassed_tag(false), None);
    }

    #[test]
    fn collapse_glyphs_are_the_inter_chevrons() {
        // §0: ⌄ open, › closed; ▾ ▸ ▼ ▶ are no longer used.
        assert_eq!(collapse_glyph(false), "⌄");
        assert_eq!(collapse_glyph(true), "›");
    }

    #[test]
    fn card_header_is_collapse_bypass_title_then_move_and_remove() {
        use HeaderSlot::{Bypass, Collapse, MoveDown, MoveUp, Remove, Title};
        // K-2.
        assert_eq!(
            header_slots(HeaderKind::Card),
            [Collapse, Bypass, Title, MoveUp, MoveDown, Remove]
        );
    }

    #[test]
    fn nam_pane_header_is_the_card_header_without_collapse() {
        use HeaderSlot::{Bypass, MoveDown, MoveUp, Remove, Title};
        // K-3: ⏻ left of the title, × right-most.
        assert_eq!(
            header_slots(HeaderKind::NamPane),
            [Bypass, Title, MoveUp, MoveDown, Remove]
        );
    }
}
