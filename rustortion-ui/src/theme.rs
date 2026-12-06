//! Colour themes, layout tokens and one style fn per widget kind (DS-1 direction 3, "Rail").
//!
//! A [`Palette`] is data: [`ColorTheme`] picks one, and [`Palette::to_theme`] stores it in an
//! iced [`Theme`]'s extended palette, so every style fn reads it back with [`Palette::of`].
//! The selection lives in the app state, never in a global, and the bypass dim theme (a
//! dimmed copy of the extended palette) dims every style fn for free.

use std::sync::LazyLock;

use iced::widget::{self, button, container, rule, text};
use iced::{Background, Border, Color, Theme, theme};

// ── Layout tokens (shared by every palette) ─────────────────────────────────

/// Type: meta lines, small-capital titles and tabs, body.
pub const TYPE_META: f32 = 11.0;
pub const TYPE_TITLE: f32 = 12.0;
pub const TYPE_BODY: f32 = 13.0;

pub const SPACE_XXS: f32 = 2.0;
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_S: f32 = 6.0;
pub const SPACE_M: f32 = 10.0;
pub const SPACE_L: f32 = 14.0;

/// Window edge to content, both sides.
pub const GUTTER: f32 = 20.0;
pub const RAIL_WIDTH: f32 = 3.0;
pub const RAIL_GAP: f32 = 7.0;
/// Where stage text starts: the same edge as text inside a field.
pub const TEXT_EDGE: f32 = GUTTER + RAIL_WIDTH + RAIL_GAP;
/// Where stage titles (and Collapse All) start.
pub const TITLE_EDGE: f32 = 74.0;
/// Text edge to the start of a row's control (slider, pick list): 30 → 174.
pub const LABEL_COLUMN: f32 = 144.0;
/// End of a slider to the right edge of its value: 704 → 780.
pub const VALUE_COLUMN: f32 = 76.0;

/// One body row, and the gap that makes the 22 px row pitch.
pub const ROW_HEIGHT: f32 = 20.0;
pub const ROW_PITCH: f32 = 22.0;
pub const ROW_GAP: f32 = ROW_PITCH - ROW_HEIGHT;
/// A pick list inside a row; standalone controls (top bar) are 28.
pub const FIELD_HEIGHT: f32 = 22.0;
pub const CONTROL_HEIGHT: f32 = 28.0;
pub const STAGE_GAP: f32 = SPACE_L;

pub const RADIUS: f32 = 2.0;
pub const ICON_CELL: f32 = 22.0;
pub const GLYPH_SIZE: f32 = 14.0;
/// The shipped icon font's ⏻ and ⚙ are drawn small; 4 px over the body size evens them out.
pub const ICON_FONT_SIZE: f32 = 17.0;
/// How far a ghost glyph's hit box hangs past the grid line: half a cell minus half a glyph.
pub const GLYPH_OVERHANG: f32 = SPACE_S;

pub const SLIDER_RAIL: f32 = 2.0;
pub const SLIDER_HANDLE_WIDTH: u16 = 4;
pub const SLIDER_HEIGHT: f32 = 14.0;

pub const SCROLLBAR_WIDTH: f32 = 4.0;
/// Window edge to the outer edge of a list's scrollbar; the scrollbar sits in the gutter.
pub const SCROLLBAR_INSET: f32 = 8.0;

/// Fraction of a colour a bypassed stage keeps; the rest is the window colour (K-5).
pub const DIM_KEEP: f32 = 0.6;

// ── Palettes ────────────────────────────────────────────────────────────────

/// Every colour the style fns use, by role.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub window: Color,
    /// Fields, slider-less tracks and hover backgrounds.
    pub field: Color,
    /// Bypassed rail, tab track, pressed backgrounds.
    pub raised: Color,
    /// Slider track and scrollbar thumb.
    pub track: Color,
    /// Stage titles, active tab, slider handle.
    pub title: Color,
    /// Labels, values and button words.
    pub text: Color,
    /// Quiet lines, idle glyphs, inactive tabs, a slider's fill at rest.
    pub meta: Color,
    pub disabled: Color,
    /// On, selected and current value.
    pub accent: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
}

