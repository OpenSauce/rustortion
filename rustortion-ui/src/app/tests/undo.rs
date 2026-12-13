//! RL-3d2: Undo / Redo (RL-3 TB-10, UN-1…UN-6) through `SharedApp::update`.

use iced::keyboard::{Key, Modifiers};

use super::*;
use crate::components::status_slot::Shown;
use crate::hotkey::HotkeyMapping;
use crate::stages::{StageMessage, ToneStackMessage};

/// `crunch_app` with the history its own load left emptied.
fn fresh() -> SharedApp<MockBackend> {
    let app = crunch_app();
    app.history.clear();
    app
}

fn rig_json(app: &SharedApp<MockBackend>) -> serde_json::Value {
    serde_json::to_value(app.rig_preset()).unwrap()
}

fn steps(app: &SharedApp<MockBackend>) -> (usize, usize) {
    app.history.len()
}

fn undo(app: &mut SharedApp<MockBackend>) {
    let _ = app.update(Message::Undo);
}

fn redo(app: &mut SharedApp<MockBackend>) {
    let _ = app.update(Message::Redo);
}

/// The line showing and its action word's label and message.
fn line_with_action(app: &SharedApp<MockBackend>) -> Option<(String, Option<(String, Message)>)> {
    match app.status.shown(app.bar_state())? {
        Shown::Line { text, action, .. } => Some((
            text.to_owned(),
            action.map(|a| (a.label.to_string(), a.message.clone())),
        )),
        Shown::Hint(_) => None,
    }
}

/// Every UN-2 kind, as one message.
fn every_kind() -> Vec<(&'static str, Message)> {
    let f = InputFilterConfig::default();
    vec![
        ("stage parameter", preamp_gain(7.0)),
        (
            "stage pick",
            Message::Stage(
                1,
                StageMessage::ToneStack(ToneStackMessage::ModelChanged(
                    rustortion_core::amp::stages::tonestack::ToneStackModel::Flat,
                )),
            ),
        ),
        ("stage bypass", Message::ToggleStageBypass(1)),
        ("add a stage", Message::AddStage(StageType::Preamp)),
        ("remove a stage", Message::RemoveStage(0)),
        ("move a stage", Message::MoveStageDown(0)),
        (
            "NAM model",
            Message::Nam(NamTabMessage::ModelClicked("b".into())),
        ),
        ("IR", Message::IrSelected("other.wav".into())),
        ("IR level", Message::IrGainChanged(0.8)),
        ("IR bypass", Message::IrBypassed(true)),
        ("pitch shift", Message::PitchShiftChanged(-3)),
        (
            "highpass on / off",
            Message::InputFilterHighpassToggle(!f.hp_enabled),
        ),
        (
            "highpass cutoff",
            Message::InputFilterHighpassCutoff(f.hp_cutoff + 50.0),
        ),
        (
            "lowpass on / off",
            Message::InputFilterLowpassToggle(!f.lp_enabled),
        ),
        (
            "lowpass cutoff",
            Message::InputFilterLowpassCutoff(f.lp_cutoff - 1000.0),
        ),
    ]
}

/// UN-2: each kind is one step; undo puts the rig back exactly and clears the mark, redo
/// puts the change back.
#[test]
fn each_kind_is_one_step_and_undoes_exactly() {
    for (kind, change) in every_kind() {
        let mut app = fresh();
        let before = rig_json(&app);
        let _ = app.update(change);
        let after = rig_json(&app);
        assert_ne!(before, after, "{kind}: changed nothing");
        assert_eq!(steps(&app), (1, 0), "{kind}");

        undo(&mut app);
        assert_eq!(rig_json(&app), before, "{kind}: undo");
        assert!(!edited(&app), "{kind}: undone, still marked");
        assert_eq!(steps(&app), (0, 1), "{kind}");

        redo(&mut app);
        assert_eq!(rig_json(&app), after, "{kind}: redo");
        assert!(edited(&app), "{kind}: redone, not marked");
    }
}

