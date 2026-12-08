//! What the level meters read (RL-3 SG-2…SG-5): both peaks, their clip latches and the poll's
//! pace, plus the engine's xruns and CPU for the tab row. `level_block` draws the peaks.

use iced::time::Duration;
use iced::widget::{row, text};
use iced::{Color, Element, Theme};

use crate::backend::Trim;
use crate::components::widgets::common::SPACING_NORMAL;
use crate::i18n::Translations;
use crate::messages::Message;
use crate::theme::{Palette, TYPE_META};
use crate::tr;
use rustortion_core::audio::peak_meter::PeakMeterInfo;

/// The bar spans −60 … 0 dB; above −6 dB it turns hot.
pub const METER_FLOOR_DB: f32 = -60.0;
pub const HOT_DB: f32 = -6.0;
/// A reading at or below this is silence, shown as `-∞`.
const SILENCE_DB: f32 = -100.0;

/// The poll's pace while the readings move.
pub const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// The pace once nothing has changed for [`QUIET_POLLS`] polls; the engine holds a peak 2 s,
/// so no clip falls between two idle polls.
pub const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// Unchanged polls (0.5 s at the fast pace) before the poll slows down.
pub const QUIET_POLLS: u32 = 25;

/// Where `db` falls along a bar `track` px wide, from its left edge.
pub fn meter_x(db: f32, track: f32) -> f32 {
    track * ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)
}

/// Which semantic colour a reading takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Quiet,
    Normal,
    Hot,
    Over,
}

impl Level {
    /// A peak's colour: red at or above 0 dB, warning above −6 dB, else green (SG-4).
    pub fn of_peak(db: f32) -> Self {
        if db >= 0.0 {
            Self::Over
        } else if db > HOT_DB {
            Self::Hot
        } else {
            Self::Normal
        }
    }

    pub fn color(self, theme: &Theme) -> Color {
        let p = Palette::of(theme);
        match self {
            Self::Quiet => p.meta,
            Self::Normal => p.success,
            Self::Hot => p.warning,
            Self::Over => p.danger,
        }
    }
}

/// `db` as a signed value with one decimal, never `-0.0`: `+0.0 dB`, `-12.5 dB` (SG-6).
pub fn signed_db(db: f32, t: &Translations) -> String {
    // Adding 0.0 turns a rounded −0.0 into +0.0.
    let tenths = (db * 10.0).round() / 10.0 + 0.0;
    format!("{tenths:+.1} {}", t.db)
}

/// A peak's value: `-18.4 dB`, or `-∞ dB` at silence (SG-4).
pub fn peak_text(db: f32, t: &Translations) -> String {
    if db > SILENCE_DB {
        signed_db(db, t)
    } else {
        format!("-∞ {}", t.db)
    }
}

/// What one poll changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Polled {
    /// Some reading draws differently.
    pub changed: bool,
    /// The IN and OUT latches that this poll set (each was clear before).
    pub clipped_in: bool,
    pub clipped_out: bool,
}

/// What a peak draws: its value to a tenth (silence as one value) and whether it is over.
fn drawn(info: &PeakMeterInfo) -> (i32, bool) {
    if info.peak_db > SILENCE_DB {
        ((info.peak_db * 10.0).round() as i32, info.peak_db >= 0.0)
    } else {
        (i32::MIN, false)
    }
}

const fn index(trim: Trim) -> usize {
    match trim {
        Trim::Input => 0,
        Trim::Output => 1,
    }
}

pub struct PeakMeterDisplay {
    /// The OUT peak.
    info: PeakMeterInfo,
    /// The IN peak; silence for a backend that does not meter it.
    input: PeakMeterInfo,
    xrun_count: u64,
    cpu_load: f32,
    /// Each block's clip mark, latched at 0 dB until the player clicks it (SG-5).
    clipped: [bool; 2],
    /// A trim drag this window opened, by block; its release or the pointer's exit ends it.
    dragging: [bool; 2],
    /// Polls in a row that changed nothing.
    quiet_polls: u32,
}

impl Default for PeakMeterDisplay {
    fn default() -> Self {
        Self::new()
    }
}

impl PeakMeterDisplay {
    pub const fn new() -> Self {
        Self {
            info: PeakMeterInfo::silence(),
            input: PeakMeterInfo::silence(),
            xrun_count: 0,
            cpu_load: 0.0,
            clipped: [false; 2],
            dragging: [false; 2],
            quiet_polls: 0,
        }
    }

    /// Set the OUT peak and the engine readouts, outside a poll (no latch, no pace).
    pub const fn update(&mut self, info: PeakMeterInfo, xrun_count: u64, cpu_load: f32) {
        self.info = info;
        self.xrun_count = xrun_count;
        self.cpu_load = cpu_load;
    }

