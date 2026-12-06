use iced::Element;

use crate::components::widgets::common::{labeled_row, styled_pick_list};
use crate::messages::Message;
use crate::tr;

/// Width of the INPUT tab's Engine pick lists (Pitch Shift, Oversampling Factor), I-4.
pub const ENGINE_PICK_WIDTH: f32 = 96.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemitoneOption(pub i32);

impl std::fmt::Display for SemitoneOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0 == 0 {
            write!(f, "Off")
        } else {
            write!(f, "{:+}", self.0)
        }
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

    /// The "Pitch Shift" row of the Engine section: a 96 px pick list at the control edge (I-4).
    pub fn view(&self) -> Element<'static, Message> {
        labeled_row(
            tr!(pitch_shift),
            styled_pick_list(
                SEMITONE_OPTIONS.to_vec(),
                Some(SemitoneOption(self.semitones)),
                |opt| Message::PitchShiftChanged(opt.0),
            )
            .width(ENGINE_PICK_WIDTH),
        )
        .into()
    }
}
