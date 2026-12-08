//! UI zoom (RL-3 §ZM): the four steps, the step a window can hold, and the chosen/shown pair
//! both hosts keep. Sizes here are in OS px (layout px × zoom) unless named `layout`.

use iced::Size;

/// One zoom step. The factors are exact in f32, so comparing them with `!=` is safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum UiZoom {
    #[default]
    P100,
    P125,
    P150,
    P200,
}

impl UiZoom {
    pub const ALL: [Self; 4] = [Self::P100, Self::P125, Self::P150, Self::P200];

    pub const fn factor(self) -> f32 {
        match self {
            Self::P100 => 1.0,
            Self::P125 => 1.25,
            Self::P150 => 1.5,
            Self::P200 => 2.0,
        }
    }

    pub const fn percent(self) -> u16 {
        match self {
            Self::P100 => 100,
            Self::P125 => 125,
            Self::P150 => 150,
            Self::P200 => 200,
        }
    }

    /// The step stored as `percent`; anything else is `None`.
    pub fn from_percent(percent: u64) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|z| u64::from(z.percent()) == percent)
    }
}

/// `125 %`, the same in every language (ZM-1).
impl std::fmt::Display for UiZoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} %", self.percent())
    }
}

impl serde::Serialize for UiZoom {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u16(self.percent())
    }
}

/// Never fails: anything but the integer 100, 125, 150 or 200 is 100 % (review C5).
impl<'de> serde::Deserialize<'de> for UiZoom {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Stored {
            Percent(u64),
            Other(serde::de::IgnoredAny),
        }
        Ok(match Stored::deserialize(deserializer)? {
            Stored::Percent(p) => Self::from_percent(p).unwrap_or_default(),
            Stored::Other(_) => Self::default(),
        })
    }
}

/// The standalone's minimum window in layout px (ZM-3: 800z × 600z in OS px).
pub const STANDALONE_MIN: Size = Size::new(800.0, 600.0);
/// The plugin editor's minimum in layout px (ZM-3: 900z × 700z in OS px).
pub const PLUGIN_MIN: Size = Size::new(900.0, 700.0);
/// A window this close under a minimum still holds it (the plugin's `SIZE_TOLERANCE`).
pub const FIT_TOLERANCE: f32 = 0.5;

/// `min_layout` at `zoom`, in OS px.
pub fn min_os(min_layout: Size, zoom: UiZoom) -> Size {
    min_layout * zoom.factor()
}

/// `window` (OS px) holds `min_layout` drawn at `zoom`.
pub fn fits(window: Size, zoom: UiZoom, min_layout: Size) -> bool {
    let min = min_os(min_layout, zoom);
    window.width + FIT_TOLERANCE >= min.width && window.height + FIT_TOLERANCE >= min.height
}

/// The step drawn: the largest one ≤ `chosen` whose minimum fits `window` (OS px); 100 % at
/// worst, and for a window that is not finite (ZM-4).
pub fn shown_zoom(window: Size, chosen: UiZoom, min_layout: Size) -> UiZoom {
    if !(window.width.is_finite() && window.height.is_finite()) {
        return UiZoom::P100;
    }
    UiZoom::ALL
        .into_iter()
        .rev()
        .find(|&z| z <= chosen && fits(window, z, min_layout))
        .unwrap_or(UiZoom::P100)
}

/// The zoom a host keeps: what the player picked and what the window can show (ZM-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ZoomState {
    /// The pick, stored per user or per instance.
    pub chosen: UiZoom,
    /// The step drawn; below `chosen` only while the window cannot hold it.
    pub shown: UiZoom,
}

impl ZoomState {
    pub const fn new(chosen: UiZoom) -> Self {
        Self {
            chosen,
            shown: chosen,
        }
    }

    /// A pick from the Zoom row; the shell then fits it to its window.
    pub const fn pick(&mut self, zoom: UiZoom) {
        *self = Self::new(zoom);
    }

