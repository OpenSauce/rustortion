use nice_plug::prelude::*;
use nice_plug_iced::iced::PollSubNotifier;
use nice_plug_iced::{IcedEditor, IcedEditorState};
use rustortion_core::audio::engine::{Engine, EngineHandle};
use rustortion_core::ir::cabinet::{DEFAULT_IR_GAIN, DEFAULT_MAX_IR_MS};
use rustortion_core::ir::loader::IrLoader;
use rustortion_core::preset::stage_config::StageConfig;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

mod backend;
mod editor;
mod factory;
pub mod host_state;
mod ir_helper;
mod logging;
pub mod params;

use host_state::{BlockAction, activation_stages, block_action, host_load_pending};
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

/// Work `process()` hands to the background thread. `Copy`, so queueing one
/// from the audio thread can never allocate; names are resolved in the task.
#[derive(Debug, Clone, Copy)]
enum PluginTask {
    /// Load the preset at this index of the factory list.
    LoadPreset(usize),
    /// Apply a host state load (preset menu, A/B, undo) to the running engine.
    RestoreHostState,
    /// Combined task: create new samplers at the given factor, then reload the
    /// preset so time-based stages are rebuilt at the correct effective rate.
    ChangeOversamplingAndReload {
        factor: u32,
        preset_idx: Option<usize>,
    },
    /// Report a problem detected on the audio thread. The audio thread only
    /// hands over a `&'static str` (no formatting, no allocation); the logging
    /// itself happens here, off the RT path, and each condition is reported at
    /// most once per activation.
    LogRuntimeIssue(&'static str),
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

pub(crate) struct SharedState {
    engine_handle: Mutex<Option<EngineHandle>>,
    ir_loader: Mutex<Option<Arc<IrLoader>>>,
    preset_manager: Mutex<Option<Arc<rustortion_core::preset::Manager>>>,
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
    /// GUI stage chain — survives editor close/reopen within the same session.
    gui_stages: Mutex<Option<Vec<StageConfig>>>,
    /// `chain_state` generation last applied to an engine, written by [`restore_state`].
    applied_generation: AtomicU64,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            engine_handle: Mutex::new(None),
            ir_loader: Mutex::new(None),
            preset_manager: Mutex::new(None),
            sample_rate: AtomicU32::new(0),
            max_buffer_size: AtomicU32::new(0),
            requested_oversampling: AtomicU32::new(1),
            active_oversampling: AtomicU32::new(1),
            gui_stages: Mutex::new(None),
            applied_generation: AtomicU64::new(0),
        }
    }
}

impl SharedState {
    pub(crate) fn store_gui_stages(&self, stages: &[StageConfig]) {
        if let Ok(mut g) = self.gui_stages.lock() {
            *g = Some(stages.to_vec());
        }
    }

    /// Forget the session chain, so a later rebuild falls back to the preset.
    pub(crate) fn clear_gui_stages(&self) {
        if let Ok(mut g) = self.gui_stages.lock() {
            *g = None;
        }
    }

    pub(crate) fn take_gui_stages(&self) -> Option<Vec<StageConfig>> {
        self.gui_stages.lock().ok()?.clone()
    }
}

