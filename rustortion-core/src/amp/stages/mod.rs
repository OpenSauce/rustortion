pub mod clipper;
pub mod common;
pub mod compressor;
pub mod delay;
pub mod eq;
pub mod filter;
pub mod level;
pub mod multiband_saturator;
pub mod nam;
pub mod noise_gate;
pub mod poweramp;
pub mod preamp;
pub mod reverb;
pub mod tonestack;
pub mod tremolo;

/// One stage's reading over a window of samples (see [`Stage::take_meter`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageMeter {
    /// Smallest applied gain in the window, linear 0..=1.
    pub gain: f32,
    /// Largest detector value in the window, linear, on the scale the stage's threshold uses.
    pub level: f32,
    /// The stage's open decision held at some sample in the window.
    pub open: bool,
}

// The core trait that all processing stages must implement
pub trait Stage: Send + Sync + 'static {
    // Process a single sample through this stage
    fn process(&mut self, input: f32) -> f32;

    /// Process a block of samples through this stage.
    ///
    /// The output must not depend on how a stream is split into blocks: the chain may cut a
    /// block into chunks (see `AmplifierChain::process_block`).
    fn process_block(&mut self, input: &mut [f32]) {
        for sample in input.iter_mut() {
            *sample = self.process(*sample);
        }
    }

    /// Whether the chain should pass this stage its own input block (see `process_block_keyed`).
    /// Asked on every block, since it can change through `set_parameter`.
    fn wants_key(&self) -> bool {
        false
    }

    /// `key` is the chain's input for the same samples, as long as `input`. Default: ignore it.
    fn process_block_keyed(&mut self, input: &mut [f32], key: &[f32]) {
        let _ = key;
        self.process_block(input);
    }

    /// Discard every sample of accumulated state, returning the stage to the
    /// condition it was in immediately after construction — delay lines and
    /// filter memory zeroed, envelopes and LFO phase back at their initial
    /// values — while leaving all *parameters* exactly as they are.
    ///
    /// Hosts call this on transport locate/seek (via nih-plug's
    /// `Plugin::reset`), so without it a reverb tail or delay repeat from bar 32
    /// keeps ringing over bar 1.
    ///
    /// # Real-time contract
    ///
    /// This runs **on the audio thread**. Implementations must zero their
    /// buffers in place (`fill(0.0)`, resetting indices) and must never
    /// allocate, free, lock, or perform I/O. `rustortion-core/tests/no_alloc.rs`
    /// enforces this.
    ///
    /// # This is a discontinuity, by design
    ///
    /// Returning to construction state means the output *steps*. That is
    /// correct at a locate, where the input is discontinuous anyway, but
    /// nih-plug documents `Plugin::reset` as callable "at any other time from
    /// the audio thread" — landing on continuous audio, it is audible. Measured
    /// mid-signal: a dry preamp → power amp → tone stack chain steps 0.89 full
    /// scale and settles over ~59 ms, as the DC blockers restart from zero.
    /// Worst relative offender is the compressor, whose envelope drops to 0, so
    /// the first ~20 ms after a locate is **uncompressed at full makeup gain**
    /// (peak error 264% of the signal's own peak) — an overshoot into whatever
    /// follows it.
    ///
    /// Softening this (output ramp, DC-blocker priming) is deliberately not
    /// done here; it is a DSP design decision, not part of the flush contract.
    ///
    /// Required rather than defaulted on purpose: adding a stage should force
    /// the author to decide what its state is, and the compiler lists every
    /// impl that has not.
    fn reset(&mut self);

    /// The reading since the last call (`None` if no sample was processed), and a new window.
    /// Runs on the audio thread once per host block: no allocation, no lock.
    fn take_meter(&mut self) -> Option<StageMeter> {
        None
    }

    // Set a parameter value by name
    fn set_parameter(&mut self, name: &str, value: f32) -> Result<(), &'static str>;

    // Get a parameter value by name
    fn get_parameter(&self, name: &str) -> Result<f32, &'static str>;
}