/// A NAM model click with no NAM stage adds one, one step.
#[test]
fn a_model_click_that_adds_a_stage_is_one_step() {
    let mut app = app(vec![stage(StageType::Preamp)]);
    click(&mut app, "Pack/model");
    assert_eq!(app.stages.len(), 2);
    assert_eq!(steps(&app), (1, 0));
    assert_eq!(app.history.names().undo.as_deref(), Some("Add NAM 2"));
    undo(&mut app);
    assert_eq!(app.stages.len(), 1);
}

/// SW-7: `+ NAM` is one step, named for the stage it adds.
#[test]
fn plus_nam_is_one_step_named_for_the_new_stage() {
    let mut app = app(vec![nam(Some("a")), stage(StageType::Preamp)]);
    let _ = app.update(Message::Nam(NamTabMessage::AddStage));
    assert_eq!(app.stages.len(), 3);
    assert_eq!(steps(&app), (1, 0));
    assert_eq!(app.history.names().undo.as_deref(), Some("Add NAM 2"));
    undo(&mut app);
    assert_eq!(app.stages.len(), 2);
}

/// UN-4: a slider drag is one step, however many changes; the next control starts another.
#[test]
fn a_drag_is_one_step() {
    let mut app = fresh();
    for i in 0..20 {
        let _ = app.update(preamp_gain((i as f32).mul_add(0.1, 1.0)));
    }
    assert_eq!(steps(&app), (1, 0));
    for i in 0..10 {
        let _ = app.update(Message::IrGainChanged(0.1 * i as f32));
    }
    for i in 0..10 {
        let _ = app.update(Message::InputFilterHighpassCutoff(100.0 + i as f32));
    }
    assert_eq!(steps(&app), (3, 0));
    undo(&mut app);
    undo(&mut app);
    undo(&mut app);
    assert_eq!(
        rig_json(&app),
        rig_json(&fresh()),
        "back to Crunch as loaded"
    );
}

/// UN-4: picks and toggles are one step each, even in a row.
#[test]
fn picks_and_toggles_are_a_step_each() {
    let mut app = fresh();
    let _ = app.update(Message::PitchShiftChanged(1));
    let _ = app.update(Message::PitchShiftChanged(2));
    let _ = app.update(Message::ToggleStageBypass(0));
    let _ = app.update(Message::ToggleStageBypass(0));
    assert_eq!(steps(&app), (4, 0));
}

/// UN-5: the 51st step drops the oldest.
#[test]
fn fifty_one_steps_keep_fifty() {
    let mut app = fresh();
    for i in 0..51 {
        let _ = app.update(Message::PitchShiftChanged(1 + i % 2));
    }
    assert_eq!(steps(&app).0, 50);
}

/// UN-5: an edit after an undo clears the redo side.
#[test]
fn an_edit_after_an_undo_clears_redo() {
    let mut app = fresh();
    let _ = app.update(Message::PitchShiftChanged(3));
    let _ = app.update(Message::PitchShiftChanged(4));
    undo(&mut app);
    assert_eq!(steps(&app), (1, 1));
    let _ = app.update(Message::IrBypassed(true));
    assert_eq!(steps(&app), (2, 0));
    redo(&mut app);
    assert_eq!(
        app.pitch_shift_control.get_semitones(),
        3,
        "nothing to redo"
    );
}

