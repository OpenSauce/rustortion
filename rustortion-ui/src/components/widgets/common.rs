use std::sync::LazyLock;

use crate::font::{Icon, icon};
use crate::messages::Message;
use crate::tr;
use iced::theme::{Palette, palette};
use iced::widget::text::Wrapping;
use iced::widget::{
    Space, button, column, container, pick_list, row, rule, slider, text, themer, tooltip,
    vertical_slider,
};
use iced::{Alignment, Color, Element, Length, Theme};

// ── Text sizes ──────────────────────────────────────────────────────────────
pub const TEXT_SIZE_SECTION_TITLE: f32 = 18.0;
pub const TEXT_SIZE_LABEL: f32 = 16.0;
pub const TEXT_SIZE_TAB: f32 = 15.0;
pub const TEXT_SIZE_INFO: f32 = 14.0;
pub const TEXT_SIZE_SMALL: f32 = 12.0;

// ── Spacing ─────────────────────────────────────────────────────────────────
pub const SPACING_TIGHT: f32 = 5.0;
pub const SPACING_NORMAL: f32 = 10.0;
pub const SPACING_WIDE: f32 = 15.0;
pub const SPACING_SECTION: f32 = 20.0;

// ── Padding ─────────────────────────────────────────────────────────────────
pub const PADDING_SMALL: f32 = 5.0;
pub const PADDING_NORMAL: f32 = 10.0;
pub const PADDING_LARGE: f32 = 20.0;

// ── Border radii ────────────────────────────────────────────────────────────
pub const BORDER_RADIUS_CARD: f32 = 5.0;
pub const BORDER_RADIUS_DIALOG: f32 = 10.0;

// ── Semantic colors ─────────────────────────────────────────────────────────
pub const COLOR_SUCCESS: Color = Color::from_rgb(0.3, 1.0, 0.3);
pub const COLOR_WARNING: Color = Color::from_rgb(1.0, 0.7, 0.3);
pub const COLOR_ERROR: Color = Color::from_rgb(1.0, 0.3, 0.3);
pub const COLOR_MUTED: Color = Color::from_rgb(0.5, 0.5, 0.5);
pub const COLOR_INACTIVE: Color = Color::from_rgb(0.4, 0.4, 0.4);
pub const COLOR_SUBTLE: Color = Color::from_rgb(0.7, 0.7, 0.7);

// ── Button dimensions ───────────────────────────────────────────────────────
pub const ICON_BUTTON_WIDTH: f32 = 30.0;
pub const TAB_BUTTON_PADDING: [f32; 2] = [8.0, 24.0];

pub fn labeled_slider<'a, F: 'a + Fn(f32) -> Message>(
    label: &'a str,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    on_change: F,
    format: impl Fn(f32) -> String + 'a,
    step: f32,
) -> Element<'a, Message> {
    row![
        text(label).width(Length::FillPortion(3)),
        slider(range, value, on_change)
            .width(Length::FillPortion(5))
            .step(step),
        text(format(value)).width(Length::FillPortion(2)),
    ]
    .spacing(SPACING_NORMAL)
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
        text(label).size(TEXT_SIZE_SMALL),
        vertical_slider(range, value, on_change)
            .height(height)
            .step(step),
        text(format(value)).size(TEXT_SIZE_SMALL),
    ]
    .spacing(SPACING_TIGHT)
    .align_x(Alignment::Center)
    .into()
}

pub fn icon_button(
    icon: &str,
    message: Option<Message>,
    style: fn(&Theme, button::Status) -> button::Style,
) -> Element<'_, Message> {
    // Centred across the whole 30 px: a 10 px content box pushed wide glyphs (▼) off centre.
    let btn = button(text(icon).width(Length::Fill).align_x(Alignment::Center))
        .width(Length::Fixed(ICON_BUTTON_WIDTH))
        .padding([PADDING_SMALL, 0.0])
        .style(style);

    if let Some(msg) = message {
        btn.on_press(msg).into()
    } else {
        btn.into()
    }
}

/// View state for a stage card — groups the boolean flags to avoid excessive parameters.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct StageViewState {
    pub is_collapsed: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub bypassed: bool,
}

// ── Card surface and bypass dimming (Design A K-1, K-5) ─────────────────────

/// Share of a colour kept when dimmed; the rest is the card surface (K-5).
const DIM_CONTENT_SHARE: f32 = 0.45;

/// The card fill (K-1): `background.weaker`.
fn card_surface(theme: &Theme) -> Color {
    theme.extended_palette().background.weaker.color
}

