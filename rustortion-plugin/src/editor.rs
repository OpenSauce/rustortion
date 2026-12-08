use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nice_plug::context::gui::GuiContext;
use nice_plug::editor::ResizeHint;
use nice_plug::editor::dpi::LogicalSize;
use nice_plug_iced::iced::futures::channel::oneshot;
use nice_plug_iced::iced::{self, PollSubNotifier, Subscription, Task, Theme};
use nice_plug_iced::{
    IcedEditorState, IcedNiceContext, IcedNiceSettings, PersistentState, application,
    create_iced_editor,
};

use crate::SharedState;
use crate::backend::{PluginBackend, gains_match};
use crate::host_state::shown_ref;
use crate::params::RustortionParams;
use crate::window_editor::{AtLeast, HostRoute, WindowScale, ZoomEditor, system_scale};

use rustortion_core::preset::{
    FACTORY_MANIFEST, InputFilterConfig, MigrationReport, Preset, PresetLibrary, PresetList,
    PresetRef, SeedReport, Source,
};
use rustortion_ui::app::{SharedApp, UpdateResult};
use rustortion_ui::backend::ParamBackend;
use rustortion_ui::components::ir_cabinet_control::IrCabinetControl;
use rustortion_ui::components::nam_browser::NamBrowser;
use rustortion_ui::components::peak_meter::PeakMeterDisplay;
use rustortion_ui::components::pitch_shift_control::PitchShiftControl;
use rustortion_ui::font::{EMBEDDED_FONT, EMBEDDED_FONT_BYTES, ICON_FONT_BYTES};
use rustortion_ui::handlers::hotkey::HotkeyHandler;
use rustortion_ui::handlers::preset::{PresetHandler, report_preset_setup};
use rustortion_ui::handlers::preset_io::PresetIo;
use rustortion_ui::history::{HistoryHandle, HistoryMark, UNDO_LINE};
use rustortion_ui::hotkey::HotkeySettings;
use rustortion_ui::i18n::Language;
use rustortion_ui::messages::{Message, PresetMessage, StoreOp};
use rustortion_ui::tabs::Tab;
use rustortion_ui::theme::ColorTheme;
use rustortion_ui::zoom::{UiZoom, ZoomState};

/// Initial and minimum editor size in logical pixels; the host may resize larger.
pub const EDITOR_SIZE: LogicalSize<f32> = LogicalSize::new(900.0, 700.0);

/// Sizes closer than this (logical px) count as the same size.
const SIZE_TOLERANCE: f32 = 0.5;

/// Window size and scale shared by every editor this plugin instance opens.
pub fn editor_state() -> Arc<IcedEditorState> {
    IcedEditorState::from_size(EDITOR_SIZE, 1.0)
}

/// Largest logical side we restore to, so a stale or hand-edited state can't request a huge window.
const MAX_EDITOR_SIDE: f32 = 8192.0;

/// `size` held within `EDITOR_SIZE..=MAX_EDITOR_SIDE`; a non-finite side falls back to the minimum.
fn clamp_editor_size((width, height): (f32, f32)) -> (f32, f32) {
    let side = |v: f32, min: f32| {
        if v.is_finite() {
            v.clamp(min, MAX_EDITOR_SIDE)
        } else {
            min
        }
    };
    (
        side(width, EDITOR_SIZE.width),
        side(height, EDITOR_SIZE.height),
    )
}

/// The editor size the instance saved (layout px), clamped; the default when none is saved.
pub fn saved_editor_size(params: &RustortionParams) -> (f32, f32) {
    let saved = params.editor_size.lock().ok().and_then(|s| *s);
    clamp_editor_size(saved.unwrap_or((EDITOR_SIZE.width, EDITOR_SIZE.height)))
}

fn sizes_differ(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.0 - b.0).abs() > SIZE_TOLERANCE || (a.1 - b.1).abs() > SIZE_TOLERANCE
}

/// The size to persist after a resize, or `None` if `stored` already holds it.
fn size_to_store(current: (f32, f32), stored: Option<(f32, f32)>) -> Option<(f32, f32)> {
    let current = clamp_editor_size(current);
    let stored = stored.unwrap_or((EDITOR_SIZE.width, EDITOR_SIZE.height));
    sizes_differ(current, stored).then_some(current)
}

/// The size to ask the host for on open, if the saved one differs from the window's.
fn resize_request(saved: Option<(f32, f32)>, current: (f32, f32)) -> Option<(f32, f32)> {
    let saved = clamp_editor_size(saved?);
    sizes_differ(saved, current).then_some(saved)
}

/// Sizes a handshake can produce, which are not the user's: the open's (the window's size at boot,
/// the size boot requested) or a zoom pick's (see [`zoom_pick`]).
#[derive(Debug, Clone, Copy, PartialEq)]
struct RestorePhase {
    boot: (f32, f32),
    requested: Option<(f32, f32)>,
    /// A pick's keep-layout size, when our own request went out after it.
    kept: Option<(f32, f32)>,
    /// A pick's one re-ask, still owed (review R1): the synthetic `Resized`'s layout, unclamped.
    reassert: Option<(f32, f32)>,
}

impl RestorePhase {
    fn new(boot: (f32, f32), requested: Option<(f32, f32)>) -> Self {
        Self {
            boot: clamp_editor_size(boot),
            requested: requested.map(clamp_editor_size),
            kept: None,
            reassert: None,
        }
    }
}

/// Like `size_to_store`, but ignores handshake sizes until the first other size (a user drag) ends `phase`.
/// A host refusal reverts to the boot size, so reaching the requested size must not end it.
fn store_after_resize(
    current: (f32, f32),
    stored: Option<(f32, f32)>,
    phase: &mut Option<RestorePhase>,
) -> Option<(f32, f32)> {
    if let Some(p) = *phase {
        let clamped = clamp_editor_size(current);
        let at = |size: Option<(f32, f32)>| size.is_some_and(|s| !sizes_differ(clamped, s));
        if at(Some(p.boot)) || at(p.requested) || at(p.kept) {
            return None;
        }
        *phase = None;
    }
    size_to_store(current, stored)
}

/// What a zoom pick asks of the window, beside the fork's own request for `layout` × `after`
/// (`iced_baseview` PATCHES.md #2, drained before ours).
#[derive(Debug, Clone, Copy, PartialEq)]
struct ZoomPick {
    /// Ours: the editor size, only when the layout has drifted from it (a clipped or refused frame).
    request: Option<(f32, f32)>,
    phase: RestorePhase,
}

/// A pick from zoom `before` (the one drawn) to `after`. `layout` is the window's layout at
/// `before`: `update` reads it before `synchronize` applies `after` (review R9).
fn zoom_pick(saved: Option<(f32, f32)>, layout: (f32, f32), before: f32, after: f32) -> ZoomPick {
    let target = clamp_editor_size(saved.unwrap_or((EDITOR_SIZE.width, EDITOR_SIZE.height)));
    let request = sizes_differ(layout, target).then_some(target);
    // The fork redraws the same frame at `after` (and a refusal reverts to it): layout × before ÷ after.
    let ratio = before / after;
    let synthetic = (layout.0 * ratio, layout.1 * ratio);
    ZoomPick {
        request,
        phase: RestorePhase {
            boot: clamp_editor_size(synthetic),
            requested: Some(target),
            kept: request.map(|_| clamp_editor_size(layout)),
            reassert: request.map(|_| synthetic),
        },
    }
}

/// Review R1: X11 drops our request when it equals the frame the window still has, so the fork's
/// keep-layout size wins. The first resize after the synthetic one, if it lands there and not on
/// `requested`, asks `requested` once more; any other first resize just ends the debt.
fn reassert_after_resize(
    current: (f32, f32),
    phase: &mut Option<RestorePhase>,
) -> Option<(f32, f32)> {
    let p = phase.as_mut()?;
    let synthetic = p.reassert?;
    if !sizes_differ(current, synthetic) {
        return None;
    }
    p.reassert = None;
    let (kept, requested) = (p.kept?, p.requested?);
    let at_kept = !sizes_differ(clamp_editor_size(current), kept);
    (at_kept && sizes_differ(current, requested)).then_some(requested)
}

/// A size in layout px.
type Layout = (f32, f32);

/// A `Resized` at `current`: the size to store, and a pick's one re-ask if it is owed. Nothing
/// else in the plugin answers a resize with a resize (review R8).
fn resize_outcome(
    current: Layout,
    stored: Option<Layout>,
    phase: &mut Option<RestorePhase>,
) -> (Option<Layout>, Option<Layout>) {
    let reassert = reassert_after_resize(current, phase);
    (store_after_resize(current, stored, phase), reassert)
}