const fn rgb(hex: u32) -> Color {
    let [_, r, g, b] = hex.to_be_bytes();
    Color::from_rgb8(r, g, b)
}

/// Charcoal and rust (DS-1 §3).
pub const RAIL: Palette = Palette {
    window: rgb(0x16_1617),
    field: rgb(0x24_2426),
    raised: rgb(0x35_3538),
    track: rgb(0x3b_3b3f),
    title: rgb(0xec_ebe8),
    text: rgb(0xb9_b7b1),
    meta: rgb(0x8a_8882),
    disabled: rgb(0x57_5651),
    accent: rgb(0xe8_743b),
    success: rgb(0x8c_c265),
    warning: rgb(0xe3_c04a),
    danger: rgb(0xf0_506e),
};

/// The Rail layout in Tokyo Night colours (DS-1 §1); hairline grey is the raised role and
/// fields double as tracks, as §1 draws them.
pub const TOKYO_NIGHT: Palette = Palette {
    window: rgb(0x1a_1b26),
    field: rgb(0x24_283b),
    raised: rgb(0x2a_2e42),
    track: rgb(0x24_283b),
    title: rgb(0xc0_caf5),
    text: rgb(0x9a_a5ce),
    meta: rgb(0x7e_86b0),
    disabled: rgb(0x41_4868),
    accent: rgb(0x2a_c3de),
    success: rgb(0x9e_ce6a),
    warning: rgb(0xe0_af68),
    danger: rgb(0xf7_768e),
};

impl Palette {
    /// An iced theme carrying this palette in its extended palette (see [`Palette::of`]).
    pub fn to_theme(self, name: &'static str) -> Theme {
        let base = theme::Palette {
            background: self.window,
            text: self.text,
            primary: self.accent,
            success: self.success,
            warning: self.warning,
            danger: self.danger,
        };
        Theme::custom_with_fn(name, base, move |p| self.extend(p))
    }

    /// iced's generated palette with our roles written into fixed slots; stock widgets that
    /// read those slots get sensible colours too.
    fn extend(self, base: theme::Palette) -> theme::palette::Extended {
        let mut e = theme::palette::Extended::generate(base);
        let b = &mut e.background;
        b.base.color = self.window;
        b.base.text = self.text;
        b.weak.color = self.field;
        b.weak.text = self.text;
        b.strong.color = self.raised;
        b.strong.text = self.title;
        b.stronger.color = self.track;
        b.stronger.text = self.title;
        e.primary.base.color = self.accent;
        e.primary.base.text = self.window;
        e.secondary.strong.color = self.title;
        e.secondary.base.color = self.meta;
        e.secondary.weak.color = self.disabled;
        e.success.base.color = self.success;
        e.warning.base.color = self.warning;
        e.danger.base.color = self.danger;
        e
    }

    /// The palette a theme made by [`Palette::to_theme`] carries, dimmed if the theme is.
    pub fn of(theme: &Theme) -> Self {
        let e = theme.extended_palette();
        let b = &e.background;
        Self {
            window: b.base.color,
            field: b.weak.color,
            raised: b.strong.color,
            track: b.stronger.color,
            title: e.secondary.strong.color,
            text: b.base.text,
            meta: e.secondary.base.color,
            disabled: e.secondary.weak.color,
            accent: e.primary.base.color,
            success: e.success.base.color,
            warning: e.warning.base.color,
            danger: e.danger.base.color,
        }
    }
}

/// Which palette the GUI draws with; part of the app state, so two plugin windows may differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorTheme {
    Rail,
    TokyoNight,
}

impl Default for ColorTheme {
    fn default() -> Self {
        Self::DEFAULT
    }
}

static RAIL_THEME: LazyLock<Theme> = LazyLock::new(|| RAIL.to_theme("Rustortion Rail"));
static TOKYO_NIGHT_THEME: LazyLock<Theme> =
    LazyLock::new(|| TOKYO_NIGHT.to_theme("Rustortion Tokyo Night"));
