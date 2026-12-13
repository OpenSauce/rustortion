use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use nice_plug::context::gui::GuiContext;
use nice_plug::prelude::{FloatParam, Param};
use nice_plug::util;
use rustortion_core::amp::chain::AmplifierChain;
use rustortion_core::amp::stages::StageMeter;
use rustortion_core::audio::engine::{EngineHandle, trim_db_to_lin};
use rustortion_core::audio::peak_meter::PeakMeterInfo;
use rustortion_core::ir::loader::IrLoader;
use rustortion_core::preset::stage_config::StageConfig;
use rustortion_core::preset::{InputFilterConfig, Preset, PresetRef};
use rustortion_core::tuner::TunerInfo;
use rustortion_ui::backend::{Capabilities, ExternalEvent, NamCatalog, ParamBackend, Trim};
use rustortion_ui::i18n::Language;
use rustortion_ui::user_settings;

use crate::SharedState;
use crate::host_state::CurrentPreset;
use crate::params::RustortionParams;

/// How long a GUI write may wait for the host's echo before host values win again.
/// Writes are lost when CLAP's output queue is full or a host stops processing.
pub const PENDING_WRITE_TIMEOUT: Duration = Duration::from_millis(300);

/// A trim gesture with no set for this long is ended, in case the editor never saw the
/// mouse release (C1): an open gesture keeps a Touch-mode lane recording.
pub const TRIM_GESTURE_IDLE: Duration = Duration::from_secs(2);

/// A value the GUI sent to a host parameter that the parameter does not hold yet.
#[derive(Debug, Clone, Copy)]
struct Pending<T> {
    value: T,
    since: Instant,
}

impl<T: Copy> Pending<T> {
    fn new(value: T) -> Self {
        Self {
            value,
            since: Instant::now(),
        }
    }

    /// Whether `slot` still waits at `now`, given the param's `current` value. A write
    /// ends when the param holds it or after [`PENDING_WRITE_TIMEOUT`].
    fn waiting(
        slot: &mut Option<Self>,
        current: T,
        now: Instant,
        same: impl Fn(T, T) -> bool,
    ) -> bool {
        if let Some(p) = *slot
            && !same(p.value, current)
            && now.saturating_duration_since(p.since) < PENDING_WRITE_TIMEOUT
        {
            return true;
        }
        *slot = None;
        false
    }
}

/// The state load the editor last adopted, and its host writes not yet echoed.
#[derive(Debug, Default)]
struct EditorSync {
    generation: u64,
    ir_gain: Option<Pending<f32>>,
    ir_bypass: Option<Pending<bool>>,
    preset_idx: Option<Pending<i32>>,
    input_level: Option<Pending<f32>>,
    output_level: Option<Pending<f32>>,
}

impl EditorSync {
    const fn trim(&mut self, trim: Trim) -> &mut Option<Pending<f32>> {
        match trim {
            Trim::Input => &mut self.input_level,
            Trim::Output => &mut self.output_level,
        }
    }
}

/// The trim gestures open on the host, each with the time of its last begin or set.
/// Kept out of [`EditorSync`]: a state load replaces that, and must not drop an open gesture.
#[derive(Debug, Default)]
struct TrimGestures {
    input: Option<Instant>,
    output: Option<Instant>,
}

impl TrimGestures {
    const fn slot(&mut self, trim: Trim) -> &mut Option<Instant> {
        match trim {
            Trim::Input => &mut self.input,
            Trim::Output => &mut self.output,
        }
    }
}

/// Which host params still wait for the echo of a GUI write.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // one flag per param
pub struct PendingWrites {
    pub ir_gain: bool,
    pub ir_bypass: bool,
    pub preset_idx: bool,
    pub input_level: bool,
    pub output_level: bool,
}

/// GUI-side driver for the plugin's engine.
///
/// Holds **no** snapshot of engine state. Everything the engine owns — the
/// message channel, the IR loader, the sample rate — is resolved from
/// [`SharedState`] on each call.
///
/// That is not a style preference. `deactivate()` drops the engine (and with
/// it the receiving end of the channel); a subsequent `activate()` builds a new
/// one and replaces the IR loader, possibly at a different sample rate.
/// nice-plug also permits `activate()` to run repeatedly with no intervening
/// `deactivate()`. Anything captured when the
/// editor window opened outlives every one of those transitions, and the editor
/// window is not reopened in between — so a captured value is a value that goes
/// quietly wrong while the UI keeps looking alive.
///
/// The editor's stages belong to one `chain_state` revision. Once something else
/// changes what plays, chain edits are refused (their indices would hit another
/// chain) until the editor has re-read it.
pub struct PluginBackend {
    params: Arc<RustortionParams>,
    context: GuiContext,
    shared_state: Arc<SharedState>,
    capabilities: Capabilities,
    /// The `chain_state` revision the editor's stages belong to.
    seen_revision: AtomicU64,
    sync: Mutex<EditorSync>,
    gestures: Mutex<TrimGestures>,
    /// This editor's Rescan Models read the folder. Its own, not the process's flag: that one
    /// makes the first activation skip its scan.
    nam_rescanned: AtomicBool,
}

