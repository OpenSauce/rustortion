//! The first line of the NAM tab's Cabinet IR unit: what the cab's model's file claims about
//! a cab, set against what plays (nam-cab-mem CM-5…CM-8). The line is words only: it never
//! switches the cab.

use crate::components::ir_cabinet_control::IrStatus;
use crate::i18n::{Translations, fill};

/// What a model's file claims about a cab, set against what plays (CM-7 rows 6–11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CabClaim {
    /// Row 6: the file says cab included, and an IR plays too.
    IncludedTwo,
    /// Row 7: as row 6, read from the model's name.
    NameTwo,
    /// Row 8: the file says no cab, and no IR plays.
    NoCabNone,
    /// Row 9.
    Included,
    /// Row 10.
    Name,
    /// Row 11.
    NoCab,
}

impl CabClaim {
    /// Only the pairings that leave two cabs or none warn.
    pub const fn warns(self) -> bool {
        matches!(self, Self::IncludedTwo | Self::NameTwo | Self::NoCabNone)
    }

    pub const fn words(self, t: &Translations) -> &'static str {
        match self {
            Self::IncludedTwo => t.cab_claim_included_two,
            Self::NameTwo => t.cab_claim_name_two,
            Self::NoCabNone => t.cab_claim_no_cab_none,
            Self::Included => t.cab_claim_included,
            Self::Name => t.cab_claim_name,
            Self::NoCab => t.cab_claim_no_cab,
        }
    }
}

/// The claim for a model's `includes_cab` / `cab_from_name`; `None` when it says nothing.
/// An IR plays when the switch is on and one is chosen: a missing IR still counts as chosen.
pub const fn cab_claim(
    includes_cab: Option<bool>,
    cab_from_name: bool,
    ir_bypassed: bool,
    ir: IrStatus,
) -> Option<CabClaim> {
    let ir_plays = !ir_bypassed && !matches!(ir, IrStatus::NoneSelected);
    match (includes_cab, cab_from_name, ir_plays) {
        (Some(true), false, true) => Some(CabClaim::IncludedTwo),
        (Some(true), true, true) => Some(CabClaim::NameTwo),
        (Some(false), false, false) => Some(CabClaim::NoCabNone),
        (Some(true), false, false) => Some(CabClaim::Included),
        (Some(true), true, false) => Some(CabClaim::Name),
        (Some(false), false, true) => Some(CabClaim::NoCab),
        // A name only ever says "included"; with no claim there is no line (CM-T5).
        (Some(false), true, _) | (None, _, _) => None,
    }
}

