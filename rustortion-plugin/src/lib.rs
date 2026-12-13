use nice_plug::prelude::*;
use nice_plug_iced::IcedEditorState;
use nice_plug_iced::iced::PollSubNotifier;
use rustortion_core::audio::engine::{
    Engine, EngineHandle, PreparedIr, newly_rejected, rejected_messages_warning,
};
use rustortion_core::audio::peak_meter::{PeakMeter, PeakMeterHandle};
use rustortion_core::audio::stage_meters::StageMetersHandle;
use rustortion_core::ir::cabinet::{DEFAULT_IR_GAIN, DEFAULT_MAX_IR_MS};
use rustortion_core::ir::loader::IrLoader;
use rustortion_core::preset::InputFilterConfig;
use rustortion_core::tuner::{Tuner, TunerHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, TryLockError};

mod backend;
mod editor;
mod factory;
pub mod host_state;
mod ir_helper;
mod logging;
pub mod params;
mod window_editor;

use factory::PluginPresets;
use host_state::{BlockAction, Resolved, block_action, host_load_pending, resolve_chainless};
use params::RustortionParams;

/// Directory the plugin loads user-provided `.nam` models from:
/// `~/.config/rustortion/nam`. Shared by the init-time loader and the backend's
/// rescan so the two can never drift to different paths.
#[must_use]
pub fn user_nam_dir() -> std::path::PathBuf {
    dirs::config_dir()
        .unwrap_or_default()
        .join("rustortion")
        .join("nam")
}

/// Directory the plugin lists user IR files from: `~/.config/rustortion/impulse_responses`.
/// Shared by activation's loader and the editor's Open Folder.
#[must_use]
pub fn user_ir_dir() -> std::path::PathBuf {
    dirs::config_dir()
        .unwrap_or_default()
        .join("rustortion")
        .join("impulse_responses")
}

/// Set once this process has parsed the user NAM folder: the registry is process-global,
/// so later activations reuse it and only an explicit rescan parses again.
static NAM_SCANNED: Mutex<bool> = Mutex::new(false);

/// Whether this process has parsed the user NAM folder (the editor's catalog state, N-2).
pub(crate) fn nam_scanned() -> bool {
    is_scanned(&NAM_SCANNED)
}

/// `scanned`, read without waiting: a scan in progress holds the lock, and is not done yet.
fn is_scanned(scanned: &Mutex<bool>) -> bool {
    match scanned.try_lock() {
        Ok(done) => *done,
        Err(TryLockError::Poisoned(done)) => *done.into_inner(),
        Err(TryLockError::WouldBlock) => false,
    }
}

/// Parse every `.nam` in `dir` into the global registry; the body of an explicit rescan.
pub(crate) fn load_nam_models(dir: &Path) -> Result<usize, String> {
    let loader =
        rustortion_core::nam::NamLoader::new(dir).map_err(|e| e.root_cause().to_string())?;
    rustortion_core::nam::registry::init_from_loader(&loader);
    Ok(loader.available_names().len())
}

/// Parse `dir` unless `scanned` says this process already has. Held across the parse, so a
/// second instance activating meanwhile waits for the models its restore needs.
fn scan_nam_once(scanned: &Mutex<bool>, dir: &Path) {
    let mut scanned = scanned.lock().unwrap_or_else(PoisonError::into_inner);
    if *scanned {
        return;
    }
    match load_nam_models(dir) {
        Ok(count) => nice_log!("Loaded {count} NAM model(s)"),
        Err(e) => nice_log!("Failed to init NAM loader: {e}"),
    }
    // A failed scan also counts: Rescan in the NAM browser is the retry.
    *scanned = true;
}

/// Work `process()` hands to the background thread. `Copy`, so queueing one
/// from the audio thread can never allocate; names are resolved in the task.
#[derive(Debug, Clone, Copy)]
enum PluginTask {
    /// Load the preset at this host index of the plugin's list.
    LoadPreset(usize),
    /// Apply a host state load (preset menu, A/B, undo) to the running engine.
    RestoreHostState,
    /// Combined task: create new samplers at the given factor, then rebuild what plays
    /// (the chain, else the current preset) at the new effective rate.
    ChangeOversamplingAndReload { factor: u32 },
    /// Install a pitch shifter for a host change of `pitch_shift` (built off the audio thread).
    /// `epoch` is the activation that queued it; a task outliving its engine is dropped.
    ApplyPitch { semitones: i32, epoch: u32 },
    /// Rebuild the input filters for a host change of the HP/LP params.
    ApplyInputFilters {
        config: InputFilterConfig,
        epoch: u32,
    },
    /// Decode and install the cabinet the editor picked as IR request `request`.
    LoadIr { request: u64 },
    /// Write `SharedState`'s remembered preset name to `user.json` (DEF-1); the latest wins.
    RememberPreset,
    /// Report a problem detected on the audio thread. The audio thread only
    /// hands over a `&'static str` (no formatting, no allocation); the logging
    /// itself happens here, off the RT path, and each condition is reported at
    /// most once per activation.
    LogRuntimeIssue(&'static str),
    /// Warn that the engine refused this many more messages since the last report.
    LogRejectedMessages(u32),
    /// Report which oversampling path the audio thread settled on. Every field
    /// is a plain integer the RT thread already had in hand — no formatting and
    /// no allocation there; the message is assembled in the task executor.
    LogOversamplingMode {
        /// False for the first fast-path block, true when the FIFO engaged.
        engaged: bool,
        /// Host block length that triggered the event. For `engaged`, this is
        /// the length that was not an exact multiple of `chunk_frames`.
        block_len: u32,
        /// Fixed resampler chunk size in frames.
        chunk_frames: u32,
        /// Reported latency before and after the event, in frames.
        latency_before: u32,
        latency_after: u32,
        /// Host sample rate, for rendering the frame counts as milliseconds.
        sample_rate: f32,
    },
}

/// The running engine and the pitch and input filters last sent to it.
///
/// Replaced whole on activation, so a record can never describe another engine.
struct EngineSlot {
    handle: EngineHandle,
    meters: LevelMeterHandles,
    /// This activation's tuner; the editor clones it for one poll at a time.
    tuner: Arc<TunerHandle>,
    pitch: Option<i32>,
    filters: Option<InputFilterConfig>,
}

/// The IN (after Input Level) and OUT (after Output Level) meters, fed by `process()`:
/// the plugin's engine is built without meters.
struct LevelMeters {
    input: PeakMeter,
    output: PeakMeter,
}

/// The editor's view of [`LevelMeters`], published with the engine that `process()` drives.
#[derive(Clone)]
pub(crate) struct LevelMeterHandles {
    pub input: PeakMeterHandle,
    pub output: PeakMeterHandle,
}

impl LevelMeters {
    /// Both meters with the usual 2 s hold at `sample_rate`. Not on the audio thread.
    fn new(sample_rate: usize) -> (Self, LevelMeterHandles) {
        let (input, input_handle) = PeakMeter::new(sample_rate);
        let (output, output_handle) = PeakMeter::new(sample_rate);
        (
            Self { input, output },
            LevelMeterHandles {
                input: input_handle,
                output: output_handle,
            },
        )
    }

    /// Both read silence; in place, so safe on the audio thread.
    fn reset(&mut self) {
        self.input.reset();
        self.output.reset();
    }
}

/// Orders every cabinet install: picks, preset loads, restores and activations each take
/// the next number, and only the latest one may reach the engine.
#[derive(Default)]
struct IrRequests {
    latest: u64,
    /// The name a `LoadIr` task for `latest` decodes; `None` for the other kinds.
    pending: Option<String>,
}

/// The Input Level param's id, which old states lack (see `Plugin::filter_state`).
const INPUT_LEVEL_ID: &str = "input_level";

/// `SharedState::gui_preset_echo` with no GUI write pending.
const NO_PRESET_ECHO: i32 = i32::MIN;

pub(crate) struct SharedState {
    engine: Mutex<Option<EngineSlot>>,
    /// Bumped by every activation; stage-param tasks carry the value they were queued under.
    epoch: AtomicU32,
    /// The host set `pitch_shift` since the last preset load, so it outlives a preset's
    /// pitch when a chainless restore loads the preset again.
    host_owns_pitch: AtomicBool,
    /// The same for the HP/LP params.
    host_owns_filters: AtomicBool,
    ir_loader: Mutex<Option<Arc<IrLoader>>>,
    /// The embedded list every restore resolves against; [`factory::plugin_presets`]
    /// unless a test set another.
    embedded: OnceLock<&'static PluginPresets>,
    /// The user preset folder: host picks and the editor read it. Filled on first use from
    /// `user_preset_dir()`; `None` (embedded only) without one, and by default in tests.
    preset_dir: OnceLock<Option<PathBuf>>,
    /// The per-user `user.json`: a fresh insert reads `last_preset`, picks write it. Filled on
    /// first use from `user_settings::user_file()`; `None` (never read or written) in tests.
    user_file: OnceLock<Option<PathBuf>>,
    /// The name a queued `RememberPreset` writes; picks in a burst leave only the latest.
    remembered_preset: Mutex<Option<String>>,
    /// The editor's bootstrap threads and closed workers, joined by the last drop (C3).
    preset_threads: Mutex<editor::PresetThreads>,
    /// Undo / Redo, kept across editor windows (UN-5). Never saved; the audio thread never
    /// touches it.
    undo: editor::InstanceHistory,
    sample_rate: AtomicU32,
    max_buffer_size: AtomicU32,
    /// Oversampling factor requested by the GUI (1, 2, 4, 8, 16).
    /// Written by GUI thread, read by process thread to detect changes.
    requested_oversampling: AtomicU32,
    /// Oversampling factor currently applied to the engine's samplers.
    /// Written by background task after samplers are created, read by
    /// `PluginBackend::effective_sample_rate()` so chain rebuilds match
    /// the actual sampler state.
    active_oversampling: AtomicU32,
    /// The `preset_idx` the GUI last wrote, so its echo does not reload the preset it
    /// already applied. `NO_PRESET_ECHO` when none is pending.
    gui_preset_echo: AtomicI32,
    /// Wakes an open editor (`poll_events`); the one the editor handle also notifies.
    editor_notifier: PollSubNotifier,
    /// `chain_state` generation last applied to an engine, written by [`restore_state`].
    applied_generation: AtomicU64,
    /// Set by `process()` when it queues `ApplyPitch`, cleared once the task has run,
    /// so an automation ramp keeps at most one in flight.
    pitch_task_pending: AtomicBool,
    /// The same latch for `ApplyInputFilters`.
    filter_task_pending: AtomicBool,
    /// Lock order: this, then `engine` or `params.ir_name`; never this while holding `engine`.
    /// `params.chain_state`'s lock is a leaf: nothing is taken while it is held, and it is
    /// never taken while the editor's `EditorSync` lock is held.
    ir_requests: Mutex<IrRequests>,
    /// Background queue for IR decodes, handed over by `editor()`.
    task_executor: OnceLock<AsyncExecutor<RustortionPlugin>>,
    /// Stage readings for the editor, one set per instance; every engine it builds publishes here.
    stage_meters: StageMetersHandle,
    /// The editor's Tuner sheet is open: `process()` feeds the tuner and mutes. A level read
    /// every block, so it outlives activations; never saved (TUNER-P).
    tuner_enabled: AtomicBool,
    /// Bumped by each editor window, so a late drop of an old one leaves the new one's tuner alone.
    editor_generation: AtomicU64,
    /// Set by the instance's first editor window (DEF-1: the fresh cab-off write happens once).
    editor_opened: AtomicBool,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            engine: Mutex::new(None),
            epoch: AtomicU32::new(0),
            host_owns_pitch: AtomicBool::new(false),
            host_owns_filters: AtomicBool::new(false),
            ir_loader: Mutex::new(None),
            embedded: OnceLock::new(),
            preset_dir: OnceLock::new(),
            user_file: OnceLock::new(),
            remembered_preset: Mutex::new(None),
            preset_threads: Mutex::new(editor::PresetThreads::default()),
            undo: editor::InstanceHistory::default(),
            sample_rate: AtomicU32::new(0),
            max_buffer_size: AtomicU32::new(0),
            requested_oversampling: AtomicU32::new(1),
            active_oversampling: AtomicU32::new(1),
            gui_preset_echo: AtomicI32::new(NO_PRESET_ECHO),
            editor_notifier: PollSubNotifier::new(),
            applied_generation: AtomicU64::new(0),
            pitch_task_pending: AtomicBool::new(false),
            filter_task_pending: AtomicBool::new(false),
            ir_requests: Mutex::new(IrRequests::default()),
            task_executor: OnceLock::new(),
            stage_meters: StageMetersHandle::new(),
            tuner_enabled: AtomicBool::new(false),
            editor_generation: AtomicU64::new(0),
            editor_opened: AtomicBool::new(false),
        }
    }
}

/// The last owner (plugin or editor) waits, bounded, for the preset threads, so a host
/// unloading the library never unmaps code a seed or a save still runs (C3).
impl Drop for SharedState {
    fn drop(&mut self) {
        self.preset_threads
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .join(editor::PRESET_THREAD_LIMIT);
    }
}

#[cfg(not(test))]
fn default_preset_dir() -> Option<PathBuf> {
    rustortion_core::preset::user_preset_dir()
}

/// Tests never touch the real config folder; each sets its own.
#[cfg(test)]
const fn default_preset_dir() -> Option<PathBuf> {
    None
}

#[cfg(not(test))]
fn default_user_file() -> Option<PathBuf> {
    rustortion_ui::user_settings::user_file()
}

/// Tests never touch the real `user.json`; each sets its own.
#[cfg(test)]
const fn default_user_file() -> Option<PathBuf> {
    None
}

impl SharedState {
    /// Ask an open editor to re-read what plays. Call after the write it announces.
    pub(crate) fn notify_editor(&self) {
        self.editor_notifier.notify();
    }

    /// Note that the GUI is writing `idx` to `preset_idx`.
    pub(crate) fn arm_preset_echo(&self, idx: i32) {
        self.gui_preset_echo.store(idx, Ordering::Release);
    }

    /// The index the GUI wrote whose change the audio thread has not seen yet.
    pub(crate) fn preset_echo(&self) -> Option<i32> {
        let echo = self.gui_preset_echo.load(Ordering::Acquire);
        (echo != NO_PRESET_ECHO).then_some(echo)
    }

    /// The embedded presets in manifest order: what restores resolve against, whatever the
    /// folder holds. Builds the process-global list on first use: never first on the audio thread.
    pub(crate) fn embedded(&self) -> &'static PluginPresets {
        self.embedded.get_or_init(factory::plugin_presets)
    }

    /// The user preset folder, if this process has one. Never first on the audio thread.
    pub(crate) fn preset_dir(&self) -> Option<&Path> {
        self.preset_dir.get_or_init(default_preset_dir).as_deref()
    }

    /// What a host pick of `idx` loads: the folder as it is now (a scan, so never on the audio
    /// thread). Restores never call this. No folder, or no such dir: the embedded list.
    fn live_current_at(&self, idx: i32) -> Option<host_state::CurrentPreset> {
        let embedded = self.embedded();
        // Checked first so a pick never creates the folder (`open` would).
        let Some(dir) = self.preset_dir().filter(|dir| dir.is_dir()) else {
            return embedded.current_at(idx);
        };
        match rustortion_core::preset::PresetLibrary::open(dir) {
            Ok(library) => embedded.live_current_at(idx, &library.list()),
            Err(e) => {
                log::warn!("Preset folder not read for a host pick: {e:#}");
                embedded.current_at(idx)
            }
        }
    }

    /// The per-user `user.json`, if this process has one. Never on the audio thread.
    pub(crate) fn user_file(&self) -> Option<&Path> {
        self.user_file.get_or_init(default_user_file).as_deref()
    }

    /// What a fresh insert plays (DEF-1), recorded under `host_idx`: `user.json`'s
    /// `last_preset` from the folder (else the embedded list), else NAM Starter from the
    /// folder, then the embedded list. Reads disk: never on the audio thread. Never seeds.
    pub(crate) fn fresh_pick(&self, host_idx: i32) -> Option<host_state::CurrentPreset> {
        use rustortion_ui::user_settings::{DEFAULT_PRESET, load_last_preset_from};
        let wanted = self.user_file().and_then(|path| {
            load_last_preset_from(path)
                .inspect_err(|e| log::warn!("No last preset for a fresh insert: {e}"))
                .ok()
                .flatten()
        });
        let embedded = self.embedded();
        // Checked first so a fresh insert never creates the folder (`open` would).
        let library = self
            .preset_dir()
            .filter(|dir| dir.is_dir())
            .and_then(|dir| {
                rustortion_core::preset::PresetLibrary::open(dir)
                    .inspect_err(|e| log::warn!("Preset folder not read for a fresh insert: {e:#}"))
                    .ok()
            });
        let paired =
            |preset_ref: rustortion_core::preset::PresetRef,
             preset: &rustortion_core::preset::Preset| host_state::CurrentPreset {
                preset_ref,
                host_idx,
                preset: preset.clone(),
            };
        let from_embedded = |name: &str| {
            embedded
                .entries()
                .iter()
                .find(|e| e.preset.name == name)
                .map(|e| paired(e.preset_ref.clone(), &e.preset))
        };
        // User file first; a deleted seeded preset is not reached (C1).
        let from_folder = |name: &str| {
            let library = library.as_ref()?;
            let preset_ref = library.resolve_name(name)?;
            let preset = library.get(&preset_ref)?;
            Some(paired(preset_ref, preset))
        };
        let last = wanted.as_deref().and_then(|name| {
            if library.is_some() {
                from_folder(name)
            } else {
                from_embedded(name)
            }
        });
        last.or_else(|| from_folder(DEFAULT_PRESET))
            .or_else(|| from_embedded(DEFAULT_PRESET))
    }

    /// Record a user pick of `name` as `user.json`'s `last_preset`, on the background thread
    /// (inline without an executor, as in tests). Never on the audio thread.
    pub(crate) fn remember_preset(&self, name: &str) {
        if self.user_file().is_none() {
            return;
        }
        *self
            .remembered_preset
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(name.to_owned());
        if let Some(executor) = self.task_executor.get() {
            executor.execute_background(PluginTask::RememberPreset);
        } else {
            self.write_remembered_preset();
        }
    }

    /// The `RememberPreset` task: write the latest remembered name, if one is still waiting.
    fn write_remembered_preset(&self) {
        let name = self
            .remembered_preset
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(name) = name {
            self.save_last_preset(&name);
        }
    }

    /// Write `name` as `last_preset` now. A failure is only logged: the pick itself worked.
    fn save_last_preset(&self, name: &str) {
        let Some(path) = self.user_file() else { return };
        if let Err(e) = rustortion_ui::user_settings::save_last_preset_to(path, name) {
            log::warn!("Could not remember the preset {name:?}: {e}");
        }
    }

    /// The running engine's handle, or `None` while deactivated.
    pub(crate) fn engine_handle(&self) -> Option<EngineHandle> {
        Some(self.engine.lock().ok()?.as_ref()?.handle.clone())
    }

    fn set_engine(&self, engine: Option<(EngineHandle, LevelMeterHandles, Arc<TunerHandle>)>) {
        if let Ok(mut slot) = self.engine.lock() {
            *slot = engine.map(|(handle, meters, tuner)| EngineSlot {
                handle,
                meters,
                tuner,
                pitch: None,
                filters: None,
            });
        }
    }

    /// The running engine's level meters, or `None` while deactivated.
    pub(crate) fn level_meters(&self) -> Option<LevelMeterHandles> {
        Some(self.engine.lock().ok()?.as_ref()?.meters.clone())
    }

    /// The running activation's tuner, or `None` while deactivated. The engine lock is
    /// released on return, so pitch detection never runs under it (C4).
    pub(crate) fn tuner(&self) -> Option<Arc<TunerHandle>> {
        let slot = self.engine.lock().ok()?;
        slot.as_ref().map(|s| Arc::clone(&s.tuner))
    }

    /// Turn the tuner and its mute on or off; `process()` picks it up on its next block.
    pub(crate) fn set_tuner_enabled(&self, enabled: bool) {
        self.tuner_enabled.store(enabled, Ordering::Release);
    }

    pub(crate) fn tuner_enabled(&self) -> bool {
        self.tuner_enabled.load(Ordering::Acquire)
    }

    /// A new editor window: the tuner starts off, and the window's generation is returned.
    pub(crate) fn open_editor_tuner(&self) -> u64 {
        self.set_tuner_enabled(false);
        self.editor_generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    /// True for this instance's first editor window only.
    pub(crate) fn first_editor_window(&self) -> bool {
        !self.editor_opened.swap(true, Ordering::AcqRel)
    }

    /// The window of `generation` is gone: turn the tuner off unless a newer window owns it.
    pub(crate) fn close_editor_tuner(&self, generation: u64) {
        if self.editor_generation.load(Ordering::Acquire) == generation {
            self.set_tuner_enabled(false);
        }
    }

    /// Send `semitones` to the running engine and record it, under one lock so the record
    /// matches the engine's queue. `skip_if_running` skips a value the engine already runs.
    /// True if sent.
    pub(crate) fn send_pitch(&self, semitones: i32, skip_if_running: bool) -> bool {
        let Ok(mut guard) = self.engine.lock() else {
            return false;
        };
        let Some(slot) = guard.as_mut() else {
            return false;
        };
        if skip_if_running && slot.pitch == Some(semitones) {
            return false;
        }
        slot.handle.set_pitch_shift(semitones);
        slot.pitch = Some(semitones);
        true
    }

    /// [`Self::send_pitch`] for the input filters, built at the host rate.
    pub(crate) fn send_filters(
        &self,
        config: &InputFilterConfig,
        sample_rate: f32,
        skip_if_running: bool,
    ) -> bool {
        // A filter built at a zero rate is wrong.
        if sample_rate.is_nan() || sample_rate <= 0.0 {
            return false;
        }
        let Ok(mut guard) = self.engine.lock() else {
            return false;
        };
        let Some(slot) = guard.as_mut() else {
            return false;
        };
        if skip_if_running && slot.filters.is_some_and(|f| same_filters(&f, config)) {
            return false;
        }
        apply_input_filters(&slot.handle, config, sample_rate);
        slot.filters = Some(*config);
        true
    }

    /// The pitch the running engine was last sent, if any.
    pub(crate) fn applied_pitch(&self) -> Option<i32> {
        self.engine.lock().ok()?.as_ref()?.pitch
    }

    /// The input filters the running engine was last sent, if any.
    pub(crate) fn applied_filters(&self) -> Option<InputFilterConfig> {
        self.engine.lock().ok()?.as_ref()?.filters
    }

    /// The current IR loader (bound to the host rate of the last activation).
    pub(crate) fn ir_loader(&self) -> Option<Arc<IrLoader>> {
        self.ir_loader.lock().ok()?.clone()
    }

    /// Put `new` in the loader slot if it still holds `current`; true if it did. An activation
    /// that ran meanwhile stored a loader at its own rate, and that one stays.
    pub(crate) fn swap_ir_loader_if_current(
        &self,
        current: &Arc<IrLoader>,
        new: Arc<IrLoader>,
    ) -> bool {
        let Ok(mut slot) = self.ir_loader.lock() else {
            return false;
        };
        if !slot.as_ref().is_some_and(|held| Arc::ptr_eq(held, current)) {
            return false;
        }
        *slot = Some(new);
        true
    }

    fn lock_ir_requests(&self) -> std::sync::MutexGuard<'_, IrRequests> {
        self.ir_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Take the next IR request number, running `name_step` under the same lock so the
    /// persisted `ir_name` always belongs to the latest request. Never decode in `name_step`.
    fn ir_request<T>(&self, pending: Option<String>, name_step: impl FnOnce() -> T) -> (u64, T) {
        let mut requests = self.lock_ir_requests();
        let named = name_step();
        requests.latest = requests.latest.wrapping_add(1);
        requests.pending = pending;
        (requests.latest, named)
    }

    /// Persist the editor's pick and take its request number in one step.
    pub(crate) fn pick_ir(&self, params: &RustortionParams, name: &str) -> u64 {
        self.ir_request(Some(name.to_owned()), || {
            if let Ok(mut persisted) = params.ir_name.lock() {
                *persisted = Some(name.to_owned());
            }
        })
        .0
    }

    /// The name `request` asked for, or `None` once a later request superseded it.
    fn pending_ir(&self, request: u64) -> Option<String> {
        let requests = self.lock_ir_requests();
        if requests.latest == request {
            requests.pending.clone()
        } else {
            None
        }
    }

    fn ir_request_is_latest(&self, request: u64) -> bool {
        self.lock_ir_requests().latest == request
    }

    /// Send `ir` (or a clear, for `None`) to `handle` if `request` is still the latest and
    /// no activation happened since `epoch`. Check and send share the lock, so a newer
    /// request's install always follows this one in the engine's FIFO.
    fn install_ir(
        &self,
        request: u64,
        epoch: u32,
        handle: &EngineHandle,
        ir: Option<PreparedIr>,
    ) -> bool {
        let requests = self.lock_ir_requests();
        if requests.latest != request || self.epoch.load(Ordering::Acquire) != epoch {
            // Dropped after the guard: freeing a convolver need not block a pick.
            drop(requests);
            return false;
        }
        match ir {
            Some(prepared) => handle.swap_ir_convolver(prepared),
            None => handle.clear_ir(),
        }
        true
    }

    /// Queue `LoadIr` for `request` on the background thread.
    pub(crate) fn queue_ir_load(&self, request: u64) {
        if let Some(executor) = self.task_executor.get() {
            executor.execute_background(PluginTask::LoadIr { request });
        } else {
            // `editor()` registers the executor before any backend exists.
            log::debug!("No task executor registered; decoding IR request {request} inline");
            load_ir_task(self, request);
        }
    }
}

struct RustortionPlugin {
    params: Arc<RustortionParams>,
    engine: Option<Engine>,
    engine_handle: Option<EngineHandle>,
    rt_drop_thread: Option<std::thread::JoinHandle<()>>,
    sample_rate: f32,
    shared: Arc<SharedState>,
    last_preset_idx: i32,
    /// `chain_state` generation `process()` last saw, so a load is queued only once.
    last_seen_generation: u64,
    last_ir_gain: f32,
    /// Last IR-bypass value pushed into the engine, or `None` when nothing has
    /// been pushed since activation. `None` rather than a plain `bool` so the
    /// `process()` delta check cannot mistake "carried over from the previous
    /// activation" for "already applied to this engine" — the same hazard
    /// `last_ir_gain`'s `NEG_INFINITY` sentinel guards against.
    last_ir_bypass: Option<bool>,
    /// Host `pitch_shift` last handed to the engine (or found at activation).
    last_pitch: i32,
    /// Host HP/LP params last handed to the engine (or found at activation).
    last_input_filters: InputFilterConfig,
    /// This activation's `SharedState::epoch`.
    epoch: u32,
    active_oversampling: u32,
    input_buf: Vec<f32>,
    output_buf: Vec<f32>,
    /// Built with each engine, so `process()` never creates one.
    meters: Option<LevelMeters>,
    /// The tuner's audio-thread half, built with each engine; fed while `tuner_enabled`.
    tuner: Option<Tuner>,
    /// Latency last reported to the host, so `set_latency_samples` is only
    /// called when it actually changes (it can restart host playback).
    reported_latency: u32,
    /// Config the last engine's FIFO was engaged under at teardown, so the next
    /// activation at that config engages it up front (see `remember_fifo`).
    engaged_fifo: Option<FifoKey>,
    /// One-shot guards so an event on the audio thread is logged once per
    /// activation instead of once per block.
    reported: ReportOnce,
    /// `Engine::rejected_messages` as of the last report; zeroed with each new engine.
    last_rejected: u32,
    editor_state: Arc<IcedEditorState>,
}

/// What the engaged FIFO's latency depends on. Floats are compared as bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FifoKey {
    sample_rate_bits: u32,
    max_buffer_size: u32,
    oversampling_bits: u64,
}

impl FifoKey {
    /// The key of `engine`'s installed samplers at this host config.
    fn of(engine: &Engine, sample_rate: f32, max_buffer_size: u32) -> Self {
        Self {
            sample_rate_bits: sample_rate.to_bits(),
            max_buffer_size,
            oversampling_bits: engine.oversample_factor().to_bits(),
        }
    }
}

/// Bitmask of "already reported" flags. A bitmask rather than a field per
/// event so adding one does not grow the struct, and so the whole set resets in
/// a single store on activation.
#[derive(Default)]
struct ReportOnce(u8);

impl ReportOnce {
    const PROCESS_ERROR: u8 = 1 << 0;
    const NONFINITE: u8 = 1 << 1;
    const FIFO_ENGAGED: u8 = 1 << 2;
    const FAST_PATH: u8 = 1 << 3;
    const OVERSIZED_BLOCK: u8 = 1 << 4;

    /// True the first time `flag` is claimed, false forever after.
    const fn claim(&mut self, flag: u8) -> bool {
        if self.0 & flag == 0 {
            self.0 |= flag;
            true
        } else {
            false
        }
    }

    const fn reset(&mut self) {
        self.0 = 0;
    }
}

impl Default for RustortionPlugin {
    fn default() -> Self {
        Self {
            params: Arc::new(RustortionParams::default()),
            engine: None,
            engine_handle: None,
            rt_drop_thread: None,
            sample_rate: 44100.0,
            shared: Arc::new(SharedState::default()),
            last_preset_idx: -1,
            last_seen_generation: 0,
            last_ir_gain: DEFAULT_IR_GAIN,
            last_ir_bypass: None,
            last_pitch: 0,
            last_input_filters: InputFilterConfig::default(),
            epoch: 0,
            active_oversampling: 1, // 1x (no oversampling)
            input_buf: Vec::new(),
            output_buf: Vec::new(),
            meters: None,
            tuner: None,
            reported_latency: 0,
            engaged_fifo: None,
            reported: ReportOnce::default(),
            last_rejected: 0,
            editor_state: editor::editor_state(),
        }
    }
}

/// Tail length at or above which the plugin reports `KeepAlive` instead of a
/// finite tail, in seconds.
///
/// Reached only by a delay at very high feedback or a reverb at a very large
/// room size — settings whose ring is, in musical terms, self-sustaining. A
/// finite tail there would be a lie the host acts on by suspending mid-ring, so
/// this specific case gets `KeepAlive`. Everything below it reports the real
/// computed figure, and a chain with nothing that rings reports `Normal` so the
/// host can genuinely idle the instance.
const KEEP_ALIVE_THRESHOLD_SECONDS: f32 = 60.0;

/// Format and emit the oversampling-mode message. Lives off the audio thread:
/// the RT side only ever hands over the integers below.
fn log_oversampling_mode(
    engaged: bool,
    block_len: u32,
    chunk_frames: u32,
    latency_before: u32,
    latency_after: u32,
    sample_rate: f32,
) {
    let ms = |frames: u32| {
        if sample_rate > 0.0 {
            f64::from(frames) * 1000.0 / f64::from(sample_rate)
        } else {
            0.0
        }
    };
    if engaged {
        nice_log!(
            "Oversampling FIFO engaged: host block of {block_len} frames is not \
                             an exact multiple of the {chunk_frames}-frame resampler chunk. \
                             Latency {latency_before} frames ({:.2} ms) -> {latency_after} frames \
                             ({:.2} ms). This is permanent for the lifetime of this instance.",
            ms(latency_before),
            ms(latency_after),
        );
    } else {
        log::debug!(
            "Oversampling fast path in use: host block of {block_len} frames is \
                             an exact multiple of the {chunk_frames}-frame resampler chunk, so \
                             the FIFO stays disengaged. Latency {latency_after} frames ({:.2} ms).",
            ms(latency_after),
        );
    }
}

/// Zero every output channel from `from` to the end of the block.
///
/// The host copies input into the output buffer before `process()` runs, so
/// any frame we leave untouched is the unprocessed dry guitar at full level —
/// on a high-gain amp sim that is both wrong and loud. Anywhere we decline to
/// process, we silence instead of returning early.
fn silence(buffer: &mut Buffer, from: usize) {
    for ch in buffer.as_slice().iter_mut() {
        if from < ch.len() {
            ch[from..].fill(0.0);
        }
    }
}

/// The raw input to the tuner (on or off per `tuner`), then Input Level, then the IN meter.
/// Returns whether a non-finite sample was zeroed.
fn prepare_input(
    input_buf: &mut [f32],
    tuner: Option<(&mut Tuner, bool)>,
    input_level: &FloatParam,
    input_meter: Option<&mut PeakMeter>,
) -> bool {
    // The tuner hears the raw input, before Input Level, as the engine's taps the untrimmed
    // input (SG-7); a bad host sample is zeroed before it.
    let mut nonfinite = false;
    for s in input_buf.iter_mut() {
        if !s.is_finite() {
            *s = 0.0;
            nonfinite = true;
        }
    }
    if let Some((tuner, on)) = tuner {
        tuner.set_enabled(on);
        tuner.process(input_buf);
    }
    // A sample the gain overflows is zeroed too, so the IN meter never holds +inf (C3). The
    // IN meter keeps metering while the tuner mutes.
    for s in input_buf.iter_mut() {
        let gained = *s * input_level.smoothed.next();
        if gained.is_finite() {
            *s = gained;
        } else {
            *s = 0.0;
            nonfinite = true;
        }
    }
    if let Some(meter) = input_meter {
        meter.process(input_buf);
    }
    nonfinite
}

/// Sum every input channel into `input_buf` at unity average gain.
fn sum_to_mono(buffer: &Buffer, input_buf: &mut [f32], num_samples: usize) {
    let channel_slices = buffer.as_slice_immutable();
    if channel_slices.is_empty() {
        return;
    }
    #[allow(clippy::cast_precision_loss)] // channel count < 2^24
    let scale = 1.0 / channel_slices.len() as f32;
    for (i, out) in input_buf.iter_mut().enumerate().take(num_samples) {
        let mut sum = 0.0;
        for ch in channel_slices {
            sum += ch[i];
        }
        *out = sum * scale;
    }
}

/// What the audio thread observed about the oversampling path this block.
struct OversamplingEvent {
    engaged_block: Option<usize>,
    fast_path_block: Option<usize>,
    chunk_frames: u32,
    latency_after: u32,
}

/// Install `ir_name`'s cabinet, or clear it for `None`, as IR request `request`.
/// Decodes on the calling thread; a request superseded before or during it installs nothing.
fn install_ir_named(
    shared: &SharedState,
    handle: &EngineHandle,
    request: u64,
    epoch: u32,
    ir_name: Option<&str>,
) {
    let Some(name) = ir_name else {
        shared.install_ir(request, epoch, handle, None);
        return;
    };
    if !shared.ir_request_is_latest(request) {
        return;
    }
    let Some(loader) = shared.ir_loader() else {
        return;
    };
    if let Some(prepared) = ir_helper::decode_ir(&loader, name) {
        shared.install_ir(request, epoch, handle, Some(prepared));
    }
}

/// The `LoadIr` task: decode the editor's pick off the GUI thread and install it unless a
/// later request or an activation superseded it meanwhile. True if it reached the engine.
fn load_ir_task(shared: &SharedState, request: u64) -> bool {
    // Epoch first: an activation after this read fails the install check even if the
    // loader or handle below already belong to the new engine.
    let epoch = shared.epoch.load(Ordering::Acquire);
    let Some(name) = shared.pending_ir(request) else {
        return false;
    };
    let (Some(loader), Some(handle)) = (shared.ir_loader(), shared.engine_handle()) else {
        log::debug!("IR request {request} dropped: no active engine");
        return false;
    };
    ir_helper::decode_ir(&loader, &name)
        .is_some_and(|prepared| shared.install_ir(request, epoch, &handle, Some(prepared)))
}

/// Build `config`'s input filters and send them to the engine. Allocates: never on the audio thread.
fn apply_input_filters(handle: &EngineHandle, config: &InputFilterConfig, sample_rate: f32) {
    use rustortion_core::amp::stages::Stage;
    use rustortion_core::amp::stages::filter::{FilterStage, FilterType};

    // Input filters sit ahead of the upsampler, so they are built at the host
    // rate — not the oversampled rate the amp chain runs at.
    let hp: Option<Box<dyn Stage>> = config.hp_enabled.then(|| {
        Box::new(FilterStage::new(
            FilterType::Highpass,
            config.hp_cutoff,
            sample_rate,
        )) as Box<dyn Stage>
    });
    let lp: Option<Box<dyn Stage>> = config.lp_enabled.then(|| {
        Box::new(FilterStage::new(
            FilterType::Lowpass,
            config.lp_cutoff,
            sample_rate,
        )) as Box<dyn Stage>
    });
    handle.set_input_filters(hp, lp);
}

/// Exact equality, so any host move of an HP/LP param counts as a change.
const fn same_filters(a: &InputFilterConfig, b: &InputFilterConfig) -> bool {
    a.hp_enabled == b.hp_enabled
        && a.lp_enabled == b.lp_enabled
        && a.hp_cutoff.to_bits() == b.hp_cutoff.to_bits()
        && a.lp_cutoff.to_bits() == b.lp_cutoff.to_bits()
}

/// Which cabinet [`do_load_preset`] installs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IrSource {
    /// A preset change: the preset's IR (or none) replaces the saved one.
    Preset,
    /// A restore: the saved pick, else the preset's IR, as the chain branch does.
    Saved,
    /// A fresh insert's pick: as `Saved`, but the persisted name is not written, so a host
    /// load lacking the key never inherits it (DEF-1 B8).
    Fresh,
}