struct RustortionPlugin {
    params: Arc<RustortionParams>,
    engine: Option<Engine>,
    engine_handle: Option<EngineHandle>,
    rt_drop_thread: Option<std::thread::JoinHandle<()>>,
    sample_rate: f32,
    shared: Arc<SharedState>,
    preset_names: Vec<String>,
    editor_preset_names: Arc<Mutex<Vec<String>>>,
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
    active_oversampling: u32,
    input_buf: Vec<f32>,
    output_buf: Vec<f32>,
    /// Latency last reported to the host, so `set_latency_samples` is only
    /// called when it actually changes (it can restart host playback).
    reported_latency: u32,
    /// Config the last engine's FIFO was engaged under at teardown, so the next
    /// activation at that config engages it up front (see `remember_fifo`).
    engaged_fifo: Option<FifoKey>,
    /// One-shot guards so an event on the audio thread is logged once per
    /// activation instead of once per block.
    reported: ReportOnce,
    editor_state: Arc<IcedEditorState>,
    /// Fired by the editor handle on host param/state changes (`poll_events`).
    editor_notifier: PollSubNotifier,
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
            preset_names: Vec::new(),
            editor_preset_names: Arc::new(Mutex::new(Vec::new())),
            last_preset_idx: -1,
            last_seen_generation: 0,
            last_ir_gain: DEFAULT_IR_GAIN,
            last_ir_bypass: None,
            active_oversampling: 1, // 1x (no oversampling)
            input_buf: Vec::new(),
            output_buf: Vec::new(),
            reported_latency: 0,
            engaged_fifo: None,
            reported: ReportOnce::default(),
            editor_state: editor::editor_state(),
            editor_notifier: PollSubNotifier::new(),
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

/// Load a cabinet IR by name, preferring the embedded factory copy and falling
/// back to the filesystem for user-added IRs.
fn load_ir_by_name(handle: &EngineHandle, loader: &IrLoader, ir_name: &str) {
    if let Some(bytes) = factory::get_factory_ir(ir_name) {
        ir_helper::load_and_set_ir_from_bytes(handle, loader, ir_name, &bytes);
    } else {
        ir_helper::load_and_set_ir(handle, loader, ir_name);
    }
}

/// Push the host's input-filter parameters into a freshly built engine.
///
/// Only correct when restoring: on a fresh insert the params still hold their
/// defaults while the preset's own filters have already been applied, so calling
/// this unconditionally would overwrite them.
fn apply_input_filters_from_params(
    handle: &EngineHandle,
    params: &RustortionParams,
    sample_rate: f32,
) {
    use rustortion_core::amp::stages::Stage;
    use rustortion_core::amp::stages::filter::{FilterStage, FilterType};

    // Input filters sit ahead of the upsampler, so they are built at the host
    // rate — not the oversampled rate the amp chain runs at.
    let hp: Option<Box<dyn Stage>> = params.hp_enabled.value().then(|| {
        Box::new(FilterStage::new(
            FilterType::Highpass,
            params.hp_cutoff.value(),
            sample_rate,
        )) as Box<dyn Stage>
    });
    let lp: Option<Box<dyn Stage>> = params.lp_enabled.value().then(|| {
        Box::new(FilterStage::new(
            FilterType::Lowpass,
            params.lp_cutoff.value(),
            sample_rate,
        )) as Box<dyn Stage>
    });
    handle.set_input_filters(hp, lp);
}

fn do_load_preset(
    handle: &EngineHandle,
    manager: Option<&rustortion_core::preset::Manager>,
    ir_loader: Option<&IrLoader>,
    sample_rate: f32,
    oversampling_factor: u32,
    name: &str,
    persisted_ir_name: &Mutex<Option<String>>,
) {
    let Some(manager) = manager else {
        return;
    };
    let Some(preset) = manager.get_preset_by_name(name) else {
        return;
    };

    // Keep the persisted cabinet in step with the one this preset installs
    // below, *including* clearing it when the preset names no IR. The restore
    // path prefers this field over the preset's own, so letting it keep a
    // previous preset's cabinet would resurrect that cabinet on the next
    // activation — the GUI's preset-load path emits no `IrSelected` for a
    // preset with no IR, so nothing else would clear it.
    if let Ok(mut persisted) = persisted_ir_name.lock() {
        (*persisted).clone_from(&preset.ir_name);
    }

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

    // Set pitch shift
    handle.set_pitch_shift(preset.pitch_shift_semitones);

    // Load IR if specified
    if let Some(ir_name) = &preset.ir_name {
        if let Some(loader) = ir_loader {
            load_ir_by_name(handle, loader, ir_name);
        }
    } else {
        handle.clear_ir();
    }

    // Set IR gain
    handle.set_ir_gain(preset.ir_gain);

    // Set input filters
    let filters = &preset.input_filters;
    let hp: Option<Box<dyn rustortion_core::amp::stages::Stage>> = if filters.hp_enabled {
        Some(Box::new(
            rustortion_core::amp::stages::filter::FilterStage::new(
                rustortion_core::amp::stages::filter::FilterType::Highpass,
                filters.hp_cutoff,
                sample_rate,
            ),
        ))
    } else {
        None
    };
    let lp: Option<Box<dyn rustortion_core::amp::stages::Stage>> = if filters.lp_enabled {
        Some(Box::new(
            rustortion_core::amp::stages::filter::FilterStage::new(
                rustortion_core::amp::stages::filter::FilterType::Lowpass,
                filters.lp_cutoff,
                sample_rate,
            ),
        ))
    } else {
        None
    };
    handle.set_input_filters(hp, lp);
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
    let stages = activation_stages(loaded, shared.take_gui_stages(), params.chain_state.get());

    let preset_manager = shared.preset_manager.lock().ok().and_then(|g| g.clone());
    let ir_loader = shared.ir_loader.lock().ok().and_then(|g| g.clone());
    // `preset_names` is built from this same list, in the same order.
    let preset = usize::try_from(params.preset_idx.value())
        .ok()
        .and_then(|i| preset_manager.as_deref()?.get_presets().get(i));

    if let Some(stages) = &stages {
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

        // Cabinet: the user's pick, else the preset's, else none (as `do_load_preset`).
        match params.saved_ir_or(preset.and_then(|p| p.ir_name.clone())) {
            Some(ir_name) => {
                if let Some(loader) = &ir_loader {
                    load_ir_by_name(handle, loader, &ir_name);
                }
            }
            None => handle.clear_ir(),
        }

        // A restored chain means the host params describe the saved sound. On a fresh
        // insert they hold defaults, and the preset's own pitch and filters apply.
        handle.set_pitch_shift(params.pitch_shift.value());
        apply_input_filters_from_params(handle, params, sample_rate);
        shared.store_gui_stages(stages);
    } else {
        if let Some(preset) = preset {
            do_load_preset(
                handle,
                preset_manager.as_deref(),
                ir_loader.as_deref(),
                sample_rate,
                os_factor,
                &preset.name,
                &params.ir_name,
            );
        }
        // Else a later oversampling change or editor open resurrects the old chain.
        shared.clear_gui_stages();
    }

    // The host's values, not the preset's: on the task path `process()`'s delta checks
    // see no change and would leave the preset's level in place.
    handle.set_ir_gain(params.ir_gain.value());
    handle.set_ir_bypass(params.ir_bypass.value());
    shared
        .applied_generation
        .store(generation, Ordering::Release);
}

/// The `LoadPreset` task. Yields to a pending host load, which owns `ir_name` and the
/// chain; its restore follows.
fn load_preset_task(
    handle: &EngineHandle,
    shared: &SharedState,
    params: &RustortionParams,
    preset_idx: usize,
) {
    if host_load_pending(
        params.chain_state.generation(),
        shared.applied_generation.load(Ordering::Acquire),
    ) {
        return;
    }
    let mgr = shared.preset_manager.lock().ok().and_then(|g| g.clone());
    // `preset_names`, which `process()` indexed, is built from this same list.
    let Some(name) = mgr
        .as_deref()
        .and_then(|m| m.get_presets().get(preset_idx))
        .map(|p| p.name.clone())
    else {
        return;
    };
    let loader = shared.ir_loader.lock().ok().and_then(|g| g.clone());
    let sample_rate = f32::from_bits(shared.sample_rate.load(Ordering::Relaxed));
    let os_factor = shared.active_oversampling.load(Ordering::Relaxed);
    do_load_preset(
        handle,
        mgr.as_deref(),
        loader.as_deref(),
        sample_rate,
        os_factor,
        &name,
        &params.ir_name,
    );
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
        match block_action(
            generation,
            self.last_seen_generation,
            idx,
            self.last_preset_idx,
        ) {
            BlockAction::RestoreHostState => {
                context.execute_background(PluginTask::RestoreHostState);
            }
            BlockAction::LoadPreset => {
                if let Ok(i) = usize::try_from(idx)
                    && i < self.preset_names.len()
                {
                    context.execute_background(PluginTask::LoadPreset(i));
                }
            }
            BlockAction::Nothing => {}
        }
        self.last_seen_generation = generation;
        self.last_preset_idx = idx;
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
    /// Pitch shift and the input filters have to build stages, so they are
    /// applied on the main thread in [`Plugin::activate`] instead.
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
            Ok((engine, handle, rt_drop_rx)) => {
                self.engine = Some(engine);
                self.engine_handle = Some(handle.clone());
                self.rt_drop_thread = Some(std::thread::spawn(move || {
                    rt_drop_rx.run();
                }));

                // Store handle in shared state for background tasks
                if let Ok(mut h) = self.shared.engine_handle.lock() {
                    *h = Some(handle);
                }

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

    /// Load the IR loader, user NAM models and factory presets (disk I/O, main thread).
    fn load_resources(&mut self) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let sample_rate = self.sample_rate as usize;

        // Initialize IR loader — used for WAV decoding (resampling, normalization).
        // Factory IRs are embedded; this also supports user IRs from ~/.config.
        let ir_dir = dirs::config_dir()
            .unwrap_or_default()
            .join("rustortion")
            .join("impulse_responses");
        match IrLoader::new(&ir_dir, sample_rate) {
            Ok(loader) => {
                let loader = Arc::new(loader);
                if let Ok(mut l) = self.shared.ir_loader.lock() {
                    *l = Some(loader);
                }
            }
            Err(e) => nice_log!("Failed to init IR loader: {e}"),
        }

        // Load user NAM models from ~/.config/rustortion/nam into the
        // process-global registry so the NAM stage can resolve models.
        let nam_dir = user_nam_dir();
        match rustortion_core::nam::NamLoader::new(&nam_dir) {
            Ok(loader) => {
                nice_log!("Loaded {} NAM model(s)", loader.available_names().len());
                rustortion_core::nam::registry::init_from_loader(&loader);
            }
            Err(e) => nice_log!("Failed to init NAM loader: {e}"),
        }

        // Load factory presets (embedded in binary)
        let factory_presets = factory::load_factory_presets();
        let names: Vec<String> = factory_presets.iter().map(|p| p.name.clone()).collect();
        self.preset_names.clone_from(&names);
        if let Ok(mut editor_names) = self.editor_preset_names.lock() {
            editor_names.clone_from(&names);
        }
        let manager = Arc::new(rustortion_core::preset::Manager::new_from_presets(
            factory_presets,
        ));
        if let Ok(mut m) = self.shared.preset_manager.lock() {
            *m = Some(manager);
        }
    }

    /// Restore the persisted state into the new engine and report its latency.
    fn restore_and_report_latency(&mut self, context: &impl ActivateContext<Self>) {
        // Restore the chain, cabinet, pitch and filters. After a host state
        // load the loaded chain wins; otherwise the editor's session chain does.
        self.last_preset_idx = self.params.preset_idx.value();
        // Read before the restore, so a load landing during it is still queued.
        self.last_seen_generation = self.params.chain_state.generation();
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
        load: impl FnOnce(&mut Self),
    ) -> bool {
        // Build the Triode table here, not on first use inside `process()`. Idempotent.
        rustortion_core::amp::stages::clipper::init();
        // Before `install_engine` overwrites the config the memory is keyed by.
        self.remember_fifo();
        if !self.install_engine(buffer_config) {
            return false;
        }
        load(self);
        self.restore_and_report_latency(context);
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

    type Editor = IcedEditor;
    type SysExMessage = ();
    type BackgroundTask = PluginTask;

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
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
                _ => {}
            }

            let handle = shared.engine_handle.lock().ok().and_then(|g| g.clone());
            let Some(handle) = handle else { return };

            match task {
                PluginTask::LogRuntimeIssue(_) | PluginTask::LogOversamplingMode { .. } => {
                    unreachable!("handled above")
                }
                PluginTask::LoadPreset(idx) => load_preset_task(&handle, &shared, &params, idx),
                PluginTask::RestoreHostState => restore_host_state(&handle, &shared, &params),
                PluginTask::ChangeOversamplingAndReload { factor, preset_idx } => {
                    let sample_rate = f32::from_bits(shared.sample_rate.load(Ordering::Relaxed));
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let sample_rate_usize = sample_rate as usize;
                    let max_buf = shared.max_buffer_size.load(Ordering::Relaxed) as usize;
                    match rustortion_core::audio::samplers::Samplers::new_variable_block(
                        max_buf,
                        f64::from(factor),
                        sample_rate_usize,
                    ) {
                        Ok(samplers) => {
                            handle.set_samplers(samplers);
                            // Update active oversampling AFTER samplers are set,
                            // so effective_sample_rate() stays consistent.
                            shared.active_oversampling.store(factor, Ordering::Relaxed);

                            // Rebuild the amp chain at the new effective rate.
                            // Prefer gui_stages (in-session edits) over reloading
                            // from disk, which would wipe user modifications.
                            #[allow(clippy::cast_precision_loss)]
                            let effective_sr = sample_rate * factor as f32;
                            let stages = shared.take_gui_stages().or_else(|| {
                                shared.preset_manager.lock().ok().and_then(|g| {
                                    g.as_ref().and_then(|mgr| {
                                        preset_idx.and_then(|i| {
                                            mgr.get_presets().get(i).map(|p| p.stages.clone())
                                        })
                                    })
                                })
                            });
                            if let Some(stages) = &stages {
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
                                // Re-store gui_stages since take_gui_stages consumed them
                                shared.store_gui_stages(stages);
                            }
                        }
                        Err(e) => nice_log!("Failed to create samplers: {e}"),
                    }
                }
            }
        })
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Self::Editor> {
        editor::create(
            self.params.clone(),
            self.shared.clone(),
            self.editor_state.clone(),
            self.editor_notifier.clone(),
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

        // Check for oversampling change (read from SharedState, written by GUI)
        let requested_os = self
            .shared
            .requested_oversampling
            .load(Ordering::Relaxed)
            .clamp(1, 16);
        if requested_os != self.active_oversampling {
            let preset_idx = usize::try_from(self.last_preset_idx)
                .ok()
                .filter(|&i| i < self.preset_names.len());
            context.execute_background(PluginTask::ChangeOversamplingAndReload {
                factor: requested_os,
                preset_idx,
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

            let failed = engine.process(input_buf, output_buf).is_err();
            let nonfinite = engine.take_nonfinite_seen();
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

            // Write mono output to all channels with output level applied
            let output_slices = buffer.as_slice();
            for (i, &sample) in output_buf.iter().enumerate().take(num_samples) {
                let gain = self.params.output_level.smoothed.next();
                for ch in output_slices.iter_mut() {
                    ch[i] = sample * gain;
                }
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
    }

    fn deactivate(&mut self) {
        // 1. Clear shared state first -- background tasks become no-ops
        if let Ok(mut h) = self.shared.engine_handle.lock() {
            *h = None;
        }
        if let Ok(mut l) = self.shared.ir_loader.lock() {
            *l = None;
        }
        if let Ok(mut m) = self.shared.preset_manager.lock() {
            *m = None;
        }
        // 2. Drop engine resources, keeping its FIFO state for the next activation
        self.remember_fifo();
        self.engine = None;
        self.engine_handle = None;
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
    use nice_plug_iced::iced::Task;
    use rustortion_core::amp::stages::level::LevelConfig;
    use rustortion_ui::app::{SharedApp, UpdateResult};
    use rustortion_ui::messages::Message;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    const SR: f32 = 48_000.0;

    fn level(gain: f32) -> StageConfig {
        StageConfig::Level(LevelConfig {
            gain,
            bypassed: false,
        })
    }

    /// The session chain's gains, or `None` if it is unset.
    fn session_gains(shared: &SharedState) -> Option<Vec<f32>> {
        let stages = shared.take_gui_stages()?;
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
        shared.store_gui_stages(&[level(0.1)]);
        host_load(&params, r#"[{"Level":{"gain":0.7}}]"#);

        restore_state(None, &shared, &params, SR, 1);
        assert_eq!(applied(&shared), 0);
        assert_eq!(session_gains(&shared), Some(vec![0.1]));
    }

    #[test]
    fn restore_applies_a_host_load_over_the_session_chain() {
        let (shared, params) = (SharedState::default(), RustortionParams::default());
        shared.store_gui_stages(&[level(0.1)]);
        host_load(&params, r#"[{"Level":{"gain":0.7}}]"#);
        let (_engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();

        restore_state(Some(&handle), &shared, &params, SR, 1);
        assert_eq!(applied(&shared), 1);
        assert_eq!(session_gains(&shared), Some(vec![0.7]));
    }

    #[test]
    fn restore_of_a_null_chain_clears_the_session_chain() {
        let (shared, params) = (SharedState::default(), RustortionParams::default());
        shared.store_gui_stages(&[level(0.1)]);
        host_load(&params, "null");
        let (_engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();

        restore_state(Some(&handle), &shared, &params, SR, 1);
        assert_eq!(applied(&shared), 1);
        assert_eq!(session_gains(&shared), None);
    }

    #[test]
    fn restore_without_a_load_keeps_the_session_chain() {
        let (shared, params) = (SharedState::default(), RustortionParams::default());
        params.chain_state.store_from_editor(&[level(0.3)]);
        shared.store_gui_stages(&[level(0.1)]);
        let (_engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();

        restore_state(Some(&handle), &shared, &params, SR, 1);
        assert_eq!(applied(&shared), 0);
        assert_eq!(session_gains(&shared), Some(vec![0.1]));
    }

    #[test]
    fn restore_seeds_the_session_chain_from_the_persisted_one() {
        let (shared, params) = (SharedState::default(), RustortionParams::default());
        params.chain_state.store_from_editor(&[level(0.3)]);
        let (_engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();

        restore_state(Some(&handle), &shared, &params, SR, 1);
        assert_eq!(session_gains(&shared), Some(vec![0.3]));
    }

    /// Shared state as `activate()` leaves it: host rate, 1x, factory presets.
    fn activated_shared() -> SharedState {
        let shared = SharedState::default();
        shared.sample_rate.store(SR.to_bits(), Ordering::Relaxed);
        let manager =
            rustortion_core::preset::Manager::new_from_presets(factory::load_factory_presets());
        *shared.preset_manager.lock().unwrap() = Some(Arc::new(manager));
        shared
    }

    fn saved_ir(params: &RustortionParams) -> Option<String> {
        params.ir_name.lock().unwrap().clone()
    }

    #[test]
    fn preset_load_yields_to_a_pending_host_load() {
        let (shared, params) = (activated_shared(), RustortionParams::default());
        let (_engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();
        let presets = factory::load_factory_presets();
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
        let (shared, params) = (activated_shared(), RustortionParams::default());
        let (_engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();
        params.chain_state.store_from_editor(&[level(0.3)]);
        params.oversampling_factor.store(5, Ordering::Relaxed);

        restore_host_state(&handle, &shared, &params);
        assert_eq!(session_gains(&shared), None);
        assert_eq!(shared.requested_oversampling.load(Ordering::Relaxed), 1);
        assert_eq!(applied(&shared), 0);
    }

    #[test]
    fn host_state_task_applies_the_load_and_requests_its_oversampling() {
        let (shared, params) = (activated_shared(), RustortionParams::default());
        let (_engine, handle, _rt_drop) = Engine::new_for_plugin(48_000, 64, None, 1.0).unwrap();
        shared.store_gui_stages(&[level(0.1)]);
        params.oversampling_factor.store(5, Ordering::Relaxed);
        host_load(&params, r#"[{"Level":{"gain":0.7}}]"#);

        restore_host_state(&handle, &shared, &params);
        assert_eq!(shared.requested_oversampling.load(Ordering::Relaxed), 4);
        assert_eq!(applied(&shared), params.chain_state.generation());
        assert_eq!(session_gains(&shared), Some(vec![0.7]));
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

    /// `activate` with factory presets in place of `load_resources`' disk I/O,
    /// then the `reset()` nice-plug issues after activation.
    fn activate_at(plugin: &mut RustortionPlugin, max_buffer_size: u32) -> u32 {
        let config = BufferConfig {
            sample_rate: SR,
            min_buffer_size: None,
            max_buffer_size,
            process_mode: ProcessMode::Realtime,
        };
        let probe = ActivateProbe::default();
        assert!(plugin.activate_with(&config, &probe, |p| {
            let presets = factory::load_factory_presets();
            p.preset_names = presets.iter().map(|preset| preset.name.clone()).collect();
            let manager = rustortion_core::preset::Manager::new_from_presets(presets);
            *p.shared.preset_manager.lock().unwrap() = Some(Arc::new(manager));
        }));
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

    /// Set a host param as the wrapper does on a host change (atomic stores only).
    fn host_sets<P: nice_plug::params::InternalParamMut>(param: &P, value: P::Plain) {
        // SAFETY: the setter only stores atomics; no wrapper is running alongside.
        unsafe {
            param._internal_set_plain_value(value);
        }
    }

    // --- QF-3 item 2: `process()` neither allocates nor lazily initialises ---

    #[test]
    fn host_preset_change_queues_its_load_without_allocating() {
        let mut plugin = plugin_with_params(0, 0);
        activate_at(&mut plugin, 512);
        let mut host = Host::new(512);
        host.block(&mut plugin);
        host.take_tasks();

        host_sets(&plugin.params.preset_idx, 1);
        assert_eq!(host.block(&mut plugin), 0, "preset change allocated");
        let tasks = host.take_tasks();
        assert!(
            matches!(tasks[..], [PluginTask::LoadPreset(1)]),
            "{tasks:?}"
        );
        plugin.deactivate();
    }

    #[test]
    fn oversampling_change_queues_its_reload_without_allocating() {
        let mut plugin = plugin_with_params(0, 0);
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
                [PluginTask::ChangeOversamplingAndReload {
                    factor: 2,
                    preset_idx: Some(0)
                }]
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
        plugin.params.chain_state.store_from_editor(&[level(1.0)]);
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
        let idx = factory::load_factory_presets()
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

    // --- QF-3 item 1: the editor opens on the chain the engine plays ---

    /// A host that accepts every GUI parameter gesture and does nothing with it.
    struct SilentHost;

    impl nice_plug::context::gui::GuiContextInner for SilentHost {
        fn plugin_api(&self) -> PluginApi {
            PluginApi::Clap
        }
        unsafe fn raw_begin_set_parameter(&self, _param: ParamPtr) {}
        unsafe fn raw_set_parameter_normalized(&self, _param: ParamPtr, _normalized: f32) {}
        unsafe fn raw_end_set_parameter(&self, _param: ParamPtr) {}
        fn get_state(&self) -> PluginState {
            unreachable!("the editor start-up never reads the state")
        }
        fn set_state(&self, _state: PluginState) {}
        fn request_restart(&self) {}
    }

    /// Every message `task` yields. `Task::done`/`batch` streams only yield once
    /// (iced's `yield_now`) before their values, so a bounded re-poll drains them.
    fn drain(task: Task<Message>) -> Vec<Message> {
        use nice_plug_iced::iced::futures::StreamExt;
        use nice_plug_iced::iced::runtime::{Action, task::into_stream};
        use std::task::{Context, Poll, Waker};

        let Some(mut stream) = into_stream(task) else {
            return Vec::new();
        };
        let mut cx = Context::from_waker(Waker::noop());
        let mut messages = Vec::new();
        for _ in 0..1024 {
            match stream.poll_next_unpin(&mut cx) {
                Poll::Ready(Some(Action::Output(message))) => messages.push(message),
                Poll::Ready(Some(_)) | Poll::Pending => {}
                Poll::Ready(None) => return messages,
            }
        }
        panic!("task did not finish");
    }

    /// Feed the start-up task and every task it spawns back through `update`, as iced would.
    fn run_startup(app: &mut SharedApp<backend::PluginBackend>, task: Task<Message>) {
        let mut queue: std::collections::VecDeque<Message> = drain(task).into();
        for _ in 0..256 {
            let Some(message) = queue.pop_front() else {
                return;
            };
            if let UpdateResult::Handled(task) = app.update(message) {
                queue.extend(drain(task));
            }
        }
        panic!("start-up messages did not settle");
    }

    fn stages_json(stages: &[StageConfig]) -> serde_json::Value {
        serde_json::to_value(stages).unwrap()
    }

    #[test]
    fn fresh_insert_editor_shows_the_chain_the_engine_plays() {
        let mut plugin = plugin_with_params(0, 0);
        activate_at(&mut plugin, 512);
        let preset = factory::load_factory_presets().remove(0);
        assert!(!preset.stages.is_empty(), "preset 0 has stages to show");

        let gui = nice_plug::context::gui::GuiContext::new(Arc::new(SilentHost));
        let (mut app, task) = editor::startup(&plugin.params, &plugin.shared, gui);
        run_startup(&mut app, task);

        assert_eq!(stages_json(&app.stages), stages_json(&preset.stages));
        assert_eq!(
            app.preset_handler.selected_preset_name(),
            Some(preset.name.as_str())
        );
        plugin.deactivate();
    }
}
