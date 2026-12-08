//! RL-3h: the IR status on CAB through `SharedApp`, and the one re-fetch of the IR list once
//! the backend can give all of it (SG-14, C-10, LB-5).

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::components::ir_cabinet_control::IrStatus;
use crate::components::minimap::{Block, BlockState};

const FACTORY: &str = "Factory/4x12";
const USER: &str = "User/My Cab";
const GONE: &str = "User/Renamed Cab";

/// A backend whose IR list grows and turns complete, as the plugin's does on activation.
struct IrBackend {
    capabilities: Capabilities,
    complete: Mutex<bool>,
    list: Mutex<Vec<String>>,
    fetches: AtomicUsize,
}

impl IrBackend {
    fn new(list: &[&str], complete: bool) -> Self {
        Self {
            capabilities: Capabilities::plugin(),
            complete: Mutex::new(complete),
            list: Mutex::new(list.iter().map(|&s| s.to_owned()).collect()),
            fetches: AtomicUsize::new(0),
        }
    }

    /// A plugin editor opened before activation: factory names only, not complete.
    fn before_activation() -> Self {
        Self::new(&[FACTORY], false)
    }

    /// `activate()` installs the loader: the user IRs join and the list is complete.
    fn activate(&self, user: &[&str]) {
        self.list
            .lock()
            .unwrap()
            .extend(user.iter().map(|&s| s.to_owned()));
        *self.complete.lock().unwrap() = true;
    }

    fn fetches(&self) -> usize {
        self.fetches.load(Ordering::Relaxed)
    }
}

impl ParamBackend for IrBackend {
    fn set_parameter(&self, _stage_idx: usize, _name: &'static str, _value: f32) {}
    fn rebuild_stage(&self, _stage_idx: usize, _config: &StageConfig) {}
    fn set_amp_chain(&self, _stages: &[StageConfig]) {}
    fn set_bypass(&self, _stage_idx: usize, _bypassed: bool) {}
    fn add_stage(&self, _idx: usize, _config: &StageConfig) {}
    fn remove_stage(&self, _idx: usize) {}
    fn swap_stages(&self, _a: usize, _b: usize) {}
    fn set_ir(&self, _path: &str) {}
    fn set_ir_bypass(&self, _bypassed: bool) {}
    fn set_ir_gain(&self, _gain: f32) {}
    fn set_input_filter(&self, _filter: &InputFilterConfig) {}
    fn set_pitch_shift(&self, _semitones: i32) {}
    fn set_oversampling(&self, _factor: u32) {}
    fn sample_rate(&self) -> u32 {
        // The rate is known before the list is complete (the plugin stores it first).
        48_000
    }
    fn oversampling_factor(&self) -> u32 {
        1
    }
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    fn get_available_irs(&self) -> Vec<String> {
        self.fetches.fetch_add(1, Ordering::Relaxed);
        self.list.lock().unwrap().clone()
    }
    fn ir_list_complete(&self) -> bool {
        *self.complete.lock().unwrap()
    }
    fn get_peak_meter_info(&self) -> Option<ExternalEvent> {
        None
    }
    fn nam_models_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    fn rescan_nam_models(&self) -> Result<usize, String> {
        Ok(0)
    }
}

/// An app as a shell builds one: the flag, then the list, then the preset's IR.
fn shell_app(backend: IrBackend, selected: Option<&str>) -> SharedApp<IrBackend> {
    crate::i18n::set_language(crate::i18n::Language::English);
    let complete = backend.ir_list_complete();
    let irs = backend.get_available_irs();
    let mut app = app_with(backend, Vec::new());
    app.ir_cabinet_control.set_available_irs(irs, complete);
    app.ir_cabinet_control
        .set_selected_ir(selected.map(str::to_owned));
    app
}

fn cab(app: &SharedApp<IrBackend>) -> Block {
    let block = app.chain_blocks().pop().expect("a CAB word");
    assert_eq!(block.label, "CAB");
    block
}

fn warns(app: &SharedApp<IrBackend>) -> Option<&'static str> {
    let block = cab(app);
    (block.state == BlockState::Warning).then(|| block.tooltip.expect("a warning tooltip"))
}

fn poll(app: &mut SharedApp<IrBackend>) {
    let _ = app.update(Message::PeakMeterUpdate);
}

