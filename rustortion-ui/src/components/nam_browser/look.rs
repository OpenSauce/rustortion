//! Style fns for the NAM stage pane, through the bypass dim theme when the stage is bypassed.
//!
//! The pane has no `ColorTheme` to hand `widgets::common::dimmed`, so each style fn finds the
//! dim theme from the theme it is drawn with: the same `&'static` theme `dimmed` would use.

use iced::Theme;
use iced::widget::text;

use crate::theme::{ColorTheme, Palette};

/// Whether the pane body is drawn dimmed (a bypassed NAM stage, H-8 / S-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub dim: bool,
}

impl Look {
    pub const fn new(dim: bool) -> Self {
        Self { dim }
    }

    /// `theme`, or its dimmed twin when this look is dim.
    pub fn of(self, theme: &Theme) -> &Theme {
        if self.dim { dimmed_like(theme) } else { theme }
    }

    /// A text style fn drawn through [`Look::of`].
    pub fn text(self, style: fn(&Theme) -> text::Style) -> impl Fn(&Theme) -> text::Style {
        move |t| style(self.of(t))
    }

    /// A widget style fn (slider, checkbox, button) drawn through [`Look::of`].
    pub fn widget<S, O>(self, style: fn(&Theme, S) -> O) -> impl Fn(&Theme, S) -> O {
        move |t, status| style(self.of(t), status)
    }
}

/// The dim theme of whichever palette `theme` carries; `theme` itself if it is none of ours.
pub fn dimmed_like(theme: &Theme) -> &Theme {
    let palette = Palette::of(theme);
    ColorTheme::ALL
        .into_iter()
        .find(|c| *c.palette() == palette)
        .map_or(theme, |c| c.dimmed())
}

/// Body text in the text colour; the pane sets it explicitly so the dim reaches it.
pub fn text_body(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(Palette::of(theme).text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_palette_dims_to_its_own_dim_theme() {
        for c in ColorTheme::ALL {
            let base = c.theme();
            assert!(std::ptr::eq(dimmed_like(&base), c.dimmed()), "{c:?}");
            assert!(std::ptr::eq(Look::new(false).of(&base), &raw const base));
        }
    }

    #[test]
    fn a_dim_look_has_no_accent_left() {
        // H-8: in the dim theme the accent becomes the dimmed text colour.
        let base = ColorTheme::Rail.theme();
        let dim = Palette::of(Look::new(true).of(&base));
        let rail = crate::theme::RAIL;
        assert_eq!(dim.accent, crate::theme::dim_color(rail.text, rail.window));
        assert_ne!(dim.accent, rail.accent);
    }
}