impl PluginBackend {
    pub fn new(
        params: Arc<RustortionParams>,
        context: GuiContext,
        shared_state: Arc<SharedState>,
    ) -> Self {
        let seen_revision = AtomicU64::new(params.chain_state.revision());
        let sync = Mutex::new(EditorSync {
            generation: params.chain_state.generation(),
            ..EditorSync::default()
        });
        Self {
            params,
            context,
            shared_state,
            capabilities: Capabilities::plugin(),
            seen_revision,
            sync,
            gestures: Mutex::new(TrimGestures::default()),
            nam_rescanned: AtomicBool::new(false),
        }
    }

    /// Remember a rescan that read the folder, so one that found nothing before the first
    /// activation shows an empty folder, not one still to be read.
    fn note_nam_rescan(&self, result: Result<usize, String>) -> Result<usize, String> {
        if result.is_ok() {
            self.nam_rescanned.store(true, Ordering::Relaxed);
        }
        result
    }

    /// The models folder was read: by an activation in this process, or by this editor's rescan.
    fn nam_folder_read(&self) -> bool {
        crate::nam_scanned() || self.nam_rescanned.load(Ordering::Relaxed)
    }

    pub(crate) const fn params(&self) -> &Arc<RustortionParams> {
        &self.params
    }

    pub(crate) const fn shared_state(&self) -> &Arc<SharedState> {
        &self.shared_state
    }

    fn lock_sync(&self) -> MutexGuard<'_, EditorSync> {
        self.sync.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the plugin changed what plays since the editor last read it.
    pub(crate) fn view_is_stale(&self, generation: u64, revision: u64) -> bool {
        revision != self.seen_revision.load(Ordering::Acquire)
            || generation != self.lock_sync().generation
    }

    /// The editor now shows the chain of `revision`. A newer state load also drops the
    /// GUI writes still waiting for their echo: the loaded values win.
    pub(crate) fn adopt_view(&self, generation: u64, revision: u64) {
        self.seen_revision.store(revision, Ordering::Release);
        let mut sync = self.lock_sync();
        if sync.generation != generation {
            *sync = EditorSync {
                generation,
                ..EditorSync::default()
            };
        }
    }

    /// Which params' host values the editor must not adopt yet at `now`.
    pub(crate) fn pending_writes(&self, now: Instant) -> PendingWrites {
        let gain = self.params.ir_gain.value();
        let bypass = self.params.ir_bypass.value();
        let preset = self.params.preset_idx.value();
        let input = self.params.input_level.value();
        let output = self.params.output_level.value();
        let mut sync = self.lock_sync();
        PendingWrites {
            ir_gain: Pending::waiting(&mut sync.ir_gain, gain, now, gains_match),
            ir_bypass: Pending::waiting(&mut sync.ir_bypass, bypass, now, |a, b| a == b),
            preset_idx: Pending::waiting(&mut sync.preset_idx, preset, now, |a, b| a == b),
            input_level: Pending::waiting(&mut sync.input_level, input, now, gains_match),
            output_level: Pending::waiting(&mut sync.output_level, output, now, gains_match),
        }
    }

    /// Whether any GUI write still waits for its echo (the editor re-checks on a timer).
    pub(crate) fn has_pending_writes(&self) -> bool {
        let sync = self.lock_sync();
        sync.ir_gain.is_some()
            || sync.ir_bypass.is_some()
            || sync.preset_idx.is_some()
            || sync.input_level.is_some()
            || sync.output_level.is_some()
    }

    fn lock_gestures(&self) -> MutexGuard<'_, TrimGestures> {
        self.gestures.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn trim_param(&self, trim: Trim) -> &FloatParam {
        match trim {
            Trim::Input => &self.params.input_level,
            Trim::Output => &self.params.output_level,
        }
    }

    /// The trim the editor shows at `now`: a GUI write not yet echoed, else the host value.
    pub(crate) fn trim_db_at(&self, trim: Trim, now: Instant) -> f32 {
        let held = self.trim_param(trim).value();
        let mut sync = self.lock_sync();
        let slot = sync.trim(trim);
        let shown = if Pending::waiting(slot, held, now, gains_match) {
            slot.map_or(held, |p| p.value)
        } else {
            held
        };
        drop(sync);
        util::gain_to_db(shown)
    }

    /// Write `gain` to the trim's host param: set-only inside an open gesture, else a
    /// self-contained begin/set/end. The plugin applies it in `process()`, never the engine.
    fn set_trim_db(&self, trim: Trim, db: f32) {
        let Some(gain) = trim_db_to_lin(db) else {
            return;
        };
        *self.lock_sync().trim(trim) = Some(Pending::new(gain));
        let param = self.trim_param(trim);
        let (ptr, normalized) = (param.as_ptr(), param.preview_normalized(gain));
        let mut gestures = self.lock_gestures();
        if let Some(last) = gestures.slot(trim) {
            *last = Instant::now();
            // SAFETY: `ptr` comes from our own params struct, as in `notify_host_param_changed`.
            unsafe { self.context.raw_set_parameter_normalized(ptr, normalized) };
        } else {
            self.notify_host_param_changed(ptr, normalized);
        }
    }

