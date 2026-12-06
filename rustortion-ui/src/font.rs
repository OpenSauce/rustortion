use iced::widget::{Text, text};

/// Embedded font bytes (Inter Regular, SIL Open Font License).
///
/// Bundling a font guarantees text renders on all systems regardless of which
/// system fonts are installed. Without this, iced falls back through
/// cosmic-text's hardcoded list (Noto Sans, DejaVu Sans, ...) and text
/// silently disappears on systems that lack those fonts.
pub const EMBEDDED_FONT_BYTES: &[u8] = include_bytes!("../assets/Inter-Regular.ttf");

/// The [`iced::Font`] that references the embedded font by name.
pub const EMBEDDED_FONT: iced::Font = iced::Font::with_name("Inter");

/// Inter SemiBold for heads (stage titles, tabs, dialog titles): the embedded file is the
/// variable font, and cosmic-text sets its `wght` axis from the requested weight.
pub const HEAD_FONT: iced::Font = iced::Font {
    weight: iced::font::Weight::Semibold,
    ..EMBEDDED_FONT
};

/// Icon font bytes: the four glyphs Inter lacks, from Adwaita Mono Regular (SIL OFL 1.1).
pub const ICON_FONT_BYTES: &[u8] = include_bytes!("../assets/RustortionIcons.ttf");

/// The [`iced::Font`] that references the icon font by its renamed family.
pub const ICON_FONT: iced::Font = iced::Font::with_name("Rustortion Icons");

/// A glyph from [`ICON_FONT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// ⚙ U+2699
    Gear,
    /// ⏻ U+23FB
    Power,
    /// ▾ U+25BE, an open list folder
    Caret,
    /// ▸ U+25B8, a closed list folder
    Disclosure,
}

impl Icon {
    pub const ALL: [Self; 4] = [Self::Gear, Self::Power, Self::Caret, Self::Disclosure];

    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Gear => "\u{2699}",
            Self::Power => "\u{23FB}",
            Self::Caret => "\u{25BE}",
            Self::Disclosure => "\u{25B8}",
        }
    }
}

