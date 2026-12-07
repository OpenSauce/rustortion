use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::Result;
use crossbeam::channel::{Receiver, Sender, bounded};
use log::{debug, error};

use crate::amp::chain::AmplifierChain;
use crate::amp::stages::Stage;
use crate::audio::peak_meter::{PeakMeter, PeakMeterHandle};
use crate::audio::pitch_shifter::PitchShifter;
use crate::audio::recorder::Recorder;
use crate::audio::rt_drop::RtDropHandle;
use crate::audio::samplers::Samplers;
use crate::audio::stage_meters::StageMetersHandle;
use crate::ir::cabinet::IrCabinet;
use crate::ir::convolver::Convolver;
use crate::math::MulAdd;
use crate::metronome::Metronome;
use crate::tuner::Tuner;

/// Latency, in frames, that [`PitchShifter`] adds when installed.
///
/// It is a 2048-point STFT phase vocoder with a 75% overlap, so the group delay
/// is one full FFT frame. Measured, not assumed: an impulse fed through
/// `PitchShifter::new(0.0)` comes out with its energy centroid at sample 2048
/// (see the `pitch_shifter_latency_matches_constant` test), which is ~42.7 ms at
/// 48 kHz. Must be kept in step with `pitch_shifter::FFT_SIZE`; the test fails
/// if it drifts.
pub const PITCH_SHIFTER_LATENCY_FRAMES: usize = 2048;

/// Level, relative to the peak, at which a decaying tail is treated as over.
/// -60 dB is the usual RT60 convention.
const TAIL_FLOOR: f32 = 0.001;

/// Freeverb comb feedback is `room_size * SCALE_ROOM + OFFSET_ROOM`, and the
/// longest comb is `COMB_DELAYS[7]` frames at `REFERENCE_SAMPLE_RATE`. These
/// mirror the private constants in `amp::stages::reverb`; `reverb_tail_seconds`
/// is the only consumer and the `reverb_tail_*` tests pin the result, so a
/// drift in the reverb's tuning shows up as a test failure rather than silently
/// wrong tail reporting.
const REVERB_SCALE_ROOM: f32 = 0.28;
const REVERB_OFFSET_ROOM: f32 = 0.7;
const REVERB_LONGEST_COMB_SECONDS: f32 = 1617.0 / 44100.0;

/// Seconds a delay line keeps ringing after its input stops: the time for the
/// feedback path to decay to [`TAIL_FLOOR`]. Zero when the stage is inaudible
/// (no wet signal) or has no delay time; one repeat when there is no feedback.
fn delay_tail_seconds(delay_ms: f32, feedback: f32, mix: f32) -> f32 {
    if mix <= 0.0 || delay_ms <= 0.0 {
        return 0.0;
    }
    let feedback = feedback.clamp(0.0, 0.999);
    let repeats = if feedback <= 0.0 {
        1.0
    } else {
        TAIL_FLOOR.log(feedback)
    };
    delay_ms * 0.001 * repeats
}

/// Seconds a Freeverb tank keeps ringing: RT60 of its longest lowpass-feedback
/// comb. Damping only shortens this (it is a lowpass inside the feedback loop),
/// so ignoring it errs on the safe side.
fn reverb_tail_seconds(room_size: f32, mix: f32) -> f32 {
    if mix <= 0.0 {
        return 0.0;
    }
    let feedback = room_size
        .clamp(0.0, 1.0)
        .mul_add(REVERB_SCALE_ROOM, REVERB_OFFSET_ROOM);
    REVERB_LONGEST_COMB_SECONDS * TAIL_FLOOR.log(feedback)
}

/// Input/output trim range in dB (design SG-6).
pub const TRIM_MIN_DB: f32 = -30.0;
pub const TRIM_MAX_DB: f32 = 12.0;
/// The same range as linear gain, 10^(-30/20) and 10^(12/20): the one clamp both threads use.
pub const TRIM_MIN_LIN: f32 = 0.031_622_78;
pub const TRIM_MAX_LIN: f32 = 3.981_072;

/// Trim ramp length in host frames: 50 ms at 48 kHz (the engine is not told its rate).
const TRIM_RAMP_FRAMES: u32 = 2400;

/// A trim in dB as a clamped linear gain; `None` for NaN/±inf. Off the RT thread.
#[must_use]
pub fn trim_db_to_lin(db: f32) -> Option<f32> {
    db.is_finite()
        .then(|| crate::amp::stages::common::db_to_lin(db).clamp(TRIM_MIN_LIN, TRIM_MAX_LIN))
}

/// A trim in dB clamped to the range; NaN/±inf read as 0 dB.
#[must_use]
pub const fn clamp_trim_db(db: f32) -> f32 {
    if db.is_finite() {
        db.clamp(TRIM_MIN_DB, TRIM_MAX_DB)
    } else {
        0.0
    }
}

/// Smoothed gain: a linear ramp in amplitude over [`TRIM_RAMP_FRAMES`] after each retarget.
#[derive(Debug, Clone, Copy)]
struct GainRamp {
    /// Gain applied to the last frame.
    current: f32,
    start: f32,
    target: f32,
    step: f32,
    /// Frames into the ramp; the gain is `start + step * done`, so block splits cannot drift it.
    done: u32,
    remaining: u32,
}

impl GainRamp {
    const fn unity() -> Self {
        Self {
            current: 1.0,
            start: 1.0,
            target: 1.0,
            step: 0.0,
            done: 0,
            remaining: 0,
        }
    }

    const fn snap(&mut self, gain: f32) {
        self.current = gain;
        self.start = gain;
        self.target = gain;
        self.step = 0.0;
        self.done = 0;
        self.remaining = 0;
    }

    fn retarget(&mut self, gain: f32) {
        if gain == self.current {
            self.snap(gain);
            return;
        }
        self.start = self.current;
        self.target = gain;
        self.step = (gain - self.current) / TRIM_RAMP_FRAMES as f32;
        self.done = 0;
        self.remaining = TRIM_RAMP_FRAMES;
    }

    /// Multiply `buf` by the gain in place. Returns true if a sample overflowed and was zeroed.
    #[inline]
    fn apply(&mut self, buf: &mut [f32]) -> bool {
        if self.remaining == 0 && self.current == 1.0 {
            return false;
        }
        let entry = self.current;
        let ramp_len = (self.remaining as usize).min(buf.len());
        let (head, tail) = buf.split_at_mut(ramp_len);
        for s in head {
            self.done += 1;
            self.remaining -= 1;
            self.current = if self.remaining == 0 {
                self.target
            } else {
                self.step.madd(self.done as f32, self.start)
            };
            *s *= self.current;
        }
        if self.current != 1.0 {
            let g = self.current;
            for s in tail {
                *s *= g;
            }
        }
        // The input is finite, so only a gain above unity can overflow it.
        entry.max(self.current) > 1.0 && replace_nonfinite(buf)
    }
}

/// Replace every non-finite sample with silence; true if any were found.
#[inline]
fn replace_nonfinite(buf: &mut [f32]) -> bool {
    let mut seen = false;
    for s in buf.iter_mut() {
        if !s.is_finite() {
            *s = 0.0;
            seen = true;
        }
    }
    seen
}

/// How many messages were refused since a poller last saw `last_seen`, or `None` if
/// [`EngineHandle::rejected_messages`] has not moved. Wraps like the counter.
#[must_use]
pub const fn newly_rejected(last_seen: u32, now: u32) -> Option<u32> {
    match now.wrapping_sub(last_seen) {
        0 => None,
        delta => Some(delta),
    }
}

/// The warning both shells log, off the audio thread, when [`newly_rejected`] returns `count`.
#[must_use]
pub fn rejected_messages_warning(count: u32) -> String {
    format!("engine refused {count} message(s): a parameter or stage change it could not apply")
}

pub struct PreparedIr {
    pub name: String,
    /// Boxed so it can be swapped into the cabinet on the RT thread without
    /// reallocating, and so the whole `PreparedIr` (old convolver + name) can
    /// be retired off the RT thread in one piece.
    pub convolver: Box<Convolver>,
}

