use std::sync::Mutex;

use rustortion_core::amp::chain::DEFAULT_CHAIN_CAPACITY;
use rustortion_core::amp::stages::nam::NamConfig;

use super::*;
use crate::backend::Capabilities;
use crate::components::minimap;
use crate::components::nam_browser::NamBrowser;
use crate::components::status_slot::StatusKind;
use crate::hotkey::HotkeySettings;
use crate::messages::{
    HotkeyMessage, NamTabMessage, PresetGuiMessage, PresetMessage, StatusMessage,
};
use crate::theme;

mod chain;
mod gate;
mod ir_status;
mod levels;
mod list_scroll;
mod preset_ir;
mod scroll;
mod tuner;
mod undo;

#[derive(Debug, Clone, PartialEq)]
enum Call {
    AddStage(usize),
    RemoveStage(usize),
    RebuildStage(usize),
    SetParameter(usize, &'static str),
    Rescan,
    ResetTuner,
    SetTuner(bool),
    SaveLanguage(crate::i18n::Language),
}

struct MockBackend {
    calls: Mutex<Vec<Call>>,
    capabilities: Capabilities,
    meters: Mutex<MeterFeed>,
    /// What `sample_rate` returns; 0 is a plugin before the host activates.
    rate: u32,
    /// What `tuner_info` returns.
    tuner_reading: Mutex<Option<rustortion_core::tuner::TunerInfo>>,
    /// What `save_language` returns as its error, as on an unwritable config folder.
    language_error: Option<&'static str>,
}

/// What `take_stage_meters` returns: the engine's generation and the readings since the last take.
#[derive(Default)]
struct MeterFeed {
    generation: u32,
    readings: Vec<(usize, rustortion_core::amp::stages::StageMeter)>,
    /// Structural edits bump the generation at once, as an engine applying them before the poll.
    bump_on_edit: bool,
}

impl MockBackend {
    fn record(&self, call: Call) {
        self.calls.lock().unwrap().push(call);
    }

    fn structural_edit(&self) {
        let mut feed = self.meters.lock().unwrap();
        if feed.bump_on_edit {
            feed.generation += 1;
        }
    }
}

impl ParamBackend for MockBackend {
    fn set_parameter(&self, stage_idx: usize, name: &'static str, _value: f32) {
        self.record(Call::SetParameter(stage_idx, name));
    }
    fn rebuild_stage(&self, stage_idx: usize, _config: &StageConfig) {
        self.record(Call::RebuildStage(stage_idx));
        self.structural_edit();
    }
    fn set_amp_chain(&self, _stages: &[StageConfig]) {
        self.structural_edit();
    }
    fn set_bypass(&self, _stage_idx: usize, _bypassed: bool) {}
    fn add_stage(&self, idx: usize, _config: &StageConfig) {
        self.record(Call::AddStage(idx));
        self.structural_edit();
    }
    fn remove_stage(&self, idx: usize) {
        self.record(Call::RemoveStage(idx));
        self.structural_edit();
    }
    fn swap_stages(&self, _a: usize, _b: usize) {
        self.structural_edit();
    }
    fn set_ir(&self, _path: &str) {}
    fn set_ir_bypass(&self, _bypassed: bool) {}
    fn set_ir_gain(&self, _gain: f32) {}
    fn set_input_filter(&self, _filter: &InputFilterConfig) {}
    fn set_pitch_shift(&self, _semitones: i32) {}
    fn set_oversampling(&self, _factor: u32) {}
    fn save_language(&self, language: crate::i18n::Language) -> Result<(), String> {
        self.record(Call::SaveLanguage(language));
        self.language_error.map_or(Ok(()), |e| Err(e.to_owned()))
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn oversampling_factor(&self) -> u32 {
        1
    }
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    fn get_available_irs(&self) -> Vec<String> {
        Vec::new()
    }
    fn get_peak_meter_info(&self) -> Option<ExternalEvent> {
        None
    }
    fn nam_models_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    fn rescan_nam_models(&self) -> Result<usize, String> {
        self.record(Call::Rescan);
        Ok(0)
    }
    fn ir_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    fn rescan_irs(&self) -> Result<usize, String> {
        Ok(0)
    }
    fn take_stage_meters(
        &self,
        out: &mut [Option<rustortion_core::amp::stages::StageMeter>],
    ) -> Option<u32> {
        let feed = self.meters.lock().unwrap();
        out.fill(None);
        for &(idx, m) in &feed.readings {
            out[idx] = Some(m);
        }
        Some(feed.generation)
    }
    fn set_tuner_enabled(&self, enabled: bool) {
        self.record(Call::SetTuner(enabled));
    }
    fn reset_tuner(&self) {
        self.record(Call::ResetTuner);
    }
    fn tuner_info(&self) -> Option<rustortion_core::tuner::TunerInfo> {
        self.tuner_reading.lock().unwrap().clone()
    }
}

fn app(stages: Vec<StageConfig>) -> SharedApp<MockBackend> {
    app_with(
        MockBackend {
            calls: Mutex::new(Vec::new()),
            capabilities: Capabilities::plugin(),
            meters: Mutex::new(MeterFeed::default()),
            rate: 48_000,
            tuner_reading: Mutex::new(None),
            language_error: None,
        },
        stages,
    )
}

/// An app over `backend` holding `stages`, everything else at its default.
fn app_with<B: ParamBackend>(backend: B, stages: Vec<StageConfig>) -> SharedApp<B> {
    SharedApp {
        backend,
        collapsed_stages: vec![false; stages.len()],
        stages,
        dirty_params: HashMap::new(),
        // As a shell restoring a saved tab; a fresh install opens on NAM (TR-2).
        active_tab: Tab::Amp,
        ir_cabinet_control: IrCabinetControl::default(),
        pitch_shift_control: PitchShiftControl::new(0),
        preset_handler: PresetHandler::new_from_presets(Vec::new()),
        peak_meter_display: PeakMeterDisplay::default(),
        hotkey_handler: HotkeyHandler::new(HotkeySettings::default()),
        input_filter_config: InputFilterConfig::default(),
        oversampling_factor: 1,
        recording: None,
        nam_browser: NamBrowser::default(),
        theme: ColorTheme::default(),
        show_settings: false,
        tuner: crate::components::dialogs::tuner::TunerSheet::default(),
        status: StatusSlot::default(),
        gate_meters: GateMeters::default(),
        history: crate::history::HistoryHandle::default(),
        zoom: crate::zoom::ZoomState::default(),
    }
}

fn standalone_app() -> SharedApp<MockBackend> {
    let mut app = app(Vec::new());
    app.backend.capabilities = Capabilities::standalone();
    app
}

fn calls(app: &SharedApp<MockBackend>) -> Vec<Call> {
    app.backend.calls.lock().unwrap().clone()
}

fn nam(model: Option<&str>) -> StageConfig {
    StageConfig::Nam(NamConfig {
        model_name: model.map(str::to_owned),
        ..NamConfig::default()
    })
}

fn stage(kind: StageType) -> StageConfig {
    StageConfig::from(kind)
}

fn click(app: &mut SharedApp<MockBackend>, key: &str) {
    app.update(Message::Nam(NamTabMessage::ModelClicked(key.to_owned())));
}

fn model_at(app: &SharedApp<MockBackend>, idx: usize) -> Option<&str> {
    match &app.stages[idx] {
        StageConfig::Nam(cfg) => cfg.model_name.as_deref(),
        other => panic!("stage {idx} is {:?}, not NAM", other.stage_type()),
    }
}

#[test]
fn clicking_a_model_with_no_nam_stage_inserts_one_after_the_amp_stages() {
    let mut app = app(vec![
        stage(StageType::NoiseGate),
        stage(StageType::Level),
        stage(StageType::Delay),
    ]);
    app.collapsed_stages = vec![true, false, true];
    click(&mut app, "Pack/model");
    assert_eq!(app.stages.len(), 4);
    assert_eq!(model_at(&app, 2), Some("Pack/model"));
    assert_eq!(app.stages[3].stage_type(), StageType::Delay);
    assert_eq!(app.collapsed_stages, [true, false, false, true]);
    assert_eq!(calls(&app), [Call::AddStage(2)]);
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(2));
}

#[test]
fn clicking_a_model_swaps_the_selected_stages_model() {
    let mut app = app(vec![nam(None)]);
    click(&mut app, "a");
    assert_eq!(app.stages.len(), 1);
    assert_eq!(model_at(&app, 0), Some("a"));
    assert_eq!(calls(&app), [Call::RebuildStage(0)]);
}

#[test]
fn collapse_all_ignores_nam_rows() {
    let mut app = app(vec![stage(StageType::Level), nam(Some("a"))]);
    app.collapsed_stages = vec![true, false];
    app.update(Message::ToggleAllStagesCollapse);
    assert!(
        !app.collapsed_stages[0],
        "the only real card was collapsed, so the toggle expands it"
    );
}

#[test]
fn clicking_the_loaded_model_does_nothing() {
    let mut app = app(vec![nam(Some("a"))]);
    click(&mut app, "a");
    assert!(calls(&app).is_empty());
}

#[test]
fn clicking_a_model_loads_into_the_selected_stage_when_there_are_two() {
    let mut app = app(vec![nam(Some("a")), nam(Some("b"))]);
    app.update(Message::Nam(NamTabMessage::StageFocused(1)));
    click(&mut app, "c");
    assert_eq!(model_at(&app, 0), Some("a"));
    assert_eq!(model_at(&app, 1), Some("c"));
}

#[test]
fn clicking_a_model_on_a_full_chain_with_no_nam_stage_does_nothing() {
    let mut app = app(vec![stage(StageType::Level); DEFAULT_CHAIN_CAPACITY]);
    click(&mut app, "a");
    assert_eq!(app.stages.len(), DEFAULT_CHAIN_CAPACITY);
    assert!(
        app.stages
            .iter()
            .all(|s| s.stage_type() == StageType::Level)
    );
    assert!(calls(&app).is_empty());
    assert_eq!(app.collapsed_stages.len(), DEFAULT_CHAIN_CAPACITY);
    assert_eq!(app.nam_browser.focused_stage(&app.stages), None);
}

#[test]
fn a_pending_slider_edit_is_sent_before_the_insert_shifts_indices() {
    let mut app = app(vec![stage(StageType::Level), stage(StageType::Delay)]);
    app.dirty_params.insert((1, "feedback"), 0.5);
    click(&mut app, "a");
    assert_eq!(
        calls(&app),
        [Call::SetParameter(1, "feedback"), Call::AddStage(1)]
    );
    assert!(app.dirty_params.is_empty());
}

#[test]
fn removing_the_selected_nam_stage_selects_the_first_remaining_one() {
    let mut app = app(vec![
        nam(Some("a")),
        stage(StageType::Level),
        nam(Some("b")),
    ]);
    app.update(Message::Nam(NamTabMessage::StageFocused(2)));
    app.update(Message::RemoveStage(2));
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(0));
}