/// TB-10, UN-2: a switch while edited loads without a prompt and says the edits are kept;
/// undo goes back to the earlier preset with its edits, the mark against it; redo selects
/// the later preset again.
#[test]
fn undo_of_a_load_restores_the_previous_preset_with_its_edits() {
    crate::i18n::set_language(crate::i18n::Language::English);
    let mut app = fresh();
    let _ = app.update(Message::PitchShiftChanged(7));
    load(&mut app, "Lead");
    assert_eq!(app.preset_handler.selected_preset_name(), Some("Lead"));
    assert!(app.preset_handler.prompt().is_none());
    assert_eq!(steps(&app), (2, 0), "the load's own messages are no steps");
    let (text, action) = line_with_action(&app).unwrap();
    assert_eq!(text, "Edits to 'Crunch' are kept in Undo");
    assert!(matches!(action, Some((label, Message::Undo)) if label == "Undo"));

    undo(&mut app);
    assert_eq!(app.preset_handler.selected_preset_name(), Some("Crunch"));
    assert_eq!(app.pitch_shift_control.get_semitones(), 7);
    assert_eq!(
        app.ir_cabinet_control.get_selected_ir().as_deref(),
        Some("cab.wav")
    );
    assert!(edited(&app), "edited against Crunch");
    assert_eq!(status_text(&app).as_deref(), Some("Undid: Load 'Lead'"));

    redo(&mut app);
    assert_eq!(app.preset_handler.selected_preset_name(), Some("Lead"));
    assert_eq!(app.pitch_shift_control.get_semitones(), 2);
    assert!(!edited(&app), "Lead as loaded");
    assert_eq!(status_text(&app).as_deref(), Some("Redid: Load 'Lead'"));

    undo(&mut app);
    undo(&mut app);
    assert_eq!(app.preset_handler.selected_preset_name(), Some("Crunch"));
    assert_eq!(app.pitch_shift_control.get_semitones(), 0);
    assert!(!edited(&app), "Crunch as loaded");
}

/// TB-10 says nothing when the switch leaves no edits behind.
#[test]
fn a_switch_without_edits_is_a_step_and_says_nothing_of_undo() {
    let mut app = fresh();
    app.status = StatusSlot::default();
    load(&mut app, "Lead");
    assert_eq!(steps(&app), (1, 0));
    assert_eq!(app.history.names().undo.as_deref(), Some("Load 'Lead'"));
    assert!(line_with_action(&app).is_none());
}

/// TB-9: Revert is one step, says so with `Undo`, and undo brings the edits back.
#[test]
fn revert_is_one_undoable_step() {
    crate::i18n::set_language(crate::i18n::Language::English);
    let mut app = fresh();
    let _ = app.update(Message::PitchShiftChanged(5));
    let _ = app.update(Message::IrGainChanged(0.9));
    let edits = rig_json(&app);
    send_settled(&mut app, Message::Preset(PresetMessage::Revert));
    assert!(!edited(&app));
    assert_eq!(steps(&app), (3, 0), "Revert's load messages are no steps");
    let (text, action) = line_with_action(&app).unwrap();
    assert_eq!(text, "Reverted to 'Crunch'");
    assert!(matches!(action, Some((_, Message::Undo))));

    undo(&mut app);
    assert_eq!(rig_json(&app), edits);
    assert!(edited(&app));
    assert_eq!(status_text(&app).as_deref(), Some("Undid: Revert"));
}

/// AM-6: the removal line carries `Undo`, and its action puts the stage back.
#[test]
fn a_removal_says_so_and_its_undo_puts_the_stage_back() {
    crate::i18n::set_language(crate::i18n::Language::English);
    let mut app = fresh();
    let before = rig_json(&app);
    let _ = app.update(Message::RemoveStage(1));
    let (text, action) = line_with_action(&app).unwrap();
    assert_eq!(text, "Removed Tone Stack 2");
    let (label, message) = action.expect("an Undo action");
    assert_eq!(label, "Undo");
    let _ = app.update(message);
    assert_eq!(rig_json(&app), before);
    assert_eq!(app.stages.len(), app.collapsed_stages.len());
    assert_eq!(
        status_text(&app).as_deref(),
        Some("Undid: Remove Tone Stack 2")
    );
}

