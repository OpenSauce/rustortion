use crate::components::status_slot::HintKey;
use crate::components::widgets::gate_dot::{self, DotState};
use crate::font::{EMBEDDED_FONT, HEAD_FONT, Icon, icon};
use crate::messages::{Message, StatusMessage};
use crate::theme::{
    self, BODY_INSET, ColorTheme, GLYPH_OVERHANG, GLYPH_SIZE, GUTTER, HEADER_HEIGHT, ICON_CELL,
    ICON_FONT_SIZE, LABEL_COLUMN, RAIL_GAP, RAIL_WIDTH, REMOVE_GAP, ROW_GAP, ROW_HEIGHT,
    SLIDER_HEIGHT, SPACE_M, SPACE_S, SPACE_XS, TARGET_CELL, TITLE_EDGE, TOOLTIP_DELAY,
    TOOLTIP_MAX_WIDTH, TYPE_BODY, TYPE_HEAD, TYPE_META, TYPE_TITLE, VALUE_COLUMN,
};
use crate::tr;
use iced::widget::text::Wrapping;
use iced::widget::{
    Space, button, column, container, mouse_area, pick_list, row, slider, text, themer, tooltip,
    vertical_slider,
};
use iced::{Alignment, Element, Length, Padding};
use std::borrow::Cow;

// ── Older token names, kept as aliases of the theme tokens ──────────────────
pub const TEXT_SIZE_TAB: f32 = TYPE_TITLE;

pub const SPACING_TIGHT: f32 = ROW_GAP;
pub const SPACING_NORMAL: f32 = SPACE_M;
pub const SPACING_SECTION: f32 = GUTTER;

pub const PADDING_SMALL: f32 = SPACE_XS;
pub const PADDING_NORMAL: f32 = SPACE_M;

pub const BORDER_RADIUS_CARD: f32 = theme::RADIUS;

pub const TAB_BUTTON_PADDING: [f32; 2] = [SPACE_XS, SPACE_M];

/// Padding of a word button: its box overhangs the grid by this much, so the word sits on it.
pub const TEXT_BUTTON_PADDING: [f32; 2] = [SPACE_XS, SPACE_S];

/// Collapse cell, bypass cell and a small gap end on [`TITLE_EDGE`]; this is what is left.
pub const HEADER_LEAD: f32 = TITLE_EDGE - GUTTER - 2.0 * ICON_CELL - SPACE_S;

/// A label as drawn in the label column: without its trailing colon (RL-2 §L). Inline text
/// such as "Captured: Ctrl+3" keeps its colon.
pub fn column_label(label: &str) -> &str {
    label.trim_end_matches([':', '\u{ff1a}'])
}

/// `label` in the label column: 144 px from the text edge, label colour, no colon.
pub fn label_cell(label: &str) -> text::Text<'_> {
    text(column_label(label))
        .width(LABEL_COLUMN)
        .wrapping(Wrapping::None)
        .style(theme::text_label)
}

/// [`label_cell`], with `tip_text` over the label's words when given (TT-2a). The cell keeps
/// its width, so the row does not move.
fn tipped_label_cell<'a>(label: &'a str, tip_text: Option<&'a str>) -> Element<'a, Message> {
    match tip_text {
        None => label_cell(label).into(),
        Some(tip_text) => container(tip(
            text(column_label(label))
                .wrapping(Wrapping::None)
                .style(theme::text_label),
            tip_text,
            tooltip::Position::Top,
        ))
        .width(LABEL_COLUMN)
        .into(),
    }
}

/// `label` | `control` on the shared columns, centred on one row.
pub fn labeled_row<'a>(
    label: &'a str,
    control: impl Into<Element<'a, Message>>,
) -> iced::widget::Row<'a, Message> {
    labeled_row_tip(label, None, control)
}

/// [`labeled_row`] with `tip_text` on the label.
pub fn labeled_row_tip<'a>(
    label: &'a str,
    tip_text: Option<&'a str>,
    control: impl Into<Element<'a, Message>>,
) -> iced::widget::Row<'a, Message> {
    row![tipped_label_cell(label, tip_text), control.into()].align_y(Alignment::Center)
}

/// A slider's range, step and Ctrl/Cmd-click default. `field` is the JSON pointer of the
/// config field it edits, so a stage test can check `default` against the config's `Default`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SliderSpec {
    pub field: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub step: f32,
}

