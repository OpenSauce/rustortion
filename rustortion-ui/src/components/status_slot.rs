//! The status and hint slot in the tab row (RL-3 §SS): one line saying what happened, or
//! what the control under the pointer does.

use std::borrow::Cow;

use iced::time::{Duration, Instant};
use iced::widget::text::Wrapping;
use iced::widget::{Space, button, container, row, text, tooltip};
use iced::{Alignment, Color, Element, Length, Theme};

use crate::components::widgets::common::{target_button, tip};
use crate::messages::{Message, StatusMessage};
use crate::tabs::Tab;
use crate::theme::{self, Palette, SPACE_S, SPACE_XXS, TARGET_CELL, TYPE_META};

/// How often a live timed message is checked for expiry (F-12).
pub const TICK: Duration = Duration::from_secs(1);

const INFO_FOR: Duration = Duration::from_secs(6);
const SUCCESS_FOR: Duration = Duration::from_secs(4);
/// A message carrying an action (Undo, Open Folder) stays longer (SS-2).
const WITH_ACTION_FOR: Duration = Duration::from_secs(8);
/// The slot's height: the × cell, centred on the tab words' line (SS-1).
const SLOT_HEIGHT: f32 = TARGET_CELL;
const LINE_HEIGHT: f32 = 16.0;
/// Space between the text and its action word's box (SS-6); the ghost hover shows the box.
const ACTION_GAP: f32 = 8.0;

/// What a reported line is (SS-2). Hints do not go through [`StatusSlot::report`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Success,
    Warning,
    Error,
}

impl StatusKind {
    /// Warnings and errors stay until dismissed (SS-4).
    pub const fn is_sticky(self) -> bool {
        matches!(self, Self::Warning | Self::Error)
    }

    const fn lifetime(self, has_action: bool) -> Option<Duration> {
        match self {
            _ if self.is_sticky() => None,
            _ if has_action => Some(WITH_ACTION_FOR),
            Self::Info => Some(INFO_FOR),
            _ => Some(SUCCESS_FOR),
        }
    }
}

/// One word button after the text: its label and the message it sends (SS-6).
#[derive(Debug, Clone)]
pub struct StatusAction {
    pub label: Cow<'static, str>,
    pub message: Message,
}

impl StatusAction {
    pub fn new(label: impl Into<Cow<'static, str>>, message: Message) -> Self {
        Self {
            label: label.into(),
            message,
        }
    }
}

/// Which control a hint came from, so one control's exit never clears another's hint when
/// both share a text (sliders all say the same thing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintKey {
    /// A control the window has once (Record, ‹, ›).
    Named(&'static str),
    /// One of a row of like controls (chain words), by position.
    Indexed(&'static str, usize),
    /// A slider: its stage (none outside the chain) and the config field it edits.
    Slider {
        stage: Option<usize>,
        field: &'static str,
    },
    /// A noise gate's activity dot, by chain position; its text follows the state (D-7).
    GateDot { stage: usize },
}

/// What the preset bar and the sheets show; a hint set under one state is stale under another,
/// since the control it came from may be gone without its exit event (SS-7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BarState {
    pub tab: Tab,
    pub sheet_open: bool,
    pub save_field: bool,
    pub prompt: bool,
}

#[derive(Debug, Clone)]
struct Line {
    kind: StatusKind,
    text: String,
    action: Option<StatusAction>,
    expires: Option<Instant>,
    /// Set by [`StatusSlot::report_as`], so [`StatusSlot::withdraw`] removes only this line.
    key: Option<&'static str>,
    /// A preset's description, which the next preset's selection replaces or clears.
    describes_preset: bool,
    /// Reported for the preset being picked: that pick's own description leaves it up (PR-3).
    stands_in: bool,
}

#[derive(Debug, Clone)]
struct Hint {
    key: HintKey,
    text: Cow<'static, str>,
    bar: BarState,
}

/// What the slot draws now.
#[derive(Debug, Clone, Copy)]
pub enum Shown<'a> {
    Line {
        kind: StatusKind,
        text: &'a str,
        action: Option<&'a StatusAction>,
    },
    Hint(&'a str),
}