#[test]
fn removing_an_earlier_stage_keeps_the_same_nam_stage_selected() {
    let mut app = app(vec![
        stage(StageType::Level),
        nam(Some("a")),
        nam(Some("b")),
    ]);
    app.update(Message::Nam(NamTabMessage::StageFocused(2)));
    app.update(Message::RemoveStage(0));
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(1));
    assert_eq!(model_at(&app, 1), Some("b"));
}

#[test]
fn moving_the_selected_nam_stage_keeps_it_selected() {
    let mut app = app(vec![nam(Some("a")), nam(Some("b"))]);
    app.update(Message::Nam(NamTabMessage::StageFocused(1)));
    app.update(Message::MoveStageUp(1));
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(0));
    assert_eq!(model_at(&app, 0), Some("b"));
}

#[test]
fn the_stage_shown_when_the_nam_tab_opens_stays_shown_after_a_reorder() {
    let mut app = app(vec![nam(Some("a")), nam(Some("b"))]);
    app.update(Message::TabSelected(Tab::Nam));
    app.update(Message::TabSelected(Tab::Amp));
    app.update(Message::MoveStageUp(1));
    let shown = app
        .nam_browser
        .focused_stage(&app.stages)
        .expect("a NAM stage is selected");
    assert_eq!(model_at(&app, shown), Some("a"));
}

#[test]
fn moving_the_selected_nam_stage_down_keeps_it_selected() {
    let mut app = app(vec![nam(Some("a")), nam(Some("b"))]);
    app.update(Message::Nam(NamTabMessage::StageFocused(0)));
    app.update(Message::MoveStageDown(0));
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(1));
    assert_eq!(model_at(&app, 1), Some("a"));
}

#[test]
fn loading_a_preset_selects_its_first_nam_stage() {
    let mut app = app(vec![
        stage(StageType::Level),
        stage(StageType::Level),
        nam(Some("a")),
    ]);
    app.update(Message::Nam(NamTabMessage::StageFocused(2)));
    app.update(Message::SetStages(vec![
        stage(StageType::Level),
        nam(Some("c")),
        nam(Some("d")),
    ]));
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(1));
}

#[test]
fn open_stage_selects_it_and_switches_to_the_nam_tab() {
    let mut app = app(vec![nam(Some("a")), nam(Some("b"))]);
    app.update(Message::Nam(NamTabMessage::OpenStage(1)));
    assert_eq!(app.active_tab, Tab::Nam);
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(1));
}

#[test]
fn rescan_works_with_no_nam_stage_and_rebuilds_the_live_ones() {
    let mut empty = app(Vec::new());
    empty.update(Message::Nam(NamTabMessage::Rescan));
    assert_eq!(calls(&empty), [Call::Rescan]);

    let mut two = app(vec![nam(Some("a")), stage(StageType::Level), nam(None)]);
    two.update(Message::Nam(NamTabMessage::Rescan));
    assert_eq!(
        calls(&two),
        [Call::Rescan, Call::RebuildStage(0), Call::RebuildStage(2)]
    );
}

#[test]
fn add_stage_still_adds_an_empty_nam_stage_from_the_amp_tab() {
    let mut app = app(vec![stage(StageType::Level)]);
    app.update(Message::AddStage(StageType::Nam));
    assert_eq!(model_at(&app, 1), None);
    assert_eq!(calls(&app), [Call::AddStage(1)]);
}

fn add_nam(app: &mut SharedApp<MockBackend>) {
    app.update(Message::Nam(NamTabMessage::AddStage));
}

/// SW-7: `+ NAM` puts an empty stage directly after the selected NAM stage and selects it.
#[test]
fn plus_nam_inserts_an_empty_stage_after_the_selected_one_and_selects_it() {
    use StageType::{Delay, Level, NoiseGate};
    let mut app = app(vec![
        stage(NoiseGate),
        nam(Some("a")),
        stage(Level),
        nam(Some("b")),
        stage(Delay),
    ]);
    app.update(Message::Nam(NamTabMessage::StageFocused(1)));
    add_nam(&mut app);
    assert_eq!(app.stages.len(), 6);
    assert_eq!(model_at(&app, 2), None, "empty, right after NAM 2");
    assert_eq!(app.stages[3].stage_type(), Level);
    assert_eq!(model_at(&app, 4), Some("b"));
    assert_eq!(calls(&app), [Call::AddStage(2)]);
    assert_eq!(app.collapsed_stages.len(), 6);
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(2));

    // The second press goes after the new stage, which is now the selected one.
    add_nam(&mut app);
    assert_eq!(model_at(&app, 3), None);
    assert_eq!(app.stages[4].stage_type(), Level);
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(3));
}