impl SliderSpec {
    pub const fn new(field: &'static str, min: f32, max: f32, default: f32, step: f32) -> Self {
        Self {
            field,
            min,
            max,
            default,
            step,
        }
    }

    pub const fn range(&self) -> std::ops::RangeInclusive<f32> {
        self.min..=self.max
    }
}

/// A slider, then its value right-aligned in the value column: all of a row right of its label.
/// Range and step come from `spec`; Ctrl/Cmd-click resets to `spec.default`.
pub fn slider_with_value<'a, F: 'a + Fn(f32) -> Message>(
    spec: SliderSpec,
    value: f32,
    on_change: F,
    shown: String,
) -> Element<'a, Message> {
    let key = slider_key(spec, &on_change(value));
    row![
        hint(
            slider(spec.range(), value, on_change)
                .width(Length::Fill)
                .height(SLIDER_HEIGHT)
                .step(spec.step)
                .default(spec.default)
                .style(theme::slider),
            key,
            tr!(hint_slider),
        ),
        text(shown)
            .width(VALUE_COLUMN)
            .align_x(Alignment::End)
            .wrapping(Wrapping::None)
            .style(theme::text_title),
    ]
    .height(ROW_HEIGHT)
    .align_y(Alignment::Center)
    .into()
}

/// `label` | slider | value on the shared columns: the label from the text edge, the value
/// right-aligned to the right edge.
pub fn labeled_slider<'a, F: 'a + Fn(f32) -> Message>(
    label: &'a str,
    spec: SliderSpec,
    value: f32,
    on_change: F,
    format: impl Fn(f32) -> String + 'a,
) -> Element<'a, Message> {
    labeled_slider_tip(label, None, spec, value, on_change, format)
}

/// [`labeled_slider`] with `tip_text` on the label; the slider keeps its status-slot hint.
pub fn labeled_slider_tip<'a, F: 'a + Fn(f32) -> Message>(
    label: &'a str,
    tip_text: Option<&'a str>,
    spec: SliderSpec,
    value: f32,
    on_change: F,
    format: impl Fn(f32) -> String + 'a,
) -> Element<'a, Message> {
    labeled_row_tip(
        label,
        tip_text,
        slider_with_value(spec, value, on_change, format(value)),
    )
    .height(ROW_HEIGHT)
    .into()
}

/// An EQ fader: both halves of the rail in the track colour, since its value is bipolar (S-8).
fn fader(theme: &iced::Theme, status: slider::Status) -> slider::Style {
    let mut style = theme::slider(theme, status);
    style.rail.backgrounds.0 = style.rail.backgrounds.1;
    style
}

/// A vertical fader: band name above (11 px, label colour), value below (11 px, title colour).
/// Range and step come from `spec`; Ctrl/Cmd-click resets to `spec.default`. `tip_text` goes on
/// the band name.
pub fn labeled_vertical_slider<'a, F: 'a + Fn(f32) -> Message>(
    label: String,
    tip_text: Option<&'a str>,
    spec: SliderSpec,
    value: f32,
    on_change: F,
    format: impl Fn(f32) -> String + 'a,
    height: f32,
) -> Element<'a, Message> {
    let key = slider_key(spec, &on_change(value));
    let name = text(label).size(TYPE_META).style(theme::text_label);
    let name = match tip_text {
        Some(tip_text) => tip(name, tip_text, tooltip::Position::Top),
        None => name.into(),
    };
    column![
        name,
        hint(
            vertical_slider(spec.range(), value, on_change)
                .height(height)
                .width(SLIDER_HEIGHT)
                .step(spec.step)
                .default(spec.default)
                .style(fader),
            key,
            tr!(hint_slider),
        ),
        text(format(value)).size(TYPE_META).style(theme::text_title),
    ]
    .spacing(SPACE_XS)
    .align_x(Alignment::Center)
    .into()
}

/// `faders` spread evenly over the slider column, each centred in an equal share (S-8, F-8).
pub fn fader_bank<'a>(
    faders: impl IntoIterator<Item = Element<'a, Message>>,
) -> Element<'a, Message> {
    let cells = faders.into_iter().map(|f| {
        container(f)
            .width(Length::Fill)
            .center_x(Length::Fill)
            .into()
    });
    row![
        Space::new().width(LABEL_COLUMN),
        row(cells).width(Length::Fill),
        Space::new().width(VALUE_COLUMN),
    ]
    .into()
}