    /// End the gesture on `trim` if one is open.
    fn end_trim_gesture(&self, gestures: &mut TrimGestures, trim: Trim) {
        if gestures.slot(trim).take().is_some() {
            // SAFETY: the pointer comes from our own params struct.
            unsafe {
                self.context
                    .raw_end_set_parameter(self.trim_param(trim).as_ptr());
            }
        }
    }

    /// End every trim gesture with no begin or set within [`TRIM_GESTURE_IDLE`] of `now`.
    /// Called on each editor tick, so a lost mouse release cannot hold a gesture open.
    pub(crate) fn end_idle_trim_gestures(&self, now: Instant) {
        let mut gestures = self.lock_gestures();
        for trim in [Trim::Input, Trim::Output] {
            if gestures
                .slot(trim)
                .is_some_and(|last| now.saturating_duration_since(last) >= TRIM_GESTURE_IDLE)
            {
                self.end_trim_gesture(&mut gestures, trim);
            }
        }
    }

    fn chain_is_current(&self) -> bool {
        self.params.chain_state.revision() == self.seen_revision.load(Ordering::Acquire)
    }

    /// The engine for a chain edit, or `None` with the edit dropped. A stale editor's
    /// edit is refused, and the editor woken to re-read what plays.
    fn chain_engine(&self, what: &str) -> Option<EngineHandle> {
        if !self.chain_is_current() {
            log::debug!("GUI edit '{what}' refused: the chain changed under the editor");
            self.shared_state.notify_editor();
            return None;
        }
        let engine = self.engine();
        if engine.is_none() {
            Self::note_dropped_edit(what);
        }
        engine
    }

    /// After a chain edit: if the chain changed while it was sent, put back what plays.
    fn repair_if_stale(&self) {
        if !self.chain_is_current() {
            self.repair_chain();
        }
    }

    /// Send the engine what `chain_state` (or the preset) says plays, and wake the editor.
    fn repair_chain(&self) {
        let view = self.params.chain_state.snapshot();
        let stages = if view.stages.is_some() {
            view.stages
        } else {
            view.chainless(self.params.preset_idx.value(), self.shared_state.embedded())
                .map(|r| r.current.preset.stages)
        };
        if let (Some(stages), Some((engine, sr))) = (stages, self.engine_with_effective_rate()) {
            engine.set_amp_chain(build_chain(&stages, sr));
        }
        self.shared_state.notify_editor();
    }

    /// The handle for the engine that is running *right now*, or `None` between
    /// `deactivate()` and the next `activate()`.
    fn engine(&self) -> Option<EngineHandle> {
        self.shared_state.engine_handle()
    }

    /// The IR loader of the latest activation (kept across `deactivate()`).
    ///
    /// Rebuilt by every `activate()` at the then-current sample rate, since the
    /// loader is what resamples IRs on the way in; a captured one goes stale.
    /// `None` only before the first activation.
    fn ir_loader(&self) -> Option<Arc<IrLoader>> {
        self.shared_state.ir_loader()
    }

    /// The host's sample rate, or `None` before the first `activate()`.
    ///
    /// The shared slot starts at zero, and a host may open the editor before it
    /// activates the plugin. A filter built at the wrong (zero) rate is wrong, so
    /// callers bail rather than hand one to a live engine.
    fn host_sample_rate(&self) -> Option<f32> {
        let sr = f32::from_bits(self.shared_state.sample_rate.load(Ordering::Relaxed));
        (sr.is_finite() && sr > 0.0).then_some(sr)
    }

    /// Engine handle plus the effective rate to build stages at.
    ///
    /// Both or neither: a stage built at the wrong rate is no better than one
    /// that never arrives, and it is harder to notice.
    fn engine_with_effective_rate(&self) -> Option<(EngineHandle, f32)> {
        Some((self.engine()?, self.effective_sample_rate()?))
    }

    /// Note a GUI edit that could not be delivered.
    ///
    /// No engine is a legitimate state, not an error, so this is `debug` rather
    /// than `warn`. But it is also how the stale-handle bug stayed hidden for
    /// four months: every dropped edit went into a log line nobody was running
    /// with. Leave a trail for the next `NICE_LOG=debug` session.
    fn note_dropped_edit(what: &str) {
        log::debug!("GUI edit '{what}' dropped: no active engine");
    }

    /// Effective sample rate using the *active* (applied) oversampling factor,
    /// not the requested one. This ensures chain rebuilds match the current
    /// sampler state.
    #[allow(clippy::cast_precision_loss)]
    fn effective_sample_rate(&self) -> Option<f32> {
        let active = self
            .shared_state
            .active_oversampling
            .load(Ordering::Relaxed);
        Some(self.host_sample_rate()? * active as f32)
    }

    /// Mark the DAW session dirty so `#[persist]` state is saved with the project.
    ///
    /// nice-plug serializes `#[persist]` fields passively: writing one does not
    /// tell the host anything changed, so a project holding only persist-field
    /// edits may never be offered for save. Touching a real parameter with its
    /// own current value is the nudge — it changes no audio but does mark the
    /// session dirty. `preset_idx` is the cheapest candidate: `non_automatable`,
    /// and `process()` only reacts to it when the value actually differs.
    ///
    /// While a GUI preset pick is still queued (CLAP and VST3 defer GUI writes) the
    /// param holds the old index, and re-sending that would revert the pick.
    fn mark_state_dirty(&self) {
        let param = &self.params.preset_idx;
        let value = self.shared_state.preset_echo().map_or_else(
            || param.modulated_normalized_value(),
            |idx| param.preview_normalized(idx),
        );
        self.notify_host_param_changed(param.as_ptr(), value);
    }

