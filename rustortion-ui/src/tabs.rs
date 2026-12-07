use serde::{Deserialize, Serialize};

use crate::i18n::Translations;
use crate::stages::{StageCategory, StageConfig};

/// A fresh install opens on NAM; a persisted tab still wins (TR-2). `Cabinet` keeps its
/// serialized name, since saved states hold it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Tab {
    Amp,
    #[default]
    Nam,
    Effects,
    Cabinet,
    Io,
}

/// The tab row, left to right: NAM first, then the signal's order (TR-1).
pub const TAB_ORDER: [Tab; 5] = [Tab::Nam, Tab::Io, Tab::Amp, Tab::Effects, Tab::Cabinet];

impl Tab {
    /// The tab's word in the current language.
    pub fn label(self) -> &'static str {
        self.label_in(crate::tr!())
    }

    pub const fn label_in(self, t: &Translations) -> &'static str {
        match self {
            Self::Nam => t.tab_nam,
            Self::Io => t.tab_io,
            Self::Amp => t.tab_amp,
            Self::Effects => t.tab_effects,
            Self::Cabinet => t.tab_cabinet,
        }
    }

    pub const fn stage_category(self) -> Option<StageCategory> {
        match self {
            Self::Amp => Some(StageCategory::Amp),
            Self::Effects => Some(StageCategory::Effect),
            _ => None,
        }
    }
}

/// The tab a stage is edited on: NAM stages on `Tab::Nam`, the rest by category.
pub const fn tab_for_stage(cfg: &StageConfig) -> Tab {
    match cfg {
        StageConfig::Nam(_) => Tab::Nam,
        _ => match cfg.category() {
            StageCategory::Amp => Tab::Amp,
            StageCategory::Effect => Tab::Effects,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stages::StageType;

    #[test]
    fn nam_stages_belong_to_the_nam_tab_and_the_rest_to_their_category() {
        assert_eq!(tab_for_stage(&StageConfig::from(StageType::Nam)), Tab::Nam);
        assert_eq!(
            tab_for_stage(&StageConfig::from(StageType::Preamp)),
            Tab::Amp
        );
        assert_eq!(
            tab_for_stage(&StageConfig::from(StageType::Reverb)),
            Tab::Effects
        );
        assert_eq!(Tab::Nam.stage_category(), None);
    }

    #[test]
    fn tabs_run_nam_input_amp_effects_cabinet_and_open_on_nam() {
        // TR-1: NAM · INPUT · AMP · EFFECTS · CABINET; TR-2: a fresh install opens on NAM.
        assert_eq!(
            TAB_ORDER,
            [Tab::Nam, Tab::Io, Tab::Amp, Tab::Effects, Tab::Cabinet]
        );
        assert_eq!(Tab::default(), Tab::Nam);
    }

    #[test]
    fn tab_words_are_the_existing_keys_in_both_languages() {
        // TR-1: ZH NAM · 输入 · 音箱 · 效果 · 箱体.
        let words = |t: &Translations| TAB_ORDER.map(|tab| tab.label_in(t));
        assert_eq!(
            words(&crate::i18n::EN),
            ["NAM", "INPUT", "AMP", "EFFECTS", "CABINET"]
        );
        assert_eq!(
            words(&crate::i18n::ZH_CN),
            ["NAM", "输入", "音箱", "效果", "箱体"]
        );
    }

    #[test]
    fn a_persisted_tab_still_wins_and_cabinet_keeps_its_name() {
        // TR-2: every saved name reads back as the tab it named, whatever the default; no
        // rename, no alias.
        for (saved, tab) in [
            ("\"Amp\"", Tab::Amp),
            ("\"Io\"", Tab::Io),
            ("\"Effects\"", Tab::Effects),
            ("\"Cabinet\"", Tab::Cabinet),
            ("\"Nam\"", Tab::Nam),
        ] {
            assert_eq!(
                serde_json::from_str::<Tab>(saved).ok(),
                Some(tab),
                "{saved}"
            );
        }
        assert_eq!(
            serde_json::to_string(&Tab::Cabinet).ok().as_deref(),
            Some("\"Cabinet\"")
        );
    }
}