#[test]
fn cab_warns_for_an_ir_missing_from_a_complete_list() {
    let app = shell_app(IrBackend::new(&[FACTORY, USER], true), Some(GONE));
    assert_eq!(app.ir_cabinet_control.ir_status(), IrStatus::Missing);
    assert_eq!(warns(&app), Some("IR not found"));
}

#[test]
fn cab_warns_for_no_ir_as_before() {
    let app = shell_app(IrBackend::new(&[FACTORY], true), None);
    assert_eq!(warns(&app), Some("No IR loaded"));
}

#[test]
fn cab_is_quiet_for_an_ir_in_the_list() {
    let app = shell_app(IrBackend::new(&[FACTORY, USER], true), Some(USER));
    assert_eq!(warns(&app), None);
    assert_eq!(cab(&app).state, BlockState::Other);
}

#[test]
fn cab_is_quiet_for_a_name_an_incomplete_list_lacks() {
    let app = shell_app(IrBackend::before_activation(), Some(USER));
    assert_eq!(app.ir_cabinet_control.ir_status(), IrStatus::Present);
    assert_eq!(warns(&app), None);
}

#[test]
fn a_bypassed_cab_is_dim_with_a_missing_ir_as_with_none() {
    // C-4: the warning is for an IR that is on; bypassed, CAB stays dim as today.
    let mut app = shell_app(IrBackend::new(&[FACTORY], true), Some(GONE));
    let _ = app.update(Message::IrBypassed(true));
    assert_eq!(cab(&app).state, BlockState::Bypassed);
}

#[test]
fn activation_brings_the_user_irs_and_keeps_the_selection() {
    let mut app = shell_app(IrBackend::before_activation(), Some(USER));
    assert_eq!(warns(&app), None);
    poll(&mut app);
    assert_eq!(app.ir_cabinet_control.available_irs(), [FACTORY]);

    app.backend.activate(&[USER]);
    poll(&mut app);
    assert_eq!(app.ir_cabinet_control.available_irs(), [FACTORY, USER]);
    assert_eq!(app.ir_cabinet_control.ir_status(), IrStatus::Present);
    assert_eq!(
        app.ir_cabinet_control.get_selected_ir().as_deref(),
        Some(USER)
    );
    assert_eq!(warns(&app), None);
}

#[test]
fn activation_shows_an_ir_the_full_list_lacks_as_missing() {
    let mut app = shell_app(IrBackend::before_activation(), Some(GONE));
    assert_eq!(warns(&app), None);
    app.backend.activate(&[USER]);
    poll(&mut app);
    assert_eq!(app.ir_cabinet_control.ir_status(), IrStatus::Missing);
    assert_eq!(
        app.ir_cabinet_control.get_selected_ir().as_deref(),
        Some(GONE)
    );
    assert_eq!(warns(&app), Some("IR not found"));
}

#[test]
fn the_refetch_never_picks_an_ir() {
    // The engine is not told, so a picked IR would be a picker that lies.
    let mut app = shell_app(IrBackend::new(&[], false), None);
    assert_eq!(app.ir_cabinet_control.get_selected_ir(), None);
    app.backend.activate(&[FACTORY, USER]);
    poll(&mut app);
    assert_eq!(app.ir_cabinet_control.available_irs(), [FACTORY, USER]);
    assert_eq!(app.ir_cabinet_control.get_selected_ir(), None);
}

#[test]
fn the_list_is_fetched_once_more_and_then_never() {
    let mut app = shell_app(IrBackend::before_activation(), Some(USER));
    assert_eq!(app.backend.fetches(), 1);
    // Incomplete: each poll asks whether the list is complete, and fetches nothing.
    poll(&mut app);
    poll(&mut app);
    assert_eq!(app.backend.fetches(), 1);

    app.backend.activate(&[USER]);
    poll(&mut app);
    assert_eq!(app.backend.fetches(), 2);
    for _ in 0..5 {
        poll(&mut app);
    }
    assert_eq!(app.backend.fetches(), 2);
}

#[test]
fn a_complete_initial_list_is_never_fetched_again() {
    let mut app = shell_app(IrBackend::new(&[FACTORY], true), Some(FACTORY));
    for _ in 0..3 {
        poll(&mut app);
    }
    assert_eq!(app.backend.fetches(), 1);
}