static RAIL_DIM: LazyLock<Theme> = LazyLock::new(|| dim_theme(&RAIL_THEME));
static TOKYO_NIGHT_DIM: LazyLock<Theme> = LazyLock::new(|| dim_theme(&TOKYO_NIGHT_THEME));

impl ColorTheme {
    pub const ALL: [Self; 2] = [Self::Rail, Self::TokyoNight];
    /// Tokyo Night until the charcoal palette is finished (RL-1 update 2).
    pub const DEFAULT: Self = Self::TokyoNight;

    pub const fn palette(self) -> &'static Palette {
        match self {
            Self::Rail => &RAIL,
            Self::TokyoNight => &TOKYO_NIGHT,
        }
    }

    /// The iced theme to hand the shell (cheap: the custom theme is behind an `Arc`).
    pub fn theme(self) -> Theme {
        match self {
            Self::Rail => RAIL_THEME.clone(),
            Self::TokyoNight => TOKYO_NIGHT_THEME.clone(),
        }
    }

    /// The same theme with every colour dimmed, for bypassed stage bodies.
    pub fn dimmed(self) -> &'static Theme {
        match self {
            Self::Rail => &RAIL_DIM,
            Self::TokyoNight => &TOKYO_NIGHT_DIM,
        }
    }
}

// ── Dimming (Design A K-5) ──────────────────────────────────────────────────

/// `color` at [`DIM_KEEP`] over `toward`, alpha kept.
pub fn dim_color(color: Color, toward: Color) -> Color {
    let mix = |c: f32, s: f32| c.mul_add(DIM_KEEP, s * (1.0 - DIM_KEEP));
    Color {
        r: mix(color.r, toward.r),
        g: mix(color.g, toward.g),
        b: mix(color.b, toward.b),
        a: color.a,
    }
}

/// `base` with every colour, extended pairs included, dimmed towards its window colour.
/// Regenerating the extended palette from a dimmed base would undo the dim on pair texts.
pub fn dim_theme(base: &Theme) -> Theme {
    let toward = base.extended_palette().background.base.color;
    let dim = |c: Color| dim_color(c, toward);
    let p = base.palette();
    let ext = *base.extended_palette();
    Theme::custom_with_fn(
        format!("{base} (bypassed)"),
        theme::Palette {
            background: dim(p.background),
            text: dim(p.text),
            primary: dim(p.primary),
            success: dim(p.success),
            warning: dim(p.warning),
            danger: dim(p.danger),
        },
        move |_| dim_extended(&ext, toward),
    )
}