    /// Take one poll's readings: latch any peak at 0 dB and count a poll that changed nothing.
    /// `out` is the OUT peak with xruns and CPU; `None` leaves them as they were.
    pub fn poll(
        &mut self,
        out: Option<(PeakMeterInfo, u64, f32)>,
        input: Option<PeakMeterInfo>,
    ) -> Polled {
        let before = self.fingerprint();
        if let Some((info, xrun_count, cpu_load)) = out {
            self.update(info, xrun_count, cpu_load);
        }
        self.input = input.unwrap_or_else(PeakMeterInfo::silence);
        let changed = self.fingerprint() != before;
        self.quiet_polls = if changed {
            0
        } else {
            self.quiet_polls.saturating_add(1)
        };
        Polled {
            changed,
            clipped_in: self.latch(Trim::Input),
            clipped_out: self.latch(Trim::Output),
        }
    }

    /// Latch `trim`'s mark if its peak is at 0 dB; true if this set it.
    fn latch(&mut self, trim: Trim) -> bool {
        let over = self.peak(trim).peak_db >= 0.0;
        let mark = &mut self.clipped[index(trim)];
        let set = over && !*mark;
        *mark |= over;
        set
    }

    /// Everything a poll can change that the window draws.
    fn fingerprint(&self) -> ((i32, bool), (i32, bool), u64, i32) {
        (
            drawn(&self.info),
            drawn(&self.input),
            self.xrun_count,
            self.cpu_load.round() as i32,
        )
    }

    /// How long until the next poll: fast while the readings move (m2).
    pub const fn poll_interval(&self) -> Duration {
        if self.quiet_polls < QUIET_POLLS {
            POLL_INTERVAL
        } else {
            IDLE_POLL_INTERVAL
        }
    }

    pub const fn peak(&self, trim: Trim) -> &PeakMeterInfo {
        match trim {
            Trim::Input => &self.input,
            Trim::Output => &self.info,
        }
    }

    pub const fn is_clipped(&self, trim: Trim) -> bool {
        self.clipped[index(trim)]
    }

    /// Clear `trim`'s clip mark; true if it was latched.
    pub const fn clear_clip(&mut self, trim: Trim) -> bool {
        let was = self.clipped[index(trim)];
        self.clipped[index(trim)] = false;
        was
    }

    /// A drag on `trim`'s slider set a value.
    pub const fn drag_moved(&mut self, trim: Trim) {
        self.dragging[index(trim)] = true;
    }

    /// The drag on `trim` ended; true if one was open.
    pub const fn drag_ended(&mut self, trim: Trim) -> bool {
        let was = self.dragging[index(trim)];
        self.dragging[index(trim)] = false;
        was
    }

    /// `xruns` and `CPU` for the tab row (TR-3).
    pub fn view_status(&self) -> Element<'_, Message> {
        let xrun_level = if self.xrun_count > 0 {
            Level::Over
        } else {
            Level::Quiet
        };

        let cpu_level = if self.cpu_load > 80.0 {
            Level::Over
        } else if self.cpu_load > 50.0 {
            Level::Hot
        } else {
            Level::Quiet
        };

        let xrun_count = self.xrun_count;
        let cpu_load = self.cpu_load;

        row![
            text(format!("{} {xrun_count}", tr!(xruns)))
                .size(TYPE_META)
                .style(move |t: &Theme| iced::widget::text::Style {
                    color: Some(xrun_level.color(t)),
                }),
            text(format!("{} {cpu_load:.0}%", tr!(cpu)))
                .size(TYPE_META)
                .style(move |t: &Theme| iced::widget::text::Style {
                    color: Some(cpu_level.color(t)),
                }),
        ]
        .spacing(SPACING_NORMAL)
        .align_y(iced::Alignment::Center)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(peak_db: f32) -> PeakMeterInfo {
        PeakMeterInfo {
            peak_db,
            peak_linear: 10f32.powf(peak_db / 20.0),
            is_clipping: peak_db >= -0.45,
        }
    }

    #[test]
    fn the_hot_tick_sits_at_minus_6_db_on_both_tracks() {
        // SG-3: −6 dB is 54/60 = 90 % of a −60 … 0 dB track; 56 px, and 112 px in the wide form.
        assert!((meter_x(HOT_DB, 56.0) - 50.4).abs() < 1e-4);
        assert!((meter_x(HOT_DB, 112.0) - 100.8).abs() < 1e-4);
        assert!(meter_x(-60.0, 56.0).abs() < 1e-4);
        assert!(meter_x(-90.0, 56.0).abs() < 1e-4);
        assert!((meter_x(3.0, 56.0) - 56.0).abs() < 1e-4);
    }