    /// Refits `shown` to `window` (OS px); true when it changed.
    pub fn fit(&mut self, window: Size, min_layout: Size) -> bool {
        let shown = shown_zoom(window, self.chosen, min_layout);
        let changed = shown != self.shown;
        self.shown = shown;
        changed
    }

    /// The row's note shows: the window cannot hold the pick.
    pub fn too_small(self) -> bool {
        self.shown < self.chosen
    }

    /// `⚠ Window too small for 200 %: showing 150 %.` from `template` (`zoom_too_small`), or
    /// `None` while the pick is drawn (ZM-4).
    pub fn note(self, template: &str) -> Option<String> {
        self.too_small().then(|| {
            let (chosen, shown) = (self.chosen.to_string(), self.shown.to_string());
            format!(
                "\u{26a0} {}",
                crate::i18n::fill(template, &[&chosen, &shown])
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use UiZoom::{P100, P125, P150, P200};

    fn size(w: f32, h: f32) -> Size {
        Size::new(w, h)
    }

    #[test]
    fn factors_and_labels_match_zm_1() {
        assert_eq!(UiZoom::ALL.map(UiZoom::factor), [1.0, 1.25, 1.5, 2.0]);
        let labels = UiZoom::ALL.map(|z| z.to_string());
        assert_eq!(labels, ["100 %", "125 %", "150 %", "200 %"]);
        assert_eq!(UiZoom::default(), P100);
    }

    #[test]
    fn the_standalone_table_from_zm_3_and_zm_4() {
        // Minimums 1000×750, 1200×900, 1600×1200 (ZM-3).
        let cases = [
            (size(1200.0, 900.0), P200, P150),
            (size(1600.0, 1200.0), P200, P200),
            (size(1599.6, 1200.0), P200, P200),
            (size(1599.0, 1200.0), P200, P150),
            (size(1000.0, 750.0), P125, P125),
            (size(999.0, 750.0), P125, P100),
            (size(700.0, 500.0), P150, P100),
            // Never above the pick.
            (size(4000.0, 3000.0), P125, P125),
            (size(1600.0, 1199.0), P200, P150),
        ];
        for (window, chosen, shown) in cases {
            assert_eq!(
                shown_zoom(window, chosen, STANDALONE_MIN),
                shown,
                "{window:?} at {chosen}"
            );
        }
    }

    #[test]
    fn the_plugin_table_from_zm_3() {
        // Minimums 1125×875, 1350×1050, 1800×1400 (ZM-3).
        let cases = [
            (size(1125.0, 875.0), P150, P125),
            (size(1800.0, 1400.0), P200, P200),
            (size(1350.0, 1049.0), P150, P125),
            (size(1350.0, 1050.0), P150, P150),
        ];
        for (window, chosen, shown) in cases {
            assert_eq!(shown_zoom(window, chosen, PLUGIN_MIN), shown, "{window:?}");
        }
    }

    #[test]
    fn a_window_that_is_not_finite_or_empty_draws_at_100() {
        for window in [
            size(f32::NAN, 900.0),
            size(1600.0, f32::INFINITY),
            size(0.0, 0.0),
            size(-5.0, 1200.0),
        ] {
            assert_eq!(shown_zoom(window, P200, STANDALONE_MIN), P100, "{window:?}");
        }
    }

    /// Review C4: W = m·f + d around each step's minimum; within 0.5 px under it still fits.
    #[test]
    fn the_boundary_sweep_around_every_minimum() {
        // (minimum, [(step, the step below it)]) and the OS-px minimums of ZM-3.
        let standalone = [
            (P125, P100, size(1000.0, 750.0)),
            (P150, P125, size(1200.0, 900.0)),
            (P200, P150, size(1600.0, 1200.0)),
        ];
        let plugin = [
            (P125, P100, size(1125.0, 875.0)),
            (P150, P125, size(1350.0, 1050.0)),
            (P200, P150, size(1800.0, 1400.0)),
        ];
        // d, and whether the step still fits (FIT_TOLERANCE is 0.5 px).
        let offsets = [
            (-0.6, false),
            (-0.5, true),
            (-0.4, true),
            (0.0, true),
            (0.5, true),
        ];
        for (min_layout, steps) in [(STANDALONE_MIN, standalone), (PLUGIN_MIN, plugin)] {
            for (step, below, min) in steps {
                for (d, holds) in offsets {
                    let want = if holds { step } else { below };
                    let both = size(min.width + d, min.height + d);
                    let wide = size(min.width + d, min.height + 100.0);
                    let tall = size(min.width + 100.0, min.height + d);
                    for window in [both, wide, tall] {
                        assert_eq!(
                            shown_zoom(window, step, min_layout),
                            want,
                            "{window:?} at {step}"
                        );
                        // Idempotent: the same window gives the same step.
                        let again = shown_zoom(window, step, min_layout);
                        assert_eq!(again, want);
                        assert!(again <= step, "never above the pick");
                    }
                }
            }
        }
    }

    #[test]
    fn the_step_never_falls_as_the_window_grows() {
        for min_layout in [STANDALONE_MIN, PLUGIN_MIN] {
            for chosen in UiZoom::ALL {
                let mut last = P100;
                // 600 … 2000 px wide, 4:3, in 0.1 px steps.
                for i in 0..14_000 {
                    let w = (i as f32).mul_add(0.1, 600.0);
                    let shown = shown_zoom(size(w, w * 0.75), chosen, min_layout);
                    assert!(shown >= last, "{w} at {chosen}");
                    assert!(shown <= chosen);
                    last = shown;
                }
                assert_eq!(last, chosen, "a large window shows the pick");
            }
        }
    }

    #[test]
    fn serde_stores_the_integer_percent() {
        assert_eq!(serde_json::to_string(&P125).unwrap(), "125");
        for z in UiZoom::ALL {
            let json = serde_json::to_string(&z).unwrap();
            assert_eq!(serde_json::from_str::<UiZoom>(&json).unwrap(), z);
        }
    }

    #[test]
    fn serde_reads_anything_else_as_100_without_failing() {
        // Review C5: 175, 125.0, a name and null are not steps.
        for json in ["175", "125.0", "\"big\"", "null", "-125", "{}", "[150]"] {
            assert_eq!(
                serde_json::from_str::<UiZoom>(json).unwrap(),
                P100,
                "{json}"
            );
        }
        #[derive(serde::Deserialize)]
        struct File {
            zoom: UiZoom,
            name: String,
        }
        let file: File = serde_json::from_str(r#"{"zoom": "big", "name": "kept"}"#).unwrap();
        assert_eq!((file.zoom, file.name.as_str()), (P100, "kept"));
    }

    #[test]
    fn the_note_names_the_pick_and_the_step_shown() {
        use crate::i18n::{EN, ZH_CN};
        let small = ZoomState {
            chosen: P200,
            shown: P150,
        };
        assert_eq!(
            small.note(EN.zoom_too_small).as_deref(),
            Some("\u{26a0} Window too small for 200 %: showing 150 %.")
        );
        assert_eq!(
            small.note(ZH_CN.zoom_too_small).as_deref(),
            Some("\u{26a0} 窗口太小，无法以 200 % 显示：当前为 150 %。")
        );
        assert_eq!(ZoomState::new(P200).note(EN.zoom_too_small), None);
    }

    #[test]
    fn a_pick_sets_both_and_a_fit_moves_only_the_shown_step() {
        let mut zoom = ZoomState::new(P100);
        zoom.pick(P200);
        assert_eq!((zoom.chosen, zoom.shown), (P200, P200));
        assert!(zoom.fit(size(1200.0, 900.0), STANDALONE_MIN));
        assert_eq!((zoom.chosen, zoom.shown), (P200, P150));
        assert!(zoom.too_small());
        assert!(
            !zoom.fit(size(1200.0, 900.0), STANDALONE_MIN),
            "a fixed point"
        );
        assert!(zoom.fit(size(1600.0, 1200.0), STANDALONE_MIN));
        assert_eq!(zoom.shown, P200);
        assert!(!zoom.too_small());
    }
}