/// UN-3: the view, the engine, Settings, the status slot, the gate poll and file saves
/// make no step.
#[test]
fn what_is_not_covered_makes_no_step() {
    let mut app = fresh();
    for m in [
        Message::TabSelected(Tab::Io),
        Message::TabSelected(Tab::Amp),
        Message::ToggleStageCollapse(0),
        Message::ToggleAllStagesCollapse,
        Message::OversamplingChanged(4),
        Message::ThemeChanged(ColorTheme::Rail),
        Message::OpenSettingsSheet,
        Message::CloseSettingsSheet,
        Message::RebuildTick,
        Message::PeakMeterUpdate,
        Message::StageMeterPoll(iced::time::Instant::now()),
        Message::Nam(NamTabMessage::Rescan),
        Message::Nam(NamTabMessage::FilterChanged("x".into())),
        Message::Status(StatusMessage::Tick(iced::time::Instant::now())),
        Message::Preset(PresetMessage::Poll),
        Message::Preset(PresetMessage::BusyTick),
        Message::Preset(PresetMessage::Gui(PresetGuiMessage::ShowSave)),
        Message::Preset(PresetMessage::Gui(PresetGuiMessage::CancelSave)),
    ] {
        let label = format!("{m:?}");
        let _ = app.update(m);
        assert_eq!(steps(&app), (0, 0), "{label}");
    }
}

/// NE-13: the how-to block's link changes nothing, so it plans no step. Asked of the plan
/// and never sent: its handler opens a browser.
#[test]
fn the_models_link_is_not_a_step_and_opens_only_the_models_site() {
    let app = fresh();
    let now = app.history.now();
    let link = Message::Nam(NamTabMessage::OpenModelSource);
    assert!(app.begin_step(&link, now).is_none());
    // A message that is a step, so `None` above means something.
    let click = Message::Nam(NamTabMessage::ModelClicked("a".into()));
    assert!(app.begin_step(&click, now).is_some());
    assert_eq!(crate::app::nam::MODELS_URL, "https://www.tone3000.com");
}

/// NG-4 with UN-3: the gate poll neither adds a step nor closes an open drag.
#[test]
fn the_gate_poll_leaves_the_history_alone() {
    let mut app = fresh();
    let _ = app.update(preamp_gain(3.0));
    let _ = app.update(Message::StageMeterPoll(iced::time::Instant::now()));
    let _ = app.update(preamp_gain(3.5));
    assert_eq!(steps(&app), (1, 0));
}

/// UN-3, UN-7: Update is no step; an undo after it keeps the baseline it wrote, so the mark
/// says the rig differs from the file.
#[test]
fn update_is_no_step_and_undo_keeps_its_baseline() {
    let dir = preset_dir("undo-update", &[("Crunch", 0)]);
    let mut app = standalone_app();
    app.preset_handler = shared_store(&dir, "Crunch");
    let _ = app.update(Message::PitchShiftChanged(4));
    assert_eq!(steps(&app), (1, 0));
    app.update_preset_and_wait(PresetMessage::Update);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(steps(&app), (1, 0), "a save is no step");
    assert!(!edited(&app));
    undo(&mut app);
    assert_eq!(app.pitch_shift_control.get_semitones(), 0);
    assert!(edited(&app), "the file now holds 4");
}

/// UN-1: with nothing to take, Undo and Redo do nothing and say nothing.
#[test]
fn undo_and_redo_with_nothing_to_take_do_nothing() {
    let mut app = fresh();
    app.status = StatusSlot::default();
    let before = rig_json(&app);
    undo(&mut app);
    redo(&mut app);
    assert_eq!(rig_json(&app), before);
    assert_eq!(status_text(&app), None);
    assert_eq!(
        app.history.names(),
        crate::components::preset_bar::StepNames::default()
    );
}

/// TB-17: nothing moves under a prompt.
#[test]
fn undo_waits_while_a_prompt_is_up() {
    let mut app = fresh();
    let _ = app.update(Message::PitchShiftChanged(3));
    preset_gui(&mut app, PresetGuiMessage::AskDelete("Crunch".into()));
    assert!(app.preset_handler.is_prompt_visible());
    undo(&mut app);
    assert_eq!(app.pitch_shift_control.get_semitones(), 3);
    assert_eq!(steps(&app), (1, 0));
}

