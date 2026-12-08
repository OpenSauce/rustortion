//! Colour themes, layout tokens and one style fn per widget kind (DS-1 direction 3, "Rail").
//!
//! A [`Palette`] is data: [`ColorTheme`] picks one, and [`Palette::to_theme`] stores it in an
//! iced [`Theme`]'s extended palette, so every style fn reads it back with [`Palette::of`].
//! The selection lives in the app state, never in a global, and the bypass dim theme (a
//! dimmed copy of the extended palette) dims every style fn for free.

use std::sync::LazyLock;

use iced::time::Duration;
use iced::widget::{self, button, container, rule, text};
use iced::{Background, Border, Color, Theme, theme};

// ── Layout tokens (shared by every palette) ─────────────────────────────────

/// Type: meta lines, tabs, body.
pub const TYPE_META: f32 = 11.0;
pub const TYPE_TITLE: f32 = 12.0;
pub const TYPE_BODY: f32 = 13.0;
/// Stage titles and section heads (SemiBold, natural case), and dialog titles.
pub const TYPE_HEAD: f32 = 14.0;
pub const TYPE_DIALOG_TITLE: f32 = 16.0;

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
/// The narrower label column of a pane beside a list (the NAM stage pane, N-7).
pub const PANE_LABEL_COLUMN: f32 = 96.0;
/// A dialog sheet's label column, from the row inset to the field (D-3).
pub const DIALOG_LABEL_COLUMN: f32 = 176.0;
/// Sheet widths: Settings, MIDI and Hotkeys; the Tuner (D-1, H-13).
pub const SHEET_WIDTH: f32 = 640.0;
pub const TUNER_SHEET_WIDTH: f32 = 480.0;
/// The widest the content column grows; wider windows centre it (W-1).
pub const COLUMN_MAX: f32 = 1040.0;
/// "Output" / "Preset": the meter and the preset pick list both start at 74 (T-1).
pub const HEADER_LABEL_COLUMN: f32 = 54.0;
/// Between two tab words; the gap is part of the left word's hit area (T-5).
pub const TAB_GAP: f32 = 22.0;
/// A top-bar row, in both shells: a word button's height (G-5: rows 20–45 and 55–80).
pub const TOP_ROW_HEIGHT: f32 = 25.0;
/// End of a slider to the right edge of its value: 697 → 773.
pub const VALUE_COLUMN: f32 = 76.0;

/// One body row, and the gap that makes the 22 px row pitch.
pub const ROW_HEIGHT: f32 = 20.0;
pub const ROW_PITCH: f32 = 22.0;
pub const ROW_GAP: f32 = ROW_PITCH - ROW_HEIGHT;
/// A pick list inside a row.
pub const FIELD_HEIGHT: f32 = 22.0;
pub const STAGE_GAP: f32 = 16.0;
/// A stage header or section head, and the band behind it (H-10).
pub const HEADER_HEIGHT: f32 = 24.0;
/// Body text and values end this far inside the band's right edge.
pub const BODY_INSET: f32 = 7.0;
/// The output meter's bar.
pub const METER_HEIGHT: f32 = 6.0;
/// The open tab's underline, and the hairline under the tab row it sits on.
pub const TAB_UNDERLINE: f32 = 2.0;
pub const HAIRLINE: f32 = 1.0;

pub const RADIUS: f32 = 2.0;
pub const ICON_CELL: f32 = 22.0;
/// ↑ ↓ ×: the WCAG 2.5.8 minimum target, the band's height; × sits this far past ↓.
pub const TARGET_CELL: f32 = 24.0;
pub const REMOVE_GAP: f32 = 8.0;
pub const GLYPH_SIZE: f32 = 14.0;
/// The shipped icon font's ⏻ and ⚙ are drawn small; 4 px over the body size evens them out.
pub const ICON_FONT_SIZE: f32 = 17.0;
/// RL-1's × overhang; only `section_container` (the NAM pane) still pads it back.
pub const GLYPH_OVERHANG: f32 = SPACE_S;

pub const SLIDER_RAIL: f32 = 2.0;
pub const SLIDER_HANDLE_WIDTH: u16 = 4;
pub const SLIDER_HEIGHT: f32 = 14.0;

/// Tooltips wrap inside this width, and open after a hover this long.
pub const TOOLTIP_MAX_WIDTH: f32 = 280.0;
pub const TOOLTIP_DELAY: Duration = Duration::from_millis(500);

pub const SCROLLBAR_WIDTH: f32 = 4.0;
/// Window edge to the outer edge of a list's scrollbar; the scrollbar sits in the gutter.
pub const SCROLLBAR_INSET: f32 = 8.0;

/// Fraction of a colour a bypassed stage keeps; the rest is the window colour (K-5).
pub const DIM_KEEP: f32 = 0.6;
/// WCAG 1.4.3 for text and 1.4.11 for the parts of a control.
pub const TEXT_CONTRAST: f32 = 4.5;
pub const UI_CONTRAST: f32 = 3.0;

// ── Palettes ────────────────────────────────────────────────────────────────