    /// The editor now lists the folder: Save, Update and Delete show.
    pub(crate) const fn set_manages_presets(&mut self, on: bool) {
        self.capabilities.has_preset_management = on;
    }

    /// The editor selected `preset_ref` (or a save wrote it), whose bytes are `preset`: record
    /// it, then write `number` to the host param. Without a number it is recorded under the
    /// param's value. A stale editor's capture is refused and writes nothing (PS-5a m2).
    pub(crate) fn capture_preset(
        &self,
        preset_ref: PresetRef,
        preset: Preset,
        number: Option<i32>,
    ) -> bool {
        let param = &self.params.preset_idx;
        // A GUI write not yet applied is the value the host will hold.
        let held = self
            .shared_state
            .preset_echo()
            .unwrap_or_else(|| param.value());
        let current = CurrentPreset {
            preset_ref,
            host_idx: number.unwrap_or(held),
            preset,
        };
        let seen = self.seen_revision.load(Ordering::Acquire);
        if !self
            .params
            .chain_state
            .store_current_from_editor(current, seen)
        {
            log::debug!("GUI preset capture refused: the state changed under the editor");
            return false;
        }
        match number.filter(|&idx| idx != held) {
            Some(idx) => {
                self.shared_state.arm_preset_echo(idx);
                self.lock_sync().preset_idx = Some(Pending::new(idx));
                self.notify_host_param_changed(param.as_ptr(), param.preview_normalized(idx));
            }
            // m3: an unchanged value arms nothing; the write is only the dirty nudge.
            None => self.mark_state_dirty(),
        }
        true
    }

    /// Notify the host that a parameter value changed from the GUI.
    /// SAFETY: `ptr` must be a valid `ParamPtr` from one of our `RustortionParams` fields.
    fn notify_host_param_changed(&self, ptr: nice_plug::prelude::ParamPtr, normalized: f32) {
        // SAFETY: The ParamPtr comes from our own params struct and is valid for the
        // lifetime of the plugin. The raw_* methods require that the pointer is valid.
        unsafe {
            self.context.raw_begin_set_parameter(ptr);
            self.context.raw_set_parameter_normalized(ptr, normalized);
            self.context.raw_end_set_parameter(ptr);
        }
    }
}

/// Writes `language` to the per-user `path` (`None`: no config folder), keeping its other keys.
pub fn save_language_at(path: Option<&std::path::Path>, language: Language) -> Result<(), String> {
    let path = path.ok_or_else(|| user_settings::Error::NoConfigDir.to_string())?;
    user_settings::save_language_to(path, language).map_err(|e| e.to_string())
}

impl ParamBackend for PluginBackend {
    fn set_parameter(&self, stage_idx: usize, name: &'static str, value: f32) {
        let Some(engine) = self.chain_engine("set_parameter") else {
            return;
        };
        engine.set_parameter(stage_idx, name, value);
        self.repair_if_stale();
    }

    fn rebuild_stage(&self, stage_idx: usize, config: &StageConfig) {
        // Resolve before building: with no engine the stage would be allocated
        // only to be dropped, and with no rate it would be built wrong.
        let Some(engine) = self.chain_engine("rebuild_stage") else {
            return;
        };
        let Some(sr) = self.effective_sample_rate() else {
            Self::note_dropped_edit("rebuild_stage");
            return;
        };
        engine.replace_stage(stage_idx, config.to_runtime(sr));
        self.repair_if_stale();
    }

    fn set_amp_chain(&self, stages: &[StageConfig]) {
        let Some(engine) = self.chain_engine("set_amp_chain") else {
            return;
        };
        let Some(sr) = self.effective_sample_rate() else {
            Self::note_dropped_edit("set_amp_chain");
            return;
        };
        engine.set_amp_chain(build_chain(stages, sr));
        self.repair_if_stale();
    }

    fn set_bypass(&self, stage_idx: usize, bypassed: bool) {
        let Some(engine) = self.chain_engine("set_bypass") else {
            return;
        };
        engine.set_stage_bypassed(stage_idx, bypassed);
        self.repair_if_stale();
    }

    fn add_stage(&self, idx: usize, config: &StageConfig) {
        let Some(engine) = self.chain_engine("add_stage") else {
            return;
        };
        let Some(sr) = self.effective_sample_rate() else {
            Self::note_dropped_edit("add_stage");
            return;
        };
        engine.add_stage(idx, config.to_runtime(sr));
        self.repair_if_stale();
    }

    fn remove_stage(&self, idx: usize) {
        let Some(engine) = self.chain_engine("remove_stage") else {
            return;
        };
        engine.remove_stage(idx);
        self.repair_if_stale();
    }

    fn swap_stages(&self, a: usize, b: usize) {
        let Some(engine) = self.chain_engine("swap_stages") else {
            return;
        };
        engine.swap_stages(a, b);
        self.repair_if_stale();
    }