/// Play `preset`: chain, pitch, filters and cabinet.
///
/// Host path rule (ST-2): the host params own Cabinet Level and the IR switch, so the
/// preset's `ir_gain` and `ir_enabled` are not applied here. Only the GUI can write those
/// params; nice-plug has no param write off the GUI (`ProcessContext::set_parameter` is a TODO).
fn do_load_preset(
    handle: &EngineHandle,
    shared: &SharedState,
    sample_rate: f32,
    oversampling_factor: u32,
    preset: &rustortion_core::preset::Preset,
    persisted_ir_name: &Mutex<Option<String>>,
    ir_source: IrSource,
) {
    let epoch = shared.epoch.load(Ordering::Acquire);

    // The persisted name names the cabinet installed below, or is `None` after a fresh pick.
    // A preset change writes the preset's (clearing it for a preset with no IR); a restore keeps the pick.
    let (ir_request, ir_name) = shared.ir_request(None, || {
        let Ok(mut persisted) = persisted_ir_name.lock() else {
            return preset.ir_name.clone();
        };
        match ir_source {
            IrSource::Fresh => return persisted.clone().or_else(|| preset.ir_name.clone()),
            IrSource::Preset => (*persisted).clone_from(&preset.ir_name),
            IrSource::Saved if persisted.is_none() => (*persisted).clone_from(&preset.ir_name),
            IrSource::Saved => {}
        }
        persisted.clone()
    });

    // Stages in the amp chain run at the oversampled rate
    #[allow(clippy::cast_precision_loss)]
    let effective_sr = sample_rate * oversampling_factor as f32;

    // Build amp chain from preset stages
    let mut chain = rustortion_core::amp::chain::AmplifierChain::new();
    for stage_cfg in &preset.stages {
        chain.add_stage(stage_cfg.to_runtime(effective_sr));
    }
    for (i, stage_cfg) in preset.stages.iter().enumerate() {
        if stage_cfg.bypassed() {
            chain.set_bypassed(i, true);
        }
    }
    handle.set_amp_chain(chain);

    shared.send_pitch(preset.pitch_shift_semitones, false);

    install_ir_named(shared, handle, ir_request, epoch, ir_name.as_deref());

    shared.send_filters(&preset.input_filters, sample_rate, false);
}

/// A persisted oversampling factor as a supported power of two in {1, 2, 4, 8, 16}.
/// Corrupted or legacy values round down to the nearest supported factor.
const fn normalize_oversampling(raw: u32) -> u32 {
    match raw {
        16.. => 16,
        8..=15 => 8,
        4..=7 => 4,
        2..=3 => 2,
        _ => 1,
    }
}

/// After an apply that read the chain at editor-write count `edits`: if the editor wrote
/// since, its edit went to the chain the apply then replaced, so install what it wrote.
fn reinstall_editor_writes(
    handle: &EngineHandle,
    params: &RustortionParams,
    edits: u64,
    sample_rate: f32,
    os_factor: u32,
) {
    if params.chain_state.edits() == edits {
        return;
    }
    let Some(stages) = params.chain_state.get() else {
        return;
    };
    #[allow(clippy::cast_precision_loss)]
    let effective_sr = sample_rate * os_factor as f32;
    let mut chain = rustortion_core::amp::chain::AmplifierChain::new();
    for stage_cfg in &stages {
        chain.add_stage(stage_cfg.to_runtime(effective_sr));
    }
    for (i, stage_cfg) in stages.iter().enumerate() {
        if stage_cfg.bypassed() {
            chain.set_bypassed(i, true);
        }
    }
    handle.set_amp_chain(chain);
}

/// Apply the persisted state to an engine: shared by `activate()` and `RestoreHostState`.
///
/// The generation is read before any state and recorded as applied only afterwards,
/// so a host load that lands meanwhile stays pending. Without a handle nothing is recorded.
fn restore_state(
    handle: Option<&EngineHandle>,
    shared: &SharedState,
    params: &RustortionParams,
    sample_rate: f32,
    os_factor: u32,
) {
    let generation = params.chain_state.generation();
    let Some(handle) = handle else { return };
    let loaded = host_load_pending(
        generation,
        shared.applied_generation.load(Ordering::Acquire),
    );
    // After a load this is the loaded chain; otherwise the editor's last write.
    let view = params.chain_state.snapshot();
    let preset_idx = params.preset_idx.value();
    let list = shared.embedded();

    let epoch = shared.epoch.load(Ordering::Acquire);
    let mut resolved = None;

    if let Some(stages) = &view.stages {
        #[allow(clippy::cast_precision_loss)]
        let effective_sr = sample_rate * os_factor as f32;
        let mut chain = rustortion_core::amp::chain::AmplifierChain::new();
        for stage_cfg in stages {
            chain.add_stage(stage_cfg.to_runtime(effective_sr));
        }
        for (i, stage_cfg) in stages.iter().enumerate() {
            if stage_cfg.bypassed() {
                chain.set_bypassed(i, true);
            }
        }
        handle.set_amp_chain(chain);

        // Cabinet: the user's pick, else the current preset's, else none (as `do_load_preset`).
        let preset_ir = view
            .shown_preset(preset_idx, list)
            .and_then(|c| c.preset.ir_name);
        let (ir_request, ir_name) = shared.ir_request(None, || params.saved_ir_or(preset_ir));
        install_ir_named(shared, handle, ir_request, epoch, ir_name.as_deref());

        // A restored chain means the host params describe the saved sound. On a fresh
        // insert they hold defaults, and the preset's own pitch and filters apply.
        shared.send_pitch(params.pitch_shift.value(), false);
        shared.send_filters(&params.input_filters(), sample_rate, false);
    } else {
        // DEF-1: a fresh insert plays the user's last preset; with none in this list, rule 4.
        let fresh = view
            .takes_fresh_pick(preset_idx)
            .then(|| shared.fresh_pick(preset_idx))
            .flatten();
        // Also every replay of an adopted pick (reactivation, editor first): a fresh slot
        // never persists the pick's cabinet, so a later legacy load cannot inherit it (B8).
        let ir_source = if fresh.is_some() || view.fresh {
            IrSource::Fresh
        } else {
            IrSource::Saved
        };
        resolved = fresh
            .map(|current| Resolved {
                current,
                capture: true,
            })
            .or_else(|| resolve_chainless(view.current.as_ref(), preset_idx, list));
        if let Some(r) = &resolved {
            do_load_preset(
                handle,
                shared,
                sample_rate,
                os_factor,
                &r.current.preset,
                &params.ir_name,
                ir_source,
            );
        }
        // What the host set outlives the preset's value (else a restart would undo it).
        if shared.host_owns_pitch.load(Ordering::Relaxed) {
            shared.send_pitch(params.pitch_shift.value(), false);
        }
        if shared.host_owns_filters.load(Ordering::Relaxed) {
            shared.send_filters(&params.input_filters(), sample_rate, false);
        }
    }

    // The host params own cabinet level and switch (see `do_load_preset`). Sent here because
    // on the task path `process()`'s delta checks see no change.
    handle.set_ir_gain(params.ir_gain.value());
    handle.set_ir_bypass(params.ir_bypass.value());
    shared
        .applied_generation
        .store(generation, Ordering::Release);
    reinstall_editor_writes(handle, params, view.edits, sample_rate, os_factor);
    // Before `mark_changed`, whose bump would refuse it.
    adopt_resolved(params, &view, resolved);
    if loaded {
        // The restore may have rewritten the cabinet name; an open editor re-reads it.
        params.chain_state.mark_changed();
    }
    shared.notify_editor();
}

/// Record what a chainless restore resolved by rule 3 or 4 or a fresh pick (not dirtying the
/// project), unless the state changed since `view` was read.
fn adopt_resolved(
    params: &RustortionParams,
    view: &host_state::ChainView,
    resolved: Option<Resolved>,
) {
    if let Some(resolved) = resolved.filter(|r| r.capture) {
        let expected = view.current.as_ref().map(|c| (&c.preset_ref, c.host_idx));
        params
            .chain_state
            .adopt_resolved(view.revision, expected, resolved.current);
    }
}

/// An editor opened before the first activation: make and record the fresh pick now (as the
/// restore would), so the editor shows what `activate` then plays. Writes no `user.json`.
pub(crate) fn ensure_fresh_pick(params: &RustortionParams, shared: &SharedState) {
    let view = params.chain_state.snapshot();
    let preset_idx = params.preset_idx.value();
    if !view.takes_fresh_pick(preset_idx) {
        return;
    }
    if let Some(current) = shared.fresh_pick(preset_idx) {
        params
            .chain_state
            .adopt_resolved(view.revision, None, current);
    }
}

/// The `LoadPreset` task. Yields to a pending host load, which owns `ir_name` and the
/// chain; its restore follows.
fn load_preset_task(
    handle: &EngineHandle,
    shared: &SharedState,
    params: &RustortionParams,
    preset_idx: usize,
) {
    let generation = params.chain_state.generation();
    if host_load_pending(
        generation,
        shared.applied_generation.load(Ordering::Acquire),
    ) {
        return;
    }
    // A live pick: the folder as it is now. An index with no preset leaves the chain alone.
    let Some(current) = i32::try_from(preset_idx)
        .ok()
        .and_then(|i| shared.live_current_at(i))
    else {
        return;
    };
    // The preset plays from now on. Cleared before its chain goes in, so an editor edit
    // that reaches the new chain is refused and repaired (see `PluginBackend`). An edit
    // before the clear is discarded with it, so counting from here is enough.
    let edits = params.chain_state.edits();
    let preset = current.preset.clone();
    let name = current.preset_ref.name.clone();
    if !params.chain_state.clear_for_preset(generation, current) {
        return;
    }
    let sample_rate = f32::from_bits(shared.sample_rate.load(Ordering::Relaxed));
    let os_factor = shared.active_oversampling.load(Ordering::Relaxed);
    do_load_preset(
        handle,
        shared,
        sample_rate,
        os_factor,
        &preset,
        &params.ir_name,
        IrSource::Preset,
    );
    reinstall_editor_writes(handle, params, edits, sample_rate, os_factor);
    // The preset's pitch and filters now play, until the host moves them again.
    shared.host_owns_pitch.store(false, Ordering::Relaxed);
    shared.host_owns_filters.store(false, Ordering::Relaxed);
    // Its cabinet name is written now, so an open editor re-reads it too.
    params.chain_state.mark_changed();
    shared.notify_editor();
    // A host pick is a user pick (DEF-1 Q2). Last, so the preset is heard before the fsync.
    shared.save_last_preset(&name);
}

/// The `ApplyPitch` task. Drops a task queued for a replaced engine and skips a value
/// the engine already runs (a GUI edit or a restore sent it). True if it sent.
fn apply_pitch_task(shared: &SharedState, semitones: i32, epoch: u32) -> bool {
    let sent = shared.epoch.load(Ordering::Acquire) == epoch && {
        shared.host_owns_pitch.store(true, Ordering::Relaxed);
        shared.send_pitch(semitones, true)
    };
    shared.pitch_task_pending.store(false, Ordering::Release);
    if sent {
        shared.notify_editor();
    }
    sent
}

/// The `ApplyInputFilters` task; see [`apply_pitch_task`].
fn apply_filters_task(shared: &SharedState, config: &InputFilterConfig, epoch: u32) -> bool {
    let sent = shared.epoch.load(Ordering::Acquire) == epoch && {
        shared.host_owns_filters.store(true, Ordering::Relaxed);
        let sample_rate = f32::from_bits(shared.sample_rate.load(Ordering::Relaxed));
        shared.send_filters(config, sample_rate, true)
    };
    shared.filter_task_pending.store(false, Ordering::Release);
    if sent {
        shared.notify_editor();
    }
    sent
}

/// The `ChangeOversamplingAndReload` task: new samplers at `factor`, then what plays
/// (the chain, else the preset the restore rules pick) rebuilt at the new effective rate.
fn change_oversampling_task(
    handle: &EngineHandle,
    shared: &SharedState,
    params: &RustortionParams,
    factor: u32,
) {
    let sample_rate = f32::from_bits(shared.sample_rate.load(Ordering::Relaxed));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let sample_rate_usize = sample_rate as usize;
    let max_buf = shared.max_buffer_size.load(Ordering::Relaxed) as usize;
    let samplers = match rustortion_core::audio::samplers::Samplers::new_variable_block(
        max_buf,
        f64::from(factor),
        sample_rate_usize,
    ) {
        Ok(samplers) => samplers,
        Err(e) => {
            nice_log!("Failed to create samplers: {e}");
            return;
        }
    };
    handle.set_samplers(samplers);
    // Update active oversampling AFTER samplers are set,
    // so effective_sample_rate() stays consistent.
    shared.active_oversampling.store(factor, Ordering::Relaxed);

    #[allow(clippy::cast_precision_loss)]
    let effective_sr = sample_rate * factor as f32;
    let view = params.chain_state.snapshot();
    let resolved = if view.stages.is_none() {
        view.chainless(params.preset_idx.value(), shared.embedded())
    } else {
        None
    };
    let stages = view
        .stages
        .as_deref()
        .or_else(|| resolved.as_ref().map(|r| &r.current.preset.stages[..]));
    if let Some(stages) = stages {
        let mut chain = rustortion_core::amp::chain::AmplifierChain::new();
        for cfg in stages {
            chain.add_stage(cfg.to_runtime(effective_sr));
        }
        for (i, cfg) in stages.iter().enumerate() {
            if cfg.bypassed() {
                chain.set_bypassed(i, true);
            }
        }
        handle.set_amp_chain(chain);
    }
    adopt_resolved(params, &view, resolved);
}

/// The `RestoreHostState` task: a host load seen by `process()`, applied unless already applied.
fn restore_host_state(handle: &EngineHandle, shared: &SharedState, params: &RustortionParams) {
    if !host_load_pending(
        params.chain_state.generation(),
        shared.applied_generation.load(Ordering::Acquire),
    ) {
        return;
    }
    let sample_rate = f32::from_bits(shared.sample_rate.load(Ordering::Relaxed));
    let os_factor = shared.active_oversampling.load(Ordering::Relaxed);
    restore_state(Some(handle), shared, params, sample_rate, os_factor);
    // `process()` sees the change and queues `ChangeOversamplingAndReload`,
    // which rebuilds from the stages restored above.
    let loaded_os = normalize_oversampling(params.oversampling_factor.load(Ordering::Relaxed));
    shared
        .requested_oversampling
        .store(loaded_os, Ordering::Relaxed);
}

impl RustortionPlugin {
    /// Queue a host state load, else a preset change from the GUI.
    ///
    /// The load costs one atomic load and a compare per block. Its own `preset_idx`
    /// must not also queue `LoadPreset`, which would reload the preset over it.
    fn queue_state_tasks(&mut self, context: &impl ProcessContext<Self>) {
        let generation = self.params.chain_state.generation();
        let idx = self.params.preset_idx.value();
        // Every index change consumes the GUI's echo, in both branches, so it can never
        // go stale. Two GUI picks inside one period still apply twice; the end state is right.
        let gui_echo = idx != self.last_preset_idx
            && self
                .shared
                .gui_preset_echo
                .swap(NO_PRESET_ECHO, Ordering::AcqRel)
                == idx;
        match block_action(
            generation,
            self.last_seen_generation,
            idx,
            self.last_preset_idx,
        ) {
            BlockAction::RestoreHostState => {
                context.execute_background(PluginTask::RestoreHostState);
            }
            // The GUI already applied the preset it picked.
            BlockAction::LoadPreset if gui_echo => {}
            // Unbounded here: only the task knows the folder's count (a user-only number is ≥ N).
            BlockAction::LoadPreset => {
                if let Ok(i) = usize::try_from(idx) {
                    context.execute_background(PluginTask::LoadPreset(i));
                }
            }
            BlockAction::Nothing => {}
        }
        self.last_seen_generation = generation;
        self.last_preset_idx = idx;
    }

    /// Queue host changes to pitch and the input filters, whose stages are built off the
    /// audio thread. One task per kind in flight: a change meanwhile waits for a later block.
    ///
    /// The task skips a value the engine already runs, so a GUI edit (which moves the
    /// param too) or a host load's restore is not applied twice.
    fn queue_stage_param_tasks(&mut self, context: &impl ProcessContext<Self>) {
        if self.engine_handle.is_none() {
            return;
        }
        let pitch = self.params.pitch_shift.value();
        let filters = self.params.input_filters();
        if pitch != self.last_pitch && !self.shared.pitch_task_pending.swap(true, Ordering::AcqRel)
        {
            // Here as well as in the task, so a deactivation before it runs keeps the claim.
            self.shared.host_owns_pitch.store(true, Ordering::Relaxed);
            context.execute_background(PluginTask::ApplyPitch {
                semitones: pitch,
                epoch: self.epoch,
            });
            self.last_pitch = pitch;
        }
        if !same_filters(&filters, &self.last_input_filters)
            && !self.shared.filter_task_pending.swap(true, Ordering::AcqRel)
        {
            self.shared.host_owns_filters.store(true, Ordering::Relaxed);
            context.execute_background(PluginTask::ApplyInputFilters {
                config: filters,
                epoch: self.epoch,
            });
            self.last_input_filters = filters;
        }
    }

    /// Push changed host parameters into the engine, once per block.
    ///
    /// Every check is gated on a delta, so an untouched parameter costs nothing.
    /// The sentinels reset in [`Plugin::activate`] are what make the first
    /// block of each activation push the real values into the freshly built
    /// engine — that is what stops a setting from silently reverting to the
    /// engine's own default after a disable/re-enable cycle.
    ///
    /// Only parameters whose engine message is allocation-free belong here.
    /// Pitch shift and the input filters have to build stages, so
    /// [`Self::queue_stage_param_tasks`] hands them to the background thread.
    ///
    /// "Allocation-free" covers the success path. `EngineHandle::send` formats a
    /// log line if the bounded channel is full, which would allocate here — the
    /// channel holds 128 and an activation queues a handful, so a full channel
    /// means something upstream is already badly wrong.
    fn apply_host_params(&mut self, block_samples: u32) {
        // Leave the smoother untouched with no engine attached, so the value is
        // not consumed against an engine that never received it.
        // Destructured so the `last_*` writes below borrow disjointly from the
        // handle, without cloning it on the audio thread.
        let Self {
            engine_handle,
            params,
            last_ir_gain,
            last_ir_bypass,
            ..
        } = self;
        let Some(handle) = engine_handle.as_ref() else {
            return;
        };

        let ir_gain = params.ir_gain.smoothed.next_step(block_samples);
        if (ir_gain - *last_ir_gain).abs() > f32::EPSILON {
            handle.set_ir_gain(ir_gain);
            *last_ir_gain = ir_gain;
        }

        // Safe from the RT thread: `SetIrBypass` carries a plain `bool` over the
        // bounded engine channel, so there is nothing to allocate.
        let ir_bypass = params.ir_bypass.value();
        if *last_ir_bypass != Some(ir_bypass) {
            handle.set_ir_bypass(ir_bypass);
            *last_ir_bypass = Some(ir_bypass);
        }
    }

    /// Hand an oversampling-path change to the background thread to log.
    ///
    /// The engine's events are already one-shot; the [`ReportOnce`] latch makes
    /// that belt-and-braces, so a bug upstream can never turn this into a
    /// per-block log. Everything passed is a plain integer — no formatting and
    /// no allocation happens here.
    fn report_oversampling_mode(
        &mut self,
        context: &impl ProcessContext<Self>,
        event: &OversamplingEvent,
    ) {
        let (engaged, block_len) = if let Some(len) = event.engaged_block {
            if !self.reported.claim(ReportOnce::FIFO_ENGAGED) {
                return;
            }
            (true, len)
        } else if let Some(len) = event.fast_path_block {
            if !self.reported.claim(ReportOnce::FAST_PATH) {
                return;
            }
            (false, len)
        } else {
            return;
        };

        context.execute_background(PluginTask::LogOversamplingMode {
            engaged,
            block_len: u32::try_from(block_len).unwrap_or(u32::MAX),
            chunk_frames: event.chunk_frames,
            latency_before: self.reported_latency,
            latency_after: event.latency_after,
            sample_rate: self.sample_rate,
        });
    }

    /// What to report to the host about this instance's tail.
    ///
    /// Derived from what is actually in the chain right now (see
    /// `Engine::tail_seconds`), not from a constant and not from the IR alone —
    /// presets often run with no cab, and delay/reverb ring without one.
    ///
    /// The floor is the plugin's own reported latency: even a chain that does
    /// not ring at all has in-flight audio sitting in the oversampling FIFO and
    /// the pitch shifter, and reporting `Normal` while that is queued would let
    /// the host suspend before it drains.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn tail_status(&self) -> ProcessStatus {
        let Some(engine) = self.engine.as_ref() else {
            return ProcessStatus::Normal;
        };

        let tail_seconds = engine.tail_seconds();
        if tail_seconds >= KEEP_ALIVE_THRESHOLD_SECONDS {
            return ProcessStatus::KeepAlive;
        }

        let ring = (self.sample_rate * tail_seconds) as u32;
        let in_flight = u32::try_from(engine.latency_frames()).unwrap_or(u32::MAX);
        let tail = ring.max(in_flight);

        if tail == 0 {
            // Nothing rings and nothing is buffered: let the host idle us.
            ProcessStatus::Normal
        } else {
            ProcessStatus::Tail(tail)
        }
    }

    /// Build the engine for this host config and wire it up. False if it fails.
    fn install_engine(&mut self, buffer_config: &BufferConfig) -> bool {
        self.reported.reset();
        self.last_rejected = 0;
        // REV-24: the engine built below starts with its own default IR gain,
        // so the `process()` delta check must fire on the very first block to
        // push the real parameter value into it. A sentinel that no gain can
        // equal guarantees that; carrying the previous activation's value over is
        // what used to swallow the correction after a reload. (`NEG_INFINITY`,
        // not `NAN` — a `NaN` comparison is false and would swallow it again.)
        self.last_ir_gain = f32::NEG_INFINITY;
        // Same contract for IR bypass, which had the same defect: the fresh
        // engine below starts unbypassed regardless of what the host has
        // persisted, so the delta check must fire on the first block.
        self.last_ir_bypass = None;
        // A task dropped by a full host queue must not block automation for good.
        self.shared
            .pitch_task_pending
            .store(false, Ordering::Release);
        self.shared
            .filter_task_pending
            .store(false, Ordering::Release);
        // Tasks queued for the previous engine see a different epoch and drop out.
        self.epoch = self
            .shared
            .epoch
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        self.sample_rate = buffer_config.sample_rate;
        self.shared
            .sample_rate
            .store(buffer_config.sample_rate.to_bits(), Ordering::Relaxed);
        self.shared
            .max_buffer_size
            .store(buffer_config.max_buffer_size, Ordering::Relaxed);

        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let sample_rate = buffer_config.sample_rate as usize;
        let max_buffer_size = buffer_config.max_buffer_size as usize;

        let max_ir_samples = sample_rate * DEFAULT_MAX_IR_MS / 1000;
        let ir_cabinet = rustortion_core::ir::cabinet::IrCabinet::new(
            rustortion_core::ir::cabinet::ConvolverType::Fir,
            max_ir_samples,
        );

        // Read oversampling factor from the persisted field.
        let os_factor =
            normalize_oversampling(self.params.oversampling_factor.load(Ordering::Relaxed));
        self.active_oversampling = os_factor;
        self.shared
            .requested_oversampling
            .store(os_factor, Ordering::Relaxed);
        self.shared
            .active_oversampling
            .store(os_factor, Ordering::Relaxed);
        let oversample_factor = f64::from(os_factor);

        match Engine::new_for_plugin(
            sample_rate,
            max_buffer_size,
            Some(ir_cabinet),
            oversample_factor,
        ) {
            Ok((mut engine, handle, rt_drop_rx)) => {
                engine.attach_stage_meters(self.shared.stage_meters.clone());
                let (meters, meter_handles) = LevelMeters::new(sample_rate);
                let (tuner, tuner_handle) = Tuner::new(sample_rate);
                self.engine = Some(engine);
                self.engine_handle = Some(handle.clone());
                self.meters = Some(meters);
                self.tuner = Some(tuner);
                self.rt_drop_thread = Some(std::thread::spawn(move || {
                    rt_drop_rx.run();
                }));

                // Store handle in shared state for background tasks
                self.shared
                    .set_engine(Some((handle, meter_handles, Arc::new(tuner_handle))));

                // Pre-allocate audio buffers
                self.input_buf.resize(max_buffer_size, 0.0);
                self.output_buf.resize(max_buffer_size, 0.0);
                true
            }
            Err(e) => {
                nice_log!("Failed to initialize engine: {e}");
                false
            }
        }
    }

    /// Load the IR loader and user NAM models (disk I/O, main thread).
    fn load_resources(&mut self, buffer_config: &BufferConfig) {
        self.load_resources_from(
            &user_ir_dir(),
            &user_nam_dir(),
            &NAM_SCANNED,
            buffer_config.sample_rate,
        );
    }

    /// [`Self::load_resources`] over the given folders; `nam_scanned` guards the NAM parse.
    fn load_resources_from(
        &self,
        ir_dir: &Path,
        nam_dir: &Path,
        nam_scanned: &Mutex<bool>,
        sample_rate: f32,
    ) {
        // Rebuilt every activation: it resamples to the host rate, and building it only
        // lists the user IR folder (decoding nothing), so new user IRs show up too.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let loader = match IrLoader::new(ir_dir, sample_rate as usize) {
            Ok(loader) => Some(Arc::new(loader)),
            Err(e) => {
                nice_log!("Failed to init IR loader: {e}");
                None
            }
        };
        if let Ok(mut l) = self.shared.ir_loader.lock() {
            *l = loader;
        }

        scan_nam_once(nam_scanned, nam_dir);
    }

    /// A host `preset_idx` change made while deactivated, applied as the `LoadPreset` task
    /// would: the preset's IR, the chain cleared, pitch and filters handed back to the preset.
    ///
    /// `gui_echo` is the GUI pick still armed at activation: that pick already stored its chain.
    /// Residuals: a host change saved while deactivated and reloaded into a fresh instance is
    /// not seen (`last_preset_idx` is -1), so the old chain (or the old IR, chainless) plays.
    /// A GUI pick whose deferred write lands after activation queues `LoadPreset`, which
    /// drops any edit or IR pick made between the pick and that write.
    fn take_host_preset_change(&self, idx: i32, generation: u64, gui_echo: Option<i32>) {
        if idx == self.last_preset_idx
            || self.last_preset_idx < 0
            || gui_echo == Some(idx)
            || host_load_pending(
                generation,
                self.shared.applied_generation.load(Ordering::Acquire),
            )
        {
            return;
        }
        // A live pick, as `LoadPreset`; an index with no preset leaves the chain alone.
        let Some(current) = self.shared.live_current_at(idx) else {
            return;
        };
        // The name before the revision bump, so an editor that resyncs between sees both.
        self.shared.ir_request(None, || {
            if let Ok(mut persisted) = self.params.ir_name.lock() {
                (*persisted).clone_from(&current.preset.ir_name);
            }
        });
        let name = current.preset_ref.name.clone();
        if self
            .params
            .chain_state
            .clear_for_preset(generation, current)
        {
            self.shared.host_owns_pitch.store(false, Ordering::Relaxed);
            self.shared
                .host_owns_filters
                .store(false, Ordering::Relaxed);
            // `activate` already reads the disk; a host pick is a user pick (DEF-1 Q2).
            self.shared.save_last_preset(&name);
        }
    }

    /// Restore the persisted state into the new engine and report its latency.
    fn restore_and_report_latency(
        &mut self,
        context: &impl ActivateContext<Self>,
        gui_echo: Option<i32>,
    ) {
        // Restore the chain, cabinet, pitch and filters. After a host state
        // load the loaded chain wins; otherwise the editor's session chain does.
        let idx = self.params.preset_idx.value();
        // Read before the restore, so a load landing during it is still queued.
        let generation = self.params.chain_state.generation();
        self.take_host_preset_change(idx, generation, gui_echo);
        self.last_preset_idx = idx;
        self.last_seen_generation = generation;
        // The restore applies pitch and filters: host values with a chain, the preset's on a
        // fresh insert. A param that moved since the last activation was set by the host,
        // so it outlives the preset's value too (checked after the preset change above).
        let pitch = self.params.pitch_shift.value();
        if pitch != self.last_pitch {
            self.shared.host_owns_pitch.store(true, Ordering::Relaxed);
        }
        self.last_pitch = pitch;
        let filters = self.params.input_filters();
        if !same_filters(&filters, &self.last_input_filters) {
            self.shared.host_owns_filters.store(true, Ordering::Relaxed);
        }
        self.last_input_filters = filters;
        restore_state(
            self.engine_handle.as_ref(),
            &self.shared,
            &self.params,
            self.sample_rate,
            self.active_oversampling,
        );

        let remembered = self.engaged_fifo.take();
        let Some(engine) = self.engine.as_mut() else {
            context.set_latency_samples(0);
            self.reported_latency = 0;
            return;
        };
        // Apply the restore's messages now, so the figure includes the pitch shifter.
        engine.handle_messages();
        let max_buffer_size = self.shared.max_buffer_size.load(Ordering::Relaxed);
        let pre_engage = remembered
            .is_some_and(|key| key == FifoKey::of(engine, self.sample_rate, max_buffer_size));
        if pre_engage {
            engine.engage_fifo();
        }

        // Report what the first `process()` will see, so it has nothing to re-report.
        let latency = u32::try_from(engine.latency_frames()).unwrap_or(u32::MAX);
        context.set_latency_samples(latency);
        self.reported_latency = latency;
        if pre_engage {
            nice_log!(
                "Oversampling FIFO engaged at activation (it was engaged at this config before). \
                 Latency {latency} frames."
            );
        }
    }

    /// `activate`'s body; `load` stands in for `load_resources` so tests skip its disk I/O.
    fn activate_with(
        &mut self,
        buffer_config: &BufferConfig,
        context: &impl ActivateContext<Self>,
        load: impl FnOnce(&mut Self, &BufferConfig),
    ) -> bool {
        // Build the Triode table here, not on first use inside `process()`. Idempotent.
        rustortion_core::amp::stages::clipper::init();
        // Before `install_engine` overwrites the config the memory is keyed by.
        self.remember_fifo();
        // Order matters: the new-rate loader goes in first, then IR decodes queued for the
        // old engine are superseded, and only then is the new engine published.
        load(self, buffer_config);
        self.shared.ir_request(None, || ());
        // The activation consumes any pending GUI echo; the restore tells its pick from a host change.
        let echo = self
            .shared
            .gui_preset_echo
            .swap(NO_PRESET_ECHO, Ordering::AcqRel);
        if !self.install_engine(buffer_config) {
            return false;
        }
        self.restore_and_report_latency(context, (echo != NO_PRESET_ECHO).then_some(echo));
        true
    }

    /// Remember whether the live engine's FIFO is engaged, keyed by its installed samplers.
    /// An oversampling change still queued is missed; that costs at most one extra restart.
    fn remember_fifo(&mut self) {
        if let Some(engine) = &self.engine {
            let max_buffer_size = self.shared.max_buffer_size.load(Ordering::Relaxed);
            self.engaged_fifo = engine
                .fifo_engaged()
                .then(|| FifoKey::of(engine, self.sample_rate, max_buffer_size));
        }
    }
}

impl Plugin for RustortionPlugin {
    const NAME: &'static str = "Rustortion";
    const VENDOR: &'static str = "OpenSauce";
    const URL: &'static str = "https://github.com/OpenSauce/rustortion";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        // Stereo
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            aux_input_ports: &[],
            aux_output_ports: &[],
            names: PortNames::const_default(),
        },
        // Mono fallback
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(1),
            main_output_channels: NonZeroU32::new(1),
            aux_input_ports: &[],
            aux_output_ports: &[],
            names: PortNames::const_default(),
        },
    ];

    const MIDI_INPUT: MidiConfig = MidiConfig::None;
    const SAMPLE_ACCURATE_AUTOMATION: bool = false;

    type Editor = window_editor::ZoomEditor;
    type SysExMessage = ();
    type BackgroundTask = PluginTask;

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    /// A state saved before Input Level existed loads at unity, even into a live instance.
    fn filter_state(state: &mut PluginState) {
        state
            .params
            .entry(INPUT_LEVEL_ID.to_owned())
            .or_insert(nice_plug::plugin::ParamValue::F32(1.0));
    }

    fn task_executor(&mut self) -> TaskExecutor<Self> {
        let shared = self.shared.clone();
        let params = self.params.clone();

        Box::new(move |task| {
            // Logging tasks carry no engine work, so handle them before the
            // engine-handle lookup (which is `None` once deactivated).
            match task {
                PluginTask::LogRuntimeIssue(msg) => {
                    nice_log!("{msg}");
                    return;
                }
                PluginTask::LogRejectedMessages(count) => {
                    log::warn!("{}", rejected_messages_warning(count));
                    return;
                }
                PluginTask::LogOversamplingMode {
                    engaged,
                    block_len,
                    chunk_frames,
                    latency_before,
                    latency_after,
                    sample_rate,
                } => {
                    log_oversampling_mode(
                        engaged,
                        block_len,
                        chunk_frames,
                        latency_before,
                        latency_after,
                        sample_rate,
                    );
                    return;
                }
                // These clear their latch whether or not an engine is attached.
                PluginTask::ApplyPitch { semitones, epoch } => {
                    apply_pitch_task(&shared, semitones, epoch);
                    return;
                }
                PluginTask::ApplyInputFilters { config, epoch } => {
                    apply_filters_task(&shared, &config, epoch);
                    return;
                }
                PluginTask::LoadIr { request } => {
                    load_ir_task(&shared, request);
                    return;
                }
                // A GUI pick while deactivated is still remembered.
                PluginTask::RememberPreset => {
                    shared.write_remembered_preset();
                    return;
                }
                _ => {}
            }

            let Some(handle) = shared.engine_handle() else {
                return;
            };

            match task {
                PluginTask::LogRuntimeIssue(_)
                | PluginTask::LogRejectedMessages(_)
                | PluginTask::LogOversamplingMode { .. }
                | PluginTask::ApplyPitch { .. }
                | PluginTask::ApplyInputFilters { .. }
                | PluginTask::LoadIr { .. }
                | PluginTask::RememberPreset => {
                    unreachable!("handled above")
                }
                PluginTask::LoadPreset(idx) => load_preset_task(&handle, &shared, &params, idx),
                PluginTask::RestoreHostState => restore_host_state(&handle, &shared, &params),
                PluginTask::ChangeOversamplingAndReload { factor } => {
                    change_oversampling_task(&handle, &shared, &params, factor);
                }
            }
        })
    }

    fn editor(&mut self, async_executor: AsyncExecutor<Self>) -> Option<Self::Editor> {
        // Called once per instance; the backend queues IR decodes on it.
        let _ = self.shared.task_executor.set(async_executor);
        editor::create(
            self.params.clone(),
            self.shared.clone(),
            self.editor_state.clone(),
            self.shared.editor_notifier.clone(),
        )
    }

    fn setup_logger() -> Option<bool> {
        Some(logging::install())
    }

    fn activate(
        &mut self,
        _audio_io_layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        context: &mut impl ActivateContext<Self>,
    ) -> bool {
        self.activate_with(buffer_config, context, Self::load_resources)
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        self.queue_state_tasks(context);
        self.queue_stage_param_tasks(context);

        // Check for oversampling change (read from SharedState, written by GUI)
        let requested_os = self
            .shared
            .requested_oversampling
            .load(Ordering::Relaxed)
            .clamp(1, 16);
        if requested_os != self.active_oversampling {
            context.execute_background(PluginTask::ChangeOversamplingAndReload {
                factor: requested_os,
            });
            self.active_oversampling = requested_os;
        }

        #[allow(clippy::cast_possible_truncation)]
        self.apply_host_params(buffer.samples() as u32);

        let Some(engine) = &mut self.engine else {
            // No engine: mute rather than fall through. The host copies input
            // into the output buffer before calling us, so returning without
            // writing would pass the unprocessed guitar through at full level.
            silence(buffer, 0);
            return self.tail_status();
        };

        {
            // `input_buf`/`output_buf` are sized once in `activate()` to the
            // host's declared `max_buffer_size`. A host that exceeds its own
            // declaration would otherwise panic here on the audio thread and
            // take the DAW down with it, so clamp and silence the excess —
            // dropped frames beat an aborted process.
            let num_samples = buffer.samples().min(self.input_buf.len());
            if num_samples < buffer.samples() {
                silence(buffer, num_samples);
                if self.reported.claim(ReportOnce::OVERSIZED_BLOCK) {
                    context.execute_background(PluginTask::LogRuntimeIssue(
                        "Host supplied a block larger than the max_buffer_size it declared; \
                         the excess frames were silenced",
                    ));
                }
            }

            let input_buf = &mut self.input_buf[..num_samples];
            let output_buf = &mut self.output_buf[..num_samples];

            sum_to_mono(buffer, input_buf, num_samples);

            let tuner_on = self.shared.tuner_enabled();
            let input_nonfinite = prepare_input(
                input_buf,
                self.tuner.as_mut().map(|t| (t, tuner_on)),
                &self.params.input_level,
                self.meters.as_mut().map(|m| &mut m.input),
            );

            // Tuner on: the chain is skipped and frozen, as the engine's own tuner does, but its
            // messages still apply, so everything below (latency included) keeps reporting (C2).
            let failed = if tuner_on {
                engine.handle_messages();
                output_buf.fill(0.0);
                false
            } else {
                engine.process(input_buf, output_buf).is_err()
            };
            let nonfinite = engine.take_nonfinite_seen() || input_nonfinite;
            // An integer compare here; the warning is formatted in the task executor.
            let rejected = engine.rejected_messages();
            if let Some(count) = newly_rejected(self.last_rejected, rejected) {
                self.last_rejected = rejected;
                context.execute_background(PluginTask::LogRejectedMessages(count));
            }
            // Plain integer reads; the message is formatted off the RT thread.
            let engaged_block = engine.take_fifo_engaged_event();
            let fast_path_block = engine.take_fast_path_event();
            let chunk_frames = u32::try_from(engine.resampler_chunk_frames()).unwrap_or(u32::MAX);

            if failed {
                // Never let the host's dry input pass through: with no output
                // written the DAW would hear the unprocessed guitar at full
                // level, which on a high-gain amp sim is both wrong and loud.
                for ch in buffer.as_slice().iter_mut() {
                    ch[..num_samples].fill(0.0);
                }
                if self.reported.claim(ReportOnce::PROCESS_ERROR) {
                    context.execute_background(PluginTask::LogRuntimeIssue(
                        "Engine process error; output muted for the affected blocks",
                    ));
                }
                return self.tail_status();
            }

            if nonfinite && self.reported.claim(ReportOnce::NONFINITE) {
                context.execute_background(PluginTask::LogRuntimeIssue(
                    "Non-finite sample(s) were replaced with silence (input or signal path); \
                     the engine was reset",
                ));
            }

            let latency_after = u32::try_from(engine.latency_frames()).unwrap_or(u32::MAX);

            // Output Level in place, so the OUT meter reads exactly what every channel gets.
            let output_slices = buffer.as_slice();
            for (i, sample) in output_buf.iter_mut().enumerate() {
                *sample *= self.params.output_level.smoothed.next();
                for ch in output_slices.iter_mut() {
                    ch[i] = *sample;
                }
            }
            if let Some(meters) = self.meters.as_mut() {
                meters.output.process(output_buf);
            }

            // Log the oversampling path *before* re-reporting latency, so the
            // message can quote the previous figure as `latency_before`.
            self.report_oversampling_mode(
                context,
                &OversamplingEvent {
                    engaged_block,
                    fast_path_block,
                    chunk_frames,
                    latency_after,
                },
            );

            // Latency changes when the user changes oversampling or pitch
            // shift, or when the FIFO engages, so re-report whenever it moves.
            if latency_after != self.reported_latency {
                context.set_latency_samples(latency_after);
                self.reported_latency = latency_after;
            }
        }

        // Reporting `Normal` unconditionally lets the host suspend us the
        // moment the input goes quiet, chopping the IR, delay, and reverb
        // tails on transport stop. `tail_status` reports `Normal` only when
        // there is genuinely nothing left to hear.
        self.tail_status()
    }

    /// Flush every delay line, filter, buffer and tail in the engine.
    ///
    /// nice-plug calls this after each `activate()` and "at any other time
    /// from the audio thread" — in practice, whenever the host relocates the
    /// transport. `Engine::reset` is written to that contract: it zeroes state
    /// in place and never allocates, locks, or does I/O, so this must not be
    /// rerouted through the engine-rebuild path.
    fn reset(&mut self) {
        if let Some(engine) = self.engine.as_mut() {
            engine.reset();
        }
        if let Some(meters) = self.meters.as_mut() {
            meters.reset();
        }
    }

    fn deactivate(&mut self) {
        // An editor still holding the handles reads silence, not the last block.
        if let Some(mut meters) = self.meters.take() {
            meters.reset();
        }
        self.tuner = None;
        // 1. Unpublish the engine first, so background tasks become no-ops. The IR loader
        //    stays: activation replaces it. The preset list is process-global.
        self.shared.set_engine(None);
        // 2. Drop engine resources, keeping its FIFO state for the next activation
        self.remember_fifo();
        self.engine = None;
        self.engine_handle = None;
        // A reopened editor must not show a reading from before the suspend.
        self.shared.stage_meters.clear();
        // 3. Join rt_drop_thread
        if let Some(thread) = self.rt_drop_thread.take() {
            let _ = thread.join();
        }
    }
}

