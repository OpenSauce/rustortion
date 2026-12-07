//! Undo / Redo (RL-3 §UN): snapshots of the rig, the selected preset and its baseline; one
//! step per gesture, 50 deep, behind a handle the app is given (UN-5).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use iced::time::{Duration, Instant};
use rustortion_core::preset::Preset;

use crate::components::preset_bar::StepNames;
use crate::handlers::preset::PresetSelection;
use crate::i18n::fill;
use crate::stages::{
    CompressorMessage, DelayMessage, EqMessage, LevelMessage, MultibandSaturatorMessage,
    NamMessage, NoiseGateMessage, PowerAmpMessage, PreampMessage, ReverbMessage, StageConfig,
    StageMessage, StageType, ToneStackMessage, TremoloMessage, stage_type_label,
};
use crate::tr;

/// UN-5: the oldest step goes past this.
pub const DEPTH: usize = 50;
/// UN-4: changes to one control without a release message, this close together, are one step.
pub const GROUP_WINDOW: Duration = Duration::from_secs(1);
/// The status key of a line carrying `Undo` for the step just made (AM-6, TB-9, TB-10).
pub const UNDO_LINE: &str = "undo-line";

/// What one step puts back: the rig, the selection and its baseline (UN-2).
#[derive(Clone)]
pub struct Snapshot {
    pub rig: Preset,
    pub selection: PresetSelection,
}

/// A continuous control whose consecutive changes join one step (UN-4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Group {
    StageParam { stage: usize, param: String },
    IrGain,
    HighpassCutoff,
    LowpassCutoff,
}

struct Step {
    name: String,
    /// The state the step returns to.
    snapshot: Snapshot,
    /// When the snapshot was stored, for [`History::drop_since`].
    seq: u64,
}

/// A point in a history's life; steps stored from it on can be dropped (RL-3d3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryMark(u64);

/// The two stacks. Empty at start-up and never saved (UN-5).
#[derive(Default)]
pub struct History {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// The step on top is still taking changes from this control, last at this time.
    open: Option<(Group, Instant)>,
    /// A fixed time for tests of the UN-4 window; `None` reads the clock.
    clock: Option<Instant>,
    /// The next stored snapshot's number.
    next_seq: u64,
}

impl History {
    /// Whether a change to `group` at `now` joins the step on top instead of adding one.
    pub fn joins(&self, group: Option<&Group>, now: Instant) -> bool {
        matches!(
            (group, &self.open),
            (Some(g), Some((open, at)))
                if g == open && now.saturating_duration_since(*at) <= GROUP_WINDOW
        )
    }

    /// The joined change happened at `now`: the window runs from the last change.
    pub const fn touch(&mut self, now: Instant) {
        if let Some((_, at)) = &mut self.open {
            *at = now;
        }
    }

    const fn step(&mut self, name: String, snapshot: Snapshot) -> Step {
        self.next_seq += 1;
        Step {
            name,
            snapshot,
            seq: self.next_seq - 1,
        }
    }

    /// A new step that returns to `before`; the redo side goes (UN-5).
    pub fn push(&mut self, name: String, group: Option<Group>, before: Snapshot, now: Instant) {
        self.redo.clear();
        let step = self.step(name, before);
        self.undo.push_back(step);
        if self.undo.len() > DEPTH {
            self.undo.pop_front();
        }
        self.open = group.map(|g| (g, now));
    }

    /// Take the top step back: its name and the state to put back. `current` is what redo
    /// returns to.
    pub fn undo(&mut self, current: Snapshot) -> Option<(String, Snapshot)> {
        let step = self.undo.pop_back()?;
        self.open = None;
        let moved = self.step(step.name.clone(), current);
        self.redo.push(moved);
        Some((step.name, step.snapshot))
    }

    /// Do the last undone step again; `current` is what undo returns to.
    pub fn redo(&mut self, current: Snapshot) -> Option<(String, Snapshot)> {
        let step = self.redo.pop()?;
        self.open = None;
        let moved = self.step(step.name.clone(), current);
        self.undo.push_back(moved);
        if self.undo.len() > DEPTH {
            self.undo.pop_front();
        }
        Some((step.name, step.snapshot))
    }

