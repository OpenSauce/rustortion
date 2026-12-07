use iced::widget::text::Wrapping;
use iced::widget::{Space, text};
use iced::{Alignment, Element, Length};
use rustortion_core::audio::engine::PITCH_SHIFTER_LATENCY_FRAMES;

use crate::components::widgets::common::{labeled_row, styled_pick_list, switchless_rail_unit};
use crate::i18n::{Translations, fill};
use crate::messages::Message;
use crate::theme::{self, ColorTheme, FIELD_HEIGHT, TYPE_META};
use crate::tr;

/// Width of the INPUT tab's pick lists (Semitones, the plugin's Oversampling Factor), IN-2.
pub const ENGINE_PICK_WIDTH: f32 = 96.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemitoneOption(pub i32);

impl std::fmt::Display for SemitoneOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&semitone_label(self.0, tr!()))
    }
}

/// `Off` at 0 (translated, IN-3), signed semitones otherwise.
fn semitone_label(semitones: i32, t: &Translations) -> String {
    if semitones == 0 {
        t.pitch_off.to_owned()
    } else {
        format!("{semitones:+}")
    }
}

const SEMITONE_OPTIONS: [SemitoneOption; 25] = [
    SemitoneOption(-12),
    SemitoneOption(-11),
    SemitoneOption(-10),
    SemitoneOption(-9),
    SemitoneOption(-8),
    SemitoneOption(-7),
    SemitoneOption(-6),
    SemitoneOption(-5),
    SemitoneOption(-4),
    SemitoneOption(-3),
    SemitoneOption(-2),
    SemitoneOption(-1),
    SemitoneOption(0),
    SemitoneOption(1),
    SemitoneOption(2),
    SemitoneOption(3),
    SemitoneOption(4),
    SemitoneOption(5),
    SemitoneOption(6),
    SemitoneOption(7),
    SemitoneOption(8),
    SemitoneOption(9),
    SemitoneOption(10),
    SemitoneOption(11),
    SemitoneOption(12),
];

pub struct PitchShiftControl {
    semitones: i32,
}

impl PitchShiftControl {
    pub fn new(semitones: i32) -> Self {
        Self {
            semitones: semitones.clamp(-12, 12),
        }
    }

    pub fn set_semitones(&mut self, semitones: i32) {
        self.semitones = semitones.clamp(-12, 12);
    }

    pub const fn get_semitones(&self) -> i32 {
        self.semitones
    }

    /// At 0 the shifter is out of the path: grey rail, dim title (IN-3).
    pub const fn is_off(&self) -> bool {
        self.semitones == 0
    }

    /// `Adds 43 ms latency` while shifting at a known `rate` (the device's, where the
    /// shifter runs); nothing while off or before the rate is known (IN-3).
    fn latency_note_in(&self, rate: u32, t: &Translations) -> Option<String> {
        if self.is_off() || rate == 0 {
            return None;
        }
        let frames = PITCH_SHIFTER_LATENCY_FRAMES as u64;
        let ms = (frames * 1000 + u64::from(rate) / 2) / u64::from(rate);
        Some(fill(t.pitch_latency, &[&ms.to_string()]))
    }

    /// The Pitch Shift rail unit: no power glyph, the Semitones row, and the latency note
    /// at the row's right inset while shifting (IN-2, IN-3). Its body never dims.
    pub fn view(&self, rate: u32, theme: ColorTheme) -> Element<'static, Message> {
        let pick = styled_pick_list(
            SEMITONE_OPTIONS.to_vec(),
            Some(SemitoneOption(self.semitones)),
            |opt| Message::PitchShiftChanged(opt.0),
        )
        .width(ENGINE_PICK_WIDTH);
        let mut body = labeled_row(tr!(pitch_semitones), pick).height(FIELD_HEIGHT);
        if let Some(note) = self.latency_note_in(rate, tr!()) {
            body = body.push(Space::new().width(Length::Fill)).push(
                text(note)
                    .size(TYPE_META)
                    .wrapping(Wrapping::None)
                    .style(theme::text_meta),
            );
        }
        switchless_rail_unit(
            tr!(pitch_shift),
            self.is_off(),
            theme,
            body.align_y(Alignment::Center).into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, ZH_CN};

    #[test]
    fn the_note_gives_the_shifters_latency_at_the_engine_rate() {
        // IN-3: 2048 frames, 43 ms at 48 kHz and 46 ms at 44.1 kHz; no note while the rate
        // is unknown or the shifter is off.
        let shifted = PitchShiftControl::new(2);
        assert_eq!(
            shifted.latency_note_in(48_000, &EN).as_deref(),
            Some("Adds 43 ms latency")
        );
        assert_eq!(
            shifted.latency_note_in(44_100, &EN).as_deref(),
            Some("Adds 46 ms latency")
        );
        assert_eq!(
            shifted.latency_note_in(48_000, &ZH_CN).as_deref(),
            Some("增加 43 毫秒延迟")
        );
        assert_eq!(shifted.latency_note_in(0, &EN), None);
        assert_eq!(PitchShiftControl::new(0).latency_note_in(48_000, &EN), None);
    }

    #[test]
    fn zero_semitones_is_off_and_reads_off_in_both_languages() {
        // IN-3: the pick list reads `Off` (关); the rest are signed semitones.
        assert!(PitchShiftControl::new(0).is_off());
        assert!(!PitchShiftControl::new(-5).is_off());
        assert_eq!(semitone_label(0, &EN), "Off");
        assert_eq!(semitone_label(0, &ZH_CN), "关");
        assert_eq!(semitone_label(2, &EN), "+2");
        assert_eq!(semitone_label(-5, &ZH_CN), "-5");
    }
}