pub enum EngineMessage {
    SetAmpChain(Box<AmplifierChain>),
    SetInputFilters(Option<Box<dyn Stage>>, Option<Box<dyn Stage>>),
    SetParameter(usize, &'static str, f32),
    ReplaceStage(usize, Box<dyn Stage>),
    AddStage(usize, Box<dyn Stage>),
    RemoveStage(usize),
    SwapStages(usize, usize),
    /// Boxed off-RT so the engine can retire it without allocating.
    StartRecording(Box<Recorder>),
    StopRecording,
    SwapIrConvolver(Box<PreparedIr>),
    ClearIr,
    SetIrBypass(bool),
    SetIrGain(f32),
    SetTunerEnabled(bool),
    /// Carries a fully-constructed pitch shifter (built off the RT thread), or
    /// `None` to disable pitch shifting (the `0` semitones bypass case).
    SetPitchShift(Option<Box<PitchShifter>>),
    SetStageBypassed(usize, bool),
    SetSamplers(Box<Samplers>),
    /// Input trim as linear gain; non-finite is ignored, the rest clamped to the trim range.
    SetInputTrim(f32),
    /// Output trim as linear gain; same rule as [`EngineMessage::SetInputTrim`].
    SetOutputTrim(f32),
}

pub struct Engine {
    /// Amplifier chain, used for processing amp simulations on the input.
    chain: Box<AmplifierChain>,
    /// IR Cabinet processor
    ir_cabinet: Option<IrCabinet>,
    /// Channel for updating the amplifier chain.
    engine_receiver: Receiver<EngineMessage>,
    /// Handle for sending arbitrary objects off the RT thread for deallocation.
    rt_drop: RtDropHandle,
    /// Boxed so swapping samplers (sample-rate / buffer changes) on the RT
    /// thread exchanges pointers and retires the old box directly.
    samplers: Box<Samplers>,
    tuner: Option<Tuner>,
    recorder: Option<Box<Recorder>>,
    peak_meter: Option<PeakMeter>,
    /// Input level after the input trim, before the pitch shifter and the filters. Standalone only.
    input_meter: Option<PeakMeter>,
    /// After the tuner's tap, before the input meter. Unity (untouched) in the plugin.
    input_trim: GainRamp,
    /// The last gain, before the output meter and the recorder. Unity in the plugin.
    output_trim: GainRamp,
    metronome: Option<Metronome>,
    pitch_shifter: Option<Box<PitchShifter>>,
    input_highpass: Option<Box<dyn Stage>>,
    input_lowpass: Option<Box<dyn Stage>>,
    /// When true, skip tuner, peak meter, recorder, and metronome processing.
    lightweight: bool,
    /// Cached output of [`Engine::recompute_tail`], refreshed whenever a
    /// message that could change the chain, the IR, or a stage parameter is
    /// handled — so the audio thread only ever reads a `f32` field.
    tail_seconds: f32,
    /// Set once, with the triggering block length, when the oversampling FIFO
    /// engages. Drained by [`Engine::take_fifo_engaged_event`] so the caller can
    /// report it off the audio thread.
    fifo_engaged_event: Option<usize>,
    /// Set once, with the block length, on the first block that took the
    /// zero-latency fast path. Drained by [`Engine::take_fast_path_event`].
    fast_path_event: Option<usize>,
    /// Latch for `fast_path_event`, so it is recorded once and not once per
    /// block if the event goes unread.
    fast_path_reported: bool,
    /// Set when a non-finite sample was replaced: at the input, after either trim
    /// (an overflow at +12 dB), after the chain (incl. before each downsample) or on the master bus.
    /// Sticky until read via [`Engine::take_nonfinite_seen`]; the RT thread
    /// only ever sets a `bool` here, reporting happens off the audio thread.
    nonfinite_seen: bool,
    /// Messages refused on the audio thread (bad parameter, missing stage). Counted
    /// rather than logged: a log record formats and writes to stderr on the RT thread.
    rejected_messages: Arc<AtomicU32>,
    /// Per-position stage readings, published once per block; cleared on every structural edit.
    stage_meters: StageMetersHandle,
}

#[derive(Clone)]
pub struct EngineHandle {
    engine_sender: Sender<EngineMessage>,
    rejected_messages: Arc<AtomicU32>,
}

impl Engine {
    pub fn new(
        tuner: Tuner,
        samplers: Samplers,
        ir_cabinet: Option<IrCabinet>,
        peak_meter: PeakMeter,
        metronome: Metronome,
        rt_drop: RtDropHandle,
    ) -> Result<(Self, EngineHandle)> {
        let (engine_sender, engine_receiver) = bounded::<EngineMessage>(128);
        let rejected_messages = Arc::new(AtomicU32::new(0));
        let (input_meter, _) = peak_meter.new_like();

        let mut engine = Self {
            chain: Box::new(AmplifierChain::new()),
            ir_cabinet,
            engine_receiver,
            rt_drop,
            samplers: Box::new(samplers),
            tuner: Some(tuner),
            recorder: None,
            peak_meter: Some(peak_meter),
            input_meter: Some(input_meter),
            input_trim: GainRamp::unity(),
            output_trim: GainRamp::unity(),
            metronome: Some(metronome),
            pitch_shifter: None,
            input_highpass: None,
            input_lowpass: None,
            lightweight: false,
            tail_seconds: 0.0,
            fifo_engaged_event: None,
            fast_path_event: None,
            fast_path_reported: false,
            nonfinite_seen: false,
            rejected_messages: Arc::clone(&rejected_messages),
            stage_meters: StageMetersHandle::new(),
        };
        engine.recompute_tail();

        Ok((
            engine,
            EngineHandle {
                engine_sender,
                rejected_messages,
            },
        ))
    }

    /// Create an engine for plugin use (no JACK, no recorder, no file I/O).
    /// Returns `(Engine, EngineHandle, RtDropReceiver)`.
    /// The caller should spawn a thread to run `rt_drop_rx.run()`.
    pub fn new_for_plugin(
        sample_rate: usize,
        max_buffer_size: usize,
        ir_cabinet: Option<IrCabinet>,
        oversample_factor: f64,
    ) -> Result<(Self, EngineHandle, crate::audio::rt_drop::RtDropReceiver)> {
        // Plugin hosts hand out blocks of any length up to `max_buffer_size`
        // (short blocks happen at loop boundaries, transport start, and during
        // offline bounce), so the samplers must tolerate that.
        let samplers =
            Samplers::new_variable_block(max_buffer_size, oversample_factor, sample_rate)?;
        let (rt_drop_handle, rt_drop_rx) = RtDropHandle::new();
        let (engine_sender, engine_receiver) = bounded::<EngineMessage>(128);
        let rejected_messages = Arc::new(AtomicU32::new(0));

        let mut engine = Self {
            chain: Box::new(AmplifierChain::new()),
            ir_cabinet,
            engine_receiver,
            rt_drop: rt_drop_handle,
            samplers: Box::new(samplers),
            tuner: None,
            recorder: None,
            peak_meter: None,
            input_meter: None,
            input_trim: GainRamp::unity(),
            output_trim: GainRamp::unity(),
            metronome: None,
            pitch_shifter: None,
            input_highpass: None,
            input_lowpass: None,
            lightweight: true,
            tail_seconds: 0.0,
            fifo_engaged_event: None,
            fast_path_event: None,
            fast_path_reported: false,
            nonfinite_seen: false,
            rejected_messages: Arc::clone(&rejected_messages),
            stage_meters: StageMetersHandle::new(),
        };
        engine.recompute_tail();

        let handle = EngineHandle {
            engine_sender,
            rejected_messages,
        };
        Ok((engine, handle, rt_drop_rx))
    }

    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<()> {
        if input.len() != output.len() {
            return Err(anyhow::anyhow!(
                "input and output buffer size mismatch: input {}, output {}",
                input.len(),
                output.len()
            ));
        }

        self.handle_messages();

        // Work in the output buffer to avoid allocation; skip the copy when
        // input and output alias (same base pointer).
        if !std::ptr::eq(input.as_ptr(), output.as_ptr()) {
            output.copy_from_slice(input);
        }
        // A bad host/driver sample must never reach a meter, the tuner, a filter or a stage.
        self.nonfinite_seen |= replace_nonfinite(output);

        // The tuner taps the untrimmed input, so a low input trim cannot make it deaf.
        let tuner_on = self.tuner.as_ref().is_some_and(Tuner::is_enabled);
        if tuner_on && let Some(ref mut tuner) = self.tuner {
            tuner.process(output);
        }

        self.nonfinite_seen |= self.input_trim.apply(output);

        // Before the tuner's early return, so the input keeps metering while the tuner mutes.
        if let Some(ref mut input_meter) = self.input_meter {
            input_meter.process(output);
        }

        if tuner_on {
            output.fill(0.0);
            return Ok(());
        }

        // First, on the clean DI at the host rate: the filters, amp and cab all
        // see the shifted signal, like a guitar really tuned down or up.
        if let Some(ref mut shifter) = self.pitch_shifter {
            shifter.process_block(output);
        }

        self.apply_input_filters(output);

        if self.samplers.get_oversample_factor() == 1.0 {
            self.process_without_upsampling(output)?;
        } else {
            self.process_with_upsampling(output)?;
        }
        // Once per block, whatever the oversampling did: each stage kept its own window.
        self.chain
            .take_meters(|i, m| self.stage_meters.publish(i, m));
        // Catches a NaN made in the chain before the cab spreads it over a whole IR length.
        self.guard_nonfinite(output);

        if let Some(ref mut cab) = self.ir_cabinet {
            cab.process_block(output);
        }

        self.guard_nonfinite(output);

        self.nonfinite_seen |= self.output_trim.apply(output);

        if let Some(ref mut peak_meter) = self.peak_meter {
            peak_meter.process(output);
        }

        if !self.lightweight
            && let Some(recorder) = self.recorder.as_mut()
        {
            recorder.record_block(output);
        }

        Ok(())
    }

