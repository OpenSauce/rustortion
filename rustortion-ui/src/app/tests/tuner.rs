//! TUNER-P: the Tuner sheet is `SharedApp`'s in both hosts; Toggle turns the backend's tuner
//! (and its mute) on and off, Update polls it.

use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};
use rustortion_core::tuner::TunerInfo;

use super::*;
use crate::hotkey::HotkeyMapping;
use crate::messages::TunerMessage;

fn toggle(app: &mut SharedApp<MockBackend>) {
    let _ = app.update(Message::Tuner(TunerMessage::Toggle));
}

fn poll(app: &mut SharedApp<MockBackend>) {
    let _ = app.update(Message::Tuner(TunerMessage::Update));
}

fn reading(note: &str, cents: f32) -> TunerInfo {
    TunerInfo {
        frequency: Some(440.0),
        note: Some(note.to_owned()),
        cents_off: Some(cents),
        in_tune: cents.abs() < 5.0,
    }
}

fn press(app: &mut SharedApp<MockBackend>, key: Key) -> UpdateResult {
    app.update(Message::KeyPressed(key, Modifiers::empty()))
}

#[test]
fn toggle_opens_then_closes_and_tells_the_backend_once_each() {
    let mut app = app(Vec::new());
    assert!(!app.tuner.is_open());

    toggle(&mut app);
    assert!(app.tuner.is_open());
    // Drained before it is turned on, as the standalone always did.
    assert_eq!(calls(&app), [Call::ResetTuner, Call::SetTuner(true)]);

    toggle(&mut app);
    assert!(!app.tuner.is_open());
    assert_eq!(
        calls(&app),
        [
            Call::ResetTuner,
            Call::SetTuner(true),
            Call::SetTuner(false)
        ]
    );
}

#[test]
fn escape_closes_the_open_tuner_and_turns_it_off() {
    let mut app = app(Vec::new());
    toggle(&mut app);
    let _ = press(&mut app, Key::Named(Named::Escape));
    assert!(!app.tuner.is_open());
    assert_eq!(calls(&app).last(), Some(&Call::SetTuner(false)));
    assert_eq!(
        calls(&app)
            .iter()
            .filter(|c| **c == Call::SetTuner(false))
            .count(),
        1
    );
    // Esc with nothing open sends nothing more.
    let _ = press(&mut app, Key::Named(Named::Escape));
    assert_eq!(calls(&app).len(), 3);
}

#[test]
fn update_shows_the_backend_reading_and_none_blanks_it() {
    let mut app = app(Vec::new());
    *app.backend.tuner_reading.lock().unwrap() = Some(reading("E", -12.0));

    // Closed: a stray poll shows nothing.
    poll(&mut app);
    assert!(app.tuner.info().note.is_none());

    toggle(&mut app);
    assert!(app.tuner.info().note.is_none(), "opens blank");
    poll(&mut app);
    assert_eq!(app.tuner.info().note.as_deref(), Some("E"));
    assert_eq!(app.tuner.info().cents_off, Some(-12.0));

    // A plugin deactivated under the open sheet has no tuner to read.
    *app.backend.tuner_reading.lock().unwrap() = None;
    poll(&mut app);
    assert!(app.tuner.info().note.is_none());
    assert!(app.tuner.info().cents_off.is_none());
    assert!(app.tuner.is_open());
}

#[test]
fn reopening_starts_from_a_blank_reading() {
    let mut app = app(Vec::new());
    *app.backend.tuner_reading.lock().unwrap() = Some(reading("A", 2.0));
    toggle(&mut app);
    poll(&mut app);
    toggle(&mut app);
    toggle(&mut app);
    assert!(app.tuner.info().note.is_none());
}

#[test]
fn the_tuner_makes_no_undo_step_and_no_edited_mark() {
    let mut app = app(vec![stage(StageType::Preamp)]);
    *app.backend.tuner_reading.lock().unwrap() = Some(reading("A", 2.0));
    let before = app.history.len();
    toggle(&mut app);
    poll(&mut app);
    toggle(&mut app);
    assert_eq!(app.history.len(), before);
    assert!(!app.preset_handler.shows_edited());
}

#[test]
fn keys_are_swallowed_while_the_tuner_is_open() {
    let mut app = app(Vec::new());
    app.hotkey_handler = HotkeyHandler::new(HotkeySettings {
        mappings: vec![HotkeyMapping::new("k".into(), vec![], "Lead".into())],
    });
    let k = || Key::Character("k".into());
    let UpdateResult::Handled(task) = press(&mut app, k()) else {
        panic!("unhandled")
    };
    assert_eq!(task.units(), 1, "k selects its preset with nothing open");

    toggle(&mut app);
    let UpdateResult::Handled(task) = press(&mut app, k()) else {
        panic!("unhandled")
    };
    assert_eq!(task.units(), 0, "the open tuner takes k");
    assert!(
        app.history_key_message(&Key::Character("z".into()), Modifiers::CTRL)
            .is_none(),
        "no undo key over the sheet"
    );
}

#[test]
fn the_sheet_is_drawn_only_while_open() {
    let mut app = app(Vec::new());
    assert!(app.tuner.view().is_none());
    toggle(&mut app);
    assert!(app.tuner.view().is_some());
}
