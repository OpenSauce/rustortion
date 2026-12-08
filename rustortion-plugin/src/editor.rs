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
use crate::window_editor::{AtLeast, HostRoute, WindowScale, ZoomEditor};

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

/// Sizes the open handshake can produce: the window's size at boot and the size boot requested.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RestorePhase {
    boot: (f32, f32),
    requested: Option<(f32, f32)>,
}

impl RestorePhase {
    fn new(boot: (f32, f32), requested: Option<(f32, f32)>) -> Self {
        Self {
            boot: clamp_editor_size(boot),
            requested: requested.map(clamp_editor_size),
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
        let from_handshake = !sizes_differ(clamped, p.boot)
            || p.requested.is_some_and(|r| !sizes_differ(clamped, r));
        if from_handshake {
            return None;
        }
        *phase = None;
    }
    size_to_store(current, stored)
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
            report_scale(&window_scale, &ctx);
            let scale = Arc::clone(&window_scale);
            let update_and_report = move |app: &mut PluginApp, message: EditorMessage| {
                let resized = matches!(message, EditorMessage::WindowResized);
                let task = update(app, message);
                if resized {
                    report_scale(&scale, &app.ctx);
                }
                task
            };
            let route = Arc::clone(&window_route);
            let boot_and_ask = move |flags: PersistentState<EditorFlags>, ctx: IcedNiceContext| {
                let (app, task) = boot(flags, ctx);
                ask_restore(&route, &app);
                (app, task)
            };
            Ok(
                application(flags, ctx, boot_and_ask, update_and_report, view)
                    .settings(iced_settings())
                    .theme(theme)
                    .subscription(subscription)
                    .run(),
            )
        },
    )?;
    Some(ZoomEditor::new(inner, editor_state, scale, route))
}

/// Ardour's socket swallows the window's own restore resize, so the host is asked too (RL-3k-b
/// review R3); a no-op in every other host.
fn ask_restore(route: &HostRoute, app: &PluginApp) {
    if let Some((width, height)) = app.restore.and_then(|phase| phase.requested) {
        route.ask_layout(
            LogicalSize::new(width, height),
            app.ctx.window_size().scale_factor,
            app.ctx.user_scale_factor(),
        );
    }
}

/// The system scale baseview draws at, for the host thread's `size` and `adjust_size`.
fn report_scale(scale: &WindowScale, ctx: &IcedNiceContext) {
    scale.report(ctx.window_size().scale_factor, ctx.user_scale_factor());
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

    (
        PluginApp {
            shared,
            params,
            ctx,
            restore,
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
        zoom: rustortion_ui::zoom::ZoomState::default(),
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
            if let Ok(mut stored) = app.params.editor_size.lock()
                && let Some(size) =
                    store_after_resize(logical_window_size(&app.ctx), *stored, &mut app.restore)
            {
                *stored = Some(size);
            }
            return Task::none();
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
    let task = match apply_ui(&mut app.shared, message) {
        UpdateResult::Handled(task) => task.map(EditorMessage::Ui),
        UpdateResult::Unhandled(_msg) => {
            // Standalone-only messages (Settings, Midi, Recording)
            // are silently dropped in plugin mode.
            Task::none()
        }
    };
    store_view_state(&app.params, &app.shared);
    task
}

/// The tab and theme the editor shows, into the persisted fields the project saves.
fn store_view_state(params: &RustortionParams, shared: &SharedApp<PluginBackend>) {
    if let Ok(mut tab) = params.active_tab.lock() {
        *tab = shared.active_tab;
    }
    if let Ok(mut theme) = params.color_theme.lock() {
        *theme = shared.theme;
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
    fn the_plugin_editor_opens_the_sheet_from_the_gear() {
        let mut app = editor_for(&Arc::new(RustortionParams::default()));
        let _ = app.update(Message::OpenSettingsSheet);
        assert!(app.show_settings);
        let _ = app.update(Message::CloseSettingsSheet);
        assert!(!app.show_settings);
    }
}