    /// Drop every sample of audio still in flight anywhere in the signal path,
    /// without changing a single setting.
    ///
    /// This is what a plugin host's transport locate/seek maps onto (nih-plug's
    /// `Plugin::reset`, which it documents as callable "at any other time from
    /// the audio thread"). Without it, a seek leaves the delay lines, reverb
    /// tanks, filter memory, oversampling FIFO, pitch-shifter STFT buffers and
    /// IR tail full of the audio from wherever the playhead used to be, and you
    /// hear bar 32 over bar 1.
    ///
    /// Covers, in signal order: the pitch shifter, the input filters, the
    /// oversampling resamplers and their FIFO, every stage in the amp chain
    /// (bypassed ones included), and the IR cabinet.
    ///
    /// # Real-time contract
    ///
    /// Runs on the audio thread and is allocation-free, lock-free and I/O-free
    /// throughout — everything below zeroes buffers in place. It is emphatically
    /// **not** the engine-rebuild path (`SetAmpChain` and friends), which
    /// allocates. `tests/no_alloc.rs::reset` enforces this.
    ///
    /// The output and input meters drop their held peak and read silence (-100 dB).
    /// A trim still ramping lands on its target at once (the setting does not change).
    ///
    /// Deliberately left alone: the reported latency (nothing here changes it,
    /// and the audio thread cannot re-report it anyway); the tuner, metronome
    /// and recorder, none of which feed the processed signal path;
    /// and the diagnostic latches (`nonfinite_seen` and the one-shot event
    /// fields), which describe the session rather than the audio.
    pub fn reset(&mut self) {
        self.reset_signal_path();
        self.input_trim.snap(self.input_trim.target);
        self.output_trim.snap(self.output_trim.target);

        if let Some(ref mut meter) = self.peak_meter {
            meter.reset();
        }
        if let Some(ref mut meter) = self.input_meter {
            meter.reset();
        }
        self.stage_meters.clear();
    }

    /// [`Engine::reset`] minus the meters: NaN recovery must not blank a reading
    /// the input meter took earlier in the same block.
    fn reset_signal_path(&mut self) {
        if let Some(ref mut shifter) = self.pitch_shifter {
            shifter.reset();
        }
        if let Some(ref mut hp) = self.input_highpass {
            hp.reset();
        }
        if let Some(ref mut lp) = self.input_lowpass {
            lp.reset();
        }

        self.samplers.reset();
        self.chain.reset();

        if let Some(ref mut cab) = self.ir_cabinet {
            cab.reset();
        }
    }

    /// Readout of the input level after the input trim (the tuner taps before it).
    /// `None` for the plugin engine, which meters in its own `process()`.
    pub fn input_meter_handle(&self) -> Option<PeakMeterHandle> {
        self.input_meter.as_ref().map(PeakMeter::handle)
    }

    /// The stage meter slots this engine publishes into (standalone: take before the engine moves).
    pub fn stage_meters_handle(&self) -> StageMetersHandle {
        self.stage_meters.clone()
    }

    /// Publish into `meters` from now on, cleared first. Off the audio thread only.
    pub fn attach_stage_meters(&mut self, meters: StageMetersHandle) {
        meters.clear();
        self.stage_meters = meters;
    }

    /// Safety net, run after the chain and on the master bus: replace any
    /// non-finite sample with silence and, if there was one, reset the signal path.
    ///
    /// The input is sanitised on entry, so a NaN here was made inside the signal
    /// path (delay/reverb/EQ feedback at extreme settings) and is wedged in that
    /// stage's state; without the reset every later block is NaN, then silence.
    /// The flag lets a non-RT context report it; nothing here allocates or logs.
    fn guard_nonfinite(&mut self, output: &mut [f32]) {
        if replace_nonfinite(output) {
            self.recover_from_nonfinite();
        }
    }

    /// Flag the event and flush the NaN out of every stage's state.
    fn recover_from_nonfinite(&mut self) {
        self.nonfinite_seen = true;
        self.reset_signal_path();
    }

    /// The fixed number of frames the oversampling resamplers work in. Host
    /// blocks that are an exact multiple of this take the zero-latency path.
    pub fn resampler_chunk_frames(&self) -> usize {
        self.samplers.chunk_frames()
    }

    /// Whether the oversampling FIFO has engaged. False means every block so
    /// far took the zero-latency fast path.
    pub fn fifo_engaged(&self) -> bool {
        self.samplers.fifo_engaged()
    }

    /// Engage the oversampling FIFO before any block; allocation-free and idempotent.
    pub fn engage_fifo(&mut self) {
        self.samplers.engage_fifo();
    }

    /// Set both trims at once, no ramp: for start-up, before the first block. Non-finite keeps the old value.
    pub fn set_trims_db(&mut self, input_db: f32, output_db: f32) {
        if let Some(g) = trim_db_to_lin(input_db) {
            self.input_trim.snap(g);
        }
        if let Some(g) = trim_db_to_lin(output_db) {
            self.output_trim.snap(g);
        }
    }

    /// The `(input, output)` trim targets as linear gain.
    pub const fn trim_gains(&self) -> (f32, f32) {
        (self.input_trim.target, self.output_trim.target)
    }

    /// Oversampling factor of the samplers currently installed (not of any queued swap).
    pub fn oversample_factor(&self) -> f64 {
        self.samplers.get_oversample_factor()
    }

    /// Read and clear the "oversampling FIFO just engaged" event, yielding the
    /// block length that triggered it. Fires at most once per activation
    /// (engagement is sticky). Returning the number instead of logging keeps
    /// all formatting off the audio thread.
    pub const fn take_fifo_engaged_event(&mut self) -> Option<usize> {
        self.fifo_engaged_event.take()
    }

    /// Read and clear the "first block took the fast path" event, yielding that
    /// block's length. Fires at most once per activation, so a session that
    /// never engages the FIFO still leaves evidence that the fast path was
    /// taken.
    pub const fn take_fast_path_event(&mut self) -> Option<usize> {
        self.fast_path_event.take()
    }

    /// Same counter as [`EngineHandle::rejected_messages`]; an atomic load, safe on the audio thread.
    pub fn rejected_messages(&self) -> u32 {
        self.rejected_messages.load(Ordering::Relaxed)
    }

    /// RT-safe: one relaxed atomic add, no formatting or I/O.
    fn reject_message(&self) {
        self.rejected_messages.fetch_add(1, Ordering::Relaxed);
    }

    /// Read and clear the non-finite flag set by the input and signal-path guards.
    /// Cheap enough to call from the audio thread; the caller is expected to do
    /// the actual reporting elsewhere.
    pub const fn take_nonfinite_seen(&mut self) -> bool {
        let seen = self.nonfinite_seen;
        self.nonfinite_seen = false;
        seen
    }

    /// How long, in seconds, the engine keeps producing sound after its input
    /// goes silent — the "tail" a plugin host needs in order to not cut off the
    /// last note when the transport stops.
    ///
    /// This is a cached value, recomputed only when a message that could change
    /// the chain, a stage parameter, or the IR is handled, so reading it on the
    /// audio thread is a field load. `0.0` means nothing in the current chain
    /// rings, and the host is free to idle the plugin entirely.
    pub const fn tail_seconds(&self) -> f32 {
        self.tail_seconds
    }

    /// Recompute [`Engine::tail_seconds`] from what is *actually* in the chain
    /// right now: the max over the active tail sources.
    ///
    /// Deliberately not derived from the IR alone — presets frequently run with
    /// no cab loaded, and a chain with no IR can still ring for seconds via the
    /// delay or reverb, while a clean chain with neither rings not at all.
    ///
    /// Stages are identified by the parameters they expose (`delay_time` is
    /// unique to the delay stage, `room_size` to the reverb), since `dyn Stage`
    /// carries no type tag and the chain exposes no iterator. `get_parameter`
    /// returns `None` only for an out-of-range index, which is what ends the
    /// scan. Nothing here allocates, locks, or does I/O, but it is off the
    /// per-block path regardless.
    fn recompute_tail(&mut self) {
        let mut tail: f32 = 0.0;

        // The cab only rings while an IR is actually loaded and audible. Its
        // contribution is bounded by the truncation limit rather than the real
        // IR length, which the cabinet does not expose — the difference is tens
        // of milliseconds against delay/reverb tails measured in seconds.
        if self
            .ir_cabinet
            .as_ref()
            .is_some_and(|cab| cab.has_ir() && !cab.is_bypassed())
        {
            #[allow(clippy::cast_precision_loss)]
            let ir_seconds = crate::ir::cabinet::DEFAULT_MAX_IR_MS as f32 * 0.001;
            tail = tail.max(ir_seconds);
        }

        let mut idx = 0;
        while let Some(delay_time) = self.chain.get_parameter(idx, "delay_time") {
            if let Ok(delay_ms) = delay_time {
                let feedback = self.stage_param(idx, "feedback", 0.0);
                let mix = self.stage_param(idx, "mix", 1.0);
                tail = tail.max(delay_tail_seconds(delay_ms, feedback, mix));
            } else if let Some(Ok(room_size)) = self.chain.get_parameter(idx, "room_size") {
                let mix = self.stage_param(idx, "mix", 1.0);
                tail = tail.max(reverb_tail_seconds(room_size, mix));
            }
            idx += 1;
        }

        self.tail_seconds = tail;
    }

    /// Read one parameter off a stage, falling back to `default` when the stage
    /// does not have it.
    fn stage_param(&self, idx: usize, name: &str, default: f32) -> f32 {
        self.chain
            .get_parameter(idx, name)
            .and_then(Result::ok)
            .unwrap_or(default)
    }