/// SW-7: with nothing picked yet, the stage shown (the first NAM stage) counts as selected.
#[test]
fn plus_nam_goes_after_the_stage_shown_when_none_was_picked() {
    let mut app = app(vec![
        stage(StageType::Level),
        nam(Some("a")),
        nam(Some("b")),
    ]);
    add_nam(&mut app);
    assert_eq!(model_at(&app, 2), None);
    assert_eq!(model_at(&app, 3), Some("b"));
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(2));
}

/// SW-7: with no NAM stage, at the end of the Amp section, where a clicked model goes.
#[test]
fn plus_nam_with_no_nam_stage_goes_to_the_end_of_the_amp_section() {
    use StageType::{Delay, Level, NoiseGate};
    let mut app = app(vec![stage(NoiseGate), stage(Level), stage(Delay)]);
    add_nam(&mut app);
    assert_eq!(model_at(&app, 2), None);
    assert_eq!(app.stages[3].stage_type(), Delay);
    assert_eq!(calls(&app), [Call::AddStage(2)]);
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(2));
}

/// SW-8: a full chain takes no stage from `+ NAM`.
#[test]
fn plus_nam_on_a_full_chain_does_nothing() {
    let mut chain = vec![stage(StageType::Level); DEFAULT_CHAIN_CAPACITY - 1];
    chain.insert(0, nam(Some("a")));
    let mut app = app(chain);
    add_nam(&mut app);
    assert_eq!(app.stages.len(), DEFAULT_CHAIN_CAPACITY);
    assert!(calls(&app).is_empty());
    assert_eq!(app.history.len(), (0, 0), "no step either");
}

/// The pointer resting on the switcher control `key`, as its `mouse_area` reports it.
fn hover(app: &mut SharedApp<MockBackend>, key: HintKey, text: &str) {
    app.update(Message::Status(StatusMessage::Hint {
        key,
        text: text.to_owned().into(),
    }));
}

fn shown_hint(app: &SharedApp<MockBackend>) -> Option<String> {
    match app.status.shown(app.bar_state())? {
        status_slot::Shown::Hint(text) => Some(text.to_owned()),
        status_slot::Shown::Line { .. } => None,
    }
}

/// SW-8 (RL-4a M2): `+ NAM`'s hint follows its own press: into a full chain, and from "first"
/// to "after this one" once the new stage is selected.
#[test]
fn plus_nam_s_hint_follows_its_own_press() {
    use crate::components::nam_browser::ADD_HINT;
    let key = HintKey::Named(ADD_HINT);
    let mut first = app(vec![stage(StageType::Level)]);
    hover(&mut first, key, "Add an empty NAM stage");
    add_nam(&mut first);
    assert_eq!(
        shown_hint(&first).as_deref(),
        Some("Add an empty NAM stage after this one")
    );

    let mut chain = vec![stage(StageType::Level); DEFAULT_CHAIN_CAPACITY - 2];
    chain.insert(0, nam(Some("a")));
    let mut app = app(chain);
    hover(&mut app, key, "Add an empty NAM stage after this one");
    add_nam(&mut app);
    assert_eq!(app.stages.len(), DEFAULT_CHAIN_CAPACITY);
    assert_eq!(
        shown_hint(&app).as_deref(),
        Some("The chain is full. Remove a stage to add NAM.")
    );
}

/// SW-5 (RL-4a audit): a word's hint follows its stage while the pointer stays on it, and
/// goes when the stage does.
#[test]
fn a_switcher_word_s_hint_follows_its_stage() {
    use crate::components::nam_browser::WORD_HINT;
    let key = HintKey::Indexed(WORD_HINT, 1);
    let mut app = app(vec![stage(StageType::Level), nam(None)]);
    hover(&mut app, key, "NAM 2 · No model loaded");
    app.update(Message::ToggleStageBypass(1));
    assert_eq!(
        shown_hint(&app).as_deref(),
        Some("NAM 2 · No model loaded · Bypassed")
    );
    app.update(Message::ToggleStageBypass(1));
    assert_eq!(shown_hint(&app).as_deref(), Some("NAM 2 · No model loaded"));
    app.update(Message::RemoveStage(1));
    assert_eq!(app.status.hint_key(), None, "its stage is gone");
}

/// AM-3: the picked type is added at once, at the end of its tab's stages.
#[test]
fn picking_a_type_adds_it_at_the_end_of_its_tab() {
    use StageType::{Compressor, Delay, Preamp, Reverb};
    let mut app = app(vec![stage(Preamp), stage(Reverb)]);
    app.update(Message::AddStage(Delay));
    app.update(Message::AddStage(Compressor));
    let types: Vec<StageType> = app.stages.iter().map(StageConfig::stage_type).collect();
    assert_eq!(types, [Preamp, Compressor, Reverb, Delay]);
    assert_eq!(calls(&app), [Call::AddStage(2), Call::AddStage(1)]);
    assert_eq!(app.collapsed_stages.len(), 4);
}

/// AM-3 / AM-4: the add control lists this tab's types, and nothing once the chain holds 64.
#[test]
fn the_add_control_offers_this_tabs_types_until_the_chain_holds_64() {
    let mut app = app(vec![stage(StageType::Preamp); 63]);
    for (category, member, other) in [
        (StageCategory::Amp, StageType::Preamp, StageType::Delay),
        (StageCategory::Effect, StageType::Delay, StageType::Preamp),
    ] {
        let types = app.add_choices(category).expect("room for one more");
        assert!(types.iter().all(|t| t.category() == category), "{types:?}");
        assert!(
            types.contains(&member) && !types.contains(&other),
            "{types:?}"
        );
    }
    app.update(Message::AddStage(StageType::Delay));
    assert_eq!(app.stages.len(), 64);
    assert_eq!(app.add_choices(StageCategory::Amp), None);
    assert_eq!(app.add_choices(StageCategory::Effect), None);
    app.update(Message::AddStage(StageType::Preamp));
    assert_eq!(app.stages.len(), 64, "a full chain takes no more");
}

/// Clicks on a tab's own element, measured from its top, so nothing above the tab moves them.
#[cfg(feature = "render")]
mod tab_content {
    use iced::{Point, Size};

    use super::*;
    use crate::scenes::render::click_at;

    const PANEL: Size = Size::new(760.0, 400.0);
    /// On the Collapse All words (AM-1: the row at the top of the tab).
    const COLLAPSE_ALL: Point = Point::new(80.0, 12.0);
    /// On the add control (AM-1: the row at the bottom of the tab).
    const ADD_CONTROL: Point = Point::new(60.0, PANEL.height - 11.0);

    fn toggles_all(messages: &[Message]) -> bool {
        messages
            .iter()
            .any(|m| matches!(m, Message::ToggleAllStagesCollapse))
    }

    fn chain_full_hint(messages: &[Message]) -> bool {
        messages.iter().any(|m| {
            matches!(
                m,
                Message::Status(StatusMessage::Hint {
                    key: HintKey::Named("chain_full"),
                    ..
                })
            )
        })
    }

    #[test]
    fn collapse_all_does_nothing_on_an_empty_tab() {
        // AM-4: an empty tab disables Collapse All; the tab with a stage keeps it.
        let app = app(vec![stage(StageType::Delay)]);
        let empty = click_at(app.view_amp_tab(), PANEL, COLLAPSE_ALL).expect("click");
        assert!(!toggles_all(&empty), "{empty:?}");
        let effects = click_at(app.view_effects_tab(), PANEL, COLLAPSE_ALL).expect("click");
        assert!(toggles_all(&effects), "{effects:?}");
    }

