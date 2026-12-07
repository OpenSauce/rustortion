//! NG-4: the gate dots' readings on `SharedApp`, the poll and its C3 rules (NG-2 review).

use iced::time::Instant;
use rustortion_core::amp::stages::StageMeter;
use rustortion_core::amp::stages::noise_gate::NoiseGateConfig;

use super::*;
use crate::components::status_slot::{BarState, HintKey, Shown};
use crate::components::widgets::gate_dot::DotState;

const OPEN: StageMeter = StageMeter {
    gain: 1.0,
    level: 0.3,
    open: true,
};

fn gate(range_db: f32) -> StageConfig {
    StageConfig::NoiseGate(NoiseGateConfig {
        range_db,
        ..NoiseGateConfig::DEFAULT
    })
}

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

fn feed(app: &SharedApp<MockBackend>, readings: &[(usize, StageMeter)]) {
    app.backend.meters.lock().unwrap().readings = readings.to_vec();
}

fn poll(app: &mut SharedApp<MockBackend>, at: Instant) {
    let _ = app.update(Message::StageMeterPoll(at));
}

/// A gate (−20 dB range) then a preamp, polled once (that poll is discarded, C3d), at `t0`.
fn primed(t0: Instant) -> SharedApp<MockBackend> {
    let mut app = app(vec![gate(-20.0), stage(StageType::Preamp)]);
    poll(&mut app, t0);
    app
}

/// [`primed`], then `OPEN` taken at `t0 + 33 ms`.
fn showing_open(t0: Instant) -> SharedApp<MockBackend> {
    let mut app = primed(t0);
    feed(&app, &[(0, OPEN)]);
    poll(&mut app, ms(t0, 33));
    assert_eq!(app.gate_dot(0), Some(DotState::Open));
    app
}

fn hint_text(app: &SharedApp<MockBackend>) -> Option<&str> {
    match app.status.shown(BarState::default())? {
        Shown::Hint(text) => Some(text),
        Shown::Line { .. } => None,
    }
}

#[test]
fn each_dot_state_comes_from_the_poll() {
    let t0 = Instant::now();
    for (gain, open, want) in [
        (1.0, true, DotState::Open),
        (0.5, false, DotState::Closing),
        (0.1, false, DotState::Closed),
    ] {
        let mut app = primed(t0);
        assert_eq!(
            app.gate_dot(0),
            Some(DotState::NoData),
            "before any reading"
        );
        feed(
            &app,
            &[(
                0,
                StageMeter {
                    gain,
                    level: 0.01,
                    open,
                },
            )],
        );
        poll(&mut app, ms(t0, 33));
        assert_eq!(app.gate_dot(0), Some(want), "gain {gain}, open {open}");
        // No smoothing (D-6): the next reading shows at once.
        feed(&app, &[(0, OPEN)]);
        poll(&mut app, ms(t0, 66));
        assert_eq!(app.gate_dot(0), Some(DotState::Open));
    }
}

/// D-4: bypassed > capability absent > no data > the reading.
#[test]
fn bypass_and_a_missing_capability_hide_the_dot() {
    let t0 = Instant::now();
    let mut app = showing_open(t0);
    assert_eq!(app.gate_dot(1), None, "not a gate");
    let _ = app.update(Message::ToggleStageBypass(0));
    assert_eq!(app.gate_dot(0), None, "bypassed");
    let _ = app.update(Message::ToggleStageBypass(0));
    assert_eq!(app.gate_dot(0), Some(DotState::Open));
    app.backend.capabilities.has_stage_meters = false;
    assert_eq!(app.gate_dot(0), None, "no capability");
}

/// D-4 / R-5 through the app: empty polls keep the state until 250 ms without a reading.
#[test]
fn the_dot_shows_no_data_after_250_ms_not_before() {
    let t0 = Instant::now();
    let mut app = showing_open(t0);
    feed(&app, &[]);
    poll(&mut app, ms(t0, 66));
    poll(&mut app, ms(t0, 282));
    assert_eq!(app.gate_dot(0), Some(DotState::Open), "249 ms");
    poll(&mut app, ms(t0, 283));
    assert_eq!(app.gate_dot(0), Some(DotState::NoData), "250 ms");
}