    /// Latency in frames the engine currently adds, at the host sample rate.
    ///
    /// Sum of the oversampling path (resampler group delay + variable-block
    /// FIFO pre-fill, both zero at 1x) and the pitch shifter's STFT delay
    /// (zero when no shifter is installed, which is the `0 semitones` case).
    /// Changes when the user changes oversampling or pitch shift, so callers
    /// must re-read it and re-report to the host.
    pub fn latency_frames(&self) -> usize {
        self.samplers.latency_frames()
            + self
                .pitch_shifter
                .as_ref()
                .map_or(0, |_| PITCH_SHIFTER_LATENCY_FRAMES)
    }

    fn apply_input_filters(&mut self, buf: &mut [f32]) {
        if let Some(ref mut hp) = self.input_highpass {
            for s in buf.iter_mut() {
                *s = hp.process(*s);
            }
        }
        if let Some(ref mut lp) = self.input_lowpass {
            for s in buf.iter_mut() {
                *s = lp.process(*s);
            }
        }
    }

    fn process_without_upsampling(&mut self, output: &mut [f32]) -> Result<()> {
        self.chain.as_mut().process_block(output);

        Ok(())
    }

    fn process_with_upsampling(&mut self, output: &mut [f32]) -> Result<()> {
        if self.samplers.is_variable_block() {
            return self.process_variable_block(output);
        }

        self.samplers.copy_input(output)?;

        let upsampled = self.samplers.upsample()?;

        self.chain.as_mut().process_block(upsampled);
        // Before the downsampler: rubato's FFT path panics on a NaN.
        let bad = replace_nonfinite(upsampled);

        let downsampled = self.samplers.downsample()?;

        output[..downsampled.len()].copy_from_slice(downsampled);

        if bad {
            self.recover_from_nonfinite();
        }
        Ok(())
    }

    /// Oversampled processing for a host that may vary its block size.
    ///
    /// Two modes, and the cheap one is the default. While the FIFO is
    /// disengaged, a block whose length is an exact multiple of the resampler
    /// chunk is run straight through as `len / chunk` back-to-back chunks: no
    /// queueing, no prefill, and the only latency is the resamplers' own group
    /// delay. Every standard DAW buffer size (64 … 2048) is a multiple of the
    /// 64-frame chunk, so a fixed-block session stays here forever.
    ///
    /// Anything else — a short final block, a ragged length, an odd
    /// `max_buffer_size` — engages the FIFO permanently and takes the buffered
    /// path from then on. The switch costs one re-reported latency figure and a
    /// one-time discontinuity as the prefill silence is inserted.
    fn process_variable_block(&mut self, output: &mut [f32]) -> Result<()> {
        // A zero-length block is a no-op, not a ragged one. Falling through
        // would engage the FIFO permanently — and its prefill latency — for a
        // block that carries no audio at all.
        if output.is_empty() {
            return Ok(());
        }

        let chunk = self.samplers.chunk_frames();
        // Non-finite chain output is zeroed before each downsample (rubato's FFT
        // path panics on NaN); the engine is reset once the block is served.
        let mut bad = false;

        if !self.samplers.fifo_engaged() {
            if output.len().is_multiple_of(chunk) {
                for offset in (0..output.len()).step_by(chunk) {
                    self.samplers.copy_input(&output[offset..offset + chunk])?;
                    let upsampled = self.samplers.upsample()?;
                    self.chain.as_mut().process_block(upsampled);
                    bad |= replace_nonfinite(upsampled);
                    let downsampled = self.samplers.downsample()?;
                    if downsampled.len() != chunk {
                        return Err(anyhow::anyhow!(
                            "downsampler produced {} frames, expected {chunk}",
                            downsampled.len()
                        ));
                    }
                    output[offset..offset + chunk].copy_from_slice(downsampled);
                }
                if !self.fast_path_reported {
                    self.fast_path_reported = true;
                    self.fast_path_event = Some(output.len());
                }
                if bad {
                    self.recover_from_nonfinite();
                }
                return Ok(());
            }

            self.samplers.engage_fifo();
            self.fifo_engaged_event = Some(output.len());
        }

        // Queue the block, run whole chunks through up -> chain -> down, and
        // serve this block from the output FIFO (see `samplers::BlockFifo`).
        self.samplers.fifo_push_input(output);
        while self.samplers.fifo_load_chunk() {
            let upsampled = self.samplers.upsample()?;
            self.chain.as_mut().process_block(upsampled);
            bad |= replace_nonfinite(upsampled);
            self.samplers.downsample_into_fifo()?;
        }
        self.samplers.fifo_pop_output(output);

        if bad {
            self.recover_from_nonfinite();
        }
        Ok(())
    }

    //need to process metronome separately
    pub fn process_metronome(&mut self, output: &mut [f32]) -> bool {
        if let Some(ref mut metronome) = self.metronome
            && metronome.is_enabled()
        {
            metronome.process_block(output);
            return true;
        }

        false
    }
    pub fn update_buffer_size(&mut self, new_size: usize) -> Result<()> {
        self.samplers.resize_buffers(new_size)
    }

    pub fn handle_messages(&mut self) {
        let mut handled_any = false;
        while let Ok(message) = self.engine_receiver.try_recv() {
            handled_any = true;
            match message {
                EngineMessage::SetAmpChain(new_chain) => {
                    self.stage_meters.clear();
                    let old = std::mem::replace(&mut self.chain, new_chain);
                    self.rt_drop.retire(old);
                }
                EngineMessage::SetParameter(idx, name, value) => {
                    if !matches!(self.chain.set_parameter(idx, name, value), Some(Ok(()))) {
                        self.reject_message();
                    }
                }
                EngineMessage::ReplaceStage(idx, new_stage) => {
                    // Structural edits clear the slots, applied or refused (a refusal is rare).
                    self.stage_meters.clear();
                    // Either way a box leaves the chain; retire it so nothing frees here.
                    match self.chain.replace_stage(idx, new_stage) {
                        Ok(old) => self.rt_drop.retire(old),
                        Err(rejected) => {
                            self.rt_drop.retire(rejected);
                            self.reject_message();
                        }
                    }
                }
                EngineMessage::AddStage(idx, stage) => {
                    self.stage_meters.clear();
                    if let Some(rejected) = self.chain.insert_stage(idx, stage) {
                        // Chain is at its reserved capacity. Retire the rejected
                        // stage off the RT thread rather than dropping (freeing)
                        // it here. The UI caps stage count, so this is a backstop.
                        self.rt_drop.retire(rejected);
                        self.reject_message();
                    }
                }
                EngineMessage::RemoveStage(idx) => {
                    self.stage_meters.clear();
                    if let Some(old) = self.chain.remove_stage(idx) {
                        self.rt_drop.retire(old);
                    } else {
                        self.reject_message();
                    }
                }
                EngineMessage::SwapStages(a, b) => {
                    self.stage_meters.clear();
                    self.chain.swap_stages(a, b);
                }
                EngineMessage::SetStageBypassed(idx, bypassed) => {
                    if !self.chain.set_bypassed(idx, bypassed) {
                        self.reject_message();
                    }
                }
                EngineMessage::SetInputFilters(hp, lp) => {
                    // Retire the previous filters off the RT thread instead of
                    // dropping them here on direct assignment.
                    if let Some(old) = std::mem::replace(&mut self.input_highpass, hp) {
                        self.rt_drop.retire(old);
                    }
                    if let Some(old) = std::mem::replace(&mut self.input_lowpass, lp) {
                        self.rt_drop.retire(old);
                    }
                }
                EngineMessage::SwapIrConvolver(mut prepared) => {
                    if let Some(ref mut cab) = self.ir_cabinet {
                        // Swap the new convolver in; `prepared` is left holding
                        // the old convolver. Retire the whole `PreparedIr` (old
                        // convolver + name `String`) off the RT thread so
                        // nothing deallocates here.
                        cab.swap_convolver(&mut prepared.convolver);
                    }
                    self.rt_drop.retire(prepared);
                }
                EngineMessage::ClearIr => {
                    if let Some(ref mut cab) = self.ir_cabinet {
                        cab.clear_convolver();
                    }
                }
                EngineMessage::SetIrBypass(bypass) => {
                    if let Some(ref mut cab) = self.ir_cabinet {
                        cab.set_bypass(bypass);
                    }
                }
                EngineMessage::SetIrGain(gain) => {
                    if let Some(ref mut cab) = self.ir_cabinet {
                        cab.set_gain(gain);
                    }
                }
                EngineMessage::SetTunerEnabled(enabled) => {
                    if let Some(ref mut tuner) = self.tuner {
                        tuner.set_enabled(enabled);
                    }
                }
                EngineMessage::StartRecording(recorder) => {
                    self.handle_start_recording(recorder);
                }
                EngineMessage::StopRecording => {
                    self.handle_stop_recording();
                }
                EngineMessage::SetPitchShift(shifter) => {
                    self.handle_pitch_shift(shifter);
                }
                EngineMessage::SetSamplers(new_samplers) => {
                    let old = std::mem::replace(&mut self.samplers, new_samplers);
                    self.rt_drop.retire(old);
                }
                // Like `SetIrGain`: a bad value keeps the old gain and is not counted as refused.
                EngineMessage::SetInputTrim(gain) => {
                    if gain.is_finite() {
                        self.input_trim
                            .retarget(gain.clamp(TRIM_MIN_LIN, TRIM_MAX_LIN));
                    }
                }
                EngineMessage::SetOutputTrim(gain) => {
                    if gain.is_finite() {
                        self.output_trim
                            .retarget(gain.clamp(TRIM_MIN_LIN, TRIM_MAX_LIN));
                    }
                }
            }
        }

        // Every mutation of the chain, its parameters, and the IR arrives as a
        // message, so this is the one place the reported tail can go stale.
        // Messages are rare (user edits), blocks are not — hence recompute here
        // and cache, rather than scanning the chain every block.
        if handled_any {
            self.recompute_tail();
        }
    }