/// A sub-head inside a stage body (Multiband's "Crossover", "Low Band"…): 13 px, text colour,
/// on the text edge, one row tall (S-9).
pub fn sub_head(label: &str) -> Element<'_, Message> {
    text(label)
        .size(TYPE_BODY)
        .height(ROW_HEIGHT)
        .align_y(Alignment::Center)
        .wrapping(Wrapping::None)
        .into()
}

/// GLYPH-1: px down (+) or up (−) that put a glyph's ink on the centre of its cell (`.0`), or
/// of the capitals of the body text beside it (`.1`), which draw about 1 px above their line's
/// centre. A font centres the line box, not the ink. ⏻ is the icon font's at `ICON_FONT_SIZE`,
/// the rest Inter's at `GLYPH_SIZE`.
fn glyph_nudge(glyph: &str) -> (f32, f32) {
    match glyph {
        "\u{23fb}" => (1.0, 0.0),
        "\u{2304}" => (-2.0, -3.0),
        "\u{203a}" => (0.0, -1.0),
        "\u{2191}" | "\u{2193}" => (0.5, 0.0),
        // ↩ ↪, on the bar words' baseline (user, RL-3d2 review).
        "\u{21a9}" | "\u{21aa}" => (1.0, 0.0),
        _ => (0.0, 0.0),
    }
}

/// ⌄ or › beside a word of body text: top-aligned with the word, it sits on the word's first
/// line with its ink on the centre of the capitals (GLYPH-1).
pub fn caret(glyph: &str) -> text::Text<'_> {
    // The font box stays centred in its line, so the line's height carries the nudge.
    let line = 2.0f32.mul_add(glyph_nudge(glyph).1, TYPE_BODY * 1.3);
    text(glyph)
        .font(EMBEDDED_FONT)
        .size(GLYPH_SIZE)
        .line_height(text::LineHeight::Absolute(line.into()))
        .style(theme::text_meta)
}

/// A glyph centred in a 22 × 22 cell, with no background at rest.
pub fn icon_button(
    icon: &str,
    message: Option<Message>,
    style: fn(&iced::Theme, button::Status) -> button::Style,
) -> Element<'_, Message> {
    sized_cell(icon, text(icon).size(GLYPH_SIZE), ICON_CELL, message, style)
}

/// ↑ ↓ ×: a glyph centred in a [`TARGET_CELL`] (WCAG 2.5.8).
pub fn target_button(
    glyph: &str,
    message: Option<Message>,
    style: fn(&iced::Theme, button::Status) -> button::Style,
) -> Element<'_, Message> {
    let drawn = text(glyph).size(GLYPH_SIZE);
    sized_cell(glyph, drawn, TARGET_CELL, message, style)
}

/// `drawn` (the glyph `mark` in its font and size) in a square cell, its ink on the centre.
fn sized_cell<'a>(
    mark: &str,
    drawn: text::Text<'a>,
    size: f32,
    message: Option<Message>,
    style: fn(&iced::Theme, button::Status) -> button::Style,
) -> Element<'a, Message> {
    let nudge = glyph_nudge(mark).0;
    button(
        drawn
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(size)
    .height(size)
    // The centred glyph moves by half the padding; the cell keeps its size.
    .padding(Padding {
        top: (2.0 * nudge).max(0.0),
        bottom: (-2.0 * nudge).max(0.0),
        ..Padding::ZERO
    })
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
    /// Device rate × oversampling, 0 while unknown: what a NAM stage's status is judged against.
    pub engine_rate: u32,
    /// A noise gate's activity dot (NG-4), `None` when it shows none.
    pub gate_dot: Option<DotState>,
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

/// [`dimmed`] when `dim`, otherwise `content` as it is.
pub fn dimmed_if<'a>(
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
    power_button(
        bypassed,
        Message::ToggleStageBypass(idx),
        tr!(stage_bypass_tooltip),
    )
}

/// ⏻ in a 22 px cell: the accent while on, the meta colour when bypassed.
pub fn power_button(bypassed: bool, message: Message, label: &str) -> Element<'_, Message> {
    let style = if bypassed {
        theme::bypass_off_button
    } else {
        theme::bypass_on_button
    };
    let drawn = icon(Icon::Power).size(ICON_FONT_SIZE);
    tip(
        sized_cell(Icon::Power.glyph(), drawn, ICON_CELL, Some(message), style),
        label,
        tooltip::Position::Bottom,
    )
}