/// Inter as the default font plus the icon font, matching the standalone.
fn iced_settings() -> iced::Settings {
    iced::Settings {
        fonts: vec![EMBEDDED_FONT_BYTES.into(), ICON_FONT_BYTES.into()],
        default_font: EMBEDDED_FONT,
        default_text_size: rustortion_ui::theme::TYPE_BODY.into(),
        ..iced::Settings::default()
    }
}

/// What the editor needs from the plugin, handed to every window it opens.
struct EditorFlags {
    params: Arc<RustortionParams>,
    shared_state: Arc<SharedState>,
}

pub fn create(
    params: Arc<RustortionParams>,
    shared_state: Arc<SharedState>,
    editor_state: Arc<IcedEditorState>,
    notifier: PollSubNotifier,
) -> Option<ZoomEditor> {
    // The derived default poll interval is zero, not the documented 1/64 s.
    // The baseview minimum stays beside the wrapper's live one (RL-3k-b review R2).
    let settings = IcedNiceSettings::new()
        .with_tile("Rustortion")
        .with_poll_interval(Duration::from_secs_f64(1.0 / 64.0))
        .with_resize_hint(ResizeHint::resizable().with_min_logical_size(EDITOR_SIZE));
    let scale = Arc::new(WindowScale::default());
    let window_scale = Arc::clone(&scale);
    let route = Arc::new(HostRoute::for_this_process());
    let window_route = Arc::clone(&route);
    let wrapper_params = Arc::clone(&params);

    let inner = create_iced_editor(
        Arc::clone(&editor_state),
        EditorFlags {
            params,
            shared_state,
        },
        notifier,
        settings,
        move |flags, ctx| {
            // The window thread reports its scale where nice-plug-iced syncs its own: at
            // open and after each resize.
            report_scale(&window_scale, &ctx, ctx.user_scale_factor());
            let scale = Arc::clone(&window_scale);
            let route = Arc::clone(&window_route);
            let pick_route = Arc::clone(&route);
            let update_and_report = move |app: &mut PluginApp, message: EditorMessage| {
                let resized = matches!(message, EditorMessage::WindowResized);
                let before = app.shared.zoom.chosen;
                let task = update(app, message);
                if app.shared.zoom.chosen != before {
                    ask_host(&pick_route, app);
                }
                if resized {
                    report_scale(&scale, &app.ctx, app.drawn_zoom.get());
                }
                task
            };
            let boot_and_ask = move |flags: PersistentState<EditorFlags>, ctx: IcedNiceContext| {
                let (app, task) = boot(flags, ctx);
                ask_host(&route, &app);
                (app, task)
            };
            Ok(
                application(flags, ctx, boot_and_ask, update_and_report, view)
                    .settings(iced_settings())
                    .theme(theme)
                    .subscription(subscription)
                    .scale_factor(zoom_factor)
                    .run(),
            )
        },
    )?;
    Some(ZoomEditor::new(
        inner,
        editor_state,
        wrapper_params,
        scale,
        route,
    ))
}

/// Ardour's socket swallows the window's own resizes (the open restore, a zoom pick's), so the host
/// is asked for `requested` × the zoom too (RL-3k-b review R3); a no-op in every other host.
fn ask_host(route: &HostRoute, app: &PluginApp) {
    if let Some((width, height)) = app.restore.and_then(|phase| phase.requested) {
        // The system scale, not the window's: a pick changes the zoom before the window does.
        let system = f64::from(system_scale(
            app.ctx.window_size().scale_factor,
            app.drawn_zoom.get(),
        ));
        route.ask_layout(
            LogicalSize::new(width, height),
            app.ctx.user_scale_factor(),
            system,
        );
    }
}

/// The system scale baseview draws at, for the host thread's `size` and `adjust_size`. `zoom` is
/// the one the window's scale was made with: the program's last returned (b1 review N2).
fn report_scale(scale: &WindowScale, ctx: &IcedNiceContext, zoom: f32) {
    scale.report(ctx.window_size().scale_factor, zoom);
}

/// The program's zoom (`iced_baseview` reads it at open and in each `synchronize`), noted as drawn.
fn zoom_factor(app: &PluginApp) -> f32 {
    let zoom = app.shared.zoom.chosen.factor();
    app.drawn_zoom.set(zoom);
    zoom
}

#[derive(Debug, Clone)]
enum EditorMessage {
    Ui(Message),
    WindowResized,
    /// The plugin may have changed what plays; see [`host_sync`].
    HostSync,
    /// The bootstrap thread is done; see [`presets_ready`].
    PresetsReady(ReadyMessage),
}

struct PluginApp {
    shared: SharedApp<PluginBackend>,
    params: Arc<RustortionParams>,
    ctx: IcedNiceContext,
    restore: Option<RestorePhase>,
    /// The zoom the program last returned, which the window's scale is made with.
    drawn_zoom: Cell<f32>,
    presets: WorkerGuard,
    /// Held for its drop.
    _tuner: TunerGuard,
}

/// Turns the tuner off when its window goes, so a closed editor never leaves the plugin muted.
pub struct TunerGuard {
    shared: Arc<SharedState>,
    generation: u64,
}

impl TunerGuard {
    /// A new window: its sheet opens closed, so the tuner starts off.
    pub fn open(shared: &Arc<SharedState>) -> Self {
        Self {
            shared: shared.clone(),
            generation: shared.open_editor_tuner(),
        }
    }
}

impl Drop for TunerGuard {
    fn drop(&mut self) {
        self.shared.close_editor_tuner(self.generation);
    }
}

// -- The preset folder: bootstrap, worker lifetime (PS-5b2) --------------------------

/// How long the last drop of a plugin's shared state waits for a bootstrap still seeding
/// (C3): the seed's lock wait plus its I/O.
pub const PRESET_THREAD_LIMIT: Duration = Duration::from_secs(5);

/// Why the folder list never arrived, for `status_seed_failed`.
const NO_FOLDER: &str = "no configuration folder";
const NO_BOOTSTRAP: &str = "the preset thread could not start";

/// What the bootstrap thread hands the editor: its own worker and that worker's first list.
/// The worker is guarded, so a `Ready` dropped on any path (the editor gone before or after
/// delivery) shuts it down and joins it.
pub struct Ready {
    worker: WorkerGuard,
    pub list: Arc<PresetList>,
    /// The seed pass's `status_seed_failed` reason, if it has one.
    pub seed_failure: Option<String>,
}

#[cfg(test)]
impl Ready {
    /// The worker, while this answer holds it (a test's probe).
    pub const fn io(&self) -> Option<&PresetIo> {
        self.worker.io.as_ref()
    }
}

/// The bootstrap's answer; `Err` keeps the embedded read-only list.
pub type ReadyResult = Result<Ready, String>;

/// [`ReadyResult`] as a `Clone + Debug` message; taken once.
#[derive(Clone)]
pub struct ReadyMessage(Arc<Mutex<Option<ReadyResult>>>);

impl std::fmt::Debug for ReadyMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReadyMessage")
    }
}

impl ReadyMessage {
    pub(crate) fn new(ready: ReadyResult) -> Self {
        Self(Arc::new(Mutex::new(Some(ready))))
    }

    fn take(&self) -> Option<ReadyResult> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// Bootstrap threads an editor started, joined by the last drop of the plugin's shared state.
/// A bootstrap whose editor is gone shuts its worker down itself, so this joins both.
#[derive(Default)]
pub struct PresetThreads {
    bootstraps: Vec<JoinHandle<()>>,
}

impl PresetThreads {
    /// Join the bootstraps that have finished.
    fn prune(&mut self) {
        let (done, running): (Vec<_>, Vec<_>) = std::mem::take(&mut self.bootstraps)
            .into_iter()
            .partition(JoinHandle::is_finished);
        self.bootstraps = running;
        for handle in done {
            if handle.join().is_err() {
                log::warn!("The preset bootstrap thread panicked");
            }
        }
    }