    #[test]
    fn a_full_chain_locks_the_add_control_and_says_why() {
        // AM-4: the look-alike takes no pick; the pointer on it gives `nam_chain_full`.
        let full = app(vec![stage(StageType::Preamp); DEFAULT_CHAIN_CAPACITY]);
        let messages = click_at(full.view_amp_tab(), PANEL, ADD_CONTROL).expect("click");
        assert!(chain_full_hint(&messages), "{messages:?}");
        assert!(
            !messages.iter().any(|m| matches!(m, Message::AddStage(_))),
            "{messages:?}"
        );

        let room = app(vec![stage(StageType::Preamp)]);
        let messages = click_at(room.view_amp_tab(), PANEL, ADD_CONTROL).expect("click");
        assert!(!chain_full_hint(&messages), "{messages:?}");
    }
}

fn chain_state(app: &SharedApp<MockBackend>, label: &str) -> minimap::BlockState {
    app.chain_blocks()
        .into_iter()
        .find(|b| b.label == label)
        .unwrap_or_else(|| panic!("no {label} block"))
        .state
}

#[test]
fn the_chain_warns_for_an_unloaded_model_and_follows_the_ir_state() {
    use minimap::BlockState::{Bypassed, Open, Other, Warning};
    let mut app = app(vec![nam(Some("RL-2a/No Such Model"))]);
    assert_eq!(chain_state(&app, "NAM"), Warning);
    // The cabinet control starts with no IR (the shell hands it the list).
    assert_eq!(chain_state(&app, "CAB"), Warning);

    let _ = app.update(Message::IrSelected("Some IR".into()));
    assert_eq!(chain_state(&app, "CAB"), Other);
    let _ = app.update(Message::TabSelected(Tab::Cabinet));
    assert_eq!(chain_state(&app, "CAB"), Open);
    let _ = app.update(Message::IrBypassed(true));
    assert_eq!(chain_state(&app, "CAB"), Bypassed);
}

#[test]
fn theme_changed_sets_the_theme_both_ways() {
    let mut app = app(Vec::new());
    assert_eq!(app.theme, ColorTheme::DEFAULT);
    assert!(matches!(
        app.update(Message::ThemeChanged(ColorTheme::Rail)),
        UpdateResult::Handled(_)
    ));
    assert_eq!(app.theme, ColorTheme::Rail);
    assert_eq!(theme::Palette::of(&app.iced_theme()), theme::RAIL);
    app.update(Message::ThemeChanged(ColorTheme::TokyoNight));
    assert_eq!(app.theme, ColorTheme::TokyoNight);
    assert_eq!(theme::Palette::of(&app.iced_theme()), theme::TOKYO_NIGHT);
}

#[test]
fn the_standalone_handles_theme_changed_too() {
    let mut app = standalone_app();
    assert!(matches!(
        app.update(Message::ThemeChanged(ColorTheme::Rail)),
        UpdateResult::Handled(_)
    ));
    assert_eq!(app.theme, ColorTheme::Rail);
}

/// ZM-1: a pick sets both steps; it is no preset edit, no step and no engine call.
#[test]
fn zoom_changed_picks_the_zoom_without_a_step() {
    use crate::zoom::{UiZoom, ZoomState};
    for mut app in [crunch_app(), standalone_app()] {
        let before = (calls(&app).len(), app.history.len());
        assert_eq!(app.zoom, ZoomState::new(UiZoom::P100));
        assert!(matches!(
            app.update(Message::ZoomChanged(UiZoom::P150)),
            UpdateResult::Handled(_)
        ));
        assert_eq!(app.zoom, ZoomState::new(UiZoom::P150));
        assert_eq!(app.history.len(), before.1, "no step");
        assert!(!edited(&app));
        assert_eq!(calls(&app).len(), before.0, "no engine call");
    }
}

#[test]
fn window_events_are_left_to_the_shell() {
    let mut app = standalone_app();
    let event = Message::WindowResized {
        id: iced::window::Id::unique(),
        size: iced::Size::new(800.0, 600.0),
        zoom: crate::zoom::UiZoom::P100,
        opened: true,
    };
    assert!(matches!(app.update(event), UpdateResult::Unhandled(_)));
    assert_eq!(app.zoom, crate::zoom::ZoomState::default());
}

#[test]
fn the_settings_sheet_opens_and_closes() {
    let mut app = app(Vec::new());
    assert!(!app.show_settings);
    app.update(Message::OpenSettingsSheet);
    assert!(app.show_settings);
    // Picking a theme leaves the sheet open; Close shuts it.
    app.update(Message::ThemeChanged(ColorTheme::Rail));
    assert!(app.show_settings);
    app.update(Message::CloseSettingsSheet);
    assert!(!app.show_settings);
    assert_eq!(app.theme, ColorTheme::Rail);
}

/// PL-4 (RL-3l-b): the pick applies at once and is saved per user through the backend.
/// Through `pick_language`'s setter: no test may switch the shared global away from English.
#[test]
fn a_language_pick_applies_at_once_and_is_saved_through_the_backend() {
    use crate::i18n::Language;
    let picked = app(Vec::new());
    let mut set = None;
    let line = pick_language(&picked.backend, Language::ZhCn, |l| set = Some(l));
    assert_eq!(set, Some(Language::ZhCn));
    assert_eq!(calls(&picked), [Call::SaveLanguage(Language::ZhCn)]);
    assert_eq!(line, None, "a saved pick reports nothing");

    // A failed save still applies the pick for this session and says why.
    let failing = MockBackend {
        language_error: Some("read-only file system"),
        ..app(Vec::new()).backend
    };
    let mut set = None;
    let line = pick_language(&failing, Language::ZhCn, |l| set = Some(l));
    assert_eq!(set, Some(Language::ZhCn));
    assert_eq!(
        failing.calls.lock().unwrap().as_slice(),
        [Call::SaveLanguage(Language::ZhCn)]
    );
    let line = line.expect("a failed save reports a line");
    assert!(line.contains("read-only file system"), "{line}");
}

/// The `update` arm reports a failed save in the slot (English only: a no-op on the global).
#[test]
fn a_failed_language_save_shows_an_error_line() {
    use crate::i18n::{Language, set_language};
    set_language(Language::English);
    let mut failing = app_with(
        MockBackend {
            language_error: Some("read-only file system"),
            ..app(Vec::new()).backend
        },
        Vec::new(),
    );
    failing.update(Message::LanguageChanged(Language::English));
    assert_eq!(calls(&failing), [Call::SaveLanguage(Language::English)]);
    let shown = failing.status.shown(failing.bar_state());
    let Some(crate::components::status_slot::Shown::Line { kind, text, .. }) = shown else {
        panic!("no status line: {shown:?}");
    };
    assert_eq!(kind, StatusKind::Error);
    assert_eq!(text, "Could not save the language: read-only file system");
}

#[test]
fn the_gear_opens_the_sheet_only_without_a_settings_dialog() {
    // TB-6: both hosts draw the ⚙; the standalone's opens Settings, not the sheet.
    let mut standalone = standalone_app();
    // Nor can the sheet open there: the Settings dialog has the Theme row.
    standalone.update(Message::OpenSettingsSheet);
    assert!(!standalone.show_settings);
}

#[test]
fn the_settings_sheet_blocks_hotkeys() {
    use crate::hotkey::HotkeyMapping;
    let mut app = app(Vec::new());
    app.hotkey_handler = HotkeyHandler::new(HotkeySettings {
        mappings: vec![HotkeyMapping::new("k".into(), Vec::new(), "Clean".into())],
    });
    let press = |app: &mut SharedApp<MockBackend>| match app.update(Message::KeyPressed(
        keyboard::Key::Character("k".into()),
        keyboard::Modifiers::empty(),
    )) {
        UpdateResult::Handled(task) => task.units(),
        UpdateResult::Unhandled(msg) => panic!("{msg:?} unhandled"),
    };
    assert!(press(&mut app) > 0, "a mapped key fires with no sheet");
    app.update(Message::OpenSettingsSheet);
    assert_eq!(press(&mut app), 0, "the sheet must swallow the key");
    app.update(Message::CloseSettingsSheet);
    assert!(press(&mut app) > 0, "keys work again once it closes");
}