/// UN-6: the glyphs' hints and the results name the step.
#[test]
fn hints_and_results_name_the_step() {
    crate::i18n::set_language(crate::i18n::Language::English);
    let mut app = fresh();
    let _ = app.update(Message::Stage(
        1,
        StageMessage::ToneStack(ToneStackMessage::BassChanged(1.5)),
    ));
    assert_eq!(
        app.history.names().undo.as_deref(),
        Some("Tone Stack 2 · Bass")
    );
    // The pointer on ↩: its hint follows the history as it changes under it.
    let key = HintKey::Named(crate::components::preset_bar::UNDO_HINT);
    let text = crate::history::hint_text(true, app.history.names().undo.as_deref());
    let _ = app.update(Message::Status(StatusMessage::Hint {
        key,
        text: text.into(),
    }));
    assert_eq!(
        status_text(&app).as_deref(),
        Some("Undo: Tone Stack 2 · Bass")
    );
    let _ = app.update(Message::ToggleStageBypass(0));
    assert_eq!(status_text(&app).as_deref(), Some("Undo: Preamp 1 off"));
    undo(&mut app);
    assert_eq!(status_text(&app).as_deref(), Some("Undid: Preamp 1 off"));

    for (m, name) in [
        (Message::AddStage(StageType::Preamp), "Add Preamp 4"),
        (Message::MoveStageDown(0), "Move Preamp 1"),
        (Message::RemoveStage(0), "Remove Preamp 1"),
        (Message::IrBypassed(true), "Cabinet IR"),
        (Message::PitchShiftChanged(1), "Pitch Shift"),
        (Message::InputFilterLowpassToggle(false), "Input Filters"),
        (
            Message::Nam(NamTabMessage::ModelClicked("b".into())),
            "Model",
        ),
    ] {
        let mut app = fresh();
        let _ = app.update(m);
        assert_eq!(app.history.names().undo.as_deref(), Some(name));
    }
}

/// UN-1: Ctrl/Cmd+Z undoes, Ctrl/Cmd+Shift+Z redoes, not while the name field or a sheet
/// has the keys.
#[test]
fn the_undo_keys_map_to_undo_and_redo() {
    let mut app = fresh();
    let z = Key::Character("z".into());
    let shift_z = Key::Character("Z".into());
    assert!(matches!(
        app.history_key_message(&z, Modifiers::COMMAND),
        Some(Message::Undo)
    ));
    assert!(matches!(
        app.history_key_message(&shift_z, Modifiers::COMMAND | Modifiers::SHIFT),
        Some(Message::Redo)
    ));
    assert!(app.history_key_message(&z, Modifiers::empty()).is_none());
    assert!(
        app.history_key_message(&z, Modifiers::COMMAND | Modifiers::ALT)
            .is_none()
    );

    preset_gui(&mut app, PresetGuiMessage::ShowSave);
    assert!(app.history_key_message(&z, Modifiers::COMMAND).is_none());
    preset_gui(&mut app, PresetGuiMessage::CancelSave);
    let _ = app.update(Message::Hotkey(HotkeyMessage::Open));
    assert!(app.history_key_message(&z, Modifiers::COMMAND).is_none());
}

fn command_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Super"
    } else {
        "Ctrl"
    }
}

/// UN-1: a hotkey already on Undo's keys is dropped as the settings load, and the slot
/// warns once.
#[test]
fn a_hotkey_on_the_undo_keys_is_dropped_with_a_warning() {
    crate::i18n::set_language(crate::i18n::Language::English);
    let cmd = command_name();
    let mut app = standalone_app();
    app.hotkey_handler = HotkeyHandler::new(HotkeySettings {
        mappings: vec![
            HotkeyMapping::new("z".into(), vec![cmd.into()], "Lead".into()),
            HotkeyMapping::new("F1".into(), vec![], "Clean".into()),
        ],
    });
    assert_eq!(app.hotkey_handler.settings().mappings.len(), 1);
    assert!(app.report_reserved_hotkeys());
    let want = format!("{cmd}+z is now Undo / Redo. Its preset hotkey was removed.");
    assert_eq!(status_text(&app), Some(want));
    assert!(app.status.is_dismissable(), "a warning");
    assert!(!app.report_reserved_hotkeys(), "said once");
}