/// Every colour the style fns use, by role.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub window: Color,
    /// Fields, slider-less tracks and hover backgrounds.
    pub field: Color,
    /// Bypassed rail, tab track, pressed backgrounds.
    pub raised: Color,
    /// Slider track and scrollbar thumb: 3:1 on the window (WCAG 1.4.11).
    pub track: Color,
    /// Stage titles, active tab, values, slider handle, confirm words.
    pub title: Color,
    /// Body text and button words.
    pub text: Color,
    /// Parameter labels, a step dimmer than text.
    pub label: Color,
    /// Quiet lines, idle glyphs, inactive tabs.
    pub meta: Color,
    pub disabled: Color,
    /// On, selected and current value.
    pub accent: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    /// The tonal band behind stage headers and section heads.
    pub band: Color,
    /// The hairline under the tab row.
    pub line: Color,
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
    track: rgb(0x65_6460),
    title: rgb(0xec_ebe8),
    text: rgb(0xb9_b7b1),
    label: rgb(0x9c_9a94),
    meta: rgb(0x8a_8882),
    disabled: rgb(0x57_5651),
    accent: rgb(0xe8_743b),
    success: rgb(0x8c_c265),
    warning: rgb(0xe3_c04a),
    danger: rgb(0xf0_506e),
    band: rgb(0x1f_1f21),
    line: rgb(0x2b_2b2e),
};

/// The Rail layout in Tokyo Night colours (DS-1 §1); hairline grey is the raised role. The
/// slider track is lighter than the fields so an accent fill does not swallow it (H-11).
pub const TOKYO_NIGHT: Palette = Palette {
    window: rgb(0x1a_1b26),
    field: rgb(0x24_283b),
    raised: rgb(0x2a_2e42),
    track: rgb(0x5f_6585),
    title: rgb(0xc0_caf5),
    text: rgb(0x9a_a5ce),
    label: rgb(0x88_91bb),
    meta: rgb(0x7e_86b0),
    disabled: rgb(0x41_4868),
    accent: rgb(0x2a_c3de),
    success: rgb(0x9e_ce6a),
    warning: rgb(0xe0_af68),
    danger: rgb(0xf7_768e),
    band: rgb(0x1f_2130),
    line: rgb(0x2a_2e42),
};

/// SauceEQ's dark look on the Rail layout (sauce-brand mapping).
pub const SAUCE_DARK: Palette = Palette {
    window: rgb(0x0b_0b0b),
    field: rgb(0x1f_1f1f),
    raised: rgb(0x35_3535),
    track: rgb(0x5f_5f5f),
    title: rgb(0xf2_f2f2),
    text: rgb(0xb1_b1b1),
    label: rgb(0x96_9696),
    meta: rgb(0x79_7979),
    disabled: rgb(0x4a_4a4a),
    accent: rgb(0xff_5caa),
    success: rgb(0x8c_c265),
    warning: rgb(0xe3_c04a),
    danger: rgb(0xf0_506e),
    band: rgb(0x13_1313),
    line: rgb(0x3e_3e3e),
};

/// SauceEQ's light look; the first light palette.
pub const SAUCE_LIGHT: Palette = Palette {
    window: rgb(0xff_ffff),
    field: rgb(0xe8_e3ee),
    raised: rgb(0xd2_cadd),
    track: rgb(0x97_90a0),
    title: rgb(0x1d_1524),
    text: rgb(0x5d_5469),
    label: rgb(0x65_5a77),
    meta: rgb(0x78_6f83),
    disabled: rgb(0xc1_bec6),
    accent: rgb(0xe0_107a),
    success: rgb(0x54_8133),
    warning: rgb(0x8d_7216),
    danger: rgb(0xe7_143b),
    band: rgb(0xf4_f1f7),
    line: rgb(0xbd_b3ca),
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
        // Slots iced leaves free (H-12).
        b.weakest.color = self.band;
        b.weaker.color = self.line;
        b.neutral.text = self.label;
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
            label: b.neutral.text,
            meta: e.secondary.base.color,
            disabled: e.secondary.weak.color,
            accent: e.primary.base.color,
            success: e.success.base.color,
            warning: e.warning.base.color,
            danger: e.danger.base.color,
            band: b.weakest.color,
            line: b.weaker.color,
        }
    }
}

/// Which palette the GUI draws with; part of the app state, so two plugin windows may differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorTheme {
    Rail,
    TokyoNight,
    SauceDark,
    SauceLight,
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
static SAUCE_DARK_THEME: LazyLock<Theme> =
    LazyLock::new(|| SAUCE_DARK.to_theme("Rustortion Sauce Dark"));
static SAUCE_LIGHT_THEME: LazyLock<Theme> =
    LazyLock::new(|| SAUCE_LIGHT.to_theme("Rustortion Sauce Light"));
static SAUCE_DARK_DIM: LazyLock<Theme> = LazyLock::new(|| dim_theme(&SAUCE_DARK_THEME));
static SAUCE_LIGHT_DIM: LazyLock<Theme> = LazyLock::new(|| dim_theme(&SAUCE_LIGHT_THEME));

impl ColorTheme {
    /// In the theme picker's order.
    pub const ALL: [Self; 4] = [
        Self::TokyoNight,
        Self::Rail,
        Self::SauceDark,
        Self::SauceLight,
    ];
    /// Tokyo Night until the charcoal palette is finished (RL-1 update 2).
    pub const DEFAULT: Self = Self::TokyoNight;