fn dim_extended(e: &theme::palette::Extended, toward: Color) -> theme::palette::Extended {
    use theme::palette;
    let pair = |p: palette::Pair| palette::Pair {
        color: dim_color(p.color, toward),
        text: dim_color(p.text, toward),
    };
    let b = &e.background;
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

// ── Buttons ─────────────────────────────────────────────────────────────────

const fn square() -> Border {
    Border {
        color: Color::TRANSPARENT,
        width: 0.0,
        radius: iced::border::Radius {
            top_left: RADIUS,
            top_right: RADIUS,
            bottom_right: RADIUS,
            bottom_left: RADIUS,
        },
    }
}

/// No background at rest; `idle` text, a field-coloured box on hover, raised when pressed.
fn ghost(p: &Palette, status: button::Status, idle: Color, hot: Color) -> button::Style {
    use button::Status::{Active, Disabled, Hovered, Pressed};
    let (background, text_color) = match status {
        Active => (None, idle),
        Hovered => (Some(p.field), hot),
        Pressed => (Some(p.raised), hot),
        Disabled => (None, p.disabled),
    };
    button::Style {
        background: background.map(Background::Color),
        text_color,
        border: square(),
        ..button::Style::default()
    }
}

/// A word: Save As…, Update, Collapse All.
pub fn text_button(theme: &Theme, status: button::Status) -> button::Style {
    let p = Palette::of(theme);
    ghost(&p, status, p.text, p.title)
}

/// A destructive word: red only once hovered.
pub fn danger_button(theme: &Theme, status: button::Status) -> button::Style {
    let p = Palette::of(theme);
    ghost(&p, status, p.text, p.danger)
}

/// A glyph (↑ ↓ ⌄ › ⚙): idle in the meta colour.
pub fn icon_button(theme: &Theme, status: button::Status) -> button::Style {
    let p = Palette::of(theme);
    ghost(&p, status, p.meta, p.title)
}

/// The remove glyph ×: red once hovered.
pub fn remove_button(theme: &Theme, status: button::Status) -> button::Style {
    let p = Palette::of(theme);
    ghost(&p, status, p.meta, p.danger)
}

/// ⏻ of a stage that is on: the accent.
pub fn bypass_on_button(theme: &Theme, status: button::Status) -> button::Style {
    let p = Palette::of(theme);
    ghost(&p, status, p.accent, p.accent)
}

/// ⏻ of a bypassed stage: it loses its colour.
pub fn bypass_off_button(theme: &Theme, status: button::Status) -> button::Style {
    let p = Palette::of(theme);
    ghost(&p, status, p.meta, p.title)
}

/// The open tab: title colour (the underline is RL-2).
pub fn tab_active(theme: &Theme, _status: button::Status) -> button::Style {
    let p = Palette::of(theme);
    button::Style {
        text_color: p.title,
        border: square(),
        ..button::Style::default()
    }
}

/// A closed tab: meta, brightening on hover.
pub fn tab_inactive(theme: &Theme, status: button::Status) -> button::Style {
    let p = Palette::of(theme);
    let text_color = match status {
        button::Status::Hovered | button::Status::Pressed => p.text,
        _ => p.meta,
    };
    button::Style {
        text_color,
        border: square(),
        ..button::Style::default()
    }
}

// ── Fields ──────────────────────────────────────────────────────────────────

pub fn pick_list(theme: &Theme, status: widget::pick_list::Status) -> widget::pick_list::Style {
    let p = Palette::of(theme);
    let (background, border) = match status {
        widget::pick_list::Status::Active => (p.field, square()),
        widget::pick_list::Status::Hovered => (p.raised, square()),
        widget::pick_list::Status::Opened { .. } => (p.field, square().color(p.accent).width(1.0)),
    };
    widget::pick_list::Style {
        text_color: p.text,
        placeholder_color: p.meta,
        handle_color: p.meta,
        background: Background::Color(background),
        border,
    }
}

pub fn menu(theme: &Theme) -> iced::overlay::menu::Style {
    let p = Palette::of(theme);
    iced::overlay::menu::Style {
        background: Background::Color(p.field),
        border: square(),
        text_color: p.text,
        selected_text_color: p.title,
        selected_background: Background::Color(p.raised),
        shadow: iced::Shadow::default(),
    }
}

pub fn text_input(theme: &Theme, status: widget::text_input::Status) -> widget::text_input::Style {
    let p = Palette::of(theme);
    let border = match status {
        widget::text_input::Status::Focused { .. } => square().color(p.accent).width(1.0),
        _ => square(),
    };
    widget::text_input::Style {
        background: Background::Color(p.field),
        border,
        icon: p.meta,
        placeholder: p.meta,
        value: if matches!(status, widget::text_input::Status::Disabled) {
            p.disabled
        } else {
            p.text
        },
        selection: Color { a: 0.4, ..p.accent },
    }
}

/// 2 px rail and a 4 px tick: neutral at rest, accent only while dragged.
pub fn slider(theme: &Theme, status: widget::slider::Status) -> widget::slider::Style {
    let p = Palette::of(theme);
    let (fill, handle) = match status {
        widget::slider::Status::Dragged => (p.accent, p.accent),
        _ => (p.meta, p.title),
    };
    widget::slider::Style {
        rail: widget::slider::Rail {
            backgrounds: (Background::Color(fill), Background::Color(p.track)),
            width: SLIDER_RAIL,
            border: Border::default(),
        },
        handle: widget::slider::Handle {
            shape: widget::slider::HandleShape::Rectangle {
                width: SLIDER_HANDLE_WIDTH,
                border_radius: 0.0.into(),
            },
            background: Background::Color(handle),
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
        },
    }
}

pub fn checkbox(theme: &Theme, status: widget::checkbox::Status) -> widget::checkbox::Style {
    let p = Palette::of(theme);
    let (checked, hovered, disabled) = match status {
        widget::checkbox::Status::Active { is_checked } => (is_checked, false, false),
        widget::checkbox::Status::Hovered { is_checked } => (is_checked, true, false),
        widget::checkbox::Status::Disabled { is_checked } => (is_checked, false, true),
    };
    let background = match (checked, hovered) {
        (true, _) => p.accent,
        (false, true) => p.raised,
        (false, false) => p.field,
    };
    widget::checkbox::Style {
        background: Background::Color(background),
        icon_color: p.window,
        border: square(),
        text_color: Some(if disabled { p.disabled } else { p.text }),
    }
}

/// A 4 px thumb and no track (pair with [`scrollbar`]).
pub fn scrollable(theme: &Theme, status: widget::scrollable::Status) -> widget::scrollable::Style {
    let p = Palette::of(theme);
    let thumb = match status {
        widget::scrollable::Status::Dragged { .. } => p.meta,
        _ => p.track,
    };
    let rail = widget::scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: widget::scrollable::Scroller {
            background: Background::Color(thumb),
            border: square(),
        },
    };
    widget::scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: widget::scrollable::AutoScroll {
            background: Background::Color(p.field),
            border: square(),
            shadow: iced::Shadow::default(),
            icon: p.text,
        },
    }
}