/// UN-1: the capture sheet refuses Undo's keys and keeps waiting for another.
#[test]
fn the_capture_sheet_refuses_the_undo_keys() {
    let mut app = standalone_app();
    let _ = app.update(Message::Hotkey(HotkeyMessage::Open));
    let _ = app.update(Message::Hotkey(HotkeyMessage::StartLearning));
    app.hotkey_handler
        .on_key_input(&Key::Character("z".into()), Modifiers::COMMAND);
    let _ = app.update(Message::Hotkey(HotkeyMessage::PresetSelected(
        "Lead".into(),
    )));
    let _ = app.update(Message::Hotkey(HotkeyMessage::ConfirmMapping));
    assert!(app.hotkey_handler.settings().mappings.is_empty());

    app.hotkey_handler.on_key_input(
        &Key::Named(iced::keyboard::key::Named::F2),
        Modifiers::empty(),
    );
    let _ = app.update(Message::Hotkey(HotkeyMessage::PresetSelected(
        "Lead".into(),
    )));
    let _ = app.update(Message::Hotkey(HotkeyMessage::ConfirmMapping));
    assert_eq!(app.hotkey_handler.settings().mappings.len(), 1);
}

// -- RL-3d2 review fix round ------------------------------------------------------

/// Whether the slot shows a line whose action is `Undo`.
fn shows_undo_line(app: &SharedApp<MockBackend>) -> bool {
    matches!(line_with_action(app), Some((_, Some((_, Message::Undo)))))
}

/// B1: a line's `Undo` takes the step that posted it, so the next step withdraws the line;
/// a message that makes no step leaves it up.
#[test]
fn a_new_step_withdraws_the_undo_line_it_would_misdirect() {
    crate::i18n::set_language(crate::i18n::Language::English);
    fn removal(app: &mut SharedApp<MockBackend>) {
        let _ = app.update(Message::RemoveStage(1));
    }
    fn revert(app: &mut SharedApp<MockBackend>) {
        let _ = app.update(Message::PitchShiftChanged(5));
        send_settled(app, Message::Preset(PresetMessage::Revert));
    }
    fn kept(app: &mut SharedApp<MockBackend>) {
        let _ = app.update(Message::PitchShiftChanged(5));
        load(app, "Lead");
    }
    type Post = fn(&mut SharedApp<MockBackend>);
    let posts: [(&str, Post); 3] = [("removed", removal), ("reverted", revert), ("kept", kept)];
    for (what, post) in posts {
        let mut app = fresh();
        post(&mut app);
        assert!(shows_undo_line(&app), "{what}: the line is up");
        let _ = app.update(Message::TabSelected(Tab::Io));
        assert!(shows_undo_line(&app), "{what}: no step, the line stays");

        let before_edit = rig_json(&app);
        let _ = app.update(Message::IrBypassed(true));
        assert!(!shows_undo_line(&app), "{what}: withdrawn by the next step");
        // The line's step is still there, one undo further back.
        undo(&mut app);
        assert_eq!(rig_json(&app), before_edit, "{what}");
    }
}

/// B1: an undo takes the line down too; what it undid is in its own `Undid:` line.
#[test]
fn an_undo_withdraws_the_undo_line() {
    crate::i18n::set_language(crate::i18n::Language::English);
    let mut app = fresh();
    let _ = app.update(Message::PitchShiftChanged(3));
    let _ = app.update(Message::RemoveStage(1));
    undo(&mut app);
    assert!(!shows_undo_line(&app));
    assert_eq!(
        status_text(&app).as_deref(),
        Some("Undid: Remove Tone Stack 2")
    );
}