/// The slot's state: the last reported line and the current hint. Nothing is queued.
#[derive(Debug, Clone, Default)]
pub struct StatusSlot {
    line: Option<Line>,
    hint: Option<Hint>,
}

impl StatusSlot {
    /// Show `text` as a `kind` line, with an optional action word (SS-8).
    pub fn report(
        &mut self,
        kind: StatusKind,
        text: impl Into<String>,
        action: Option<StatusAction>,
    ) {
        self.report_at(Instant::now(), kind, text, action);
    }

    /// [`Self::report`] for a line tied to a condition (the clip latch, a missing IR): `key`
    /// lets [`Self::withdraw`] take it down when the condition ends (SS-4).
    pub fn report_as(
        &mut self,
        key: &'static str,
        kind: StatusKind,
        text: impl Into<String>,
        action: Option<StatusAction>,
    ) {
        self.report_keyed_at(Instant::now(), Some(key), kind, text, action);
    }

    /// Remove the line reported under `key` if it is the one showing; any other line stays.
    pub fn withdraw(&mut self, key: &str) {
        if self.line.as_ref().is_some_and(|l| l.key == Some(key)) {
            self.line = None;
        }
    }

    /// Whether the line reported under `key` is the one showing.
    pub fn shows(&self, key: &str) -> bool {
        self.line.as_ref().is_some_and(|l| l.key == Some(key))
    }

    /// [`Self::report`] at a given time, so timers can be driven explicitly.
    pub fn report_at(
        &mut self,
        now: Instant,
        kind: StatusKind,
        text: impl Into<String>,
        action: Option<StatusAction>,
    ) {
        self.report_keyed_at(now, None, kind, text, action);
    }

    fn report_keyed_at(
        &mut self,
        now: Instant,
        key: Option<&'static str>,
        kind: StatusKind,
        text: impl Into<String>,
        action: Option<StatusAction>,
    ) {
        // SS-3: info never covers a warning or error; a result (success) ends one (SS-4).
        if kind == StatusKind::Info && self.is_dismissable() {
            return;
        }
        let expires = kind.lifetime(action.is_some()).map(|d| now + d);
        self.line = Some(Line {
            kind,
            text: text.into(),
            action,
            expires,
            key,
            describes_preset: false,
            stands_in: false,
        });
    }

    /// [`Self::report_as`] for a line about the preset being picked, shown in place of its
    /// description (RL-4 PR-3); the next preset's selection replaces or clears it.
    pub fn report_for_preset(
        &mut self,
        key: &'static str,
        kind: StatusKind,
        text: impl Into<String>,
        action: Option<StatusAction>,
    ) {
        self.report_for_preset_at(Instant::now(), key, kind, text, action);
    }

    fn report_for_preset_at(
        &mut self,
        now: Instant,
        key: &'static str,
        kind: StatusKind,
        text: impl Into<String>,
        action: Option<StatusAction>,
    ) {
        self.report_keyed_at(now, Some(key), kind, text, action);
        if let Some(line) = self.line.as_mut().filter(|l| l.key == Some(key)) {
            line.describes_preset = true;
            line.stands_in = true;
        }
    }

    /// The selected preset's description as a timed info line; none, or blank, shows nothing
    /// and clears the previous preset's description (TB-18).
    pub fn describe_preset(&mut self, description: Option<&str>) {
        self.describe_preset_at(Instant::now(), description);
    }

    fn describe_preset_at(&mut self, now: Instant, description: Option<&str>) {
        if let Some(line) = self.line.as_mut().filter(|l| l.stands_in) {
            line.stands_in = false;
            return;
        }
        if let Some(description) = description.map(str::trim).filter(|d| !d.is_empty()) {
            self.report_at(now, StatusKind::Info, description, None);
            if let Some(line) = self.line.as_mut().filter(|l| l.kind == StatusKind::Info) {
                line.describes_preset = true;
            }
        } else if self.line.as_ref().is_some_and(|l| l.describes_preset) {
            self.line = None;
        }
    }

    /// A warning or error is showing, so × and Esc have something to dismiss.
    pub fn is_dismissable(&self) -> bool {
        self.line.as_ref().is_some_and(|l| l.kind.is_sticky())
    }