    fn set_ir(&self, name: &str) {
        // Record the choice before attempting the load, so it is persisted with
        // the project even if the load itself is dropped for want of an engine.
        // The next activation then restores the cabinet the user actually asked
        // for rather than the preset's. Same lock as the request order, so the
        // persisted name always matches the cabinet that ends up installed.
        let request = self.shared_state.pick_ir(&self.params, name);
        // Unlike cabinet level and bypass, picking an IR changes no real
        // parameter, so without this the host is never told anything happened
        // and may not save the project at all.
        self.mark_state_dirty();

        if self.engine().is_none() {
            Self::note_dropped_edit("set_ir");
            return;
        }
        // Decoding and resampling take milliseconds to seconds: off the GUI thread.
        self.shared_state.queue_ir_load(request);
    }

    fn set_ir_bypass(&self, bypassed: bool) {
        self.lock_sync().ir_bypass = Some(Pending::new(bypassed));
        if let Some(engine) = self.engine() {
            engine.set_ir_bypass(bypassed);
        } else {
            Self::note_dropped_edit("set_ir_bypass");
        }
        let param = &self.params.ir_bypass;
        self.notify_host_param_changed(param.as_ptr(), param.preview_normalized(bypassed));
    }

    fn set_ir_gain(&self, gain: f32) {
        self.lock_sync().ir_gain = Some(Pending::new(gain));
        if let Some(engine) = self.engine() {
            engine.set_ir_gain(gain);
        } else {
            Self::note_dropped_edit("set_ir_gain");
        }
        let param = &self.params.ir_gain;
        self.notify_host_param_changed(param.as_ptr(), param.preview_normalized(gain));
    }

    fn set_input_filter(&self, filter: &InputFilterConfig) {
        // The cutoffs as the params will read back after the host round trip, so
        // `process()` sees the value the engine already runs and does not rebuild it.
        let hp_normalized = self.params.hp_cutoff.preview_normalized(filter.hp_cutoff);
        let lp_normalized = self.params.lp_cutoff.preview_normalized(filter.lp_cutoff);
        let as_read = InputFilterConfig {
            hp_enabled: filter.hp_enabled,
            hp_cutoff: self.params.hp_cutoff.preview_plain(hp_normalized),
            lp_enabled: filter.lp_enabled,
            lp_cutoff: self.params.lp_cutoff.preview_plain(lp_normalized),
        };
        // Input filters sit ahead of the upsampler, so they too are built at the
        // host rate. Host param sync below happens either way — those are the
        // host's parameters, and they stay valid with no engine attached.
        let sent = self
            .host_sample_rate()
            .is_some_and(|sr| self.shared_state.send_filters(&as_read, sr, false));
        if !sent {
            Self::note_dropped_edit("set_input_filter");
        }

        // Sync filter params to host
        let p = &self.params.hp_enabled;
        self.notify_host_param_changed(p.as_ptr(), p.preview_normalized(filter.hp_enabled));
        self.notify_host_param_changed(self.params.hp_cutoff.as_ptr(), hp_normalized);
        let p = &self.params.lp_enabled;
        self.notify_host_param_changed(p.as_ptr(), p.preview_normalized(filter.lp_enabled));
        self.notify_host_param_changed(self.params.lp_cutoff.as_ptr(), lp_normalized);
    }

    fn set_pitch_shift(&self, semitones: i32) {
        if !self.shared_state.send_pitch(semitones, false) {
            Self::note_dropped_edit("set_pitch_shift");
        }
        let param = &self.params.pitch_shift;
        self.notify_host_param_changed(param.as_ptr(), param.preview_normalized(semitones));
    }

    fn set_oversampling(&self, factor: u32) {
        debug_assert!(
            factor.is_power_of_two() && factor > 0 && factor <= 16,
            "oversampling factor must be a power of two in [1, 16], got {factor}"
        );
        self.shared_state
            .requested_oversampling
            .store(factor, Ordering::Relaxed);
        // Sync to params for DAW project persistence
        self.params
            .oversampling_factor
            .store(factor, Ordering::Relaxed);
        self.mark_state_dirty();
    }

    /// Per user, not per instance: the standalone and every editor read the same file (PL-4).
    fn save_language(&self, language: Language) -> Result<(), String> {
        save_language_at(user_settings::user_file().as_deref(), language)
    }