// -- Esc and Enter (IX-4) -------------------------------------------------------

/// Presses `key` through `update`; returns how many follow-up messages it queued.
fn press_key(app: &mut SharedApp<MockBackend>, key: keyboard::Key) -> usize {
    match app.update(Message::KeyPressed(key, keyboard::Modifiers::empty())) {
        UpdateResult::Handled(task) => task.units(),
        UpdateResult::Unhandled(msg) => panic!("{msg:?} unhandled"),
    }
}

fn escape(app: &mut SharedApp<MockBackend>) -> usize {
    press_key(app, keyboard::Key::Named(keyboard::key::Named::Escape))
}

fn preset_named(name: &str) -> rustortion_core::preset::Preset {
    rustortion_core::preset::Preset {
        name: name.to_owned(),
        ..rustortion_core::preset::Preset::default()
    }
}

fn preset_gui(app: &mut SharedApp<MockBackend>, msg: PresetGuiMessage) {
    let _ = app.update(Message::Preset(PresetMessage::Gui(msg)));
}

#[test]
fn escape_closes_the_plugin_settings_sheet() {
    let mut app = app(Vec::new());
    app.update(Message::OpenSettingsSheet);
    assert!(app.show_settings);
    escape(&mut app);
    assert!(!app.show_settings);
}

#[test]
fn escape_closes_the_hotkey_sheet() {
    let mut app = standalone_app();
    app.update(Message::Hotkey(HotkeyMessage::Open));
    assert!(app.hotkey_handler.is_visible());
    escape(&mut app);
    assert!(!app.hotkey_handler.is_visible());
}

#[test]
fn escape_cancels_hotkey_learning_without_closing_the_sheet() {
    let mut app = standalone_app();
    app.update(Message::Hotkey(HotkeyMessage::Open));
    app.update(Message::Hotkey(HotkeyMessage::StartLearning));
    assert!(app.hotkey_handler.is_learning());
    escape(&mut app);
    assert!(
        !app.hotkey_handler.is_learning(),
        "Esc cancels the learning"
    );
    assert!(app.hotkey_handler.is_visible(), "the sheet stays open");

    // Also once a key is captured and the preset is still to pick.
    app.update(Message::Hotkey(HotkeyMessage::StartLearning));
    press_key(&mut app, keyboard::Key::Character("j".into()));
    assert!(app.hotkey_handler.is_learning());
    escape(&mut app);
    assert!(!app.hotkey_handler.is_learning());
    assert!(app.hotkey_handler.is_visible());
    assert!(
        app.hotkey_handler.settings().mappings.is_empty(),
        "no mapping saved"
    );
}

#[test]
fn escape_closes_only_the_topmost_sheet() {
    let mut app = standalone_app();
    preset_gui(&mut app, PresetGuiMessage::ShowSave);
    app.update(Message::Hotkey(HotkeyMessage::Open));
    escape(&mut app);
    assert!(!app.hotkey_handler.is_visible());
    assert!(
        app.preset_handler.is_save_input_visible(),
        "the Save As field under the sheet stays open"
    );
    escape(&mut app);
    assert!(!app.preset_handler.is_save_input_visible());
}

#[test]
fn escape_cancels_save_as() {
    let mut app = standalone_app();
    preset_gui(&mut app, PresetGuiMessage::ShowSave);
    preset_gui(&mut app, PresetGuiMessage::NameChanged("Rig".into()));
    assert!(app.preset_handler.is_save_input_visible());
    assert_eq!(escape(&mut app), 0, "Cancel saves nothing");
    assert!(!app.preset_handler.is_save_input_visible());
}

#[test]
fn escape_cancels_the_overwrite_prompt_like_no() {
    let mut app = standalone_app();
    app.preset_handler = PresetHandler::new_from_presets(vec![preset_named("Lead")]);
    preset_gui(&mut app, PresetGuiMessage::ShowSave);
    preset_gui(&mut app, PresetGuiMessage::NameChanged("Lead".into()));
    let _ = app.update(Message::Preset(PresetMessage::Save("Lead".into())));
    assert!(app.preset_handler.is_prompt_visible());

    // TB-15: the one task refocuses the name field; nothing is saved.
    assert_eq!(escape(&mut app), 1, "No only refocuses the field");
    assert!(!app.preset_handler.is_prompt_visible());
    // Back to the name field, as the No button leaves it.
    assert!(app.preset_handler.is_save_input_visible());
}

#[test]
fn escape_cancels_the_delete_prompt_like_no() {
    let mut app = standalone_app();
    app.preset_handler = PresetHandler::new_from_presets(vec![preset_named("Lead")]);
    preset_gui(&mut app, PresetGuiMessage::AskDelete("Lead".into()));
    assert!(app.preset_handler.prompt().is_some());

    assert_eq!(
        escape(&mut app),
        0,
        "No deletes nothing and refocuses nothing"
    );
    assert!(app.preset_handler.prompt().is_none());
    assert_eq!(app.preset_handler.get_available_presets(), ["Lead"]);
}

#[test]
fn escape_with_nothing_open_changes_nothing_and_fires_no_hotkey() {
    use crate::hotkey::HotkeyMapping;
    let mut app = standalone_app();
    // A hand-edited settings file can map Escape; Esc must still not switch presets.
    app.hotkey_handler = HotkeyHandler::new(HotkeySettings {
        mappings: vec![HotkeyMapping::new(
            "Escape".into(),
            Vec::new(),
            "Lead".into(),
        )],
    });
    let tab = app.active_tab;
    assert_eq!(escape(&mut app), 0, "Esc must not fire a hotkey");
    assert!(!app.show_settings);
    assert!(!app.hotkey_handler.is_visible());
    assert!(!app.preset_handler.is_save_input_visible());
    assert!(!app.preset_handler.is_prompt_visible());
    assert_eq!(app.active_tab, tab);
}

#[test]
fn the_key_subscription_sees_esc_even_when_a_text_field_took_it() {
    use iced::event::Status;
    use iced::keyboard::key::{Named, NativeCode, Physical};
    let press = |key: keyboard::Key, repeat: bool| {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: Physical::Unidentified(NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat,
        })
    };
    let esc = || keyboard::Key::Named(Named::Escape);
    let k = || keyboard::Key::Character("k".into());
    let window = iced::window::Id::unique();
    let seen = |event, status| key_message(event, status, window).is_some();

    // A focused Save As field captures Esc to blur itself; Esc must still cancel.
    assert!(seen(press(esc(), false), Status::Captured));
    assert!(seen(press(esc(), false), Status::Ignored));
    // Typing into a field must not fire hotkeys.
    assert!(!seen(press(k(), false), Status::Captured));
    assert!(seen(press(k(), false), Status::Ignored));
    assert!(!seen(press(esc(), true), Status::Ignored), "auto-repeat");
}

// -- Status slot (RL-3 §SS) -----------------------------------------------------

fn status_text(app: &SharedApp<MockBackend>) -> Option<String> {
    use crate::components::status_slot::Shown;
    match app.status.shown(app.bar_state())? {
        Shown::Line { text, .. } | Shown::Hint(text) => Some(text.to_owned()),
    }
}

fn app_with_error() -> SharedApp<MockBackend> {
    let mut app = app(Vec::new());
    app.status.report(StatusKind::Error, "boom", None);
    app
}