    pub fn undo_name(&self) -> Option<&str> {
        self.undo.back().map(|s| s.name.as_str())
    }

    pub fn redo_name(&self) -> Option<&str> {
        self.redo.last().map(|s| s.name.as_str())
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub const fn redo_len(&self) -> usize {
        self.redo.len()
    }

    /// Both sides go (RL-3d3: a host preset pick or state restore).
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.open = None;
    }

    /// The point steps stored from now on start at.
    pub const fn mark(&self) -> HistoryMark {
        HistoryMark(self.next_seq)
    }

    /// Drop every step, on either side, whose snapshot was stored at or after `mark`. Only the
    /// top of each side can be that new, so the rest keep their order. True if any went.
    pub fn drop_since(&mut self, mark: HistoryMark) -> bool {
        let before = (self.undo.len(), self.redo.len());
        self.undo.retain(|s| s.seq < mark.0);
        self.redo.retain(|s| s.seq < mark.0);
        let dropped = before != (self.undo.len(), self.redo.len());
        if dropped {
            self.open = None;
        }
        dropped
    }
}

/// The history behind a lock, so the plugin can keep it outside the editor (UN-5); the audio
/// thread never touches it.
#[derive(Clone, Default)]
pub struct HistoryHandle(Arc<Mutex<History>>);

impl HistoryHandle {
    fn history(&self) -> MutexGuard<'_, History> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn joins(&self, group: Option<&Group>, now: Instant) -> bool {
        self.history().joins(group, now)
    }

    /// The time a step is stamped with.
    pub fn now(&self) -> Instant {
        self.history().clock.unwrap_or_else(Instant::now)
    }

    /// Stamp steps with `at` instead of the clock (tests of the UN-4 window).
    pub fn set_clock(&self, at: Option<Instant>) {
        self.history().clock = at;
    }

    pub fn touch(&self, now: Instant) {
        self.history().touch(now);
    }

    pub fn push(&self, name: String, group: Option<Group>, before: Snapshot, now: Instant) {
        self.history().push(name, group, before, now);
    }

    pub fn undo(&self, current: Snapshot) -> Option<(String, Snapshot)> {
        self.history().undo(current)
    }

    pub fn redo(&self, current: Snapshot) -> Option<(String, Snapshot)> {
        self.history().redo(current)
    }

    /// The step names `↩` and `↪` would take; `None` disables the glyph.
    pub fn names(&self) -> StepNames {
        let history = self.history();
        StepNames {
            undo: history.undo_name().map(str::to_owned),
            redo: history.redo_name().map(str::to_owned),
        }
    }

    /// Steps on the undo and the redo side.
    pub fn len(&self) -> (usize, usize) {
        let history = self.history();
        (history.undo_len(), history.redo_len())
    }

    pub fn clear(&self) {
        self.history().clear();
    }

    /// The point steps stored from now on start at.
    pub fn mark(&self) -> HistoryMark {
        self.history().mark()
    }

    /// See [`History::drop_since`].
    pub fn drop_since(&self, mark: HistoryMark) -> bool {
        self.history().drop_since(mark)
    }
}

/// The glyph's hint: `Undo: Tone Stack 4 · Bass`, or the bare word with nothing to take (UN-6).
pub fn hint_text(undo: bool, step: Option<&str>) -> String {
    match (undo, step) {
        (true, Some(name)) => fill(tr!(hint_undo), &[name]),
        (false, Some(name)) => fill(tr!(hint_redo), &[name]),
        (true, None) => tr!(undo).to_owned(),
        (false, None) => tr!(redo).to_owned(),
    }
}

/// `Tone Stack 4`: the stage's type and its chain position, as `Removed <stage>` says it.
pub fn stage_label(stage_type: StageType, idx: usize) -> String {
    format!("{} {}", stage_type_label(&stage_type), idx + 1)
}