/// The line's words: the claim, led by `NAM <n> · ` when the cab's stage (`cab_idx`) is not
/// the selected one (CM-5).
pub fn line_words(
    t: &Translations,
    claim: CabClaim,
    cab_idx: usize,
    selected: Option<usize>,
) -> String {
    let words = claim.words(t);
    if selected == Some(cab_idx) {
        words.to_owned()
    } else {
        let stage = format!("{} {}", t.stage_nam, cab_idx + 1);
        fill(t.cab_line_stage, &[&stage, words])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;

    #[test]
    fn the_claim_follows_cm7_rows_6_to_11_for_every_ir_state() {
        // CM-7, first row wins. "IR on with an IR" = switch on and one chosen (a missing IR
        // counts as chosen); "no IR plays" = switch off, or none chosen.
        use CabClaim::{Included, IncludedTwo, Name, NameTwo, NoCab, NoCabNone};
        use IrStatus::{Missing, NoneSelected, Present};
        // (bypassed, IR): on+Present, on+Missing, on+NoneSelected, bypassed+Present,
        // bypassed+NoneSelected.
        let ir_states = [
            (false, Present),
            (false, Missing),
            (false, NoneSelected),
            (true, Present),
            (true, NoneSelected),
        ];
        // (includes_cab, cab_from_name) → the claim in each of the five IR states.
        let table: [(Option<bool>, bool, [Option<CabClaim>; 5]); 4] = [
            // The file says included: rows 6, 6, 9, 9, 9.
            (
                Some(true),
                false,
                [
                    Some(IncludedTwo),
                    Some(IncludedTwo),
                    Some(Included),
                    Some(Included),
                    Some(Included),
                ],
            ),
            // The name says included: rows 7, 7, 10, 10, 10.
            (
                Some(true),
                true,
                [
                    Some(NameTwo),
                    Some(NameTwo),
                    Some(Name),
                    Some(Name),
                    Some(Name),
                ],
            ),
            // The file says no cab: rows 11, 11, 8, 8, 8.
            (
                Some(false),
                false,
                [
                    Some(NoCab),
                    Some(NoCab),
                    Some(NoCabNone),
                    Some(NoCabNone),
                    Some(NoCabNone),
                ],
            ),
            // The file says nothing: no line (row 12 is not built).
            (None, false, [None; 5]),
        ];
        for (includes_cab, from_name, expected) in table {
            for ((bypassed, ir), want) in ir_states.into_iter().zip(expected) {
                assert_eq!(
                    cab_claim(includes_cab, from_name, bypassed, ir),
                    want,
                    "{includes_cab:?} from name {from_name}, bypassed {bypassed}, {ir:?}"
                );
            }
        }
        // Neither "the file says" nor "its name says": no line.
        for (bypassed, ir) in ir_states {
            assert_eq!(cab_claim(Some(false), true, bypassed, ir), None);
            assert_eq!(cab_claim(None, true, bypassed, ir), None);
        }
        // A bypassed IR that is also missing plays nothing.
        assert_eq!(
            cab_claim(Some(false), false, true, Missing),
            Some(NoCabNone)
        );
    }

    #[test]
    fn only_two_cabs_and_no_cab_warn() {
        // CM-7's Colour column: rows 6–8 warning, 9–11 meta.
        use CabClaim::{Included, IncludedTwo, Name, NameTwo, NoCab, NoCabNone};
        for claim in [IncludedTwo, NameTwo, NoCabNone] {
            assert!(claim.warns(), "{claim:?}");
        }
        for claim in [Included, Name, NoCab] {
            assert!(!claim.warns(), "{claim:?}");
        }
    }

    #[test]
    fn each_claim_reads_as_section_l_words_it() {
        // nam-cab-mem §L, EN and ZH_CN.
        use CabClaim::{Included, IncludedTwo, Name, NameTwo, NoCab, NoCabNone};
        let en = Translations::for_language(Language::English);
        let zh = Translations::for_language(Language::ZhCn);
        for (claim, en_words, zh_words) in [
            (Included, "The file says: cab included", "文件标注：含箱体"),
            (Name, "Its name says: cab included", "文件名显示：含箱体"),
            (NoCab, "The file says: no cab", "文件标注：不含箱体"),
            (
                IncludedTwo,
                "The file says: cab included · with the IR on, two cabs",
                "文件标注：含箱体 · IR 开启时为两个箱体",
            ),
            (
                NameTwo,
                "Its name says: cab included · with the IR on, two cabs",
                "文件名显示：含箱体 · IR 开启时为两个箱体",
            ),
            (
                NoCabNone,
                "The file says: no cab · with no IR playing, no cab",
                "文件标注：不含箱体 · 没有 IR 播放时没有箱体",
            ),
        ] {
            assert_eq!(claim.words(en), en_words, "{claim:?}");
            assert_eq!(claim.words(zh), zh_words, "{claim:?}");
        }
    }

    #[test]
    fn the_line_names_the_cab_s_stage_only_when_another_is_selected() {
        // CM-5: bare for the cab's stage, `NAM <n> · <words>` otherwise (n = chain index + 1).
        let en = Translations::for_language(Language::English);
        let zh = Translations::for_language(Language::ZhCn);
        assert_eq!(
            line_words(en, CabClaim::Included, 2, Some(2)),
            "The file says: cab included"
        );
        assert_eq!(
            line_words(zh, CabClaim::Included, 2, Some(2)),
            "文件标注：含箱体"
        );
        assert_eq!(
            line_words(en, CabClaim::Included, 2, Some(0)),
            "NAM 3 · The file says: cab included"
        );
        assert_eq!(
            line_words(zh, CabClaim::Included, 2, Some(0)),
            "NAM 3 · 文件标注：含箱体"
        );
        // K9, the longest prefixed claim.
        assert_eq!(
            line_words(en, CabClaim::NameTwo, 2, Some(5)),
            "NAM 3 · Its name says: cab included · with the IR on, two cabs"
        );
    }
}