#[test]
fn escape_dismisses_a_warning_or_error_when_nothing_is_open() {
    for kind in [StatusKind::Warning, StatusKind::Error] {
        let mut app = standalone_app();
        app.status
            .report(kind, "Could not save 'Lead': denied", None);
        assert_eq!(escape(&mut app), 0);
        assert_eq!(status_text(&app), None, "{kind:?}");
    }
}

#[test]
fn escape_leaves_a_timed_line_alone() {
    let mut app = standalone_app();
    app.status.report(StatusKind::Success, "Saved 'Lead'", None);
    escape(&mut app);
    assert_eq!(status_text(&app).as_deref(), Some("Saved 'Lead'"));
}

#[test]
fn escape_closes_sheets_and_fields_before_it_dismisses_an_error() {
    let mut app = standalone_app();
    app.status.report(StatusKind::Error, "boom", None);
    preset_gui(&mut app, PresetGuiMessage::ShowSave);
    app.update(Message::Hotkey(HotkeyMessage::Open));

    escape(&mut app);
    assert!(!app.hotkey_handler.is_visible(), "the sheet goes first");
    assert_eq!(status_text(&app).as_deref(), Some("boom"));
    escape(&mut app);
    assert!(
        !app.preset_handler.is_save_input_visible(),
        "then the field"
    );
    assert_eq!(status_text(&app).as_deref(), Some("boom"));
    escape(&mut app);
    assert_eq!(status_text(&app), None, "then the error");

    let mut plugin = app_with_error();
    plugin.update(Message::OpenSettingsSheet);
    escape(&mut plugin);
    assert!(!plugin.show_settings);
    assert_eq!(status_text(&plugin).as_deref(), Some("boom"));
}

#[test]
fn the_dismiss_message_clears_an_error() {
    let mut app = app_with_error();
    app.update(Message::Status(StatusMessage::Dismiss));
    assert_eq!(status_text(&app), None);
}

#[test]
fn a_hint_is_cleared_when_the_bar_changes_state() {
    let changes: [fn(&mut SharedApp<MockBackend>); 4] = [
        |app| {
            app.update(Message::TabSelected(Tab::Io));
        },
        |app| {
            app.update(Message::OpenSettingsSheet);
        },
        |app| preset_gui(app, PresetGuiMessage::ShowSave),
        |app| {
            app.update(Message::Hotkey(HotkeyMessage::Open));
        },
    ];
    for (i, change) in changes.into_iter().enumerate() {
        // The plugin, so the ⚙ sheet opens; the hotkey sheet opens in either.
        let mut app = app(Vec::new());
        app.update(Message::TabSelected(Tab::Amp));
        app.update(slider_hint());
        assert!(status_text(&app).is_some(), "change {i}: hint shown");
        change(&mut app);
        assert_eq!(status_text(&app), None, "change {i}: hint still shown");
    }

    // The overwrite prompt replacing the Save As field.
    let mut app = standalone_app();
    app.preset_handler = PresetHandler::new_from_presets(vec![preset_named("Lead")]);
    preset_gui(&mut app, PresetGuiMessage::ShowSave);
    preset_gui(&mut app, PresetGuiMessage::NameChanged("Lead".into()));
    app.update(slider_hint());
    assert!(status_text(&app).is_some(), "prompt: hint shown");
    let _ = app.update(Message::Preset(PresetMessage::Save("Lead".into())));
    assert!(app.preset_handler.is_prompt_visible());
    assert_eq!(status_text(&app), None, "prompt: hint still shown");
}

fn slider_hint() -> Message {
    Message::Status(StatusMessage::Hint {
        key: crate::components::status_slot::HintKey::Slider {
            stage: Some(0),
            field: "/gain",
        },
        text: "Ctrl-click resets to the default".into(),
    })
}

/// How many subscriptions `app` runs now.
#[cfg(feature = "render")]
fn subscriptions(app: &SharedApp<MockBackend>) -> usize {
    iced::advanced::subscription::into_recipes(app.subscription()).len()
}

#[cfg(feature = "render")]
#[test]
fn the_status_tick_runs_only_while_a_timed_line_shows() {
    // F-12: no tick when the slot is empty, a hint or a sticky line; one while a timed line is up.
    let mut app = app(Vec::new());
    let idle = subscriptions(&app);
    app.update(slider_hint());
    assert_eq!(subscriptions(&app), idle, "a hint has no timer");
    app.status.report(StatusKind::Success, "Saved 'Lead'", None);
    assert_eq!(subscriptions(&app), idle + 1, "a timed line runs the tick");
    app.update(Message::Status(StatusMessage::Tick(
        iced::time::Instant::now() + Duration::from_secs(4),
    )));
    assert_eq!(subscriptions(&app), idle, "the tick stops with the line");
    app.status.report(StatusKind::Error, "boom", None);
    assert_eq!(subscriptions(&app), idle, "a sticky line has no timer");
}

#[cfg(feature = "render")]
#[test]
fn the_status_tick_keeps_running_while_recording() {
    // F-12: Record's time is driven by the tick, so it runs after every timed line has gone.
    let mut app = app(Vec::new());
    let idle = subscriptions(&app);
    let start = iced::time::Instant::now();
    app.status.report(StatusKind::Success, "Saved 'Lead'", None);
    app.recording = Some(crate::components::preset_bar::Recording::started(start));
    app.update(Message::Status(StatusMessage::Tick(
        start + Duration::from_mins(1),
    )));
    assert_eq!(status_text(&app), None, "the timed line has expired");
    assert_eq!(subscriptions(&app), idle + 1, "a recording keeps the tick");
    app.recording = None;
    assert_eq!(
        subscriptions(&app),
        idle,
        "the tick stops with the recording"
    );
}

#[test]
fn removing_a_stage_names_it_as_its_card_does() {
    // AM-6: `Removed <Stage n>`, n counted from 1 like the stage card's title.
    let mut app = app(vec![stage(StageType::NoiseGate), stage(StageType::Preamp)]);
    app.update(Message::RemoveStage(1));
    assert_eq!(app.stages.len(), 1);
    assert_eq!(
        app.status.shown(app.bar_state()).map(|s| match s {
            crate::components::status_slot::Shown::Line { kind, text, .. } =>
                (Some(kind), text.to_owned()),
            crate::components::status_slot::Shown::Hint(text) => (None, text.to_owned()),
        }),
        Some((Some(StatusKind::Info), "Removed Preamp 2".to_owned()))
    );
}

#[test]
fn selecting_a_preset_shows_its_description_as_info() {
    // TB-18: a description is a 6 s info line; a preset with none shows nothing.
    let mut app = standalone_app();
    let described = rustortion_core::preset::Preset {
        description: Some("Plexi crunch, push Gain for rhythm".to_owned()),
        ..preset_named("Crunch")
    };
    app.preset_handler = PresetHandler::new_from_presets(vec![described, preset_named("Plain")]);
    let select = |app: &mut SharedApp<MockBackend>, name: &str| {
        let _ = app.update(Message::Preset(PresetMessage::Select(name.to_owned())));
    };

    select(&mut app, "Crunch");
    assert_eq!(
        app.status.shown(app.bar_state()).map(|s| match s {
            crate::components::status_slot::Shown::Line { kind, text, .. } =>
                (Some(kind), text.to_owned()),
            crate::components::status_slot::Shown::Hint(text) => (None, text.to_owned()),
        }),
        Some((
            Some(StatusKind::Info),
            "Plexi crunch, push Gain for rhythm".to_owned()
        ))
    );

    select(&mut app, "Plain");
    assert_eq!(status_text(&app), None, "no description, nothing shown");

    // A name no preset has selects nothing, so it shows nothing either.
    select(&mut app, "Crunch");
    select(&mut app, "Missing");
    assert_eq!(
        status_text(&app).as_deref(),
        Some("Plexi crunch, push Gain for rhythm")
    );
}