    /// Zero until the host activates the plugin. Read live so the NAM stage's
    /// rate-mismatch badge reflects the engine that is actually running.
    fn sample_rate(&self) -> u32 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let sr = self.host_sample_rate().unwrap_or(0.0) as u32;
        sr
    }

    fn oversampling_factor(&self) -> u32 {
        self.shared_state
            .requested_oversampling
            .load(Ordering::Relaxed)
    }

    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn get_available_irs(&self) -> Vec<String> {
        let mut names = crate::factory::factory_ir_names();
        // Also include any user IRs from filesystem
        if let Some(loader) = self.ir_loader() {
            for name in loader.available_ir_names() {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names
    }

    /// The loader is what lists user IRs, so it (not the rate) says the list is complete.
    fn ir_list_complete(&self) -> bool {
        self.ir_loader().is_some()
    }

    /// The OUT meter (after Output Level); silence while deactivated.
    fn get_peak_meter_info(&self) -> Option<ExternalEvent> {
        let info = self
            .shared_state
            .level_meters()
            .map_or_else(PeakMeterInfo::silence, |m| m.output.get_info());
        // No engine status in the plugin (`has_engine_status` is false), so no xruns or CPU.
        Some(ExternalEvent::PeakMeterUpdate {
            info,
            xrun_count: 0,
            cpu_load: 0.0,
        })
    }

    /// The IN meter (after Input Level); silence while deactivated.
    fn get_input_peak_info(&self) -> Option<PeakMeterInfo> {
        Some(
            self.shared_state
                .level_meters()
                .map_or_else(PeakMeterInfo::silence, |m| m.input.get_info()),
        )
    }

    fn set_input_trim_db(&self, db: f32) {
        self.set_trim_db(Trim::Input, db);
    }

    fn set_output_trim_db(&self, db: f32) {
        self.set_trim_db(Trim::Output, db);
    }

    fn input_trim_db(&self) -> f32 {
        self.trim_db_at(Trim::Input, Instant::now())
    }

    fn output_trim_db(&self) -> f32 {
        self.trim_db_at(Trim::Output, Instant::now())
    }

    /// One host gesture per drag; a second begin while one is open is ignored.
    fn begin_trim_edit(&self, trim: Trim) {
        let mut gestures = self.lock_gestures();
        let slot = gestures.slot(trim);
        if slot.is_some() {
            return;
        }
        *slot = Some(Instant::now());
        drop(gestures);
        // SAFETY: the pointer comes from our own params struct.
        unsafe {
            self.context
                .raw_begin_set_parameter(self.trim_param(trim).as_ptr());
        }
    }

    fn end_trim_edit(&self, trim: Trim) {
        self.end_trim_gesture(&mut self.lock_gestures(), trim);
    }

    // The slots outlive every engine, so this never takes the engine mutex.
    fn take_stage_meters(&self, out: &mut [Option<StageMeter>]) -> Option<u32> {
        self.shared_state.stage_meters.take_into(out)
    }

    fn nam_models_dir(&self) -> Option<std::path::PathBuf> {
        Some(crate::user_nam_dir())
    }

    fn rescan_nam_models(&self) -> Result<usize, String> {
        self.note_nam_rescan(crate::load_nam_models(&crate::user_nam_dir()))
    }

    // The folder is first read on activation, or by a rescan from this editor: until then
    // an empty registry is not an empty folder.
    fn nam_catalog(&self) -> NamCatalog {
        nam_catalog_given(self.nam_folder_read())
    }

    fn ir_dir(&self) -> Option<std::path::PathBuf> {
        Some(crate::user_ir_dir())
    }

    /// A fresh scan of the loader's folder at the loader's rate (the last activation's),
    /// swapped in for it. GUI thread: `process()` never reads the loader. With no loader yet
    /// there is no rate to scan at, so the list stays incomplete.
    fn rescan_irs(&self) -> Result<usize, String> {
        let Some(current) = self.ir_loader() else {
            return Err("no IR loader yet: the host has not started the plugin".to_owned());
        };
        let rescanned = current.rescanned().map_err(|e| format!("{e:#}"))?;
        // Not swapped means an activation stored its own loader since: it scanned the folder
        // after this click, so its list is the answer.
        self.shared_state
            .swap_ir_loader_if_current(&current, Arc::new(rescanned));
        Ok(self.get_available_irs().len())
    }

    /// A level `process()` reads every block, not an engine message a full queue could drop.
    fn set_tuner_enabled(&self, enabled: bool) {
        self.shared_state.set_tuner_enabled(enabled);
    }

    fn reset_tuner(&self) {
        if let Some(tuner) = self.shared_state.tuner() {
            tuner.reset();
        }
    }

    fn tuner_info(&self) -> Option<TunerInfo> {
        // The handle is cloned under the engine lock and detection runs after it is released.
        let tuner = self.shared_state.tuner()?;
        Some(tuner.get_tuner_info())
    }

    fn persist_chain_state(&self, stages: &[StageConfig]) {
        // A stale editor must not write its old chain back over what plays.
        let seen = self.seen_revision.load(Ordering::Acquire);
        if !self.params.chain_state.store_from_editor(stages, seen) {
            log::debug!("GUI chain write refused: the chain changed under the editor");
            self.repair_chain();
            return;
        }
        self.mark_state_dirty();
    }
}

/// Closing the editor mid-drag must not leave the host in a gesture.
impl Drop for PluginBackend {
    fn drop(&mut self) {
        let mut gestures = self.lock_gestures();
        for trim in [Trim::Input, Trim::Output] {
            self.end_trim_gesture(&mut gestures, trim);
        }
    }
}

/// The catalog state for a user folder that was `scanned` (or not), counting the registry.
/// Another editor's rescan lists models without this one knowing of a scan: listed wins.
pub fn nam_catalog_given(scanned: bool) -> NamCatalog {
    let listed = rustortion_core::nam::registry::available_names().len();
    catalog_of(scanned, listed)
}

/// [`nam_catalog_given`] for a registry holding `listed` models.
const fn catalog_of(scanned: bool, listed: usize) -> NamCatalog {
    NamCatalog::of(scanned || listed > 0, listed)
}

/// `stages` as an engine chain at `sample_rate`, bypass flags included.
fn build_chain(stages: &[StageConfig], sample_rate: f32) -> AmplifierChain {
    let mut chain = AmplifierChain::new();
    for cfg in stages {
        chain.add_stage(cfg.to_runtime(sample_rate));
    }
    for (i, cfg) in stages.iter().enumerate() {
        if cfg.bypassed() {
            chain.set_bypassed(i, true);
        }
    }
    chain
}

/// IR gains equal after the normalised round trip through the host.
pub fn gains_match(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0)
}