/// The 4 px scrollbar, embedded `spacing` px from the content.
pub fn scrollbar(spacing: f32) -> widget::scrollable::Direction {
    widget::scrollable::Direction::Vertical(
        widget::scrollable::Scrollbar::new()
            .width(SCROLLBAR_WIDTH)
            .scroller_width(SCROLLBAR_WIDTH)
            .spacing(spacing),
    )
}

pub fn rule(theme: &Theme) -> rule::Style {
    rule::Style {
        color: Palette::of(theme).raised,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    }
}

// ── Containers ──────────────────────────────────────────────────────────────

/// A stage's rail: the accent while the stage is on.
pub fn rail_on(theme: &Theme) -> container::Style {
    container::Style::default().background(Palette::of(theme).accent)
}

/// A bypassed stage's rail.
pub fn rail_off(theme: &Theme) -> container::Style {
    container::Style::default().background(Palette::of(theme).raised)
}

/// A meter's or bar's empty track.
pub fn track(theme: &Theme) -> container::Style {
    container::Style::default().background(Palette::of(theme).field)
}

/// Tooltips, dialogs and other boxes that sit on the window.
pub fn panel(theme: &Theme) -> container::Style {
    let p = Palette::of(theme);
    container::Style::default()
        .background(p.field)
        .border(square())
        .color(p.text)
}

/// A modal's backdrop over the window.
pub fn backdrop(theme: &Theme) -> container::Style {
    container::Style::default().background(Color {
        a: 0.7,
        ..Palette::of(theme).window
    })
}

/// A warning box: the warning colour faintly over the window.
pub fn warning_panel(theme: &Theme) -> container::Style {
    let p = Palette::of(theme);
    container::Style::default()
        .background(Color {
            a: 0.1,
            ..p.warning
        })
        .border(square())
}

// ── Text ────────────────────────────────────────────────────────────────────

const fn text_in(color: Color) -> text::Style {
    text::Style { color: Some(color) }
}

pub fn text_title(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).title)
}

pub fn text_body(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).text)
}

pub fn text_meta(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).meta)
}

pub fn text_disabled(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).disabled)
}

pub fn text_accent(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).accent)
}

pub fn text_success(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).success)
}

pub fn text_warning(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).warning)
}

