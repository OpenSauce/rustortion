//! One answer to "can this NAM stage run as set?" (RL-3 SG-13). The chain word, the AMP link
//! row's tag, the NAM pane's notice and the NAM list's rate marker all map from [`NamStatus`].

use rustortion_core::amp::stages::nam::NamConfig;
use rustortion_core::nam::registry;

use crate::components::dialogs::settings::OVERSAMPLING_FACTORS;
use crate::tr;

/// A NAM stage's health, whether or not it is bypassed (callers apply bypass themselves).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamStatus {
    /// The model is loaded and runs at the engine rate, or the engine rate is not known yet.
    Ready,
    /// No model chosen.
    Empty,
    /// The stage names a model the registry does not have.
    Missing,
    /// The model runs at `model_hz`, not the engine rate, so the engine passes it through dry.
    RateMismatch { model_hz: u32 },
}

impl NamStatus {
    /// The reason in the existing wording; `None` when the stage runs.
    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::Ready => None,
            Self::Empty => Some(tr!(nam_no_model_loaded)),
            Self::Missing => Some(tr!(nam_model_not_found)),
            Self::RateMismatch { .. } => Some(tr!(nam_rate_mismatch_title)),
        }
    }

    pub const fn warns(self) -> bool {
        !matches!(self, Self::Ready)
    }

    /// The model's rate when that is the problem.
    pub const fn mismatch_rate(self) -> Option<u32> {
        match self {
            Self::RateMismatch { model_hz } => Some(model_hz),
            _ => None,
        }
    }
}

/// A named model's status from its rate (`None`: not loaded). An `engine_hz` of 0 is unknown
/// (plugin editor before the host activates), so it never mismatches; 1 Hz is rounding.
pub const fn model_status(model_hz: Option<u32>, engine_hz: u32) -> NamStatus {
    match model_hz {
        None => NamStatus::Missing,
        Some(hz) if engine_hz != 0 && hz.abs_diff(engine_hz) > 1 => {
            NamStatus::RateMismatch { model_hz: hz }
        }
        Some(_) => NamStatus::Ready,
    }
}

/// The status of a stage holding `model`; `model_rate` gives a loaded model's native rate.
pub fn nam_status(
    model: Option<&str>,
    engine_hz: u32,
    model_rate: &dyn Fn(&str) -> Option<u32>,
) -> NamStatus {
    model.map_or(NamStatus::Empty, |key| {
        model_status(model_rate(key), engine_hz)
    })
}

/// A loaded model's native rate, from the process-global registry.
pub fn registry_rate(key: &str) -> Option<u32> {
    registry::get(key).map(|model| model.expected_sample_rate() as u32)
}

/// [`nam_status`] against the registry: what every caller in the app asks.
pub fn of_config(cfg: &NamConfig, engine_hz: u32) -> NamStatus {
    nam_status(cfg.model_name.as_deref(), engine_hz, &registry_rate)
}

/// The one change that makes the engine run at a mismatched model's rate (RM-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateFix {
    /// The device rate × this factor is the model's rate: oversampling alone fixes it.
    Oversampling(u32),
    /// No oversampling and no factor fits: the device rate must change.
    Rate,
    /// Oversampling is on and no factor fits: the rate must change and oversampling go to 1×.
    Both,
}

/// What would make `device_hz × oversampling` the model's rate; 1 Hz is rounding, as in
/// [`model_status`].
pub fn rate_fix(model_hz: u32, device_hz: u32, oversampling: u32) -> RateFix {
    let factor = OVERSAMPLING_FACTORS
        .into_iter()
        .find(|&k| k != oversampling && model_hz.abs_diff(device_hz.saturating_mul(k)) <= 1);
    match factor {
        Some(k) => RateFix::Oversampling(k),
        None if oversampling == 1 => RateFix::Rate,
        None => RateFix::Both,
    }
}

/// The SG-13 table, shared by every caller's agreement test.
#[cfg(test)]
pub(crate) mod table {
    use super::NamStatus;

    pub const LOADED: &str = "Pack/Loaded";
    pub const AT_44K: &str = "Pack/At 44k";
    pub const GONE: &str = "Pack/Gone";

    /// The fixture registry: two loaded models, one at 48 kHz and one at 44.1 kHz.
    pub fn rate(key: &str) -> Option<u32> {
        match key {
            LOADED => Some(48_000),
            AT_44K => Some(44_100),
            _ => None,
        }
    }