    /// The stable name in `settings.json` and the plugin state.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Rail => "rail",
            Self::TokyoNight => "tokyo_night",
            Self::SauceDark => "sauce_dark",
            Self::SauceLight => "sauce_light",
        }
    }

    /// The theme stored as `key`; anything else is [`ColorTheme::DEFAULT`].
    pub fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|t| t.key() == key)
            .unwrap_or(Self::DEFAULT)
    }

    pub const fn palette(self) -> &'static Palette {
        match self {
            Self::Rail => &RAIL,
            Self::TokyoNight => &TOKYO_NIGHT,
            Self::SauceDark => &SAUCE_DARK,
            Self::SauceLight => &SAUCE_LIGHT,
        }
    }

    /// The iced theme to hand the shell (cheap: the custom theme is behind an `Arc`).
    pub fn theme(self) -> Theme {
        match self {
            Self::Rail => RAIL_THEME.clone(),
            Self::TokyoNight => TOKYO_NIGHT_THEME.clone(),
            Self::SauceDark => SAUCE_DARK_THEME.clone(),
            Self::SauceLight => SAUCE_LIGHT_THEME.clone(),
        }
    }

    /// The same theme with every colour dimmed, for bypassed stage bodies.
    pub fn dimmed(self) -> &'static Theme {
        match self {
            Self::Rail => &RAIL_DIM,
            Self::TokyoNight => &TOKYO_NIGHT_DIM,
            Self::SauceDark => &SAUCE_DARK_DIM,
            Self::SauceLight => &SAUCE_LIGHT_DIM,
        }
    }
}

/// The proper name, the same in every language (P-1).
impl std::fmt::Display for ColorTheme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Rail => crate::tr!(theme_rail),
            Self::TokyoNight => crate::tr!(theme_tokyo_night),
            Self::SauceDark => crate::tr!(theme_sauce_dark),
            Self::SauceLight => crate::tr!(theme_sauce_light),
        })
    }
}

impl serde::Serialize for ColorTheme {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.key())
    }
}

/// Never fails: an unknown name or any other value is the default, so a newer file still loads.
impl<'de> serde::Deserialize<'de> for ColorTheme {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Stored {
            Name(String),
            Other(serde::de::IgnoredAny),
        }
        Ok(match Stored::deserialize(deserializer)? {
            Stored::Name(name) => Self::from_key(&name),
            Stored::Other(_) => Self::DEFAULT,
        })
    }
}

// ── Dimming (Design A K-5) ──────────────────────────────────────────────────

/// `color` at `keep` over `toward`, alpha kept.
fn mix(color: Color, toward: Color, keep: f32) -> Color {
    let m = |c: f32, s: f32| c.mul_add(keep, s * (1.0 - keep));
    Color {
        r: m(color.r, toward.r),
        g: m(color.g, toward.g),
        b: m(color.b, toward.b),
        a: color.a,
    }
}

/// `color` at [`DIM_KEEP`] over `toward`, alpha kept.
pub fn dim_color(color: Color, toward: Color) -> Color {
    mix(color, toward, DIM_KEEP)
}