/// C3a: an edit the engine never applies (a full channel, a stale plugin editor) must not
/// freeze the dot; polls stop waiting 250 ms after the send.
#[test]
fn c3a_a_dropped_edit_is_waited_for_at_most_250_ms() {
    let t0 = Instant::now();
    let mut app = showing_open(t0);
    let _ = app.update(Message::RemoveStage(1));
    let sent = Instant::now();
    assert_eq!(
        app.gate_dot(0),
        Some(DotState::NoData),
        "R-4: reset at the send"
    );
    poll(&mut app, ms(sent, 200));
    assert_eq!(app.gate_dot(0), Some(DotState::NoData), "still waiting");
    poll(&mut app, ms(sent, 251));
    assert_eq!(app.gate_dot(0), Some(DotState::Open));
}

/// C3b: an engine that applies the edit before the next poll must not leave polls waiting
/// for a second bump; the generation is the one known before the send.
#[test]
fn c3b_an_edit_applied_before_the_next_poll_shows_within_two_polls() {
    let t0 = Instant::now();
    let mut app = showing_open(t0);
    app.backend.meters.lock().unwrap().bump_on_edit = true;
    let _ = app.update(Message::RemoveStage(1));
    let sent = Instant::now();
    poll(&mut app, ms(sent, 33));
    assert_eq!(app.gate_dot(0), Some(DotState::NoData), "the bump's poll");
    poll(&mut app, ms(sent, 66));
    assert_eq!(app.gate_dot(0), Some(DotState::Open));
}

/// C3a/R-4: while an applied edit's bump is not seen yet, polls are not trusted.
#[test]
fn c3a_polls_before_the_edit_lands_are_discarded() {
    let t0 = Instant::now();
    let mut app = showing_open(t0);
    // The gate moves to position 1; the engine still reports it at 0 until the swap lands.
    let _ = app.update(Message::MoveStageDown(0));
    let sent = Instant::now();
    poll(&mut app, ms(sent, 33));
    assert_eq!(
        app.gate_dot(1),
        Some(DotState::NoData),
        "generation not moved yet"
    );
    {
        let mut engine = app.backend.meters.lock().unwrap();
        engine.generation += 1;
        engine.readings = vec![(1, OPEN)];
    }
    poll(&mut app, ms(sent, 66));
    poll(&mut app, ms(sent, 99));
    assert_eq!(app.gate_dot(1), Some(DotState::Open));
}

/// C3c: `None` alone is not idle (large host buffers leave polls empty while playing).
#[test]
fn c3c_empty_polls_keep_the_last_state() {
    let t0 = Instant::now();
    let mut app = showing_open(t0);
    feed(&app, &[]);
    for n in [66, 99, 132, 165, 198, 231, 264] {
        poll(&mut app, ms(t0, n));
        assert_eq!(app.gate_dot(0), Some(DotState::Open), "{n} ms");
    }
}

/// C3d: the first poll after the subscription starts, or restarts, is discarded.
#[test]
fn c3d_the_first_poll_after_a_start_or_restart_is_discarded() {
    let t0 = Instant::now();
    let mut app = app(vec![gate(-20.0)]);
    feed(&app, &[(0, OPEN)]);
    poll(&mut app, t0);
    assert_eq!(app.gate_dot(0), Some(DotState::NoData), "first poll");
    poll(&mut app, ms(t0, 33));
    assert_eq!(app.gate_dot(0), Some(DotState::Open));

    // Leaving the tab stops the subscription; coming back starts it again.
    let _ = app.update(Message::TabSelected(Tab::Effects));
    assert!(!app.gate_poll_wanted());
    let _ = app.update(Message::TabSelected(Tab::Amp));
    feed(
        &app,
        &[(
            0,
            StageMeter {
                open: false,
                ..OPEN
            },
        )],
    );
    poll(&mut app, ms(t0, 5000));
    assert_ne!(app.gate_dot(0), Some(DotState::Closing), "the old window");
    poll(&mut app, ms(t0, 5033));
    assert_eq!(app.gate_dot(0), Some(DotState::Closing));
}