#[cfg(test)]
mod tests {
    use nice_plug::context::gui::GuiContextInner;
    use nice_plug::prelude::{ParamPtr, PluginApi, PluginState};

    use super::*;
    use crate::factory::scratch::ScratchDir;

    /// A host the IR-list check never calls into.
    struct IdleHost;

    impl GuiContextInner for IdleHost {
        fn plugin_api(&self) -> PluginApi {
            PluginApi::Clap
        }
        unsafe fn raw_begin_set_parameter(&self, _param: ParamPtr) {}
        unsafe fn raw_set_parameter_normalized(&self, _param: ParamPtr, _normalized: f32) {}
        unsafe fn raw_end_set_parameter(&self, _param: ParamPtr) {}
        fn get_state(&self) -> PluginState {
            unreachable!("no test reads the state")
        }
        fn set_state(&self, _state: PluginState) {}
        fn request_restart(&self) {}
    }

    /// RL-3l-b: the sheet's pick goes through RL-3l-a's module, keeping the file's other keys.
    #[test]
    fn a_language_save_writes_user_json_and_keeps_its_other_keys() {
        let dir = ScratchDir::new("save-language");
        let path = dir.path().join("rustortion").join("user.json");
        let read = || -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
        };
        save_language_at(Some(&path), Language::ZhCn).unwrap();
        assert_eq!(read(), serde_json::json!({ "language": "zh-CN" }));

        std::fs::write(&path, br#"{"language":"zh-CN","zoom":1.25}"#).unwrap();
        save_language_at(Some(&path), Language::English).unwrap();
        assert_eq!(
            read(),
            serde_json::json!({ "language": "English", "zoom": 1.25 })
        );

        let err = save_language_at(None, Language::ZhCn).unwrap_err();
        assert_eq!(err, "no per-user config folder");
    }

    #[test]
    fn the_ir_list_is_complete_once_the_loader_is_in_not_once_the_rate_is() {
        // Activation installs the loader, then stores the rate; only the loader counts (C-10).
        let shared = Arc::new(SharedState::default());
        shared
            .sample_rate
            .store(48_000.0_f32.to_bits(), Ordering::Relaxed);
        let backend = PluginBackend::new(
            Arc::new(RustortionParams::default()),
            GuiContext::new(Arc::new(IdleHost)),
            shared.clone(),
        );
        assert_eq!(backend.sample_rate(), 48_000);
        assert!(!backend.ir_list_complete());

        let dir = ScratchDir::new("rl3h-empty-irs");
        let loader = IrLoader::new(dir.path(), 48_000).unwrap();
        *shared.ir_loader.lock().unwrap() = Some(Arc::new(loader));
        assert!(backend.ir_list_complete());
    }

    fn backend_over(shared: &Arc<SharedState>) -> PluginBackend {
        PluginBackend::new(
            Arc::new(RustortionParams::default()),
            GuiContext::new(Arc::new(IdleHost)),
            shared.clone(),
        )
    }

    /// Install a loader over `dir` at `rate`, as an activation does, and return it.
    fn install_loader(shared: &SharedState, dir: &ScratchDir, rate: usize) -> Arc<IrLoader> {
        let loader = Arc::new(IrLoader::new(dir.path(), rate).unwrap());
        *shared.ir_loader.lock().unwrap() = Some(loader.clone());
        loader
    }

    /// NAM-EMPTY-b (#404 M1): a Rescan Models pressed before the first activation that finds
    /// nothing leaves `NotScanned`, so the how-to block can show. The scan itself is not run
    /// here: it would read this machine's models folder into the process-wide registry.
    #[test]
    fn a_rescan_that_read_the_folder_counts_as_a_scan_for_this_editor_only() {
        let shared = Arc::new(SharedState::default());
        let backend = backend_over(&shared);
        // No test sets the process's flag (only the ignored bench does).
        let activated = crate::nam_scanned();
        assert_eq!(backend.nam_folder_read(), activated);
        assert_eq!(catalog_of(false, 0), NamCatalog::NotScanned);

        // A rescan that failed read nothing.
        let failed = backend.note_nam_rescan(Err("no folder".to_owned()));
        assert_eq!(failed, Err("no folder".to_owned()));
        assert_eq!(backend.nam_folder_read(), activated);

        assert_eq!(backend.note_nam_rescan(Ok(0)), Ok(0));
        assert!(backend.nam_folder_read());
        assert_eq!(catalog_of(backend.nam_folder_read(), 0), NamCatalog::Empty);
        // The editor's own read counts the process-wide registry, which another test may
        // fill: `Empty` or `Listed`, never `NotScanned`.
        assert_ne!(backend.nam_catalog(), NamCatalog::NotScanned);
        // The process's flag is activation's: the first activation must still scan.
        assert_eq!(crate::nam_scanned(), activated);
        assert_eq!(backend_over(&shared).nam_folder_read(), activated);
    }