/// The step name of `msg` to the stage at `idx`, and whether its control is continuous (a
/// slider, whose changes join one step). A NAM model pick is `Model` (UN-6).
pub fn stage_step(stage: &StageConfig, idx: usize, msg: &StageMessage) -> (String, bool) {
    if matches!(msg, StageMessage::Nam(NamMessage::ModelSelected(_))) {
        return (tr!(step_model).to_owned(), false);
    }
    let (param, continuous) = param_label(msg);
    let name = format!("{} · {param}", stage_label(stage.stage_type(), idx));
    (name, continuous)
}

/// The control's label as the card draws it, without a trailing colon.
fn param_label(msg: &StageMessage) -> (String, bool) {
    use StageMessage as S;
    let slider = |label: &str| (label.to_owned(), true);
    let pick = |label: &str| {
        let label = label.trim_end_matches([':', '：']);
        (label.to_owned(), false)
    };
    let band = |band: &str, what: &str| (format!("{band} {what}"), true);
    match msg {
        S::Preamp(m) => match m {
            PreampMessage::GainChanged(_) => slider(tr!(gain)),
            PreampMessage::BiasChanged(_) => slider(tr!(bias)),
            PreampMessage::ClipperChanged(_) => pick(tr!(clipper)),
        },
        S::Compressor(m) => slider(match m {
            CompressorMessage::ThresholdChanged(_) => tr!(threshold),
            CompressorMessage::RatioChanged(_) => tr!(ratio),
            CompressorMessage::AttackChanged(_) => tr!(attack),
            CompressorMessage::ReleaseChanged(_) => tr!(release),
            CompressorMessage::MakeupChanged(_) => tr!(makeup),
        }),
        S::ToneStack(m) => match m {
            ToneStackMessage::ModelChanged(_) => pick(tr!(model)),
            ToneStackMessage::BassChanged(_) => slider(tr!(bass)),
            ToneStackMessage::MidChanged(_) => slider(tr!(mid)),
            ToneStackMessage::TrebleChanged(_) => slider(tr!(treble)),
            ToneStackMessage::PresenceChanged(_) => slider(tr!(presence)),
        },
        S::PowerAmp(m) => match m {
            PowerAmpMessage::TypeChanged(_) => pick(tr!(type_label)),
            PowerAmpMessage::DriveChanged(_) => slider(tr!(drive)),
            PowerAmpMessage::SagChanged(_) => slider(tr!(sag)),
            PowerAmpMessage::SagReleaseChanged(_) => slider(tr!(sag_release)),
        },
        S::Level(LevelMessage::GainChanged(_)) => slider(tr!(gain)),
        S::NoiseGate(m) => match m {
            NoiseGateMessage::ThresholdChanged(_) => slider(tr!(threshold)),
            NoiseGateMessage::RangeChanged(_) => slider(tr!(range)),
            NoiseGateMessage::AttackChanged(_) => slider(tr!(attack)),
            NoiseGateMessage::HoldChanged(_) => slider(tr!(hold)),
            NoiseGateMessage::ReleaseChanged(_) => slider(tr!(release)),
            NoiseGateMessage::KeyFromInputToggled(_) => pick(tr!(gate_key_from_input)),
        },
        S::MultibandSaturator(m) => {
            use MultibandSaturatorMessage as M;
            match m {
                M::LowDriveChanged(_) => band(tr!(low_band), tr!(drive)),
                M::MidDriveChanged(_) => band(tr!(mid_band), tr!(drive)),
                M::HighDriveChanged(_) => band(tr!(high_band), tr!(drive)),
                M::LowLevelChanged(_) => band(tr!(low_band), tr!(level)),
                M::MidLevelChanged(_) => band(tr!(mid_band), tr!(level)),
                M::HighLevelChanged(_) => band(tr!(high_band), tr!(level)),
                M::LowFreqChanged(_) => slider(tr!(low_freq)),
                M::HighFreqChanged(_) => slider(tr!(high_freq)),
            }
        }
        S::Nam(m) => match m {
            NamMessage::ModelSelected(_) => pick(tr!(step_model)),
            NamMessage::InputGainChanged(_) => slider(tr!(nam_input_gain)),
            NamMessage::OutputGainChanged(_) => slider(tr!(nam_output_gain)),
            NamMessage::MixChanged(_) => slider(tr!(nam_mix)),
            NamMessage::NormalizeToggled(_) => pick(tr!(nam_normalize)),
        },
        S::Delay(m) => slider(match m {
            DelayMessage::DelayTimeChanged(_) => tr!(delay_time),
            DelayMessage::FeedbackChanged(_) => tr!(feedback),
            DelayMessage::MixChanged(_) => tr!(dry_wet),
        }),
        S::Reverb(m) => slider(match m {
            ReverbMessage::RoomSizeChanged(_) => tr!(room_size),
            ReverbMessage::DampingChanged(_) => tr!(damping),
            ReverbMessage::MixChanged(_) => tr!(dry_wet),
        }),
        S::Eq(EqMessage::GainChanged(band, _)) => {
            let hz = rustortion_core::amp::stages::eq::BAND_FREQS
                .get(*band)
                .copied()
                .unwrap_or_default();
            (format!("{} {}", band_freq(hz), tr!(hz)), true)
        }
        S::Tremolo(m) => slider(match m {
            TremoloMessage::RateChanged(_) => tr!(rate),
            TremoloMessage::DepthChanged(_) => tr!(depth),
            TremoloMessage::ShapeChanged(_) => tr!(shape),
        }),
    }
}