pub fn text_danger(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).danger)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Within half a byte per channel: hand-worked values are rounded to the nearest byte.
    fn assert_hex(actual: Color, expected: u32, what: &str) {
        let e = rgb(expected);
        for (a, b) in [(actual.r, e.r), (actual.g, e.g), (actual.b, e.b)] {
            assert!(
                (a - b).abs() <= 0.51 / 255.0,
                "{what}: {actual:?} is not #{expected:06x}"
            );
        }
    }

    fn luminance(c: Color) -> f32 {
        let lin = |v: f32| {
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126f32.mul_add(lin(c.r), 0.7152f32.mul_add(lin(c.g), 0.0722 * lin(c.b)))
    }

    fn contrast(a: Color, b: Color) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn rail_palette_is_the_ds1_section_3_hexes() {
        // DS-1 directions.md §3.
        let p = RAIL;
        for (c, hex, what) in [
            (p.window, 0x16_1617, "window"),
            (p.field, 0x24_2426, "field"),
            (p.raised, 0x35_3538, "bypassed rail"),
            (p.track, 0x3b_3b3f, "slider track"),
            (p.title, 0xec_ebe8, "title"),
            (p.text, 0xb9_b7b1, "text"),
            (p.meta, 0x8a_8882, "meta"),
            (p.disabled, 0x57_5651, "disabled"),
            (p.accent, 0xe8_743b, "accent"),
            (p.success, 0x8c_c265, "green"),
            (p.warning, 0xe3_c04a, "yellow"),
            (p.danger, 0xf0_506e, "red"),
        ] {
            assert_hex(c, hex, what);
        }
    }

    #[test]
    fn tokyo_night_palette_uses_the_ds1_section_1_hexes_and_its_accent_rail() {
        // DS-1 directions.md §1; the RL-1 update makes #2ac3de the rail.
        let p = TOKYO_NIGHT;
        for (c, hex, what) in [
            (p.window, 0x1a_1b26, "window"),
            (p.field, 0x24_283b, "fields and tracks"),
            (p.title, 0xc0_caf5, "titles"),
            (p.text, 0x9a_a5ce, "labels and values"),
            (p.meta, 0x7e_86b0, "meta"),
            (p.disabled, 0x41_4868, "disabled"),
            (p.accent, 0x2a_c3de, "accent"),
            (p.success, 0x9e_ce6a, "green"),
            (p.warning, 0xe0_af68, "amber"),
            (p.danger, 0xf7_768e, "red"),
        ] {
            assert_hex(c, hex, what);
        }
    }

    #[test]
    fn meta_text_is_readable_on_the_window_in_both_palettes() {
        // §3 gives 5.1:1 for Rail's meta, §1 4.8:1 for Tokyo Night's.
        assert!((contrast(RAIL.meta, RAIL.window) - 5.1).abs() < 0.1);
        assert!((contrast(TOKYO_NIGHT.meta, TOKYO_NIGHT.window) - 4.8).abs() < 0.15);
    }

    #[test]
    fn each_palette_survives_the_trip_through_an_iced_theme() {
        for kind in ColorTheme::ALL {
            assert_eq!(Palette::of(&kind.theme()), *kind.palette(), "{kind:?}");
        }
    }

    #[test]
    fn tokyo_night_is_the_default_and_the_two_themes_differ() {
        // RL-1 update 2: Tokyo Night until the charcoal palette is finished.
        assert_eq!(ColorTheme::default(), ColorTheme::TokyoNight);
        assert_ne!(
            Palette::of(&ColorTheme::Rail.theme()).accent,
            Palette::of(&ColorTheme::TokyoNight.theme()).accent
        );
    }

    #[test]
    fn dim_theme_keeps_60_percent_over_the_window() {
        // 0.6 × colour + 0.4 × #161617, worked out by hand.
        let p = Palette::of(ColorTheme::Rail.dimmed());
        assert_hex(p.text, 0x78_7773, "text");
        assert_hex(p.accent, 0x94_4e2d, "accent");
        assert_hex(p.window, 0x16_1617, "window stays put");
        // Tokyo Night text #9aa5ce over #1a1b26.
        let t = Palette::of(ColorTheme::TokyoNight.dimmed());
        assert_hex(t.text, 0x67_6e8b, "tokyo text");
    }

    #[test]
    fn dim_theme_dims_the_extended_pairs_too() {
        // Pick list text and button labels come from extended pairs; they must dim like
        // plain labels instead of being regenerated at full contrast.
        let window = RAIL.window;
        let (orig, dim) = (
            *ColorTheme::Rail.theme().extended_palette(),
            *ColorTheme::Rail.dimmed().extended_palette(),
        );
        for (o, d) in [
            (orig.background.weak.text, dim.background.weak.text),
            (orig.background.weakest.color, dim.background.weakest.color),
            (orig.primary.strong.color, dim.primary.strong.color),
            (orig.danger.weak.text, dim.danger.weak.text),
        ] {
            for (o, d, s) in [
                (o.r, d.r, window.r),
                (o.g, d.g, window.g),
                (o.b, d.b, window.b),
            ] {
                let expected = 0.6f32.mul_add(o, 0.4 * s);
                assert!((d - expected).abs() <= 1.0 / 255.0, "{d} != {expected}");
            }
        }
    }

    #[test]
    fn slider_is_neutral_at_rest_and_accent_while_dragged() {
        let theme = ColorTheme::Rail.theme();
        let rest = slider(&theme, widget::slider::Status::Active);
        let drag = slider(&theme, widget::slider::Status::Dragged);
        assert_eq!(rest.rail.backgrounds.0, Background::Color(rgb(0x8a_8882)));
        assert_eq!(rest.rail.backgrounds.1, Background::Color(rgb(0x3b_3b3f)));
        assert_eq!(rest.handle.background, Background::Color(rgb(0xec_ebe8)));
        assert_eq!(drag.handle.background, Background::Color(rgb(0xe8_743b)));
        assert!(matches!(
            rest.handle.shape,
            widget::slider::HandleShape::Rectangle { width: 4, .. }
        ));
        assert!((rest.rail.width - 2.0).abs() < f32::EPSILON);
    }

    #[test]
    fn ghost_buttons_have_no_background_until_hovered() {
        let theme = ColorTheme::Rail.theme();
        for style in [text_button, danger_button, icon_button, remove_button] {
            assert_eq!(style(&theme, button::Status::Active).background, None);
            assert_eq!(
                style(&theme, button::Status::Hovered).background,
                Some(Background::Color(rgb(0x24_2426)))
            );
        }
        assert_eq!(
            danger_button(&theme, button::Status::Hovered).text_color,
            rgb(0xf0_506e)
        );
        assert_eq!(
            bypass_on_button(&theme, button::Status::Active).text_color,
            rgb(0xe8_743b)
        );
        assert_eq!(
            bypass_off_button(&theme, button::Status::Active).text_color,
            rgb(0x8a_8882)
        );
    }

    #[test]
    fn fields_show_their_value_in_the_label_colour() {
        // The DS-1 Rail mockup draws pick-list values in #b9b7b1, not the title colour.
        let theme = ColorTheme::Rail.theme();
        let style = pick_list(&theme, widget::pick_list::Status::Active);
        assert_eq!(style.text_color, rgb(0xb9_b7b1));
        assert_eq!(style.background, Background::Color(rgb(0x24_2426)));
    }

    #[test]
    fn style_fns_follow_the_theme_they_are_handed() {
        let tokyo = ColorTheme::TokyoNight.theme();
        assert_eq!(
            bypass_on_button(&tokyo, button::Status::Active).text_color,
            rgb(0x2a_c3de)
        );
        assert_eq!(
            rail_on(&tokyo).background,
            Some(Background::Color(rgb(0x2a_c3de)))
        );
    }

    #[test]
    fn the_text_edge_is_the_gutter_rail_and_gap() {
        // §3: rail at 20, stage text at 30, controls 174–704, values to 780 at 800 wide.
        assert!((TEXT_EDGE - 30.0).abs() < f32::EPSILON);
        assert!((TEXT_EDGE + LABEL_COLUMN - 174.0).abs() < f32::EPSILON);
        assert!((800.0 - GUTTER - VALUE_COLUMN - 704.0).abs() < f32::EPSILON);
    }
}
