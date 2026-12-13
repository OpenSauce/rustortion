//! RL-4 PR-3 / PR-6: a preset that leaves the IR switch unset, loaded with the IR off, says
//! so in the slot with `Turn On`.

use iced::time::{Duration, Instant};
use rustortion_core::preset::{Preset, PresetRef};

use super::*;
use crate::components::status_slot::Shown;

const STILL_OFF: &str = "Cabinet IR is still off: not set by this preset.";
const DESCRIPTION: &str = "Saved long ago";

/// A user preset saved before the switch existed: an IR named, no `ir_enabled`.
fn old_rig() -> Preset {
    Preset {
        ir_name: Some("cab.wav".to_owned()),
        description: Some(DESCRIPTION.to_owned()),
        ..preset_named("Old")
    }
}

/// The standalone on `Lead` as loaded, unedited, with the IR off (`ir_off`) or on.
fn app_on_lead(ir_off: bool) -> SharedApp<MockBackend> {
    let mut app = standalone_app();
    let presets = vec![preset_named("A"), preset_named("Lead"), old_rig()];
    app.preset_handler = PresetHandler::new_from_presets(presets);
    let _ = app.update(Message::IrBypassed(ir_off));
    load(&mut app, "Lead");
    assert!(
        !edited(&app),
        "a switch away from Lead says its edits are kept"
    );
    app.status = StatusSlot::default();
    app
}

fn line_with_action(app: &SharedApp<MockBackend>) -> Option<(String, Option<(String, Message)>)> {
    match app.status.shown(app.bar_state())? {
        Shown::Line { text, action, .. } => Some((
            text.to_owned(),
            action.map(|a| (a.label.to_string(), a.message.clone())),
        )),
        Shown::Hint(_) => None,
    }
}

/// `Old` loaded with the IR off: the slot's action message.
fn old_loaded_with_ir_off(app: &mut SharedApp<MockBackend>) -> Message {
    load(app, "Old");
    assert!(app.ir_cabinet_control.is_bypassed(), "the load left it off");
    let (text, action) = line_with_action(app).expect("a line");
    assert_eq!(text, STILL_OFF, "in place of the description");
    let (label, message) = action.expect("an action");
    assert_eq!(label, "Turn On");
    message
}

#[test]
fn an_old_preset_with_the_ir_off_says_so_in_place_of_its_description() {
    let mut app = app_on_lead(true);
    let message = old_loaded_with_ir_off(&mut app);
    assert!(matches!(message, Message::IrBypassed(false)), "{message:?}");
}

/// RL-4f C2: a switch away from an edited preset posts the IR line and `Edits ... kept`; the
/// IR line stays, and the step the other line names is recorded all the same.
#[test]
fn the_ir_line_outranks_edits_kept_and_undo_still_returns_the_edited_rig() {
    let mut app = app_on_lead(true);
    let _ = app.update(Message::PitchShiftChanged(3));
    assert!(edited(&app));
    old_loaded_with_ir_off(&mut app);
    let _ = app.update(Message::Undo);
    assert_eq!(app.preset_handler.selected_preset_name(), Some("Lead"));
    assert_eq!(app.pitch_shift_control.get_semitones(), 3, "Lead as edited");

    // The IR on: the same switch posts no IR line, so the edits line shows as before.
    let mut app = app_on_lead(false);
    let _ = app.update(Message::PitchShiftChanged(3));
    load(&mut app, "Old");
    let kept = "Edits to 'Lead' are kept in Undo";
    assert_eq!(status_text(&app).as_deref(), Some(kept));
}

/// PR-3: `Turn On` turns the IR on, clears the line, and the preset shows as edited.
#[test]
fn turn_on_turns_the_ir_on_clears_the_line_and_marks_the_preset_edited() {
    let mut app = app_on_lead(true);
    let message = old_loaded_with_ir_off(&mut app);
    assert!(!edited(&app));
    let _ = app.update(message);
    assert!(!app.ir_cabinet_control.is_bypassed());
    assert_ne!(status_text(&app).as_deref(), Some(STILL_OFF));
    assert!(edited(&app), "the switch is an edit of Old");
}

/// PR-6: host automation of `IR Bypass` sets the control outside `update`, then refreshes.
#[test]
fn the_ir_turned_on_by_the_host_takes_the_line_down() {
    let mut app = app_on_lead(true);
    old_loaded_with_ir_off(&mut app);
    app.ir_cabinet_control.set_bypassed(false);
    app.refresh_edited();
    assert_eq!(status_text(&app), None);
}

#[test]
fn with_the_ir_on_an_old_preset_shows_its_description() {
    let mut app = app_on_lead(false);
    load(&mut app, "Old");
    assert_eq!(status_text(&app).as_deref(), Some(DESCRIPTION));
}

#[test]
fn a_warning_outranks_the_ir_line() {
    let mut app = app_on_lead(true);
    app.status
        .report(StatusKind::Warning, "Output clipped", None);
    load(&mut app, "Old");
    assert_eq!(status_text(&app).as_deref(), Some("Output clipped"));
}

/// The slot's own timer: 8 s for an info line with an action (SS-2).
#[test]
fn the_ir_line_goes_after_8_s() {
    let mut app = app_on_lead(true);
    old_loaded_with_ir_off(&mut app);
    let loaded = Instant::now();
    let tick = |secs| Message::Status(StatusMessage::Tick(loaded + Duration::from_secs(secs)));
    let _ = app.update(tick(7));
    assert_eq!(status_text(&app).as_deref(), Some(STILL_OFF));
    let _ = app.update(tick(8));
    assert_eq!(status_text(&app), None);
}

#[test]
fn the_next_load_takes_the_ir_line_down() {
    let mut app = app_on_lead(true);
    old_loaded_with_ir_off(&mut app);
    load(&mut app, "A");
    assert_eq!(status_text(&app), None);
}

/// PR-6: a preset change by the host (`show_selected`) never shows the line.
#[test]
fn a_host_preset_change_never_shows_the_ir_line() {
    let mut app = app_on_lead(true);
    app.preset_handler.show_selected(&PresetRef::user("Old"));
    app.refresh_edited();
    assert_eq!(app.preset_handler.selected_preset_name(), Some("Old"));
    assert_eq!(status_text(&app), None);
}
