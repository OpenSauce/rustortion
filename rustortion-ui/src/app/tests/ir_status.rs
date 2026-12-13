//! RL-3h: the IR status on CAB through `SharedApp`, and the one re-fetch of the IR list once
//! the backend can give all of it (SG-14, C-10, LB-5). RL-4d2: the IR folder rescan (N-1).
//! NAM-EMPTY-a: what either rescan says in the status slot (N-3).
//! NAM-EMPTY-b: a models rescan that finds nothing, and the filter after the first models.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::backend::NamCatalog;
use crate::components::ir_cabinet_control::IrStatus;
use crate::components::minimap::{Block, BlockState};
use crate::components::nam_browser::ListMode;
use crate::components::status_slot::Shown;

const FACTORY: &str = "Factory/4x12";
const USER: &str = "User/My Cab";
const GONE: &str = "User/Renamed Cab";

/// A backend whose IR list grows and turns complete, as the plugin's does on activation.
struct IrBackend {
    capabilities: Capabilities,
    complete: Mutex<bool>,
    list: Mutex<Vec<String>>,
    fetches: AtomicUsize,
    /// What the next rescan finds: the list it leaves and whether that list is complete.
    folder: Mutex<Result<(Vec<String>, bool), String>>,
    /// Every `set_ir`, in order.
    loads: Mutex<Vec<String>>,
    /// What a models rescan returns.
    models: Mutex<Result<usize, String>>,
    /// The backend's word on the model catalog; a rescan that works counts it again.
    catalog: Mutex<NamCatalog>,
}

impl IrBackend {
    fn new(list: &[&str], complete: bool) -> Self {
        Self {
            capabilities: Capabilities::plugin(),
            complete: Mutex::new(complete),
            list: Mutex::new(list.iter().map(|&s| s.to_owned()).collect()),
            fetches: AtomicUsize::new(0),
            folder: Mutex::new(Err("no rescan staged".to_owned())),
            loads: Mutex::new(Vec::new()),
            models: Mutex::new(Ok(0)),
            catalog: Mutex::new(NamCatalog::Listed),
        }
    }

    fn catalog_is(&self, catalog: NamCatalog) {
        *self.catalog.lock().unwrap() = catalog;
    }

    fn models_rescan_gives(&self, result: Result<usize, &str>) {
        *self.models.lock().unwrap() = result.map_err(str::to_owned);
    }

    /// The IR folder as the next rescan will list it.
    fn folder_holds(&self, list: &[&str], complete: bool) {
        let list = list.iter().map(|&s| s.to_owned()).collect();
        *self.folder.lock().unwrap() = Ok((list, complete));
    }

    fn folder_fails(&self, error: &str) {
        *self.folder.lock().unwrap() = Err(error.to_owned());
    }