/// WCAG 2.2 contrast ratio of two opaque colours (`(L1 + 0.05) / (L2 + 0.05)`).
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let luminance = |c: Color| {
        let lin = |v: f32| {
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126f32.mul_add(lin(c.r), 0.7152f32.mul_add(lin(c.g), 0.0722 * lin(c.b)))
    };
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Text in a bypassed body: the least of `color`, from [`DIM_KEEP`] up, that still reads at
/// 4.5:1 on `toward` (a hair over, so 8-bit rounding cannot take it under).
pub fn dim_text(color: Color, toward: Color) -> Color {
    (0u8..=40)
        .map(|step| {
            mix(
                color,
                toward,
                f32::from(step).mul_add(0.01, DIM_KEEP).min(1.0),
            )
        })
        .find(|c| contrast_ratio(*c, toward) >= TEXT_CONTRAST + 0.02)
        .unwrap_or(color)
}

/// `base` with every colour, extended pairs included, dimmed towards its window colour.
///
/// The accent becomes the dimmed text, so a bypassed body carries none (H-8). Text roles dim
/// only as far as 4.5:1 allows (IX-2). Regenerating the extended palette from a dimmed base
/// would undo the dim on pair texts.
pub fn dim_theme(base: &Theme) -> Theme {
    let toward = base.extended_palette().background.base.color;
    let dim = |c: Color| dim_color(c, toward);
    let p = base.palette();
    let ext = *base.extended_palette();
    Theme::custom_with_fn(
        format!("{base} (bypassed)"),
        theme::Palette {
            background: dim(p.background),
            text: dim_text(p.text, toward),
            primary: dim(p.text),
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
    let grey = |p: palette::Pair| palette::Pair {
        color: dim_color(b.base.text, toward),
        ..pair(p)
    };
    let mut out = palette::Extended {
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
        primary: palette::Primary {
            base: grey(e.primary.base),
            weak: grey(e.primary.weak),
            strong: grey(e.primary.strong),
        },
        secondary: trio!(Secondary, secondary),
        success: trio!(Success, success),
        warning: trio!(Warning, warning),
        danger: trio!(Danger, danger),
        is_dark: e.is_dark,
    };
    // The slots `Palette::extend` writes text roles into: labels and meta stay readable.
    let text = |c: Color| dim_text(c, toward);
    let ob = &mut out.background;
    ob.base.text = text(b.base.text);
    ob.weak.text = text(b.weak.text);
    ob.neutral.text = text(b.neutral.text);
    ob.strong.text = text(b.strong.text);
    ob.stronger.text = text(b.stronger.text);
    out.secondary.strong.color = text(e.secondary.strong.color);
    out.secondary.base.color = text(e.secondary.base.color);
    out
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

/// A confirm word (Apply, Save, Confirm Mapping): the title colour at rest (H-7).
pub fn confirm_button(theme: &Theme, status: button::Status) -> button::Style {
    let p = Palette::of(theme);
    ghost(&p, status, p.title, p.title)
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

/// The open tab: title colour; the tab bar draws its accent underline.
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
        text_color: p.title,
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
            p.title
        },
        selection: Color { a: 0.4, ..p.accent },
    }
}

/// 2 px rail and a 4 px tick: an accent fill, and the tick takes the accent while dragged (H-9).
/// Hovered, the tick sits halfway between the title colour and the accent.
pub fn slider(theme: &Theme, status: widget::slider::Status) -> widget::slider::Style {
    let p = Palette::of(theme);
    let handle = match status {
        widget::slider::Status::Dragged => p.accent,
        widget::slider::Status::Hovered => Color {
            r: f32::midpoint(p.title.r, p.accent.r),
            g: f32::midpoint(p.title.g, p.accent.g),
            b: f32::midpoint(p.title.b, p.accent.b),
            a: 1.0,
        },
        widget::slider::Status::Active => p.title,
    };
    widget::slider::Style {
        rail: widget::slider::Rail {
            backgrounds: (Background::Color(p.accent), Background::Color(p.track)),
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

/// A bipolar slider (the level trims): no fill, since a fill from the left would lie (SG-6).
pub fn slider_bipolar(theme: &Theme, status: widget::slider::Status) -> widget::slider::Style {
    let mut style = slider(theme, status);
    style.rail.backgrounds.0 = style.rail.backgrounds.1;
    style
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

/// A 4 px thumb and no track (pair with [`scrollbar`]); meta while hovered or dragged.
pub fn scrollable(theme: &Theme, status: widget::scrollable::Status) -> widget::scrollable::Style {
    use widget::scrollable::Status::{Dragged, Hovered};
    let p = Palette::of(theme);
    let thumb = match status {
        Dragged { .. }
        | Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        } => p.meta,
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
    solid_rule(Palette::of(theme).raised)
}

/// A rule rather than a container, so its edge lands on a whole pixel.
const fn solid_rule(color: Color) -> rule::Style {
    rule::Style {
        color,
        radius: iced::border::Radius {
            top_left: 0.0,
            top_right: 0.0,
            bottom_right: 0.0,
            bottom_left: 0.0,
        },
        fill_mode: rule::FillMode::Full,
        snap: true,
    }
}

/// The open tab's underline (H-3).
pub fn tab_underline(theme: &Theme) -> rule::Style {
    solid_rule(Palette::of(theme).accent)
}

/// The hairline under the tab row (H-11).
pub fn hairline(theme: &Theme) -> rule::Style {
    solid_rule(Palette::of(theme).line)
}

/// The output meter's −6 dB tick, where the hot zone starts (IX-2).
pub fn meter_tick(theme: &Theme) -> rule::Style {
    solid_rule(Palette::of(theme).meta)
}

/// A latched level meter: a 1 px raised outline while the pointer is on it (SG-5).
pub fn meter_outline(theme: &Theme, status: button::Status) -> button::Style {
    let p = Palette::of(theme);
    let width = match status {
        button::Status::Hovered | button::Status::Pressed => HAIRLINE,
        button::Status::Active | button::Status::Disabled => 0.0,
    };
    button::Style {
        background: None,
        text_color: p.text,
        border: Border {
            color: p.raised,
            width,
            radius: 0.0.into(),
        },
        ..button::Style::default()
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

/// The tonal band behind a section head (H-10).
pub fn band(theme: &Theme) -> container::Style {
    container::Style::default()
        .background(Palette::of(theme).band)
        .border(square())
}

/// The band behind a stage header: square where it meets the rail, rounded on the free side.
pub fn band_on_rail(theme: &Theme) -> container::Style {
    let mut border = square();
    border.radius.top_left = 0.0;
    border.radius.bottom_left = 0.0;
    container::Style::default()
        .background(Palette::of(theme).band)
        .border(border)
}

/// A meter's or bar's empty track.
pub fn track(theme: &Theme) -> container::Style {
    container::Style::default().background(Palette::of(theme).field)
}

/// A level's clip mark: the field colour at rest, red once latched (SG-3, SG-5).
pub fn clip_mark(latched: bool) -> impl Fn(&Theme) -> container::Style {
    move |theme| {
        let p = Palette::of(theme);
        container::Style::default().background(if latched { p.danger } else { p.field })
    }
}

/// Tooltips, dialogs and other boxes that sit on the window.
pub fn panel(theme: &Theme) -> container::Style {
    let p = Palette::of(theme);
    container::Style::default()
        .background(p.field)
        .border(square())
        .color(p.text)
}

/// Black at 60 % over the window behind a sheet (D-1).
pub fn scrim(_theme: &Theme) -> container::Style {
    container::Style::default().background(Color {
        a: 0.6,
        ..Color::BLACK
    })
}

/// A sheet over the scrim: the window colour, no border, radius 2, a soft drop shadow (D-1).
pub fn sheet(theme: &Theme) -> container::Style {
    let p = Palette::of(theme);
    container::Style::default()
        .background(p.window)
        .border(square())
        .color(p.text)
        .shadow(iced::Shadow {
            color: Color {
                a: 0.55,
                ..Color::BLACK
            },
            offset: iced::Vector::new(0.0, 12.0),
            blur_radius: 40.0,
        })
}

// ── Text ────────────────────────────────────────────────────────────────────

const fn text_in(color: Color) -> text::Style {
    text::Style { color: Some(color) }
}

pub fn text_title(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).title)
}

/// Parameter labels, "Output" / "Preset", EQ band names, detail keys (H-4).
pub fn text_label(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).label)
}

pub fn text_meta(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).meta)
}

pub fn text_disabled(theme: &Theme) -> text::Style {
    text_in(Palette::of(theme).disabled)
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

    /// Relative luminance as WCAG 2.2 defines it (glossary, "relative luminance", used by
    /// SC 1.4.3 and 1.4.11), on the 8-bit value the screen gets.
    fn luminance(c: Color) -> f64 {
        let lin = |v: f32| {
            let s = f64::from((v * 255.0).round()) / 255.0;
            if s <= 0.040_45 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.0722f64.mul_add(lin(c.b), 0.2126f64.mul_add(lin(c.r), 0.7152 * lin(c.g)))
    }

    /// WCAG 2.2 contrast ratio: (L1 + 0.05) / (L2 + 0.05), L1 the lighter.
    #[allow(clippy::cast_possible_truncation)]
    fn contrast(a: Color, b: Color) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        ((la.max(lb) + 0.05) / (la.min(lb) + 0.05)) as f32
    }

    #[test]
    fn rail_palette_is_the_ds1_section_3_hexes() {
        // DS-1 directions.md §3.
        let p = RAIL;
        for (c, hex, what) in [
            (p.window, 0x16_1617, "window"),
            (p.field, 0x24_2426, "field"),
            (p.raised, 0x35_3538, "bypassed rail"),
            // IX-2: lightened from #3b3b3f to 3:1 on the window (UX audit finding 6).
            (p.track, 0x65_6460, "slider track"),
            (p.title, 0xec_ebe8, "title"),
            (p.text, 0xb9_b7b1, "text"),
            (p.meta, 0x8a_8882, "meta"),
            (p.disabled, 0x57_5651, "disabled"),
            (p.accent, 0xe8_743b, "accent"),
            (p.success, 0x8c_c265, "green"),
            (p.warning, 0xe3_c04a, "yellow"),
            (p.danger, 0xf0_506e, "red"),
            // RL-2 spec H-4, H-10, H-11.
            (p.label, 0x9c_9a94, "label"),
            (p.band, 0x1f_1f21, "band"),
            (p.line, 0x2b_2b2e, "tab hairline"),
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
            // RL-2 spec H-4, H-10, H-11; IX-2 lightens the track from #30354d to 3:1.
            (p.track, 0x5f_6585, "slider track"),
            (p.label, 0x88_91bb, "label"),
            (p.band, 0x1f_2130, "band"),
            (p.line, 0x2a_2e42, "tab hairline"),
        ] {
            assert_hex(c, hex, what);
        }
    }

    #[test]
    fn sauce_dark_palette_is_the_brand_mapping() {
        // sauce-brand rustortion/mapping.md e7fabfc.
        let p = SAUCE_DARK;
        for (c, hex, what) in [
            (p.window, 0x0b_0b0b, "window"),
            (p.field, 0x1f_1f1f, "field"),
            (p.raised, 0x35_3535, "raised"),
            (p.track, 0x5f_5f5f, "track"),
            (p.title, 0xf2_f2f2, "title"),
            (p.text, 0xb1_b1b1, "text"),
            (p.label, 0x96_9696, "label"),
            (p.meta, 0x79_7979, "meta"),
            (p.disabled, 0x4a_4a4a, "disabled"),
            (p.accent, 0xff_5caa, "accent"),
            (p.success, 0x8c_c265, "success"),
            (p.warning, 0xe3_c04a, "warning"),
            (p.danger, 0xf0_506e, "danger"),
            (p.band, 0x13_1313, "band"),
            (p.line, 0x3e_3e3e, "line"),
        ] {
            assert_hex(c, hex, what);
        }
    }

    #[test]
    fn sauce_light_palette_is_the_brand_mapping() {
        // sauce-brand rustortion/mapping.md e7fabfc.
        let p = SAUCE_LIGHT;
        for (c, hex, what) in [
            (p.window, 0xff_ffff, "window"),
            (p.field, 0xe8_e3ee, "field"),
            (p.raised, 0xd2_cadd, "raised"),
            (p.track, 0x97_90a0, "track"),
            (p.title, 0x1d_1524, "title"),
            (p.text, 0x5d_5469, "text"),
            (p.label, 0x65_5a77, "label"),
            (p.meta, 0x78_6f83, "meta"),
            (p.disabled, 0xc1_bec6, "disabled"),
            (p.accent, 0xe0_107a, "accent"),
            (p.success, 0x54_8133, "success"),
            (p.warning, 0x8d_7216, "warning"),
            (p.danger, 0xe7_143b, "danger"),
            (p.band, 0xf4_f1f7, "band"),
            (p.line, 0xbd_b3ca, "line"),
        ] {
            assert_hex(c, hex, what);
        }
    }

    #[test]
    fn sauce_hierarchy_contrasts() {
        // TH-2 spec, the mapping's table recomputed: label, band, line, accent on the window.
        for (kind, label, band, line, accent) in [
            (ColorTheme::SauceDark, 6.65, 1.06, 1.84, 6.90),
            (ColorTheme::SauceLight, 6.40, 1.12, 2.01, 4.64),
        ] {
            let p = kind.palette();
            for (actual, expected, what) in [
                (contrast(p.label, p.window), label, "label"),
                (contrast(p.band, p.window), band, "band"),
                (contrast(p.line, p.window), line, "line"),
                (contrast(p.accent, p.window), accent, "accent"),
            ] {
                assert!(
                    (actual - expected).abs() <= 0.05,
                    "{kind:?} {what}: {actual:.3} is not {expected}"
                );
            }
        }
    }

    #[test]
    fn the_sauce_themes_dim_to_the_computed_values() {
        // TH-2 spec "Dimmed values": window, text at 0.6, danger at 0.6, then dim_text.
        for (kind, [window, accent, danger, title, text, label, meta]) in [
            (
                ColorTheme::SauceDark,
                [
                    0x0b_0b0b, 0x6f_6f6f, 0x94_3446, 0x96_9696, 0x7a_7a7a, 0x7a_7a7a, 0x79_7979,
                ],
            ),
            (
                ColorTheme::SauceLight,
                [
                    0xff_ffff, 0x9e_98a5, 0xf1_7289, 0x77_737c, 0x7a_7384, 0x7b_718a, 0x7b_7285,
                ],
            ),
        ] {
            let d = Palette::of(kind.dimmed());
            for (c, hex, what) in [
                (d.window, window, "window"),
                (d.accent, accent, "accent"),
                (d.danger, danger, "danger"),
                (d.title, title, "title"),
                (d.text, text, "text"),
                (d.label, label, "label"),
                (d.meta, meta, "meta"),
            ] {
                assert_hex(c, hex, &format!("{kind:?} {what}"));
            }
            let fill = slider(kind.dimmed(), widget::slider::Status::Active)
                .rail
                .backgrounds
                .0;
            assert_eq!(fill, Background::Color(d.accent), "{kind:?} slider fill");
        }
    }

    #[test]
    fn only_the_light_theme_is_light() {
        for kind in ColorTheme::ALL {
            let dark = kind != ColorTheme::SauceLight;
            assert_eq!(kind.theme().extended_palette().is_dark, dark, "{kind:?}");
            assert_eq!(
                kind.dimmed().extended_palette().is_dark,
                dark,
                "{kind:?} dimmed"
            );
        }
    }

    #[test]
    fn hierarchy_contrasts_match_the_rl2_spec() {
        // RL-2 spec H-4, H-8, H-10: label on window, band vs window, dimmed value. IX-2 lifts
        // the dimmed label to 4.5:1 (UX audit finding 6: keep 0.87 Tokyo, 0.80 Rail).
        for (kind, label, band, dim_label, dim_value) in [
            (ColorTheme::Rail, 6.4, 1.10, 4.57, 6.1),
            (ColorTheme::TokyoNight, 5.5, 1.07, 4.55, 4.6),
        ] {
            let p = kind.palette();
            let d = Palette::of(kind.dimmed());
            for (actual, expected, what) in [
                (contrast(p.label, p.window), label, "label"),
                (contrast(p.band, p.window), band, "band"),
                (contrast(d.label, d.window), dim_label, "dimmed label"),
                (contrast(d.title, d.window), dim_value, "dimmed value"),
            ] {
                assert!(
                    (actual - expected).abs() <= 0.1,
                    "{kind:?} {what}: {actual:.3} is not {expected}"
                );
            }
        }
    }

    #[test]
    fn new_roles_survive_the_trip_through_an_iced_theme() {
        // The three H-12 slots must come back as written, not as iced's generated colours.
        for (kind, label, band, line) in [
            (ColorTheme::Rail, 0x9c_9a94, 0x1f_1f21, 0x2b_2b2e),
            (ColorTheme::TokyoNight, 0x88_91bb, 0x1f_2130, 0x2a_2e42),
        ] {
            let p = Palette::of(&kind.palette().to_theme("round trip"));
            assert_hex(p.label, label, "label");
            assert_hex(p.band, band, "band");
            assert_hex(p.line, line, "line");
        }
    }

    #[test]
    fn meta_text_is_readable_on_the_window_in_both_palettes() {
        // §3 gives 5.1:1 for Rail's meta, §1 4.8:1 for Tokyo Night's.
        assert!((contrast(RAIL.meta, RAIL.window) - 5.1).abs() < 0.1);
        assert!((contrast(TOKYO_NIGHT.meta, TOKYO_NIGHT.window) - 4.8).abs() < 0.15);
    }

    #[test]
    fn every_live_pair_meets_wcag_contrast_in_every_palette() {
        // IX-2, UX audit finding 6: 4.5:1 for text (SC 1.4.3), 3:1 for control parts (1.4.11).
        use crate::components::minimap::{BlockState, block_color};
        use widget::scrollable::Status;
        let thumb = |theme: &Theme, status| match scrollable(theme, status).vertical_rail.scroller {
            widget::scrollable::Scroller {
                background: Background::Color(c),
                ..
            } => c,
            other => panic!("thumb is not a colour: {other:?}"),
        };
        let hovered = Status::Hovered {
            is_horizontal_scrollbar_hovered: false,
            is_vertical_scrollbar_hovered: true,
            is_horizontal_scrollbar_disabled: true,
            is_vertical_scrollbar_disabled: false,
        };
        let resting = Status::Active {
            is_horizontal_scrollbar_disabled: true,
            is_vertical_scrollbar_disabled: false,
        };
        for kind in ColorTheme::ALL {
            let theme = kind.theme();
            let p = Palette::of(&theme);
            let d = Palette::of(kind.dimmed());
            for (fg, bg, needed, what) in [
                (
                    block_color(BlockState::Bypassed, false, &p),
                    p.window,
                    4.5,
                    "bypassed chain word",
                ),
                (
                    block_color(BlockState::Warning, false, &p),
                    p.window,
                    4.5,
                    "warning chain word",
                ),
                (d.label, d.window, 4.5, "label in a bypassed stage"),
                (d.meta, d.window, 4.5, "meta in a bypassed stage"),
                (d.text, d.window, 4.5, "body text in a bypassed stage"),
                (d.title, d.window, 4.5, "value in a bypassed stage"),
                (p.track, p.window, 3.0, "unfilled slider track"),
                (
                    thumb(&theme, hovered),
                    p.window,
                    3.0,
                    "hovered scrollbar thumb",
                ),
                (
                    thumb(&theme, resting),
                    p.window,
                    3.0,
                    "resting scrollbar thumb",
                ),
                (
                    meter_tick(&theme).color,
                    p.window,
                    3.0,
                    "meter tick on the window",
                ),
                (
                    meter_tick(&theme).color,
                    p.field,
                    3.0,
                    "meter tick on its track",
                ),
            ] {
                let ratio = contrast(fg, bg);
                assert!(
                    ratio >= needed,
                    "{kind:?} {what}: {ratio:.2}:1 < {needed}:1"
                );
            }
        }
    }

    #[test]
    fn each_palette_survives_the_trip_through_an_iced_theme() {
        for kind in ColorTheme::ALL {
            assert_eq!(Palette::of(&kind.theme()), *kind.palette(), "{kind:?}");
        }
    }

    #[test]
    fn color_theme_is_stored_by_its_stable_name() {
        // TH-1 / P-5: "tokyo_night" and "rail".
        assert_eq!(
            serde_json::to_string(&ColorTheme::TokyoNight).unwrap(),
            r#""tokyo_night""#
        );
        assert_eq!(
            serde_json::to_string(&ColorTheme::Rail).unwrap(),
            r#""rail""#
        );
        // TH-2.
        assert_eq!(
            serde_json::to_string(&ColorTheme::SauceDark).unwrap(),
            r#""sauce_dark""#
        );
        assert_eq!(
            serde_json::to_string(&ColorTheme::SauceLight).unwrap(),
            r#""sauce_light""#
        );
        for kind in ColorTheme::ALL {
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(serde_json::from_str::<ColorTheme>(&json).unwrap(), kind);
        }
    }

    #[test]
    fn an_unknown_or_odd_stored_theme_loads_as_the_default() {
        for json in [
            r#""solarized""#,
            r#""Rail""#,
            r#""""#,
            "null",
            "3",
            r#"{"rail":1}"#,
            "[]",
        ] {
            let loaded: ColorTheme = serde_json::from_str(json)
                .unwrap_or_else(|e| panic!("{json} must still load: {e}"));
            assert_eq!(loaded, ColorTheme::TokyoNight, "{json}");
        }
    }

    #[test]
    fn a_missing_theme_field_loads_as_the_default() {
        #[derive(serde::Deserialize)]
        struct Holder {
            #[serde(default)]
            theme: ColorTheme,
        }
        let h: Holder = serde_json::from_str("{}").unwrap();
        assert_eq!(h.theme, ColorTheme::TokyoNight);
        let h: Holder = serde_json::from_str(r#"{"theme":"rail"}"#).unwrap();
        assert_eq!(h.theme, ColorTheme::Rail);
    }

    #[test]
    fn themes_show_their_proper_names_in_picker_order() {
        let names: Vec<String> = ColorTheme::ALL.iter().map(ToString::to_string).collect();
        assert_eq!(names, ["Tokyo Night", "Rail", "Sauce Dark", "Sauce Light"]);
    }

    #[test]
    fn scrim_is_black_at_60_percent_and_the_sheet_is_the_window() {
        for kind in ColorTheme::ALL {
            let theme = kind.theme();
            assert_eq!(
                scrim(&theme).background,
                Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.6)))
            );
            let s = sheet(&theme);
            assert_eq!(
                s.background,
                Some(Background::Color(kind.palette().window)),
                "{kind:?}"
            );
            assert!((s.border.width).abs() < f32::EPSILON);
            assert!((s.border.radius.top_left - 2.0).abs() < f32::EPSILON);
            assert!((s.shadow.blur_radius - 40.0).abs() < f32::EPSILON);
            assert!((s.shadow.offset.y - 12.0).abs() < f32::EPSILON);
            assert!((s.shadow.color.a - 0.55).abs() < f32::EPSILON);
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
        // 0.6 × colour + 0.4 × #161617, worked out by hand; the accent is the text at 0.6.
        let p = Palette::of(ColorTheme::Rail.dimmed());
        assert_hex(p.accent, 0x78_7773, "text at 0.6");
        assert_hex(p.danger, 0x99_394b, "danger");
        assert_hex(p.window, 0x16_1617, "window stays put");
        // Tokyo Night text #9aa5ce over #1a1b26.
        let t = Palette::of(ColorTheme::TokyoNight.dimmed());
        assert_hex(t.accent, 0x67_6e8b, "tokyo text at 0.6");
    }

    #[test]
    fn dimmed_labels_keep_what_the_ux_audit_measured() {
        // Audit finding 6: label #8891bb at 0.87 over #1a1b26, #9c9a94 at 0.80 over #161617,
        // worked out by hand.
        let tokyo = Palette::of(ColorTheme::TokyoNight.dimmed());
        assert_hex(tokyo.label, 0x7a_82a8, "tokyo label");
        let rail = Palette::of(ColorTheme::Rail.dimmed());
        assert_hex(rail.label, 0x81_807b, "rail label");
    }

    #[test]
    fn dim_theme_accent_is_the_dimmed_text() {
        // H-8: a bypassed body carries no accent; fills and ticks take the text dimmed at 0.6
        // (#787773 Rail, #676e8b Tokyo Night, the RL-2 mockups' dim palettes).
        for (kind, grey) in [
            (ColorTheme::Rail, 0x78_7773),
            (ColorTheme::TokyoNight, 0x67_6e8b),
        ] {
            let d = Palette::of(kind.dimmed());
            assert_hex(d.accent, grey, "accent");
            let fill = slider(kind.dimmed(), widget::slider::Status::Active)
                .rail
                .backgrounds
                .0;
            assert_eq!(fill, Background::Color(d.accent), "{kind:?} slider fill");
        }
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
            (orig.background.weak.color, dim.background.weak.color),
            (orig.background.weakest.color, dim.background.weakest.color),
            // The accent row dims the text colour instead (H-8).
            (orig.background.base.text, dim.primary.strong.color),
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
    fn slider_fill_is_the_accent_at_rest_and_the_tick_takes_it_while_dragged() {
        // H-9: fill #e8743b at rest, tick in the title colour, accent tick while dragged.
        let theme = ColorTheme::Rail.theme();
        let rest = slider(&theme, widget::slider::Status::Active);
        let drag = slider(&theme, widget::slider::Status::Dragged);
        assert_eq!(rest.rail.backgrounds.0, Background::Color(rgb(0xe8_743b)));
        assert_eq!(rest.rail.backgrounds.1, Background::Color(rgb(0x65_6460)));
        assert_eq!(rest.handle.background, Background::Color(rgb(0xec_ebe8)));
        assert_eq!(drag.rail.backgrounds.0, Background::Color(rgb(0xe8_743b)));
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
    fn fields_show_their_value_in_the_title_colour() {
        // H-5: pick-list and text-input values in #ecebe8; placeholders stay meta.
        let theme = ColorTheme::Rail.theme();
        let style = pick_list(&theme, widget::pick_list::Status::Active);
        assert_eq!(style.text_color, rgb(0xec_ebe8));
        assert_eq!(style.placeholder_color, rgb(0x8a_8882));
        assert_eq!(style.background, Background::Color(rgb(0x24_2426)));
        let input = text_input(&theme, widget::text_input::Status::Active);
        assert_eq!(input.value, rgb(0xec_ebe8));
        assert_eq!(input.placeholder, rgb(0x8a_8882));
    }

    #[test]
    fn confirm_words_are_in_the_title_colour_at_rest() {
        // H-7: Apply, Save, Confirm Mapping idle in #ecebe8; other words stay #b9b7b1.
        let theme = ColorTheme::Rail.theme();
        let confirm = confirm_button(&theme, button::Status::Active);
        assert_eq!(confirm.text_color, rgb(0xec_ebe8));
        assert_eq!(confirm.background, None);
        assert_eq!(
            text_button(&theme, button::Status::Active).text_color,
            rgb(0xb9_b7b1)
        );
        assert_eq!(
            confirm_button(&theme, button::Status::Disabled).text_color,
            rgb(0x57_5651)
        );
    }

    #[test]
    fn bands_and_lines_take_their_roles() {
        // H-10, H-11 in Tokyo Night: band #1f2130, hairline #2a2e42, underline the accent.
        let theme = ColorTheme::TokyoNight.theme();
        let bg = |s: container::Style| s.background;
        assert_eq!(bg(band(&theme)), Some(Background::Color(rgb(0x1f_2130))));
        assert_eq!(
            bg(band_on_rail(&theme)),
            Some(Background::Color(rgb(0x1f_2130)))
        );
        assert_eq!(hairline(&theme).color, rgb(0x2a_2e42));
        assert_eq!(tab_underline(&theme).color, rgb(0x2a_c3de));
        assert!(hairline(&theme).snap && tab_underline(&theme).snap);
        // Square against the rail, radius 2 on the free corners.
        let r = band_on_rail(&theme).border.radius;
        assert!(r.top_left == 0.0 && r.bottom_left == 0.0);
        assert!(
            (r.top_right - 2.0).abs() < f32::EPSILON && (r.bottom_right - 2.0).abs() < f32::EPSILON
        );
        assert_eq!(text_label(&theme).color, Some(rgb(0x88_91bb)));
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
        // §3 and H-13: rail at 20, stage text at 30, controls 174–697, values to 773 at 800
        // wide (7 px inside the band's right edge at 780).
        assert!((TEXT_EDGE - 30.0).abs() < f32::EPSILON);
        assert!((TEXT_EDGE + LABEL_COLUMN - 174.0).abs() < f32::EPSILON);
        assert!((800.0 - GUTTER - BODY_INSET - VALUE_COLUMN - 697.0).abs() < f32::EPSILON);
    }

    #[test]
    fn the_meter_and_preset_list_start_on_the_title_edge() {
        // T-1: both start at 74 at any width (and, 200 wide, end at 274).
        assert!((GUTTER + HEADER_LABEL_COLUMN - 74.0).abs() < f32::EPSILON);
        assert!((GUTTER + HEADER_LABEL_COLUMN - TITLE_EDGE).abs() < f32::EPSILON);
    }

    #[test]
    fn hierarchy_tokens_are_the_h13_values() {
        for (token, expected) in [
            (TYPE_HEAD, 14.0),
            (TYPE_DIALOG_TITLE, 16.0),
            (HEADER_HEIGHT, 24.0),
            (STAGE_GAP, 16.0),
            (METER_HEIGHT, 6.0),
            (BODY_INSET, 7.0),
            (COLUMN_MAX, 1040.0),
            (HEADER_LABEL_COLUMN, 54.0),
            (TAB_GAP, 22.0),
        ] {
            assert!(
                (token - expected).abs() < f32::EPSILON,
                "{token} != {expected}"
            );
        }
    }
}