/// The card border colour (K-1): `background.strong`.
fn card_border(theme: &Theme) -> Color {
    theme.extended_palette().background.strong.color
}

/// K-1 surface shared by stage cards, link rows and section containers.
fn card_style(theme: &Theme) -> container::Style {
    container::Style::default()
        .background(card_surface(theme))
        .border(
            iced::Border::default()
                .color(card_border(theme))
                .width(1.0)
                .rounded(BORDER_RADIUS_CARD),
        )
}

/// `color` drawn at 45 % over the card surface, alpha kept.
fn dim_color(color: Color, surface: Color) -> Color {
    let mix = |c: f32, s: f32| c.mul_add(DIM_CONTENT_SHARE, s * (1.0 - DIM_CONTENT_SHARE));
    Color {
        r: mix(color.r, surface.r),
        g: mix(color.g, surface.g),
        b: mix(color.b, surface.b),
        a: color.a,
    }
}

/// `base` with every palette colour dimmed towards its card surface (K-5).
///
/// The extended palette is the base's, dimmed pair by pair: regenerating it from the dimmed
/// palette would push pair texts (pick lists, button labels) back to full contrast.
pub fn dim_theme(base: &Theme) -> Theme {
    let surface = card_surface(base);
    let dim = |c: Color| dim_color(c, surface);
    let p = base.palette();
    let ext = *base.extended_palette();
    Theme::custom_with_fn(
        format!("{base} (bypassed)"),
        Palette {
            background: dim(p.background),
            text: dim(p.text),
            primary: dim(p.primary),
            success: dim(p.success),
            warning: dim(p.warning),
            danger: dim(p.danger),
        },
        move |_| dim_extended(&ext, surface),
    )
}

fn dim_extended(e: &palette::Extended, surface: Color) -> palette::Extended {
    let pair = |p: palette::Pair| palette::Pair {
        color: dim_color(p.color, surface),
        text: dim_color(p.text, surface),
    };
    let b = &e.background;
    // Primary, Secondary, Success, Warning and Danger share the base/weak/strong shape.
    macro_rules! trio {
        ($ty:ident, $field:ident) => {
            palette::$ty {
                base: pair(e.$field.base),
                weak: pair(e.$field.weak),
                strong: pair(e.$field.strong),
            }
        };
    }
    palette::Extended {
        background: palette::Background {
            base: pair(b.base),
            weakest: pair(b.weakest),
            weaker: pair(b.weaker),
            weak: pair(b.weak),
            neutral: pair(b.neutral),
            strong: pair(b.strong),
            stronger: pair(b.stronger),
            strongest: pair(b.strongest),
        },
        primary: trio!(Primary, primary),
        secondary: trio!(Secondary, secondary),
        success: trio!(Success, success),
        warning: trio!(Warning, warning),
        danger: trio!(Danger, danger),
        is_dark: e.is_dark,
    }
}

/// Both hosts use Tokyo Night (F-4), so the dim theme is built once.
static DIM_THEME: LazyLock<Theme> = LazyLock::new(|| dim_theme(&Theme::TokyoNight));

/// `content` drawn through the dim theme; it stays interactive. The `text_color` makes
/// unstyled labels dim too, which `Themer` would otherwise inherit from the parent.
pub fn dimmed<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    themer(Some(DIM_THEME.clone()), content)
        .text_color(|t| t.palette().text)
        .into()
}

fn dimmed_if<'a>(dim: bool, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    if dim { dimmed(content) } else { content.into() }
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
    /// K-2: [▼/▶] [⏻] title · [↑] [↓] [×].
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

/// iced's default relative line height.
const DEFAULT_LINE_HEIGHT: f32 = 1.3;
const POWER_GLYPH_SIZE: f32 = 28.0;

fn bypass_button<'a>(idx: usize, bypassed: bool) -> Element<'a, Message> {
    let style = if bypassed {
        button::secondary
    } else {
        button::success
    };
    // Adwaita Mono's ⏻ is small at 16 px; enlarge it but keep the 16 px line box,
    // so the button stays as tall as the other icon buttons.
    let glyph = icon(Icon::Power)
        .size(POWER_GLYPH_SIZE)
        .line_height(text::LineHeight::Absolute(
            (TEXT_SIZE_LABEL * DEFAULT_LINE_HEIGHT).into(),
        ))
        .width(Length::Fill)
        .align_x(Alignment::Center);
    tooltip(
        button(glyph)
            .width(Length::Fixed(ICON_BUTTON_WIDTH))
            .padding([PADDING_SMALL, 0.0])
            .style(style)
            .on_press(Message::ToggleStageBypass(idx)),
        tr!(stage_bypass_tooltip),
        tooltip::Position::Bottom,
    )
    .into()
}