/// `content` that puts `label` in the status slot while the pointer is on it (SS-7). `key`
/// names the control. A control has a tooltip or a hint, never both.
pub fn hint<'a>(
    content: impl Into<Element<'a, Message>>,
    key: HintKey,
    label: impl Into<Cow<'static, str>>,
) -> Element<'a, Message> {
    let text = label.into();
    mouse_area(content)
        .on_enter(StatusMessage::Hint { key, text }.into())
        .on_exit(StatusMessage::HintEnd(key).into())
        .into()
}

/// A slider's hint key: the stage its messages go to (read off one sample message) and its field.
const fn slider_key(spec: SliderSpec, sample: &Message) -> HintKey {
    let stage = match sample {
        Message::Stage(idx, _) => Some(*idx),
        _ => None,
    };
    HintKey::Slider {
        stage,
        field: spec.field,
    }
}

/// `content` with `label` in a panel beside it after [`TOOLTIP_DELAY`]; layout is unchanged.
pub fn tip<'a>(
    content: impl Into<Element<'a, Message>>,
    label: &'a str,
    position: tooltip::Position,
) -> Element<'a, Message> {
    tooltip(
        content,
        container(text(label).size(TYPE_META).wrapping(Wrapping::Word))
            .max_width(TOOLTIP_MAX_WIDTH)
            .padding([SPACE_XS, SPACE_S])
            .style(theme::panel),
        position,
    )
    .gap(SPACE_XS)
    .delay(TOOLTIP_DELAY)
    .into()
}

/// The title in natural case, 14 px SemiBold (H-2), then "BYPASSED" in the meta colour or the
/// gate dot of the stage at the given position.
fn stage_title<'a>(
    title: &str,
    bypassed: bool,
    theme: ColorTheme,
    dot: Option<(usize, DotState)>,
) -> Element<'a, Message> {
    let name = text(title.to_owned())
        .size(TYPE_HEAD)
        .font(HEAD_FONT)
        .style(theme::text_title)
        .wrapping(Wrapping::WordOrGlyph);
    titled_with(name, bypassed, stage_tag(bypassed, dot), theme)
}

/// The "BYPASSED" tag shown after a bypassed stage's title, so bypass is not colour alone.
fn bypassed_tag(bypassed: bool) -> Option<String> {
    bypassed.then(|| tr!(bypassed).to_uppercase())
}

/// The word after a title, in capitals: `BYPASSED`, or a NAM link row's warning (AM-5).
#[derive(Debug, Clone, PartialEq, Eq)]
enum TitleTag {
    Bypassed(String),
    Warning(String),
    /// A gate's activity dot: its chain position and state (D-1).
    Dot(usize, DotState),
}

/// Bypassed wins: a stage out of the signal path shows only `BYPASSED` (AM-5, SG-11).
fn title_tag(bypassed: bool, warning: Option<String>) -> Option<TitleTag> {
    if bypassed {
        bypassed_tag(true).map(TitleTag::Bypassed)
    } else {
        warning.map(TitleTag::Warning)
    }
}

/// Bypassed wins over the gate dot as well (D-4).
fn stage_tag(bypassed: bool, dot: Option<(usize, DotState)>) -> Option<TitleTag> {
    if bypassed {
        bypassed_tag(true).map(TitleTag::Bypassed)
    } else {
        dot.map(|(stage, state)| TitleTag::Dot(stage, state))
    }
}

/// `name` (dimmed if bypassed) then `tag`, meta for bypassed and warning colour for a warning.
fn titled_with<'a>(
    name: impl Into<Element<'a, Message>>,
    bypassed: bool,
    tag: Option<TitleTag>,
    theme: ColorTheme,
) -> Element<'a, Message> {
    let mut title_row = row![dimmed_if(bypassed, theme, name)]
        .spacing(SPACE_M)
        .align_y(Alignment::Center);
    if let Some(tag) = tag {
        let words = |words: String, style: fn(&iced::Theme) -> text::Style| {
            text(words)
                .size(TYPE_META)
                .style(style)
                .wrapping(Wrapping::None)
                .into()
        };
        let tag: Element<'a, Message> = match tag {
            TitleTag::Bypassed(w) => words(w, theme::text_meta),
            TitleTag::Warning(w) => words(w, theme::text_warning),
            TitleTag::Dot(stage, state) => gate_dot::view(stage, state),
        };
        title_row = title_row.push(tag);
    }
    container(title_row).width(Length::Fill).into()
}