#[test]
fn readouts_are_in_the_tab_row_only_with_engine_status() {
    let plugin = app(Vec::new());
    assert!(!plugin.backend.capabilities().has_engine_status);
    assert!(plugin.engine_readouts().is_none());

    let standalone = standalone_app();
    assert!(standalone.backend.capabilities().has_engine_status);
    assert!(standalone.engine_readouts().is_some());
}

#[test]
fn the_status_tick_ends_a_timed_line() {
    let mut app = app(Vec::new());
    assert!(!app.status.needs_tick());
    app.status.report(StatusKind::Info, "Bright clean", None);
    assert!(app.status.needs_tick());
    app.update(Message::Status(StatusMessage::Tick(
        iced::time::Instant::now() + Duration::from_secs(6),
    )));
    assert_eq!(status_text(&app), None);
    assert!(!app.status.needs_tick());
}

// -- Edited mark and Revert (RL-3d1) ------------------------------------------

/// A stored preset with every rig field set: three amp stages (one NAM), an IR on at 0.5.
fn crunch() -> rustortion_core::preset::Preset {
    rustortion_core::preset::Preset {
        stages: vec![
            stage(StageType::Preamp),
            stage(StageType::ToneStack),
            nam(Some("a")),
        ],
        ir_name: Some("cab.wav".to_owned()),
        ir_gain: 0.5,
        ir_enabled: Some(true),
        ..preset_named("Crunch")
    }
}