/// ↑/↓ are primary when the move is allowed, else secondary with no message.
fn move_button(glyph: &str, message: Option<Message>) -> Element<'_, Message> {
    match message {
        Some(msg) => icon_button(glyph, Some(msg), button::primary),
        None => icon_button(glyph, None, button::secondary),
    }
}

fn header_slot<'a>(
    slot: HeaderSlot,
    title: &str,
    idx: usize,
    state: &StageViewState,
) -> Element<'a, Message> {
    match slot {
        HeaderSlot::Collapse => icon_button(
            if state.is_collapsed { "▶" } else { "▼" },
            Some(Message::ToggleStageCollapse(idx)),
            button::secondary,
        ),
        HeaderSlot::Bypass => bypass_button(idx, state.bypassed),
        HeaderSlot::Title => dimmed_if(
            state.bypassed,
            text(title.to_owned())
                .size(TEXT_SIZE_SECTION_TITLE)
                .width(Length::Fill)
                .wrapping(Wrapping::WordOrGlyph),
        ),
        HeaderSlot::MoveUp => {
            move_button("↑", state.can_move_up.then_some(Message::MoveStageUp(idx)))
        }
        HeaderSlot::MoveDown => move_button(
            "↓",
            state.can_move_down.then_some(Message::MoveStageDown(idx)),
        ),
        HeaderSlot::Remove => icon_button("×", Some(Message::RemoveStage(idx)), button::danger),
    }
}

/// The shared stage header (K-2 for cards, K-3 for the NAM pane).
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
    .spacing(SPACING_TIGHT)
    .align_y(Alignment::Center)
    .into()
}

/// 5 px top and bottom for collapsed cards and link rows (K-4), 10 px for open cards; the
/// sides are always 10 px, so ⏻, titles and × line up across all three.
const fn card_padding(collapsed: bool) -> iced::Padding {
    let y = if collapsed {
        PADDING_SMALL
    } else {
        PADDING_NORMAL
    };
    iced::Padding {
        top: y,
        bottom: y,
        left: PADDING_NORMAL,
        right: PADDING_NORMAL,
    }
}

/// A stage drawn as one row with no body: [⏻] label [Open] [↑] [↓] [×], indented by
/// the collapse button's width so it lines up with the card headers.
pub fn stage_link_row<'a>(
    label: String,
    idx: usize,
    state: &StageViewState,
    open_label: &'a str,
    on_open: Message,
) -> Element<'a, Message> {
    let content = row![
        Space::new().width(ICON_BUTTON_WIDTH),
        bypass_button(idx, state.bypassed),
        dimmed_if(
            state.bypassed,
            text(label)
                .width(Length::Fill)
                .wrapping(Wrapping::WordOrGlyph),
        ),
        button(text(open_label))
            .on_press(on_open)
            .style(button::secondary),
        header_slot(HeaderSlot::MoveUp, "", idx, state),
        header_slot(HeaderSlot::MoveDown, "", idx, state),
        header_slot(HeaderSlot::Remove, "", idx, state),
    ]
    .spacing(SPACING_TIGHT)
    .align_y(Alignment::Center)
    .padding(card_padding(true));

    container(content)
        .width(Length::Fill)
        .style(card_style)
        .into()
}

/// A stage card: the K-2 header, then the body unless collapsed (K-4). A bypassed
/// card draws its body through the dim theme (K-5).
pub fn stage_card<'a>(
    stage_name: &'a str,
    idx: usize,
    state: StageViewState,
    body: impl FnOnce() -> Element<'a, Message>,
) -> Element<'a, Message> {
    let title = format!("{} {}", stage_name, idx + 1);
    let mut content =
        column![stage_header(&title, idx, &state, HeaderKind::Card)].spacing(SPACING_TIGHT);

    if !state.is_collapsed {
        content = content.push(dimmed_if(state.bypassed, body()));
    }

    container(content.padding(card_padding(state.is_collapsed)))
        .width(Length::Fill)
        .style(card_style)
        .into()
}

// ── Shared helpers ──────────────────────────────────────────────────────────

/// Section title with a horizontal rule underneath.
/// Used for IO tab sections, IR cabinet, dialog sub-sections, etc.
pub fn section_title(label: &str) -> Element<'_, Message> {
    column![
        text(label)
            .size(TEXT_SIZE_SECTION_TITLE)
            .style(|theme: &iced::Theme| iced::widget::text::Style {
                color: Some(theme.palette().text),
            }),
        rule::horizontal(1),
    ]
    .spacing(SPACING_TIGHT)
    .into()
}