/// The shared library over `dir`, every shipped name recorded as seeded so only the folder's
/// own presets are listed; `selected` selected.
fn unseeded_store(dir: &std::path::Path, selected: &str) -> PresetHandler {
    use rustortion_core::preset::seed::SEED_RECORD;
    use rustortion_core::preset::{PresetLibrary, PresetRef, load_factory_presets};
    let names: Vec<String> = load_factory_presets()
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    let record = serde_json::json!({ "version": 1, "names": names });
    std::fs::write(dir.join(SEED_RECORD), record.to_string()).unwrap();
    let library = PresetLibrary::open(dir).unwrap();
    let list = library.list();
    let io = crate::handlers::preset_io::PresetIo::spawn(library);
    PresetHandler::shared(io, list, Some(PresetRef::user(selected)))
}

/// C2 (ruling 3): deleting the only preset leaves nothing loaded, and that is no step.
#[test]
fn deleting_the_last_preset_records_no_step() {
    let dir = preset_dir("undo-delete-only", &[("Solo", 0)]);
    let mut app = standalone_app();
    app.preset_handler = unseeded_store(&dir, "Solo");
    app.update_preset_and_wait(PresetMessage::Delete("Solo".into()));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(app.preset_handler.selected_preset_name(), None, "deleted");
    assert_eq!(steps(&app), (0, 0));
}

/// m3: deleting the edited preset loads the next as a step, and the slot keeps `Deleted`
/// (no `Edits ... kept` line over it).
#[test]
fn deleting_an_edited_preset_says_deleted() {
    crate::i18n::set_language(crate::i18n::Language::English);
    let dir = preset_dir("undo-delete-edited", &[("A", 0), ("B", 1)]);
    let mut app = standalone_app();
    app.preset_handler = unseeded_store(&dir, "A");
    let _ = app.update(Message::PitchShiftChanged(5));
    assert!(edited(&app));
    app.update_preset_and_wait(PresetMessage::Delete("A".into()));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(app.preset_handler.selected_preset_name(), Some("B"));
    assert_eq!(steps(&app), (2, 0));
    assert_eq!(app.history.names().undo.as_deref(), Some("Load 'B'"));
    assert_eq!(status_text(&app).as_deref(), Some("Deleted 'A'"));
}

/// M1: meter, tuner and other ticks between a switch and its load messages are no turns of
/// the load: no step from its messages, and the mark never shows.
#[test]
fn ticks_during_a_load_make_no_step_and_no_mark() {
    let mut app = fresh();
    let _ = app.update(Message::Preset(PresetMessage::Select("Lead".into())));
    let messages = app
        .preset_handler
        .get_selected_preset()
        .map(crate::handlers::preset::preset_load_messages)
        .unwrap();
    for tick in [
        Message::PeakMeterUpdate,
        Message::PeakMeterUpdate,
        Message::PeakMeterUpdate,
        Message::Tuner(crate::messages::tuner::TunerMessage::Update),
        Message::RebuildTick,
        Message::Status(StatusMessage::Tick(iced::time::Instant::now())),
        Message::Preset(PresetMessage::BusyTick),
    ] {
        let label = format!("{tick:?}");
        let _ = app.update(tick);
        assert!(!app.preset_handler.shows_edited(), "after {label}");
    }
    for m in messages {
        let label = format!("{m:?}");
        let _ = app.update(m);
        assert!(!app.preset_handler.shows_edited(), "after {label}");
    }
    assert_eq!(steps(&app), (1, 0), "the switch only");
    assert!(!edited(&app));
}

/// UN-4 (m1): the window slides from the last change, so a slow drag stays one step; a pause
/// longer than the window starts the next.
#[test]
fn a_drag_s_window_slides_from_its_last_change() {
    let mut app = fresh();
    let t0 = iced::time::Instant::now();
    let at = |ms| t0 + std::time::Duration::from_millis(ms);
    for (ms, gain) in [(0, 1.0), (900, 1.5), (1800, 2.0)] {
        app.history.set_clock(Some(at(ms)));
        let _ = app.update(preamp_gain(gain));
    }
    assert_eq!(steps(&app), (1, 0), "each change within 1 s of the last");
    app.history.set_clock(Some(at(2900)));
    let _ = app.update(preamp_gain(2.5));
    assert_eq!(steps(&app), (2, 0), "1.1 s after the last change");
}