/// C3e: a replaced stage list (preset load, host restore) drops the old readings at once.
#[test]
fn c3e_replacing_the_stage_list_clears_the_readings() {
    let t0 = Instant::now();
    let mut app = showing_open(t0);
    app.show_stages(vec![gate(-20.0)]);
    assert_eq!(app.gate_dot(0), Some(DotState::NoData), "host restore");

    let mut app = showing_open(t0);
    let _ = app.update(Message::SetStages(vec![gate(-20.0)]));
    assert_eq!(app.gate_dot(0), Some(DotState::NoData), "preset load");
}

#[test]
fn the_poll_runs_only_with_meters_and_a_live_gate_on_the_open_tab() {
    let mut app = app(vec![gate(-20.0), stage(StageType::Preamp)]);
    assert!(app.gate_poll_wanted());

    app.backend.capabilities.has_stage_meters = false;
    assert!(!app.gate_poll_wanted(), "no capability");
    app.backend.capabilities.has_stage_meters = true;

    let _ = app.update(Message::ToggleStageBypass(0));
    assert!(!app.gate_poll_wanted(), "all gates bypassed");
    let _ = app.update(Message::ToggleStageBypass(0));

    let _ = app.update(Message::TabSelected(Tab::Effects));
    assert!(!app.gate_poll_wanted(), "the gate's tab is not open");
    let _ = app.update(Message::TabSelected(Tab::Amp));

    let _ = app.update(Message::RemoveStage(0));
    assert!(!app.gate_poll_wanted(), "no gate");
}

/// D-7: while the pointer stays on a dot, its hint follows the state at every poll.
#[test]
fn the_hint_follows_the_dot_while_hovered() {
    crate::i18n::set_language(crate::i18n::Language::English);
    let t0 = Instant::now();
    let mut app = showing_open(t0);
    let key = HintKey::GateDot { stage: 0 };
    let _ = app.update(Message::Status(StatusMessage::Hint {
        key,
        text: crate::i18n::EN.hint_gate_open.into(),
    }));
    feed(
        &app,
        &[(
            0,
            StageMeter {
                gain: 0.1,
                level: 0.01,
                open: false,
            },
        )],
    );
    poll(&mut app, ms(t0, 66));
    assert_eq!(hint_text(&app), Some(crate::i18n::EN.hint_gate_closed));

    let _ = app.update(Message::Status(StatusMessage::HintEnd(key)));
    feed(&app, &[(0, OPEN)]);
    poll(&mut app, ms(t0, 99));
    assert_eq!(hint_text(&app), None, "left: nothing to follow");
}

const CLOSED: StageMeter = StageMeter {
    gain: 0.0,
    level: 0.001,
    open: false,
};

/// C1: a pick-list rebuild bumps the generation but moves no stage; the dot keeps its state
/// through the bump's poll, and the next poll is trusted.
#[test]
fn c1_a_rebuild_keeps_the_dot() {
    use rustortion_core::amp::stages::clipper::ClipperType;
    let t0 = Instant::now();
    let mut app = showing_open(t0);
    app.backend.meters.lock().unwrap().bump_on_edit = true;
    let _ = app.update(Message::Stage(
        1,
        crate::stages::StageMessage::Preamp(crate::stages::PreampMessage::ClipperChanged(
            ClipperType::Hard,
        )),
    ));
    assert_eq!(app.gate_dot(0), Some(DotState::Open), "at the send");
    feed(&app, &[(0, CLOSED)]);
    let sent = Instant::now();
    poll(&mut app, ms(sent, 33));
    assert_eq!(app.gate_dot(0), Some(DotState::Open), "the bump's poll");
    poll(&mut app, ms(sent, 66));
    assert_eq!(app.gate_dot(0), Some(DotState::Closed), "trusted again");
}