    fn handle_start_recording(&mut self, mut recorder: Box<Recorder>) {
        if self.recorder.is_some() {
            // Finalise its (empty) file and free it off the RT thread.
            recorder.end_stream();
            self.rt_drop.retire(recorder);
            return;
        }

        self.recorder = Some(recorder);
    }

    fn handle_stop_recording(&mut self) {
        let Some(mut recorder) = self.recorder.take() else {
            return;
        };

        // End the stream here, not in a `Drop` on the drop thread, so the writer
        // still finalises the WAV if `retire` has to leak the box.
        recorder.end_stream();
        self.rt_drop.retire(recorder);
    }

    fn handle_pitch_shift(&mut self, shifter: Option<Box<PitchShifter>>) {
        // The shifter (if any) is constructed off the RT thread in
        // `EngineHandle::set_pitch_shift`; here we just swap it in and retire
        // the previous one off the RT thread.
        let old = std::mem::replace(&mut self.pitch_shifter, shifter);
        if let Some(old) = old {
            self.rt_drop.retire(old);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(recorder) = self.recorder.take() {
            debug!("Finalizing recorder on processor drop");
            if let Err(e) = recorder.stop() {
                error!("Failed to stop recorder: {e}");
            }
        }
    }
}

impl EngineHandle {
    /// How many messages the engine has refused since it was built (wraps at `u32::MAX`):
    /// an out-of-range or non-finite parameter, or a stage index that does not exist.
    pub fn rejected_messages(&self) -> u32 {
        self.rejected_messages.load(Ordering::Relaxed)
    }

    pub fn send(&self, message: EngineMessage) {
        self.engine_sender.try_send(message).unwrap_or_else(|e| {
            error!("Failed to send engine message: {e}");
        });
    }

    pub fn swap_ir_convolver(&self, prepared: PreparedIr) {
        let update = EngineMessage::SwapIrConvolver(Box::new(prepared));
        self.send(update);
    }

    pub fn clear_ir(&self) {
        self.send(EngineMessage::ClearIr);
    }

    pub fn set_ir_bypass(&self, bypass: bool) {
        let update = EngineMessage::SetIrBypass(bypass);
        self.send(update);
    }

    pub fn set_ir_gain(&self, gain: f32) {
        let update = EngineMessage::SetIrGain(gain);
        self.send(update);
    }

    pub fn set_tuner_enabled(&self, enabled: bool) {
        let update = EngineMessage::SetTunerEnabled(enabled);
        self.send(update);
    }

    pub fn set_parameter(&self, stage_idx: usize, name: &'static str, value: f32) {
        self.send(EngineMessage::SetParameter(stage_idx, name, value));
    }

    pub fn replace_stage(&self, idx: usize, stage: Box<dyn Stage>) {
        self.send(EngineMessage::ReplaceStage(idx, stage));
    }

    pub fn add_stage(&self, idx: usize, stage: Box<dyn Stage>) {
        self.send(EngineMessage::AddStage(idx, stage));
    }

    pub fn remove_stage(&self, idx: usize) {
        self.send(EngineMessage::RemoveStage(idx));
    }

    pub fn swap_stages(&self, a: usize, b: usize) {
        self.send(EngineMessage::SwapStages(a, b));
    }

    pub fn set_amp_chain(&self, new_chain: AmplifierChain) {
        let update = EngineMessage::SetAmpChain(Box::new(new_chain));
        self.send(update);
    }

    pub fn set_pitch_shift(&self, semitones: i32) {
        // Construct the pitch shifter here (GUI thread) so the RT thread never
        // allocates its FFT plans / scratch buffers. `0` semitones == bypass.
        let shifter = if semitones == 0 {
            None
        } else {
            Some(Box::new(PitchShifter::new(semitones as f32)))
        };
        self.send(EngineMessage::SetPitchShift(shifter));
    }

    pub fn set_stage_bypassed(&self, idx: usize, bypassed: bool) {
        self.send(EngineMessage::SetStageBypassed(idx, bypassed));
    }

    pub fn set_input_filters(&self, hp: Option<Box<dyn Stage>>, lp: Option<Box<dyn Stage>>) {
        let update = EngineMessage::SetInputFilters(hp, lp);
        self.send(update);
    }

    pub fn start_recording(
        &self,
        sample_rate: usize,
        output_dir: &str,
        max_block_samples: usize,
    ) -> Result<()> {
        let recorder = Box::new(Recorder::new(
            sample_rate as u32,
            output_dir,
            max_block_samples,
        )?);

        let update = EngineMessage::StartRecording(recorder);
        self.send(update);

        Ok(())
    }

    pub fn stop_recording(&self) {
        let update = EngineMessage::StopRecording;
        self.send(update);
    }

    pub fn set_samplers(&self, samplers: Samplers) {
        self.send(EngineMessage::SetSamplers(Box::new(samplers)));
    }

    /// Ramp the input trim to `db`, clamped to the trim range; NaN/±inf is dropped here.
    pub fn set_input_trim_db(&self, db: f32) {
        if let Some(gain) = trim_db_to_lin(db) {
            self.send(EngineMessage::SetInputTrim(gain));
        }
    }