/// The glyph as a `Text` set in [`ICON_FONT`]; size and colour are the caller's.
///
/// Font built with `pyftsubset AdwaitaMono-Regular.ttf --unicodes=U+2699,U+23FB,U+25BE,U+25B8 --layout-features= --name-IDs=0,1,2,3,4,5,6,13,14`,
/// then fontTools kept only Windows names and set IDs 1/4 to "Rustortion Icons", 3/6 to "RustortionIcons-Regular".
pub fn icon<'a, Theme>(icon: Icon) -> Text<'a, Theme>
where
    Theme: text::Catalog + 'a,
{
    text(icon.glyph()).font(ICON_FONT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16_at(b: &[u8], at: usize) -> usize {
        u16::from_be_bytes([b[at], b[at + 1]]) as usize
    }

    fn u32_at(b: &[u8], at: usize) -> usize {
        u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
    }

    /// `(offset, length)` of an sfnt table.
    fn table(b: &[u8], tag: &[u8; 4]) -> Option<(usize, usize)> {
        assert_eq!(u32_at(b, 0), 0x0001_0000, "not a TrueType sfnt");
        (0..u16_at(b, 4)).map(|i| 12 + 16 * i).find_map(|rec| {
            (&b[rec..rec + 4] == tag).then(|| (u32_at(b, rec + 8), u32_at(b, rec + 12)))
        })
    }

    /// Glyph id for `cp` from the Unicode cmap subtable (format 4 or 12).
    fn glyph_id(b: &[u8], cp: u32) -> Option<usize> {
        let (cmap, _) = table(b, b"cmap")?;
        let cp = cp as usize;
        for i in 0..u16_at(b, cmap + 2) {
            let rec = cmap + 4 + 8 * i;
            let (platform, encoding) = (u16_at(b, rec), u16_at(b, rec + 2));
            if !matches!((platform, encoding), (0, _) | (3, 1 | 10)) {
                continue;
            }
            let sub = cmap + u32_at(b, rec + 4);
            match u16_at(b, sub) {
                4 => {
                    let seg_x2 = u16_at(b, sub + 6);
                    let ends = sub + 14;
                    let starts = ends + seg_x2 + 2;
                    let deltas = starts + seg_x2;
                    let ranges = deltas + seg_x2;
                    for s in (0..seg_x2).step_by(2) {
                        let (start, end) = (u16_at(b, starts + s), u16_at(b, ends + s));
                        if !(start..=end).contains(&cp) {
                            continue;
                        }
                        let delta = u16_at(b, deltas + s);
                        let range = u16_at(b, ranges + s);
                        let gid = if range == 0 {
                            cp
                        } else {
                            match u16_at(b, ranges + s + range + 2 * (cp - start)) {
                                0 => return None,
                                g => g,
                            }
                        };
                        return Some((gid + delta) & 0xFFFF);
                    }
                }
                12 => {
                    for g in 0..u32_at(b, sub + 12) {
                        let grp = sub + 16 + 12 * g;
                        let (start, end) = (u32_at(b, grp), u32_at(b, grp + 4));
                        if (start..=end).contains(&cp) {
                            return Some(u32_at(b, grp + 8) + cp - start);
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Byte length of a glyph's outline in `glyf`, via `loca`.
    fn outline_len(b: &[u8], gid: usize) -> usize {
        let (head, _) = table(b, b"head").expect("head table");
        let (loca, _) = table(b, b"loca").expect("loca table");
        let at = |i: usize| {
            if u16_at(b, head + 50) == 0 {
                2 * u16_at(b, loca + 2 * i)
            } else {
                u32_at(b, loca + 4 * i)
            }
        };
        at(gid + 1) - at(gid)
    }

    /// Family name (name ID 1) from the Windows Unicode name records.
    fn family_name(b: &[u8]) -> Option<String> {
        let (name, _) = table(b, b"name")?;
        let strings = name + u16_at(b, name + 4);
        (0..u16_at(b, name + 2)).find_map(|i| {
            let rec = name + 6 + 12 * i;
            if u16_at(b, rec) != 3 || u16_at(b, rec + 6) != 1 {
                return None;
            }
            let (len, off) = (u16_at(b, rec + 8), u16_at(b, rec + 10));
            let units: Vec<u16> = b[strings + off..strings + off + len]
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16(&units).ok()
        })
    }

    #[test]
    fn icons_map_to_the_spec_code_points() {
        let expected = [
            (Icon::Gear, 0x2699),
            (Icon::Power, 0x23FB),
            (Icon::Caret, 0x25BE),
            (Icon::Disclosure, 0x25B8),
        ];
        assert_eq!(Icon::ALL.len(), expected.len());
        for (icon, cp) in expected {
            let chars: Vec<u32> = icon.glyph().chars().map(u32::from).collect();
            assert_eq!(chars, [cp], "{icon:?}");
        }
    }

    #[test]
    fn icon_font_has_an_outline_for_every_code_point() {
        for cp in [0x2699, 0x23FB, 0x25BE, 0x25B8] {
            let gid = glyph_id(ICON_FONT_BYTES, cp)
                .unwrap_or_else(|| panic!("no cmap entry for U+{cp:04X}"));
            assert_ne!(gid, 0, "U+{cp:04X} maps to .notdef");
            assert!(
                outline_len(ICON_FONT_BYTES, gid) > 0,
                "U+{cp:04X} has no outline"
            );
        }
    }

    #[test]
    fn icon_font_family_matches_icon_font() {
        assert_eq!(
            family_name(ICON_FONT_BYTES).as_deref(),
            Some("Rustortion Icons")
        );
        assert_eq!(
            ICON_FONT.family,
            iced::font::Family::Name("Rustortion Icons")
        );
    }

    #[test]
    fn cmap_reader_rejects_a_code_point_the_subset_dropped() {
        // Adwaita Mono has all three; the subset dropped them, so a reader that says yes is broken.
        for cp in [0x2691, 0x25B9, u32::from('A')] {
            assert_eq!(glyph_id(ICON_FONT_BYTES, cp), None, "U+{cp:04X}");
        }
    }
}