    /// Whether a timed line is live, so the 1 s tick must run.
    pub fn needs_tick(&self) -> bool {
        self.line.as_ref().is_some_and(|l| l.expires.is_some())
    }

    pub fn update(&mut self, message: StatusMessage, bar: BarState) {
        if self.hint.as_ref().is_some_and(|h| h.bar != bar) {
            self.hint = None;
        }
        match message {
            StatusMessage::Tick(now) => {
                if self
                    .line
                    .as_ref()
                    .and_then(|l| l.expires)
                    .is_some_and(|at| now >= at)
                {
                    self.line = None;
                }
            }
            StatusMessage::Dismiss => {
                if self.is_dismissable() {
                    self.line = None;
                }
            }
            StatusMessage::Hint { key, text } => self.hint = Some(Hint { key, text, bar }),
            StatusMessage::HintEnd(key) => {
                if self.hint.as_ref().is_some_and(|h| h.key == key) {
                    self.hint = None;
                }
            }
        }
    }

    /// The control whose hint is set, shown or not.
    pub fn hint_key(&self) -> Option<HintKey> {
        self.hint.as_ref().map(|h| h.key)
    }

    /// Replace the text of `key`'s hint while the pointer stays on it; any other hint stays.
    pub fn retext_hint(&mut self, key: HintKey, text: impl Into<Cow<'static, str>>) {
        if let Some(hint) = self.hint.as_mut().filter(|h| h.key == key) {
            hint.text = text.into();
        }
    }

    /// The line if there is one, else the hint if it was set under the bar as it is now.
    pub fn shown(&self, bar: BarState) -> Option<Shown<'_>> {
        if let Some(line) = &self.line {
            return Some(Shown::Line {
                kind: line.kind,
                text: &line.text,
                action: line.action.as_ref(),
            });
        }
        self.hint
            .as_ref()
            .filter(|h| h.bar == bar)
            .map(|h| Shown::Hint(&h.text))
    }
}

fn color_of(kind: Option<StatusKind>, theme: &Theme) -> Color {
    let p = Palette::of(theme);
    match kind {
        None => p.meta,
        Some(StatusKind::Info | StatusKind::Success) => p.text,
        Some(StatusKind::Warning) => p.warning,
        Some(StatusKind::Error) => p.danger,
    }
}

/// One 11 px line, cut at the slot's edge with the whole text in a tooltip (SS-5, F-11
/// fallback: clipped, no ellipsis). Never taller than the × cell.
pub fn view(slot: &StatusSlot, bar: BarState) -> Element<'_, Message> {
    // No height of its own, so the empty slot is the layout the shown one is checked against.
    let empty = || Space::new().width(Length::Fill).into();
    let Some(shown) = slot.shown(bar) else {
        return empty();
    };
    let (kind, full, action) = match shown {
        Shown::Line { kind, text, action } => (Some(kind), text, action),
        Shown::Hint(text) => (None, text, None),
    };

    // Height Shrink with a 24 px strut: iced lays a Fill-height child out after the fixed
    // ones, so the text gets only what the action and × leave (SS-5) and shrinks to fit (SS-6).
    let mut line = row![Space::new().height(SLOT_HEIGHT)]
        .width(Length::Fill)
        .align_y(Alignment::Center);
    let mark = match kind {
        Some(StatusKind::Success) => Some(("\u{2713}", None)),
        Some(k) if k.is_sticky() => Some(("\u{26a0}", Some(k))),
        _ => None,
    };
    if let Some((glyph, colour)) = mark {
        line = line.push(
            meta_text(glyph)
                .style(move |t: &Theme| text::Style {
                    color: Some(
                        colour.map_or_else(|| Palette::of(t).success, |k| color_of(Some(k), t)),
                    ),
                })
                .wrapping(Wrapping::None),
        );
        line = line.push(Space::new().width(SPACE_S));
    }

    let words = container(
        meta_text(full)
            .wrapping(Wrapping::None)
            .style(move |t: &Theme| text::Style {
                color: Some(color_of(kind, t)),
            }),
    )
    .height(Length::Fill)
    .align_y(Alignment::Center)
    .clip(true);
    line = line.push(tip(words, full, tooltip::Position::Bottom));

    if let Some(action) = action {
        line = line.push(Space::new().width(ACTION_GAP)).push(
            button(meta_text(action.label.as_ref()).wrapping(Wrapping::None))
                .padding([SPACE_XXS, SPACE_S])
                .style(theme::confirm_button)
                .on_press(action.message.clone()),
        );
    }
    line = line.push(Space::new().width(Length::Fill));
    if kind.is_some_and(StatusKind::is_sticky) {
        line = line.push(Space::new().width(SPACE_XXS)).push(target_button(
            "\u{d7}",
            Some(Message::Status(StatusMessage::Dismiss)),
            theme::icon_button,
        ));
    }
    // After the pushes: `push` widens the row's height to its Fill child's.
    line.height(Length::Shrink).into()
}