/// `message` through `update`, then what its task sends for a load or a Revert, delivered as
/// the runtime would. Returns how many messages the task carried.
fn send_settled(app: &mut SharedApp<MockBackend>, message: Message) -> usize {
    let selected = app.preset_handler.selected_preset_name().map(str::to_owned);
    let reverting = matches!(message, Message::Preset(PresetMessage::Revert));
    let revert = app.preset_handler.revert_messages(&app.rig_preset());
    let units = match app.update(message) {
        UpdateResult::Handled(task) => task.units(),
        UpdateResult::Unhandled(msg) => panic!("{msg:?} unhandled"),
    };
    let moved = app.preset_handler.selected_preset_name() != selected.as_deref();
    let then = if reverting {
        revert.unwrap_or_default()
    } else if moved {
        app.preset_handler
            .get_selected_preset()
            .map(crate::handlers::preset::preset_load_messages)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    for m in then {
        let _ = app.update(m);
    }
    units
}

fn load(app: &mut SharedApp<MockBackend>, name: &str) {
    send_settled(app, Message::Preset(PresetMessage::Select(name.to_owned())));
}

/// The standalone with `Crunch` loaded (Lead is first in the list, so this is a real switch).
fn crunch_app() -> SharedApp<MockBackend> {
    let mut app = standalone_app();
    let lead = rustortion_core::preset::Preset {
        pitch_shift_semitones: 2,
        ..preset_named("Lead")
    };
    app.preset_handler = PresetHandler::new_from_presets(vec![lead, crunch()]);
    load(&mut app, "Crunch");
    assert_eq!(app.preset_handler.selected_preset_name(), Some("Crunch"));
    assert!(!edited(&app), "a fresh load is not edited");
    app
}

/// The mark as computed; the bar's copy must agree after every update.
fn edited(app: &SharedApp<MockBackend>) -> bool {
    assert_eq!(
        app.is_edited(),
        app.preset_handler.shows_edited(),
        "the bar's mark is stale"
    );
    app.is_edited()
}

fn preamp_gain(gain: f32) -> Message {
    Message::Stage(
        0,
        crate::stages::StageMessage::Preamp(crate::stages::PreampMessage::GainChanged(gain)),
    )
}

/// UN-2: each change to what a preset stores marks it edited, and setting the value back
/// clears the mark (TB-8).
#[test]
fn each_preset_change_marks_edited_and_setting_it_back_clears_it() {
    let gain = match &crunch().stages[0] {
        StageConfig::Preamp(cfg) => cfg.gain,
        other => panic!("{:?}", other.stage_type()),
    };
    let f = InputFilterConfig::default();
    let pairs: Vec<(&str, Message, Message)> = vec![
        (
            "stage parameter",
            preamp_gain(gain + 1.0),
            preamp_gain(gain),
        ),
        (
            "stage bypass",
            Message::ToggleStageBypass(1),
            Message::ToggleStageBypass(1),
        ),
        (
            "add a stage",
            Message::AddStage(StageType::Preamp),
            Message::RemoveStage(3),
        ),
        (
            "move a stage",
            Message::MoveStageDown(0),
            Message::MoveStageUp(1),
        ),
        (
            "NAM model",
            Message::Nam(NamTabMessage::ModelClicked("b".into())),
            Message::Nam(NamTabMessage::ModelClicked("a".into())),
        ),
        (
            "IR",
            Message::IrSelected("other.wav".into()),
            Message::IrSelected("cab.wav".into()),
        ),
        (
            "IR level",
            Message::IrGainChanged(0.7),
            Message::IrGainChanged(0.5),
        ),
        (
            "IR bypass",
            Message::IrBypassed(true),
            Message::IrBypassed(false),
        ),
        (
            "pitch shift",
            Message::PitchShiftChanged(-3),
            Message::PitchShiftChanged(0),
        ),
        (
            "highpass on / off",
            Message::InputFilterHighpassToggle(!f.hp_enabled),
            Message::InputFilterHighpassToggle(f.hp_enabled),
        ),
        (
            "highpass cutoff",
            Message::InputFilterHighpassCutoff(f.hp_cutoff + 50.0),
            Message::InputFilterHighpassCutoff(f.hp_cutoff),
        ),
        (
            "lowpass on / off",
            Message::InputFilterLowpassToggle(!f.lp_enabled),
            Message::InputFilterLowpassToggle(f.lp_enabled),
        ),
        (
            "lowpass cutoff",
            Message::InputFilterLowpassCutoff(f.lp_cutoff - 1000.0),
            Message::InputFilterLowpassCutoff(f.lp_cutoff),
        ),
    ];
    for (kind, change, back) in pairs {
        let mut app = crunch_app();
        let _ = app.update(change);
        assert!(edited(&app), "{kind}: not marked");
        let _ = app.update(back);
        assert!(!edited(&app), "{kind}: set back, still marked");
    }

    // No message puts a removed stage back.
    let mut app = crunch_app();
    let _ = app.update(Message::RemoveStage(0));
    assert!(edited(&app), "remove a stage");
}

/// UN-3: the open tab, collapsed stages, oversampling, the palette and the settings sheet are
/// not preset edits. (The IN / OUT trims arrive with RL-3i.)
#[test]
fn view_and_engine_settings_never_mark_edited() {
    let mut app = crunch_app();
    for m in [
        Message::TabSelected(Tab::Io),
        Message::TabSelected(Tab::Amp),
        Message::ToggleStageCollapse(0),
        Message::ToggleAllStagesCollapse,
        Message::OversamplingChanged(4),
        Message::ThemeChanged(ColorTheme::Rail),
        Message::OpenSettingsSheet,
        Message::RebuildTick,
    ] {
        let label = format!("{m:?}");
        let _ = app.update(m);
        assert!(!edited(&app), "{label}");
    }
}

/// TB-9: Revert restores the stored state exactly in one step, says so, and clears the mark.
#[test]
fn revert_restores_the_stored_state_exactly() {
    crate::i18n::set_language(crate::i18n::Language::English);
    let mut app = crunch_app();
    for m in [
        preamp_gain(9.0),
        Message::ToggleStageBypass(1),
        Message::MoveStageDown(0),
        Message::AddStage(StageType::Preamp),
        Message::Nam(NamTabMessage::ModelClicked("b".into())),
        Message::IrSelected("other.wav".into()),
        Message::IrGainChanged(0.9),
        Message::IrBypassed(true),
        Message::PitchShiftChanged(5),
        Message::InputFilterHighpassToggle(false),
        Message::InputFilterLowpassCutoff(3000.0),
    ] {
        let _ = app.update(m);
    }
    assert!(edited(&app));

    assert!(send_settled(&mut app, Message::Preset(PresetMessage::Revert)) > 0);
    let want = crunch();
    assert_eq!(
        serde_json::to_value(&app.stages).unwrap(),
        serde_json::to_value(&want.stages).unwrap()
    );
    assert_eq!(app.ir_cabinet_control.get_selected_ir(), want.ir_name);
    assert!((app.ir_cabinet_control.get_gain() - 0.5).abs() < f32::EPSILON);
    assert!(!app.ir_cabinet_control.is_bypassed());
    assert_eq!(app.pitch_shift_control.get_semitones(), 0);
    let (got, stored) = (app.input_filter_config, InputFilterConfig::default());
    assert_eq!(
        (got.hp_enabled, got.lp_enabled, got.hp_cutoff, got.lp_cutoff),
        (
            stored.hp_enabled,
            stored.lp_enabled,
            stored.hp_cutoff,
            stored.lp_cutoff
        )
    );
    assert!(!edited(&app), "reverted, still marked");
    assert_eq!(status_text(&app).as_deref(), Some("Reverted to 'Crunch'"));
    assert_eq!(app.preset_handler.selected_preset_name(), Some("Crunch"));
}

/// TB-5: unedited, Revert and Update send nothing and say nothing.
#[test]
fn revert_and_update_act_only_while_edited() {
    let mut app = crunch_app();
    app.status = StatusSlot::default();
    for m in [PresetMessage::Revert, PresetMessage::Update] {
        assert_eq!(send_settled(&mut app, Message::Preset(m)), 0);
    }
    assert_eq!(status_text(&app), None);
    assert!(!edited(&app));
}

/// TB-10: switching presets while edited never prompts; the new preset is the baseline.
#[test]
fn switching_presets_while_edited_loads_without_a_prompt() {
    let mut app = crunch_app();
    let _ = app.update(Message::PitchShiftChanged(7));
    assert!(edited(&app));
    load(&mut app, "Lead");
    assert_eq!(app.preset_handler.selected_preset_name(), Some("Lead"));
    assert!(app.preset_handler.prompt().is_none());
    assert_eq!(app.pitch_shift_control.get_semitones(), 2);
    assert!(!edited(&app), "Lead as loaded");
    load(&mut app, "Crunch");
    assert!(!edited(&app), "Crunch's stored state, not its edits");
}

/// A folder of user presets `(name, pitch)` beside the test binary (on disk), cleared first.
fn preset_dir(tag: &str, presets: &[(&str, i32)]) -> std::path::PathBuf {
    let exe = std::env::current_exe().unwrap();
    let dir = exe
        .parent()
        .unwrap()
        .join(format!("app-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, pitch) in presets {
        let preset = rustortion_core::preset::Preset {
            pitch_shift_semitones: *pitch,
            ..preset_named(name)
        };
        let json = serde_json::to_string_pretty(&preset).unwrap();
        std::fs::write(dir.join(format!("{name}.json")), json).unwrap();
    }
    dir
}

/// The shared library over `dir`, `selected` selected.
fn shared_store(dir: &std::path::Path, selected: &str) -> PresetHandler {
    use rustortion_core::preset::{PresetLibrary, PresetRef};
    let library = PresetLibrary::open(dir).unwrap();
    let list = library.list();
    let io = crate::handlers::preset_io::PresetIo::spawn(library);
    PresetHandler::shared(io, list, Some(PresetRef::user(selected)))
}

/// UN-7: Update writes the rig and makes it the baseline, so the mark clears.
#[test]
fn update_clears_the_mark_and_a_later_change_sets_it_again() {
    use rustortion_core::preset::Manager;
    let dir = preset_dir("edited-update", &[]);
    let crunch_json = serde_json::to_string_pretty(&crunch()).unwrap();
    std::fs::write(dir.join("Crunch.json"), crunch_json).unwrap();

    let mut app = standalone_app();
    app.preset_handler = shared_store(&dir, "Crunch");
    for m in crate::handlers::preset::preset_load_messages(crunch()) {
        let _ = app.update(m);
    }
    assert!(!edited(&app));
    let _ = app.update(Message::PitchShiftChanged(4));
    assert!(edited(&app));
    app.update_preset_and_wait(PresetMessage::Update);
    let stored = Manager::new(&dir)
        .unwrap()
        .get_preset_by_name("Crunch")
        .map(|p| p.pitch_shift_semitones);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(stored, Some(4));
    assert!(!edited(&app), "Update moved the baseline");
    let _ = app.update(Message::PitchShiftChanged(0));
    assert!(edited(&app), "the stored state is now 4");
}

/// PS-4c review m2: a load by name (the plugin's host sync calls it outside `update`) also
/// takes the vanished preset's warning down, when the next update ends.
#[test]
fn loading_by_name_withdraws_the_deleted_warning() {
    use crate::messages::{StoreOp, StoreOutcome};
    use rustortion_core::preset::PresetLibrary;
    crate::i18n::set_language(crate::i18n::Language::English);
    let dir = preset_dir("gone-by-name", &[("A", 1), ("B", 2)]);
    let mut app = standalone_app();
    app.preset_handler = shared_store(&dir, "A");
    std::fs::remove_file(dir.join("A.json")).unwrap();
    let list = PresetLibrary::open(&dir).unwrap().list();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = app.update(Message::Preset(PresetMessage::Stored(StoreOutcome {
        seq: 1,
        op: StoreOp::Poll,
        list: Some(list),
        result: Ok(None),
    })));
    assert_eq!(
        status_text(&app).as_deref(),
        Some("'A' was deleted in another window. It is still loaded.")
    );

    app.preset_handler.load_preset_by_name("B");
    let _ = app.update(Message::ToggleStageCollapse(0));
    assert_eq!(app.preset_handler.selected_preset_name(), Some("B"));
    assert_eq!(status_text(&app), None);
}

/// The load after a switch arrives after the next redraw: the mark stays off meanwhile, so no
/// frame shows the new name edited against the old rig.
#[test]
fn the_mark_stays_off_while_a_switch_loads() {
    let mut app = crunch_app();
    let _ = app.update(Message::Preset(PresetMessage::Select("Lead".to_owned())));
    assert!(app.is_edited(), "the rig is still Crunch's");
    assert!(!app.preset_handler.shows_edited(), "drawn before the load");
    let preset = app.preset_handler.get_selected_preset().unwrap();
    for m in crate::handlers::preset::preset_load_messages(preset) {
        let _ = app.update(m);
        assert!(!app.preset_handler.shows_edited(), "a partial load");
    }
    assert!(!edited(&app));
    let _ = app.update(Message::PitchShiftChanged(9));
    assert!(edited(&app), "an edit after the load");
}

/// A load that never arrives hides the mark only for its own turns.
#[test]
fn a_load_that_never_arrives_shows_the_mark_after_its_turns() {
    let mut app = crunch_app();
    let _ = app.update(Message::Preset(PresetMessage::Select("Lead".to_owned())));
    let shown_after = (1..=16).find(|_| {
        let _ = app.update(Message::ToggleStageCollapse(0));
        app.preset_handler.shows_edited()
    });
    // Lead's load is four messages: the mark is back by the fifth update after the switch.
    assert_eq!(shown_after, Some(5));
}