/// An EQ band as its fader is labelled: `125`, `1k`, `1.6k`.
fn band_freq(hz: f64) -> String {
    if hz >= 1000.0 {
        let k = hz / 1000.0;
        if (k - k.round()).abs() < 0.01 {
            format!("{}k", k.round() as u32)
        } else {
            format!("{k:.1}k")
        }
    } else {
        format!("{}", hz as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::preset::PresetHandler;

    /// A snapshot told apart by its pitch.
    fn snap(pitch: i32) -> Snapshot {
        Snapshot {
            rig: Preset {
                pitch_shift_semitones: pitch,
                ..Preset::default()
            },
            selection: PresetHandler::new_from_presets(Vec::new()).selection(),
        }
    }

    fn pitch(s: &Snapshot) -> i32 {
        s.rig.pitch_shift_semitones
    }

    #[test]
    fn undo_returns_the_state_before_and_redo_the_state_after() {
        let mut h = History::default();
        let t = Instant::now();
        h.push("A".into(), None, snap(0), t);
        let (name, before) = h.undo(snap(1)).unwrap();
        assert_eq!((name.as_str(), pitch(&before)), ("A", 0));
        assert_eq!(h.redo_name(), Some("A"));
        let (name, after) = h.redo(snap(0)).unwrap();
        assert_eq!((name.as_str(), pitch(&after)), ("A", 1));
        assert_eq!((h.undo_len(), h.redo_len()), (1, 0));
    }

    /// UN-5: the 51st step drops the oldest.
    #[test]
    fn the_fifty_first_step_drops_the_oldest() {
        let mut h = History::default();
        let t = Instant::now();
        for i in 0..51 {
            h.push(format!("step {i}"), None, snap(i), t);
        }
        assert_eq!(h.undo_len(), 50);
        let mut last = None;
        while let Some((name, _)) = h.undo(snap(-1)) {
            last = Some(name);
        }
        assert_eq!(last.as_deref(), Some("step 1"), "step 0 was dropped");
    }

    /// UN-5: an edit after an undo clears the redo side.
    #[test]
    fn a_new_step_after_an_undo_clears_redo() {
        let mut h = History::default();
        let t = Instant::now();
        h.push("A".into(), None, snap(0), t);
        h.push("B".into(), None, snap(1), t);
        h.undo(snap(2));
        assert_eq!(h.redo_len(), 1);
        h.push("C".into(), None, snap(1), t);
        assert_eq!(h.redo_len(), 0);
        assert!(h.redo(snap(9)).is_none());
    }

    /// UN-4: one control's changes join while each is within 1 s of the last.
    #[test]
    fn changes_to_one_control_within_a_second_of_the_last_join() {
        let mut h = History::default();
        let t = Instant::now();
        let bass = Group::StageParam {
            stage: 3,
            param: "Bass".into(),
        };
        let mid = Group::StageParam {
            stage: 3,
            param: "Mid".into(),
        };
        h.push("Bass".into(), Some(bass.clone()), snap(0), t);
        // A drag longer than 1 s in all, each change 0.9 s after the last.
        for n in 1..=3 {
            let at = t + Duration::from_millis(900 * n);
            assert!(h.joins(Some(&bass), at), "change {n}");
            h.touch(at);
        }
        assert!(!h.joins(Some(&mid), t), "another control");
        assert!(!h.joins(None, t), "a pick or toggle never joins");
        let late = t + Duration::from_millis(2700 + 1001);
        assert!(!h.joins(Some(&bass), late), "past the window");
    }

    #[test]
    fn nothing_joins_a_step_after_undo_or_redo() {
        let mut h = History::default();
        let t = Instant::now();
        h.push("A".into(), Some(Group::IrGain), snap(0), t);
        h.undo(snap(1));
        assert!(!h.joins(Some(&Group::IrGain), t));
        h.redo(snap(0));
        assert!(!h.joins(Some(&Group::IrGain), t));
    }

    /// RL-3d3: steps stored from the mark on go, on both sides; earlier ones stay.
    #[test]
    fn drop_since_keeps_the_steps_stored_before_the_mark() {
        let h = HistoryHandle::default();
        let t = Instant::now();
        h.push("A".into(), None, snap(0), t);
        h.push("B".into(), None, snap(1), t);
        h.undo(snap(2));
        let mark = h.mark();
        assert!(!h.drop_since(mark), "nothing stored since");
        assert_eq!(h.len(), (1, 1));

        // An edit after the mark: the redo side went with it, and the edit goes now.
        h.push("C".into(), Some(Group::IrGain), snap(1), t);
        assert!(h.drop_since(mark));
        assert_eq!(h.len(), (1, 0));
        assert_eq!(h.names().undo.as_deref(), Some("A"));
        assert!(!h.joins(Some(&Group::IrGain), t), "the open step went too");

        // An undo after the mark stores a new redo snapshot, which goes; A stays undone.
        let mark = h.mark();
        h.undo(snap(3));
        assert!(h.drop_since(mark));
        assert_eq!(h.len(), (0, 0));
    }

    #[test]
    fn the_handle_shares_one_history() {
        let a = HistoryHandle::default();
        let b = a.clone();
        a.push("A".into(), None, snap(0), Instant::now());
        assert_eq!(b.names().undo.as_deref(), Some("A"));
        assert_eq!(b.len(), (1, 0));
        b.clear();
        assert_eq!(a.len(), (0, 0));
    }

    #[test]
    fn step_names_follow_un6() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let tone = StageConfig::from(StageType::ToneStack);
        let bass = StageMessage::ToneStack(ToneStackMessage::BassChanged(0.5));
        assert_eq!(
            stage_step(&tone, 3, &bass),
            ("Tone Stack 4 · Bass".to_owned(), true)
        );
        let model = StageMessage::ToneStack(ToneStackMessage::ModelChanged(
            rustortion_core::amp::stages::tonestack::ToneStackModel::British,
        ));
        assert_eq!(
            stage_step(&tone, 3, &model),
            ("Tone Stack 4 · Model".to_owned(), false)
        );
        let nam = StageConfig::from(StageType::Nam);
        let pick = StageMessage::Nam(NamMessage::ModelSelected("x".into()));
        assert_eq!(stage_step(&nam, 2, &pick), ("Model".to_owned(), false));
        let eq = StageConfig::from(StageType::Eq);
        let band = StageMessage::Eq(EqMessage::GainChanged(8, 1.0));
        assert!(stage_step(&eq, 0, &band).0.starts_with("Graphic EQ 1 · "));
        assert_eq!(hint_text(true, Some("Revert")), "Undo: Revert");
        assert_eq!(hint_text(false, Some("Revert")), "Redo: Revert");
        assert_eq!(hint_text(true, None), "Undo");
    }
}