/// Standard card container: the K-1 card surface, with padding.
pub fn section_container(content: Element<'_, Message>) -> Element<'_, Message> {
    container(content)
        .width(Length::Fill)
        .padding(PADDING_NORMAL)
        .style(card_style)
        .into()
}

/// Labeled pick list — mirrors `labeled_slider` but for dropdowns.
/// Uses the same 3/7 fill-portion layout.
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
        text(label).width(Length::FillPortion(3)),
        pick_list(options.into(), selected, on_change).width(Length::FillPortion(7)),
    ]
    .spacing(SPACING_NORMAL)
    .align_y(Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(rgb: u32) -> Color {
        let [_, r, g, b] = rgb.to_be_bytes();
        Color::from_rgb8(r, g, b)
    }

    /// Within 1.5/255 per channel: the spec's hex values are rounded.
    fn assert_close(actual: Color, expected: u32, what: &str) {
        let e = hex(expected);
        for (a, b) in [(actual.r, e.r), (actual.g, e.g), (actual.b, e.b)] {
            assert!(
                (a - b).abs() <= 1.5 / 255.0,
                "{what}: {actual:?} is not #{expected:06x}"
            );
        }
        assert!((actual.a - 1.0).abs() < f32::EPSILON, "{what}: alpha");
    }

    #[test]
    fn tokyo_night_card_surface_and_border_are_the_k1_colours() {
        // DESIGN.md K-1: surface #292b3e, border #3c3e5b.
        assert_close(card_surface(&Theme::TokyoNight), 0x0029_2b3e, "surface");
        assert_close(card_border(&Theme::TokyoNight), 0x003c_3e5b, "border");
    }

    #[test]
    fn dim_theme_is_tokyo_night_at_45_percent_over_the_card_surface() {
        // 0.45 × iced `Palette::TOKYO_NIGHT` + 0.55 × #292b3e, worked out by hand.
        let p = DIM_THEME.palette();
        assert_close(p.background, 0x0022_2433, "background");
        assert_close(p.text, 0x005c_627f, "text");
        assert_close(p.primary, 0x0029_6f86, "primary");
        assert_close(p.success, 0x005e_7452, "success");
        assert_close(p.warning, 0x007b_6651, "warning");
        assert_close(p.danger, 0x0086_4d62, "danger");
    }

    #[test]
    fn dim_theme_follows_its_base_theme() {
        // Another base gives another palette, each colour 45 % of the way from its surface.
        let base = Theme::Light;
        let surface = card_surface(&base);
        let (orig, dim) = (base.palette(), dim_theme(&base).palette());
        assert_ne!(dim.text, DIM_THEME.palette().text);
        for (o, d) in [(orig.text, dim.text), (orig.primary, dim.primary)] {
            for (o, d, s) in [
                (o.r, d.r, surface.r),
                (o.g, d.g, surface.g),
                (o.b, d.b, surface.b),
            ] {
                if (o - s).abs() > 0.05 {
                    let share = (d - s) / (o - s);
                    assert!((share - 0.45).abs() < 1e-3, "share {share}");
                }
            }
        }
    }

    #[test]
    fn dim_theme_dims_the_extended_pairs_too() {
        // Pick list text and primary button labels come from extended pairs; they must dim
        // like plain labels instead of being regenerated at full contrast.
        let surface = hex(0x0029_2b3e);
        let (orig, dim) = (
            Theme::TokyoNight.extended_palette(),
            DIM_THEME.extended_palette(),
        );
        for (o, d) in [
            (orig.background.weak.text, dim.background.weak.text),
            (orig.background.weak.color, dim.background.weak.color),
            (orig.primary.base.text, dim.primary.base.text),
            (orig.secondary.base.color, dim.secondary.base.color),
        ] {
            for (o, d, s) in [
                (o.r, d.r, surface.r),
                (o.g, d.g, surface.g),
                (o.b, d.b, surface.b),
            ] {
                let expected = 0.45f32.mul_add(o, 0.55 * s);
                assert!((d - expected).abs() <= 1.5 / 255.0, "{d} != {expected}");
            }
        }
    }

    #[test]
    fn cards_and_link_rows_share_their_side_insets() {
        // The link row pads like a collapsed card and leaves the collapse button's width
        // empty, so its ⏻ lines up with every card's.
        let (open, shut) = (card_padding(false), card_padding(true));
        assert!((open.left - shut.left).abs() < f32::EPSILON);
        assert!((open.right - shut.right).abs() < f32::EPSILON);
        assert!((shut.top - PADDING_SMALL).abs() < f32::EPSILON, "K-4");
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