    #[test]
    fn peaks_take_their_colour_at_the_spec_s_edges() {
        // SG-4: green; warning above −6 dB; red at or above 0 dB.
        assert_eq!(Level::of_peak(-18.4), Level::Normal);
        assert_eq!(Level::of_peak(-6.0), Level::Normal);
        assert_eq!(Level::of_peak(-5.9), Level::Hot);
        assert_eq!(Level::of_peak(-0.1), Level::Hot);
        assert_eq!(Level::of_peak(0.0), Level::Over);
    }

    #[test]
    fn two_identical_polls_change_nothing_the_second_time() {
        // m2: the second poll draws nothing new; after 0.5 s of them the poll slows to 200 ms.
        let mut m = PeakMeterDisplay::new();
        let out = Some((reading(-12.5), 0, 18.0));
        assert!(m.poll(out.clone(), Some(reading(-18.4))).changed);
        assert_eq!(m.poll(out.clone(), Some(reading(-18.4))), Polled::default());
        // A change finer than the drawn tenth and a CPU wobble under half a percent are not changes.
        let wobble = Some((reading(-12.52), 0, 18.3));
        assert!(!m.poll(wobble, Some(reading(-18.41))).changed);
        for _ in 2..QUIET_POLLS {
            assert_eq!(m.poll_interval(), POLL_INTERVAL);
            assert!(!m.poll(out.clone(), Some(reading(-18.4))).changed);
        }
        assert_eq!(m.poll_interval(), Duration::from_millis(200));
        // Any drawn change brings the fast pace back: a peak, an xrun, the CPU.
        assert!(
            m.poll(Some((reading(-12.5), 1, 18.0)), Some(reading(-18.4)))
                .changed
        );
        assert_eq!(m.poll_interval(), Duration::from_millis(20));
    }

    #[test]
    fn a_peak_at_0_db_latches_until_cleared() {
        // SG-5: the mark latches at 0 dB, outlives the peak, and a click clears it.
        let mut m = PeakMeterDisplay::new();
        let quiet = Some((reading(-12.5), 0, 0.0));
        assert_eq!(
            m.poll(quiet.clone(), Some(reading(-0.1))),
            Polled {
                changed: true,
                ..Polled::default()
            }
        );
        assert!(!m.is_clipped(Trim::Input));
        let p = m.poll(quiet.clone(), Some(reading(0.0)));
        assert!(p.clipped_in && !p.clipped_out);
        // Still over: already latched, so not set again.
        assert!(!m.poll(quiet.clone(), Some(reading(0.3))).clipped_in);
        assert!(!m.poll(quiet, Some(reading(-20.0))).clipped_in);
        assert!(m.is_clipped(Trim::Input));
        assert!(m.clear_clip(Trim::Input));
        assert!(!m.clear_clip(Trim::Input));
        assert!(!m.is_clipped(Trim::Input));
        // OUT latches on its own.
        let p = m.poll(Some((reading(0.0), 0, 0.0)), Some(reading(-20.0)));
        assert!(p.clipped_out && !p.clipped_in);
        assert!(m.is_clipped(Trim::Output) && !m.is_clipped(Trim::Input));
    }

    #[test]
    fn values_read_signed_with_minus_infinity_at_silence_in_both_languages() {
        // SG-4 / SG-6 and Z-2: `-18.4 dB`, `-∞ dB`, always signed; ZH says 分贝.
        use crate::i18n::Language;
        let en = Translations::for_language(Language::English);
        let zh = Translations::for_language(Language::ZhCn);
        assert_eq!(peak_text(-18.4, en), "-18.4 dB");
        assert_eq!(peak_text(-100.0, en), "-∞ dB");
        assert_eq!(peak_text(f32::NEG_INFINITY, en), "-∞ dB");
        assert_eq!(peak_text(0.4, en), "+0.4 dB");
        assert_eq!(signed_db(0.0, en), "+0.0 dB");
        assert_eq!(signed_db(-0.01, en), "+0.0 dB");
        assert_eq!(signed_db(-12.5, en), "-12.5 dB");
        assert_eq!(signed_db(6.0, en), "+6.0 dB");
        assert_eq!(peak_text(-48.8, zh), "-48.8 分贝");
        assert_eq!(peak_text(-120.0, zh), "-∞ 分贝");
        assert_eq!(signed_db(-12.5, zh), "-12.5 分贝");
        assert_eq!(signed_db(0.0, zh), "+0.0 分贝");
    }
}