    /// Ramp the output trim to `db`, clamped to the trim range; NaN/±inf is dropped here.
    pub fn set_output_trim_db(&self, db: f32) {
        if let Some(gain) = trim_db_to_lin(db) {
            self.send(EngineMessage::SetOutputTrim(gain));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::amp::stages::level::LevelStage;

    const SR: usize = 48_000;
    const BLOCK: usize = 128;
    /// Linear amplitude of a -6 dBFS sine: 10^(-6/20).
    const MINUS_6_DBFS: f32 = 0.501_187_2;

    /// 1 kHz at 48 kHz: sample 12 lands exactly on the crest, so the block peak is the amplitude.
    fn sine_block(amplitude: f32) -> Vec<f32> {
        (0..BLOCK)
            .map(|n| amplitude * (std::f32::consts::TAU * 1000.0 * n as f32 / SR as f32).sin())
            .collect()
    }

    fn standalone_engine() -> (Engine, EngineHandle, PeakMeterHandle) {
        let (tuner, _) = Tuner::new(SR);
        let (peak_meter, output_meter) = PeakMeter::new(SR);
        let samplers = Samplers::new(BLOCK, 1.0, SR).unwrap();
        let metronome = Metronome::new(120.0, SR);
        let (engine, handle) = Engine::new(
            tuner,
            samplers,
            None,
            peak_meter,
            metronome,
            RtDropHandle::new().0,
        )
        .unwrap();
        (engine, handle, output_meter)
    }

    fn assert_db(actual: f32, expected: f32, what: &str) {
        assert!(
            (actual - expected).abs() < 0.05,
            "{what}: expected {expected} dB, got {actual} dB"
        );
    }

    #[test]
    fn input_meter_reads_the_input_not_the_chain_output() {
        let (mut engine, handle, output_meter) = standalone_engine();
        let input_meter = engine
            .input_meter_handle()
            .expect("standalone has an input meter");
        handle.add_stage(0, Box::new(LevelStage::new(0.5)));

        let input = sine_block(MINUS_6_DBFS);
        let mut output = vec![0.0; BLOCK];
        engine.process(&input, &mut output).unwrap();

        assert_db(input_meter.get_info().peak_db, -6.0, "input meter");
        // Gain 0.5 (-6.02 dB) after the input: the output meter proves the chain ran.
        assert_db(output_meter.get_info().peak_db, -12.02, "output meter");
    }

    #[test]
    fn input_meter_keeps_measuring_while_the_tuner_mutes() {
        let (mut engine, handle, _) = standalone_engine();
        let input_meter = engine.input_meter_handle().unwrap();
        handle.set_tuner_enabled(true);

        let input = sine_block(MINUS_6_DBFS);
        let mut output = vec![1.0; BLOCK];
        engine.process(&input, &mut output).unwrap();

        assert!(output.iter().all(|&s| s == 0.0), "tuner mutes the output");
        assert_db(
            input_meter.get_info().peak_db,
            -6.0,
            "input meter, tuner on",
        );
    }

    #[test]
    fn input_meter_ignores_nonfinite_input_samples() {
        let (mut engine, _, _) = standalone_engine();
        let input_meter = engine.input_meter_handle().unwrap();

        let mut input = vec![0.5; BLOCK];
        input[3] = f32::NAN;
        input[7] = f32::INFINITY;
        input[9] = f32::NEG_INFINITY;
        let mut output = vec![0.0; BLOCK];
        engine.process(&input, &mut output).unwrap();

        // 20 * log10(0.5)
        assert_db(input_meter.get_info().peak_db, -6.0206, "input meter");
        assert!(!input_meter.get_info().is_clipping);
    }

    #[test]
    fn engine_reset_silences_both_meters() {
        let (mut engine, _, output_meter) = standalone_engine();
        let input_meter = engine.input_meter_handle().unwrap();
        let input = sine_block(MINUS_6_DBFS);
        let mut output = vec![0.0; BLOCK];
        engine.process(&input, &mut output).unwrap();
        assert_db(
            input_meter.get_info().peak_db,
            -6.0,
            "input meter before reset",
        );

        engine.reset();

        for (what, info) in [
            ("input", input_meter.get_info()),
            ("output", output_meter.get_info()),
        ] {
            assert_eq!(info.peak_db, -100.0, "{what} meter after reset");
            assert_eq!(info.peak_linear, 0.0, "{what} meter after reset");
            assert!(!info.is_clipping, "{what} meter after reset");
        }
    }

    #[test]
    fn plugin_engine_has_no_input_meter() {
        let (engine, _, _rx) = Engine::new_for_plugin(SR, BLOCK, None, 1.0).unwrap();
        assert!(engine.input_meter_handle().is_none());
    }

    // --- NG-2: stage meters ---

    fn mute_gate(stage_rate: f32) -> Box<dyn Stage> {
        Box::new(crate::amp::stages::noise_gate::NoiseGateConfig::DEFAULT.to_stage(stage_rate))
    }

    /// Note test 11: every structural message bumps the generation once, a refused AddStage at
    /// capacity included; parameter and bypass edits do not.
    #[test]
    fn structural_edits_advance_the_generation_once_each() {
        use crate::amp::chain::DEFAULT_CHAIN_CAPACITY;
        let (mut engine, handle, _rx) = Engine::new_for_plugin(SR, BLOCK, None, 1.0).unwrap();
        let meters = engine.stage_meters_handle();
        let input = vec![0.0; BLOCK];
        let mut output = vec![0.0; BLOCK];
        let mut expect = meters.generation();
        let mut step = |engine: &mut Engine, bump: u32, what: &str| {
            engine.process(&input, &mut output).unwrap();
            expect += bump;
            assert_eq!(meters.generation(), expect, "{what}");
        };

        let mut chain = AmplifierChain::new();
        chain.add_stage(Box::new(LevelStage::new(1.0)));
        chain.add_stage(mute_gate(SR as f32));
        handle.set_amp_chain(chain);
        step(&mut engine, 1, "SetAmpChain");
        handle.add_stage(0, Box::new(LevelStage::new(1.0)));
        step(&mut engine, 1, "AddStage");
        handle.remove_stage(0);
        step(&mut engine, 1, "RemoveStage");
        handle.swap_stages(0, 1);
        step(&mut engine, 1, "SwapStages");
        handle.replace_stage(0, Box::new(LevelStage::new(0.5)));
        step(&mut engine, 1, "ReplaceStage");
        handle.set_parameter(0, "gain", 0.25);
        step(&mut engine, 0, "SetParameter");
        handle.set_stage_bypassed(1, true);
        step(&mut engine, 0, "SetStageBypassed");

        let mut full = AmplifierChain::new();
        for _ in 0..DEFAULT_CHAIN_CAPACITY {
            full.add_stage(Box::new(LevelStage::new(1.0)));
        }
        handle.set_amp_chain(full);
        step(&mut engine, 1, "SetAmpChain (full)");
        let refused_before = handle.rejected_messages();
        handle.add_stage(0, Box::new(LevelStage::new(1.0)));
        step(&mut engine, 1, "refused AddStage");
        assert_eq!(
            handle.rejected_messages(),
            refused_before + 1,
            "AddStage was refused"
        );
    }

    /// Note test 12: the FIFO path (ragged blocks at 4x) publishes, and reset empties the slots.
    #[test]
    fn oversampled_ragged_blocks_publish_and_reset_clears() {
        let (mut engine, handle, _rx) = Engine::new_for_plugin(SR, 512, None, 4.0).unwrap();
        let meters = engine.stage_meters_handle();
        let mut chain = AmplifierChain::new();
        chain.add_stage(mute_gate(SR as f32 * 4.0));
        handle.set_amp_chain(chain);
        let input = vec![0.0; 100];
        let mut output = vec![0.0; 100];
        for _ in 0..10 {
            engine.process(&input, &mut output).unwrap();
        }
        assert!(engine.fifo_engaged());
        assert_eq!(meters.take(0).map(|m| m.gain), Some(0.0));

        engine.process(&input, &mut output).unwrap();
        engine.reset();
        assert_eq!(meters.take(0), None);
    }

    /// Note test 13.
    #[test]
    fn attach_clears_the_handle_and_process_writes_into_it() {
        let (mut engine, handle, _rx) = Engine::new_for_plugin(SR, BLOCK, None, 1.0).unwrap();
        handle.add_stage(0, mute_gate(SR as f32));
        let attached = StageMetersHandle::new();
        attached.publish(
            0,
            crate::amp::stages::StageMeter {
                gain: 0.5,
                level: 0.5,
                open: true,
            },
        );
        engine.attach_stage_meters(attached.clone());
        assert_eq!(attached.take(0), None);

        let input = vec![0.0; BLOCK];
        let mut output = vec![0.0; BLOCK];
        engine.process(&input, &mut output).unwrap();
        assert_eq!(attached.take(0).map(|m| m.gain), Some(0.0));
    }

    /// Review m1: the tuner mutes before the chain, so nothing is published.
    #[test]
    fn tuner_on_publishes_nothing() {
        let (mut engine, handle, _) = standalone_engine();
        let meters = engine.stage_meters_handle();
        handle.add_stage(0, mute_gate(SR as f32));
        let input = sine_block(MINUS_6_DBFS);
        let mut output = vec![0.0; BLOCK];
        engine.process(&input, &mut output).unwrap();
        assert!(meters.take(0).is_some(), "tuner off: the gate reports");

        handle.set_tuner_enabled(true);
        engine.process(&input, &mut output).unwrap();
        assert_eq!(meters.take(0), None);
    }

    #[test]
    fn newly_rejected_reports_each_move_once() {
        // A poller holding `last` warns once per move, then stays quiet until it moves again.
        let mut last = 0;
        let mut warnings = Vec::new();
        for now in [0, 3, 3, 3, 4, 4] {
            if let Some(delta) = newly_rejected(last, now) {
                warnings.push(delta);
                last = now;
            }
        }
        assert_eq!(warnings, [3, 1]);
        assert_eq!(
            newly_rejected(u32::MAX - 1, 1),
            Some(3),
            "wraps like the counter"
        );
    }

    #[test]
    fn rejected_messages_warning_quotes_the_delta() {
        let text = rejected_messages_warning(7);
        assert!(text.contains("refused 7 message(s)"), "{text}");
    }

    /// Amplitude of the `freq` component of `x`: Hann-windowed single-bin DFT,
    /// scaled so a full-scale sine of amplitude `a` reads `a`.
    fn tone_amplitude(x: &[f32], freq: f64) -> f64 {
        let n = x.len() as f64;
        let (mut re, mut im, mut wsum) = (0.0_f64, 0.0_f64, 0.0_f64);
        for (i, &s) in x.iter().enumerate() {
            let w = 0.5 * (1.0 - (std::f64::consts::TAU * i as f64 / n).cos());
            let ph = std::f64::consts::TAU * freq * i as f64 / SR as f64;
            re += w * f64::from(s) * ph.cos();
            im += w * f64::from(s) * ph.sin();
            wsum += w;
        }
        2.0 * re.hypot(im) / wsum
    }

    /// Runs a steady 0.5-amplitude sine at `freq` through a 1x plugin engine
    /// shifted `semitones`, optionally behind an input HP at `hp_cutoff`.
    fn shifted_sine(freq: f64, semitones: i32, hp_cutoff: Option<f32>) -> Vec<f32> {
        use crate::amp::stages::filter::{FilterStage, FilterType};
        const LEN: usize = 48_000;
        let (mut engine, handle, _rx) = Engine::new_for_plugin(SR, BLOCK, None, 1.0).unwrap();
        handle.set_pitch_shift(semitones);
        if let Some(fc) = hp_cutoff {
            handle.set_input_filters(
                Some(Box::new(FilterStage::new(
                    FilterType::Highpass,
                    fc,
                    SR as f32,
                ))),
                None,
            );
        }
        let input: Vec<f32> = (0..LEN)
            .map(|i| (0.5 * (std::f64::consts::TAU * freq * i as f64 / SR as f64).sin()) as f32)
            .collect();
        let mut output = vec![0.0_f32; LEN];
        for (inp, out) in input.chunks(BLOCK).zip(output.chunks_mut(BLOCK)) {
            engine.process(inp, out).unwrap();
        }
        output
    }

    /// The shifter feeds the input filters: a 2·fc tone shifted −12 st lands on
    /// fc and the HP then takes it down by its own magnitude at fc.
    #[test]
    fn pitch_shift_runs_before_the_input_filters() {
        const FC: f32 = 440.0;
        // Past the shifter's 2048-frame latency plus 0.5 s settling, as in tests/pitch_shifter_quality.rs.
        const START: usize = 24_000;
        const REGION: usize = 16_384;
        // FilterStage is a TPT one-pole, i.e. the bilinear transform of s/(s+ωc) prewarped at fc
        // (filter.rs:24): |H(f)| = t(f)/√(t(f)² + t(fc)²), t(f) = tan(π·f/fs).
        let hp_db = |f: f64| {
            let t = |f: f64| (std::f64::consts::PI * f / SR as f64).tan();
            20.0 * (t(f) / t(f).hypot(t(f64::from(FC)))).log10()
        };
        let expected = hp_db(f64::from(FC)); // −3.01 dB: shifted first, filtered at fc
        let old_order = hp_db(2.0 * f64::from(FC)); // −0.97 dB: filtered at 2·fc, then shifted
        // The shifter's own level error at −12 st (PS-2) cancels in the ratio against an unfiltered run.
        const TOLERANCE_DB: f64 = 0.5;

        let measure = |hp| {
            let out = shifted_sine(2.0 * f64::from(FC), -12, hp);
            tone_amplitude(&out[START..START + REGION], f64::from(FC))
        };
        let unfiltered = measure(None);
        let filtered = measure(Some(FC));
        let level = 20.0 * (filtered / unfiltered).log10();
        println!(
            "pitch-before-filters: shifter level at {FC} Hz {:+.2} dB re input, \
             HP effect {level:+.2} dB (expected {expected:+.2}, old order {old_order:+.2})",
            20.0 * (unfiltered / 0.5).log10()
        );
        assert!(
            (level - expected).abs() < TOLERANCE_DB,
            "HP effect on the shifted tone {level:+.2} dB, expected {expected:+.2} ± {TOLERANCE_DB} \
             (old order gives {old_order:+.2})"
        );
    }

    /// The tuner taps the input ahead of the shifter, so it reads the real strings.
    #[test]
    fn tuner_reads_the_unshifted_strings() {
        let (tuner, tuner_handle) = Tuner::new(SR);
        let (peak_meter, _) = PeakMeter::new(SR);
        let (mut engine, handle) = Engine::new(
            tuner,
            Samplers::new(BLOCK, 1.0, SR).unwrap(),
            None,
            peak_meter,
            Metronome::new(120.0, SR),
            RtDropHandle::new().0,
        )
        .unwrap();
        handle.set_pitch_shift(-12);
        handle.set_tuner_enabled(true);

        let mut output = vec![0.0_f32; BLOCK];
        let mut info = None;
        // 4096-sample analysis window = 32 blocks; bounded well past it.
        for b in 0..256 {
            let input: Vec<f32> = (b * BLOCK..(b + 1) * BLOCK)
                .map(|n| 0.5 * (std::f32::consts::TAU * 110.0 * n as f32 / SR as f32).sin())
                .collect();
            engine.process(&input, &mut output).unwrap();
            let read = tuner_handle.get_tuner_info();
            if read.frequency.is_some() {
                info = Some(read);
                break;
            }
        }
        let info = info.expect("tuner gave no reading");
        assert_eq!(info.note.as_deref(), Some("A2"), "{info:?}");
        let cents = 1200.0 * (info.frequency.unwrap() / 110.0).log2();
        assert!(cents.abs() < 5.0, "{cents:.1} cents off 110 Hz: {info:?}");
    }

    /// Resampler fast-path delay at 2x with a 128-frame block, measured at 5f38c28.
    const LATENCY_2X_BASE: usize = 64;

    /// Moving the shifter must not change the reported latency. Values measured
    /// at 5f38c28 (shifter after the chain): 2048 for the shifter, plus the
    /// resamplers' fast-path delay at 2x.
    #[test]
    fn latency_is_unchanged_by_the_shifter_position() {
        for (factor, semitones, expected) in [
            (1.0, 0, 0),
            (1.0, -12, PITCH_SHIFTER_LATENCY_FRAMES),
            (2.0, 0, LATENCY_2X_BASE),
            (2.0, -12, LATENCY_2X_BASE + PITCH_SHIFTER_LATENCY_FRAMES),
        ] {
            let (mut engine, handle, _rx) =
                Engine::new_for_plugin(SR, BLOCK, None, factor).unwrap();
            handle.set_pitch_shift(semitones);
            let input = vec![0.0_f32; BLOCK];
            let mut output = vec![0.0_f32; BLOCK];
            engine.process(&input, &mut output).unwrap();
            assert_eq!(
                engine.latency_frames(),
                expected,
                "{factor}x, {semitones} st"
            );
        }
    }

    // ---- Input/output trims (RL-3j1). Expected levels are dB arithmetic, never the code's constants.

    /// 10^(db/20) in f64, independent of `db_to_lin`.
    fn lin(db: f64) -> f64 {
        10f64.powf(db / 20.0)
    }

    /// A phase-continuous sine starting at frame `start`.
    fn sine_at(amplitude: f32, freq: f32, start: usize, len: usize) -> Vec<f32> {
        (start..start + len)
            .map(|n| amplitude * (std::f32::consts::TAU * freq * n as f32 / SR as f32).sin())
            .collect()
    }

    #[test]
    fn trim_bounds_match_the_db_range() {
        // SG-6: -30 ... +12 dB.
        assert!((f64::from(TRIM_MIN_LIN) / lin(-30.0) - 1.0).abs() < 1e-6);
        assert!((f64::from(TRIM_MAX_LIN) / lin(12.0) - 1.0).abs() < 1e-6);
        assert_eq!(TRIM_MIN_DB, -30.0);
        assert_eq!(TRIM_MAX_DB, 12.0);
    }

    #[test]
    fn input_trim_moves_the_input_meter_and_the_output() {
        let (mut engine, _, output_meter) = standalone_engine();
        let input_meter = engine.input_meter_handle().unwrap();
        engine.set_trims_db(-12.0, 0.0);

        let mut output = vec![0.0; BLOCK];
        engine
            .process(&sine_block(MINUS_6_DBFS), &mut output)
            .unwrap();

        assert_db(input_meter.get_info().peak_db, -18.0, "input meter");
        assert_db(output_meter.get_info().peak_db, -18.0, "output meter");
    }

    #[test]
    fn output_trim_is_recorded_and_metered_after_the_input_meter() {
        let dir = tempfile::tempdir().unwrap();
        let (mut engine, handle, output_meter) = standalone_engine();
        let input_meter = engine.input_meter_handle().unwrap();
        engine.set_trims_db(0.0, -12.0);
        handle
            .start_recording(SR, dir.path().to_str().unwrap(), BLOCK)
            .unwrap();

        let mut output = vec![0.0; BLOCK];
        for _ in 0..40 {
            engine
                .process(&sine_block(MINUS_6_DBFS), &mut output)
                .unwrap();
        }
        assert_db(input_meter.get_info().peak_db, -6.0, "input meter");
        assert_db(output_meter.get_info().peak_db, -18.0, "output meter");
        drop(engine); // finalises the WAV

        let wav = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|x| x == "wav"))
            .expect("a recording");
        let peak = hound::WavReader::open(wav)
            .unwrap()
            .samples::<i16>()
            .map(|s| f64::from(s.unwrap()).abs() / f64::from(i16::MAX))
            .fold(0.0, f64::max);
        let expected = f64::from(MINUS_6_DBFS) * lin(-12.0);
        assert!(
            (peak - expected).abs() < 1e-3,
            "recorded peak {peak}, expected {expected}"
        );
    }