impl ClapPlugin for RustortionPlugin {
    const CLAP_ID: &'static str = "com.opensauce.rustortion";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Guitar/bass amp simulator");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::AudioEffect,
        ClapFeature::Stereo,
        ClapFeature::Mono,
    ];
}

impl Vst3Plugin for RustortionPlugin {
    const VST3_CLASS_ID: [u8; 16] = *b"RustortionPlugV1";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Fx, Vst3SubCategory::Distortion];
}

nice_export_clap!(RustortionPlugin);
nice_export_vst3!(RustortionPlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use nice_plug::context::process::SendEventError;
    use nice_plug::prelude::{ParamPtr, PluginState};
    use rustortion_core::amp::stages::level::LevelConfig;
    use rustortion_core::preset::stage_config::StageConfig;
    use rustortion_ui::app::SharedApp;
    use rustortion_ui::backend::{NamCatalog, ParamBackend};
    use rustortion_ui::messages::{Message, PresetMessage};
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    const SR: f32 = 48_000.0;

    fn level(gain: f32) -> StageConfig {
        StageConfig::Level(LevelConfig {
            gain,
            bypassed: false,
        })
    }

    /// The persisted chain's gains, or `None` if it is unset.
    fn chain_gains(params: &RustortionParams) -> Option<Vec<f32>> {
        let stages = params.chain_state.get()?;
        Some(
            stages
                .iter()
                .map(|c| match c {
                    StageConfig::Level(l) => l.gain,
                    other => panic!("unexpected stage {other:?}"),
                })
                .collect(),
        )
    }

    /// An editor write by an up-to-date editor.
    fn editor_store(params: &RustortionParams, stages: &[StageConfig]) {
        let revision = params.chain_state.revision();
        assert!(params.chain_state.store_from_editor(stages, revision));
    }

    /// Params whose input filters are off, so an impulse reaches the chain unchanged.
    fn unfiltered_params() -> RustortionParams {
        let params = RustortionParams::default();
        host_sets(&params.hp_enabled, false);
        host_sets(&params.lp_enabled, false);
        params
    }

    /// Peak of an impulse through `engine`: the chain's gain with filters, pitch and
    /// cabinet out of the way.
    fn impulse_gain(engine: &mut Engine) -> f32 {
        let silence = [0.0_f32; 64];
        let mut out = [0.0_f32; 64];
        for _ in 0..4 {
            engine.process(&silence, &mut out).unwrap();
        }
        let mut impulse = [0.0_f32; 64];
        impulse[0] = 1.0;
        engine.process(&impulse, &mut out).unwrap();
        out.iter().fold(0.0_f32, |m, s| m.max(s.abs()))
    }

    /// What the framework does on a host state load, through the real derive.
    fn host_load(params: &RustortionParams, chain_json: &str) {
        let fields: BTreeMap<String, String> =
            [("chain_state".to_owned(), chain_json.to_owned())].into();
        params.deserialize_fields(&fields);
    }

    fn applied(shared: &SharedState) -> u64 {
        shared.applied_generation.load(Ordering::Acquire)
    }

    #[test]
    fn restore_without_an_engine_leaves_the_load_pending() {
        let (shared, params) = (SharedState::default(), RustortionParams::default());
        editor_store(&params, &[level(0.1)]);
        host_load(&params, r#"[{"Level":{"gain":0.7}}]"#);

        restore_state(None, &shared, &params, SR, 1);
        assert_eq!(applied(&shared), 0);
        assert_eq!(chain_gains(&params), Some(vec![0.7]));
    }

    #[test]
    fn restore_applies_a_host_load_over_the_editors_chain() {
        let (shared, params) = (SharedState::default(), unfiltered_params());
        editor_store(&params, &[level(0.1)]);
        host_load(&params, r#"[{"Level":{"gain":0.7}}]"#);
        let (mut engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();

        restore_state(Some(&handle), &shared, &params, SR, 1);
        assert_eq!(applied(&shared), 1);
        assert!((impulse_gain(&mut engine) - 0.7).abs() < 1e-6);
    }

    #[test]
    fn an_editor_write_during_an_apply_is_installed_after_it() {
        let params = unfiltered_params();
        editor_store(&params, &[level(1.0)]);
        let (mut engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();
        let install = |stages: &[StageConfig]| {
            let mut chain = rustortion_core::amp::chain::AmplifierChain::new();
            for stage in stages {
                chain.add_stage(stage.to_runtime(SR));
            }
            handle.set_amp_chain(chain);
        };

        // The apply reads the chain, the editor writes, then the apply installs what it read.
        let (read, edits) = params.chain_state.get_with_edits();
        editor_store(&params, &[level(0.0)]);
        install(&read.unwrap());
        reinstall_editor_writes(&handle, &params, edits, SR, 1);
        assert!(
            impulse_gain(&mut engine) < 1e-6,
            "the engine lost the editor's write"
        );

        // No write meanwhile: the applied chain stays.
        let (_, edits) = params.chain_state.get_with_edits();
        install(&[level(0.5)]);
        reinstall_editor_writes(&handle, &params, edits, SR, 1);
        assert!((impulse_gain(&mut engine) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn restore_of_a_null_chain_leaves_no_chain() {
        let (shared, params) = (SharedState::default(), RustortionParams::default());
        editor_store(&params, &[level(0.1)]);
        host_load(&params, "null");
        let (_engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();

        restore_state(Some(&handle), &shared, &params, SR, 1);
        assert_eq!(applied(&shared), 1);
        assert_eq!(chain_gains(&params), None);
    }

    #[test]
    fn restore_without_a_load_plays_the_editors_chain() {
        let (shared, params) = (SharedState::default(), unfiltered_params());
        editor_store(&params, &[level(0.3)]);
        let (mut engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();

        restore_state(Some(&handle), &shared, &params, SR, 1);
        assert_eq!(applied(&shared), 0);
        assert!((impulse_gain(&mut engine) - 0.3).abs() < 1e-6);
    }

    /// Shared state as `activate()` leaves it: host rate, 1x, the factory list.
    fn activated_shared() -> SharedState {
        let shared = SharedState::default();
        shared.sample_rate.store(SR.to_bits(), Ordering::Relaxed);
        shared
    }

    /// The plugin's factory list, in host order.
    fn factory_presets() -> Vec<rustortion_core::preset::Preset> {
        factory::plugin_presets()
            .entries()
            .iter()
            .map(|e| e.preset.clone())
            .collect()
    }

    /// Give `shared` its own preset list (host order as given) in place of the factory one.
    fn use_presets(shared: &SharedState, presets: Vec<rustortion_core::preset::Preset>) {
        let list: &'static PluginPresets = Box::leak(Box::new(PluginPresets::factory(presets)));
        assert!(shared.embedded.set(list).is_ok(), "list already in use");
    }

    fn saved_ir(params: &RustortionParams) -> Option<String> {
        params.ir_name.lock().unwrap().clone()
    }

    /// Host index of the shipped preset `name`.
    fn factory_idx(name: &str) -> usize {
        factory_presets()
            .iter()
            .position(|p| p.name == name)
            .unwrap_or_else(|| panic!("no factory preset named {name:?}"))
    }

    /// The preset fresh test instances start on: shipped, with no pitch shift.
    fn base_idx() -> usize {
        let idx = factory_idx("Clean");
        assert_eq!(factory_presets()[idx].pitch_shift_semitones, 0);
        idx
    }

    /// [`base_idx`] as the host param's value.
    fn base_param() -> i32 {
        i32::try_from(base_idx()).unwrap()
    }

    #[test]
    fn preset_load_yields_to_a_pending_host_load() {
        let (shared, params) = (activated_shared(), RustortionParams::default());
        let (_engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();
        let presets = factory_presets();
        let idx = presets
            .iter()
            .position(|p| p.ir_name.is_some())
            .expect("a factory preset with a cabinet");
        let preset = &presets[idx];
        *params.ir_name.lock().unwrap() = Some("Loaded".to_owned());
        host_load(&params, r#"[{"Level":{"gain":0.7}}]"#);

        load_preset_task(&handle, &shared, &params, idx);
        assert_eq!(saved_ir(&params).as_deref(), Some("Loaded"));

        shared
            .applied_generation
            .store(params.chain_state.generation(), Ordering::Release);
        load_preset_task(&handle, &shared, &params, idx);
        assert_eq!(saved_ir(&params), preset.ir_name);
    }

    #[test]
    fn host_state_task_without_a_load_changes_nothing() {
        let (shared, params) = (activated_shared(), unfiltered_params());
        let (mut engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();
        editor_store(&params, &[level(0.3)]);
        params.oversampling_factor.store(5, Ordering::Relaxed);

        restore_host_state(&handle, &shared, &params);
        assert!((impulse_gain(&mut engine) - 1.0).abs() < 1e-6, "chain sent");
        assert_eq!(shared.requested_oversampling.load(Ordering::Relaxed), 1);
        assert_eq!(applied(&shared), 0);
    }

    #[test]
    fn host_state_task_applies_the_load_and_requests_its_oversampling() {
        let (shared, params) = (activated_shared(), unfiltered_params());
        let (mut engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();
        editor_store(&params, &[level(0.1)]);
        params.oversampling_factor.store(5, Ordering::Relaxed);
        host_load(&params, r#"[{"Level":{"gain":0.7}}]"#);

        restore_host_state(&handle, &shared, &params);
        assert_eq!(shared.requested_oversampling.load(Ordering::Relaxed), 4);
        assert_eq!(applied(&shared), params.chain_state.generation());
        assert!((impulse_gain(&mut engine) - 0.7).abs() < 1e-6);
    }

    #[test]
    fn oversampling_rounds_down_to_a_supported_factor() {
        let cases = [
            (0, 1),
            (1, 1),
            (3, 2),
            (4, 4),
            (7, 4),
            (8, 8),
            (15, 8),
            (16, 16),
            (u32::MAX, 16),
        ];
        for (raw, expected) in cases {
            assert_eq!(normalize_oversampling(raw), expected, "raw {raw}");
        }
    }

    // --- NP-3: activation reports the latency the first `process()` will see ---

    /// Records the latency `activate` reports.
    #[derive(Default)]
    struct ActivateProbe {
        latency: Cell<Option<u32>>,
    }

    impl ActivateContext<RustortionPlugin> for ActivateProbe {
        fn plugin_api(&self) -> PluginApi {
            PluginApi::Clap
        }
        fn execute(&self, _task: PluginTask) {}
        fn set_latency_samples(&self, samples: u32) {
            self.latency.set(Some(samples));
        }
        fn set_current_voice_capacity(&self, _capacity: u32) {}
    }

    /// Records every latency `process` re-reports and every background task it queues.
    struct ProcessProbe {
        transport: Transport,
        latencies: RefCell<Vec<u32>>,
        tasks: RefCell<Vec<PluginTask>>,
    }

    impl ProcessProbe {
        /// Pre-sized so recording inside `process` never allocates.
        fn new() -> Self {
            Self {
                transport: Transport::new(SR),
                latencies: RefCell::new(Vec::with_capacity(64)),
                tasks: RefCell::new(Vec::with_capacity(256)),
            }
        }
    }

    impl ProcessContext<RustortionPlugin> for ProcessProbe {
        fn plugin_api(&self) -> PluginApi {
            PluginApi::Clap
        }
        fn execute_background(&self, task: PluginTask) {
            self.tasks.borrow_mut().push(task);
        }
        fn execute_gui(&self, _task: PluginTask) {}
        fn transport(&self) -> &Transport {
            &self.transport
        }
        fn next_event(&mut self) -> Option<PluginNoteEvent<RustortionPlugin>> {
            None
        }
        fn try_send_event(
            &mut self,
            _event: PluginNoteEvent<RustortionPlugin>,
        ) -> Result<(), (PluginNoteEvent<RustortionPlugin>, SendEventError)> {
            Ok(())
        }
        fn set_latency_samples(&self, samples: u32) {
            self.latencies.borrow_mut().push(samples);
        }
        fn request_restart(&self) {}
        fn set_current_voice_capacity(&self, _capacity: u32) {}
    }

    /// A plugin whose host params hold `pitch` and `preset` (a host param's value
    /// can't be set safely outside a wrapper, so the default is replaced).
    fn plugin_with_params(pitch: i32, preset: i32) -> RustortionPlugin {
        let params = RustortionParams {
            pitch_shift: IntParam::new(
                "Pitch Shift",
                pitch,
                IntRange::Linear { min: -24, max: 24 },
            ),
            preset_idx: IntParam::new("Preset", preset, IntRange::Linear { min: 0, max: 255 }),
            ..RustortionParams::default()
        };
        RustortionPlugin {
            params: Arc::new(params),
            ..RustortionPlugin::default()
        }
    }

    /// `activate` with no `load_resources` disk I/O (the preset list is compiled in),
    /// then the `reset()` nice-plug issues after activation.
    fn activate_at(plugin: &mut RustortionPlugin, max_buffer_size: u32) -> u32 {
        let config = BufferConfig {
            sample_rate: SR,
            min_buffer_size: None,
            max_buffer_size,
            process_mode: ProcessMode::Realtime,
        };
        let probe = ActivateProbe::default();
        snap_smoothers(&plugin.params);
        assert!(plugin.activate_with(&config, &probe, |_, _| {}));
        plugin.reset();
        probe.latency.get().expect("activate must report a latency")
    }

    /// A host running stereo blocks of `len` frames through one plugin.
    struct Host {
        probe: ProcessProbe,
        channels: Vec<Vec<f32>>,
    }

    impl Host {
        fn new(len: usize) -> Self {
            Self {
                probe: ProcessProbe::new(),
                channels: vec![vec![0.1_f32; len]; 2],
            }
        }

        /// One block; returns the heap operations `process` made.
        fn block(&mut self, plugin: &mut RustortionPlugin) -> u32 {
            let len = self.channels[0].len();
            let mut buffer = Buffer::default();
            // SAFETY: both slices are `len` long and outlive `buffer`.
            unsafe {
                buffer.set_slices(len, |slices| {
                    let (left, right) = self.channels.split_at_mut(1);
                    *slices = vec![&mut left[0][..], &mut right[0][..]];
                });
            }
            let mut aux = AuxiliaryBuffers {
                inputs: &mut [],
                outputs: &mut [],
            };
            let probe = &mut self.probe;
            heap_ops(|| {
                plugin.process(&mut buffer, &mut aux, probe);
            })
        }

        /// The tasks queued since the last call, keeping the probe's capacity.
        fn take_tasks(&self) -> Vec<PluginTask> {
            self.probe.tasks.borrow_mut().drain(..).collect()
        }
    }

    /// Run `blocks` stereo host blocks of `len` frames; returns every latency re-reported.
    fn process_blocks(plugin: &mut RustortionPlugin, len: usize, blocks: usize) -> Vec<u32> {
        let mut host = Host::new(len);
        for _ in 0..blocks {
            host.block(plugin);
        }
        host.probe.latencies.into_inner()
    }

    // --- Heap accounting for the audio-thread checks ---

    /// Counts heap allocations and frees on the current thread while counting is on.
    struct CountingAlloc;

    thread_local! {
        static COUNTING: Cell<bool> = const { Cell::new(false) };
        static HEAP_OPS: Cell<u32> = const { Cell::new(0) };
    }

    fn note_heap_op() {
        // `try_with`: the allocator also runs while thread-locals are torn down.
        let _ = COUNTING.try_with(|on| {
            if on.get() {
                HEAP_OPS.with(|n| n.set(n.get() + 1));
            }
        });
    }

    // SAFETY: every call forwards unchanged to `System`; the counting touches only
    // const-initialised thread-locals, which never allocate.
    unsafe impl GlobalAlloc for CountingAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note_heap_op();
            unsafe { System.alloc(layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            note_heap_op();
            unsafe { System.alloc_zeroed(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            note_heap_op();
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            note_heap_op();
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: CountingAlloc = CountingAlloc;

    /// Heap allocations and frees `f` makes on this thread.
    fn heap_ops(f: impl FnOnce()) -> u32 {
        HEAP_OPS.with(|n| n.set(0));
        COUNTING.with(|on| on.set(true));
        f();
        COUNTING.with(|on| on.set(false));
        HEAP_OPS.with(Cell::get)
    }

    /// What the wrapper does before every `activate`: each smoother snaps to its param.
    fn snap_smoothers(params: &RustortionParams) {
        for (_, ptr, _) in params.param_map() {
            // SAFETY: `ptr` comes from the live params struct; no wrapper runs alongside.
            unsafe { ptr._internal_update_smoother(SR, true) };
        }
    }

    /// Set a host param as the wrapper does on a host change (atomic stores only).
    fn host_sets<P: nice_plug::params::InternalParamMut>(param: &P, value: P::Plain) {
        // SAFETY: the setter only stores atomics; no wrapper is running alongside.
        unsafe {
            param._internal_set_plain_value(value);
        }
    }

    // --- QF-3 item 2: `process()` neither allocates nor lazily initialises ---

    /// The `LogRejectedMessages` counts among `tasks`.
    fn rejected_reports(tasks: &[PluginTask]) -> Vec<u32> {
        tasks
            .iter()
            .filter_map(|t| match t {
                PluginTask::LogRejectedMessages(n) => Some(*n),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn refused_messages_are_reported_once_per_move_without_allocating() {
        let mut plugin = plugin_with_params(0, 0);
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        assert_eq!(rejected_reports(&host.take_tasks()), [] as [u32; 0]);
        let handle = plugin.shared.engine_handle().unwrap();

        handle.remove_stage(99);
        handle.set_stage_bypassed(99, true);
        assert_eq!(host.block(&mut plugin), 0, "reporting a refusal allocated");
        assert_eq!(rejected_reports(&host.take_tasks()), [2]);

        for _ in 0..3 {
            host.block(&mut plugin);
        }
        assert_eq!(
            rejected_reports(&host.take_tasks()),
            [] as [u32; 0],
            "not quiet"
        );

        handle.remove_stage(99);
        host.block(&mut plugin);
        assert_eq!(rejected_reports(&host.take_tasks()), [1]);

        // A fresh engine counts from zero, and so does the report.
        plugin.deactivate();
        activate_at(&mut plugin, 512);
        host.block(&mut plugin);
        host.take_tasks();
        plugin.shared.engine_handle().unwrap().remove_stage(99);
        host.block(&mut plugin);
        assert_eq!(rejected_reports(&host.take_tasks()), [1]);
        plugin.deactivate();
    }

    #[test]
    fn host_preset_change_queues_its_load_without_allocating() {
        let mut plugin = plugin_with_params(0, base_param());
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();

        let other = factory_idx("Crunch");
        host_sets(&plugin.params.preset_idx, i32::try_from(other).unwrap());
        assert_eq!(host.block(&mut plugin), 0, "preset change allocated");
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::LoadPreset(i)] if i == other),
            "{tasks:?}"
        );
        plugin.deactivate();
    }

    #[test]
    fn oversampling_change_queues_its_reload_without_allocating() {
        let mut plugin = plugin_with_params(0, base_param());
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();

        plugin
            .shared
            .requested_oversampling
            .store(2, Ordering::Relaxed);
        assert_eq!(host.block(&mut plugin), 0, "oversampling change allocated");
        let tasks = host.take_tasks();
        assert!(
            matches!(
                tasks[..],
                [PluginTask::ChangeOversamplingAndReload { factor: 2 }]
            ),
            "{tasks:?}"
        );
        plugin.deactivate();
    }

    fn engine_fifo_engaged(plugin: &RustortionPlugin) -> bool {
        plugin.engine.as_ref().expect("activated").fifo_engaged()
    }

    /// A plugin whose restore takes the chain path (the host params apply).
    fn plugin_with_chain(oversampling: u32, pitch: i32) -> RustortionPlugin {
        let plugin = plugin_with_params(pitch, 0);
        editor_store(&plugin.params, &[level(1.0)]);
        plugin
            .params
            .oversampling_factor
            .store(oversampling, Ordering::Relaxed);
        plugin
    }

    /// Pitch shifter STFT delay at the host rate (`engine.rs` `PITCH_SHIFTER_LATENCY_FRAMES`).
    const PITCH_LATENCY: u32 = 2048;

    #[test]
    fn activation_reports_the_pitch_shifter_and_process_does_not_re_report() {
        let mut plugin = plugin_with_chain(1, -2);

        assert_eq!(activate_at(&mut plugin, 512), PITCH_LATENCY);
        assert_eq!(process_blocks(&mut plugin, 512, 4), Vec::<u32>::new());
        plugin.deactivate();

        assert_eq!(activate_at(&mut plugin, 512), PITCH_LATENCY);
        assert_eq!(process_blocks(&mut plugin, 512, 4), Vec::<u32>::new());
        plugin.deactivate();
    }

    #[test]
    fn fresh_insert_reports_the_presets_pitch_shifter() {
        let idx = factory_presets()
            .iter()
            .position(|p| p.pitch_shift_semitones != 0)
            .expect("a factory preset with a pitch shift");
        let mut plugin = plugin_with_params(0, i32::try_from(idx).unwrap());

        assert_eq!(activate_at(&mut plugin, 512), PITCH_LATENCY);
        assert_eq!(process_blocks(&mut plugin, 512, 4), Vec::<u32>::new());
        plugin.deactivate();
    }

    #[test]
    fn no_pitch_at_1x_reports_zero_and_never_re_reports() {
        let mut plugin = plugin_with_chain(1, 0);

        assert_eq!(activate_at(&mut plugin, 512), 0);
        assert_eq!(process_blocks(&mut plugin, 100, 4), Vec::<u32>::new());
        plugin.deactivate();
    }

    #[test]
    fn engaged_fifo_carries_over_to_a_reactivation_at_the_same_config() {
        let mut plugin = plugin_with_chain(4, 0);

        let disengaged = activate_at(&mut plugin, 512);
        let reported = process_blocks(&mut plugin, 100, 3);
        assert_eq!(
            reported.len(),
            1,
            "the ragged block re-reports once: {reported:?}"
        );
        let engaged = reported[0];
        assert!(engaged > disengaged, "{disengaged} -> {engaged}");
        plugin.deactivate();

        assert_eq!(activate_at(&mut plugin, 512), engaged);
        assert!(engine_fifo_engaged(&plugin), "engaged before any block");
        assert_eq!(process_blocks(&mut plugin, 100, 3), Vec::<u32>::new());
        assert_eq!(process_blocks(&mut plugin, 512, 3), Vec::<u32>::new());
        plugin.deactivate();

        // A different max_buffer_size is a different prefill: start disengaged...
        assert_eq!(activate_at(&mut plugin, 1024), disengaged);
        assert!(!engine_fifo_engaged(&plugin));
        plugin.deactivate();

        // ...and that cleared the memory for the original config too.
        assert_eq!(activate_at(&mut plugin, 512), disengaged);
        assert!(!engine_fifo_engaged(&plugin));
        plugin.deactivate();
    }

    #[test]
    fn engaged_fifo_does_not_carry_over_to_another_oversampling_factor() {
        let mut plugin = plugin_with_chain(4, -2);

        activate_at(&mut plugin, 512);
        assert_eq!(process_blocks(&mut plugin, 100, 1).len(), 1);
        plugin.deactivate();

        plugin
            .params
            .oversampling_factor
            .store(2, Ordering::Relaxed);
        activate_at(&mut plugin, 512);
        assert!(!engine_fifo_engaged(&plugin));
        plugin.deactivate();
    }

    #[test]
    fn reactivation_without_deactivate_still_carries_the_fifo_over() {
        let mut plugin = plugin_with_chain(4, -2);

        activate_at(&mut plugin, 512);
        let engaged = process_blocks(&mut plugin, 100, 2)[0];

        assert_eq!(activate_at(&mut plugin, 512), engaged);
        assert!(engine_fifo_engaged(&plugin));
        assert_eq!(process_blocks(&mut plugin, 100, 2), Vec::<u32>::new());
        plugin.deactivate();
    }

    // --- QF-3 item 3: host automation of pitch and the input filters ---

    /// A fresh instance on [`base_idx`] at 1x, activated and one block in.
    fn running_plugin() -> (RustortionPlugin, Host) {
        let mut plugin = plugin_with_params(0, base_param());
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        (plugin, host)
    }

    fn pitch_tasks(tasks: &[PluginTask]) -> Vec<i32> {
        tasks
            .iter()
            .filter_map(|t| match t {
                PluginTask::ApplyPitch { semitones, .. } => Some(*semitones),
                _ => None,
            })
            .collect()
    }

    fn filter_tasks(tasks: &[PluginTask]) -> Vec<InputFilterConfig> {
        tasks
            .iter()
            .filter_map(|t| match t {
                PluginTask::ApplyInputFilters { config, .. } => Some(*config),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn activation_leaves_a_fresh_inserts_preset_pitch_and_filters_alone() {
        // The host params hold defaults here; re-asserting them would undo the preset's pitch.
        let idx = factory_presets()
            .iter()
            .position(|p| p.pitch_shift_semitones != 0)
            .expect("a factory preset with a pitch shift");
        let mut plugin = plugin_with_params(0, i32::try_from(idx).unwrap());
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        for _ in 0..3 {
            host.block(&mut plugin);
        }
        let tasks = host.take_tasks();
        assert!(pitch_tasks(&tasks).is_empty(), "{tasks:?}");
        assert!(filter_tasks(&tasks).is_empty(), "{tasks:?}");
        plugin.deactivate();
    }

    #[test]
    fn host_pitch_change_queues_one_task_with_the_new_value() {
        let (mut plugin, mut host) = running_plugin();
        assert!(pitch_tasks(&host.take_tasks()).is_empty());

        host_sets(&plugin.params.pitch_shift, 5);
        assert_eq!(host.block(&mut plugin), 0, "queueing allocated");
        assert_eq!(pitch_tasks(&host.take_tasks()), [5]);

        host.block(&mut plugin);
        assert_eq!(pitch_tasks(&host.take_tasks()), Vec::<i32>::new());
        plugin.deactivate();
    }

    #[test]
    fn pitch_ramp_while_a_task_is_pending_queues_only_the_latest_value() {
        let (mut plugin, mut host) = running_plugin();
        host_sets(&plugin.params.pitch_shift, 1);
        host.block(&mut plugin);
        assert_eq!(pitch_tasks(&host.take_tasks()), [1]);

        for semitones in 2..=7 {
            host_sets(&plugin.params.pitch_shift, semitones);
            assert_eq!(host.block(&mut plugin), 0, "queueing allocated");
        }
        assert_eq!(pitch_tasks(&host.take_tasks()), Vec::<i32>::new());

        plugin.task_executor()(PluginTask::ApplyPitch {
            semitones: 1,
            epoch: plugin.epoch,
        });
        host.block(&mut plugin);
        assert_eq!(pitch_tasks(&host.take_tasks()), [7]);
        plugin.deactivate();
    }

    #[test]
    fn executed_pitch_task_reaches_the_engine_and_its_latency() {
        let (mut plugin, mut host) = running_plugin();
        assert_eq!(*host.probe.latencies.borrow(), Vec::<u32>::new());

        host_sets(&plugin.params.pitch_shift, -3);
        host.block(&mut plugin);
        let executor = plugin.task_executor();
        for task in host.take_tasks() {
            executor(task);
        }
        assert!(!plugin.shared.pitch_task_pending.load(Ordering::Acquire));

        host.block(&mut plugin);
        assert_eq!(*host.probe.latencies.borrow(), [PITCH_LATENCY]);
        plugin.deactivate();
    }

    #[test]
    fn host_filter_changes_queue_one_task_and_coalesce() {
        let (mut plugin, mut host) = running_plugin();
        host_sets(&plugin.params.lp_cutoff, 5000.0);
        assert_eq!(host.block(&mut plugin), 0, "queueing allocated");
        let queued = filter_tasks(&host.take_tasks());
        assert_eq!(queued.len(), 1, "{queued:?}");
        assert!((queued[0].lp_cutoff - 5000.0).abs() < 1e-3);
        assert_eq!(queued[0].hp_enabled, plugin.params.hp_enabled.value());

        for cutoff in [6000.0, 7000.0, 8000.0] {
            host_sets(&plugin.params.lp_cutoff, cutoff);
            host.block(&mut plugin);
        }
        host_sets(&plugin.params.hp_enabled, false);
        host.block(&mut plugin);
        assert!(filter_tasks(&host.take_tasks()).is_empty());

        plugin.task_executor()(PluginTask::ApplyInputFilters {
            config: queued[0],
            epoch: plugin.epoch,
        });
        assert!(!plugin.shared.filter_task_pending.load(Ordering::Acquire));
        host.block(&mut plugin);
        let queued = filter_tasks(&host.take_tasks());
        assert_eq!(queued.len(), 1, "{queued:?}");
        assert!((queued[0].lp_cutoff - 8000.0).abs() < 1e-3);
        assert!(!queued[0].hp_enabled);

        host.block(&mut plugin);
        assert!(filter_tasks(&host.take_tasks()).is_empty());
        plugin.deactivate();
    }

    /// Run `tasks` as the background thread would; returns how many pitch/filter
    /// tasks actually sent to the engine.
    fn execute(plugin: &mut RustortionPlugin, tasks: Vec<PluginTask>) -> usize {
        let executor = plugin.task_executor();
        let mut sent = 0;
        for task in tasks {
            let did_send = match task {
                PluginTask::ApplyPitch { semitones, epoch } => {
                    apply_pitch_task(&plugin.shared, semitones, epoch)
                }
                PluginTask::ApplyInputFilters { config, epoch } => {
                    apply_filters_task(&plugin.shared, &config, epoch)
                }
                other => {
                    executor(other);
                    false
                }
            };
            sent += usize::from(did_send);
        }
        sent
    }

    #[test]
    fn a_host_load_with_a_chain_applies_its_pitch_and_filters_once() {
        let (mut plugin, mut host) = running_plugin();
        host_load(&plugin.params, r#"[{"Level":{"gain":0.7}}]"#);
        host_sets(&plugin.params.pitch_shift, 4);
        host_sets(&plugin.params.lp_cutoff, 3000.0);

        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks.first(), Some(PluginTask::RestoreHostState)),
            "{tasks:?}"
        );
        // The restore applies the loaded params; the queued tasks find them running.
        assert_eq!(execute(&mut plugin, tasks), 0);
        assert_eq!(plugin.shared.applied_pitch(), Some(4));
        let applied = plugin.shared.applied_filters().expect("filters sent");
        assert!(same_filters(&applied, &plugin.params.input_filters()));

        host.block(&mut plugin);
        assert!(host.take_tasks().is_empty());
        plugin.deactivate();
    }

    #[test]
    fn a_host_load_without_a_chain_keeps_the_hosts_pitch() {
        let (mut plugin, mut host) = running_plugin();
        host_load(&plugin.params, "null");
        host_sets(&plugin.params.pitch_shift, 4);

        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        assert_eq!(plugin.shared.applied_pitch(), Some(4));
        plugin.deactivate();

        assert_eq!(activate_at(&mut plugin, 512), PITCH_LATENCY);
        plugin.deactivate();
    }

    #[test]
    fn host_pitch_on_a_chainless_instance_survives_reactivation() {
        // The latency change from installing the shifter is what makes a CLAP host restart us.
        let (mut plugin, mut host) = running_plugin();
        host_sets(&plugin.params.pitch_shift, 5);
        host.block(&mut plugin);
        let executor = plugin.task_executor();
        for task in host.take_tasks() {
            executor(task);
        }
        host.block(&mut plugin);
        plugin.deactivate();

        assert_eq!(activate_at(&mut plugin, 512), PITCH_LATENCY);
        plugin.deactivate();
    }

    #[test]
    fn host_filters_on_a_chainless_instance_survive_reactivation() {
        let (mut plugin, mut host) = running_plugin();
        host_sets(&plugin.params.lp_cutoff, 5000.0);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        plugin.deactivate();

        activate_at(&mut plugin, 512);
        let applied = plugin.shared.applied_filters().expect("filters sent");
        assert!(same_filters(&applied, &plugin.params.input_filters()));
        assert_eq!(applied.lp_cutoff.to_bits(), 5000.0_f32.to_bits());
        plugin.deactivate();
    }

    #[test]
    fn a_preset_load_hands_pitch_back_to_the_preset() {
        let idx = factory_presets()
            .iter()
            .position(|p| p.pitch_shift_semitones != 0)
            .expect("a factory preset with a pitch shift");
        let preset_pitch = factory_presets()[idx].pitch_shift_semitones;
        let (mut plugin, mut host) = running_plugin();
        host_sets(&plugin.params.pitch_shift, 5);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());

        host_sets(&plugin.params.preset_idx, i32::try_from(idx).unwrap());
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        assert_eq!(plugin.shared.applied_pitch(), Some(preset_pitch));
        plugin.deactivate();

        activate_at(&mut plugin, 512);
        assert_eq!(plugin.shared.applied_pitch(), Some(preset_pitch));
        plugin.deactivate();
    }

    #[test]
    fn a_task_queued_for_a_replaced_engine_is_dropped() {
        let (mut plugin, mut host) = running_plugin();
        host_sets(&plugin.params.pitch_shift, 5);
        host.block(&mut plugin);
        let stale = host.take_tasks();
        assert_eq!(pitch_tasks(&stale), [5]);
        plugin.deactivate();

        host_sets(&plugin.params.pitch_shift, 7);
        activate_at(&mut plugin, 512);
        assert_eq!(plugin.shared.applied_pitch(), Some(7));

        assert_eq!(execute(&mut plugin, stale), 0);
        assert_eq!(plugin.shared.applied_pitch(), Some(7));
        assert!(!plugin.shared.pitch_task_pending.load(Ordering::Acquire));
        plugin.deactivate();
    }

    // --- m3: indices that resolve to no preset ---

    /// No bound on the audio thread: the task decides (a user-only number is ≥ N).
    #[test]
    fn process_queues_any_in_range_index_without_allocating() {
        let (mut plugin, mut host) = running_plugin();
        host.take_tasks();
        for idx in [200, 255, 12] {
            host_sets(&plugin.params.preset_idx, idx);
            assert_eq!(host.block(&mut plugin), 0, "queueing {idx} allocated");
            let tasks = host.take_tasks();
            let expected = usize::try_from(idx).unwrap();
            assert!(
                matches!(tasks[..], [PluginTask::LoadPreset(i)] if i == expected),
                "{idx}: {tasks:?}"
            );
        }
        plugin.deactivate();
    }

    #[test]
    fn preset_load_ignores_an_index_with_no_preset() {
        let (shared, params) = (activated_shared(), RustortionParams::default());
        let (_engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();
        *params.ir_name.lock().unwrap() = Some("Kept".to_owned());
        shared.host_owns_pitch.store(true, Ordering::Relaxed);

        assert!(factory_presets().len() < 200);
        load_preset_task(&handle, &shared, &params, 200);
        assert_eq!(saved_ir(&params).as_deref(), Some("Kept"));
        assert!(shared.host_owns_pitch.load(Ordering::Relaxed));
    }

    // --- GUI edits and the editor's start-up ---

    /// A host for GUI gestures: counts parameter writes and, if `applies`, applies them
    /// as nice-plug does once the host takes the event.
    #[derive(Default)]
    struct TestHost {
        applies: bool,
        /// Queue writes until [`TestHost::flush`], as CLAP and VST3 do while processing.
        defers: bool,
        queued: Mutex<Vec<(ParamPtr, f32)>>,
        writes: std::sync::atomic::AtomicUsize,
        begins: std::sync::atomic::AtomicUsize,
        ends: std::sync::atomic::AtomicUsize,
    }

    impl TestHost {
        fn deferring() -> Arc<Self> {
            Arc::new(Self {
                defers: true,
                ..Self::default()
            })
        }

        /// Apply the queued writes in order, as the end of a process cycle does.
        fn flush(&self) {
            for (param, normalized) in self.queued.lock().unwrap().drain(..) {
                // SAFETY: `param` comes from the plugin's live params struct.
                unsafe {
                    param._internal_set_normalized_value(normalized);
                }
            }
        }
    }

    impl nice_plug::context::gui::GuiContextInner for TestHost {
        fn plugin_api(&self) -> PluginApi {
            PluginApi::Clap
        }
        unsafe fn raw_begin_set_parameter(&self, _param: ParamPtr) {
            self.begins.fetch_add(1, Ordering::Relaxed);
        }
        unsafe fn raw_set_parameter_normalized(&self, param: ParamPtr, normalized: f32) {
            self.writes.fetch_add(1, Ordering::Relaxed);
            if self.defers {
                self.queued.lock().unwrap().push((param, normalized));
            } else if self.applies {
                // SAFETY: `param` comes from the plugin's live params struct.
                unsafe {
                    param._internal_set_normalized_value(normalized);
                }
            }
        }
        unsafe fn raw_end_set_parameter(&self, _param: ParamPtr) {
            self.ends.fetch_add(1, Ordering::Relaxed);
        }
        fn get_state(&self) -> PluginState {
            unreachable!("no test reads the state")
        }
        fn set_state(&self, _state: PluginState) {}
        fn request_restart(&self) {}
    }

    fn gui_backend(plugin: &RustortionPlugin) -> backend::PluginBackend {
        let host = Arc::new(TestHost {
            applies: true,
            ..TestHost::default()
        });
        backend::PluginBackend::new(
            plugin.params.clone(),
            nice_plug::context::gui::GuiContext::new(host),
            plugin.shared.clone(),
        )
    }

    #[test]
    fn a_gui_pitch_change_reaches_the_engine_once() {
        let (mut plugin, mut host) = running_plugin();
        gui_backend(&plugin).set_pitch_shift(3);
        assert_eq!(plugin.shared.applied_pitch(), Some(3));
        assert_eq!(plugin.params.pitch_shift.value(), 3);

        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert_eq!(pitch_tasks(&tasks), [3]);
        assert_eq!(execute(&mut plugin, tasks), 0, "re-sent the GUI's pitch");
        plugin.deactivate();
    }

    #[test]
    fn a_host_change_after_a_gui_change_still_reaches_the_engine() {
        let (mut plugin, mut host) = running_plugin();
        gui_backend(&plugin).set_pitch_shift(3);
        host_sets(&plugin.params.pitch_shift, 5);

        host.block(&mut plugin);
        assert_eq!(execute(&mut plugin, host.take_tasks()), 1);
        assert_eq!(plugin.shared.applied_pitch(), Some(5));
        plugin.deactivate();
    }

    #[test]
    fn a_gui_cutoff_change_reaches_the_engine_once() {
        let (mut plugin, mut host) = running_plugin();
        // A cutoff whose normalised round trip through the param is not bit-exact.
        let p = &plugin.params.lp_cutoff;
        let cutoff = (0..4000)
            .map(|i: u16| f32::from(i).mul_add(0.37, 7000.0))
            .find(|&v| p.preview_plain(p.preview_normalized(v)).to_bits() != v.to_bits())
            .expect("a cutoff that does not round-trip exactly");
        let config = InputFilterConfig {
            lp_cutoff: cutoff,
            ..plugin.params.input_filters()
        };
        gui_backend(&plugin).set_input_filter(&config);

        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert_eq!(filter_tasks(&tasks).len(), 1, "{tasks:?}");
        assert_eq!(execute(&mut plugin, tasks), 0, "re-sent the GUI's filters");
        plugin.deactivate();
    }

    fn stages_json(stages: &[StageConfig]) -> serde_json::Value {
        serde_json::to_value(stages).unwrap()
    }

    #[test]
    fn opening_the_editor_shows_the_running_chain_and_sends_nothing() {
        let pitched = factory_presets()
            .iter()
            .position(|p| p.pitch_shift_semitones != 0 && !p.stages.is_empty())
            .expect("a factory preset with a pitch shift and stages");
        for idx in [base_idx(), pitched] {
            let mut plugin = plugin_with_params(0, i32::try_from(idx).unwrap());
            activate_at(&mut plugin, 512);
            let preset = factory_presets().remove(idx);
            assert!(!preset.stages.is_empty(), "preset {idx} has stages to show");
            let generation = plugin.params.chain_state.generation();

            let host = Arc::new(TestHost::default());
            let gui = nice_plug::context::gui::GuiContext::new(host.clone());
            let app = editor::startup(&plugin.params, &plugin.shared, gui);

            assert_eq!(stages_json(&app.stages), stages_json(&preset.stages));
            assert_eq!(
                app.preset_handler.selected_preset_name(),
                Some(preset.name.as_str())
            );
            assert_eq!(
                app.pitch_shift_control.get_semitones(),
                preset.pitch_shift_semitones
            );
            assert!(same_filters(
                &app.input_filter_config,
                &preset.input_filters
            ));
            assert_eq!(app.ir_cabinet_control.get_selected_ir(), preset.ir_name);

            // Nothing went to the host or the engine, and no chain was persisted.
            assert_eq!(host.writes.load(Ordering::Relaxed), 0);
            assert_eq!(plugin.params.chain_state.generation(), generation);
            assert!(plugin.params.chain_state.get().is_none());
            assert_eq!(
                plugin.shared.applied_pitch(),
                Some(preset.pitch_shift_semitones)
            );
            plugin.deactivate();
        }
    }

    // --- ST-1: `chain_state` is what plays; the editor follows host changes ---

    fn pitched_preset() -> (usize, rustortion_core::preset::Preset) {
        let presets = factory_presets();
        let idx = presets
            .iter()
            .position(|p| p.pitch_shift_semitones != 0)
            .expect("a factory preset with a pitch shift");
        (idx, presets[idx].clone())
    }

    fn editor_on(
        plugin: &RustortionPlugin,
        host: &Arc<TestHost>,
    ) -> SharedApp<backend::PluginBackend> {
        let gui = nice_plug::context::gui::GuiContext::new(host.clone());
        editor::startup(&plugin.params, &plugin.shared, gui)
    }

    /// Output energy of the last `measured` of `blocks` sine blocks: zero only if the
    /// chain is silent once earlier audio has drained from the shifter and FIFO.
    fn output_energy(
        plugin: &mut RustortionPlugin,
        host: &mut Host,
        blocks: usize,
        measured: usize,
    ) -> f32 {
        // No wrapper initialised the output smoother, so it would start at zero.
        let output = &plugin.params.output_level;
        output.smoothed.reset(output.value());
        let mut energy = 0.0;
        for block in 0..blocks {
            for channel in &mut host.channels {
                for (i, s) in channel.iter_mut().enumerate() {
                    *s = 0.1 * (f32::from(u16::try_from(i).unwrap()) * 0.0576).sin();
                }
            }
            host.block(plugin);
            if block >= blocks - measured {
                energy += host.channels[0].iter().map(|s| s * s).sum::<f32>();
            }
        }
        energy
    }

    /// A running plugin whose chain is one muting stage, restored at activation (on main
    /// that also seeded the session chain).
    fn plugin_with_silent_chain() -> (RustortionPlugin, Host) {
        let mut plugin = plugin_with_params(0, base_param());
        editor_store(&plugin.params, &[level(0.0)]);
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();
        (plugin, host)
    }

    /// [`plugin_with_silent_chain`], then the host moves `preset_idx` to the pitched preset.
    fn after_host_preset_change() -> (RustortionPlugin, Host, rustortion_core::preset::Preset) {
        let (mut plugin, mut host) = plugin_with_silent_chain();
        let (idx, preset) = pitched_preset();
        host_sets(&plugin.params.preset_idx, i32::try_from(idx).unwrap());
        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::LoadPreset(i)] if i == idx),
            "{tasks:?}"
        );
        execute(&mut plugin, tasks);
        (plugin, host, preset)
    }

    #[test]
    fn a_host_preset_change_clears_the_chain_and_the_editor_shows_the_preset() {
        let generation = RustortionParams::default().chain_state.generation();
        let (mut plugin, mut host, preset) = after_host_preset_change();
        assert!(plugin.params.chain_state.get().is_none());
        assert_eq!(plugin.params.chain_state.generation(), generation);
        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            !tasks
                .iter()
                .any(|t| matches!(t, PluginTask::RestoreHostState)),
            "{tasks:?}"
        );

        let app = editor_on(&plugin, &Arc::new(TestHost::default()));
        assert_eq!(stages_json(&app.stages), stages_json(&preset.stages));
        assert_eq!(
            app.preset_handler.selected_preset_name(),
            Some(preset.name.as_str())
        );
        plugin.deactivate();
    }

    #[test]
    fn an_oversampling_change_after_a_host_preset_change_rebuilds_the_preset() {
        let (mut plugin, mut host, _preset) = after_host_preset_change();
        plugin
            .shared
            .requested_oversampling
            .store(2, Ordering::Relaxed);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        assert!(
            output_energy(&mut plugin, &mut host, 24, 4) > 0.0,
            "the old chain plays"
        );
        plugin.deactivate();
    }

    #[test]
    fn a_reactivation_after_a_host_preset_change_plays_the_preset_and_its_pitch() {
        let (mut plugin, _host, preset) = after_host_preset_change();
        plugin.deactivate();
        activate_at(&mut plugin, 512);
        assert_eq!(
            plugin.shared.applied_pitch(),
            Some(preset.pitch_shift_semitones)
        );
        let mut host = Host::new(512);
        assert!(
            output_energy(&mut plugin, &mut host, 16, 4) > 0.0,
            "the old chain plays"
        );
        plugin.deactivate();
    }

    #[test]
    fn a_project_saved_after_a_host_preset_change_reopens_on_the_preset() {
        let (mut plugin, _host, preset) = after_host_preset_change();
        let fields = plugin.params.serialize_fields();
        assert_eq!(fields["chain_state"], "null");
        plugin.deactivate();

        // The pitch param stays 0: a chainless reload treats a nonzero one as host-owned.
        let (idx, _) = pitched_preset();
        let mut reopened = plugin_with_params(0, i32::try_from(idx).unwrap());
        reopened.params.deserialize_fields(&fields);
        activate_at(&mut reopened, 512);
        assert_eq!(
            reopened.shared.applied_pitch(),
            Some(preset.pitch_shift_semitones)
        );
        let mut host = Host::new(512);
        assert!(
            output_energy(&mut reopened, &mut host, 16, 4) > 0.0,
            "the old chain plays"
        );
        reopened.deactivate();
    }

    #[test]
    fn a_gui_preset_pick_is_applied_once() {
        let (mut plugin, mut host) = running_plugin();
        host.take_tasks();
        let gui = TestHost::deferring();
        let backend = backend::PluginBackend::new(
            plugin.params.clone(),
            nice_plug::context::gui::GuiContext::new(gui.clone()),
            plugin.shared.clone(),
        );
        let (picked, hosted) = (factory_idx("Crunch"), factory_idx("High Gain"));
        gui_pick(&backend, "Crunch");
        gui.flush();
        assert_eq!(
            plugin.params.preset_idx.value(),
            i32::try_from(picked).unwrap()
        );
        assert_eq!(host.block(&mut plugin), 0, "the echo check allocated");
        let tasks = host.take_tasks();
        assert!(
            !tasks.iter().any(|t| matches!(t, PluginTask::LoadPreset(_))),
            "{tasks:?}"
        );

        // A host change afterwards still loads.
        host_sets(&plugin.params.preset_idx, i32::try_from(hosted).unwrap());
        host.block(&mut plugin);
        assert!(matches!(host.take_tasks()[..], [PluginTask::LoadPreset(i)] if i == hosted));
        plugin.deactivate();
    }

    #[test]
    fn a_gui_preset_pick_survives_the_dirty_mark_that_follows_it() {
        let (mut plugin, mut host) = running_plugin();
        let gui = TestHost::deferring();
        let mut app = editor_on(&plugin, &gui);
        let idx = factory_idx("Crunch");
        let preset = factory_presets().remove(idx);
        // What a pick does: select and write the index, then deliver the preset's stages.
        let _ = editor::apply_ui(
            &mut app,
            Message::Preset(PresetMessage::Select(preset.name)),
        );
        let _ = app.update(Message::SetStages(preset.stages));
        gui.flush();
        assert_eq!(
            plugin.params.preset_idx.value(),
            i32::try_from(idx).unwrap(),
            "the pick was reverted"
        );
        host.block(&mut plugin);
        plugin.deactivate();
    }

    #[test]
    fn a_quick_re_pick_leaves_no_stale_echo() {
        let (mut plugin, mut host) = running_plugin();
        host.take_tasks();
        let gui = TestHost::deferring();
        let backend = backend::PluginBackend::new(
            plugin.params.clone(),
            nice_plug::context::gui::GuiContext::new(gui.clone()),
            plugin.shared.clone(),
        );
        // Pick another, then back, inside one period: the audio thread never sees the other.
        let other = factory_idx("Crunch");
        gui_pick(&backend, "Crunch");
        gui_pick(&backend, "Clean");
        gui.flush();
        host.block(&mut plugin);
        assert!(host.take_tasks().is_empty());

        host_sets(&plugin.params.preset_idx, i32::try_from(other).unwrap());
        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::LoadPreset(i)] if i == other),
            "{tasks:?}"
        );
        plugin.deactivate();
    }

    #[test]
    fn a_host_load_consumes_a_pending_echo() {
        let (mut plugin, mut host) = running_plugin();
        host.take_tasks();
        let (picked, loaded) = (factory_idx("Crunch"), factory_idx("High Gain"));
        // A GUI write the host never applies leaves its echo armed.
        gui_pick(
            &gui_backend_on(&plugin, &Arc::new(TestHost::default())),
            "Crunch",
        );
        host_load(&plugin.params, r#"[{"Level":{"gain":0.7}}]"#);
        host_sets(&plugin.params.preset_idx, i32::try_from(loaded).unwrap());
        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::RestoreHostState]),
            "{tasks:?}"
        );
        execute(&mut plugin, tasks);

        host_sets(&plugin.params.preset_idx, i32::try_from(picked).unwrap());
        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::LoadPreset(i)] if i == picked),
            "{tasks:?}"
        );
        plugin.deactivate();
    }

    /// What the editor hook captures for a pick of shipped preset `name` from the embedded list.
    fn gui_pick(backend: &backend::PluginBackend, name: &str) -> bool {
        let idx = factory_idx(name);
        let entry = &factory::plugin_presets().entries()[idx];
        backend.capture_preset(
            entry.preset_ref.clone(),
            entry.preset.clone(),
            Some(i32::try_from(idx).unwrap()),
        )
    }

    fn gui_backend_on(plugin: &RustortionPlugin, host: &Arc<TestHost>) -> backend::PluginBackend {
        backend::PluginBackend::new(
            plugin.params.clone(),
            nice_plug::context::gui::GuiContext::new(host.clone()),
            plugin.shared.clone(),
        )
    }

    /// A running unfiltered plugin playing `[Level 1.0]`, with an editor open on it.
    fn plugin_with_open_editor() -> (RustortionPlugin, Host, SharedApp<backend::PluginBackend>) {
        let mut plugin = plugin_with_params(0, base_param());
        host_sets(&plugin.params.hp_enabled, false);
        host_sets(&plugin.params.lp_enabled, false);
        editor_store(&plugin.params, &[level(1.0)]);
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();
        let app = editor_on(
            &plugin,
            &Arc::new(TestHost {
                applies: true,
                ..TestHost::default()
            }),
        );
        (plugin, host, app)
    }

    fn engine_gain(plugin: &mut RustortionPlugin) -> f32 {
        impulse_gain(plugin.engine.as_mut().expect("activated"))
    }

    #[test]
    fn a_stale_editor_cannot_edit_the_chain_a_host_load_installed() {
        let (mut plugin, mut host, mut app) = plugin_with_open_editor();
        host_load(
            &plugin.params,
            r#"[{"Level":{"gain":1.0}},{"Level":{"gain":1.0}}]"#,
        );
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        assert!((engine_gain(&mut plugin) - 1.0).abs() < 1e-3);

        // The editor still shows one stage; both edits would mute stage 0 of the new chain.
        app.backend.set_parameter(0, "gain", 0.0);
        app.dirty_params.insert((0, "gain"), 0.0);
        let _ = app.update(Message::RebuildTick);
        assert!(
            (engine_gain(&mut plugin) - 1.0).abs() < 1e-3,
            "a stale edit reached the engine"
        );
        plugin.deactivate();
    }

    #[test]
    fn a_refused_editor_write_puts_back_what_plays() {
        let (mut plugin, _host, mut app) = plugin_with_open_editor();
        // Loaded but not yet restored: the engine still runs the old chain.
        host_load(&plugin.params, r#"[{"Level":{"gain":0.0}}]"#);
        let _ = app.update(Message::ToggleStageBypass(0));
        assert_eq!(
            chain_gains(&plugin.params),
            Some(vec![0.0]),
            "the old chain was written back"
        );
        assert!(
            engine_gain(&mut plugin) < 1e-6,
            "the engine kept the editor's chain"
        );
        plugin.deactivate();
    }

    #[test]
    fn a_stale_editor_cannot_replace_the_chain_after_a_host_preset_change() {
        let (mut plugin, mut host) = running_plugin();
        let mut app = editor_on(
            &plugin,
            &Arc::new(TestHost {
                applies: true,
                ..TestHost::default()
            }),
        );
        let (idx, _) = pitched_preset();
        host_sets(&plugin.params.preset_idx, i32::try_from(idx).unwrap());
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());

        let _ = app.update(Message::SetStages(vec![level(0.0)]));
        assert!(
            plugin.params.chain_state.get().is_none(),
            "the stale chain was written"
        );
        assert!(
            output_energy(&mut plugin, &mut host, 16, 4) > 0.0,
            "the stale chain plays"
        );
        plugin.deactivate();
    }

    #[test]
    fn an_open_editor_follows_a_host_load_and_a_host_preset_change() {
        let (mut plugin, mut host, mut app) = plugin_with_open_editor();
        let host_ui = Arc::new(TestHost::default());
        app.backend = gui_backend_on(&plugin, &host_ui);
        let loaded = [level(0.25), level(0.5)];
        host_load(
            &plugin.params,
            r#"[{"Level":{"gain":0.25}},{"Level":{"gain":0.5}}]"#,
        );
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(stages_json(&app.stages), stages_json(&loaded));

        // Its next edit builds on the loaded chain.
        let _ = app.update(Message::ToggleStageBypass(1));
        let persisted = plugin.params.chain_state.get().unwrap();
        assert_eq!(persisted.len(), 2);
        assert!(persisted[1].bypassed());

        let (idx, preset) = pitched_preset();
        host_sets(&plugin.params.preset_idx, i32::try_from(idx).unwrap());
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        let writes = host_ui.writes.load(Ordering::Relaxed);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(stages_json(&app.stages), stages_json(&preset.stages));
        assert_eq!(
            app.preset_handler.selected_preset_name(),
            Some(preset.name.as_str())
        );
        assert_eq!(
            app.pitch_shift_control.get_semitones(),
            preset.pitch_shift_semitones
        );
        assert_eq!(app.ir_cabinet_control.get_selected_ir(), preset.ir_name);
        assert_eq!(
            host_ui.writes.load(Ordering::Relaxed),
            writes,
            "the sync wrote to the host"
        );
        plugin.deactivate();
    }

    #[test]
    fn an_open_editor_follows_host_param_moves() {
        let (mut plugin, mut host) = running_plugin();
        let gui = Arc::new(TestHost::default());
        let mut app = editor_on(&plugin, &gui);
        let gain = plugin.params.ir_gain.preview_plain(0.3);
        host_sets(&plugin.params.ir_gain, gain);
        host_sets(&plugin.params.ir_bypass, true);
        host_sets(&plugin.params.pitch_shift, 5);
        host_sets(&plugin.params.lp_cutoff, 5000.0);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());

        editor::host_sync(&mut app, Instant::now());
        assert!((app.ir_cabinet_control.get_gain() - gain).abs() < 1e-6);
        assert!(app.ir_cabinet_control.is_bypassed());
        assert_eq!(app.pitch_shift_control.get_semitones(), 5);
        assert!((app.input_filter_config.lp_cutoff - 5000.0).abs() < 1e-3);
        assert_eq!(
            gui.writes.load(Ordering::Relaxed),
            0,
            "the sync wrote to the host"
        );
        plugin.deactivate();
    }

    /// RL-3d1: `host_sync` runs outside `update`, so it refreshes the edited mark itself. A host
    /// preset pick shows the picked preset as loaded; host automation after it marks it edited.
    #[test]
    fn host_changes_refresh_the_edited_mark() {
        let (mut plugin, mut host, mut app) = plugin_with_open_editor();
        let host_ui = Arc::new(TestHost::default());
        app.backend = gui_backend_on(&plugin, &host_ui);
        let _ = app.update(Message::ToggleStageBypass(0));
        assert!(app.preset_handler.shows_edited(), "the editor's own edit");

        let (idx, preset) = pitched_preset();
        host_sets(&plugin.params.preset_idx, i32::try_from(idx).unwrap());
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(
            app.preset_handler.selected_preset_name(),
            Some(preset.name.as_str())
        );
        assert!(
            !app.preset_handler.shows_edited(),
            "the host's pick, as loaded"
        );

        host_sets(&plugin.params.pitch_shift, preset.pitch_shift_semitones - 1);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(
            app.pitch_shift_control.get_semitones(),
            preset.pitch_shift_semitones - 1
        );
        assert!(app.preset_handler.shows_edited(), "host pitch automation");
        plugin.deactivate();
    }

    #[test]
    fn a_lost_gui_ir_gain_write_stops_blocking_the_host_after_the_bound() {
        let (mut plugin, _host) = running_plugin();
        // A host that drops every GUI write (a full CLAP queue, a host that stopped processing).
        let mut app = editor_on(&plugin, &Arc::new(TestHost::default()));
        let (gui_gain, host_gain) = (
            plugin.params.ir_gain.preview_plain(0.7),
            plugin.params.ir_gain.preview_plain(0.3),
        );
        let now = Instant::now();
        let _ = app.update(Message::IrGainChanged(gui_gain));
        host_sets(&plugin.params.ir_gain, host_gain);

        editor::host_sync(&mut app, now);
        assert!((app.ir_cabinet_control.get_gain() - gui_gain).abs() < 1e-6);
        editor::host_sync(
            &mut app,
            now + backend::PENDING_WRITE_TIMEOUT + Duration::from_millis(1),
        );
        assert!((app.ir_cabinet_control.get_gain() - host_gain).abs() < 1e-6);
        assert!(!app.backend.has_pending_writes());
        plugin.deactivate();
    }

    #[test]
    fn a_sync_with_nothing_moved_changes_nothing() {
        let (mut plugin, mut host, mut app) = plugin_with_open_editor();
        let gui = TestHost::deferring();
        app.backend = gui_backend_on(&plugin, &gui);
        app.collapsed_stages[0] = true;
        app.dirty_params.insert((0, "gain"), 0.5);
        let before = stages_json(&app.stages);
        let counters = (
            plugin.params.chain_state.generation(),
            plugin.params.chain_state.revision(),
        );

        editor::host_sync(&mut app, Instant::now());
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(stages_json(&app.stages), before);
        assert_eq!(app.collapsed_stages, [true]);
        assert_eq!(app.dirty_params.get(&(0, "gain")), Some(&0.5));
        assert_eq!(gui.writes.load(Ordering::Relaxed), 0);
        assert_eq!(
            (
                plugin.params.chain_state.generation(),
                plugin.params.chain_state.revision()
            ),
            counters
        );

        // The editor's own edits, then the syncs their echoes trigger, keep the editor as is.
        let gain = plugin.params.ir_gain.preview_plain(0.6);
        let _ = app.update(Message::ToggleStageBypass(0));
        let _ = app.update(Message::IrGainChanged(gain));
        editor::host_sync(&mut app, Instant::now());
        // The write is still queued: the param holds the old gain, the editor keeps its own.
        assert!((app.ir_cabinet_control.get_gain() - gain).abs() < 1e-4);
        gui.flush();
        host.block(&mut plugin);
        editor::host_sync(&mut app, Instant::now());
        assert!(app.stages[0].bypassed());
        assert_eq!(app.collapsed_stages, [true]);
        assert!((app.ir_cabinet_control.get_gain() - gain).abs() < 1e-4);
        plugin.deactivate();
    }

    #[test]
    fn an_oversampling_reload_keeps_a_gui_edit() {
        let (mut plugin, mut host) = running_plugin();
        let mut app = editor_on(
            &plugin,
            &Arc::new(TestHost {
                applies: true,
                ..TestHost::default()
            }),
        );
        let _ = app.update(Message::SetStages(vec![level(0.0)]));
        plugin
            .shared
            .requested_oversampling
            .store(2, Ordering::Relaxed);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        assert!(
            output_energy(&mut plugin, &mut host, 24, 4) < 1e-12,
            "the preset came back"
        );
        plugin.deactivate();
    }

    #[test]
    fn an_editor_opened_before_a_host_load_is_restored_shows_the_loaded_chain() {
        let (mut plugin, _host) = plugin_with_silent_chain();
        host_load(
            &plugin.params,
            r#"[{"Level":{"gain":0.25}},{"Level":{"gain":0.5}}]"#,
        );
        let app = editor_on(&plugin, &Arc::new(TestHost::default()));
        assert_eq!(
            stages_json(&app.stages),
            stages_json(&[level(0.25), level(0.5)])
        );
        plugin.deactivate();
    }

    // --- PS-2: activation reuses its resources; IR picks decode off the GUI thread ---

    /// A WAV file: `format` 1 = PCM, 3 = IEEE float; `data` is interleaved little-endian.
    fn wav_bytes(format: u16, channels: u16, sample_rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let block_align = channels * bits / 8;
        let data_len = u32::try_from(data.len()).unwrap();
        let mut wav = Vec::with_capacity(44 + data.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&format.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&bits.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(data);
        wav
    }

    /// A fresh folder under the build directory (never /tmp), emptied first.
    fn test_dir(name: &str) -> std::path::PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../target/ps2-tests")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Echo lags of the two test cabinets at 48 kHz.
    const ECHO_A: usize = 10;
    const ECHO_B: usize = 40;

    /// A 48 kHz mono cabinet: a unit impulse plus a half-level echo `lag` samples later.
    fn write_echo_wav(path: &Path, lag: usize) {
        let mut samples = [0_i16; 64];
        samples[0] = i16::MAX;
        samples[lag] = i16::MAX / 2;
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        std::fs::write(path, wav_bytes(1, 1, 48_000, 16, &data)).unwrap();
    }

    /// A user IR folder holding `a.wav` (echo at `ECHO_A`) and `b.wav` (echo at `ECHO_B`).
    fn ir_folder(name: &str) -> std::path::PathBuf {
        let dir = test_dir(name);
        write_echo_wav(&dir.join("a.wav"), ECHO_A);
        write_echo_wav(&dir.join("b.wav"), ECHO_B);
        dir
    }

    fn peak_index(samples: &[f32]) -> usize {
        (0..samples.len())
            .max_by(|&a, &b| samples[a].abs().total_cmp(&samples[b].abs()))
            .unwrap()
    }

    /// Level `lag` samples after the peak of an impulse through `engine`, relative to the
    /// peak: about 0.5 at the loaded cabinet's echo, 0 with no cabinet.
    fn echo(engine: &mut Engine, lag: usize) -> f32 {
        let silence = [0.0_f32; 256];
        let mut out = [0.0_f32; 256];
        // Flush what earlier calls left ringing.
        for _ in 0..4 {
            engine.process(&silence, &mut out).unwrap();
        }
        let mut impulse = [0.0_f32; 256];
        impulse[0] = 1.0;
        engine.process(&impulse, &mut out).unwrap();
        let peak = peak_index(&out);
        out[peak + lag].abs() / out[peak].abs()
    }

    /// Which test cabinet `engine` plays at 48 kHz: `Some('a')`, `Some('b')`, or `None`.
    fn playing(engine: &mut Engine) -> Option<char> {
        let (a, b) = (echo(engine, ECHO_A), echo(engine, ECHO_B));
        match (a > 0.3, b > 0.3) {
            (true, false) => Some('a'),
            (false, true) => Some('b'),
            (false, false) => None,
            (true, true) => panic!("both echoes: {a} {b}"),
        }
    }

    /// Record every task the editor queues on `shared`'s background executor.
    fn record_tasks(shared: &SharedState) -> Arc<Mutex<Vec<PluginTask>>> {
        let queued = Arc::new(Mutex::new(Vec::new()));
        let sink = queued.clone();
        let executor = AsyncExecutor::new(
            Arc::new(move |task| sink.lock().unwrap().push(task)),
            Arc::new(|_| {}),
        );
        assert!(shared.task_executor.set(executor).is_ok());
        queued
    }

    /// The `LoadIr` requests queued since the last call; any other task fails the test.
    fn take_ir_requests(queued: &Mutex<Vec<PluginTask>>) -> Vec<u64> {
        queued
            .lock()
            .unwrap()
            .drain(..)
            .map(|task| match task {
                PluginTask::LoadIr { request } => request,
                other => panic!("unexpected task {other:?}"),
            })
            .collect()
    }

    /// Shared state as a 48 kHz activation leaves it over [`ir_folder`], with a cabinet in
    /// the engine and the editor's background queue recorded.
    struct IrRig {
        shared: Arc<SharedState>,
        params: Arc<RustortionParams>,
        engine: Engine,
        handle: EngineHandle,
        queued: Arc<Mutex<Vec<PluginTask>>>,
        host: Arc<TestHost>,
        _rt_drop: rustortion_core::audio::rt_drop::RtDropReceiver,
    }

    impl IrRig {
        fn new(name: &str) -> Self {
            let dir = ir_folder(name);
            let shared = Arc::new(activated_shared());
            let loader = IrLoader::new(&dir, 48_000).unwrap();
            *shared.ir_loader.lock().unwrap() = Some(Arc::new(loader));
            let cabinet = rustortion_core::ir::cabinet::IrCabinet::new(
                rustortion_core::ir::cabinet::ConvolverType::Fir,
                48_000 * DEFAULT_MAX_IR_MS / 1000,
            );
            let (engine, handle, rt_drop) =
                Engine::new_for_plugin(48_000, 256, Some(cabinet), 1.0).unwrap();
            shared.set_engine(Some((
                handle.clone(),
                LevelMeters::new(48_000).1,
                Arc::new(Tuner::new(48_000).1),
            )));
            let queued = record_tasks(&shared);
            Self {
                shared,
                params: Arc::new(RustortionParams::default()),
                engine,
                handle,
                queued,
                host: Arc::new(TestHost::default()),
                _rt_drop: rt_drop,
            }
        }

        /// Factory presets replaced by one preset whose cabinet is `b.wav`.
        fn with_preset_using_b(name: &str) -> Self {
            let rig = Self::new(name);
            let preset = rustortion_core::preset::Preset {
                name: "Uses B".to_owned(),
                ir_name: Some("b.wav".to_owned()),
                ..rustortion_core::preset::Preset::default()
            };
            use_presets(&rig.shared, vec![preset]);
            rig
        }

        fn backend(&self) -> backend::PluginBackend {
            backend::PluginBackend::new(
                self.params.clone(),
                nice_plug::context::gui::GuiContext::new(self.host.clone()),
                self.shared.clone(),
            )
        }

        fn take_ir_requests(&self) -> Vec<u64> {
            take_ir_requests(&self.queued)
        }

        fn playing(&mut self) -> Option<char> {
            playing(&mut self.engine)
        }
    }

    #[test]
    fn set_ir_queues_the_decode_and_keeps_name_and_dirty_synchronous() {
        let mut rig = IrRig::new("set_ir_queues");
        rig.backend().set_ir("a.wav");

        assert_eq!(saved_ir(&rig.params).as_deref(), Some("a.wav"));
        assert_eq!(rig.host.writes.load(Ordering::Relaxed), 1, "one dirty mark");
        let requests = rig.take_ir_requests();
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert_eq!(rig.playing(), None, "the GUI thread decoded the IR");

        assert!(load_ir_task(&rig.shared, requests[0]));
        assert_eq!(rig.playing(), Some('a'));
    }

    #[test]
    fn a_slow_earlier_decode_never_overrides_a_later_pick() {
        let mut rig = IrRig::new("slow_decode");
        let backend = rig.backend();
        backend.set_ir("a.wav");
        let [a] = rig.take_ir_requests()[..] else {
            panic!("one request")
        };
        // A's worker gets as far as a finished decode, then stalls before installing.
        let epoch = rig.shared.epoch.load(Ordering::Acquire);
        let name = rig.shared.pending_ir(a).unwrap();
        let slow_a = ir_helper::decode_ir(&rig.shared.ir_loader().unwrap(), &name).unwrap();

        backend.set_ir("b.wav");
        let [b] = rig.take_ir_requests()[..] else {
            panic!("one request")
        };
        assert!(load_ir_task(&rig.shared, b));
        assert!(!rig.shared.install_ir(a, epoch, &rig.handle, Some(slow_a)));
        assert!(!load_ir_task(&rig.shared, a), "a superseded pick installed");

        assert_eq!(rig.playing(), Some('b'));
        assert_eq!(saved_ir(&rig.params).as_deref(), Some("b.wav"));
    }

    #[test]
    fn a_preset_load_after_a_pick_wins_over_its_pending_decode() {
        let mut rig = IrRig::with_preset_using_b("preset_after_pick");
        rig.backend().set_ir("a.wav");
        let [a] = rig.take_ir_requests()[..] else {
            panic!("one request")
        };

        load_preset_task(&rig.handle, &rig.shared, &rig.params, 0);
        assert!(
            !load_ir_task(&rig.shared, a),
            "the pick overrode the preset"
        );

        assert_eq!(saved_ir(&rig.params).as_deref(), Some("b.wav"));
        assert_eq!(rig.playing(), Some('b'));
    }

    #[test]
    fn a_pick_during_a_preset_load_wins_and_the_saved_name_matches() {
        let mut rig = IrRig::new("pick_during_preset");
        // A preset load takes its request and writes its cabinet's name...
        let epoch = rig.shared.epoch.load(Ordering::Acquire);
        let (preset_request, ()) = rig.shared.ir_request(None, || {
            *rig.params.ir_name.lock().unwrap() = Some("b.wav".to_owned());
        });
        // ...the user picks while it decodes, and its install comes last.
        rig.backend().set_ir("a.wav");
        install_ir_named(
            &rig.shared,
            &rig.handle,
            preset_request,
            epoch,
            Some("b.wav"),
        );
        let [a] = rig.take_ir_requests()[..] else {
            panic!("one request")
        };
        assert!(load_ir_task(&rig.shared, a));

        assert_eq!(saved_ir(&rig.params).as_deref(), Some("a.wav"));
        assert_eq!(rig.playing(), Some('a'));
    }

    /// `activate` at `rate` over test folders; a `nam_scanned` already set skips the NAM parse.
    fn activate_from(
        plugin: &mut RustortionPlugin,
        rate: f32,
        ir_dir: &Path,
        nam_dir: &Path,
        nam_scanned: &Mutex<bool>,
    ) {
        let probe = ActivateProbe::default();
        snap_smoothers(&plugin.params);
        assert!(
            plugin.activate_with(&bench_config(rate), &probe, |p, config| {
                p.load_resources_from(ir_dir, nam_dir, nam_scanned, config.sample_rate);
            })
        );
        plugin.reset();
    }

    /// Samples from a cabinet's peak to its echo.
    fn echo_lag(samples: &[f32]) -> usize {
        let peak = peak_index(samples);
        // Skip the peak's own resampling ripple.
        let after = &samples[peak + 4..];
        peak_index(after) + 4
    }

    #[test]
    fn reactivation_keeps_the_presets_and_rebuilds_the_ir_loader_at_the_new_rate() {
        let ir_dir = ir_folder("reactivation_resources");
        let nam_skipped = Mutex::new(true);
        let mut plugin = plugin_with_params(0, 0);
        activate_from(&mut plugin, 48_000.0, &ir_dir, &ir_dir, &nam_skipped);
        assert!(std::ptr::eq(
            plugin.shared.embedded(),
            factory::plugin_presets()
        ));
        plugin.deactivate();

        write_echo_wav(&ir_dir.join("c.wav"), ECHO_A);
        activate_from(&mut plugin, 96_000.0, &ir_dir, &ir_dir, &nam_skipped);
        assert!(std::ptr::eq(
            plugin.shared.embedded(),
            factory::plugin_presets()
        ));

        let loader = plugin.shared.ir_loader().expect("a loader");
        assert!(loader.available_ir_names().contains(&"c.wav".to_owned()));
        // Resampled to 96 kHz: the 48 kHz echo sits twice as many samples out.
        let lag = echo_lag(&loader.load_by_name("a.wav").unwrap());
        assert!(lag.abs_diff(2 * ECHO_A) <= 1, "echo lag {lag}");
        plugin.deactivate();
    }

    #[test]
    fn activation_drops_an_ir_decode_that_started_before_it() {
        let ir_dir = ir_folder("activation_drops");
        let nam_skipped = Mutex::new(true);
        let mut plugin = plugin_with_chain(1, 0);
        activate_from(&mut plugin, 48_000.0, &ir_dir, &ir_dir, &nam_skipped);
        let queued = record_tasks(&plugin.shared);
        gui_backend(&plugin).set_ir("a.wav");
        let [request] = take_ir_requests(&queued)[..] else {
            panic!("one request")
        };

        // The worker reads its epoch, name and loader; then the host reactivates at 96 kHz...
        let epoch = plugin.shared.epoch.load(Ordering::Acquire);
        let name = plugin.shared.pending_ir(request).unwrap();
        let old_loader = plugin.shared.ir_loader().unwrap();
        plugin.deactivate();
        activate_from(&mut plugin, 96_000.0, &ir_dir, &ir_dir, &nam_skipped);
        // ...and the handle it reads now is the new engine's, paired with a 48 kHz decode.
        let handle = plugin.shared.engine_handle().unwrap();
        let stale = ir_helper::decode_ir(&old_loader, &name).unwrap();
        assert!(
            !plugin
                .shared
                .install_ir(request, epoch, &handle, Some(stale))
        );
        assert!(!load_ir_task(&plugin.shared, request));

        // The restore installed the pick at 96 kHz, and nothing replaced it.
        let engine = plugin.engine.as_mut().unwrap();
        let (at_96k, at_48k) = (echo(engine, 2 * ECHO_A), echo(engine, ECHO_A));
        assert!(at_96k > 0.3 && at_48k < 0.1, "{at_96k} {at_48k}");
        plugin.deactivate();
    }

    #[test]
    fn activation_drops_a_stale_decode_when_the_restore_installs_no_cabinet() {
        // No chain and no preset at this index: the restore leaves the cabinet alone, so
        // only the activation's own checks stand between the stale decode and the engine.
        let ir_dir = ir_folder("activation_drops_no_restore");
        let nam_skipped = Mutex::new(true);
        assert!(factory_presets().len() < 200);
        let mut plugin = plugin_with_params(0, 200);
        activate_from(&mut plugin, 48_000.0, &ir_dir, &ir_dir, &nam_skipped);
        let queued = record_tasks(&plugin.shared);
        gui_backend(&plugin).set_ir("a.wav");
        let [request] = take_ir_requests(&queued)[..] else {
            panic!("one request")
        };
        let epoch = plugin.shared.epoch.load(Ordering::Acquire);
        let name = plugin.shared.pending_ir(request).unwrap();
        let old_loader = plugin.shared.ir_loader().unwrap();
        plugin.deactivate();
        activate_from(&mut plugin, 96_000.0, &ir_dir, &ir_dir, &nam_skipped);
        let handle = plugin.shared.engine_handle().unwrap();
        let stale = ir_helper::decode_ir(&old_loader, &name).unwrap();
        assert!(
            !plugin
                .shared
                .install_ir(request, epoch, &handle, Some(stale))
        );

        let engine = plugin.engine.as_mut().unwrap();
        let at_48k = echo(engine, ECHO_A);
        assert!(at_48k < 0.1, "a 48 kHz decode plays at 96 kHz: {at_48k}");
        plugin.deactivate();
    }

    #[test]
    fn reactivation_does_not_reparse_the_nam_folder_but_rescan_does() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../rustortion-core/tests/fixtures/reference_standard.nam");
        let nam_dir = test_dir("nam_once");
        let ir_dir = test_dir("nam_once_irs");
        std::fs::copy(&fixture, nam_dir.join("ps2_first.nam")).unwrap();
        let has = |model: &str| {
            rustortion_core::nam::registry::available_names()
                .iter()
                .any(|n| n.contains(model))
        };
        let scanned = Mutex::new(false);
        let mut plugin = plugin_with_params(0, 0);
        // NAM-EMPTY-a: no scan yet, so the catalog is not known to be empty.
        let catalog = || backend::nam_catalog_given(is_scanned(&scanned));
        assert_eq!(catalog(), NamCatalog::NotScanned);
        // The editor's own read is of the process's flag, which no test sets (only the
        // ignored bench does): read-only here, and checked only while it is still unset.
        let editors = gui_backend(&plugin).nam_catalog();
        if !nam_scanned() {
            assert_eq!(editors, NamCatalog::NotScanned);
        }

        activate_from(&mut plugin, SR, &ir_dir, &nam_dir, &scanned);
        assert!(has("ps2_first"));
        assert_eq!(catalog(), NamCatalog::Listed);
        // Models listed by a rescan before any activation: listed, whatever the flag says.
        assert_eq!(backend::nam_catalog_given(false), NamCatalog::Listed);
        // A scan in progress holds the flag's lock: not scanned yet, and no wait.
        let scanning = Mutex::new(true);
        let held = scanning.lock().unwrap();
        assert!(!is_scanned(&scanning));
        drop(held);
        assert!(is_scanned(&scanning));
        plugin.deactivate();

        std::fs::copy(&fixture, nam_dir.join("ps2_second.nam")).unwrap();
        activate_from(&mut plugin, SR, &ir_dir, &nam_dir, &scanned);
        assert!(!has("ps2_second"), "reactivation re-parsed the NAM folder");
        plugin.deactivate();

        // The NAM browser's Rescan (`PluginBackend::rescan_nam_models`) still finds it.
        assert_eq!(load_nam_models(&nam_dir), Ok(2));
        assert!(has("ps2_second"));
    }

    // --- PS-2 benches: `--release --ignored --exact`, with XDG_CONFIG_HOME under the build slot ---

    fn bench_config(sample_rate: f32) -> BufferConfig {
        BufferConfig {
            sample_rate,
            min_buffer_size: None,
            max_buffer_size: 512,
            process_mode: ProcessMode::Realtime,
        }
    }

    /// A 5 s decaying-noise IR as a 32-bit float WAV (the loader's length limit).
    fn write_float_wav(path: &Path, sample_rate: u32, channels: u16) {
        let frames = sample_rate * 5;
        let mut data = Vec::with_capacity(frames as usize * usize::from(channels) * 4);
        let mut seed: u32 = 0x1234_5678;
        #[allow(clippy::cast_precision_loss)]
        for i in 0..frames {
            let decay = (-(i as f32) / (sample_rate as f32 * 0.05)).exp();
            for _ in 0..channels {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 8) as f32 / (1 << 24) as f32 - 0.5;
                data.extend_from_slice(&(noise * decay).to_le_bytes());
            }
        }
        std::fs::write(path, wav_bytes(3, channels, sample_rate, 32, &data)).unwrap();
    }

    fn median(mut times: Vec<std::time::Duration>) -> std::time::Duration {
        times.sort();
        times[times.len() / 2]
    }

    #[test]
    #[ignore = "benchmark: run alone, --release --exact, XDG_CONFIG_HOME set"]
    fn bench_activation_nam_folder() {
        let mut plugin = RustortionPlugin::default();
        let probe = ActivateProbe::default();
        let mut times = Vec::new();
        for _ in 0..6 {
            let start = std::time::Instant::now();
            assert!(plugin.activate_with(
                &bench_config(SR),
                &probe,
                RustortionPlugin::load_resources
            ));
            times.push(start.elapsed());
            plugin.deactivate();
        }
        println!(
            "PS2-BENCH activation: {} NAM model(s); activation 1 = {:?}; activations 2-6 = {:?}",
            rustortion_core::nam::registry::available_names().len(),
            times[0],
            &times[1..]
        );
    }

    #[test]
    #[ignore = "benchmark: --release"]
    fn bench_ir_pick_gui_time() {
        // Its own folder under the build directory, never the user's config.
        let ir_dir = test_dir("bench_ir_pick");
        write_float_wav(&ir_dir.join("ps2_worst_192k.wav"), 192_000, 2);
        write_float_wav(&ir_dir.join("ps2_worst_44k.wav"), 44_100, 2);
        let cases = [
            (48_000.0, "Science Amplification/Bass/2x15/15PR400/SM57.wav"),
            (48_000.0, "ps2_worst_192k.wav"),
            (192_000.0, "ps2_worst_44k.wav"),
        ];
        for (rate, name) in cases {
            let mut plugin = plugin_with_params(0, 0);
            let probe = ActivateProbe::default();
            let dir = ir_dir.clone();
            assert!(
                plugin.activate_with(&bench_config(rate), &probe, move |p, _| {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let loader = IrLoader::new(&dir, rate as usize).unwrap();
                    *p.shared.ir_loader.lock().unwrap() = Some(Arc::new(loader));
                })
            );
            let queued = record_tasks(&plugin.shared);
            let backend = gui_backend(&plugin);
            let (mut gui, mut worker) = (Vec::new(), Vec::new());
            for _ in 0..5 {
                let start = std::time::Instant::now();
                backend.set_ir(name);
                gui.push(start.elapsed());
                let [request] = take_ir_requests(&queued)[..] else {
                    panic!("one request")
                };
                let start = std::time::Instant::now();
                assert!(
                    load_ir_task(&plugin.shared, request),
                    "{name} did not install"
                );
                worker.push(start.elapsed());
            }
            println!(
                "PS2-BENCH ir pick @ {rate} Hz host, {name}: GUI thread median {:?}, \
                 worker decode median {:?}",
                median(gui),
                median(worker)
            );
            plugin.deactivate();
        }
        let _ = std::fs::remove_dir_all(&ir_dir);
    }

    // --- ST-3: host preset changes while deactivated; chainless IR picks; host-owned cab ---

    /// [`plugin_with_silent_chain`], deactivated, then the host moves `preset_idx` to `idx`.
    fn deactivated_then_host_sets_preset(idx: usize) -> RustortionPlugin {
        let (mut plugin, _host) = plugin_with_silent_chain();
        plugin.deactivate();
        host_sets(&plugin.params.preset_idx, i32::try_from(idx).unwrap());
        plugin
    }

    /// A factory IR other than `not`.
    fn another_ir(not: Option<&str>) -> String {
        factory::factory_ir_names()
            .into_iter()
            .find(|n| Some(n.as_str()) != not)
            .expect("a second factory IR")
    }

    #[test]
    fn a_host_preset_change_while_deactivated_plays_the_preset() {
        let (idx, preset) = pitched_preset();
        let mut plugin = deactivated_then_host_sets_preset(idx);
        let revision = plugin.params.chain_state.revision();
        activate_at(&mut plugin, 512);
        assert!(plugin.params.chain_state.get().is_none(), "chain kept");
        assert!(plugin.params.chain_state.revision() > revision);
        assert_eq!(
            plugin.shared.applied_pitch(),
            Some(preset.pitch_shift_semitones)
        );
        let mut host = Host::new(512);
        assert!(
            output_energy(&mut plugin, &mut host, 16, 4) > 0.0,
            "the old chain plays"
        );
        plugin.deactivate();
    }

    #[test]
    fn a_host_preset_change_while_deactivated_takes_the_presets_ir_and_hands_pitch_back() {
        let (idx, preset) = pitched_preset();
        let (mut plugin, mut host) = running_plugin();
        host_sets(&plugin.params.pitch_shift, 5);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        let pick = another_ir(preset.ir_name.as_deref());
        gui_backend(&plugin).set_ir(&pick);
        assert_eq!(saved_ir(&plugin.params).as_deref(), Some(pick.as_str()));
        plugin.deactivate();

        host_sets(&plugin.params.preset_idx, i32::try_from(idx).unwrap());
        activate_at(&mut plugin, 512);
        assert_eq!(saved_ir(&plugin.params), preset.ir_name);
        assert_eq!(
            plugin.shared.applied_pitch(),
            Some(preset.pitch_shift_semitones)
        );
        assert!(!plugin.shared.host_owns_pitch.load(Ordering::Relaxed));
        plugin.deactivate();
    }

    #[test]
    fn a_pitch_moved_while_deactivated_beats_the_presets_pitch() {
        let (idx, _) = pitched_preset();
        let mut plugin = deactivated_then_host_sets_preset(idx);
        host_sets(&plugin.params.pitch_shift, 5);
        activate_at(&mut plugin, 512);
        assert!(plugin.params.chain_state.get().is_none());
        assert_eq!(plugin.shared.applied_pitch(), Some(5));
        plugin.deactivate();
    }

    #[test]
    fn a_gui_pick_while_deactivated_keeps_its_chain() {
        let (idx, _) = pitched_preset();
        let (mut plugin, _host) = plugin_with_silent_chain();
        plugin.deactivate();
        // The write applies at once, as a flush while not processing does; then `SetStages`.
        gui_pick(&gui_backend(&plugin), &factory_presets()[idx].name);
        assert_eq!(
            plugin.params.preset_idx.value(),
            i32::try_from(idx).unwrap()
        );
        editor_store(&plugin.params, &[level(0.25)]);
        activate_at(&mut plugin, 512);
        assert_eq!(chain_gains(&plugin.params), Some(vec![0.25]));
        plugin.deactivate();
    }

    #[test]
    fn a_host_load_while_deactivated_is_not_a_preset_change() {
        let (idx, _) = pitched_preset();
        let mut plugin = deactivated_then_host_sets_preset(idx);
        host_load(&plugin.params, r#"[{"Level":{"gain":0.7}}]"#);
        activate_at(&mut plugin, 512);
        assert_eq!(chain_gains(&plugin.params), Some(vec![0.7]));
        plugin.deactivate();
    }

    #[test]
    fn an_out_of_range_index_while_deactivated_leaves_the_chain() {
        let mut plugin = deactivated_then_host_sets_preset(200);
        assert!(factory::plugin_presets().len() < 200);
        activate_at(&mut plugin, 512);
        assert_eq!(chain_gains(&plugin.params), Some(vec![0.0]));
        plugin.deactivate();
    }

    #[test]
    fn an_open_editor_follows_a_host_preset_change_made_while_deactivated() {
        let (mut plugin, _host, mut app) = plugin_with_open_editor();
        let host_ui = Arc::new(TestHost::default());
        app.backend = gui_backend_on(&plugin, &host_ui);
        editor::host_sync(&mut app, Instant::now());
        plugin.deactivate();

        let (idx, preset) = pitched_preset();
        host_sets(&plugin.params.preset_idx, i32::try_from(idx).unwrap());
        activate_at(&mut plugin, 512);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(stages_json(&app.stages), stages_json(&preset.stages));
        assert_eq!(
            app.preset_handler.selected_preset_name(),
            Some(preset.name.as_str())
        );
        assert_eq!(app.ir_cabinet_control.get_selected_ir(), preset.ir_name);
        assert_eq!(host_ui.writes.load(Ordering::Relaxed), 0);
        plugin.deactivate();
    }

    #[test]
    fn a_chainless_ir_pick_survives_reactivation() {
        let (mut plugin, _host) = running_plugin();
        let preset_ir = factory_presets()[base_idx()].ir_name.clone();
        let pick = another_ir(preset_ir.as_deref());
        gui_backend(&plugin).set_ir(&pick);
        plugin.deactivate();
        activate_at(&mut plugin, 512);
        assert!(plugin.params.chain_state.get().is_none());
        assert_eq!(saved_ir(&plugin.params).as_deref(), Some(pick.as_str()));
        plugin.deactivate();
    }

    #[test]
    fn a_chainless_ir_pick_survives_a_project_reload() {
        let (mut plugin, _host) = running_plugin();
        let preset_ir = factory_presets()[base_idx()].ir_name.clone();
        let pick = another_ir(preset_ir.as_deref());
        gui_backend(&plugin).set_ir(&pick);
        let fields = plugin.params.serialize_fields();
        assert_eq!(fields["chain_state"], "null");
        plugin.deactivate();

        let mut reopened = plugin_with_params(0, base_param());
        reopened.params.deserialize_fields(&fields);
        activate_at(&mut reopened, 512);
        assert_eq!(saved_ir(&reopened.params).as_deref(), Some(pick.as_str()));
        reopened.deactivate();
    }

    #[test]
    fn a_chainless_restore_without_a_pick_uses_the_presets_ir() {
        let presets = factory_presets();
        let with_ir = presets
            .iter()
            .position(|p| p.ir_name.is_some())
            .expect("a factory preset with a cabinet");
        let no_ir = presets
            .iter()
            .position(|p| p.name == "NAM Starter")
            .expect("the NAM Starter preset");
        assert!(presets[no_ir].ir_name.is_none());
        for idx in [with_ir, no_ir] {
            let mut plugin = plugin_with_params(0, i32::try_from(idx).unwrap());
            // A legacy state (DEF-1 B10): index 0 stays rule 4, not a fresh insert's pick.
            host_load_state(&plugin.params, "null", None);
            activate_at(&mut plugin, 512);
            assert_eq!(saved_ir(&plugin.params), presets[idx].ir_name, "{idx}");
            plugin.deactivate();
        }
    }

    /// ST-2 rule: a host preset change leaves Cabinet Level and the IR switch to the host.
    #[test]
    fn a_host_preset_change_keeps_the_hosts_cabinet_level_and_switch() {
        use rustortion_core::ir::cabinet::{ConvolverType, IrCabinet};
        use rustortion_core::ir::convolver::Convolver;

        let shared = SharedState::default();
        shared.sample_rate.store(SR.to_bits(), Ordering::Relaxed);
        let unfiltered = InputFilterConfig {
            hp_enabled: false,
            hp_cutoff: 100.0,
            lp_enabled: false,
            lp_cutoff: 8000.0,
        };
        // Level 1.0 by default; its IR is never decoded (no loader), so the cabinet below stays.
        let preset = rustortion_core::preset::Preset {
            name: "Cab off".to_owned(),
            stages: vec![level(1.0)],
            ir_name: Some("not decoded.wav".to_owned()),
            input_filters: unfiltered,
            ir_enabled: Some(false),
            ..rustortion_core::preset::Preset::default()
        };
        use_presets(&shared, vec![preset]);
        let params = RustortionParams::default();
        let cabinet = IrCabinet::new(ConvolverType::Fir, 64);
        let (mut engine, handle, _rt_drop) =
            Engine::new_for_plugin(48_000, 64, Some(cabinet), 1.0).unwrap();
        // A unit-impulse cabinet, so the output peak is the cabinet level.
        let mut convolver = Convolver::new_fir(4);
        convolver.set_ir(&[1.0]).unwrap();
        handle.swap_ir_convolver(PreparedIr {
            name: "delta".to_owned(),
            convolver: Box::new(convolver),
        });
        handle.set_ir_gain(0.5);
        assert!((impulse_gain(&mut engine) - 0.5).abs() < 1e-4);

        load_preset_task(&handle, &shared, &params, 0);
        let gain = impulse_gain(&mut engine);
        assert!(
            (gain - 0.5).abs() < 1e-4,
            "cabinet level {gain}, host set 0.5"
        );
    }

    // --- PS-5a: recall by identity (`current_preset`), the restore rules, the RT bound ---

    use host_state::CurrentPreset;
    use rustortion_core::preset::{Preset, PresetRef};
    use rustortion_ui::messages::PresetGuiMessage;

    const FILTERS_OFF: InputFilterConfig = InputFilterConfig {
        hp_enabled: false,
        hp_cutoff: 100.0,
        lp_enabled: false,
        lp_cutoff: 8000.0,
    };

    /// The shipped file of factory preset `name`, as core parses it.
    fn factory_file(name: &str) -> Preset {
        rustortion_core::preset::load_factory_presets()
            .unwrap()
            .into_iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("no factory file {name:?}"))
    }

    /// A snapshot of factory preset `name` at `host_idx` whose bytes differ from the file:
    /// one Level stage of `gain`, cabinet `ir`, no pitch, no input filters.
    fn edited(name: &str, host_idx: i32, gain: f32, ir: Option<&str>) -> CurrentPreset {
        CurrentPreset {
            preset_ref: PresetRef::factory(name),
            host_idx,
            preset: Preset {
                stages: vec![level(gain)],
                ir_name: ir.map(str::to_owned),
                pitch_shift_semitones: 0,
                input_filters: FILTERS_OFF,
                ..factory_file(name)
            },
        }
    }

    /// A host state load of `chain_json` and, if given, a `current_preset`.
    fn host_load_state(
        params: &RustortionParams,
        chain_json: &str,
        current: Option<&CurrentPreset>,
    ) {
        let mut fields: BTreeMap<String, String> =
            [("chain_state".to_owned(), chain_json.to_owned())].into();
        if let Some(current) = current {
            fields.insert(
                host_state::CURRENT_PRESET_KEY.to_owned(),
                serde_json::to_string(current).unwrap(),
            );
        }
        params.deserialize_fields(&fields);
    }

    fn current_id(params: &RustortionParams) -> Option<(PresetRef, i32)> {
        params
            .chain_state
            .current()
            .map(|c| (c.preset_ref, c.host_idx))
    }

    fn crunch_at_4() -> (PresetRef, i32) {
        (PresetRef::factory("Crunch"), 4)
    }

    /// A plain engine (no cabinet) and its handle, with the shared state's rate set.
    fn plain_engine() -> (
        Engine,
        EngineHandle,
        rustortion_core::audio::rt_drop::RtDropReceiver,
    ) {
        Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap()
    }

    #[test]
    fn chainless_restore_plays_snapshot() {
        let (shared, params) = (activated_shared(), unfiltered_params());
        host_sets(&params.preset_idx, 1);
        let clean = factory_file("Clean");
        let ir = another_ir(clean.ir_name.as_deref());
        let snapshot = edited("Clean", 1, 0.3, Some(&ir));
        assert_ne!(
            stages_json(&clean.stages),
            stages_json(&snapshot.preset.stages)
        );
        host_load_state(&params, "null", Some(&snapshot));
        let (mut engine, handle, _rt_drop) = plain_engine();

        restore_state(Some(&handle), &shared, &params, SR, 1);
        assert!(
            (impulse_gain(&mut engine) - 0.3).abs() < 1e-6,
            "not the snapshot"
        );
        assert_eq!(saved_ir(&params), Some(ir));
        // Rule 2 records nothing new: the snapshot stays as loaded.
        let current = params.chain_state.current().unwrap();
        assert_eq!(
            stages_json(&current.preset.stages),
            stages_json(&[level(0.3)])
        );
    }

    #[test]
    fn index_moved_without_task_resolves_by_index() {
        let (shared, params) = (activated_shared(), unfiltered_params());
        host_load_state(
            &params,
            "null",
            Some(&edited("Clean", 1, 0.3, Some("snapshot.wav"))),
        );
        host_sets(&params.preset_idx, 4);
        let (mut engine, handle, _rt_drop) = plain_engine();

        restore_state(Some(&handle), &shared, &params, SR, 1);
        assert!(
            (impulse_gain(&mut engine) - 0.3).abs() > 0.01,
            "the snapshot plays"
        );
        let crunch = factory_file("Crunch");
        assert_eq!(saved_ir(&params), crunch.ir_name);
        assert_eq!(current_id(&params), Some(crunch_at_4()));
        let current = params.chain_state.current().unwrap();
        assert_eq!(
            stages_json(&current.preset.stages),
            stages_json(&crunch.stages)
        );
    }

    #[test]
    fn rule_3_with_no_preset_at_the_index_plays_the_snapshot() {
        let (shared, params) = (activated_shared(), unfiltered_params());
        host_load_state(&params, "null", Some(&edited("Crunch", 4, 0.3, None)));
        host_sets(&params.preset_idx, 200);
        let (mut engine, handle, _rt_drop) = plain_engine();

        restore_state(Some(&handle), &shared, &params, SR, 1);
        assert!(
            (impulse_gain(&mut engine) - 0.3).abs() < 1e-6,
            "not the snapshot"
        );
        assert_eq!(current_id(&params), Some(crunch_at_4()), "captured");
    }

    #[test]
    fn legacy_project_without_current_preset_resolves_factory_index() {
        for (idx, name) in [(4, "Crunch"), (0, "Bitey")] {
            let (shared, params) = (activated_shared(), RustortionParams::default());
            host_load_state(&params, "null", None);
            host_sets(&params.preset_idx, idx);
            let (_engine, handle, _rt_drop) = plain_engine();

            restore_state(Some(&handle), &shared, &params, SR, 1);
            assert_eq!(current_id(&params), Some((PresetRef::factory(name), idx)));
            assert_eq!(saved_ir(&params), factory_file(name).ir_name, "{name}");
        }
    }

    #[test]
    fn rule_4_out_of_range_chainless_loads_nothing() {
        let mut plugin = plugin_with_params(0, 200);
        activate_at(&mut plugin, 512);
        assert!(plugin.params.chain_state.get().is_none());
        assert!(plugin.params.chain_state.current().is_none(), "captured");
        assert_eq!(saved_ir(&plugin.params), None);
        assert_eq!(plugin.shared.applied_pitch(), None, "a preset was loaded");
        plugin.deactivate();
    }

    #[test]
    fn rule_1_cabinet_falls_back_to_the_snapshots_ir() {
        let mut rig = IrRig::new("rule_1_snapshot_ir");
        // Index 0 is Bitey, whose file names another cabinet.
        assert_ne!(factory_file("Bitey").ir_name.as_deref(), Some("a.wav"));
        host_load_state(
            &rig.params,
            r#"[{"Level":{"gain":1.0}}]"#,
            Some(&edited("Crunch", 4, 1.0, Some("a.wav"))),
        );
        assert_eq!(saved_ir(&rig.params), None);

        restore_state(Some(&rig.handle), &rig.shared, &rig.params, SR, 1);
        assert_eq!(rig.playing(), Some('a'));
    }

    #[test]
    fn load_preset_task_captures_the_preset() {
        let (shared, params) = (activated_shared(), RustortionParams::default());
        let (_engine, handle, _rt_drop) = plain_engine();
        load_preset_task(&handle, &shared, &params, 4);
        assert_eq!(current_id(&params), Some(crunch_at_4()));
        assert!(params.chain_state.get().is_none());
    }

    #[test]
    fn a_host_preset_change_while_deactivated_captures_the_preset() {
        let mut plugin = deactivated_then_host_sets_preset(4);
        assert!(plugin.params.chain_state.current().is_none());
        activate_at(&mut plugin, 512);
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
        plugin.deactivate();
    }

    #[test]
    fn legacy_state_load_clears_current_preset() {
        let (mut plugin, mut host) = running_plugin();
        // A state saved with `current_preset`...
        host_load_state(
            &plugin.params,
            "null",
            Some(&edited("Crunch", 4, 0.3, None)),
        );
        host_sets(&plugin.params.preset_idx, 4);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));

        // ...then one saved before it, into the same instance: the old rule plays.
        let old: BTreeMap<String, String> = [("ir_name".to_owned(), "null".to_owned())].into();
        plugin.params.deserialize_fields(&old);
        host_sets(&plugin.params.preset_idx, 0);
        assert!(plugin.params.chain_state.current().is_none());
        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::RestoreHostState]),
            "{tasks:?}"
        );
        execute(&mut plugin, tasks);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Bitey"), 0)),
            "the restore's capture was refused"
        );
        assert_eq!(saved_ir(&plugin.params), factory_file("Bitey").ir_name);
        plugin.deactivate();
    }

    #[test]
    fn legacy_restore_does_not_mark_dirty() {
        let mut plugin = plugin_with_params(0, 4);
        host_load_state(&plugin.params, "null", None);
        activate_at(&mut plugin, 512);
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));

        let gui = Arc::new(TestHost::default());
        let mut app = editor_on(&plugin, &gui);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.preset_handler.selected_preset_name(), Some("Crunch"));
        assert_eq!(
            gui.writes.load(Ordering::Relaxed),
            0,
            "the project was dirtied"
        );
        plugin.deactivate();
    }

    #[test]
    fn typing_in_save_as_does_not_recapture() {
        let (mut plugin, mut host) = running_plugin();
        host_load_state(&plugin.params, "null", Some(&edited("Clean", 1, 0.3, None)));
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        let snapshot_stages =
            || stages_json(&plugin.params.chain_state.current().unwrap().preset.stages);
        assert_eq!(snapshot_stages(), stages_json(&[level(0.3)]));

        let mut app = editor_on(
            &plugin,
            &Arc::new(TestHost {
                applies: true,
                ..TestHost::default()
            }),
        );
        let _ = editor::apply_ui(
            &mut app,
            Message::Preset(PresetMessage::Gui(PresetGuiMessage::ShowSave)),
        );
        for name in ["M", "My", "My "] {
            let _ = editor::apply_ui(
                &mut app,
                Message::Preset(PresetMessage::Gui(PresetGuiMessage::NameChanged(
                    name.to_owned(),
                ))),
            );
        }
        assert_eq!(snapshot_stages(), stages_json(&[level(0.3)]), "recaptured");
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Clean"), 1))
        );

        // Another preset is captured, with its file's bytes and host index.
        let _ = editor::apply_ui(
            &mut app,
            Message::Preset(PresetMessage::Select("Crunch".to_owned())),
        );
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
        assert_eq!(
            snapshot_stages(),
            stages_json(&factory_file("Crunch").stages)
        );
        plugin.deactivate();
    }

    #[test]
    fn editor_sync_selects_by_ref() {
        let mut plugin = plugin_with_params(0, base_param());
        host_load_state(
            &plugin.params,
            r#"[{"Level":{"gain":1.0}}]"#,
            Some(&edited("Crunch", 4, 1.0, None)),
        );
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();
        let mut app = editor_on(&plugin, &Arc::new(TestHost::default()));
        assert_eq!(app.preset_handler.selected_preset_name(), Some("Crunch"));

        host_load_state(
            &plugin.params,
            r#"[{"Level":{"gain":1.0}}]"#,
            Some(&edited("Djent", 5, 1.0, None)),
        );
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.preset_handler.selected_preset_name(), Some("Djent"));
        assert_eq!(plugin.params.preset_idx.value(), base_param());

        // The per-sync selection (no stale view) also follows the ref, not the index.
        app.preset_handler.load_preset_by_name("Bitey");
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.preset_handler.selected_preset_name(), Some("Djent"));
        plugin.deactivate();
    }

    /// The embedded (interim) list is by name; a pick writes the manifest position.
    #[test]
    fn an_embedded_list_pick_writes_the_host_number() {
        let plugin = plugin_with_params(0, 0);
        // Host order Zed, Alpha, Mid; the editor lists them by name.
        let named = |name: &str| Preset {
            name: name.to_owned(),
            ..Preset::default()
        };
        use_presets(
            &plugin.shared,
            vec![named("Zed"), named("Alpha"), named("Mid")],
        );
        let gui = TestHost::deferring();
        let mut app = editor_on(&plugin, &gui);
        assert_eq!(
            app.preset_handler.get_available_presets(),
            ["Alpha", "Mid", "Zed"]
        );
        let select = |name: &str| Message::Preset(PresetMessage::Select(name.to_owned()));

        let _ = editor::apply_ui(&mut app, select("Mid"));
        let param = &plugin.params.preset_idx;
        let queued = gui.queued.lock().unwrap().clone();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].1.to_bits(), param.preview_normalized(2).to_bits());
        assert_eq!(plugin.shared.preset_echo(), Some(2));
        assert!(app.backend.pending_writes(Instant::now()).preset_idx);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Mid"), 2))
        );
        gui.flush();
        assert_eq!(param.value(), 2);

        let _ = editor::apply_ui(&mut app, select("Zed"));
        gui.flush();
        assert_eq!(param.value(), 0);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Zed"), 0))
        );
    }

    // --- PS-5b1: host picks read the folder; restores read only the embedded copies ---

    use factory::scratch::{ScratchDir, gains, level_preset};
    use rustortion_core::preset::FACTORY_MANIFEST;
    use rustortion_core::preset::seed::{SEED_LOCK, SEED_RECORD};

    /// Host picks on `shared` read `dir`.
    fn use_folder(shared: &SharedState, dir: &Path) {
        assert!(shared.preset_dir.set(Some(dir.to_path_buf())).is_ok());
    }

    /// A folder seeded from the manifest.
    fn seeded_folder(name: &str) -> ScratchDir {
        let dir = ScratchDir::new(name);
        assert!(rustortion_core::preset::seed(dir.path(), FACTORY_MANIFEST).is_clean());
        dir
    }

    /// [`seeded_folder`] with `Crunch.json` edited to one Level of 0.25 (no cabinet or filters).
    fn folder_with_edited_crunch(name: &str) -> ScratchDir {
        let dir = seeded_folder(name);
        dir.write("Crunch", &level_preset("Crunch", 0.25));
        dir
    }

    /// An unfiltered instance at `preset` whose host picks read `dir`; not yet activated.
    fn folder_instance(dir: &ScratchDir, preset: i32) -> RustortionPlugin {
        let plugin = plugin_with_params(0, preset);
        host_sets(&plugin.params.hp_enabled, false);
        host_sets(&plugin.params.lp_enabled, false);
        use_folder(&plugin.shared, dir.path());
        plugin
    }

    /// [`folder_instance`] on [`base_idx`], activated and one block in.
    fn folder_plugin(dir: &ScratchDir) -> (RustortionPlugin, Host) {
        let mut plugin = folder_instance(dir, base_param());
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();
        (plugin, host)
    }

    /// Host sets `preset_idx` to `idx`; the queued `LoadPreset` runs.
    fn host_picks(plugin: &mut RustortionPlugin, host: &mut Host, idx: i32) {
        host_sets(&plugin.params.preset_idx, idx);
        host.block(plugin);
        let tasks = host.take_tasks();
        let expected = usize::try_from(idx).unwrap();
        assert!(
            matches!(tasks[..], [PluginTask::LoadPreset(i)] if i == expected),
            "{tasks:?}"
        );
        execute(plugin, tasks);
    }

    fn current_gains(params: &RustortionParams) -> Vec<f32> {
        gains(
            &params
                .chain_state
                .current()
                .expect("a current preset")
                .preset,
        )
    }

    /// The embedded Crunch is recorded at 4, and the folder's edited file (Level 0.25) does not play.
    fn assert_embedded_crunch(plugin: &mut RustortionPlugin) {
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
        let current = plugin.params.chain_state.current().unwrap();
        assert_eq!(
            stages_json(&current.preset.stages),
            stages_json(&factory_file("Crunch").stages)
        );
        let gain = engine_gain(plugin);
        assert!((gain - 0.25).abs() > 0.01, "the file plays ({gain})");
    }

    /// A project saved before `current_preset`, chainless at 4, reopened into a fresh instance.
    fn reopen_legacy_crunch(dir: &ScratchDir) {
        let mut plugin = folder_instance(dir, 4);
        host_load_state(&plugin.params, "null", None);
        activate_at(&mut plugin, 512);
        assert_embedded_crunch(&mut plugin);
        plugin.deactivate();
    }

    #[test]
    fn delete_seeded_preset_old_chainless_project_sounds_the_same_after_an_edit() {
        reopen_legacy_crunch(&folder_with_edited_crunch("legacy-edited"));
    }

    #[test]
    fn delete_seeded_preset_old_chainless_project_sounds_the_same_after_a_delete() {
        let dir = seeded_folder("legacy-deleted");
        dir.remove("Crunch");
        reopen_legacy_crunch(&dir);
    }

    #[test]
    fn rule_3_below_n_plays_the_embedded_copy_not_the_file() {
        let dir = folder_with_edited_crunch("rule-3-below-n");
        let (mut plugin, mut host) = folder_plugin(&dir);
        // A host load whose index moved off its snapshot's (saved without a task).
        host_load_state(&plugin.params, "null", Some(&edited("Clean", 1, 0.5, None)));
        host_sets(&plugin.params.preset_idx, 4);
        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::RestoreHostState]),
            "{tasks:?}"
        );
        execute(&mut plugin, tasks);
        assert_embedded_crunch(&mut plugin);
        plugin.deactivate();
    }

    #[test]
    fn rule_3_at_or_above_n_plays_the_snapshot() {
        let dir = ScratchDir::new("rule-3-above-n");
        dir.write("My_Lead", &level_preset("My Lead", 0.2));
        let mut plugin = folder_instance(&dir, 12);
        host_load_state(&plugin.params, "null", Some(&edited("Clean", 1, 0.5, None)));
        activate_at(&mut plugin, 512);
        assert!(
            (engine_gain(&mut plugin) - 0.5).abs() < 1e-6,
            "not the snapshot"
        );
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Clean"), 1))
        );
        plugin.deactivate();
    }

    #[test]
    fn chainless_user_snapshot_plays_after_its_file_is_deleted() {
        // "My Lead" was at 12; its file is gone and "Zed" now holds 12.
        let dir = ScratchDir::new("user-snapshot-deleted");
        dir.write("Zed", &level_preset("Zed", 0.3));
        let snapshot = CurrentPreset {
            preset_ref: PresetRef::user("My Lead"),
            host_idx: 12,
            preset: level_preset("My Lead", 0.2),
        };
        let mut plugin = folder_instance(&dir, 12);
        host_load_state(&plugin.params, "null", Some(&snapshot));
        activate_at(&mut plugin, 512);
        assert!(
            (engine_gain(&mut plugin) - 0.2).abs() < 1e-6,
            "not the snapshot"
        );
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("My Lead"), 12))
        );
        plugin.deactivate();
    }

    #[test]
    fn adding_a_user_preset_never_changes_a_restored_sound() {
        let dir = ScratchDir::new("adding-a-user-preset");
        dir.write("A", &level_preset("A", 0.6));
        dir.write("B", &level_preset("B", 0.7));
        let (mut plugin, mut host) = folder_plugin(&dir);
        host_picks(&mut plugin, &mut host, 13);
        assert_eq!(current_id(&plugin.params), Some((PresetRef::user("B"), 13)));
        let fields = plugin.params.serialize_fields();
        plugin.deactivate();

        // "A0" sorts between them, so 13 now names it in the folder.
        dir.write("A0", &level_preset("A0", 0.65));
        let mut reopened = folder_instance(&dir, 13);
        reopened.params.deserialize_fields(&fields);
        activate_at(&mut reopened, 512);
        assert!((engine_gain(&mut reopened) - 0.7).abs() < 1e-6, "not B");
        assert_eq!(
            current_id(&reopened.params),
            Some((PresetRef::user("B"), 13))
        );
        assert_eq!(reopened.params.preset_idx.value(), 13);
        reopened.deactivate();
    }

    #[test]
    fn live_pick_below_n_plays_the_user_file_else_the_embedded_copy() {
        let dir = folder_with_edited_crunch("live-pick-below-n");
        let (mut plugin, mut host) = folder_plugin(&dir);
        host_picks(&mut plugin, &mut host, 4);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("Crunch"), 4))
        );
        assert_eq!(current_gains(&plugin.params), [0.25]);
        assert!(
            (engine_gain(&mut plugin) - 0.25).abs() < 1e-6,
            "not the file"
        );

        // The file deleted: the next pick of 4 gets the embedded copy (Q8).
        dir.remove("Crunch");
        host_picks(&mut plugin, &mut host, base_param());
        host_picks(&mut plugin, &mut host, 4);
        assert_embedded_crunch(&mut plugin);
        plugin.deactivate();
    }

    #[test]
    fn live_pick_at_or_above_n_plays_that_rank() {
        let dir = ScratchDir::new("live-pick-above-n");
        dir.write("My_Lead", &level_preset("My Lead", 0.2));
        dir.write("Zed", &level_preset("Zed", 0.3));
        let (mut plugin, mut host) = folder_plugin(&dir);
        host_picks(&mut plugin, &mut host, 13);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("Zed"), 13))
        );
        assert!((engine_gain(&mut plugin) - 0.3).abs() < 1e-6, "not Zed");

        // No entry at 14: the chain stays and nothing is captured.
        let revision = plugin.params.chain_state.revision();
        host_picks(&mut plugin, &mut host, 14);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("Zed"), 13))
        );
        assert_eq!(plugin.params.chain_state.revision(), revision);
        assert!(
            (engine_gain(&mut plugin) - 0.3).abs() < 1e-6,
            "the chain moved"
        );
        plugin.deactivate();
    }

    #[test]
    fn take_host_preset_change_reads_the_live_folder() {
        let dir = ScratchDir::new("deactivated-live-pick");
        dir.write("My_Lead", &level_preset("My Lead", 0.2));
        let (mut plugin, _host) = folder_plugin(&dir);
        plugin.deactivate();
        host_sets(&plugin.params.preset_idx, 12);
        activate_at(&mut plugin, 512);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("My Lead"), 12))
        );
        assert!((engine_gain(&mut plugin) - 0.2).abs() < 1e-6, "not My Lead");
        plugin.deactivate();
    }

    #[test]
    fn activation_seeds_nothing() {
        let dir = ScratchDir::new("activation-seeds-nothing");
        dir.write("My_Lead", &level_preset("My Lead", 0.2));
        let (mut plugin, mut host) = folder_plugin(&dir);
        host_picks(&mut plugin, &mut host, 4);
        plugin.deactivate();
        host_sets(&plugin.params.preset_idx, 12);
        activate_at(&mut plugin, 512);
        assert_eq!(current_id(&plugin.params).map(|(_, i)| i), Some(12));
        plugin.deactivate();
        assert!(!dir.path().join(SEED_RECORD).exists(), "seeded");
        assert!(!dir.path().join(SEED_LOCK).exists(), "locked");

        // A missing folder is not created by a pick (m1); the embedded copy answers.
        let missing = dir.path().join("missing");
        let (mut plugin, mut host) = running_plugin();
        use_folder(&plugin.shared, &missing);
        host_picks(&mut plugin, &mut host, 4);
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
        assert!(!missing.exists(), "the pick created the folder");
        plugin.deactivate();
    }

    // C5: a restore mistaken for a live pick would read the file.

    #[test]
    fn a_host_load_with_an_index_change_in_one_block_reads_no_file() {
        let dir = folder_with_edited_crunch("c5-one-block");
        let (mut plugin, mut host) = folder_plugin(&dir);
        host_load_state(&plugin.params, "null", None);
        host_sets(&plugin.params.preset_idx, 4);
        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::RestoreHostState]),
            "{tasks:?}"
        );
        execute(&mut plugin, tasks);
        assert_embedded_crunch(&mut plugin);
        plugin.deactivate();
    }

    #[test]
    fn an_index_change_queued_before_a_host_load_reads_no_file() {
        let dir = folder_with_edited_crunch("c5-pending-load");
        let (mut plugin, mut host) = folder_plugin(&dir);
        // The index reaches `process()` a block before the load's generation bump.
        host_sets(&plugin.params.preset_idx, 4);
        host.block(&mut plugin);
        let mut tasks = host.take_tasks();
        host_load_state(&plugin.params, "null", None);
        host.block(&mut plugin);
        tasks.extend(host.take_tasks());
        assert!(
            matches!(
                tasks[..],
                [PluginTask::LoadPreset(4), PluginTask::RestoreHostState]
            ),
            "{tasks:?}"
        );
        execute(&mut plugin, tasks);
        assert_embedded_crunch(&mut plugin);
        plugin.deactivate();
    }

    #[test]
    fn a_fresh_instance_with_a_moved_index_reads_no_file() {
        let dir = folder_with_edited_crunch("c5-fresh-instance");
        // Saved at 1, moved to 4 while closed; a fresh instance has no last index (-1).
        let mut plugin = folder_instance(&dir, 4);
        assert!(plugin.last_preset_idx < 0);
        host_load_state(&plugin.params, "null", Some(&edited("Clean", 1, 0.5, None)));
        activate_at(&mut plugin, 512);
        assert_embedded_crunch(&mut plugin);
        plugin.deactivate();

        // No state load at all, so no pending generation: only the -1 tells it from a pick.
        let mut plugin = folder_instance(&dir, 4);
        activate_at(&mut plugin, 512);
        assert_embedded_crunch(&mut plugin);
        plugin.deactivate();
    }

    /// C6(a): a PS-5a-era `Factory` snapshot, its seeded file since edited or deleted.
    #[test]
    fn rule_2_factory_snapshot_plays_after_its_seeded_file_changed() {
        let edited_dir = folder_with_edited_crunch("rule-2-edited");
        let deleted_dir = seeded_folder("rule-2-deleted");
        deleted_dir.remove("Crunch");
        for dir in [&edited_dir, &deleted_dir] {
            let mut plugin = folder_instance(dir, 4);
            host_load_state(
                &plugin.params,
                "null",
                Some(&edited("Crunch", 4, 0.5, None)),
            );
            activate_at(&mut plugin, 512);
            assert!(
                (engine_gain(&mut plugin) - 0.5).abs() < 1e-6,
                "not the snapshot"
            );
            assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
            assert_eq!(current_gains(&plugin.params), [0.5]);
            plugin.deactivate();
        }
    }

    /// C6(b), Q4: chain, no current, index < 12: the cabinet is the embedded preset's.
    #[test]
    fn rule_1_cabinet_fallback_ignores_an_edited_seeded_file() {
        let mut rig = IrRig::new("rule_1_embedded_ir");
        // The embedded Crunch uses b.wav; the folder's edited Crunch uses a.wav.
        let embedded = Preset {
            name: "Crunch".to_owned(),
            ir_name: Some("b.wav".to_owned()),
            ..Preset::default()
        };
        use_presets(&rig.shared, vec![embedded]);
        let dir = ScratchDir::new("rule-1-cabinet");
        let file = Preset {
            ir_name: Some("a.wav".to_owned()),
            ..level_preset("Crunch", 1.0)
        };
        dir.write("Crunch", &file);
        use_folder(&rig.shared, dir.path());
        host_load_state(&rig.params, r#"[{"Level":{"gain":1.0}}]"#, None);
        host_sets(&rig.params.preset_idx, 4);

        restore_state(Some(&rig.handle), &rig.shared, &rig.params, SR, 1);
        assert_eq!(rig.playing(), Some('b'));
    }

    /// C6(g): the oversampling reload and the editor's repair resolve against the embedded list.
    #[test]
    fn oversampling_reload_and_repair_read_the_embedded_copy() {
        let dir = folder_with_edited_crunch("c6g-reload");
        let (mut plugin, _host) = folder_plugin(&dir);
        host_load_state(&plugin.params, "null", Some(&edited("Clean", 1, 0.5, None)));
        host_sets(&plugin.params.preset_idx, 4);
        let handle = plugin.shared.engine_handle().unwrap();
        change_oversampling_task(&handle, &plugin.shared, &plugin.params, 1);
        assert_embedded_crunch(&mut plugin);
        plugin.deactivate();

        let dir = folder_with_edited_crunch("c6g-repair");
        let (mut plugin, _host) = folder_plugin(&dir);
        let backend = gui_backend(&plugin);
        host_load_state(&plugin.params, "null", Some(&edited("Clean", 1, 0.5, None)));
        host_sets(&plugin.params.preset_idx, 4);
        let handle = plugin.shared.engine_handle().unwrap();
        handle.set_amp_chain(backend_chain(&[level(1.0)]));
        // A stale editor's chain write is refused, and what plays is put back.
        backend.persist_chain_state(&[level(1.0)]);
        let gain = engine_gain(&mut plugin);
        assert!((gain - 1.0).abs() > 0.01, "nothing was repaired ({gain})");
        assert!((gain - 0.25).abs() > 0.01, "the file plays ({gain})");
        plugin.deactivate();
    }

    /// PS-5a m2: a pick the state refused as stale writes no param and arms no echo.
    #[test]
    fn stale_pick_writes_no_param() {
        let (mut plugin, _host) = running_plugin();
        let gui = Arc::new(TestHost::default());
        let backend = gui_backend_on(&plugin, &gui);
        host_load_state(&plugin.params, "null", Some(&edited("Clean", 1, 0.3, None)));

        gui_pick(&backend, "Crunch");
        assert_eq!(
            gui.writes.load(Ordering::Relaxed),
            0,
            "the param was written"
        );
        assert_eq!(plugin.shared.preset_echo(), None);
        assert!(!backend.pending_writes(Instant::now()).preset_idx);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Clean"), 1))
        );

        // Once the editor has re-read the state, the pick goes through.
        backend.adopt_view(
            plugin.params.chain_state.generation(),
            plugin.params.chain_state.revision(),
        );
        gui_pick(&backend, "Crunch");
        assert_eq!(gui.writes.load(Ordering::Relaxed), 1);
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
        plugin.deactivate();
    }

    /// C6(e): the number a GUI pick from the folder's list writes is the one the engine reads.
    #[test]
    fn editor_and_engine_host_numbers_agree() {
        let dir = folder_with_edited_crunch("numbers-gui-engine");
        dir.write("My_Lead", &level_preset("My Lead", 0.2));
        dir.write("Zed", &level_preset("Zed", 0.3));
        let (mut plugin, _host) = folder_plugin(&dir);
        let gui = applying_host();
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        let names = app.preset_handler.get_available_presets().to_vec();
        assert_eq!(names.len(), 14);
        // Clean is selected; pick it last so every pick moves the selection.
        let clean = "Clean".to_owned();
        for name in names
            .iter()
            .filter(|n| **n != clean)
            .chain(std::iter::once(&clean))
        {
            run_ui(&mut app, select(name));
            let number = plugin.params.preset_idx.value();
            let picked = plugin.shared.live_current_at(number).unwrap();
            assert_eq!(
                Some(&picked.preset_ref),
                app.preset_handler.selected_ref(),
                "{name} at {number}"
            );
            assert_eq!(
                current_id(&plugin.params),
                Some((picked.preset_ref, number))
            );
        }
        plugin.deactivate();
    }

    // --- PS-5b2: the editor lists the folder ---

    use editor::{ReadyResult, WorkerGuard, presets_ready, spawn_bootstrap};
    use nice_plug_iced::iced::futures::channel::oneshot;
    use rustortion_core::preset::seed;
    use rustortion_ui::app::UpdateResult;
    use rustortion_ui::components::status_slot::{BarState, Shown, StatusKind};
    use std::sync::atomic::AtomicBool;

    fn applying_host() -> Arc<TestHost> {
        Arc::new(TestHost {
            applies: true,
            ..TestHost::default()
        })
    }

    fn select(name: &str) -> Message {
        Message::Preset(PresetMessage::Select(name.to_owned()))
    }

    fn pick(preset_ref: PresetRef) -> Message {
        Message::Preset(PresetMessage::Pick(preset_ref))
    }

    /// `future`'s output, awaited on a helper thread; bounded so a hung worker fails the test.
    fn wait_for<T: Send + 'static>(
        future: impl std::future::Future<Output = T> + Send + 'static,
    ) -> T {
        wait_within(future, Duration::from_secs(20))
    }

    /// [`wait_for`], bounded by `limit`.
    fn wait_within<T: Send + 'static>(
        future: impl std::future::Future<Output = T> + Send + 'static,
        limit: Duration,
    ) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(nice_plug_iced::iced::futures::executor::block_on(future));
        });
        rx.recv_timeout(limit)
            .expect("the future did not resolve in time")
    }

    /// Every `seed` in this binary queues on one process-wide lock behind ~47 fsyncing passes;
    /// under build load that wait passed 60 s, so anything waiting on a seed gets this bound.
    const SEED_QUEUE_BOUND: Duration = Duration::from_mins(2);

    /// The bootstrap's answer, bounded by [`SEED_QUEUE_BOUND`].
    fn ready(rx: oneshot::Receiver<ReadyResult>) -> ReadyResult {
        wait_within(rx, SEED_QUEUE_BOUND).expect("the bootstrap dropped its answer")
    }

    /// The messages `task` sends, as the editor's runtime would deliver them.
    fn task_messages(task: nice_plug_iced::iced::Task<Message>) -> Vec<Message> {
        use nice_plug_iced::iced::futures::StreamExt;
        use nice_plug_iced::iced::runtime::{Action, task::into_stream};
        let Some(stream) = into_stream(task) else {
            return Vec::new();
        };
        wait_for(
            stream
                .filter_map(|action| async move {
                    match action {
                        Action::Output(message) => Some(message),
                        _ => None,
                    }
                })
                .collect::<Vec<_>>(),
        )
    }

    /// `message` through the editor hook, then every message its tasks send (bounded).
    fn run_ui(app: &mut SharedApp<backend::PluginBackend>, message: Message) {
        let mut queue = std::collections::VecDeque::from([message]);
        for _ in 0..256 {
            let Some(message) = queue.pop_front() else {
                return;
            };
            if let UpdateResult::Handled(task) = editor::apply_ui(app, message) {
                queue.extend(task_messages(task));
            }
        }
        panic!("the editor's messages did not settle");
    }

    fn poll(app: &mut SharedApp<backend::PluginBackend>) {
        run_ui(app, Message::Preset(PresetMessage::Poll));
    }

    /// The real seed, as `boot` runs it.
    fn real_seed(dir: &Path) -> rustortion_core::preset::SeedReport {
        seed(dir, FACTORY_MANIFEST)
    }

    /// An editor on `plugin` whose bootstrap has finished: the folder listed.
    fn folder_editor(
        plugin: &RustortionPlugin,
        host: &Arc<TestHost>,
    ) -> (SharedApp<backend::PluginBackend>, WorkerGuard) {
        folder_editor_reporting(plugin, host, &AtomicBool::new(false))
    }

    fn folder_editor_reporting(
        plugin: &RustortionPlugin,
        host: &Arc<TestHost>,
        failure_shown: &AtomicBool,
    ) -> (SharedApp<backend::PluginBackend>, WorkerGuard) {
        let mut app = editor_on(plugin, host);
        let mut guard = WorkerGuard::default();
        let answer = ready(spawn_bootstrap(&plugin.shared, real_seed));
        presets_ready(&mut app, &mut guard, answer, failure_shown);
        (app, guard)
    }

    /// A seeded folder plus the user preset "My Lead" (one Level of 0.2): host number 12.
    fn folder_with_my_lead(name: &str) -> ScratchDir {
        let dir = seeded_folder(name);
        dir.write("My_Lead", &level_preset("My Lead", 0.2));
        dir
    }

    fn writes(host: &TestHost) -> usize {
        host.writes.load(Ordering::Relaxed)
    }

    fn status_line(app: &SharedApp<backend::PluginBackend>) -> Option<(StatusKind, String)> {
        match app.status.shown(BarState::default())? {
            Shown::Line { kind, text, .. } => Some((kind, text.to_owned())),
            Shown::Hint(_) => None,
        }
    }

    /// A folder made read-only for a test, restored on drop so it can be removed.
    struct ReadOnly<'a>(&'a ScratchDir);

    impl<'a> ReadOnly<'a> {
        /// `None` when the folder can still be written (root): the test has nothing to show.
        fn new(dir: &'a ScratchDir) -> Option<Self> {
            use std::os::unix::fs::PermissionsExt;
            let set = |mode| {
                std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode))
                    .unwrap();
            };
            set(0o500);
            let probe = dir.path().join("probe");
            if std::fs::write(&probe, b"").is_ok() {
                let _ = std::fs::remove_file(probe);
                set(0o755);
                return None;
            }
            Some(Self(dir))
        }
    }

    impl Drop for ReadOnly<'_> {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(self.0.path(), std::fs::Permissions::from_mode(0o755));
        }
    }

    #[test]
    fn bootstrap_lists_the_folder_and_turns_management_on() {
        let dir = folder_with_my_lead("bootstrap-lists");
        let (mut plugin, _host) = folder_plugin(&dir);
        let gui = Arc::new(TestHost::default());
        let mut app = editor_on(&plugin, &gui);
        // Until the folder is read: the embedded list, read-only, Clean shown.
        assert!(!app.backend.capabilities().has_preset_management);
        assert!(!app.preset_handler.polls());
        assert_eq!(app.preset_handler.get_available_presets().len(), 12);
        assert_eq!(app.preset_handler.selected_preset_name(), Some("Clean"));
        let restored = current_id(&plugin.params);
        assert_eq!(restored, Some((PresetRef::factory("Clean"), 1)));

        let mut guard = WorkerGuard::default();
        let answer = ready(spawn_bootstrap(&plugin.shared, real_seed));
        presets_ready(&mut app, &mut guard, answer, &AtomicBool::new(false));
        assert!(app.backend.capabilities().has_preset_management);
        assert!(app.preset_handler.polls());
        let names = app.preset_handler.get_available_presets();
        assert_eq!(names.len(), 13);
        assert!(names.iter().any(|n| n == "My Lead"));
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::user("Clean")),
            "C5: the seeded file of the restored preset"
        );
        assert_eq!(status_line(&app), None);
        assert_eq!(writes(&gui), 0, "the host was told something");
        assert_eq!(current_id(&plugin.params), restored, "captured on open");
        drop((app, guard));
        plugin.deactivate();
    }

    #[test]
    fn seeding_runs_off_the_gui_and_audio_threads() {
        let dir = ScratchDir::new("seed-thread");
        let plugin = folder_instance(&dir, base_param());
        let (tx, rx) = std::sync::mpsc::channel();
        let answer = ready(spawn_bootstrap(&plugin.shared, move |dir| {
            let me = std::thread::current();
            let _ = tx.send((me.id(), me.name().map(str::to_owned)));
            real_seed(dir)
        }));
        let (id, name) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_ne!(id, std::thread::current().id());
        assert_eq!(name.as_deref(), Some("preset-bootstrap"));
        assert!(answer.is_ok_and(|r| r.seed_failure.is_none()));
        assert!(dir.path().join(SEED_RECORD).exists());
    }

    #[test]
    fn gui_pick_writes_the_host_number_and_captures() {
        let dir = folder_with_my_lead("gui-pick-number");
        let (mut plugin, _host) = folder_plugin(&dir);
        let gui = applying_host();
        let (mut app, _guard) = folder_editor(&plugin, &gui);

        run_ui(&mut app, pick(PresetRef::user("My Lead")));
        assert_eq!(plugin.params.preset_idx.value(), 12);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("My Lead"), 12))
        );
        assert_eq!(current_gains(&plugin.params), [0.2]);

        run_ui(&mut app, pick(PresetRef::user("Crunch")));
        assert_eq!(plugin.params.preset_idx.value(), 4);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("Crunch"), 4))
        );
        let current = plugin.params.chain_state.current().unwrap();
        assert_eq!(
            stages_json(&current.preset.stages),
            stages_json(&factory_file("Crunch").stages)
        );
        plugin.deactivate();
    }

    #[test]
    fn polls_never_write_the_param_or_capture() {
        let dir = folder_with_my_lead("polls-no-write");
        let (mut plugin, mut host) = folder_plugin(&dir);
        let gui = Arc::new(TestHost::default());
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        let restored = current_id(&plugin.params);

        dir.write("Zed", &level_preset("Zed", 0.3));
        poll(&mut app);
        assert!(
            app.preset_handler
                .get_available_presets()
                .iter()
                .any(|n| n == "Zed")
        );
        // The shown preset's file goes, then comes back edited.
        dir.remove("Clean");
        poll(&mut app);
        assert!(app.preset_handler.share_looks().gone);
        dir.write("Clean", &level_preset("Clean", 0.9));
        poll(&mut app);
        assert!(!app.preset_handler.share_looks().gone);
        dir.remove("My_Lead");
        poll(&mut app);
        assert_eq!(current_id(&plugin.params), restored, "a poll captured");
        assert_eq!(plugin.params.preset_idx.value(), base_param());

        // A host pick of a deleted seeded preset shows its Factory ref; the file coming back
        // re-points the selection (C5), which is no pick either.
        dir.remove("Crunch");
        poll(&mut app);
        host_picks(&mut plugin, &mut host, 4);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::factory("Crunch"))
        );
        dir.write("Crunch", &level_preset("Crunch", 0.25));
        poll(&mut app);
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::user("Crunch"))
        );
        assert_eq!(
            current_id(&plugin.params),
            Some(crunch_at_4()),
            "re-point captured"
        );
        assert_eq!(writes(&gui), 0, "a poll wrote to the host");
        plugin.deactivate();
    }

    #[test]
    fn save_as_captures_and_marks_dirty() {
        let dir = folder_with_my_lead("save-as");
        let (mut plugin, _host) = folder_plugin(&dir);
        let gui = applying_host();
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        run_ui(&mut app, Message::SetStages(vec![level(0.6)]));
        let before = writes(&gui);

        run_ui(
            &mut app,
            Message::Preset(PresetMessage::Save("Alpha".to_owned())),
        );
        assert!(dir.path().join("Alpha.json").exists());
        // User-only names A-Z from 12: Alpha, My Lead.
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("Alpha"), 12))
        );
        assert_eq!(current_gains(&plugin.params), [0.6]);
        assert_eq!(plugin.params.preset_idx.value(), 12);
        assert_eq!(
            writes(&gui) - before,
            1,
            "one param write marks the project dirty"
        );
        plugin.deactivate();
    }

    #[test]
    fn update_refreshes_the_snapshot() {
        let dir = folder_with_my_lead("update-snapshot");
        let (mut plugin, mut host) = folder_plugin(&dir);
        let gui = applying_host();
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        run_ui(&mut app, pick(PresetRef::user("My Lead")));
        run_ui(&mut app, Message::SetStages(vec![level(0.7)]));
        assert_eq!(current_gains(&plugin.params), [0.2]);
        // The audio thread sees the pick's write and consumes its echo.
        host.block(&mut plugin);
        host.take_tasks();
        assert_eq!(plugin.shared.preset_echo(), None);
        let before = writes(&gui);

        run_ui(&mut app, Message::Preset(PresetMessage::Update));
        assert_eq!(
            plugin.shared.preset_echo(),
            None,
            "m3: an unchanged number arms no echo"
        );
        assert_eq!(
            gains(
                &dir.list()
                    .entries()
                    .iter()
                    .find(|e| e.preset_ref == PresetRef::user("My Lead"))
                    .unwrap()
                    .preset
            ),
            [0.7]
        );
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("My Lead"), 12))
        );
        assert_eq!(current_gains(&plugin.params), [0.7]);
        assert_eq!(plugin.params.preset_idx.value(), 12);
        assert_eq!(
            writes(&gui) - before,
            1,
            "the same number, sent as the dirty nudge"
        );
        plugin.deactivate();
    }

    #[test]
    fn delete_selected_captures_the_next() {
        let dir = folder_with_my_lead("delete-next");
        let (mut plugin, _host) = folder_plugin(&dir);
        let gui = applying_host();
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        run_ui(&mut app, pick(PresetRef::user("My Lead")));

        run_ui(
            &mut app,
            Message::Preset(PresetMessage::Delete("My Lead".to_owned())),
        );
        assert!(!dir.path().join("My_Lead.json").exists());
        // A-Z: "My Lead" then "NAM Starter", manifest position 9.
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("NAM Starter"), 9))
        );
        assert_eq!(plugin.params.preset_idx.value(), 9);
        plugin.deactivate();
    }

    #[test]
    fn two_instances_see_each_others_saves_via_the_poll() {
        let dir = seeded_folder("two-instances");
        let (mut a, _host_a) = folder_plugin(&dir);
        let (mut b, _host_b) = folder_plugin(&dir);
        let (gui_a, gui_b) = (applying_host(), Arc::new(TestHost::default()));
        let (mut app_a, _guard_a) = folder_editor(&a, &gui_a);
        let (mut app_b, _guard_b) = folder_editor(&b, &gui_b);
        let listed = |app: &SharedApp<backend::PluginBackend>| {
            app.preset_handler
                .get_available_presets()
                .iter()
                .any(|n| n == "Shared")
        };
        let b_current = current_id(&b.params);

        run_ui(
            &mut app_a,
            Message::Preset(PresetMessage::Save("Shared".to_owned())),
        );
        assert!(listed(&app_a));
        assert!(!listed(&app_b));
        poll(&mut app_b);
        assert!(listed(&app_b), "B's poll did not bring A's save");
        assert_eq!(writes(&gui_b), 0);
        assert_eq!(current_id(&b.params), b_current);
        a.deactivate();
        b.deactivate();
    }

    #[test]
    fn restored_deleted_preset_shows_deleted_and_keeps_playing() {
        rustortion_ui::i18n::set_language(rustortion_ui::i18n::Language::English);
        let dir = seeded_folder("restored-deleted");
        let mut plugin = folder_instance(&dir, 12);
        let snapshot = CurrentPreset {
            preset_ref: PresetRef::user("My Lead"),
            host_idx: 12,
            preset: level_preset("My Lead", 0.2),
        };
        host_load_state(&plugin.params, "null", Some(&snapshot));
        activate_at(&mut plugin, 512);
        assert!((engine_gain(&mut plugin) - 0.2).abs() < 1e-6);

        let gui = Arc::new(TestHost::default());
        let mut app = editor_on(&plugin, &gui);
        // The interim list adds the shown preset, so its name shows from the first frame.
        assert_eq!(app.preset_handler.selected_preset_name(), Some("My Lead"));
        assert_eq!(app.preset_handler.get_available_presets().len(), 13);

        let mut guard = WorkerGuard::default();
        let answer = ready(spawn_bootstrap(&plugin.shared, real_seed));
        presets_ready(&mut app, &mut guard, answer, &AtomicBool::new(false));
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::user("My Lead"))
        );
        assert!(app.preset_handler.share_looks().gone);
        poll(&mut app);
        assert_eq!(
            status_line(&app),
            Some((
                StatusKind::Warning,
                "'My Lead' is no longer in the preset folder. The project's saved settings are loaded."
                    .to_owned()
            ))
        );
        assert_eq!(writes(&gui), 0);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("My Lead"), 12))
        );
        assert!((engine_gain(&mut plugin) - 0.2).abs() < 1e-6);
        drop((app, guard));
        plugin.deactivate();
    }

    /// C7: Save As over the name of the shown, deleted preset leaves the ref as it was, and
    /// still captures the written bytes.
    #[test]
    fn save_as_over_a_deleted_selection_captures() {
        let dir = seeded_folder("save-over-deleted");
        let mut plugin = folder_instance(&dir, 12);
        let snapshot = CurrentPreset {
            preset_ref: PresetRef::user("My Lead"),
            host_idx: 12,
            preset: level_preset("My Lead", 0.2),
        };
        host_load_state(&plugin.params, "null", Some(&snapshot));
        activate_at(&mut plugin, 512);
        let gui = applying_host();
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        assert!(app.preset_handler.share_looks().gone);
        run_ui(&mut app, Message::SetStages(vec![level(0.5)]));
        let before = writes(&gui);

        run_ui(
            &mut app,
            Message::Preset(PresetMessage::Save("My Lead".to_owned())),
        );
        assert!(!app.preset_handler.share_looks().gone);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("My Lead"), 12))
        );
        assert_eq!(current_gains(&plugin.params), [0.5], "not captured");
        assert_eq!(writes(&gui) - before, 1);
        plugin.deactivate();
    }

    /// C5: an old project's `Factory` ref shows the seeded file of its name; nothing is captured.
    #[test]
    fn old_factory_ref_shows_the_seeded_user_preset_and_captures_nothing() {
        let dir = seeded_folder("old-factory-ref");
        let mut plugin = folder_instance(&dir, 4);
        host_load_state(&plugin.params, "null", None);
        activate_at(&mut plugin, 512);
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));

        let gui = Arc::new(TestHost::default());
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::user("Crunch"))
        );
        assert!(!app.preset_handler.share_looks().gone);
        poll(&mut app);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
        assert_eq!(writes(&gui), 0);
        plugin.deactivate();
    }

    #[test]
    fn unwritable_folder_falls_back_read_only_with_one_status_line() {
        rustortion_ui::i18n::set_language(rustortion_ui::i18n::Language::English);
        let dir = ScratchDir::new("unwritable");
        let Some(_read_only) = ReadOnly::new(&dir) else {
            return;
        };
        let shown = AtomicBool::new(false);
        let plugin = folder_instance(&dir, base_param());
        let gui = Arc::new(TestHost::default());
        let (app, _guard) = folder_editor_reporting(&plugin, &gui, &shown);
        let (kind, text) = status_line(&app).expect("no status line");
        assert_eq!(kind, StatusKind::Error);
        assert!(
            text.starts_with("Could not set up the preset folder: "),
            "{text}"
        );
        // The read-only fallback: every shipped preset, listed from the embedded copies.
        assert!(app.preset_handler.polls());
        assert_eq!(app.preset_handler.get_available_presets().len(), 12);
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::factory("Clean"))
        );

        // Another instance's editor in the same process: no second line.
        let other = folder_instance(&dir, base_param());
        let (app, _guard) = folder_editor_reporting(&other, &gui, &shown);
        assert_eq!(status_line(&app), None);
    }

    #[test]
    fn no_config_dir_keeps_the_embedded_read_only_list() {
        rustortion_ui::i18n::set_language(rustortion_ui::i18n::Language::English);
        let (mut plugin, _host) = running_plugin();
        let gui = Arc::new(TestHost::default());
        let mut app = editor_on(&plugin, &gui);
        let mut guard = WorkerGuard::default();
        let answer = ready(spawn_bootstrap(&plugin.shared, |_| {
            panic!("seeded with no folder")
        }));
        presets_ready(&mut app, &mut guard, answer, &AtomicBool::new(false));
        assert!(!app.preset_handler.polls());
        assert!(!app.backend.capabilities().has_preset_management);
        assert_eq!(app.preset_handler.get_available_presets().len(), 12);
        assert_eq!(
            status_line(&app),
            Some((
                StatusKind::Error,
                "Could not set up the preset folder: no configuration folder".to_owned()
            ))
        );
        assert_eq!(writes(&gui), 0);
        plugin.deactivate();
    }

    #[test]
    fn host_sync_follows_a_live_pick_by_ref() {
        let dir = folder_with_my_lead("host-sync-live");
        dir.remove("Crunch");
        let (mut plugin, mut host) = folder_plugin(&dir);
        let gui = Arc::new(TestHost::default());
        let (mut app, _guard) = folder_editor(&plugin, &gui);

        host_picks(&mut plugin, &mut host, 12);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::user("My Lead"))
        );
        assert_eq!(stages_json(&app.stages), stages_json(&[level(0.2)]));

        // Q8: a manifest number whose seeded file is gone plays the embedded copy, shown deleted.
        host_picks(&mut plugin, &mut host, 4);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::factory("Crunch"))
        );
        assert!(app.preset_handler.share_looks().gone);
        assert_embedded_crunch(&mut plugin);
        assert_eq!(writes(&gui), 0);
        plugin.deactivate();
    }

    /// C1: undo and redo move the selection with no Preset message; the capture follows.
    #[test]
    fn undo_of_a_pick_recaptures_the_earlier_preset() {
        let dir = folder_with_my_lead("undo-pick");
        let (mut plugin, _host) = folder_plugin(&dir);
        let gui = applying_host();
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        run_ui(&mut app, pick(PresetRef::user("My Lead")));
        assert_eq!(plugin.params.preset_idx.value(), 12);

        run_ui(&mut app, Message::Undo);
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::user("Clean"))
        );
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("Clean"), 1))
        );
        assert_eq!(plugin.params.preset_idx.value(), 1);

        run_ui(&mut app, Message::Redo);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("My Lead"), 12))
        );
        assert_eq!(plugin.params.preset_idx.value(), 12);
        plugin.deactivate();
    }

    /// C1: interim steps hold the embedded list's refs, so the folder's list starts a new history.
    #[test]
    fn presets_ready_clears_the_interim_history() {
        let dir = folder_with_my_lead("interim-history");
        let (mut plugin, _host) = folder_plugin(&dir);
        let gui = applying_host();
        let mut app = editor_on(&plugin, &gui);
        run_ui(&mut app, select("Crunch"));
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
        assert!(app.history.names().undo.is_some());

        let mut guard = WorkerGuard::default();
        let answer = ready(spawn_bootstrap(&plugin.shared, real_seed));
        presets_ready(&mut app, &mut guard, answer, &AtomicBool::new(false));
        assert!(app.history.names().undo.is_none());
        // C8: the target is read now, so the interim pick shows.
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::user("Crunch"))
        );
        drop((app, guard));
        plugin.deactivate();
    }

    // --- RL-3d3: the undo history lives with the instance ---

    fn first_bypassed(params: &RustortionParams) -> bool {
        params.chain_state.get().expect("a chain")[0].bypassed()
    }

    /// UN-5: closing the editor keeps undo and redo; the next window takes them back.
    #[test]
    fn the_history_survives_closing_and_reopening_the_editor() {
        let (mut plugin, _host, mut app) = plugin_with_open_editor();
        let _ = app.update(Message::ToggleStageBypass(0));
        let _ = app.update(Message::ToggleStageBypass(0));
        let _ = app.update(Message::Undo);
        assert!(first_bypassed(&plugin.params));
        let names = app.history.names();
        drop(app);

        let mut app = editor_on(&plugin, &applying_host());
        assert_eq!(app.history.len(), (1, 1));
        assert_eq!(app.history.names(), names);
        let _ = app.update(Message::Undo);
        assert!(!first_bypassed(&plugin.params), "undo after a reopen");
        let _ = app.update(Message::Redo);
        assert!(first_bypassed(&plugin.params), "redo after a reopen");

        // Another instance has its own (empty) history.
        let (mut other, _h, other_app) = plugin_with_open_editor();
        assert_eq!(other_app.history.len(), (0, 0));
        plugin.deactivate();
        other.deactivate();
    }

    /// An edit, a second one undone: steps on both sides.
    fn with_steps_on_both_sides(app: &mut SharedApp<backend::PluginBackend>) {
        let _ = app.update(Message::ToggleStageBypass(0));
        let _ = app.update(Message::ToggleStageBypass(0));
        let _ = app.update(Message::Undo);
        assert_eq!(app.history.len(), (1, 1));
    }

    fn host_picks_the_pitched_preset(plugin: &mut RustortionPlugin, host: &mut Host) {
        let (idx, _) = pitched_preset();
        host_sets(&plugin.params.preset_idx, i32::try_from(idx).unwrap());
        host.block(plugin);
        execute(plugin, host.take_tasks());
    }

    fn host_restores_a_state(plugin: &mut RustortionPlugin, host: &mut Host) {
        host_load(&plugin.params, r#"[{"Level":{"gain":0.5}}]"#);
        host.block(plugin);
        execute(plugin, host.take_tasks());
    }

    /// UN-8: a host preset pick replaces the rig, so the history empties, both sides.
    #[test]
    fn a_host_preset_pick_empties_the_history() {
        let (mut plugin, mut host, mut app) = plugin_with_open_editor();
        with_steps_on_both_sides(&mut app);
        host_picks_the_pitched_preset(&mut plugin, &mut host);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.history.len(), (0, 0));
        assert_eq!(app.history.names().undo, None);
        assert_eq!(app.history.names().redo, None);

        // With the editor closed, the next open finds it empty.
        let mut app = editor_on(&plugin, &applying_host());
        with_steps_on_both_sides(&mut app);
        drop(app);
        host_sets(&plugin.params.preset_idx, base_param());
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        let app = editor_on(&plugin, &applying_host());
        assert_eq!(app.history.len(), (0, 0));
        plugin.deactivate();
    }

    /// UN-8: a reactivation alone keeps the history; a host pick made while deactivated,
    /// applied at activation, empties it.
    #[test]
    fn a_host_pick_while_deactivated_empties_the_history() {
        let (mut plugin, _host, mut app) = plugin_with_open_editor();
        with_steps_on_both_sides(&mut app);
        plugin.deactivate();
        activate_at(&mut plugin, 512);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.history.len(), (1, 1), "a reactivation replaced nothing");

        plugin.deactivate();
        let (idx, _) = pitched_preset();
        host_sets(&plugin.params.preset_idx, i32::try_from(idx).unwrap());
        activate_at(&mut plugin, 512);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.history.len(), (0, 0));
        plugin.deactivate();
    }

    /// UN-8: a host state restore empties the history too, open or closed.
    #[test]
    fn a_host_state_restore_empties_the_history() {
        let (mut plugin, mut host, mut app) = plugin_with_open_editor();
        with_steps_on_both_sides(&mut app);
        host_restores_a_state(&mut plugin, &mut host);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.history.len(), (0, 0));

        with_steps_on_both_sides(&mut app);
        drop(app);
        host_restores_a_state(&mut plugin, &mut host);
        let app = editor_on(&plugin, &applying_host());
        assert_eq!(app.history.len(), (0, 0));
        plugin.deactivate();
    }

    /// UN-8: automation adds no step and clears none; a later undo puts back the rig from
    /// before the player's edit, the host's values of then included.
    #[test]
    fn automation_adds_no_step_and_clears_nothing() {
        let (mut plugin, mut host, mut app) = plugin_with_open_editor();
        let pitch = app.pitch_shift_control.get_semitones();
        let filters = app.input_filter_config;
        let _ = app.update(Message::ToggleStageBypass(0));
        let names = app.history.names();

        let gain = plugin.params.ir_gain.preview_plain(0.3);
        host_sets(&plugin.params.ir_gain, gain);
        host_sets(&plugin.params.ir_bypass, true);
        host_sets(&plugin.params.pitch_shift, pitch + 5);
        host_sets(&plugin.params.lp_enabled, true);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.pitch_shift_control.get_semitones(), pitch + 5);
        assert!(app.input_filter_config.lp_enabled);
        assert!(app.ir_cabinet_control.is_bypassed());
        assert_eq!(app.history.len(), (1, 0), "automation added or cleared");
        assert_eq!(app.history.names(), names);

        let _ = app.update(Message::Undo);
        assert!(!first_bypassed(&plugin.params));
        assert_eq!(app.pitch_shift_control.get_semitones(), pitch);
        assert_eq!(plugin.params.pitch_shift.value(), pitch);
        assert_eq!(app.input_filter_config.lp_enabled, filters.lp_enabled);
        assert!(!app.ir_cabinet_control.is_bypassed());
        assert!(!plugin.params.ir_bypass.value());
        plugin.deactivate();
    }

    /// The PS-5b2 ruling: on a reopen `PresetsReady` drops only the steps this window made
    /// before its list arrived; steps from earlier windows stay.
    #[test]
    fn presets_ready_on_a_reopen_keeps_earlier_steps_and_drops_interim_ones() {
        let dir = folder_with_my_lead("reopen-interim");
        let (mut plugin, _host) = folder_plugin(&dir);
        let gui = applying_host();
        let (mut app, guard) = folder_editor(&plugin, &gui);
        run_ui(&mut app, pick(PresetRef::user("My Lead")));
        let earlier = app.history.names();
        assert!(earlier.undo.is_some());
        drop((app, guard));

        let mut app = editor_on(&plugin, &gui);
        assert_eq!(app.history.names(), earlier, "shown from the first frame");
        run_ui(&mut app, select("Crunch"));
        assert_eq!(app.history.len(), (2, 0));
        let mut guard = WorkerGuard::default();
        let answer = ready(spawn_bootstrap(&plugin.shared, real_seed));
        presets_ready(&mut app, &mut guard, answer, &AtomicBool::new(false));
        assert_eq!(app.history.len(), (1, 0));
        assert_eq!(app.history.names(), earlier);
        drop((app, guard));
        plugin.deactivate();
    }

    /// C1 after a reopen: the kept steps still move the host's Preset param.
    #[test]
    fn undo_after_a_reopen_recaptures_the_preset_param() {
        let dir = folder_with_my_lead("undo-reopen");
        let (mut plugin, _host) = folder_plugin(&dir);
        let gui = applying_host();
        let (mut app, guard) = folder_editor(&plugin, &gui);
        run_ui(&mut app, pick(PresetRef::user("My Lead")));
        assert_eq!(plugin.params.preset_idx.value(), 12);
        drop((app, guard));

        let (mut app, _guard) = folder_editor(&plugin, &gui);
        run_ui(&mut app, Message::Undo);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("Clean"), 1))
        );
        assert_eq!(plugin.params.preset_idx.value(), 1);
        run_ui(&mut app, Message::Redo);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("My Lead"), 12))
        );
        assert_eq!(plugin.params.preset_idx.value(), 12);
        plugin.deactivate();
    }

    /// Review M1: the editor's own pick reaches `process()` as an echo, which is no host pick;
    /// nor is the re-capture of its undo.
    #[test]
    fn a_gui_pick_through_process_keeps_the_history() {
        let dir = folder_with_my_lead("gui-pick-process");
        let (mut plugin, mut host) = folder_plugin(&dir);
        let gui = applying_host();
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        run_ui(&mut app, pick(PresetRef::user("My Lead")));
        assert_eq!(plugin.params.preset_idx.value(), 12);
        let names = app.history.names();
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.history.len(), (1, 0));
        assert_eq!(app.history.names(), names);

        run_ui(&mut app, Message::Undo);
        assert_eq!(plugin.params.preset_idx.value(), 1);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.history.len(), (0, 1));
        plugin.deactivate();
    }

    /// Review m1: the pick is counted with the chain clear, so the sync that shows the new
    /// rig empties the history, and an edit after it is kept.
    #[test]
    fn the_sync_that_shows_a_host_pick_empties_the_history() {
        let (mut plugin, _host, mut app) = plugin_with_open_editor();
        with_steps_on_both_sides(&mut app);
        let (idx, _) = pitched_preset();
        let current = plugin
            .shared
            .embedded()
            .current_at(i32::try_from(idx).unwrap())
            .unwrap();
        let generation = plugin.params.chain_state.generation();
        assert!(
            plugin
                .params
                .chain_state
                .clear_for_preset(generation, current)
        );
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.history.len(), (0, 0));

        let _ = app.update(Message::ToggleStageBypass(0));
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(
            app.history.len(),
            (1, 0),
            "the edit on the new rig was dropped"
        );
        plugin.deactivate();
    }

    /// Review m2: a window closed before its list arrived leaves its interim steps (embedded
    /// refs) to no managed window.
    #[test]
    fn a_window_closed_before_its_list_leaves_no_interim_steps() {
        let dir = folder_with_my_lead("closed-interim");
        let (mut plugin, _host) = folder_plugin(&dir);
        let gui = applying_host();
        let (mut app, guard) = folder_editor(&plugin, &gui);
        run_ui(&mut app, pick(PresetRef::user("My Lead")));
        let earlier = app.history.names();
        drop((app, guard));

        let mut app = editor_on(&plugin, &gui);
        run_ui(&mut app, select("Crunch"));
        assert_eq!(app.history.len(), (2, 0));
        drop(app);

        let (app, _guard) = folder_editor(&plugin, &gui);
        assert_eq!(app.history.len(), (1, 0));
        assert_eq!(app.history.names(), earlier);
        plugin.deactivate();
    }

    /// Without a folder every window keeps the embedded list, so its steps stay (UN-5).
    #[test]
    fn windows_without_a_folder_keep_their_steps() {
        let (mut plugin, _host, mut app) = plugin_with_open_editor();
        let _ = app.update(Message::ToggleStageBypass(0));
        let mut guard = WorkerGuard::default();
        let answer = ready(spawn_bootstrap(&plugin.shared, real_seed));
        assert!(answer.is_err());
        presets_ready(&mut app, &mut guard, answer, &AtomicBool::new(true));
        let _ = app.update(Message::ToggleStageBypass(0));
        drop((app, guard));

        let mut app = editor_on(&plugin, &applying_host());
        let mut guard = WorkerGuard::default();
        let answer = ready(spawn_bootstrap(&plugin.shared, real_seed));
        presets_ready(&mut app, &mut guard, answer, &AtomicBool::new(true));
        assert_eq!(app.history.len(), (2, 0));
        plugin.deactivate();
    }

    /// The audio thread never takes the history's lock: blocks run, without allocating, while
    /// another thread holds it.
    #[test]
    fn process_never_touches_the_undo_history() {
        let (mut plugin, mut host, mut app) = plugin_with_open_editor();
        with_steps_on_both_sides(&mut app);
        let shared = plugin.shared.clone();
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _held = shared.lock_undo();
            held_tx.send(()).unwrap();
            // Bounded: a block stuck on the lock fails the timing check below.
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
        });
        held_rx.recv().unwrap();
        let start = Instant::now();
        for _ in 0..8 {
            assert_eq!(host.block(&mut plugin), 0, "a block allocated");
        }
        let took = start.elapsed();
        let _ = done_tx.send(());
        holder.join().unwrap();
        assert!(
            took < Duration::from_secs(4),
            "a block waited on the history"
        );
        plugin.deactivate();
    }

    /// C6(f): a user-only name ranked past 255 has no number: its pick records the held value
    /// and writes no other.
    #[test]
    fn a_pick_past_the_param_range_writes_no_param() {
        let dir = seeded_folder("past-range");
        for i in 0..245 {
            let name = format!("U{i:03}");
            dir.write(&name, &level_preset(&name, 0.5));
        }
        let (mut plugin, _host) = folder_plugin(&dir);
        let gui = TestHost::deferring();
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        let param = &plugin.params.preset_idx;
        let preset_writes = |gui: &TestHost| -> Vec<u32> {
            gui.queued
                .lock()
                .unwrap()
                .iter()
                .filter(|(p, _)| *p == param.as_ptr())
                .map(|(_, v)| v.to_bits())
                .collect()
        };

        run_ui(&mut app, pick(PresetRef::user("U244")));
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("U244"), base_param()))
        );
        let held = param.preview_normalized(base_param()).to_bits();
        let sent = preset_writes(&gui);
        assert!(
            !sent.is_empty() && sent.iter().all(|&v| v == held),
            "{sent:?}"
        );
        assert_eq!(plugin.shared.preset_echo(), None);

        run_ui(&mut app, pick(PresetRef::user("U243")));
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("U243"), 255))
        );
        assert_eq!(plugin.shared.preset_echo(), Some(255));
        assert!(preset_writes(&gui).contains(&param.preview_normalized(255).to_bits()));
        plugin.deactivate();
    }

    /// C6(d): the editor closed before its list arrived: the bootstrap still finishes, and the
    /// next open lists the folder.
    #[test]
    fn editor_closed_before_presets_ready() {
        let dir = ScratchDir::new("closed-early");
        let plugin = folder_instance(&dir, base_param());
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let answer = spawn_bootstrap(&plugin.shared, move |dir| {
            let _ = wait.recv_timeout(Duration::from_secs(10));
            real_seed(dir)
        });
        drop(answer);
        release.send(()).unwrap();
        assert!(plugin.shared.preset_threads().join(SEED_QUEUE_BOUND));

        let gui = Arc::new(TestHost::default());
        let (app, _guard) = folder_editor(&plugin, &gui);
        assert!(app.preset_handler.polls());
        assert_eq!(app.preset_handler.get_available_presets().len(), 12);
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::user("Clean"))
        );
    }

    /// C6(d): a pass that was not clean is run again at the next editor open.
    #[test]
    fn an_unclean_first_pass_is_retried_at_the_next_open() {
        // The real `seed`, whose per-process memo is what retries, on one file: 2 fsyncs, not 13.
        let crunch = *FACTORY_MANIFEST
            .iter()
            .find(|f| f.stem == "Crunch")
            .unwrap();
        let seed_crunch = move |dir: &Path| seed(dir, &[crunch]);
        let dir = ScratchDir::new("retry-seed");
        let plugin = folder_instance(&dir, base_param());
        {
            let Some(_read_only) = ReadOnly::new(&dir) else {
                return;
            };
            let first = ready(spawn_bootstrap(&plugin.shared, seed_crunch));
            assert!(first.is_ok_and(|r| r.seed_failure.is_some()));
        }
        let second = ready(spawn_bootstrap(&plugin.shared, seed_crunch));
        assert!(second.is_ok_and(|r| r.seed_failure.is_none()));
        assert!(dir.path().join(SEED_RECORD).exists());
        assert!(dir.path().join("Crunch.json").exists());
    }

    /// C3: the last drop waits for a seed still running, bounded.
    #[test]
    fn dropping_the_plugin_waits_for_a_seed_in_progress() {
        let dir = ScratchDir::new("drop-mid-seed");
        let plugin = folder_instance(&dir, base_param());
        let done = Arc::new(AtomicBool::new(false));
        let finished = done.clone();
        // A stand-in pass: the real one fsyncs, which a loaded machine can stretch past the limit.
        drop(spawn_bootstrap(&plugin.shared, move |_| {
            std::thread::sleep(Duration::from_millis(200));
            finished.store(true, Ordering::SeqCst);
            rustortion_core::preset::SeedReport::default()
        }));
        drop(plugin);
        assert!(
            done.load(Ordering::SeqCst),
            "dropped before the seed finished"
        );

        // A thread that will not finish is waited on for the limit only.
        let shared = Arc::new(SharedState::default());
        assert!(
            shared
                .preset_dir
                .set(Some(dir.path().to_path_buf()))
                .is_ok()
        );
        let (release, wait) = std::sync::mpsc::channel::<()>();
        drop(spawn_bootstrap(&shared, move |_| {
            let _ = wait.recv();
            rustortion_core::preset::SeedReport::default()
        }));
        let started = Instant::now();
        assert!(!shared.preset_threads().join(Duration::from_millis(50)));
        assert!(started.elapsed() < Duration::from_secs(5));
        release.send(()).unwrap();
        assert!(shared.preset_threads().join(SEED_QUEUE_BOUND));
    }

    /// K1: an answer delivered but never handled (the editor closed with `PresetsReady` still
    /// queued) shuts its worker down and joins it as it drops.
    #[test]
    fn an_unhandled_ready_message_shuts_its_worker_down() {
        let dir = seeded_folder("ready-unhandled");
        let plugin = folder_instance(&dir, base_param());
        let answer = ready(spawn_bootstrap(&plugin.shared, real_seed));
        let probe = answer.as_ref().ok().and_then(|r| r.io().cloned()).unwrap();
        drop(editor::ReadyMessage::new(answer));
        assert!(
            matches!(
                wait_for(probe.poll()),
                Err(rustortion_ui::handlers::preset_io::IoError::WorkerGone)
            ),
            "the worker outlived its answer"
        );
    }

    /// C3: the editor's drop joins both threads. Its worker is shut down with a save in flight,
    /// which is written first; the bootstrap thread is joined as before.
    #[test]
    fn the_editor_drop_joins_both_threads() {
        let dir = seeded_folder("drop-mid-save");
        let plugin = folder_instance(&dir, base_param());
        let gui = Arc::new(TestHost::default());
        let mut app = editor_on(&plugin, &gui);
        let mut guard = WorkerGuard::default();
        let answer = ready(spawn_bootstrap(&plugin.shared, real_seed));
        let probe = answer.as_ref().ok().and_then(|r| r.io().cloned()).unwrap();
        presets_ready(&mut app, &mut guard, answer, &AtomicBool::new(false));
        // The request is queued at once; its reply is never read.
        let _ = editor::apply_ui(
            &mut app,
            Message::Preset(PresetMessage::Save("Late".to_owned())),
        );

        drop((app, guard));
        assert!(dir.path().join("Late.json").exists(), "the save was lost");
        assert!(
            matches!(
                wait_for(probe.poll()),
                Err(rustortion_ui::handlers::preset_io::IoError::WorkerGone)
            ),
            "the worker outlived the editor"
        );
        assert!(plugin.shared.preset_threads().join(SEED_QUEUE_BOUND));
    }

    #[test]
    fn oversampling_reload_plays_snapshot_when_chainless() {
        let (mut plugin, mut host) = running_plugin();
        host_load_state(&plugin.params, "null", Some(&edited("Clean", 1, 0.0, None)));
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        // Something audible in the engine, so only a rebuild from the snapshot silences it.
        plugin
            .shared
            .engine_handle()
            .unwrap()
            .set_amp_chain(backend_chain(&[level(1.0)]));
        plugin
            .shared
            .requested_oversampling
            .store(2, Ordering::Relaxed);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        assert!(
            output_energy(&mut plugin, &mut host, 24, 4) < 1e-12,
            "the reload did not rebuild the snapshot"
        );
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Clean"), 1))
        );
        plugin.deactivate();
    }

    fn backend_chain(stages: &[StageConfig]) -> rustortion_core::amp::chain::AmplifierChain {
        let mut chain = rustortion_core::amp::chain::AmplifierChain::new();
        for stage in stages {
            chain.add_stage(stage.to_runtime(SR));
        }
        chain
    }

    // --- NG-3: stage meters ---

    /// Swap a lone noise gate into the running engine and play one block through it.
    fn play_a_gate(plugin: &mut RustortionPlugin, host: &mut Host) {
        let gate = StageConfig::NoiseGate(
            rustortion_core::amp::stages::noise_gate::NoiseGateConfig::DEFAULT,
        );
        plugin
            .shared
            .engine_handle()
            .unwrap()
            .set_amp_chain(backend_chain(&[gate]));
        host.block(plugin);
    }

    fn take_gate_meter(shared: &SharedState) -> Option<rustortion_core::amp::stages::StageMeter> {
        let mut out = [None; 2];
        shared.stage_meters.take_into(&mut out);
        assert_eq!(out[1], None, "only slot 0 holds a stage");
        out[0]
    }

    /// Note test 14: each instance has its own slots.
    #[test]
    fn stage_meters_are_per_instance() {
        let (mut a, mut host) = running_plugin();
        let (b, _) = running_plugin();
        play_a_gate(&mut a, &mut host);
        assert_eq!(take_gate_meter(&b.shared), None, "B read A's gate");
        assert!(
            take_gate_meter(&a.shared).is_some(),
            "A's engine publishes into A"
        );
        a.deactivate();
        drop(b);
    }

    /// Note test 15: `activate` attaches the slots, `deactivate` empties them.
    #[test]
    fn deactivate_clears_the_stage_meters() {
        let (mut plugin, mut host) = running_plugin();
        play_a_gate(&mut plugin, &mut host);
        assert!(
            take_gate_meter(&plugin.shared).is_some(),
            "activate attached"
        );
        host.block(&mut plugin);
        plugin.deactivate();
        assert_eq!(take_gate_meter(&plugin.shared), None);
    }

    /// Note test 16: the editor's read never waits on the engine mutex.
    #[test]
    fn the_stage_meter_read_ignores_a_held_engine_lock() {
        let (mut plugin, mut host) = running_plugin();
        play_a_gate(&mut plugin, &mut host);
        let backend = gui_backend(&plugin);
        let guard = plugin.shared.engine.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut out = [None; 2];
            backend.take_stage_meters(&mut out);
            let _ = tx.send(out[0]);
        });
        let read = rx.recv_timeout(Duration::from_secs(1));
        drop(guard);
        reader.join().unwrap();
        assert!(
            read.expect("the read blocked on the engine mutex")
                .is_some(),
            "the read missed the gate"
        );
        plugin.deactivate();
    }

    // --- RL-3j2: Input Level, the IN/OUT meters and trim gestures ---

    /// Linear gain of `db`: the SG-6 arithmetic the expectations below come from.
    fn gain_of(db: f32) -> f32 {
        10f32.powf(db / 20.0)
    }

    /// The host moves `param` to `gain` while playing: value now, smoother ramping (50 ms).
    fn host_moves(param: &FloatParam, gain: f32) {
        host_sets(param, gain);
        param.smoothed.set_target(SR, gain);
    }

    /// A running plugin whose engine passes the input unchanged: `[Level 1.0]`, HP/LP off,
    /// cabinet bypassed, no pitch, 1x; Input and Output Level at `input_db` / `output_db`.
    fn level_plugin(input_db: f32, output_db: f32) -> (RustortionPlugin, Host) {
        let mut plugin = plugin_with_params(0, base_param());
        host_sets(&plugin.params.hp_enabled, false);
        host_sets(&plugin.params.lp_enabled, false);
        host_sets(&plugin.params.ir_bypass, true);
        host_sets(&plugin.params.input_level, gain_of(input_db));
        host_sets(&plugin.params.output_level, gain_of(output_db));
        editor_store(&plugin.params, &[level(1.0)]);
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();
        (plugin, host)
    }

    /// `blocks` blocks of a 1 kHz sine of `amplitude` on both channels; returns the peak the
    /// host got back on either channel in the last block.
    fn play_sine(
        plugin: &mut RustortionPlugin,
        host: &mut Host,
        amplitude: f32,
        blocks: usize,
    ) -> f32 {
        let mut n = 0_u32;
        let mut peak = 0.0_f32;
        for _ in 0..blocks {
            let len = host.channels[0].len();
            for i in 0..len {
                #[allow(clippy::cast_precision_loss)]
                let t = (n + u32::try_from(i).unwrap()) as f32 / SR;
                let s = amplitude * (std::f32::consts::TAU * 1000.0 * t).sin();
                for channel in &mut host.channels {
                    channel[i] = s;
                }
            }
            n += u32::try_from(len).unwrap();
            host.block(plugin);
            peak = host
                .channels
                .iter()
                .flatten()
                .fold(0.0_f32, |m, s| m.max(s.abs()));
        }
        peak
    }

    fn out_info(
        backend: &backend::PluginBackend,
    ) -> rustortion_core::audio::peak_meter::PeakMeterInfo {
        match backend.get_peak_meter_info() {
            Some(rustortion_ui::backend::ExternalEvent::PeakMeterUpdate { info, .. }) => info,
            other => panic!("no OUT reading: {other:?}"),
        }
    }

    fn in_info(
        backend: &backend::PluginBackend,
    ) -> rustortion_core::audio::peak_meter::PeakMeterInfo {
        backend.get_input_peak_info().expect("no IN reading")
    }

    fn state_of(params: &[(&str, nice_plug::plugin::ParamValue)]) -> PluginState {
        PluginState {
            version: String::new(),
            params: params
                .iter()
                .map(|(id, v)| ((*id).to_owned(), v.clone()))
                .collect(),
            fields: BTreeMap::new(),
        }
    }

    fn f32_param(state: &PluginState, id: &str) -> f32 {
        match state.params.get(id) {
            Some(nice_plug::plugin::ParamValue::F32(v)) => *v,
            other => panic!("{id}: {other:?}"),
        }
    }

    /// Test 5.
    #[test]
    fn a_state_without_input_level_loads_at_unity_and_others_keep_theirs() {
        use nice_plug::plugin::ParamValue;
        let mut old = state_of(&[("output_level", ParamValue::F32(0.5))]);
        RustortionPlugin::filter_state(&mut old);
        assert!((f32_param(&old, "input_level") - 1.0).abs() < f32::EPSILON);
        assert!((f32_param(&old, "output_level") - 0.5).abs() < f32::EPSILON);
        assert_eq!(old.params.len(), 2);

        let mut new = state_of(&[("input_level", ParamValue::F32(0.25))]);
        RustortionPlugin::filter_state(&mut new);
        assert!((f32_param(&new, "input_level") - 0.25).abs() < f32::EPSILON);
        assert!(!new.params.contains_key("output_level"));
    }

    /// What nice-plug's `deserialize_object` does (`wrapper/state.rs:141-202`): the filter,
    /// then each param snapped, then the persisted fields.
    fn host_restores(params: &RustortionParams, mut state: PluginState) {
        use nice_plug::params::InternalParamMut as _;
        use nice_plug::plugin::ParamValue;
        RustortionPlugin::filter_state(&mut state);
        let map = params.param_map();
        for (id, value) in &state.params {
            let (_, ptr, _) = map.iter().find(|(p, ..)| p == id).expect("known id");
            // SAFETY: `ptr` comes from the live params struct; no wrapper runs alongside.
            unsafe {
                match (ptr, value) {
                    (ParamPtr::FloatParam(p), ParamValue::F32(v)) => {
                        (**p)._internal_set_plain_value(*v);
                    }
                    (ParamPtr::IntParam(p), ParamValue::I32(v)) => {
                        (**p)._internal_set_plain_value(*v);
                    }
                    (ParamPtr::BoolParam(p), ParamValue::Bool(v)) => {
                        (**p)._internal_set_plain_value(*v);
                    }
                    other => panic!("{id}: {other:?}"),
                }
                ptr._internal_update_smoother(SR, true);
            }
        }
        params.deserialize_fields(&state.fields);
    }

    /// C2: `filter_state` and PS-5a's legacy path compose on one old state.
    #[test]
    fn an_old_state_into_a_live_instance_resets_input_level_and_restores_by_index() {
        use nice_plug::plugin::ParamValue;
        let (mut plugin, mut host) = running_plugin();
        host_load_state(
            &plugin.params,
            "null",
            Some(&edited("Crunch", 4, 0.3, None)),
        );
        host_sets(&plugin.params.preset_idx, 4);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
        host_moves(&plugin.params.input_level, gain_of(-12.0));

        // Saved before Input Level and before `current_preset`.
        let mut old = state_of(&[
            ("preset_idx", ParamValue::I32(0)),
            ("output_level", ParamValue::F32(1.0)),
        ]);
        old.fields = [("ir_name".to_owned(), "null".to_owned())].into();
        host_restores(&plugin.params, old);
        assert!((plugin.params.input_level.value() - 1.0).abs() < f32::EPSILON);
        assert!((plugin.params.input_level.smoothed.next() - 1.0).abs() < f32::EPSILON);
        assert!(plugin.params.chain_state.current().is_none());

        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::RestoreHostState]),
            "{tasks:?}"
        );
        execute(&mut plugin, tasks);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Bitey"), 0))
        );
        plugin.deactivate();
    }

    /// Test 6: 0.5 at -12 dB is -18.02 dBFS on the IN meter.
    #[test]
    fn the_in_meter_reads_after_input_level() {
        let (mut plugin, mut host) = level_plugin(-12.0, 0.0);
        play_sine(&mut plugin, &mut host, 0.5, 8);
        let info = in_info(&gui_backend(&plugin));
        assert!((info.peak_db - (-18.02)).abs() < 0.05, "{}", info.peak_db);
        plugin.deactivate();
    }

    /// Tests 7 and 15: the OUT meter reads what the host gets, after Output Level.
    #[test]
    fn the_out_meter_reads_after_output_level() {
        let (mut plugin, mut host) = level_plugin(0.0, -6.0);
        let peak = play_sine(&mut plugin, &mut host, 0.5, 8);
        assert!((peak - 0.2506).abs() < 2e-3, "host peak {peak}");
        let info = out_info(&gui_backend(&plugin));
        assert!((info.peak_db - (-12.04)).abs() < 0.1, "{}", info.peak_db);
        plugin.deactivate();
    }

    /// Test 8: each level is applied once, and never by the engine's trims.
    #[test]
    fn levels_are_applied_once_and_the_engine_trims_stay_at_unity() {
        let (mut plugin, mut host) = level_plugin(-12.0, -6.0);
        let backend = gui_backend(&plugin);
        backend.set_input_trim_db(-12.0);
        backend.set_output_trim_db(-6.0);
        play_sine(&mut plugin, &mut host, 0.5, 8);
        assert_eq!(
            plugin.engine.as_ref().expect("activated").trim_gains(),
            (1.0, 1.0)
        );
        let info = out_info(&backend);
        assert!((info.peak_db - (-24.02)).abs() < 0.1, "{}", info.peak_db);
        plugin.deactivate();
    }

    /// Test 9: a host move ramps over 50 ms, one small step at a time.
    #[test]
    fn an_input_level_move_ramps_without_a_step() {
        let (mut plugin, mut host) = level_plugin(0.0, 0.0);
        host_moves(&plugin.params.input_level, gain_of(-12.0));
        // Logarithmic over N = 0.05 * SR steps: the first (largest) step is 0.5 * (1 - r^(1/N)).
        let steps = 0.05 * SR;
        let max_step = 1.05 * 0.5 * (1.0 - gain_of(-12.0).powf(steps.recip()));
        let mut seen = Vec::with_capacity(48 * 512);
        for _ in 0..48 {
            // The host hands back the output in place, so DC goes in again each block.
            for channel in &mut host.channels {
                channel.fill(0.5);
            }
            host.block(&mut plugin);
            seen.extend_from_slice(&plugin.input_buf[..512]);
        }
        let mut previous = 0.5_f32;
        for (i, &s) in seen.iter().enumerate() {
            assert!(s <= previous, "rose at {i}: {previous} -> {s}");
            assert!(previous - s <= max_step, "step at {i}: {}", previous - s);
            previous = s;
        }
        let after_half_a_second = seen[24_000];
        assert!(
            (after_half_a_second - 0.1256).abs() < 1e-3,
            "{after_half_a_second}"
        );
        plugin.deactivate();
    }

    /// Test 10: a host preset change does not touch Input Level (SG-7).
    #[test]
    fn a_host_preset_change_keeps_the_input_level() {
        let (mut plugin, mut host) = level_plugin(-12.0, 0.0);
        host_sets(
            &plugin.params.preset_idx,
            i32::try_from(factory_idx("Crunch")).unwrap(),
        );
        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::LoadPreset(_)]),
            "{tasks:?}"
        );
        execute(&mut plugin, tasks);
        host.block(&mut plugin);
        let level = &plugin.params.input_level;
        assert!((level.value() - gain_of(-12.0)).abs() < 1e-6);
        assert!((level.smoothed.next() - gain_of(-12.0)).abs() < 1e-6);
        plugin.deactivate();
    }

    fn is_silence(info: &rustortion_core::audio::peak_meter::PeakMeterInfo) -> bool {
        (info.peak_db - (-100.0)).abs() < f32::EPSILON && info.peak_linear == 0.0
    }

    /// Test 11: `reset()` and `deactivate()` leave both meters at silence.
    #[test]
    fn reset_and_deactivate_silence_both_meters() {
        let (mut plugin, mut host) = level_plugin(0.0, 0.0);
        let backend = gui_backend(&plugin);
        play_sine(&mut plugin, &mut host, 0.5, 2);
        assert!(in_info(&backend).peak_db > -10.0);
        assert!(out_info(&backend).peak_db > -10.0);

        plugin.reset();
        assert!(is_silence(&in_info(&backend)));
        assert!(is_silence(&out_info(&backend)));

        play_sine(&mut plugin, &mut host, 0.5, 2);
        let held = plugin.shared.level_meters().expect("published");
        plugin.deactivate();
        assert!(is_silence(&held.input.get_info()));
        assert!(is_silence(&held.output.get_info()));
        assert!(plugin.shared.level_meters().is_none());
        assert!(is_silence(&in_info(&backend)));
        assert!(is_silence(&out_info(&backend)));
    }

    /// m1: a non-finite input sample never reaches the IN meter, and is reported once.
    #[test]
    fn a_non_finite_input_is_zeroed_before_the_in_meter_and_reported() {
        let (mut plugin, mut host) = level_plugin(0.0, 0.0);
        for channel in &mut host.channels {
            channel.fill(0.25);
        }
        host.channels[0][7] = f32::INFINITY;
        host.block(&mut plugin);
        let info = in_info(&gui_backend(&plugin));
        assert!(info.peak_db.is_finite(), "{}", info.peak_db);
        assert!(
            (info.peak_linear - 0.25).abs() < 1e-6,
            "{}",
            info.peak_linear
        );
        let reports = host
            .take_tasks()
            .iter()
            .filter(|t| matches!(t, PluginTask::LogRuntimeIssue(m) if m.contains("Non-finite")))
            .count();
        assert_eq!(reports, 1);
        plugin.deactivate();
    }

    /// Test 12: a GUI write shows at once, reaches the param on the host's echo, and is clamped.
    #[test]
    fn a_trim_write_shows_before_its_echo_and_is_clamped() {
        let plugin = plugin_with_params(0, 0);
        let host = TestHost::deferring();
        let backend = gui_backend_on(&plugin, &host);
        backend.set_input_trim_db(-12.5);
        assert!((backend.input_trim_db() - (-12.5)).abs() < 1e-4);
        assert!((plugin.params.input_level.value() - 1.0).abs() < f32::EPSILON);
        assert!(backend.has_pending_writes());

        host.flush();
        assert!((plugin.params.input_level.value() - 0.237_137).abs() < 1e-5);
        assert!(!backend.pending_writes(Instant::now()).input_level);
        assert!(!backend.has_pending_writes());

        let writes = host.writes.load(Ordering::Relaxed);
        backend.set_input_trim_db(f32::NAN);
        assert_eq!(
            host.writes.load(Ordering::Relaxed),
            writes,
            "NaN was written"
        );
        backend.set_input_trim_db(40.0);
        host.flush();
        assert!((plugin.params.input_level.value() - 3.981_07).abs() < 1e-4);

        backend.set_output_trim_db(-6.0);
        host.flush();
        assert!((plugin.params.output_level.value() - gain_of(-6.0)).abs() < 1e-5);
        assert!((backend.output_trim_db() - (-6.0)).abs() < 1e-3);
    }

    /// Test 13: host moves read through, except over a GUI write still waiting for its echo.
    #[test]
    fn a_trim_follows_the_host_unless_a_write_is_pending() {
        use rustortion_ui::backend::Trim;
        let plugin = plugin_with_params(0, 0);
        let host = TestHost::deferring();
        let backend = gui_backend_on(&plugin, &host);
        host_sets(&plugin.params.input_level, gain_of(-6.0));
        assert!((backend.input_trim_db() - (-6.0)).abs() < 1e-3);

        backend.set_input_trim_db(-12.5);
        let now = Instant::now();
        assert!((backend.trim_db_at(Trim::Input, now) - (-12.5)).abs() < 1e-4);
        let later = now + backend::PENDING_WRITE_TIMEOUT + Duration::from_millis(1);
        assert!((backend.trim_db_at(Trim::Input, later) - (-6.0)).abs() < 1e-3);
        assert!(
            !backend.has_pending_writes(),
            "the expired write still polls"
        );
    }

    fn gesture_counts(host: &TestHost) -> (usize, usize, usize) {
        (
            host.begins.load(Ordering::Relaxed),
            host.writes.load(Ordering::Relaxed),
            host.ends.load(Ordering::Relaxed),
        )
    }

    fn applying_backend(plugin: &RustortionPlugin) -> (Arc<TestHost>, backend::PluginBackend) {
        let host = Arc::new(TestHost {
            applies: true,
            ..TestHost::default()
        });
        let backend = gui_backend_on(plugin, &host);
        (host, backend)
    }

    /// Test 14: one host gesture per drag, and none left open.
    #[test]
    fn a_trim_drag_is_one_host_gesture() {
        use rustortion_ui::backend::Trim;
        let plugin = plugin_with_params(0, 0);

        let (host, backend) = applying_backend(&plugin);
        backend.begin_trim_edit(Trim::Input);
        backend.begin_trim_edit(Trim::Input);
        for db in [-1.0, -2.0, -3.0, -4.0, -5.0] {
            backend.set_input_trim_db(db);
        }
        backend.end_trim_edit(Trim::Input);
        assert_eq!(gesture_counts(&host), (1, 5, 1));
        backend.end_trim_edit(Trim::Input);
        assert_eq!(gesture_counts(&host), (1, 5, 1), "an end with no begin");

        let (host, backend) = applying_backend(&plugin);
        backend.set_input_trim_db(-3.0);
        assert_eq!(gesture_counts(&host), (1, 1, 1), "a set outside a drag");

        let (host, backend) = applying_backend(&plugin);
        backend.begin_trim_edit(Trim::Output);
        backend.set_output_trim_db(-6.0);
        backend.end_trim_edit(Trim::Output);
        assert_eq!(gesture_counts(&host), (1, 1, 1));
        assert!((plugin.params.output_level.value() - gain_of(-6.0)).abs() < 1e-5);
        assert!((plugin.params.input_level.value() - gain_of(-3.0)).abs() < 1e-5);

        let (host, backend) = applying_backend(&plugin);
        backend.begin_trim_edit(Trim::Input);
        backend.set_input_trim_db(-8.0);
        drop(backend);
        assert_eq!(
            gesture_counts(&host),
            (1, 1, 1),
            "closing mid-drag left it open"
        );

        // A state load mid-drag replaces the editor's sync state, not the open gesture.
        let (host, backend) = applying_backend(&plugin);
        backend.begin_trim_edit(Trim::Input);
        backend.set_input_trim_db(-9.0);
        backend.adopt_view(plugin.params.chain_state.generation() + 1, 0);
        backend.end_trim_edit(Trim::Input);
        assert_eq!(gesture_counts(&host), (1, 1, 1));
    }

    /// C1: a drag whose mouse release never arrived is ended after the idle limit.
    #[test]
    fn an_idle_trim_gesture_is_ended_on_the_editor_tick() {
        use rustortion_ui::backend::Trim;
        let plugin = plugin_with_params(0, 0);
        let (host, backend) = applying_backend(&plugin);
        backend.begin_trim_edit(Trim::Input);
        backend.set_input_trim_db(-4.0);
        let set_at = Instant::now();

        backend.end_idle_trim_gestures(set_at + Duration::from_millis(1500));
        assert_eq!(gesture_counts(&host), (1, 1, 0), "ended while in use");
        backend.end_idle_trim_gestures(set_at + Duration::from_millis(2001));
        assert_eq!(gesture_counts(&host), (1, 1, 1));
        backend.end_trim_edit(Trim::Input);
        drop(backend);
        assert_eq!(gesture_counts(&host), (1, 1, 1), "ended twice");
    }

    /// Test 16: both levels ramping, both meters, clipping input and a reset never allocate.
    #[test]
    fn level_params_and_meters_do_not_allocate() {
        let (mut plugin, mut host) = level_plugin(0.0, 0.0);
        for block in 0..40_u16 {
            for channel in &mut host.channels {
                for (i, s) in channel.iter_mut().enumerate() {
                    *s = 2.0 * (f32::from(u16::try_from(i).unwrap()) * 0.0576).sin();
                }
            }
            if block == 10 {
                host_moves(&plugin.params.input_level, gain_of(-20.0));
                host_moves(&plugin.params.output_level, gain_of(6.0));
            }
            if block == 15 {
                host.channels[1][3] = f32::NAN;
            }
            assert_eq!(host.block(&mut plugin), 0, "block {block} allocated");
            if block == 20 {
                assert_eq!(heap_ops(|| plugin.reset()), 0, "reset allocated");
            }
        }
        assert!(in_info(&gui_backend(&plugin)).peak_db > -100.0);
        plugin.deactivate();
    }

    // --- TUNER-P: the tuner in the plugin ---

    /// The sine `play_sine` feeds, for the tuner readings below.
    const SINE_HZ: f32 = 1000.0;

    /// `level_plugin(0, 0)`, but activated in `ProcessMode::Offline` (a render).
    fn offline_level_plugin() -> (RustortionPlugin, Host) {
        let mut plugin = plugin_with_params(0, base_param());
        host_sets(&plugin.params.hp_enabled, false);
        host_sets(&plugin.params.lp_enabled, false);
        host_sets(&plugin.params.ir_bypass, true);
        editor_store(&plugin.params, &[level(1.0)]);
        let config = BufferConfig {
            sample_rate: SR,
            min_buffer_size: None,
            max_buffer_size: 512,
            process_mode: ProcessMode::Offline,
        };
        snap_smoothers(&plugin.params);
        assert!(plugin.activate_with(&config, &ActivateProbe::default(), |_, _| {}));
        plugin.reset();
        let mut host = Host::new(512);
        host.block(&mut plugin);
        (plugin, host)
    }

    /// Spec test: every channel is silent while the tuner is on, with a non-zero input (C5b),
    /// and the sound returns once it is off. The IN meter keeps metering while muted (C5a).
    #[test]
    fn the_tuner_mutes_every_channel_while_on_and_not_after() {
        let (mut plugin, mut host) = level_plugin(0.0, 0.0);
        let before = play_sine(&mut plugin, &mut host, 0.5, 4);
        assert!((before - 0.5).abs() < 0.01, "passes the input: {before}");

        plugin.shared.set_tuner_enabled(true);
        let muted = play_sine(&mut plugin, &mut host, 0.5, 4);
        assert_eq!(muted.to_bits(), 0.0_f32.to_bits(), "muted: {muted}");
        // The IN meter holds its peak; reset it so the reading comes from the muted blocks.
        plugin.reset();
        play_sine(&mut plugin, &mut host, 0.5, 4);
        let input = in_info(&gui_backend(&plugin)).peak_db;
        assert!(
            // 20·log10(0.5) = -6.02 dB.
            (input + 6.02).abs() < 0.5,
            "IN while muted: {input}"
        );

        plugin.shared.set_tuner_enabled(false);
        let after = play_sine(&mut plugin, &mut host, 0.5, 4);
        assert!((after - 0.5).abs() < 0.01, "sound back: {after}");
        plugin.deactivate();
    }

    /// SG-7: the tuner taps the raw input, so a -30 dB Input Level cannot make it deaf. A
    /// 0.05 sine is RMS 0.035, above the detector's 0.01 floor; after -30 dB it is 0.0011.
    #[test]
    fn the_tuner_hears_the_raw_input_below_input_level() {
        let (mut plugin, mut host) = level_plugin(-30.0, 0.0);
        let backend = gui_backend(&plugin);
        plugin.shared.set_tuner_enabled(true);
        backend.reset_tuner();
        // 12 blocks of 512: more than the 4096-sample analysis window.
        play_sine(&mut plugin, &mut host, 0.05, 12);
        let info = backend.tuner_info().expect("a running tuner");
        let hz = info.frequency.expect("a reading from the raw input");
        assert!((hz - SINE_HZ).abs() < 2.0, "{hz}");
        plugin.deactivate();
        assert!(backend.tuner_info().is_none(), "no tuner while deactivated");
    }

    /// Spec test: after a reactivation with the tuner on the plugin is still muted, on a new
    /// tuner; the old one is released (no leak) and turning it off brings the sound back.
    #[test]
    fn reactivation_with_the_tuner_on_stays_muted_on_a_new_tuner() {
        let (mut plugin, mut host) = level_plugin(0.0, 0.0);
        plugin.shared.set_tuner_enabled(true);
        let first = plugin.shared.tuner().expect("published");
        plugin.deactivate();
        assert!(plugin.shared.tuner().is_none());
        assert!(plugin.tuner.is_none());
        assert_eq!(Arc::strong_count(&first), 1, "the slot let go of it");

        activate_at(&mut plugin, 512);
        let second = plugin.shared.tuner().expect("published");
        assert!(!Arc::ptr_eq(&first, &second));
        let muted = play_sine(&mut plugin, &mut host, 0.5, 4);
        assert_eq!(muted.to_bits(), 0.0_f32.to_bits(), "{muted}");

        plugin.shared.set_tuner_enabled(false);
        assert!(play_sine(&mut plugin, &mut host, 0.5, 4) > 0.4);
        plugin.deactivate();
    }

    /// C1: no offline special case; a render with the Tuner open is silent, as the sheet says.
    #[test]
    fn an_offline_activation_with_the_tuner_on_is_muted() {
        let (mut plugin, mut host) = offline_level_plugin();
        assert!(plugin.tuner.is_some(), "built in every mode");
        assert!(play_sine(&mut plugin, &mut host, 0.5, 2) > 0.4);
        plugin.shared.set_tuner_enabled(true);
        let muted = play_sine(&mut plugin, &mut host, 0.5, 2);
        assert_eq!(muted.to_bits(), 0.0_f32.to_bits(), "{muted}");
        plugin.deactivate();
    }

    /// C2: a pitch change applied while muted re-reports the latency then, not on close.
    #[test]
    fn a_latency_change_while_muted_is_reported_while_muted() {
        let (mut plugin, mut host) = running_plugin();
        plugin.shared.set_tuner_enabled(true);
        host.block(&mut plugin);
        assert_eq!(*host.probe.latencies.borrow(), Vec::<u32>::new());

        host_sets(&plugin.params.pitch_shift, -3);
        host.block(&mut plugin);
        let executor = plugin.task_executor();
        for task in host.take_tasks() {
            executor(task);
        }
        host.block(&mut plugin);
        assert_eq!(*host.probe.latencies.borrow(), [PITCH_LATENCY]);
        assert!(host.channels.iter().flatten().all(|s| *s == 0.0), "muted");
        plugin.deactivate();
    }

    /// Spec test: closing the editor turns the tuner off; a new window starts with it off;
    /// an old window dropped late leaves the newer window's tuner alone (N2).
    #[test]
    fn the_editor_window_owns_the_tuner_switch() {
        let shared = Arc::new(SharedState::default());
        assert!(
            !shared.tuner_enabled(),
            "a fresh instance (and a restore) starts off"
        );

        let window = editor::TunerGuard::open(&shared);
        shared.set_tuner_enabled(true);
        drop(window);
        assert!(!shared.tuner_enabled(), "closing the editor turned it off");

        shared.set_tuner_enabled(true);
        let old = editor::TunerGuard::open(&shared);
        assert!(
            !shared.tuner_enabled(),
            "a new window opens with the sheet closed"
        );
        let new = editor::TunerGuard::open(&shared);
        shared.set_tuner_enabled(true);
        drop(old);
        assert!(shared.tuner_enabled(), "the old window's late drop");
        drop(new);
        assert!(!shared.tuner_enabled());
    }

    /// Spec test: the editor's Toggle reaches the plugin; Toggle again unmutes it.
    #[test]
    fn the_sheet_s_toggle_mutes_and_unmutes_the_plugin() {
        use rustortion_ui::messages::TunerMessage;
        let (mut plugin, mut host) = level_plugin(0.0, 0.0);
        let mut app = editor_on(&plugin, &Arc::new(TestHost::default()));
        assert!(app.backend.capabilities().has_tuner);
        let _ = app.update(Message::Tuner(TunerMessage::Toggle));
        assert!(app.tuner.is_open());
        assert!(plugin.shared.tuner_enabled());
        let muted = play_sine(&mut plugin, &mut host, 0.5, 2);
        assert_eq!(muted.to_bits(), 0.0_f32.to_bits(), "{muted}");
        let _ = app.update(Message::Tuner(TunerMessage::Toggle));
        assert!(!plugin.shared.tuner_enabled());
        assert!(play_sine(&mut plugin, &mut host, 0.5, 2) > 0.4);
        plugin.deactivate();
    }

    /// Heap case: the tuner on at 4x, odd block lengths (the FIFO engages), switching on and
    /// off between blocks, never allocates.
    #[test]
    fn the_tuner_path_does_not_allocate_at_4x_with_odd_blocks() {
        let mut plugin = plugin_with_chain(4, 0);
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        let lengths = [512_usize, 333, 97, 511, 1, 256, 129, 512, 7, 300];
        for (block, len) in lengths.into_iter().cycle().take(40).enumerate() {
            for channel in &mut host.channels {
                channel.resize(len, 0.0);
                for (i, s) in channel.iter_mut().enumerate() {
                    *s = 0.4 * (f32::from(u16::try_from(i).unwrap()) * 0.13).sin();
                }
            }
            plugin.shared.set_tuner_enabled(block % 13 != 12);
            assert_eq!(
                host.block(&mut plugin),
                0,
                "block {block} ({len}) allocated"
            );
        }
        assert!(engine_fifo_engaged(&plugin), "odd blocks engage the FIFO");
        plugin.deactivate();
    }

    // --- DEF-1: a fresh insert starts on the user's last preset; picks record it ---

    use rustortion_ui::user_settings::load_last_preset_from;

    /// A scratch `user.json` path (not yet written), kept alive by its folder.
    struct UserJson {
        _dir: ScratchDir,
        path: PathBuf,
    }

    impl UserJson {
        fn new(name: &str) -> Self {
            let dir = ScratchDir::new(name);
            let path = dir.path().join("user.json");
            Self { _dir: dir, path }
        }

        /// A file naming `name` as the last preset.
        fn naming(test: &str, name: &str) -> Self {
            let file = Self::new(test);
            let json = serde_json::json!({ "last_preset": name }).to_string();
            std::fs::write(&file.path, json).unwrap();
            file
        }

        fn last_preset(&self) -> Option<String> {
            load_last_preset_from(&self.path).unwrap()
        }

        fn exists(&self) -> bool {
            self.path.exists()
        }

        /// The file's bytes, to show that nothing rewrote it.
        fn bytes(&self) -> Vec<u8> {
            std::fs::read(&self.path).unwrap()
        }
    }

    fn use_user_file(shared: &SharedState, file: &UserJson) {
        assert!(shared.user_file.set(Some(file.path.clone())).is_ok());
    }

    /// A fresh insert: default index 0, no host state, filters as the preset sets them.
    fn fresh_instance(file: &UserJson) -> RustortionPlugin {
        let plugin = RustortionPlugin::default();
        use_user_file(&plugin.shared, file);
        plugin
    }

    /// [`folder_instance`] at index 0 (a fresh insert) reading `file`.
    fn fresh_folder_instance(dir: &ScratchDir, file: &UserJson) -> RustortionPlugin {
        let plugin = folder_instance(dir, 0);
        use_user_file(&plugin.shared, file);
        plugin
    }

    fn nam_starter_at_0() -> (PresetRef, i32) {
        (PresetRef::factory("NAM Starter"), 0)
    }

    fn current_stages(params: &RustortionParams) -> serde_json::Value {
        stages_json(
            &params
                .chain_state
                .current()
                .expect("a current preset")
                .preset
                .stages,
        )
    }

    /// A folder made unreadable for a test, restored on drop. `None` as root.
    struct Unreadable<'a>(&'a ScratchDir);

    impl<'a> Unreadable<'a> {
        fn new(dir: &'a ScratchDir) -> Option<Self> {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o000)).unwrap();
            let guard = Self(dir);
            std::fs::read_dir(dir.path()).is_err().then_some(guard)
        }
    }

    impl Drop for Unreadable<'_> {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(self.0.path(), std::fs::Permissions::from_mode(0o755));
        }
    }

    #[test]
    fn plugin_task_stays_copy() {
        fn is_copy<T: Copy>() {}
        is_copy::<PluginTask>();
    }

    #[test]
    fn a_fresh_insert_without_user_json_plays_nam_starter_with_no_cabinet() {
        let file = UserJson::new("def1-no-user-json");
        let mut plugin = fresh_instance(&file);
        let revision = plugin.params.chain_state.revision();
        activate_at(&mut plugin, 512);
        assert_eq!(current_id(&plugin.params), Some(nam_starter_at_0()));
        assert_eq!(
            current_stages(&plugin.params),
            stages_json(&factory_file("NAM Starter").stages)
        );
        // presets/NAM_Starter.json: `"ir_name": null`.
        assert_eq!(factory_file("NAM Starter").ir_name, None);
        assert_eq!(saved_ir(&plugin.params), None);
        assert_eq!(plugin.params.preset_idx.value(), 0, "the param moved");
        assert_eq!(plugin.params.chain_state.revision(), revision, "dirtied");
        assert!(!file.exists(), "a fresh insert wrote user.json");
        plugin.deactivate();
    }

    #[test]
    fn a_fresh_insert_on_nam_starter_clears_the_cabinet() {
        let mut rig = IrRig::new("def1-nam-starter-cabinet");
        let request = rig.shared.pick_ir(&rig.params, "a.wav");
        assert!(load_ir_task(&rig.shared, request));
        assert_eq!(rig.playing(), Some('a'));
        // A fresh insert has no saved cabinet.
        *rig.params.ir_name.lock().unwrap() = None;

        restore_state(Some(&rig.handle), &rig.shared, &rig.params, SR, 1);
        assert_eq!(current_id(&rig.params), Some(nam_starter_at_0()));
        assert_eq!(rig.playing(), None, "a cabinet still plays");
    }

    #[test]
    fn a_fresh_insert_plays_the_last_preset_from_the_embedded_list() {
        let file = UserJson::naming("def1-embedded", "Crunch");
        let before = file.bytes();
        let mut plugin = fresh_instance(&file);
        activate_at(&mut plugin, 512);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Crunch"), 0))
        );
        assert_eq!(
            current_stages(&plugin.params),
            stages_json(&factory_file("Crunch").stages)
        );
        assert_eq!(file.bytes(), before, "user.json rewritten");
        plugin.deactivate();
    }

    #[test]
    fn a_fresh_insert_plays_the_folders_file_of_the_last_preset() {
        let dir = folder_with_edited_crunch("def1-edited-crunch");
        let file = UserJson::naming("def1-edited-crunch-json", "Crunch");
        let mut plugin = fresh_folder_instance(&dir, &file);
        activate_at(&mut plugin, 512);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("Crunch"), 0))
        );
        assert_eq!(current_gains(&plugin.params), [0.25]);
        assert!(
            (engine_gain(&mut plugin) - 0.25).abs() < 1e-6,
            "not the file"
        );
        plugin.deactivate();
    }

    #[test]
    fn a_fresh_insert_plays_a_user_only_last_preset() {
        let dir = folder_with_my_lead("def1-user-only");
        let file = UserJson::naming("def1-user-only-json", "My Lead");
        let mut plugin = fresh_folder_instance(&dir, &file);
        activate_at(&mut plugin, 512);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("My Lead"), 0))
        );
        assert!((engine_gain(&mut plugin) - 0.2).abs() < 1e-6, "not My Lead");
        plugin.deactivate();
    }

    #[test]
    fn a_last_preset_gone_from_the_folder_falls_back_to_nam_starter() {
        let dir = seeded_folder("def1-gone");
        dir.remove("Crunch");
        let file = UserJson::naming("def1-gone-json", "Crunch");
        let mut plugin = fresh_folder_instance(&dir, &file);
        activate_at(&mut plugin, 512);
        // C1: the deleted seeded Crunch is not reached through its embedded copy.
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("NAM Starter"), 0))
        );
        plugin.deactivate();
    }

    /// Known edge (note §4): with the seeded NAM Starter deleted, its embedded copy plays.
    #[test]
    fn a_deleted_seeded_nam_starter_plays_its_embedded_copy() {
        let dir = seeded_folder("def1-no-starter");
        dir.remove("NAM%20Starter");
        let file = UserJson::new("def1-no-starter-json");
        let mut plugin = fresh_folder_instance(&dir, &file);
        activate_at(&mut plugin, 512);
        assert_eq!(current_id(&plugin.params), Some(nam_starter_at_0()));
        plugin.deactivate();
    }

    #[test]
    fn an_unreadable_folder_plays_the_last_presets_embedded_copy() {
        let dir = folder_with_edited_crunch("def1-unreadable");
        let file = UserJson::naming("def1-unreadable-json", "Crunch");
        let mut plugin = fresh_folder_instance(&dir, &file);
        let Some(_unreadable) = Unreadable::new(&dir) else {
            return; // Root reads it anyway: nothing to show.
        };
        activate_at(&mut plugin, 512);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Crunch"), 0))
        );
        assert_eq!(
            current_stages(&plugin.params),
            stages_json(&factory_file("Crunch").stages)
        );
        plugin.deactivate();
    }

    #[test]
    fn a_missing_folder_is_not_created_by_a_fresh_insert() {
        let dir = ScratchDir::new("def1-missing-folder");
        let missing = dir.path().join("missing");
        let file = UserJson::naming("def1-missing-folder-json", "Crunch");
        let mut plugin = fresh_instance(&file);
        use_folder(&plugin.shared, &missing);
        activate_at(&mut plugin, 512);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Crunch"), 0))
        );
        assert!(!missing.exists(), "the fresh insert created the folder");
        plugin.deactivate();
    }

    /// Old projects never change: a state without `current_preset` keeps rule 4.
    #[test]
    fn a_legacy_project_ignores_the_last_preset() {
        let file = UserJson::naming("def1-legacy", "High Gain");
        for (idx, name) in [(0, "Bitey"), (4, "Crunch")] {
            let mut plugin = plugin_with_params(0, idx);
            use_user_file(&plugin.shared, &file);
            host_load_state(&plugin.params, "null", None);
            activate_at(&mut plugin, 512);
            assert_eq!(
                current_id(&plugin.params),
                Some((PresetRef::factory(name), idx))
            );
            assert_eq!(
                saved_ir(&plugin.params),
                factory_file(name).ir_name,
                "{name}"
            );
            plugin.deactivate();
        }
    }

    #[test]
    fn a_fresh_instance_with_a_moved_index_ignores_the_last_preset() {
        let file = UserJson::naming("def1-moved-index", "High Gain");
        let mut plugin = plugin_with_params(0, 4);
        use_user_file(&plugin.shared, &file);
        activate_at(&mut plugin, 512);
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
        plugin.deactivate();
    }

    /// B8: the pick's cabinet plays but is not persisted, so a later state without
    /// `ir_name` cannot inherit it.
    #[test]
    fn a_fresh_pick_does_not_write_the_saved_cabinet() {
        let mut rig = IrRig::with_preset_using_b("def1-b8");
        let file = UserJson::naming("def1-b8-json", "Uses B");
        use_user_file(&rig.shared, &file);
        restore_state(Some(&rig.handle), &rig.shared, &rig.params, SR, 1);
        assert_eq!(
            current_id(&rig.params),
            Some((PresetRef::factory("Uses B"), 0))
        );
        assert_eq!(rig.playing(), Some('b'));
        assert_eq!(saved_ir(&rig.params), None);
    }

    /// B11, M2: activate first, then a pre-`ir_name` legacy state: rule 4 and its cabinet.
    #[test]
    fn a_legacy_state_after_a_fresh_activation_plays_the_legacy_mapping() {
        let file = UserJson::naming("def1-b11-legacy", "High Gain");
        let mut plugin = fresh_instance(&file);
        activate_at(&mut plugin, 512);
        assert_legacy_blob_plays_bitey_and_its_cabinet(&mut plugin, &file);
    }

    /// rev1 B1: a second activation replays the pick (rule 2) without persisting its cabinet.
    #[test]
    fn a_legacy_state_after_a_second_fresh_activation_plays_its_own_cabinet() {
        let file = UserJson::naming("def1-rev1-reactivate", "High Gain");
        let mut plugin = fresh_instance(&file);
        activate_at(&mut plugin, 512);
        plugin.deactivate();
        activate_at(&mut plugin, 512);
        assert_legacy_blob_plays_bitey_and_its_cabinet(&mut plugin, &file);
    }

    /// rev1 B1: the editor opened first adopts the pick, so even the first activation is rule 2.
    #[test]
    fn a_legacy_state_after_an_editor_first_fresh_insert_plays_its_own_cabinet() {
        let file = UserJson::naming("def1-rev1-editor-first", "High Gain");
        let mut plugin = fresh_instance(&file);
        let _app = editor_on(&plugin, &Arc::new(TestHost::default()));
        activate_at(&mut plugin, 512);
        assert_legacy_blob_plays_bitey_and_its_cabinet(&mut plugin, &file);
    }

    /// An activated fresh insert on High Gain: its cabinet is not persisted (B8), so a
    /// pre-`ir_name` legacy blob loaded next plays Bitey with Bitey's cabinet (M2).
    fn assert_legacy_blob_plays_bitey_and_its_cabinet(
        plugin: &mut RustortionPlugin,
        file: &UserJson,
    ) {
        let high_gain = factory_file("High Gain");
        assert_ne!(high_gain.ir_name, factory_file("Bitey").ir_name);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("High Gain"), 0))
        );
        assert_eq!(saved_ir(&plugin.params), None, "B8");

        let mut host = Host::new(512);
        host.block(plugin);
        host.take_tasks();
        // No `ir_name` key: a state saved before it was persisted.
        host_load_state(&plugin.params, "null", None);
        host.block(plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::RestoreHostState]),
            "{tasks:?}"
        );
        execute(plugin, tasks);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Bitey"), 0))
        );
        assert_eq!(saved_ir(&plugin.params), factory_file("Bitey").ir_name);
        assert_eq!(file.last_preset().as_deref(), Some("High Gain"));
        plugin.deactivate();
    }

    /// B11: activate first, then a state with `current_preset`: rule 2 plays its snapshot.
    #[test]
    fn a_current_preset_state_after_a_fresh_activation_plays_its_snapshot() {
        let file = UserJson::naming("def1-b11-current", "High Gain");
        let mut plugin = fresh_instance(&file);
        host_sets(&plugin.params.hp_enabled, false);
        host_sets(&plugin.params.lp_enabled, false);
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();

        host_load_state(
            &plugin.params,
            "null",
            Some(&edited("Crunch", 4, 0.3, None)),
        );
        host_sets(&plugin.params.preset_idx, 4);
        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::RestoreHostState]),
            "{tasks:?}"
        );
        execute(&mut plugin, tasks);
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
        assert!(
            (engine_gain(&mut plugin) - 0.3).abs() < 1e-6,
            "not the snapshot"
        );
        plugin.deactivate();
    }

    #[test]
    fn a_fresh_insert_saved_and_reopened_plays_the_same_without_dirtying() {
        let dir = folder_with_my_lead("def1-reopen");
        let file = UserJson::naming("def1-reopen-json", "My Lead");
        let mut plugin = fresh_folder_instance(&dir, &file);
        activate_at(&mut plugin, 512);
        let fields = plugin.params.serialize_fields();
        assert!(fields.contains_key(host_state::CURRENT_PRESET_KEY));
        assert!(!fields.contains_key(host_state::FRESH_INSERT_KEY));
        plugin.deactivate();

        // Since then the user edited the file and picked another preset: the project still
        // reopens on its own snapshot.
        dir.write("My_Lead", &level_preset("My Lead", 0.9));
        let later = UserJson::naming("def1-reopen-later", "Crunch");
        let mut reopened = fresh_folder_instance(&dir, &later);
        reopened.params.deserialize_fields(&fields);
        activate_at(&mut reopened, 512);
        assert_eq!(
            current_id(&reopened.params),
            Some((PresetRef::user("My Lead"), 0))
        );
        assert!(
            (engine_gain(&mut reopened) - 0.2).abs() < 1e-6,
            "not the saved My Lead"
        );
        assert_eq!(
            reopened.params.serialize_fields()[host_state::CURRENT_PRESET_KEY],
            fields[host_state::CURRENT_PRESET_KEY]
        );

        let gui = Arc::new(TestHost::default());
        let mut app = editor_on(&reopened, &gui);
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.preset_handler.selected_preset_name(), Some("My Lead"));
        assert_eq!(writes(&gui), 0, "the project was dirtied");
        reopened.deactivate();
    }

    /// Q3: a state taken before the first activation carries the marker and stays fresh.
    #[test]
    fn a_pre_activation_state_loads_as_a_fresh_insert() {
        let fields = RustortionPlugin::default().params.serialize_fields();
        assert_eq!(fields[host_state::FRESH_INSERT_KEY], "true");

        let file = UserJson::naming("def1-marker", "Crunch");
        let mut plugin = fresh_instance(&file);
        plugin.params.deserialize_fields(&fields);
        activate_at(&mut plugin, 512);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("Crunch"), 0))
        );
        plugin.deactivate();

        // B3: at a moved index the marker state keeps rule 4.
        let mut moved = plugin_with_params(0, 4);
        use_user_file(&moved.shared, &file);
        moved.params.deserialize_fields(&fields);
        activate_at(&mut moved, 512);
        assert_eq!(current_id(&moved.params), Some(crunch_at_4()));
        moved.deactivate();
    }

    /// B7: between a marker load and its restore, the oversampling reload, the repair and
    /// an editor sync never build or show rule 4's Bitey; the restore then makes the pick.
    #[test]
    fn a_marker_load_into_a_running_instance_makes_the_pick_on_its_restore() {
        let dir = folder_with_my_lead("def1-marker-running");
        let file = UserJson::naming("def1-marker-running-json", "My Lead");
        let mut plugin = fresh_folder_instance(&dir, &file);
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();
        let gui = Arc::new(TestHost::default());
        let mut app = editor_on(&plugin, &gui);
        assert_eq!(app.preset_handler.selected_preset_name(), Some("My Lead"));

        let backend = gui_backend(&plugin);
        let marker = RustortionPlugin::default().params.serialize_fields();
        plugin.params.deserialize_fields(&marker);
        let handle = plugin.shared.engine_handle().unwrap();
        change_oversampling_task(&handle, &plugin.shared, &plugin.params, 1);
        // A stale editor's chain write is refused and repaired.
        backend.persist_chain_state(&[level(1.0)]);
        editor::host_sync(&mut app, Instant::now());
        assert!(
            plugin.params.chain_state.current().is_none(),
            "something was adopted"
        );
        assert!(
            (engine_gain(&mut plugin) - 0.2).abs() < 1e-6,
            "the chain was replaced"
        );
        assert_ne!(app.preset_handler.selected_preset_name(), Some("Bitey"));

        // The user picked Crunch elsewhere meanwhile: the restore's pick follows it.
        std::fs::write(&file.path, r#"{"last_preset":"Crunch"}"#).unwrap();
        host.block(&mut plugin);
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::RestoreHostState]),
            "{tasks:?}"
        );
        execute(&mut plugin, tasks);
        // The seeded folder's Crunch.
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("Crunch"), 0))
        );
        editor::host_sync(&mut app, Instant::now());
        assert_eq!(app.preset_handler.selected_preset_name(), Some("Crunch"));
        plugin.deactivate();
    }

    #[test]
    fn a_load_landing_mid_restore_refuses_the_fresh_adopt() {
        let file = UserJson::new("def1-mid-restore");
        let plugin = fresh_instance(&file);
        let view = plugin.params.chain_state.snapshot();
        assert!(view.takes_fresh_pick(0));
        let pick = plugin.shared.fresh_pick(0).expect("NAM Starter");
        host_load_state(&plugin.params, "null", None);
        adopt_resolved(
            &plugin.params,
            &view,
            Some(Resolved {
                current: pick,
                capture: true,
            }),
        );
        assert!(
            plugin.params.chain_state.current().is_none(),
            "adopted over the load"
        );
    }

    #[test]
    fn an_editor_opened_before_activation_shows_the_pick_that_then_plays() {
        let dir = folder_with_my_lead("def1-editor-first");
        let file = UserJson::naming("def1-editor-first-json", "My Lead");
        let before = file.bytes();
        let mut plugin = fresh_folder_instance(&dir, &file);
        let gui = Arc::new(TestHost::default());
        let app = editor_on(&plugin, &gui);
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::user("My Lead"))
        );
        assert_eq!(stages_json(&app.stages), stages_json(&[level(0.2)]));
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("My Lead"), 0))
        );

        activate_at(&mut plugin, 512);
        assert!((engine_gain(&mut plugin) - 0.2).abs() < 1e-6, "not My Lead");
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::user("My Lead"), 0))
        );
        assert_eq!(writes(&gui), 0, "the project was dirtied");
        assert_eq!(file.bytes(), before, "user.json rewritten");
        plugin.deactivate();
    }

    // Writers (B9).

    /// [`folder_plugin`] whose picks write `file`.
    fn folder_plugin_remembering(dir: &ScratchDir, file: &UserJson) -> (RustortionPlugin, Host) {
        let mut plugin = folder_instance(dir, base_param());
        use_user_file(&plugin.shared, file);
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();
        (plugin, host)
    }

    #[test]
    fn gui_picks_saves_and_undo_record_the_last_preset() {
        let dir = folder_with_my_lead("def1-gui-writes");
        let file = UserJson::new("def1-gui-writes-json");
        let (mut plugin, _host) = folder_plugin_remembering(&dir, &file);
        let gui = applying_host();
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        assert!(!file.exists(), "opening the editor wrote user.json");

        run_ui(&mut app, pick(PresetRef::user("My Lead")));
        assert_eq!(file.last_preset().as_deref(), Some("My Lead"));
        run_ui(&mut app, Message::Undo);
        assert_eq!(file.last_preset().as_deref(), Some("Clean"));
        run_ui(
            &mut app,
            Message::Preset(PresetMessage::Save("Alpha".to_owned())),
        );
        assert_eq!(file.last_preset().as_deref(), Some("Alpha"));
        plugin.deactivate();
    }

    /// B1: the GUI queues a payload-free task; the name waits in `SharedState`, the latest
    /// wins, and the task runs with no engine.
    #[test]
    fn a_queued_remember_writes_the_latest_name_while_deactivated() {
        let file = UserJson::new("def1-queued");
        let mut plugin = RustortionPlugin::default();
        use_user_file(&plugin.shared, &file);
        let queued = record_tasks(&plugin.shared);
        plugin.shared.remember_preset("Crunch");
        plugin.shared.remember_preset("Djent");
        let tasks: Vec<PluginTask> = queued.lock().unwrap().drain(..).collect();
        assert!(
            matches!(
                tasks[..],
                [PluginTask::RememberPreset, PluginTask::RememberPreset]
            ),
            "{tasks:?}"
        );
        assert!(!file.exists(), "written on the GUI thread");
        assert!(plugin.shared.engine_handle().is_none());

        execute(&mut plugin, tasks);
        assert_eq!(file.last_preset().as_deref(), Some("Djent"));
    }

    #[test]
    fn a_failed_write_is_only_logged() {
        let file = UserJson::new("def1-failed-write");
        // A folder where the file should be: the write fails, and nothing panics.
        std::fs::create_dir_all(&file.path).unwrap();
        let plugin = RustortionPlugin::default();
        use_user_file(&plugin.shared, &file);
        plugin.shared.remember_preset("Crunch");
        assert!(file.path.is_dir());
    }

    #[test]
    fn host_preset_changes_record_the_last_preset() {
        let dir = folder_with_my_lead("def1-host-writes");
        let file = UserJson::new("def1-host-writes-json");
        let (mut plugin, mut host) = folder_plugin_remembering(&dir, &file);
        assert!(!file.exists(), "activation wrote user.json");
        host_picks(&mut plugin, &mut host, 4);
        assert_eq!(file.last_preset().as_deref(), Some("Crunch"));

        // While deactivated, applied at activation.
        plugin.deactivate();
        host_sets(&plugin.params.preset_idx, 12);
        activate_at(&mut plugin, 512);
        assert_eq!(file.last_preset().as_deref(), Some("My Lead"));
        plugin.deactivate();
    }

    /// B9: restores, adopts, the oversampling reload, the repair, editor open and the folder
    /// list arriving write nothing.
    #[test]
    fn only_picks_write_the_last_preset() {
        let dir = folder_with_my_lead("def1-no-writes");
        let file = UserJson::new("def1-no-writes-json");
        // A fresh insert.
        let mut plugin = fresh_folder_instance(&dir, &file);
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();
        // Editor open and `presets_ready`.
        let gui = Arc::new(TestHost::default());
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        // A legacy restore at index 4, which adopts by rule 4.
        host_load_state(&plugin.params, "null", None);
        host_sets(&plugin.params.preset_idx, 4);
        host.block(&mut plugin);
        execute(&mut plugin, host.take_tasks());
        assert_eq!(current_id(&plugin.params), Some(crunch_at_4()));
        editor::host_sync(&mut app, Instant::now());
        // The oversampling reload and a stale editor's repair.
        let handle = plugin.shared.engine_handle().unwrap();
        change_oversampling_task(&handle, &plugin.shared, &plugin.params, 1);
        let backend = gui_backend(&plugin);
        plugin.params.chain_state.mark_changed();
        backend.persist_chain_state(&[level(1.0)]);
        // A reactivation.
        plugin.deactivate();
        activate_at(&mut plugin, 512);
        assert!(!file.exists(), "user.json written without a pick");
        plugin.deactivate();
    }

    /// rev1 B3: a refused capture (a stale editor) records nothing.
    #[test]
    fn a_refused_gui_capture_does_not_record_the_last_preset() {
        let dir = folder_with_my_lead("def1-refused-capture");
        let file = UserJson::new("def1-refused-capture-json");
        let (mut plugin, _host) = folder_plugin_remembering(&dir, &file);
        let gui = applying_host();
        let (mut app, _guard) = folder_editor(&plugin, &gui);
        // A change the editor has not seen: its capture is refused.
        plugin.params.chain_state.mark_changed();
        run_ui(&mut app, pick(PresetRef::user("My Lead")));
        assert_eq!(
            app.preset_handler.selected_ref(),
            Some(&PresetRef::user("My Lead"))
        );
        assert_eq!(
            current_id(&plugin.params).map(|(r, _)| r.name),
            Some("Clean".to_owned())
        );
        assert!(!file.exists(), "a refused capture wrote user.json");
        plugin.deactivate();
    }

    // rev1 B2: a fresh insert on a cab-off preset shows and plays the cab off.

    /// The `ir_bypass` writes `host` queued, as normalised values.
    fn ir_bypass_writes(plugin: &RustortionPlugin, host: &TestHost) -> Vec<f32> {
        let ptr = plugin.params.ir_bypass.as_ptr();
        host.queued
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| *p == ptr)
            .map(|(_, v)| *v)
            .collect()
    }

    #[test]
    fn a_fresh_nam_starter_insert_turns_the_cab_off_once() {
        let file = UserJson::new("def1-cab-off");
        let mut plugin = fresh_instance(&file);
        activate_at(&mut plugin, 512);
        assert_eq!(current_id(&plugin.params), Some(nam_starter_at_0()));
        // presets/NAM_Starter.json: `"ir_enabled": false`.
        assert_eq!(factory_file("NAM Starter").ir_enabled, Some(false));
        assert!(!plugin.params.ir_bypass.value());

        let gui = TestHost::deferring();
        let app = editor_on(&plugin, &gui);
        let on = plugin.params.ir_bypass.preview_normalized(true);
        assert_eq!(ir_bypass_writes(&plugin, &gui), [on]);
        assert_eq!(writes(&gui), 1, "another param was written");
        assert!(app.ir_cabinet_control.is_bypassed());
        gui.flush();
        assert!(plugin.params.ir_bypass.value());
        drop(app);

        // The user turns the cab back on; a later window leaves it on.
        host_sets(&plugin.params.ir_bypass, false);
        let again = TestHost::deferring();
        let app = editor_on(&plugin, &again);
        assert_eq!(writes(&again), 0);
        assert!(!app.ir_cabinet_control.is_bypassed());
        plugin.deactivate();
    }

    #[test]
    fn an_editor_opened_before_activation_turns_the_fresh_cab_off() {
        let file = UserJson::new("def1-cab-off-editor-first");
        let mut plugin = fresh_instance(&file);
        let gui = TestHost::deferring();
        let app = editor_on(&plugin, &gui);
        assert_eq!(ir_bypass_writes(&plugin, &gui).len(), 1);
        assert!(app.ir_cabinet_control.is_bypassed());
        gui.flush();
        activate_at(&mut plugin, 512);
        assert!(plugin.params.ir_bypass.value());
        plugin.deactivate();
    }

    #[test]
    fn a_legacy_nam_starter_restore_leaves_the_cab_switch_alone() {
        let file = UserJson::new("def1-cab-legacy");
        // Legacy index 9 is NAM Starter (LEGACY_FACTORY_ORDER).
        let mut plugin = plugin_with_params(0, 9);
        use_user_file(&plugin.shared, &file);
        host_load_state(&plugin.params, "null", None);
        activate_at(&mut plugin, 512);
        assert_eq!(
            current_id(&plugin.params),
            Some((PresetRef::factory("NAM Starter"), 9))
        );
        let gui = TestHost::deferring();
        let app = editor_on(&plugin, &gui);
        assert_eq!(writes(&gui), 0);
        assert!(!app.ir_cabinet_control.is_bypassed());
        plugin.deactivate();
    }

    #[test]
    fn a_reopened_fresh_nam_starter_insert_leaves_the_cab_switch_alone() {
        let file = UserJson::new("def1-cab-reopen");
        let mut plugin = fresh_instance(&file);
        activate_at(&mut plugin, 512);
        let fields = plugin.params.serialize_fields();
        plugin.deactivate();

        let mut reopened = fresh_instance(&file);
        reopened.params.deserialize_fields(&fields);
        activate_at(&mut reopened, 512);
        assert_eq!(current_id(&reopened.params), Some(nam_starter_at_0()));
        let gui = TestHost::deferring();
        let _app = editor_on(&reopened, &gui);
        assert_eq!(writes(&gui), 0, "a restored state is not a fresh insert");
        reopened.deactivate();
    }

    #[test]
    fn a_fresh_insert_on_a_preset_with_a_cab_leaves_the_switch_alone() {
        let file = UserJson::naming("def1-cab-high-gain", "High Gain");
        let mut plugin = fresh_instance(&file);
        activate_at(&mut plugin, 512);
        let gui = TestHost::deferring();
        let app = editor_on(&plugin, &gui);
        assert_eq!(writes(&gui), 0);
        assert!(!app.ir_cabinet_control.is_bypassed());
        plugin.deactivate();

        // A cab-off preset that names a cabinet: the cabinet shows, the switch stays.
        let dir = ScratchDir::new("def1-cab-named");
        dir.write(
            "Named",
            &Preset {
                ir_name: Some("a.wav".to_owned()),
                ir_enabled: Some(false),
                ..level_preset("Named", 0.5)
            },
        );
        let file = UserJson::naming("def1-cab-named-json", "Named");
        let mut plugin = fresh_folder_instance(&dir, &file);
        activate_at(&mut plugin, 512);
        let gui = TestHost::deferring();
        let _app = editor_on(&plugin, &gui);
        assert_eq!(writes(&gui), 0);
        plugin.deactivate();
    }
}