fn meta_text(content: &str) -> text::Text<'_> {
    text(content)
        .size(TYPE_META)
        .line_height(text::LineHeight::Absolute(LINE_HEIGHT.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t0: Instant, secs: u64) -> Instant {
        t0 + Duration::from_secs(secs)
    }

    fn tick(slot: &mut StatusSlot, now: Instant) {
        slot.update(StatusMessage::Tick(now), BarState::default());
    }

    fn shown_text(slot: &StatusSlot) -> Option<&str> {
        match slot.shown(BarState::default())? {
            Shown::Line { text, .. } | Shown::Hint(text) => Some(text),
        }
    }

    fn shown_kind(slot: &StatusSlot) -> Option<StatusKind> {
        match slot.shown(BarState::default())? {
            Shown::Line { kind, .. } => Some(kind),
            Shown::Hint(_) => None,
        }
    }

    const A: HintKey = HintKey::Slider {
        stage: Some(0),
        field: "/gain",
    };
    const B: HintKey = HintKey::Slider {
        stage: Some(1),
        field: "/gain",
    };

    fn hint(slot: &mut StatusSlot, text: &'static str, bar: BarState) {
        hint_from(slot, A, text, bar);
    }

    fn hint_from(slot: &mut StatusSlot, key: HintKey, text: &'static str, bar: BarState) {
        slot.update(
            StatusMessage::Hint {
                key,
                text: text.into(),
            },
            bar,
        );
    }

    fn action() -> Option<StatusAction> {
        Some(StatusAction::new("Undo", Message::RebuildTick))
    }

    #[test]
    fn empty_slot_shows_nothing_and_needs_no_tick() {
        let slot = StatusSlot::default();
        assert!(slot.shown(BarState::default()).is_none());
        assert!(!slot.needs_tick());
        assert!(!slot.is_dismissable());
    }

    #[test]
    fn error_beats_info_and_info_beats_hint() {
        let t0 = Instant::now();
        let mut slot = StatusSlot::default();
        hint(
            &mut slot,
            "Ctrl-click resets to the default",
            BarState::default(),
        );
        assert_eq!(shown_text(&slot), Some("Ctrl-click resets to the default"));

        slot.report_at(t0, StatusKind::Info, "Bright clean", None);
        assert_eq!(
            shown_text(&slot),
            Some("Bright clean"),
            "info covers a hint"
        );

        slot.report_at(t0, StatusKind::Error, "Could not save 'A': denied", None);
        slot.report_at(t0, StatusKind::Info, "Removed Preamp", None);
        assert_eq!(
            shown_text(&slot),
            Some("Could not save 'A': denied"),
            "info never covers an error"
        );
        assert_eq!(shown_kind(&slot), Some(StatusKind::Error));
    }

    #[test]
    fn same_rank_replaces_and_nothing_is_queued() {
        let t0 = Instant::now();
        let mut slot = StatusSlot::default();
        slot.report_at(t0, StatusKind::Info, "first", None);
        slot.report_at(t0, StatusKind::Info, "second", None);
        assert_eq!(shown_text(&slot), Some("second"));

        slot.report_at(t0, StatusKind::Warning, "Input clipped", None);
        slot.report_at(t0, StatusKind::Error, "Could not delete 'B'", None);
        assert_eq!(shown_text(&slot), Some("Could not delete 'B'"));
        slot.update(StatusMessage::Dismiss, BarState::default());
        assert!(
            shown_text(&slot).is_none(),
            "the warning was replaced, not queued"
        );
    }

    #[test]
    fn info_expires_after_6_s_and_8_s_with_an_action() {
        let t0 = Instant::now();
        let mut slot = StatusSlot::default();
        slot.report_at(t0, StatusKind::Info, "Bright clean", None);
        assert!(slot.needs_tick());
        tick(&mut slot, at(t0, 5));
        assert_eq!(shown_text(&slot), Some("Bright clean"));
        tick(&mut slot, at(t0, 6));
        assert!(shown_text(&slot).is_none());
        assert!(!slot.needs_tick(), "no tick once the line is gone");

        slot.report_at(t0, StatusKind::Info, "Removed Preamp", action());
        tick(&mut slot, at(t0, 7));
        assert_eq!(shown_text(&slot), Some("Removed Preamp"));
        tick(&mut slot, at(t0, 8));
        assert!(shown_text(&slot).is_none());
    }

    #[test]
    fn success_expires_after_4_s_and_8_s_for_a_recording() {
        let t0 = Instant::now();
        let mut slot = StatusSlot::default();
        slot.report_at(t0, StatusKind::Success, "Saved 'Lead'", None);
        tick(&mut slot, at(t0, 3));
        assert_eq!(shown_text(&slot), Some("Saved 'Lead'"));
        tick(&mut slot, at(t0, 4));
        assert!(shown_text(&slot).is_none());

        let open_folder = Some(StatusAction::new("Open Folder", Message::RebuildTick));
        slot.report_at(
            t0,
            StatusKind::Success,
            "Recorded 0:42 to a.wav",
            open_folder,
        );
        tick(&mut slot, at(t0, 7));
        assert!(shown_text(&slot).is_some());
        tick(&mut slot, at(t0, 8));
        assert!(shown_text(&slot).is_none());
    }

    #[test]
    fn warning_and_error_persist_until_dismissed() {
        for kind in [StatusKind::Warning, StatusKind::Error] {
            let t0 = Instant::now();
            let mut slot = StatusSlot::default();
            slot.report_at(t0, kind, "sticky", None);
            assert!(!slot.needs_tick(), "{kind:?} has no timer");
            tick(&mut slot, at(t0, 3600));
            assert_eq!(shown_text(&slot), Some("sticky"), "{kind:?}");
            assert!(slot.is_dismissable());
            slot.update(StatusMessage::Dismiss, BarState::default());
            assert!(shown_text(&slot).is_none(), "{kind:?}");
        }
    }

    #[test]
    fn the_next_result_ends_a_warning() {
        let t0 = Instant::now();
        let mut slot = StatusSlot::default();
        slot.report_at(t0, StatusKind::Warning, "Input clipped", None);
        slot.report_at(t0, StatusKind::Success, "Saved 'Lead'", None);
        assert_eq!(shown_text(&slot), Some("Saved 'Lead'"));
        assert_eq!(shown_kind(&slot), Some(StatusKind::Success));
    }

    #[test]
    fn dismiss_leaves_a_timed_line_alone() {
        let t0 = Instant::now();
        let mut slot = StatusSlot::default();
        slot.report_at(t0, StatusKind::Success, "Saved 'Lead'", None);
        assert!(!slot.is_dismissable(), "timed lines offer no ×");
        slot.update(StatusMessage::Dismiss, BarState::default());
        assert_eq!(shown_text(&slot), Some("Saved 'Lead'"));
    }

    #[test]
    fn hint_shows_until_its_control_is_left() {
        let mut slot = StatusSlot::default();
        hint(&mut slot, "a", BarState::default());
        slot.update(StatusMessage::HintEnd(A), BarState::default());
        assert!(shown_text(&slot).is_none());
    }

    #[test]
    fn leaving_one_slider_keeps_the_same_hint_of_the_next() {
        // One pointer move from A to an earlier B: iced sends B's enter, then A's exit.
        let text = "Ctrl-click resets to the default";
        let mut slot = StatusSlot::default();
        hint_from(&mut slot, A, text, BarState::default());
        hint_from(&mut slot, B, text, BarState::default());
        slot.update(StatusMessage::HintEnd(A), BarState::default());
        assert_eq!(shown_text(&slot), Some(text), "B's hint went with A's exit");
        slot.update(StatusMessage::HintEnd(B), BarState::default());
        assert!(shown_text(&slot).is_none());
    }

    #[test]
    fn retext_changes_only_the_hint_of_its_key() {
        let dot = HintKey::GateDot { stage: 0 };
        let mut slot = StatusSlot::default();
        hint_from(&mut slot, dot, "Gate open", BarState::default());
        assert_eq!(slot.hint_key(), Some(dot));
        slot.retext_hint(dot, "Gate closed");
        assert_eq!(shown_text(&slot), Some("Gate closed"));
        // Another control's hint is never rewritten.
        slot.retext_hint(HintKey::GateDot { stage: 1 }, "Gate closing");
        assert_eq!(shown_text(&slot), Some("Gate closed"));
        hint(&mut slot, "Ctrl-click resets", BarState::default());
        slot.retext_hint(dot, "Gate open");
        assert_eq!(shown_text(&slot), Some("Ctrl-click resets"));
        assert_eq!(slot.hint_key(), Some(A));
    }

    #[test]
    fn withdraw_takes_down_only_its_own_line() {
        let mut slot = StatusSlot::default();
        slot.report_as("clip-in", StatusKind::Warning, "Input clipped", None);
        slot.withdraw("ir-missing");
        assert_eq!(shown_text(&slot), Some("Input clipped"), "another key");
        slot.withdraw("clip-in");
        assert!(shown_text(&slot).is_none());

        // A save error replaced the clip warning: clearing the latch must not take it down.
        slot.report_as("clip-in", StatusKind::Warning, "Input clipped", None);
        slot.report(StatusKind::Error, "Could not save 'Lead'", None);
        slot.withdraw("clip-in");
        assert_eq!(shown_text(&slot), Some("Could not save 'Lead'"));
    }

    #[test]
    fn shows_is_true_only_while_that_keyed_line_is_the_one_up() {
        let mut slot = StatusSlot::default();
        assert!(!slot.shows("clip-in"), "an empty slot");
        slot.report_as("clip-in", StatusKind::Warning, "Input clipped", None);
        assert!(slot.shows("clip-in"));
        assert!(!slot.shows("ir-missing"), "another key");
        slot.report(StatusKind::Error, "Could not save 'Lead'", None);
        assert!(!slot.shows("clip-in"), "replaced by a line with no key");
    }

    #[test]
    fn hint_is_cleared_when_the_bar_changes_state() {
        let amp = BarState {
            tab: Tab::Amp,
            ..BarState::default()
        };
        let changes = [
            BarState {
                tab: Tab::Io,
                ..amp
            },
            BarState {
                sheet_open: true,
                ..amp
            },
            BarState {
                save_field: true,
                ..amp
            },
            BarState {
                prompt: true,
                ..amp
            },
        ];
        for changed in changes {
            let mut slot = StatusSlot::default();
            hint(&mut slot, "Ctrl-click resets to the default", amp);
            assert!(slot.shown(changed).is_none(), "{changed:?}: shown");
            // Any later slot message drops it for good, so returning to `amp` does not revive it.
            tick(&mut slot, Instant::now());
            slot.update(StatusMessage::HintEnd(B), changed);
            assert!(slot.shown(amp).is_none(), "{changed:?}: revived");
        }
    }

    #[test]
    fn the_description_is_a_6_s_info_line_and_none_shows_nothing() {
        let mut slot = StatusSlot::default();
        slot.describe_preset(None);
        assert!(shown_text(&slot).is_none());
        slot.describe_preset(Some("  "));
        assert!(shown_text(&slot).is_none());
        slot.describe_preset(Some("Bright clean with a little hair"));
        assert_eq!(shown_text(&slot), Some("Bright clean with a little hair"));
        assert_eq!(shown_kind(&slot), Some(StatusKind::Info));
        assert!(slot.needs_tick());
        let t0 = Instant::now();
        slot.describe_preset_at(t0, Some("Bright clean"));
        tick(&mut slot, at(t0, 5));
        assert_eq!(shown_text(&slot), Some("Bright clean"));
        tick(&mut slot, at(t0, 6));
        assert!(shown_text(&slot).is_none(), "gone after 6 s");
    }

    #[test]
    fn a_preset_without_a_description_clears_the_last_one_but_no_other_line() {
        let mut slot = StatusSlot::default();
        slot.describe_preset(Some("Bright clean"));
        slot.describe_preset(None);
        assert!(shown_text(&slot).is_none(), "the old description stays up");

        slot.report(StatusKind::Success, "Saved 'Lead'", None);
        slot.describe_preset(None);
        assert_eq!(shown_text(&slot), Some("Saved 'Lead'"));
        slot.report(StatusKind::Error, "boom", None);
        slot.describe_preset(Some("Bright clean"));
        assert_eq!(
            shown_text(&slot),
            Some("boom"),
            "info never covers an error"
        );
        slot.describe_preset(None);
        assert_eq!(shown_text(&slot), Some("boom"));
    }

    /// RL-4 PR-3: a line about the preset just picked stands in for that load's description.
    #[test]
    fn a_preset_line_takes_the_description_s_place_for_that_load() {
        let mut slot = StatusSlot::default();
        slot.report_for_preset("ir", StatusKind::Info, "IR still off", action());
        slot.describe_preset(Some("Bright clean"));
        assert_eq!(shown_text(&slot), Some("IR still off"));

        let mut slot = StatusSlot::default();
        slot.report_for_preset("ir", StatusKind::Info, "IR still off", action());
        slot.describe_preset(None);
        assert_eq!(shown_text(&slot), Some("IR still off"), "no description");

        // The next load's description replaces it, or its lack clears it.
        slot.describe_preset(Some("Tight lead"));
        assert_eq!(shown_text(&slot), Some("Tight lead"));
        slot.report_for_preset("ir", StatusKind::Info, "IR still off", action());
        slot.describe_preset(None);
        slot.describe_preset(None);
        assert!(shown_text(&slot).is_none());
    }

    #[test]
    fn a_warning_outranks_a_preset_line() {
        let mut slot = StatusSlot::default();
        slot.report(StatusKind::Warning, "Output clipped", None);
        slot.report_for_preset("ir", StatusKind::Info, "IR still off", action());
        slot.describe_preset(Some("Bright clean"));
        assert_eq!(shown_text(&slot), Some("Output clipped"));

        let mut slot = StatusSlot::default();
        slot.report_for_preset("ir", StatusKind::Info, "IR still off", action());
        slot.report(StatusKind::Error, "boom", None);
        assert_eq!(shown_text(&slot), Some("boom"));
        // The replaced line leaves nothing behind to swallow a later description.
        slot.update(StatusMessage::Dismiss, BarState::default());
        slot.describe_preset(Some("Bright clean"));
        assert_eq!(shown_text(&slot), Some("Bright clean"));
    }

    /// An info line with an action lives 8 s, and `withdraw` takes it down by its key.
    #[test]
    fn a_preset_line_with_an_action_lasts_8_s_and_withdraws_by_key() {
        let t0 = Instant::now();
        let mut slot = StatusSlot::default();
        slot.report_for_preset_at(t0, "ir", StatusKind::Info, "IR still off", action());
        assert!(slot.needs_tick());
        tick(&mut slot, at(t0, 7));
        assert_eq!(shown_text(&slot), Some("IR still off"));
        tick(&mut slot, at(t0, 8));
        assert!(shown_text(&slot).is_none(), "gone after 8 s");

        slot.report_for_preset("ir", StatusKind::Info, "IR still off", action());
        slot.withdraw("other");
        assert_eq!(shown_text(&slot), Some("IR still off"));
        slot.withdraw("ir");
        assert!(shown_text(&slot).is_none());
    }

    #[test]
    fn the_action_travels_with_the_line() {
        let t0 = Instant::now();
        let mut slot = StatusSlot::default();
        slot.report_at(t0, StatusKind::Info, "Removed Preamp", action());
        let Some(Shown::Line {
            action: Some(a), ..
        }) = slot.shown(BarState::default())
        else {
            panic!("no action");
        };
        assert_eq!(a.label, "Undo");
        assert!(matches!(a.message, Message::RebuildTick));
    }
}