    /// SG-7: the tuner taps the input before the trim, so -30 dB cannot make it deaf.
    #[test]
    fn tuner_reads_the_untrimmed_input() {
        let (tuner, tuner_handle) = Tuner::new(SR);
        let (peak_meter, _) = PeakMeter::new(SR);
        let (mut engine, handle) = Engine::new(
            tuner,
            Samplers::new(BLOCK, 1.0, SR).unwrap(),
            None,
            peak_meter,
            Metronome::new(120.0, SR),
            RtDropHandle::new().0,
        )
        .unwrap();
        // Snapped, not ramped: a ramp from unity would leave the first window loud enough either way.
        engine.set_trims_db(TRIM_MIN_DB, 0.0);
        handle.set_tuner_enabled(true);

        // 0.05 peak = RMS 0.035, above the tuner's 0.01 gate; trimmed by -30 dB it is RMS 0.0011, below it.
        let mut output = vec![0.0_f32; BLOCK];
        let mut info = None;
        for b in 0..256 {
            engine
                .process(&sine_at(0.05, 110.0, b * BLOCK, BLOCK), &mut output)
                .unwrap();
            let read = tuner_handle.get_tuner_info();
            if read.frequency.is_some() {
                info = Some(read);
                break;
            }
        }
        let info = info.expect("tuner gave no reading: it heard the trimmed input");
        let cents = 1200.0 * (info.frequency.unwrap() / 110.0).log2();
        assert!(cents.abs() < 5.0, "{cents:.1} cents off 110 Hz: {info:?}");
    }

    /// Runs DC 0.5 through a plugin engine in blocks of `sizes` (cycled) for `len` frames.
    fn run_dc(engine: &mut Engine, sizes: &[usize], len: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(len);
        let mut i = 0;
        while out.len() < len {
            let n = sizes[i % sizes.len()].min(len - out.len());
            let input = vec![0.5_f32; n];
            let mut block = vec![0.0_f32; n];
            engine.process(&input, &mut block).unwrap();
            out.extend_from_slice(&block);
            i += 1;
        }
        out
    }