    #[test]
    fn the_ir_folder_is_the_per_user_impulse_responses_folder() {
        let shared = Arc::new(SharedState::default());
        let dir = backend_over(&shared).ir_dir().expect("a folder");
        assert!(dir.ends_with("rustortion/impulse_responses"), "{dir:?}");
        assert_eq!(dir, crate::user_ir_dir());
    }

    #[test]
    fn a_rescan_before_the_loader_exists_is_an_error_and_the_list_stays_incomplete() {
        let shared = Arc::new(SharedState::default());
        // The rate alone is not enough: the loader is what a rescan scans with.
        shared
            .sample_rate
            .store(48_000.0_f32.to_bits(), Ordering::Relaxed);
        let backend = backend_over(&shared);
        assert!(backend.rescan_irs().is_err());
        assert!(!backend.ir_list_complete());
        assert!(shared.ir_loader().is_none());
        assert_eq!(
            backend.get_available_irs(),
            crate::factory::factory_ir_names()
        );
    }

    #[test]
    fn a_rescan_lists_a_new_user_ir_keeps_the_factory_irs_and_the_loaders_rate() {
        let shared = Arc::new(SharedState::default());
        // The host rate the editor reads differs from the loader's, which is the one kept.
        shared
            .sample_rate
            .store(48_000.0_f32.to_bits(), Ordering::Relaxed);
        let backend = backend_over(&shared);
        let dir = ScratchDir::new("rl4d2-rescan");
        std::fs::write(dir.path().join("old.wav"), "").unwrap();
        let first = install_loader(&shared, &dir, 44_100);
        let factory = crate::factory::factory_ir_names();
        assert!(!factory.is_empty());
        let before = backend.get_available_irs();
        assert_eq!(before.len(), factory.len() + 1);
        assert!(!before.contains(&"new.wav".to_owned()));

        std::fs::write(dir.path().join("new.wav"), "").unwrap();
        std::fs::remove_file(dir.path().join("old.wav")).unwrap();
        assert_eq!(backend.get_available_irs(), before, "no rescan yet");
        assert_eq!(backend.rescan_irs(), Ok(factory.len() + 1));

        let after = backend.get_available_irs();
        assert!(after.contains(&"new.wav".to_owned()), "{after:?}");
        assert!(!after.contains(&"old.wav".to_owned()), "{after:?}");
        for name in &factory {
            assert!(after.contains(name), "factory IR {name} was dropped");
        }
        assert!(backend.ir_list_complete());
        let loader = shared.ir_loader().expect("a loader");
        assert!(!Arc::ptr_eq(&loader, &first), "the loader was not replaced");
        assert_eq!(loader.sample_rate(), 44_100);
    }

    #[test]
    fn a_rescan_of_a_missing_folder_is_an_error_and_keeps_the_loader() {
        let shared = Arc::new(SharedState::default());
        let backend = backend_over(&shared);
        let dir = ScratchDir::new("rl4d2-missing");
        let folder = dir.path().join("impulse_responses");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("kept.wav"), "").unwrap();
        let loader = Arc::new(IrLoader::new(&folder, 48_000).unwrap());
        *shared.ir_loader.lock().unwrap() = Some(loader.clone());
        let before = backend.get_available_irs();

        std::fs::remove_dir_all(&folder).unwrap();
        let err = backend.rescan_irs().unwrap_err();
        assert!(err.contains("impulse_responses"), "{err}");
        assert!(err.contains("not found"), "{err}");
        assert!(!folder.exists(), "the rescan created the folder");
        assert!(Arc::ptr_eq(&shared.ir_loader().unwrap(), &loader));
        assert_eq!(backend.get_available_irs(), before);
    }

    #[test]
    fn a_rescanned_loader_only_replaces_the_loader_it_was_scanned_from() {
        let shared = SharedState::default();
        let dir = ScratchDir::new("rl4d2-swap");
        let fresh = || Arc::new(IrLoader::new(dir.path(), 48_000).unwrap());

        // No loader: nothing to replace.
        assert!(!shared.swap_ir_loader_if_current(&fresh(), fresh()));
        assert!(shared.ir_loader().is_none());

        let current = install_loader(&shared, &dir, 48_000);
        let rescanned = fresh();
        assert!(shared.swap_ir_loader_if_current(&current, rescanned.clone()));
        assert!(Arc::ptr_eq(&shared.ir_loader().unwrap(), &rescanned));

        // An activation stores its own loader between the scan and the swap: it stays.
        let activated = install_loader(&shared, &dir, 96_000);
        assert!(!shared.swap_ir_loader_if_current(&rescanned, fresh()));
        let held = shared.ir_loader().unwrap();
        assert!(Arc::ptr_eq(&held, &activated));
        assert_eq!(held.sample_rate(), 96_000);
    }
}