    /// (case, model, engine rate, status the spec gives).
    pub const CASES: [(&str, Option<&str>, u32, NamStatus); 8] = [
        ("loaded", Some(LOADED), 48_000, NamStatus::Ready),
        ("model missing", Some(GONE), 48_000, NamStatus::Missing),
        ("empty stage", None, 48_000, NamStatus::Empty),
        (
            "rate mismatch",
            Some(AT_44K),
            48_000,
            NamStatus::RateMismatch { model_hz: 44_100 },
        ),
        ("rate unknown", Some(AT_44K), 0, NamStatus::Ready),
        ("rate unknown, loaded", Some(LOADED), 0, NamStatus::Ready),
        ("rate unknown, missing", Some(GONE), 0, NamStatus::Missing),
        ("rate unknown, empty", None, 0, NamStatus::Empty),
    ];
}

#[cfg(test)]
mod tests {
    use super::table::{CASES, rate};
    use super::*;
    use crate::i18n::{self, Language};

    #[test]
    fn the_status_table() {
        for (case, model, engine, want) in CASES {
            assert_eq!(nam_status(model, engine, &rate), want, "{case}");
        }
    }

    #[test]
    fn every_problem_warns_with_its_existing_words() {
        i18n::set_language(Language::English);
        assert_eq!(NamStatus::Ready.reason(), None);
        assert_eq!(NamStatus::Empty.reason(), Some("No model loaded"));
        assert_eq!(NamStatus::Missing.reason(), Some("Model not found"));
        assert_eq!(
            NamStatus::RateMismatch { model_hz: 44_100 }.reason(),
            Some("BYPASSED: sample rate mismatch")
        );
        for (case, _, _, status) in CASES {
            assert_eq!(status.warns(), status.reason().is_some(), "{case}");
        }
    }

    #[test]
    fn the_pane_the_list_and_the_link_row_say_the_same() {
        use super::super::{pane, view};
        i18n::set_language(Language::English);
        for (case, model, engine, status) in CASES {
            let tag = crate::stages::nam::row_tag(status);
            let notice = pane::notice(status);
            // The pane says every problem: in a notice, or for an empty stage in its title.
            let pane_words = notice
                .map(|(words, _)| words.to_owned())
                .or_else(|| (status == NamStatus::Empty).then(|| pane::pane_title(None)));
            assert_eq!(pane_words.map(|w| w.to_uppercase()), tag, "{case}");
            // The switcher word warns for exactly the same stages (SW-3).
            let (word, _) = pane::switcher_word(0, false, false, status);
            assert_eq!(word.ends_with('!'), tag.is_some(), "{case}: switcher");
            // The list marks a model exactly when a stage holding it shows the rate notice.
            if let Some(model_hz) = model.and_then(rate) {
                assert_eq!(
                    view::list_marker(model_hz, engine),
                    notice.and_then(|(_, hz)| hz),
                    "{case}"
                );
            }
        }
    }

    #[test]
    fn a_rate_one_hertz_off_still_matches() {
        assert_eq!(
            model_status(Some(44_100), 48_000),
            NamStatus::RateMismatch { model_hz: 44_100 }
        );
        assert_eq!(model_status(Some(48_000), 48_000), NamStatus::Ready);
        assert_eq!(model_status(Some(47_999), 48_000), NamStatus::Ready);
        assert_eq!(model_status(Some(48_001), 48_000), NamStatus::Ready);
        assert_eq!(
            model_status(Some(48_000), 96_000),
            NamStatus::RateMismatch { model_hz: 48_000 }
        );
    }

    #[test]
    fn the_fix_is_oversampling_when_a_factor_fits_else_the_rate() {
        // RM-2: (model, device, oversampling) → the change that makes them meet.
        for (model, device, os, want) in [
            (48_000, 48_000, 2, RateFix::Oversampling(1)),
            (96_000, 48_000, 1, RateFix::Oversampling(2)),
            (96_000, 48_000, 4, RateFix::Oversampling(2)),
            (44_100, 48_000, 1, RateFix::Rate),
            (44_100, 48_000, 2, RateFix::Both),
            (88_200, 44_100, 4, RateFix::Oversampling(2)),
            (48_001, 48_000, 2, RateFix::Oversampling(1)),
        ] {
            assert_eq!(
                rate_fix(model, device, os),
                want,
                "{model} / {device} × {os}"
            );
        }
    }

    #[test]
    fn an_unknown_engine_rate_has_no_notice() {
        // RM-4: before the host activates the rate is 0 and nothing mismatches.
        let status = model_status(Some(44_100), 0);
        assert_eq!(status, NamStatus::Ready);
        assert_eq!(super::super::pane::notice(status), None);
    }

    #[test]
    fn only_a_rate_mismatch_names_a_rate() {
        assert_eq!(
            NamStatus::RateMismatch { model_hz: 44_100 }.mismatch_rate(),
            Some(44_100)
        );
        for status in [NamStatus::Ready, NamStatus::Empty, NamStatus::Missing] {
            assert_eq!(status.mismatch_rate(), None);
        }
    }
}