    #[test]
    fn trim_messages_ramp_linearly_over_2400_frames() {
        const RAMP: usize = 2400;
        let g1 = lin(-12.0);
        let max_step = (1.0 - g1) * 0.5 / RAMP as f64 + 1e-7;
        for output_trim in [false, true] {
            let run = |sizes: &[usize]| {
                let (mut engine, handle, _rx) =
                    Engine::new_for_plugin(SR, 2048, None, 1.0).unwrap();
                if output_trim {
                    handle.set_output_trim_db(-12.0);
                } else {
                    handle.set_input_trim_db(-12.0);
                }
                run_dc(&mut engine, sizes, 3000)
            };
            let out = run(&[BLOCK]);
            let what = if output_trim { "output" } else { "input" };

            assert!(
                f64::from(out[0]) < 0.5 && f64::from(out[0]) >= 0.5 - max_step,
                "{what}: the ramp starts at once"
            );
            for (n, w) in out.windows(2).enumerate() {
                let d = f64::from(w[1]) - f64::from(w[0]);
                assert!(d <= 0.0, "{what}: not monotone at {n}");
                assert!(-d <= max_step, "{what}: step {d} at {n}");
            }
            let settled = 0.5 * g1;
            for (n, &s) in out.iter().enumerate().skip(RAMP - 1) {
                assert!(
                    (f64::from(s) - settled).abs() < 1e-6,
                    "{what}: frame {} is {s}, expected {settled}",
                    n + 1,
                );
            }
            let ragged = run(&[1, 7, 300, 2047, 13, 64]);
            assert!(
                out.iter()
                    .zip(&ragged)
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "{what}: block splits change the ramp"
            );
        }
    }

    #[test]
    fn a_ramp_back_to_0_db_ends_bit_exact() {
        let (mut engine, handle, _rx) = Engine::new_for_plugin(SR, BLOCK, None, 1.0).unwrap();
        handle.set_input_trim_db(-6.0);
        handle.set_output_trim_db(3.0);
        run_dc(&mut engine, &[BLOCK], 3000);
        handle.set_input_trim_db(0.0);
        handle.set_output_trim_db(0.0);
        run_dc(&mut engine, &[BLOCK], 3000);

        let input = sine_block(0.3);
        let mut output = vec![0.0; BLOCK];
        engine.process(&input, &mut output).unwrap();
        assert!(
            input
                .iter()
                .zip(&output)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }

    #[test]
    fn bad_trims_keep_the_old_gain_and_ranges_clamp() {
        let (mut engine, handle, _) = standalone_engine();
        engine.set_trims_db(-12.0, -12.0);
        let before = engine.trim_gains();

        handle.set_input_trim_db(f32::NAN);
        handle.set_output_trim_db(f32::INFINITY);
        // The handle drops these off-RT; the raw messages reach the audio thread's own check.
        handle.send(EngineMessage::SetInputTrim(f32::NAN));
        handle.send(EngineMessage::SetOutputTrim(f32::INFINITY));
        handle.send(EngineMessage::SetOutputTrim(f32::NEG_INFINITY));
        engine.set_trims_db(f32::NAN, f32::NEG_INFINITY);
        let mut output = vec![0.0; BLOCK];
        engine.process(&vec![0.5; BLOCK], &mut output).unwrap();
        assert_eq!(engine.trim_gains(), before, "bad values keep the gain");
        let expected = 0.5 * lin(-24.0);
        assert!(
            output
                .iter()
                .all(|&s| (f64::from(s) - expected).abs() < 1e-6)
        );
        assert_eq!(handle.rejected_messages(), 0, "like SetIrGain, not counted");

        let close = |g: f32, db: f64| (f64::from(g) / lin(db) - 1.0).abs() < 1e-6;
        handle.set_input_trim_db(40.0);
        handle.set_output_trim_db(-100.0);
        engine.handle_messages();
        let (i, o) = engine.trim_gains();
        assert!(close(i, 12.0) && close(o, -30.0), "handle clamps: {i} {o}");

        handle.send(EngineMessage::SetInputTrim(0.0));
        handle.send(EngineMessage::SetOutputTrim(100.0));
        engine.handle_messages();
        let (i, o) = engine.trim_gains();
        assert!(
            close(i, -30.0) && close(o, 12.0),
            "audio thread clamps: {i} {o}"
        );

        engine.set_trims_db(-100.0, 40.0);
        let (i, o) = engine.trim_gains();
        assert!(close(i, -30.0) && close(o, 12.0), "snap clamps: {i} {o}");
    }

    #[test]
    fn default_trims_are_bit_exact_pass_through() {
        let input: Vec<f32> = (0..BLOCK).map(|n| (n as f32 * 0.37).sin() * 0.77).collect();
        let (mut standalone, _, _) = standalone_engine();
        let (mut plugin, _, _rx) = Engine::new_for_plugin(SR, BLOCK, None, 1.0).unwrap();
        for (what, engine) in [("standalone", &mut standalone), ("plugin", &mut plugin)] {
            assert_eq!(engine.trim_gains(), (1.0, 1.0), "{what}");
            let mut output = vec![0.0; BLOCK];
            engine.process(&input, &mut output).unwrap();
            assert!(
                input
                    .iter()
                    .zip(&output)
                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                "{what} engine changed the signal at default trims"
            );
        }
    }

    #[test]
    fn reset_lands_a_ramping_trim_on_its_target() {
        let (mut engine, handle, _rx) = Engine::new_for_plugin(SR, BLOCK, None, 1.0).unwrap();
        handle.set_input_trim_db(-12.0);
        run_dc(&mut engine, &[BLOCK], BLOCK);
        engine.reset();
        let out = run_dc(&mut engine, &[BLOCK], BLOCK);
        let expected = 0.5 * lin(-12.0);
        assert!(out.iter().all(|&s| (f64::from(s) - expected).abs() < 1e-6));
    }

    /// C4: each trim alone. 1e38 · 10^(12/20) is past f32::MAX, so it must be caught at that trim.
    #[test]
    fn a_trim_that_overflows_is_silenced_and_flagged() {
        for (input_db, output_db) in [(12.0, 0.0), (0.0, 12.0)] {
            let (mut engine, _, _) = standalone_engine();
            engine.set_trims_db(input_db, output_db);
            assert!(!engine.take_nonfinite_seen());
            let mut output = vec![0.0; BLOCK];
            engine.process(&vec![1e38; BLOCK], &mut output).unwrap();
            assert!(
                output.iter().all(|s| s.is_finite()),
                "IN {input_db} / OUT {output_db}: non-finite output"
            );
            assert!(
                engine.take_nonfinite_seen(),
                "IN {input_db} / OUT {output_db}: not flagged"
            );
        }
    }

    #[test]
    fn chain_and_sampler_swaps_leave_the_trims_alone() {
        // SG-7: a preset load does not touch the trims.
        let (mut engine, handle, _) = standalone_engine();
        engine.set_trims_db(-12.0, -6.0);
        let before = engine.trim_gains();
        handle.set_amp_chain(AmplifierChain::new());
        handle.set_samplers(Samplers::new(BLOCK, 1.0, SR).unwrap());
        let mut output = vec![0.0; BLOCK];
        engine.process(&vec![0.5; BLOCK], &mut output).unwrap();
        assert_eq!(engine.trim_gains(), before);
        let expected = 0.5 * lin(-18.0);
        assert!(
            output
                .iter()
                .all(|&s| (f64::from(s) - expected).abs() < 1e-6)
        );
    }

    /// Both trims run at the host rate, outside the oversampled region.
    #[test]
    fn trims_read_the_same_at_2x_oversampling() {
        let run = |input_db: f32, output_db: f32| {
            let (tuner, _) = Tuner::new(SR);
            let (peak_meter, output_meter) = PeakMeter::new(SR);
            let (mut engine, _) = Engine::new(
                tuner,
                Samplers::new(BLOCK, 2.0, SR).unwrap(),
                None,
                peak_meter,
                Metronome::new(120.0, SR),
                RtDropHandle::new().0,
            )
            .unwrap();
            let input_meter = engine.input_meter_handle().unwrap();
            engine.set_trims_db(input_db, output_db);
            let mut output = vec![0.0; BLOCK];
            // Well past the resampler's 64-frame delay.
            for b in 0..40 {
                engine
                    .process(
                        &sine_at(MINUS_6_DBFS, 1000.0, b * BLOCK, BLOCK),
                        &mut output,
                    )
                    .unwrap();
            }
            (
                input_meter.get_info().peak_db,
                output_meter.get_info().peak_db,
                output,
            )
        };
        let (_, ref_out_db, ref_out) = run(0.0, 0.0);
        let (in_db, out_db, out) = run(-12.0, -12.0);
        assert_db(in_db, -18.0, "input meter at 2x");
        // The resampler's ripple is common to both runs; the trims scale it by exactly -24 dB.
        assert_db(
            out_db - ref_out_db,
            -24.0,
            "output meter at 2x, re 0 dB trims",
        );
        let k = lin(-24.0);
        for (a, b) in ref_out.iter().zip(&out) {
            let want = f64::from(*a) * k;
            assert!((want - f64::from(*b)).abs() < 1e-6, "{b}, expected {want}");
        }
    }

    #[test]
    fn engine_and_handle_read_the_same_rejection_counter() {
        let (mut engine, handle, _rx) = Engine::new_for_plugin(SR, BLOCK, None, 1.0).unwrap();
        handle.set_stage_bypassed(3, true);
        handle.remove_stage(3);
        engine.handle_messages();
        assert_eq!(handle.rejected_messages(), 2);
        assert_eq!(engine.rejected_messages(), 2);
    }
}