fn move_button(glyph: &str, message: Option<Message>) -> Element<'_, Message> {
    target_button(glyph, message, theme::icon_button)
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
            stage_title(
                title,
                state.bypassed,
                state.theme,
                state.gate_dot.map(|d| (idx, d))
            )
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
        // Set apart from ↓, since a remove has no undo (audit finding 7).
        HeaderSlot::Remove => row![
            Space::new().width(REMOVE_GAP),
            target_button("×", Some(Message::RemoveStage(idx)), theme::remove_button),
        ]
        .into(),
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
    .height(TARGET_CELL)
    .align_y(Alignment::Center)
    .into()
}

/// K-3 on a band that grows with a wrapped title (NU-1): the `NamPane` slots, `title` (the
/// caller's, so it can dim and wrap its own way) in the title slot, every cell on the first line.
pub fn nam_pane_header<'a>(
    title: impl Into<Element<'a, Message>>,
    idx: usize,
    bypassed: bool,
    (can_move_up, can_move_down): (bool, bool),
) -> Element<'a, Message> {
    // Only the title slot reads the theme, rate and dot; the caller draws the title.
    let state = StageViewState {
        is_collapsed: false,
        can_move_up,
        can_move_down,
        bypassed,
        theme: ColorTheme::DEFAULT,
        engine_rate: 0,
        gate_dot: None,
    };
    let mut title = Some(title.into());
    let cells = header_slots(HeaderKind::NamPane)
        .iter()
        .map(|&slot| match slot {
            HeaderSlot::Title => row![Space::new().width(SPACE_S), title.take()]
                .width(Length::Fill)
                .into(),
            // ⏻ centred on the first line's 24 px, as ↑ ↓ × are.
            HeaderSlot::Bypass => container(bypass_button(idx, bypassed))
                .height(TARGET_CELL)
                .align_y(Alignment::Center)
                .into(),
            // The tooltip sits on × only, not on the gap before it.
            HeaderSlot::Remove => row![
                Space::new().width(REMOVE_GAP),
                tip(
                    target_button("×", Some(Message::RemoveStage(idx)), theme::remove_button),
                    tr!(nam_remove_stage_tip),
                    tooltip::Position::Bottom,
                ),
            ]
            .into(),
            _ => header_slot(slot, "", idx, &state),
        });
    container(row(cells).align_y(Alignment::Start))
        .padding(header_padding())
        .width(Length::Fill)
        .style(theme::band_on_rail)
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

/// A stage drawn as one row with no body: [⏻] label [tag] [Open ›] [↑] [↓] [×].
///
/// The collapse cell is left empty so ⏻ and the label line up with every stage header; the
/// rail plus its band (H-10). `warning` is the tag unless the stage is bypassed (AM-5).
pub fn stage_link_row<'a>(
    label: String,
    warning: Option<String>,
    idx: usize,
    state: &StageViewState,
    open_label: &'a str,
    on_open: Message,
) -> Element<'a, Message> {
    let content = row![
        Space::new().width(ICON_CELL),
        bypass_button(idx, state.bypassed),
        Space::new().width(SPACE_S),
        titled_with(
            text(label)
                .size(TYPE_HEAD)
                .font(HEAD_FONT)
                .style(theme::text_title)
                .wrapping(Wrapping::WordOrGlyph),
            state.bypassed,
            title_tag(state.bypassed, warning),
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

    with_rail(state.bypassed, on_stage_band(content))
}

/// A unit with an on/off state but no place in the chain (the cabinet, C-A): rail, band with
/// [⏻] title in the stage columns (no collapse, move or remove), body dimmed when bypassed.
pub fn rail_unit<'a>(
    title: &str,
    bypassed: bool,
    theme: ColorTheme,
    power: (Message, &'a str),
    body: Element<'a, Message>,
) -> Element<'a, Message> {
    let (on_power, label) = power;
    let header = row![
        Space::new().width(ICON_CELL),
        power_button(bypassed, on_power, label),
        Space::new().width(SPACE_S),
        stage_title(title, bypassed, theme, None),
    ];
    unit_on_rail(header, bypassed, dimmed_if(bypassed, theme, body))
}

