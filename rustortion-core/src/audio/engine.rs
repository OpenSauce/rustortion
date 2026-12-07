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
use crate::ir::cabinet::IrCabinet;
use crate::ir::convolver::Convolver;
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
    /// Raw input level, measured before the tuner and the input filters. Standalone only.
    input_meter: Option<PeakMeter>,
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
    /// Set when a non-finite sample was replaced: at the input, after the chain
    /// (incl. before each downsample) or on the master bus.
    /// Sticky until read via [`Engine::take_nonfinite_seen`]; the RT thread
    /// only ever sets a `bool` here, reporting happens off the audio thread.
    nonfinite_seen: bool,
    /// Messages refused on the audio thread (bad parameter, missing stage). Counted
    /// rather than logged: a log record formats and writes to stderr on the RT thread.
    rejected_messages: Arc<AtomicU32>,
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

        // Before the tuner's early return, so the input keeps metering while the tuner mutes.
        if let Some(ref mut input_meter) = self.input_meter {
            input_meter.process(output);
        }

        if let Some(ref mut tuner) = self.tuner
            && tuner.is_enabled()
        {
            tuner.process(output);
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
        // Catches a NaN made in the chain before the cab spreads it over a whole IR length.
        self.guard_nonfinite(output);

        if let Some(ref mut cab) = self.ir_cabinet {
            cab.process_block(output);
        }

        self.guard_nonfinite(output);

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
    ///
    /// Deliberately left alone: the reported latency (nothing here changes it,
    /// and the audio thread cannot re-report it anyway); the tuner, metronome
    /// and recorder, none of which feed the processed signal path;
    /// and the diagnostic latches (`nonfinite_seen` and the one-shot event
    /// fields), which describe the session rather than the audio.
    pub fn reset(&mut self) {
        self.reset_signal_path();

        if let Some(ref mut meter) = self.peak_meter {
            meter.reset();
        }
        if let Some(ref mut meter) = self.input_meter {
            meter.reset();
        }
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

    /// Readout of the raw input level (before the tuner and the input filters).
    /// `None` for the plugin engine, which meters in its own `process()`.
    pub fn input_meter_handle(&self) -> Option<PeakMeterHandle> {
        self.input_meter.as_ref().map(PeakMeter::handle)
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
                    let old = std::mem::replace(&mut self.chain, new_chain);
                    self.rt_drop.retire(old);
                }
                EngineMessage::SetParameter(idx, name, value) => {
                    if !matches!(self.chain.set_parameter(idx, name, value), Some(Ok(()))) {
                        self.reject_message();
                    }
                }
                EngineMessage::ReplaceStage(idx, new_stage) => {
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
                    if let Some(rejected) = self.chain.insert_stage(idx, stage) {
                        // Chain is at its reserved capacity. Retire the rejected
                        // stage off the RT thread rather than dropping (freeing)
                        // it here. The UI caps stage count, so this is a backstop.
                        self.rt_drop.retire(rejected);
                        self.reject_message();
                    }
                }
                EngineMessage::RemoveStage(idx) => {
                    if let Some(old) = self.chain.remove_stage(idx) {
                        self.rt_drop.retire(old);
                    } else {
                        self.reject_message();
                    }
                }
                EngineMessage::SwapStages(a, b) => {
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