/// C1: a bare generation move (a host reset on every DAW play or seek) keeps the dot.
#[test]
fn c1_a_host_reset_keeps_the_dot() {
    let t0 = Instant::now();
    let mut app = showing_open(t0);
    app.backend.meters.lock().unwrap().generation += 1;
    feed(&app, &[(0, CLOSED)]);
    poll(&mut app, ms(t0, 66));
    assert_eq!(app.gate_dot(0), Some(DotState::Open), "the reset's poll");
    poll(&mut app, ms(t0, 99));
    assert_eq!(app.gate_dot(0), Some(DotState::Closed), "trusted again");
}

/// C1/R-4: a move shifts positions, so every dot shows a dash at once, not another's state.
#[test]
fn c1_a_structural_edit_shows_a_dash_at_once() {
    let t0 = Instant::now();
    let mut app = app(vec![gate(-20.0), gate(-20.0)]);
    poll(&mut app, t0);
    feed(&app, &[(0, OPEN), (1, CLOSED)]);
    poll(&mut app, ms(t0, 33));
    assert_eq!(app.gate_dot(0), Some(DotState::Open));
    assert_eq!(app.gate_dot(1), Some(DotState::Closed));
    let _ = app.update(Message::MoveStageDown(0));
    assert_eq!(app.gate_dot(0), Some(DotState::NoData));
    assert_eq!(app.gate_dot(1), Some(DotState::NoData));
}

/// C1: polls that stay untrusted (the generation moving at every take) end in a dash once the
/// last trusted reading is 250 ms old, not at 249.
#[test]
fn c1_untrusted_polls_reach_a_dash_at_250_ms() {
    let t0 = Instant::now();
    let mut app = showing_open(t0);
    for n in [66, 99, 132, 165, 198, 231, 264, 282] {
        app.backend.meters.lock().unwrap().generation += 1;
        poll(&mut app, ms(t0, n));
        assert_eq!(app.gate_dot(0), Some(DotState::Open), "{n} ms");
    }
    app.backend.meters.lock().unwrap().generation += 1;
    poll(&mut app, ms(t0, 283));
    assert_eq!(app.gate_dot(0), Some(DotState::NoData));
}

/// m3: a poll is not one of a load's turns, so polls landing mid-load never use up the budget
/// that keeps the edited mark off.
#[test]
fn polls_during_a_load_leave_its_budget_alone() {
    let mut app = crunch_app();
    let _ = app.update(Message::Preset(PresetMessage::Select("Lead".to_owned())));
    let t0 = Instant::now();
    for n in 0..10 {
        poll(&mut app, ms(t0, 33 * n));
        assert!(!app.preset_handler.shows_edited(), "poll {n}");
    }
    let shown_after = (1..=16).find(|_| {
        let _ = app.update(Message::ToggleStageCollapse(0));
        app.preset_handler.shows_edited()
    });
    // As `a_load_that_never_arrives_shows_the_mark_after_its_turns`: four messages, fifth update.
    assert_eq!(shown_after, Some(5));
}

/// m2: the poll arm skips the edited-mark refresh (no preset copy per 33 ms tick).
#[test]
fn the_poll_does_not_refresh_the_edited_mark() {
    let mut app = crunch_app();
    app.pitch_shift_control.set_semitones(7);
    assert!(app.is_edited());
    poll(&mut app, Instant::now());
    assert!(
        !app.preset_handler.shows_edited(),
        "not refreshed by a poll"
    );
    let _ = app.update(Message::ToggleStageCollapse(0));
    assert!(
        app.preset_handler.shows_edited(),
        "refreshed by any other message"
    );
}