/// A rail unit whose body holds its own switch (Pitch Shift, Input Filters, IN-2, IN-4).
///
/// The collapse and power cells stay empty; an `off` unit has a grey rail and a dim title but
/// no `BYPASSED` tag, and the body never dims.
pub fn switchless_rail_unit<'a>(
    title: &str,
    off: bool,
    theme: ColorTheme,
    body: Element<'a, Message>,
) -> Element<'a, Message> {
    let name = text(title.to_owned())
        .size(TYPE_HEAD)
        .font(HEAD_FONT)
        .style(theme::text_title)
        .wrapping(Wrapping::WordOrGlyph);
    let header = row![
        Space::new().width(ICON_CELL + ICON_CELL + SPACE_S),
        titled_with(name, off, None, theme),
    ];
    unit_on_rail(header, off, body)
}

/// `header` on the band and `body` on the text edge below it, all on the rail.
fn unit_on_rail<'a>(
    header: iced::widget::Row<'a, Message>,
    off: bool,
    body: Element<'a, Message>,
) -> Element<'a, Message> {
    let content = column![
        on_stage_band(header.height(ICON_CELL).align_y(Alignment::Center)),
        container(body).padding(body_padding()),
    ]
    .spacing(SPACE_XS);
    with_rail(off, content)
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

    with_rail(state.bypassed, content)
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
    column![head, body].spacing(SPACE_XS).into()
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

/// A [`styled_pick_list`] that takes no input, drawn by hand (F-5: `pick_list` has no
/// disabled state): the same box, `label` and the handle in the disabled colour.
pub fn locked_pick<'a>(label: &str, width: impl Into<Length>) -> Element<'a, Message> {
    container(
        row![
            text(label.to_owned())
                .size(TYPE_BODY)
                .wrapping(Wrapping::None)
                .style(theme::text_disabled),
            Space::new().width(Length::Fill),
            text("\u{2304}")
                .size(GLYPH_SIZE)
                .font(EMBEDDED_FONT)
                .style(theme::text_disabled),
        ]
        .align_y(Alignment::Center),
    )
    .width(width)
    .height(theme::FIELD_HEIGHT)
    .padding([PICK_LIST_PAD_Y, SPACE_M])
    .align_y(Alignment::Center)
    .clip(true)
    .style(|t: &iced::Theme| {
        container::Style::default()
            .background(theme::Palette::of(t).field)
            .border(iced::Border::default().rounded(theme::RADIUS))
    })
    .into()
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
    labeled_picker_tip(label, None, options, selected, on_change)
}