    /// Wait up to `limit` for every thread to finish. True if all did.
    pub fn join(&mut self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            self.prune();
            if self.bootstraps.is_empty() {
                return true;
            }
            if Instant::now() >= deadline {
                log::warn!("Preset threads still running after {limit:?}; left detached");
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl SharedState {
    pub(crate) fn preset_threads(&self) -> std::sync::MutexGuard<'_, PresetThreads> {
        self.preset_threads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The open editor's handle on its worker. Dropped with the editor, it shuts the worker
/// down: a write in flight finishes, then the thread is joined (C3).
#[derive(Default)]
pub struct WorkerGuard {
    io: Option<PresetIo>,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        if let Some(io) = self.io.take() {
            io.shutdown();
        }
    }
}

/// Seed the folder, open it and start its worker on a `preset-bootstrap` thread, never the
/// GUI or audio thread; the answer arrives on the returned channel.
pub fn spawn_bootstrap(
    shared: &Arc<SharedState>,
    seed: impl FnOnce(&Path) -> SeedReport + Send + 'static,
) -> oneshot::Receiver<ReadyResult> {
    let (tx, rx) = oneshot::channel();
    let Some(dir) = shared.preset_dir().map(Path::to_path_buf) else {
        let _ = tx.send(Err(NO_FOLDER.to_owned()));
        return rx;
    };
    let spawned = std::thread::Builder::new()
        .name("preset-bootstrap".into())
        .spawn(move || {
            // The editor is gone: the returned `Ready` shuts its worker down here, so joining
            // this thread joins both.
            let _ = tx.send(bootstrap(&dir, seed));
        });
    match spawned {
        Ok(handle) => {
            let mut threads = shared.preset_threads();
            threads.prune();
            threads.bootstraps.push(handle);
        }
        // The sender dropped with the closure, so the editor reads `Canceled`.
        Err(e) => log::error!("Failed to start the preset bootstrap thread: {e}"),
    }
    rx
}

fn bootstrap(dir: &Path, seed: impl FnOnce(&Path) -> SeedReport) -> ReadyResult {
    let report = seed(dir);
    let library = PresetLibrary::open(dir).map_err(|e| format!("{e:#}"))?;
    let list = library.list();
    Ok(Ready {
        worker: WorkerGuard {
            io: Some(PresetIo::spawn(library)),
        },
        list,
        seed_failure: report.failure().map(str::to_owned),
    })
}

/// The bootstrap channel's answer; a thread that never started reads as `Canceled`.
fn ready_result(answer: Result<ReadyResult, oneshot::Canceled>) -> ReadyResult {
    answer.unwrap_or_else(|_| Err(NO_BOOTSTRAP.to_owned()))
}

/// Set once this process has shown `status_seed_failed` (m6).
static SEED_FAILURE_SHOWN: AtomicBool = AtomicBool::new(false);

/// The selected preset as the restore rules show it, from the persisted state now.
fn shown_target(params: &RustortionParams, shared: &SharedState) -> Option<PresetRef> {
    let (identity, chained, fresh) = params.chain_state.identity();
    shown_ref(
        identity.as_ref().map(|(r, i)| (r, *i)),
        chained,
        fresh,
        params.preset_idx.value(),
        shared.embedded(),
    )
}

/// Swap the interim list for the folder's: the worker's list, the restored preset shown
/// (C8: read now), management on. Nothing goes to the engine or the host.
pub fn presets_ready(
    app: &mut SharedApp<PluginBackend>,
    guard: &mut WorkerGuard,
    ready: ReadyResult,
    failure_shown: &AtomicBool,
) {
    let failure = match ready {
        Ok(Ready {
            worker,
            list,
            seed_failure,
        }) => {
            // The editor's guard takes the worker over; it shuts down when the editor closes.
            *guard = worker;
            let Some(io) = guard.io.clone() else {
                return;
            };
            let params = app.backend.params().clone();
            let target = shown_target(&params, app.backend.shared_state());
            app.preset_handler = PresetHandler::shared(io, list, target.clone());
            if let Some(target) = &target {
                app.preset_handler.show_selected(target);
            }
            // C1: interim steps hold the embedded list's refs and baselines; earlier
            // windows' steps stay (RL-3d3).
            if app.backend.shared_state().drop_interim_steps() {
                app.status.withdraw(UNDO_LINE);
            }
            app.backend.set_manages_presets(true);
            app.refresh_edited();
            seed_failure
        }
        Err(why) => Some(why),
    };
    if let Some(why) = failure
        && !failure_shown.swap(true, Ordering::AcqRel)
    {
        report_preset_setup(&mut app.status, &MigrationReport::default(), Some(&why));
    }
}

// -- Undo history (RL-3d3) ---------------------------------------------------------

/// The instance's undo history, shared by every editor window it opens (UN-5).
#[derive(Default)]
pub struct InstanceHistory {
    handle: HistoryHandle,
    marks: Mutex<HistoryMarks>,
}

/// What the instance history's steps came after.
#[derive(Default)]
pub struct HistoryMarks {
    /// `ChainView::replaced` when the steps began (UN-8).
    replaced: (u64, u64),
    /// Where the earliest window still without the folder's list began: its steps hold the
    /// embedded list's refs (C1).
    interim: Option<HistoryMark>,
}

impl SharedState {
    /// The history's marks lock, which every `SharedState` path to the history takes.
    pub(crate) fn lock_undo(&self) -> std::sync::MutexGuard<'_, HistoryMarks> {
        self.undo
            .marks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// A window opens on the instance's history (UN-5). Its steps count as interim until its
    /// folder list arrives. The lock is not for the handle (an `Arc`): it makes this the only
    /// path to it, so a test holding the lock shows the audio thread never gets here.
    fn open_undo_history(&self) -> HistoryHandle {
        let mut marks = self.lock_undo();
        let handle = self.undo.handle.clone();
        marks.interim.get_or_insert_with(|| handle.mark());
        drop(marks);
        handle
    }

    /// The folder's list arrived: the interim steps of this window and of any earlier one
    /// closed before its list go (C1). True if any did.
    fn drop_interim_steps(&self) -> bool {
        let mut marks = self.lock_undo();
        let dropped = marks
            .interim
            .take()
            .is_some_and(|mark| self.undo.handle.drop_since(mark));
        drop(marks);
        dropped
    }

    /// Empty the history if `replaced` (read with the chain the editor now shows) says the
    /// host loaded a state or picked a preset since its steps began (UN-8). True if it did.
    fn follow_host_replacements(&self, replaced: (u64, u64)) -> bool {
        let mut marks = self.lock_undo();
        if marks.replaced == replaced {
            return false;
        }
        marks.replaced = replaced;
        // Under the lock, so a second follower never sees the new counts first.
        self.undo.handle.clear();
        drop(marks);
        true
    }
}

// -- Capture (PS-5b §2) ------------------------------------------------------------

/// When a message's update may capture.
enum Trigger {
    Never,
    /// A save that wrote this ref.
    Saved(PresetRef),
    /// Whenever the selection moves; `reply` marks a store reply, whose C5 re-point is not one.
    Moves {
        reply: bool,
    },
}

impl Trigger {
    fn of(message: &Message) -> Self {
        let Message::Preset(msg) = message else {
            return Self::Moves { reply: false };
        };
        match msg {
            PresetMessage::Poll | PresetMessage::BusyTick => Self::Never,
            PresetMessage::Stored(outcome) => match (&outcome.op, &outcome.result) {
                (StoreOp::Poll, _) => Self::Never,
                (StoreOp::Save { preset, .. }, Ok(_)) => {
                    Self::Saved(PresetRef::user(preset.name.clone()))
                }
                _ => Self::Moves { reply: true },
            },
            _ => Self::Moves { reply: false },
        }
    }
}

/// A list reply moving a `Factory` selection to the user file of its name (C5).
fn is_repoint(before: Option<&PresetRef>, after: Option<&PresetRef>) -> bool {
    matches!((before, after), (Some(b), Some(a))
        if b.source == Source::Factory && a.source == Source::User && a.name == b.name)
}

/// `app.update`, then a capture when the selection moved (a pick, delete-next, undo or redo)
/// or a save wrote the selected preset. Polls, ticks and C5 re-points capture nothing.
pub fn apply_ui(app: &mut SharedApp<PluginBackend>, message: Message) -> UpdateResult {
    let trigger = Trigger::of(&message);
    let before = app.preset_handler.selected_ref().cloned();
    let result = app.update(message);
    let after = app.preset_handler.selected_ref();
    let moved = after != before.as_ref();
    let capture = match trigger {
        Trigger::Never => false,
        Trigger::Saved(written) => after == Some(&written) || moved,
        Trigger::Moves { reply } => moved && !(reply && is_repoint(before.as_ref(), after)),
    };
    if capture
        && capture_selected(app)
        && let Some(selected) = app.preset_handler.selected_ref()
    {
        // DEF-1: the next fresh insert starts here.
        app.backend.shared_state().remember_preset(&selected.name);
    }
    result
}

/// Record the selected preset and write its host number (PS-5b §1). On the embedded
/// read-only list a manifest name is its `Factory` entry at its manifest position.
/// True if recorded (a stale editor's capture is refused).
fn capture_selected(app: &SharedApp<PluginBackend>) -> bool {
    let Some(selected) = app.preset_handler.selected_ref().cloned() else {
        return false;
    };
    let embedded = app.backend.shared_state().embedded();
    let local = !app.backend.capabilities().has_preset_management;
    let manifest = embedded
        .entries()
        .iter()
        .find(|e| e.preset.name == selected.name);
    let (preset_ref, preset, number) = match manifest {
        Some(entry) if local => (
            entry.preset_ref.clone(),
            entry.preset.clone(),
            embedded
                .host_index(&entry.preset_ref)
                .and_then(|i| i32::try_from(i).ok()),
        ),
        _ => {
            // A selection the list lost (an undo to it): the rig is what it holds.
            let preset = app
                .preset_handler
                .get_selected_preset()
                .unwrap_or_else(|| Preset {
                    name: selected.name.clone(),
                    ..app.rig_preset()
                });
            let listed = app.preset_handler.get_available_presets();
            let number = if local {
                None
            } else {
                embedded.host_number(&selected.name, listed.iter().map(String::as_str))
            };
            (selected, preset, number)
        }
    };
    app.backend.capture_preset(preset_ref, preset, number)
}

fn boot(
    flags: PersistentState<EditorFlags>,
    ctx: IcedNiceContext,
) -> (PluginApp, Task<EditorMessage>) {
    // Release the shared slot at once so a later spawn never finds it taken.
    let params = flags.params.clone();
    let shared_state = flags.shared_state.clone();
    drop(flags);

    // Host frame size comes from this state, so sync it to the real scale first.
    ctx.sync_window_size();

    // First open after a project load: the shared state still holds the default size.
    let saved_size = params.editor_size.lock().ok().and_then(|s| *s);
    let boot_size = logical_window_size(&ctx);
    let requested = resize_request(saved_size, boot_size);
    if let Some((width, height)) = requested {
        ctx.request_window_resize(LogicalSize::new(width, height));
    }
    let restore = Some(RestorePhase::new(boot_size, requested));

    // Here, not in `startup`, which tests call: they must not read the real `user.json`.
    apply_user_language(
        rustortion_ui::user_settings::user_file().as_deref(),
        rustortion_ui::i18n::set_language,
    );
    let tuner = TunerGuard::open(&shared_state);
    let shared = startup(&params, &shared_state, ctx.nice_context.clone());
    // One library and worker per open editor, so its poll sees other windows' saves.
    let ready = spawn_bootstrap(&shared_state, |dir| {
        rustortion_core::preset::seed(dir, FACTORY_MANIFEST)
    });

    let drawn_zoom = Cell::new(ctx.user_scale_factor());
    (
        PluginApp {
            shared,
            params,
            ctx,
            restore,
            drawn_zoom,
            presets: WorkerGuard::default(),
            _tuner: tuner,
        },
        Task::perform(ready, |answer| {
            EditorMessage::PresetsReady(ReadyMessage::new(ready_result(answer)))
        }),
    )
}

/// Hands `user.json`'s language to `set`; a missing, empty or unreadable file leaves it as is.
/// Never writes; the plugin never reads `settings.json`.
pub fn apply_user_language(path: Option<&Path>, set: impl FnOnce(Language)) {
    let Some(path) = path else { return };
    match rustortion_ui::user_settings::load_language_from(path) {
        Ok(Some(language)) => set(language),
        Ok(None) => {}
        Err(e) => log::warn!("Keeping the current language: {e}"),
    }
}

/// The editor's state, seeded from what the plugin already applied.
///
/// Opening the editor sends nothing to the engine or the host: a preset replay here
/// would rebuild the chain while it plays and overwrite host-set params.
pub fn startup(
    params: &Arc<RustortionParams>,
    shared_state: &Arc<SharedState>,
    gui_context: GuiContext,
) -> SharedApp<PluginBackend> {
    // NOTE: no engine state is captured here — not the engine handle, not
    // the IR loader, not the sample rate. All three are owned by the engine,
    // all three are replaced by a `deactivate()`/`activate()` cycle, and
    // this window outlives that cycle. `PluginBackend` resolves each of them
    // from `SharedState` per call instead; `host_sync` follows later changes.

    // Opened before the first activation: the fresh pick is made and recorded here (DEF-1).
    crate::ensure_fresh_pick(params, shared_state);

    // The chain, current preset and revision in one read, then the preset index: a load
    // landing in between moves the counters, and the next sync catches it.
    let generation = params.chain_state.generation();
    let view = params.chain_state.snapshot();
    let restored_preset_idx = params.preset_idx.value();
    // A host load or pick while no window was open empties the history; read with the chain
    // this window shows, so a later one is followed by `host_sync`.
    shared_state.follow_host_replacements(view.replaced);

    // Read the live IR parameters. These are what `process()` actually runs on —
    // the host restores them with the project and may have automated them — so
    // they, not a default, are what the freshly-opened editor has to agree with.
    let ir_bypassed = params.ir_bypass.value();
    let ir_gain = params.ir_gain.value();

    let backend = PluginBackend::new(params.clone(), gui_context, shared_state.clone());

    // Before the list, so a list taken after "complete" is at least as full (C-10).
    let ir_list_complete = backend.ir_list_complete();
    let available_irs = backend.get_available_irs();

    let presets = shared_state.embedded();

    // Seeded from the params rather than `default()`: the NAM tab renders the IR
    // state as a coloured verdict about the signal chain, so a stale `false` here
    // means reopening a project with the IR bypassed shows a warning that the
    // audio contradicts — and the button offered to fix it would write the value
    // the parameter already held.
    let mut ir_cabinet = IrCabinetControl::new(ir_bypassed, ir_gain);
    ir_cabinet.set_available_irs(available_irs, ir_list_complete);

    // The preset the restore rules say plays (chainless) or was picked (chained). With
    // none, the handler keeps its first entry selected.
    let shown = view.shown_preset(restored_preset_idx, presets);

    // Show the IR the engine is running. `set_available_irs` picked the first one.
    let preset_ir = shown.as_ref().and_then(|c| c.preset.ir_name.clone());
    let selected_ir = params.saved_ir_or(preset_ir);
    let cab_off_preset = selected_ir.is_none()
        && shown
            .as_ref()
            .is_some_and(|c| c.preset.ir_enabled == Some(false));
    ir_cabinet.set_selected_ir(selected_ir);

    // DEF-1: a fresh insert on a preset that ships with the cab off (NAM Starter) turns the
    // switch off as a GUI pick does. First window only, so a cab turned back on stays on.
    if shared_state.first_editor_window() && view.fresh && cab_off_preset && !ir_bypassed {
        backend.set_ir_bypass(true);
        ir_cabinet.set_bypassed(true);
    }

    // Until the folder is read: the embedded list, read-only, plus the shown preset if it
    // is not among them, so the right name shows from the first frame.
    let mut interim = presets.display_presets();
    if let Some(current) = shown
        .as_ref()
        .filter(|c| interim.iter().all(|p| p.name != c.preset_ref.name))
    {
        interim.push(Preset {
            name: current.preset_ref.name.clone(),
            ..current.preset.clone()
        });
        interim.sort_by(|a, b| a.name.cmp(&b.name));
    }
    let mut preset_handler = PresetHandler::new_from_presets(interim);
    // Selected for display only; a pick would load it again.
    if let Some(current) = &shown {
        preset_handler.show_selected(&current.preset_ref);
    }

    let revision = view.revision;
    let stages = view
        .stages
        .or_else(|| shown.map(|c| c.preset.stages))
        .unwrap_or_default();

    // What the engine was last sent; the params differ on a chainless instance,
    // which plays the preset's pitch and filters.
    let pitch = shared_state
        .applied_pitch()
        .unwrap_or_else(|| params.pitch_shift.value());
    let input_filters = shared_state
        .applied_filters()
        .unwrap_or_else(|| params.input_filters());

    let oversampling_factor = backend.oversampling_factor();
    backend.adopt_view(generation, revision);
    SharedApp {
        backend,
        collapsed_stages: vec![false; stages.len()],
        stages,
        dirty_params: HashMap::new(),
        active_tab: params
            .active_tab
            .lock()
            .map_or_else(|_| Tab::default(), |t| *t),
        ir_cabinet_control: ir_cabinet,
        pitch_shift_control: PitchShiftControl::new(pitch),
        preset_handler,
        peak_meter_display: PeakMeterDisplay::default(),
        hotkey_handler: HotkeyHandler::new(HotkeySettings::default()),
        input_filter_config: input_filters,
        oversampling_factor,
        recording: None,
        nam_browser: NamBrowser::default(),
        theme: params
            .color_theme
            .lock()
            .map_or(ColorTheme::DEFAULT, |t| *t),
        show_settings: false,
        tuner: rustortion_ui::components::dialogs::tuner::TunerSheet::default(),
        status: rustortion_ui::components::status_slot::StatusSlot::default(),
        gate_meters: rustortion_ui::app::gate_meters::GateMeters::default(),
        history: shared_state.open_undo_history(),
        // The wrapper's `spawn` opened the window at this zoom (C10).
        zoom: ZoomState::new(
            params
                .ui_zoom
                .lock()
                .map_or_else(|_| UiZoom::default(), |z| *z),
        ),
    }
}

/// Input filters equal up to the host's cutoff rounding.
fn filters_match(a: &InputFilterConfig, b: &InputFilterConfig) -> bool {
    a.hp_enabled == b.hp_enabled
        && a.lp_enabled == b.lp_enabled
        && (a.hp_cutoff - b.hp_cutoff).abs() < 0.01
        && (a.lp_cutoff - b.lp_cutoff).abs() < 0.01
}

/// Bring an open editor in line with what the plugin plays, telling the plugin nothing.
///
/// Cheap and idempotent: the chain is re-read only when its counters moved, and each
/// control only when its value differs. A host param the GUI just wrote is left alone
/// until the host echoes it (or [`crate::backend::PENDING_WRITE_TIMEOUT`] passes).
pub fn host_sync(app: &mut SharedApp<PluginBackend>, now: Instant) {
    let params = app.backend.params().clone();
    let shared = app.backend.shared_state().clone();
    let generation = params.chain_state.generation();
    if app
        .backend
        .view_is_stale(generation, params.chain_state.revision())
    {
        let view = params.chain_state.snapshot();
        let shown = view.shown_preset(params.preset_idx.value(), shared.embedded());
        let preset_ir = shown.as_ref().and_then(|c| c.preset.ir_name.clone());
        app.show_stages(
            view.stages
                .or_else(|| shown.map(|c| c.preset.stages))
                .unwrap_or_default(),
        );
        app.ir_cabinet_control
            .set_selected_ir(params.saved_ir_or(preset_ir));
        app.backend.adopt_view(generation, view.revision);
        // A host preset pick or state restore replaced the rig: undo never reaches across it.
        if shared.follow_host_replacements(view.replaced) {
            app.status.withdraw(UNDO_LINE);
        }
    }

    // Also expires the trims' writes; the trims have no field here, their getters read live.
    let pending = app.backend.pending_writes(now);
    let gain = params.ir_gain.value();
    if !pending.ir_gain && !gains_match(gain, app.ir_cabinet_control.get_gain()) {
        app.ir_cabinet_control.set_gain(gain);
    }
    let bypassed = params.ir_bypass.value();
    if !pending.ir_bypass && bypassed != app.ir_cabinet_control.is_bypassed() {
        app.ir_cabinet_control.set_bypassed(bypassed);
    }
    // Selected by identity, not by index. Read after `pending_writes` released the sync lock.
    // `show_selected` reaches an unlisted ref too (DELETED) and is a no-op when shown.
    if !pending.preset_idx
        && let Some(target) = shown_target(&params, &shared)
    {
        app.preset_handler.show_selected(&target);
    }
    // What the engine was last sent; nothing to follow while it is deactivated.
    if let Some(pitch) = shared.applied_pitch()
        && pitch != app.pitch_shift_control.get_semitones()
    {
        app.pitch_shift_control.set_semitones(pitch);
    }
    if let Some(filters) = shared.applied_filters()
        && !filters_match(&filters, &app.input_filter_config)
    {
        app.input_filter_config = filters;
    }
    // Outside `update`, so the edited mark is brought up to date here (TB-8).
    app.refresh_edited();
}

fn update(app: &mut PluginApp, message: EditorMessage) -> Task<EditorMessage> {
    // Every message is a tick (the meter poll runs every 20 ms): end a trim gesture whose
    // mouse release never arrived.
    app.shared.backend.end_idle_trim_gestures(Instant::now());
    let message = match message {
        EditorMessage::Ui(message) => message,
        EditorMessage::HostSync => {
            host_sync(&mut app.shared, Instant::now());
            // Poll again next tick until every GUI write is echoed or timed out (bounded).
            if app.shared.backend.has_pending_writes() {
                app.shared.backend.shared_state().notify_editor();
            }
            return Task::none();
        }
        EditorMessage::WindowResized => {
            app.ctx.sync_window_size();
            let current = logical_window_size(&app.ctx);
            let reassert = if let Ok(mut stored) = app.params.editor_size.lock() {
                let (store, again) = resize_outcome(current, *stored, &mut app.restore);
                if let Some(size) = store {
                    *stored = Some(size);
                }
                again
            } else {
                None
            };
            // A resize never asks for a resize, but for a pick's one re-ask (review R1, R8).
            return reassert.map_or_else(Task::none, resize_window);
        }
        EditorMessage::PresetsReady(ready) => {
            if let Some(ready) = ready.take() {
                presets_ready(
                    &mut app.shared,
                    &mut app.presets,
                    ready,
                    &SEED_FAILURE_SHOWN,
                );
            }
            return Task::none();
        }
    };
    let before = app.shared.zoom.chosen;
    let task = match apply_ui(&mut app.shared, message) {
        UpdateResult::Handled(task) => task.map(EditorMessage::Ui),
        UpdateResult::Unhandled(_msg) => {
            // Standalone-only messages (Settings, Midi, Recording)
            // are silently dropped in plugin mode.
            Task::none()
        }
    };
    store_view_state(&app.params, &app.shared);
    let after = app.shared.zoom.chosen;
    if after == before {
        return task;
    }
    // A user pick, the only place the zoom changes (C8b: never stepped down for the window).
    // The layout is still the drawn zoom's: `synchronize` applies the new one after `update`
    // returns (review R9).
    let layout = logical_window_size(&app.ctx);
    let drawn = app.drawn_zoom.get();
    app.ctx.set_user_scale_factor(after.factor());
    let saved = app.params.editor_size.lock().ok().and_then(|s| *s);
    let pick = zoom_pick(saved, layout, drawn, after.factor());
    app.restore = Some(pick.phase);
    match pick.request {
        Some(size) => Task::batch([task, resize_window(size)]),
        None => task,
    }
}

/// Asks for a window of `size` layout px; `iced_baseview` multiplies it by the zoom it drains at.
fn resize_window((width, height): (f32, f32)) -> Task<EditorMessage> {
    iced::window::resize(iced::window::Id::unique(), iced::Size::new(width, height))
}

/// The tab, theme and zoom the editor shows, into the persisted fields the project saves. One
/// lock at a time (review R10).
fn store_view_state(params: &RustortionParams, shared: &SharedApp<PluginBackend>) {
    if let Ok(mut tab) = params.active_tab.lock() {
        *tab = shared.active_tab;
    }
    if let Ok(mut theme) = params.color_theme.lock() {
        *theme = shared.theme;
    }
    if let Ok(mut zoom) = params.ui_zoom.lock() {
        *zoom = shared.zoom.chosen;
    }
}

#[allow(clippy::cast_possible_truncation)] // window sizes are far inside f32 range
fn logical_window_size(ctx: &IcedNiceContext) -> (f32, f32) {
    let logical = ctx.window_size().logical;
    (logical.width as f32, logical.height as f32)
}

/// Laid out at least 900 × 700; a smaller frame clips the right and bottom edges.
fn view(app: &PluginApp) -> iced::Element<'_, EditorMessage> {
    AtLeast::new(app.shared.view().map(EditorMessage::Ui)).into()
}

fn theme(app: &PluginApp) -> Theme {
    app.shared.iced_theme()
}

fn subscription(app: &PluginApp) -> Subscription<EditorMessage> {
    Subscription::batch([
        app.shared.subscription().map(EditorMessage::Ui),
        iced::window_resized().map(|()| EditorMessage::WindowResized),
        // Woken by host state loads, host param moves and background tasks (the notifier).
        iced::poll_events().map(|()| EditorMessage::HostSync),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use nice_plug::params::Params;

    const MIN: (f32, f32) = (900.0, 700.0);

    #[test]
    fn clamp_raises_each_side_to_the_minimum() {
        assert_eq!(clamp_editor_size((1200.0, 900.0)), (1200.0, 900.0));
        assert_eq!(clamp_editor_size((800.0, 900.0)), (900.0, 900.0));
        assert_eq!(clamp_editor_size((1200.0, 600.0)), (1200.0, 700.0));
        assert_eq!(clamp_editor_size((0.0, 0.0)), MIN);
        assert_eq!(clamp_editor_size((f32::NAN, f32::INFINITY)), MIN);
    }

    #[test]
    fn store_only_a_size_that_differs_from_the_stored_one() {
        // Never resized: the default size is not written, so the project keeps `None`.
        assert_eq!(size_to_store(MIN, None), None);
        assert_eq!(size_to_store((900.3, 699.8), None), None);
        assert_eq!(size_to_store((1200.0, 900.0), None), Some((1200.0, 900.0)));

        let stored = Some((1200.0, 900.0));
        assert_eq!(size_to_store((1200.4, 900.0), stored), None);
        assert_eq!(
            size_to_store((1201.0, 900.0), stored),
            Some((1201.0, 900.0))
        );
        assert_eq!(size_to_store(MIN, stored), Some(MIN));
    }

    #[test]
    fn stored_size_is_clamped_to_the_minimum() {
        assert_eq!(
            size_to_store((500.0, 400.0), Some((1200.0, 900.0))),
            Some(MIN)
        );
        assert_eq!(size_to_store((500.0, 400.0), None), None);
    }

    #[test]
    fn resize_request_only_when_saved_differs_by_more_than_half_a_pixel() {
        assert_eq!(resize_request(None, MIN), None);
        assert_eq!(resize_request(None, (1200.0, 900.0)), None);
        assert_eq!(
            resize_request(Some((1200.0, 900.0)), MIN),
            Some((1200.0, 900.0))
        );
        assert_eq!(resize_request(Some((1200.0, 900.0)), (1200.5, 899.5)), None);
        assert_eq!(
            resize_request(Some((1200.0, 900.0)), (1200.6, 900.0)),
            Some((1200.0, 900.0))
        );
        assert_eq!(
            resize_request(Some((1200.0, 900.0)), (1200.0, 899.4)),
            Some((1200.0, 900.0))
        );
    }

    #[test]
    fn resize_request_is_clamped_to_the_minimum() {
        assert_eq!(
            resize_request(Some((600.0, 400.0)), (1200.0, 900.0)),
            Some(MIN)
        );
        assert_eq!(resize_request(Some((600.0, 400.0)), MIN), None);
    }

    #[test]
    fn restored_size_is_capped_at_8192_per_side() {
        assert_eq!(clamp_editor_size((10_000.0, 9_000.0)), (8192.0, 8192.0));
        assert_eq!(
            resize_request(Some((20_000.0, 900.0)), MIN),
            Some((8192.0, 900.0))
        );
        assert_eq!(
            resize_request(Some((1200.0, 1e9)), MIN),
            Some((1200.0, 8192.0))
        );
    }

    #[test]
    fn no_saved_size_then_user_drag_stores_it() {
        let mut phase = Some(RestorePhase::new(MIN, None));
        assert_eq!(store_after_resize(MIN, None, &mut phase), None);
        assert!(phase.is_some());
        assert_eq!(
            store_after_resize((1200.0, 900.0), None, &mut phase),
            Some((1200.0, 900.0))
        );
        assert_eq!(phase, None);
        // Phase over: dragging back to the minimum is a real change and is stored.
        assert_eq!(
            store_after_resize(MIN, Some((1200.0, 900.0)), &mut phase),
            Some(MIN)
        );
    }

    #[test]
    fn host_applying_the_saved_size_stores_nothing_until_a_user_drag() {
        let saved = Some((1200.0, 900.0));
        let mut phase = Some(RestorePhase::new(MIN, saved));
        assert_eq!(store_after_resize((1200.0, 900.0), saved, &mut phase), None);
        assert!(
            phase.is_some(),
            "reaching the requested size must not end the phase"
        );
        assert_eq!(
            store_after_resize((1300.0, 1000.0), saved, &mut phase),
            Some((1300.0, 1000.0))
        );
        assert_eq!(phase, None);
    }

    #[test]
    fn host_refusal_reverting_to_the_boot_size_keeps_the_saved_size() {
        let saved = Some((1200.0, 900.0));
        let mut phase = Some(RestorePhase::new(MIN, saved));
        // baseview applies the request to the plugin window first, then reverts on refusal.
        assert_eq!(store_after_resize((1200.0, 900.0), saved, &mut phase), None);
        assert_eq!(store_after_resize(MIN, saved, &mut phase), None);
        // A later host push of the default size is still ignored.
        assert_eq!(store_after_resize(MIN, saved, &mut phase), None);
        assert!(phase.is_some());
    }

    #[test]
    fn sub_half_pixel_jitter_during_the_handshake_stores_nothing() {
        let saved = Some((1200.0, 900.0));
        let mut phase = Some(RestorePhase::new(MIN, saved));
        assert_eq!(store_after_resize((900.4, 699.6), saved, &mut phase), None);
        assert_eq!(store_after_resize((1200.3, 899.7), saved, &mut phase), None);
        assert!(phase.is_some());

        let mut phase = Some(RestorePhase::new(MIN, None));
        assert_eq!(store_after_resize((900.4, 700.3), None, &mut phase), None);
        assert!(phase.is_some());
    }

    #[test]
    fn editor_loads_inter_and_the_icon_font_with_inter_as_default() {
        let settings = iced_settings();
        let has = |bytes: &[u8]| settings.fonts.iter().any(|f| f.as_ref() == bytes);
        assert!(has(rustortion_ui::font::EMBEDDED_FONT_BYTES));
        assert!(has(rustortion_ui::font::ICON_FONT_BYTES));
        assert_eq!(settings.default_font, iced::Font::with_name("Inter"));
    }

    /// A host that ignores every write: these tests only read the editor's own state.
    struct SilentHost;

    impl nice_plug::context::gui::GuiContextInner for SilentHost {
        fn plugin_api(&self) -> nice_plug::prelude::PluginApi {
            nice_plug::prelude::PluginApi::Clap
        }
        unsafe fn raw_begin_set_parameter(&self, _: nice_plug::prelude::ParamPtr) {}
        unsafe fn raw_set_parameter_normalized(&self, _: nice_plug::prelude::ParamPtr, _: f32) {}
        unsafe fn raw_end_set_parameter(&self, _: nice_plug::prelude::ParamPtr) {}
        fn get_state(&self) -> nice_plug::prelude::PluginState {
            unreachable!("no test reads the state")
        }
        fn set_state(&self, _: nice_plug::prelude::PluginState) {}
        fn request_restart(&self) {}
    }

    fn editor_for(params: &Arc<RustortionParams>) -> SharedApp<PluginBackend> {
        let gui = GuiContext::new(Arc::new(SilentHost));
        startup(params, &Arc::new(SharedState::default()), gui)
    }

    /// `boot`'s read, on a scratch `user.json`. A recording setter, not the global: other
    /// tests in this binary assert English text while this one runs.
    #[test]
    fn the_editor_takes_the_language_from_user_json_and_keeps_it_otherwise() {
        let dir = crate::factory::scratch::ScratchDir::new("user-language");
        let path = dir.path().join("user.json");
        let applied = |path: Option<&Path>| {
            let mut set = None;
            apply_user_language(path, |l| set = Some(l));
            set
        };

        std::fs::write(&path, br#"{"language":"zh-CN"}"#).unwrap();
        assert_eq!(applied(Some(&path)), Some(Language::ZhCn));
        std::fs::write(&path, br#"{"language":"English","zoom":1.25}"#).unwrap();
        assert_eq!(applied(Some(&path)), Some(Language::English));

        for unchanged in [&b"{ corrupt"[..], br#"{"language":"Klingon"}"#, b"{}"] {
            std::fs::write(&path, unchanged).unwrap();
            assert_eq!(applied(Some(&path)), None);
            assert_eq!(
                std::fs::read(&path).unwrap(),
                unchanged,
                "the read writes nothing"
            );
        }
        assert_eq!(applied(Some(&dir.path().join("absent.json"))), None);
        assert_eq!(applied(None), None, "no config folder");
        let entries = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(entries, 1, "no backup, no temp");
    }

    #[test]
    fn the_editor_opens_in_the_saved_theme_and_writes_a_pick_back() {
        let params = Arc::new(RustortionParams::default());
        *params.color_theme.lock().unwrap() = ColorTheme::Rail;
        let mut app = editor_for(&params);
        assert_eq!(app.theme, ColorTheme::Rail);
        assert!(!app.show_settings);

        let _ = app.update(Message::ThemeChanged(ColorTheme::TokyoNight));
        store_view_state(&params, &app);
        assert_eq!(*params.color_theme.lock().unwrap(), ColorTheme::TokyoNight);
        assert_eq!(params.serialize_fields()["color_theme"], r#""tokyo_night""#);
    }

    #[test]
    fn two_instances_keep_their_own_themes() {
        let (a, b) = (
            Arc::new(RustortionParams::default()),
            Arc::new(RustortionParams::default()),
        );
        let mut first = editor_for(&a);
        let second = editor_for(&b);
        let _ = first.update(Message::ThemeChanged(ColorTheme::Rail));
        store_view_state(&a, &first);
        store_view_state(&b, &second);
        assert_eq!(*a.color_theme.lock().unwrap(), ColorTheme::Rail);
        assert_eq!(*b.color_theme.lock().unwrap(), ColorTheme::TokyoNight);
        assert_eq!(editor_for(&b).theme, ColorTheme::TokyoNight);
    }

    #[test]
    fn the_editor_opens_at_the_saved_zoom_and_writes_a_pick_back() {
        let params = Arc::new(RustortionParams::default());
        *params.ui_zoom.lock().unwrap() = UiZoom::P125;
        let mut app = editor_for(&params);
        assert_eq!(app.zoom, ZoomState::new(UiZoom::P125));

        let _ = app.update(Message::ZoomChanged(UiZoom::P150));
        store_view_state(&params, &app);
        assert_eq!(*params.ui_zoom.lock().unwrap(), UiZoom::P150);
        assert_eq!(params.serialize_fields()["ui_zoom"], "150");
    }

    #[test]
    fn two_instances_keep_their_own_zooms() {
        let (a, b) = (
            Arc::new(RustortionParams::default()),
            Arc::new(RustortionParams::default()),
        );
        let mut first = editor_for(&a);
        let second = editor_for(&b);
        let _ = first.update(Message::ZoomChanged(UiZoom::P200));
        store_view_state(&a, &first);
        store_view_state(&b, &second);
        assert_eq!(*a.ui_zoom.lock().unwrap(), UiZoom::P200);
        assert_eq!(*b.ui_zoom.lock().unwrap(), UiZoom::P100);
        assert_eq!(editor_for(&a).zoom.chosen, UiZoom::P200);
        assert_eq!(editor_for(&b).zoom.chosen, UiZoom::P100);
    }

    // --- Zoom picks (RL-3k-b3) ------------------------------------------------------------

    fn near(a: (f32, f32), b: (f32, f32)) -> bool {
        !sizes_differ(a, b)
    }

    /// RL-3k-b approach note §7's table, E = 900 × 700 unless given. `layout` is
    /// `ctx.window_size().logical` as `update` reads it before returning, so before
    /// `synchronize` applies the new zoom (review R9).
    #[test]
    fn a_zoom_pick_adds_a_request_only_when_the_layout_drifted() {
        // 100 → 125 %: the fork's own request is 900 × 700 × 1.25 = 1125 × 875 (ZM-1), alone.
        let pick = zoom_pick(None, MIN, 1.0, 1.25);
        assert_eq!(pick.request, None);
        assert_eq!(pick.phase.boot, MIN, "the synthetic 720 × 560, clamped");
        assert_eq!(pick.phase.requested, Some(MIN));
        assert_eq!((pick.phase.kept, pick.phase.reassert), (None, None));

        // Review C7: E = 1000 × 800. The synthetic 800 × 640 is ignored; so is X11's E × 1.25
        // and the revert of a refusal, so the editor size stays 1000 × 800.
        let e = (1000.0, 800.0);
        let pick = zoom_pick(Some(e), e, 1.0, 1.25);
        assert_eq!(pick.request, None);
        let mut phase = Some(pick.phase);
        for size in [(800.0, 640.0), e, (800.0, 640.0)] {
            assert_eq!(resize_outcome(size, Some(e), &mut phase), (None, None));
        }
        assert!(phase.is_some());

        // 900 × 700 OS at 125 % after a refusal is a 720 × 560 layout; 125 → 150 % asks E too,
        // 1350 × 1050 OS (ZM-3). Its keep-layout size 720 × 560 is ignored, clamped.
        let pick = zoom_pick(None, (720.0, 560.0), 1.25, 1.5);
        assert_eq!(pick.request, Some(MIN));
        assert_eq!(pick.phase.kept, Some(MIN));
        // 900 × 700 OS ÷ 1.5.
        assert!(near(pick.phase.reassert.unwrap(), (600.0, 466.667)));

        // 200 → 100 %: nothing more; the fork asks 900 × 700 OS. Its synthetic is 1800 × 1400.
        let pick = zoom_pick(None, MIN, 2.0, 1.0);
        assert_eq!(pick.request, None);
        assert_eq!(pick.phase.boot, (1800.0, 1400.0));
    }

    /// Review R7: a size that is none of the pick's (synthetic, requested, kept) is a user drag:
    /// it ends the phase, is stored, and ends the re-ask debt without asking.
    #[test]
    fn a_user_drag_after_a_pick_ends_the_phase_and_is_stored() {
        // E = 1200 × 1000 drawn in a 1000 × 800 frame (a capped host), then 100 → 125 %.
        let e = (1200.0, 1000.0);
        let drag = (1100.0, 850.0);
        let pick = zoom_pick(Some(e), (1000.0, 800.0), 1.0, 1.25);
        assert_eq!(pick.request, Some(e));

        let mut phase = Some(pick.phase);
        assert_eq!(
            resize_outcome(drag, Some(e), &mut phase),
            (Some(drag), None)
        );
        assert_eq!(phase, None);

        // The three handshake sizes first (synthetic 800 × 640, E, kept 1000 × 800), then a drag.
        let mut phase = Some(pick.phase);
        for size in [(800.0, 640.0), e, (1000.0, 800.0)] {
            assert_eq!(
                resize_outcome(size, Some(e), &mut phase),
                (None, None),
                "{size:?}"
            );
        }
        assert_eq!(
            resize_outcome(drag, Some(e), &mut phase),
            (Some(drag), None)
        );
        assert_eq!(phase, None);
    }

    /// Review R1: the first resize after the synthetic one asks E again only when it is the
    /// fork's keep-layout size, and only once.
    #[test]
    fn the_keep_layout_size_first_asks_the_editor_size_once() {
        // E = 900 × 700, 1125 × 875 OS held at 150 % (refused): layout 750 × 583.3; back to 125 %.
        let pick = zoom_pick(None, (750.0, 583.333), 1.5, 1.25);
        assert_eq!(pick.request, Some(MIN));
        let mut phase = Some(pick.phase);
        // The synthetic `Resized`: 1125 × 875 ÷ 1.25.
        assert_eq!(resize_outcome(MIN, None, &mut phase), (None, None));
        // X11 dropped ours (= the frame held), so the window went to 937.5 × 729 OS.
        assert_eq!(
            resize_outcome((750.0, 583.2), None, &mut phase),
            (None, Some(MIN))
        );
        assert_eq!(
            resize_outcome((750.0, 583.2), None, &mut phase),
            (None, None)
        );
        assert_eq!(resize_outcome(MIN, None, &mut phase), (None, None));

        // From a 720 × 560 layout at 125 % to 150 %: the host granted ours first (or only), so
        // there is no re-ask, though E and the keep-layout size both clamp to 900 × 700.
        let pick = zoom_pick(None, (720.0, 560.0), 1.25, 1.5);
        let mut phase = Some(pick.phase);
        assert_eq!(
            resize_outcome((600.0, 466.667), None, &mut phase),
            (None, None)
        );
        assert_eq!(resize_outcome(MIN, None, &mut phase), (None, None));
        assert_eq!(
            resize_outcome((720.0, 560.0), None, &mut phase),
            (None, None)
        );
    }

    // A test-only shell: iced_baseview, baseview and the host around the real resize rules.

    /// How baseview applies the window's own requests (review R1).
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Platform {
        /// A request equal to the size baseview holds is dropped, and that size moves only when
        /// the X server's `ConfigureNotify` is handled, after the whole drain (BV
        /// `x11/sizing.rs` `resize_from_handler`).
        X11,
        /// Windows and macOS: each request is applied, and compared, in turn.
        Sequential,
    }

    /// What the host does with each size the window reports.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Host {
        Accept,
        /// The request fails, so baseview reverts to the size before it.
        Refuse,
        /// The host sets the frame back to at most this, in OS px.
        Cap(f32, f32),
    }

    /// One plugin window at system scale 1, settled, with the real pick and resize rules.
    struct Shell {
        platform: Platform,
        host: Host,
        /// Physical (= OS) px.
        window: (u32, u32),
        /// The zoom the window draws at.
        zoom: f32,
        /// `params.editor_size`.
        stored: Option<(f32, f32)>,
        phase: Option<RestorePhase>,
        /// Window commands not yet drained, in layout px.
        requests: Vec<(f32, f32)>,
        /// Re-asks since the last pick.
        reasserts: usize,
    }

    impl Shell {
        fn open(platform: Platform, stored: Option<(f32, f32)>) -> Self {
            let e = stored.unwrap_or(MIN);
            Self {
                platform,
                host: Host::Accept,
                window: os(e, 1.0),
                zoom: 1.0,
                stored,
                phase: None,
                requests: Vec::new(),
                reasserts: 0,
            }
        }

        #[allow(clippy::cast_precision_loss)] // window sides are far below 2^24
        fn layout(&self) -> (f32, f32) {
            (
                self.window.0 as f32 / self.zoom,
                self.window.1 as f32 / self.zoom,
            )
        }

        fn editor_size(&self) -> (f32, f32) {
            self.stored.unwrap_or(MIN)
        }

        /// A pick: `update`'s branch, the fork's keep-layout request then ours, the synthetic
        /// `Resized`, then everything baseview and the host do until nothing is left.
        fn pick(&mut self, after: f32) {
            let layout = self.layout();
            let pick = zoom_pick(self.stored, layout, self.zoom, after);
            self.phase = Some(pick.phase);
            self.requests.push(layout);
            self.requests.extend(pick.request);
            self.zoom = after;
            self.reasserts = 0;
            self.resized(self.window);
            self.settle();
        }

        /// `update`'s `WindowResized` arm.
        fn resized(&mut self, window: (u32, u32)) {
            self.window = window;
            let (store, again) = resize_outcome(self.layout(), self.stored, &mut self.phase);
            if let Some(size) = store {
                self.stored = Some(size);
            }
            if let Some(size) = again {
                self.reasserts += 1;
                self.requests.push(size);
            }
        }

        /// baseview tells the host of a size it applied (`HostCallback::Resized`).
        fn tell_host(&mut self, size: (u32, u32), previous: (u32, u32)) {
            match self.host {
                Host::Accept => {}
                // `resize_from_host` calls the handler with the old size.
                Host::Refuse => self.resized(previous),
                Host::Cap(width, height) => {
                    let capped = (size.0.min(px(width)), size.1.min(px(height)));
                    if capped != size {
                        self.resized(capped);
                    }
                }
            }
        }

        /// baseview applies `size` from a `ConfigureNotify`, or at once (Windows, macOS).
        fn apply(&mut self, size: (u32, u32)) {
            if size != self.window {
                let previous = self.window;
                self.resized(size);
                self.tell_host(size, previous);
            }
        }

        fn settle(&mut self) {
            // Bounded: a pass that leaves a request behind again is a resize loop.
            for _ in 0..8 {
                if self.requests.is_empty() {
                    return;
                }
                let zoom = self.zoom;
                let drain: Vec<_> = std::mem::take(&mut self.requests)
                    .into_iter()
                    .map(|layout| os(layout, zoom))
                    .collect();
                match self.platform {
                    Platform::X11 => {
                        let held = self.window;
                        for size in drain.into_iter().filter(|&size| size != held) {
                            self.apply(size);
                        }
                    }
                    Platform::Sequential => {
                        for size in drain {
                            self.apply(size);
                        }
                    }
                }
            }
            panic!("the window never settles: {self:?}");
        }

        /// R8: no request is left, and the window's size once more asks and stores nothing.
        fn assert_fixed_point(&self, case: &str) {
            assert!(self.requests.is_empty(), "{case}: {self:?}");
            assert!(self.reasserts <= 1, "{case}: {self:?}");
            let mut phase = self.phase;
            let again = resize_outcome(self.layout(), self.stored, &mut phase);
            assert_eq!(again, (None, None), "{case}: {self:?}");
        }
    }

    impl std::fmt::Debug for Shell {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(
                f,
                "{:?} {:?}: window {:?} at {}, stored {:?}, {} re-ask(s), queued {:?}",
                self.platform,
                self.host,
                self.window,
                self.zoom,
                self.stored,
                self.reasserts,
                self.requests
            )
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // window sides, rounded
    fn px(side: f32) -> u32 {
        side.round() as u32
    }

    /// A window command in OS px: layout × zoom, held at baseview's 900 × 700 minimum (review R2).
    fn os(layout: (f32, f32), zoom: f32) -> (u32, u32) {
        (
            px((layout.0 * zoom).max(MIN.0)),
            px((layout.1 * zoom).max(MIN.1)),
        )
    }

    const PLATFORMS: [Platform; 2] = [Platform::X11, Platform::Sequential];
    const ZOOMS: [f32; 3] = [1.25, 1.5, 2.0];

    /// Review R1's example: E = 900 × 700, 125 %, refused 150 %, back to 125 %: the frame is
    /// 1125 × 875 again, on X11 by one re-ask.
    #[test]
    fn picking_back_after_a_refusal_gets_the_editor_size_times_the_zoom() {
        for platform in PLATFORMS {
            let mut shell = Shell::open(platform, None);
            shell.pick(1.25);
            assert_eq!(shell.window, (1125, 875), "{shell:?}");
            shell.host = Host::Refuse;
            shell.pick(1.5);
            assert_eq!(shell.window, (1125, 875), "{shell:?}");
            assert_eq!(shell.editor_size(), MIN, "{shell:?}");
            shell.host = Host::Accept;
            shell.pick(1.25);
            assert_eq!(shell.window, (1125, 875), "{shell:?}");
            assert_eq!(shell.editor_size(), MIN, "{shell:?}");
            assert_eq!(shell.reasserts, 1, "{shell:?}");
            shell.assert_fixed_point("R1 900 × 700");
        }
    }

    /// Review R1's second row: E = 1000 × 800, refused 125 %, back to 100 %: 1000 × 800 again.
    #[test]
    fn picking_100_back_after_a_refused_125_gets_the_editor_size() {
        let e = (1000.0, 800.0);
        for platform in PLATFORMS {
            let mut shell = Shell::open(platform, Some(e));
            shell.host = Host::Refuse;
            shell.pick(1.25);
            assert_eq!(shell.window, (1000, 800), "{shell:?}");
            shell.host = Host::Accept;
            shell.pick(1.0);
            assert_eq!(shell.window, (1000, 800), "{shell:?}");
            assert_eq!(shell.stored, Some(e), "{shell:?}");
            shell.assert_fixed_point("R1 1000 × 800");
        }
    }

    /// Review R8 / C4: from 100 % at E, a pick of each step with the host accepting, refusing, or
    /// capping the frame at 900z × 700z + {−0.6, −0.5, −0.4, 0, +0.5}, on both platforms: one
    /// bounded round reaches a fixed point, the zoom stays the pick (C8b), and the editor size
    /// is E, or a capped frame that is none of the pick's sizes.
    #[test]
    fn every_pick_reaches_a_fixed_point_with_the_chosen_zoom() {
        let deltas = [-0.6, -0.5, -0.4, 0.0, 0.5];
        for platform in PLATFORMS {
            for e in [MIN, (1000.0, 800.0)] {
                for zoom in ZOOMS {
                    let mut hosts = vec![Host::Accept, Host::Refuse];
                    hosts.extend(
                        deltas
                            .iter()
                            .map(|d| Host::Cap(MIN.0 * zoom + d, MIN.1 * zoom + d)),
                    );
                    for host in hosts {
                        let mut shell = Shell::open(platform, Some(e));
                        shell.host = host;
                        shell.pick(zoom);
                        let case = format!("{platform:?} {host:?} E {e:?} → {zoom}");
                        assert!((shell.zoom - zoom).abs() < f32::EPSILON, "{case}");
                        shell.assert_fixed_point(&case);
                        let expected_window = match host {
                            // ZM-1: the window is E × zoom.
                            Host::Accept => os(e, zoom),
                            Host::Refuse => os(e, 1.0),
                            Host::Cap(w, h) => {
                                let full = os(e, zoom);
                                (full.0.min(px(w)), full.1.min(px(h)))
                            }
                        };
                        assert_eq!(shell.window, expected_window, "{case}");
                        // R7: a capped frame is stored unless it reads as one of the pick's
                        // sizes, the synthetic (E ÷ zoom) or E, clamped and within 0.5 px.
                        let expected_size = match host {
                            Host::Cap(..) => {
                                let capped = clamp_editor_size(shell.layout());
                                let synthetic = clamp_editor_size((e.0 / zoom, e.1 / zoom));
                                if near(capped, synthetic) || near(capped, e) {
                                    e
                                } else {
                                    capped
                                }
                            }
                            Host::Accept | Host::Refuse => e,
                        };
                        assert_eq!(shell.editor_size(), expected_size, "{case}");
                    }
                }
            }
        }
    }

    /// A cap that is none of the pick's sizes is the first user size and is stored (R7, C4).
    #[test]
    fn a_frame_capped_off_every_handshake_size_is_stored() {
        let e = (1000.0, 800.0);
        for platform in PLATFORMS {
            let mut shell = Shell::open(platform, Some(e));
            // 1100 × 900 OS at 125 % is 880 × 720 layout, held at 900 × 720.
            shell.host = Host::Cap(1100.0, 900.0);
            shell.pick(1.25);
            assert_eq!(shell.window, (1100, 900), "{shell:?}");
            assert_eq!(shell.stored, Some((900.0, 720.0)), "{shell:?}");
            assert_eq!(shell.phase, None, "{shell:?}");
            shell.assert_fixed_point("cap 1100 × 900");
        }
    }

    #[test]
    fn the_plugin_editor_opens_the_sheet_from_the_gear() {
        let mut app = editor_for(&Arc::new(RustortionParams::default()));
        let _ = app.update(Message::OpenSettingsSheet);
        assert!(app.show_settings);
        let _ = app.update(Message::CloseSettingsSheet);
        assert!(!app.show_settings);
    }
}