    fn loads(&self) -> Vec<String> {
        self.loads.lock().unwrap().clone()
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
    fn set_ir(&self, path: &str) {
        self.loads.lock().unwrap().push(path.to_owned());
    }
    fn set_ir_bypass(&self, _bypassed: bool) {}
    fn set_ir_gain(&self, _gain: f32) {}
    fn set_input_filter(&self, _filter: &InputFilterConfig) {}
    fn set_pitch_shift(&self, _semitones: i32) {}
    fn set_oversampling(&self, _factor: u32) {}
    fn sample_rate(&self) -> u32 {
        // Known while the list is incomplete: the flag, not the rate, decides here.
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
        let result = self.models.lock().unwrap().clone();
        if let Ok(count) = result {
            self.catalog_is(NamCatalog::of(true, count));
        }
        result
    }
    fn nam_catalog(&self) -> NamCatalog {
        *self.catalog.lock().unwrap()
    }
    fn ir_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    fn rescan_irs(&self) -> Result<usize, String> {
        let (list, complete) = self.folder.lock().unwrap().clone()?;
        let count = list.len();
        *self.list.lock().unwrap() = list;
        *self.complete.lock().unwrap() = complete;
        Ok(count)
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

fn rescan(app: &mut SharedApp<IrBackend>) {
    let _ = app.update(Message::Nam(NamTabMessage::RescanIrs));
}

fn selected(app: &SharedApp<IrBackend>) -> Option<String> {
    app.ir_cabinet_control.get_selected_ir()
}

#[test]
fn a_rescan_lists_the_new_ir_and_keeps_the_selection_and_the_history() {
    let mut app = shell_app(IrBackend::new(&[FACTORY], true), Some(FACTORY));
    let steps = app.history.len();
    app.backend.folder_holds(&[FACTORY, USER], true);
    rescan(&mut app);

    assert_eq!(app.ir_cabinet_control.available_irs(), [FACTORY, USER]);
    // The IRs list on the NAM tab draws its rows from the same names.
    assert_eq!(app.nam_view_context().irs, [FACTORY, USER]);
    assert_eq!(selected(&app).as_deref(), Some(FACTORY));
    assert_eq!(app.ir_cabinet_control.ir_status(), IrStatus::Present);
    assert_eq!(app.history.len(), steps, "a rescan is not an edit");
    assert!(app.backend.loads().is_empty(), "it was playing all along");
}

#[test]
fn a_rescan_never_picks_an_ir_and_takes_the_lists_completeness_from_the_backend() {
    // Empty to non-empty with nothing selected: the initial fetch would pick the first IR here.
    let mut app = shell_app(IrBackend::new(&[], false), None);
    app.backend.folder_holds(&[FACTORY], false);
    rescan(&mut app);
    assert_eq!(app.ir_cabinet_control.available_irs(), [FACTORY]);
    assert_eq!(selected(&app), None);
    assert!(!app.ir_cabinet_control.is_list_complete());

    app.backend.folder_holds(&[FACTORY, USER], true);
    rescan(&mut app);
    assert_eq!(app.ir_cabinet_control.available_irs(), [FACTORY, USER]);
    assert_eq!(selected(&app), None);
    assert!(app.ir_cabinet_control.is_list_complete());
    assert!(app.backend.loads().is_empty());
    assert_eq!(app.ir_cabinet_control.ir_status(), IrStatus::NoneSelected);
}

#[test]
fn a_failed_rescan_leaves_the_list_and_the_selection_as_they_were() {
    let mut app = shell_app(IrBackend::new(&[FACTORY, USER], true), Some(USER));
    app.backend
        .folder_fails("IR folder './impulse_responses' not found");
    rescan(&mut app);
    assert_eq!(app.ir_cabinet_control.available_irs(), [FACTORY, USER]);
    assert_eq!(selected(&app).as_deref(), Some(USER));
    assert!(app.ir_cabinet_control.is_list_complete());
    assert!(app.backend.loads().is_empty());
}

#[test]
fn a_rescan_that_finds_the_missing_ir_loads_it_once() {
    // C1: the load failed while the file was missing, so the engine kept the old cab.
    let mut app = shell_app(IrBackend::new(&[FACTORY], true), Some(GONE));
    assert_eq!(app.ir_cabinet_control.ir_status(), IrStatus::Missing);
    let steps = app.history.len();

    // Still not there: nothing to load.
    app.backend.folder_holds(&[FACTORY, USER], true);
    rescan(&mut app);
    assert_eq!(app.ir_cabinet_control.ir_status(), IrStatus::Missing);
    assert!(app.backend.loads().is_empty());

    app.backend.folder_holds(&[FACTORY, USER, GONE], true);
    rescan(&mut app);
    assert_eq!(app.ir_cabinet_control.ir_status(), IrStatus::Present);
    assert_eq!(warns(&app), None);
    assert_eq!(app.backend.loads(), [GONE]);
    assert_eq!(selected(&app).as_deref(), Some(GONE));

    // Present before and after: it is playing, so it is not loaded again.
    rescan(&mut app);
    assert_eq!(app.backend.loads(), [GONE]);
    assert_eq!(app.history.len(), steps, "a rescan is not an edit");
}

// -- What a rescan says in the status slot (NAM-EMPTY-a, ruling N-3) --------------

/// The slot's line, if one shows.
fn line(app: &SharedApp<IrBackend>) -> Option<(StatusKind, String)> {
    match app.status.shown(app.bar_state())? {
        Shown::Line { kind, text, .. } => Some((kind, text.to_owned())),
        Shown::Hint(_) => None,
    }
}

fn rescan_models(app: &mut SharedApp<IrBackend>) {
    let _ = app.update(Message::Nam(NamTabMessage::Rescan));
}

fn plain_app() -> SharedApp<IrBackend> {
    shell_app(IrBackend::new(&[FACTORY], true), Some(FACTORY))
}

#[test]
fn a_models_rescan_says_how_many_it_found() {
    let mut app = plain_app();
    let steps = app.history.len();
    app.backend.models_rescan_gives(Ok(7));
    rescan_models(&mut app);
    assert_eq!(
        line(&app),
        Some((StatusKind::Info, "Found 7 models".to_owned()))
    );
    assert_eq!(app.history.len(), steps, "a rescan is not an edit");
}

/// NE-21, as the task words it: files that fail to parse make "no .nam files" false.
const NOTHING_LOADED: &str = "No models could be loaded from the models folder.";

#[test]
fn a_models_rescan_that_finds_nothing_says_so() {
    let mut app = plain_app();
    let steps = app.history.len();
    app.backend.models_rescan_gives(Ok(0));
    rescan_models(&mut app);
    assert_eq!(
        line(&app),
        Some((StatusKind::Info, NOTHING_LOADED.to_owned()))
    );
    assert_eq!(app.history.len(), steps, "a rescan is not an edit");
}

fn typed(app: &mut SharedApp<IrBackend>, mode: ListMode, filter: &str) {
    for msg in [
        NamTabMessage::ListModeChosen(mode),
        NamTabMessage::FilterChanged(filter.to_owned()),
    ] {
        let _ = app.update(Message::Nam(msg));
    }
}

/// The Models and the IRs filter text, the open mode left on Models.
fn filters(app: &mut SharedApp<IrBackend>) -> (String, String) {
    let mut read = |mode| {
        let _ = app.update(Message::Nam(NamTabMessage::ListModeChosen(mode)));
        app.nam_browser.filter().to_owned()
    };
    let irs = read(ListMode::Irs);
    (read(ListMode::Models), irs)
}

/// An app with `plexi` typed over the models list and `v30` over the IRs.
fn app_with_filters(catalog: NamCatalog) -> SharedApp<IrBackend> {
    let mut app = plain_app();
    app.backend.catalog_is(catalog);
    typed(&mut app, ListMode::Irs, "v30");
    typed(&mut app, ListMode::Models, "plexi");
    app
}

#[test]
fn the_first_models_clear_the_models_filter_and_only_it() {
    // Text typed over the how-to block would leave the first list blank.
    let mut app = app_with_filters(NamCatalog::Empty);
    app.backend.models_rescan_gives(Ok(3));
    rescan_models(&mut app);
    assert_eq!(app.nam_view_context().catalog, NamCatalog::Listed);
    assert_eq!(filters(&mut app), (String::new(), "v30".to_owned()));

    // The plugin before its first scan: the same, the list was not there either.
    let mut app = app_with_filters(NamCatalog::NotScanned);
    app.backend.models_rescan_gives(Ok(3));
    rescan_models(&mut app);
    assert_eq!(app.nam_view_context().catalog, NamCatalog::Listed);
    assert_eq!(filters(&mut app), (String::new(), "v30".to_owned()));
}

#[test]
fn a_rescan_keeps_the_filter_unless_it_brought_the_first_models() {
    let kept = ("plexi".to_owned(), "v30".to_owned());
    // Listed before and after.
    let mut app = app_with_filters(NamCatalog::Listed);
    app.backend.models_rescan_gives(Ok(3));
    rescan_models(&mut app);
    assert_eq!(filters(&mut app), kept);

    // Still empty, and a rescan that failed.
    let mut app = app_with_filters(NamCatalog::Empty);
    app.backend.models_rescan_gives(Ok(0));
    rescan_models(&mut app);
    assert_eq!(app.nam_view_context().catalog, NamCatalog::Empty);
    assert_eq!(filters(&mut app), kept);
    app.backend.models_rescan_gives(Err("x"));
    rescan_models(&mut app);
    assert_eq!(filters(&mut app), kept);

    // The models went away: the list was showing, so its filter stays.
    let mut app = app_with_filters(NamCatalog::Listed);
    app.backend.models_rescan_gives(Ok(0));
    rescan_models(&mut app);
    assert_eq!(filters(&mut app), kept);
}

/// The NAM tab draws from the backend's word, whatever the process-wide registry holds.
#[test]
fn the_nam_tab_reads_the_catalog_from_the_backend() {
    let app = plain_app();
    for catalog in [
        NamCatalog::NotScanned,
        NamCatalog::Empty,
        NamCatalog::Listed,
    ] {
        app.backend.catalog_is(catalog);
        assert_eq!(app.nam_view_context().catalog, catalog);
    }
}

#[test]
fn a_failed_models_rescan_says_why() {
    let mut app = plain_app();
    app.backend.models_rescan_gives(Err("x"));
    rescan_models(&mut app);
    assert_eq!(
        line(&app),
        Some((
            StatusKind::Error,
            "Could not rescan the models folder: x".to_owned()
        ))
    );
}

/// A failure line is sticky; the rescan that then works must not leave it standing.
#[test]
fn a_rescan_that_works_takes_its_failure_line_down() {
    let mut app = plain_app();
    app.backend.models_rescan_gives(Err("x"));
    rescan_models(&mut app);
    app.backend.models_rescan_gives(Ok(7));
    rescan_models(&mut app);
    assert_eq!(
        line(&app),
        Some((StatusKind::Info, "Found 7 models".to_owned()))
    );

    // Finding nothing also worked: its own line stands where the failure was.
    app.backend.models_rescan_gives(Err("x"));
    rescan_models(&mut app);
    app.backend.models_rescan_gives(Ok(0));
    rescan_models(&mut app);
    assert_eq!(
        line(&app),
        Some((StatusKind::Info, NOTHING_LOADED.to_owned()))
    );
}

#[test]
fn an_ir_rescan_says_how_many_it_found() {
    let mut app = plain_app();
    app.backend.folder_holds(&[FACTORY, USER, GONE], true);
    rescan(&mut app);
    assert_eq!(
        line(&app),
        Some((StatusKind::Info, "Found 3 IRs".to_owned()))
    );
}

#[test]
fn an_ir_rescan_that_finds_nothing_says_nothing() {
    let mut app = plain_app();
    app.backend.folder_holds(&[], true);
    rescan(&mut app);
    assert!(app.ir_cabinet_control.available_irs().is_empty());
    assert_eq!(line(&app), None);
}

#[test]
fn a_failed_ir_rescan_says_why() {
    let mut app = plain_app();
    app.backend.folder_fails("x");
    rescan(&mut app);
    assert_eq!(
        line(&app),
        Some((
            StatusKind::Error,
            "Could not rescan the IR folder: x".to_owned()
        ))
    );
}

#[test]
fn a_rescans_found_line_never_covers_a_showing_warning() {
    // SS-3: info stays under a warning or error until that one is dismissed.
    let warning = || Some((StatusKind::Warning, "Output is clipping".to_owned()));
    let mut app = plain_app();
    app.status
        .report(StatusKind::Warning, "Output is clipping", None);

    app.backend.models_rescan_gives(Ok(7));
    rescan_models(&mut app);
    assert_eq!(line(&app), warning());

    app.backend.folder_holds(&[FACTORY, USER], true);
    rescan(&mut app);
    assert_eq!(line(&app), warning());

    // A failure is an error, which does replace it.
    app.backend.models_rescan_gives(Err("x"));
    rescan_models(&mut app);
    assert_eq!(line(&app).map(|(kind, _)| kind), Some(StatusKind::Error));
}