/// [`labeled_picker`] with `tip_text` on the label.
pub fn labeled_picker_tip<'a, T>(
    label: &'a str,
    tip_text: Option<&'a str>,
    options: impl Into<Vec<T>>,
    selected: Option<T>,
    on_change: impl Fn(T) -> Message + 'a,
) -> Element<'a, Message>
where
    T: ToString + PartialEq + Clone + 'a,
{
    labeled_row_tip(
        label,
        tip_text,
        styled_pick_list(options, selected, on_change).width(Length::Fill),
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_handle_shows_hover_between_rest_and_drag() {
        // Halfway from the title colour to the accent, worked by hand from the palettes:
        // Rail (#ecebe8 + #e8743b) / 2, Tokyo Night (#c0caf5 + #2ac3de) / 2.
        for (kind, hover) in [
            (ColorTheme::Rail, [234.0, 175.5, 145.5]),
            (ColorTheme::TokyoNight, [117.0, 198.5, 233.5]),
        ] {
            let theme = kind.theme();
            let handle = |status| match theme::slider(&theme, status).handle.background {
                iced::Background::Color(c) => c,
                other => panic!("{other:?}"),
            };
            let hovered = handle(slider::Status::Hovered);
            for (got, want) in [hovered.r, hovered.g, hovered.b].into_iter().zip(hover) {
                assert!(
                    got.mul_add(255.0, -want).abs() < 0.01,
                    "{kind:?}: {hovered:?}"
                );
            }
            assert!(
                (hovered.a - 1.0).abs() < f32::EPSILON,
                "{kind:?} hover is opaque"
            );
            assert_ne!(hovered, handle(slider::Status::Active), "{kind:?}");
            assert_ne!(hovered, handle(slider::Status::Dragged), "{kind:?}");
        }
    }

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
    fn values_end_7_px_inside_the_band() {
        // G-4: band edge 780, values 773 at 800 wide. The band edge itself is measured in
        // renders (`scenes::tests::bands_end_on_the_hairline_whether_or_not_the_list_scrolls`).
        assert!((780.0 - body_padding().right - 773.0).abs() < f32::EPSILON);
    }

    #[test]
    fn column_labels_lose_a_trailing_colon_in_en_and_zh() {
        // RL-2 §L: "Clipper:" and "IR:" lose it; ZH uses the full-width colon.
        assert_eq!(column_label("Clipper:"), "Clipper");
        assert_eq!(column_label("Oversampling Factor:"), "Oversampling Factor");
        assert_eq!(column_label("削波器："), "削波器");
        assert_eq!(column_label("过采样倍数:"), "过采样倍数");
        assert_eq!(column_label("Gain"), "Gain");
        // Only a trailing colon goes; inline ones stay.
        assert_eq!(column_label("Ratio 4:1"), "Ratio 4:1");
    }

    #[test]
    fn every_colon_label_in_both_languages_is_trimmed() {
        // The keys drawn in a label column that carry a colon today, read from both tables
        // directly (switching the global language would race the render tests).
        for t in [&crate::i18n::EN, &crate::i18n::ZH_CN] {
            for label in [
                t.clipper,
                t.model,
                t.type_label,
                t.ir,
                t.oversampling_factor,
            ] {
                let shown = column_label(label);
                assert!(
                    !shown.ends_with(':') && !shown.ends_with('\u{ff1a}'),
                    "{label:?} is drawn as {shown:?}"
                );
                assert!(!shown.is_empty());
            }
        }
    }

    #[test]
    fn stage_header_cells_fit_the_band() {
        // H-10: a 24 px band holds the 22 px icon cells and the 24 px ↑ ↓ × (IX-2).
        const { assert!(HEADER_HEIGHT >= ICON_CELL) };
        const { assert!(HEADER_HEIGHT >= TARGET_CELL) };
        assert!((HEADER_HEIGHT - 24.0).abs() < f32::EPSILON);
    }

    #[test]
    fn move_and_remove_are_24_px_targets_with_remove_set_apart() {
        // IX-2, audit finding 7: WCAG 2.5.8's 24 × 24, and 8 px between ↓ and ×.
        assert!((TARGET_CELL - 24.0).abs() < f32::EPSILON);
        assert!((REMOVE_GAP - 8.0).abs() < f32::EPSILON);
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
    fn a_bypassed_link_row_shows_only_bypassed() {
        // AM-5: the warning goes where BYPASSED goes, and BYPASSED wins.
        crate::i18n::set_language(crate::i18n::Language::English);
        let warning = || Some("MODEL NOT FOUND".to_owned());
        assert_eq!(
            title_tag(false, warning()),
            Some(TitleTag::Warning("MODEL NOT FOUND".into()))
        );
        assert_eq!(
            title_tag(true, warning()),
            Some(TitleTag::Bypassed("BYPASSED".into()))
        );
        assert_eq!(title_tag(false, None), None);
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

    #[test]
    #[cfg(feature = "render")]
    fn the_nam_pane_remove_has_a_tooltip_and_its_gap_does_not() {
        use crate::scenes::render::render_element_hovered;
        use iced::{Point, Size};
        // Rows of the tooltip panel (the field colour) below the one-line 24 px band.
        let theme = ColorTheme::Rail;
        let [r, g, b, _] = theme.palette().field.into_rgba8();
        let size = Size::new(400.0, 120.0);
        let panel_rows = |x: f32| {
            let header = nam_pane_header(text("NAM 1"), 0, false, (true, true));
            let img = render_element_hovered(header, size, &theme.theme(), Point::new(x, 12.0))
                .expect("render");
            (TARGET_CELL as u32 + 1..img.height)
                .filter(|&y| {
                    (0..img.width).any(|x| {
                        let i = ((y * img.width + x) * 4) as usize;
                        img.rgba[i..i + 3] == [r, g, b]
                    })
                })
                .count()
        };
        // × is the last 24 px cell; the 8 px gap is just before it.
        let remove = size.width - TARGET_CELL / 2.0;
        let gap = REMOVE_GAP.mul_add(-0.5, size.width - TARGET_CELL);
        assert!(panel_rows(remove) > 0, "no tooltip on the pane's ×");
        assert_eq!(panel_rows(gap), 0, "the gap before × opened a tooltip");
    }
}
