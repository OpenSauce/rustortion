use crate::amp::stages::Stage;
use crate::amp::stages::common::finite;

struct BypassableStage {
    inner: Box<dyn Stage>,
    bypassed: bool,
}

/// Stage capacity reserved up front, and the hard cap on chain length.
///
/// `insert_stage` (the RT `AddStage` path) never grows the backing `Vec` past
/// its reserved capacity, so it never reallocates on the RT thread; the UI
/// enforces the same number as the maximum stage count. ~24 bytes per slot, so
/// ~1.5 KB reserved.
pub const DEFAULT_CHAIN_CAPACITY: usize = 64;

// AmplifierChain holds a sequence of processing stages.
pub struct AmplifierChain {
    stages: Vec<BypassableStage>,
}

impl Default for AmplifierChain {
    fn default() -> Self {
        Self::new()
    }
}

impl AmplifierChain {
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CHAIN_CAPACITY)
    }

    /// Create a chain that can hold `capacity` stages before reallocating.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            stages: Vec::with_capacity(capacity),
        }
    }

    pub fn add_stage(&mut self, stage: Box<dyn Stage>) {
        self.stages.push(BypassableStage {
            inner: stage,
            bypassed: false,
        });
    }

    pub fn process(&mut self, input: f32) -> f32 {
        let mut signal = input;

        for stage in &mut self.stages {
            if !stage.bypassed {
                signal = stage.inner.process(signal);
            }
        }

        signal
    }

    // process_block processes a block of samples through the entire chain.
    pub fn process_block(&mut self, input: &mut [f32]) {
        for stage in &mut self.stages {
            if !stage.bypassed {
                stage.inner.process_block(input);
            }
        }
    }

    /// Clear the accumulated state of every stage (see [`Stage::reset`]).
    ///
    /// Bypassed stages are reset too: their state is frozen, not gone, and
    /// un-bypassing one that still held a pre-seek delay line would spill that
    /// audio into the present.
    ///
    /// RT-safe — every `Stage::reset` zeroes in place.
    pub fn reset(&mut self) {
        for stage in &mut self.stages {
            stage.inner.reset();
        }
    }

    /// Forward a parameter change to a live stage. NaN/±inf never reach the stage.
    pub fn set_parameter(
        &mut self,
        idx: usize,
        name: &str,
        value: f32,
    ) -> Option<Result<(), &'static str>> {
        self.stages
            .get_mut(idx)
            .map(|s| finite(value).and_then(|v| s.inner.set_parameter(name, v)))
    }

    /// Read a parameter from a live stage.
    pub fn get_parameter(&self, idx: usize, name: &str) -> Option<Result<f32, &'static str>> {
        self.stages.get(idx).map(|s| s.inner.get_parameter(name))
    }

    /// Insert a stage at the given index **without reallocating**.
    ///
    /// This runs on the RT thread (via `AddStage`). If the chain is already at
    /// its reserved capacity, the stage is **returned** rather than inserted, so
    /// the caller can dispose of it off the RT thread (growing the `Vec` here
    /// would allocate, and dropping the rejected box here would free, on the
    /// audio thread). Returns `None` when the stage was inserted.
    #[must_use]
    pub fn insert_stage(&mut self, idx: usize, stage: Box<dyn Stage>) -> Option<Box<dyn Stage>> {
        if self.stages.len() == self.stages.capacity() {
            return Some(stage);
        }
        let idx = idx.min(self.stages.len());
        self.stages.insert(
            idx,
            BypassableStage {
                inner: stage,
                bypassed: false,
            },
        );
        None
    }

    /// Remove and return the stage at the given index.
    pub fn remove_stage(&mut self, idx: usize) -> Option<Box<dyn Stage>> {
        if idx < self.stages.len() {
            Some(self.stages.remove(idx).inner)
        } else {
            None
        }
    }

    /// Swap two stages by index.
    pub fn swap_stages(&mut self, a: usize, b: usize) {
        if a < self.stages.len() && b < self.stages.len() {
            self.stages.swap(a, b);
        }
    }

    /// Replace a stage at the given index, returning the old one. An out-of-range index
    /// hands `new_stage` back as the error, so the RT caller can retire it instead of freeing it.
    pub fn replace_stage(
        &mut self,
        idx: usize,
        new_stage: Box<dyn Stage>,
    ) -> Result<Box<dyn Stage>, Box<dyn Stage>> {
        match self.stages.get_mut(idx) {
            Some(slot) => Ok(std::mem::replace(&mut slot.inner, new_stage)),
            None => Err(new_stage),
        }
    }

    /// Set the bypass state of a stage. Returns `true` if the index was valid.
    pub fn set_bypassed(&mut self, idx: usize, bypassed: bool) -> bool {
        if let Some(stage) = self.stages.get_mut(idx) {
            stage.bypassed = bypassed;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::amp::stages::level::LevelStage;

    fn make_level(gain: f32) -> Box<dyn Stage> {
        Box::new(LevelStage::new(gain))
    }

    #[test]
    fn set_parameter_updates_live_stage() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(1.0));
        assert!(chain.set_parameter(0, "gain", 0.5).is_some());
        let out = chain.process(1.0);
        assert!((out - 0.5).abs() < 1e-6);
    }

    #[test]
    fn set_parameter_out_of_bounds_returns_none() {
        let mut chain = AmplifierChain::new();
        assert!(chain.set_parameter(0, "gain", 0.5).is_none());
    }

    /// Stores whatever it is given, unchecked.
    struct Permissive(f32);

    impl Stage for Permissive {
        fn process(&mut self, input: f32) -> f32 {
            input * self.0
        }
        fn reset(&mut self) {}
        fn set_parameter(&mut self, _: &str, value: f32) -> Result<(), &'static str> {
            self.0 = value;
            Ok(())
        }
        fn get_parameter(&self, _: &str) -> Result<f32, &'static str> {
            Ok(self.0)
        }
    }

    #[test]
    fn set_parameter_keeps_nonfinite_from_the_stage() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(Box::new(Permissive(0.5)));
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(matches!(chain.set_parameter(0, "x", bad), Some(Err(_))));
            assert_eq!(chain.get_parameter(0, "x"), Some(Ok(0.5)), "{bad}");
        }
        assert!((chain.process(1.0) - 0.5).abs() < 1e-6);
        // Out of bounds still reports `None`, not the finiteness error.
        assert!(chain.set_parameter(1, "x", f32::NAN).is_none());
    }

    #[test]
    fn insert_stage_at_position() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(1.0));
        chain.add_stage(make_level(1.0));
        assert!(chain.insert_stage(1, make_level(0.5)).is_none());
        let out = chain.process(1.0);
        assert!((out - 0.5).abs() < 1e-6);
    }

    #[test]
    fn remove_stage_returns_removed() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(0.5));
        chain.add_stage(make_level(1.0));
        let removed = chain.remove_stage(0);
        assert!(removed.is_some());
        let out = chain.process(1.0);
        assert!((out - 1.0).abs() < 1e-6);
    }

    #[test]
    fn remove_stage_out_of_bounds() {
        let mut chain = AmplifierChain::new();
        assert!(chain.remove_stage(5).is_none());
    }

    #[test]
    fn swap_stages_changes_order() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(0.5));
        chain.add_stage(make_level(2.0));
        chain.swap_stages(0, 1);
        assert!((chain.get_parameter(0, "gain").unwrap().unwrap() - 2.0).abs() < 1e-6);
        assert!((chain.get_parameter(1, "gain").unwrap().unwrap() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn replace_stage_preserves_others() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(0.5));
        chain.add_stage(make_level(1.0));
        let old = chain.replace_stage(0, make_level(0.25));
        assert!(old.is_ok());
        assert!(chain.replace_stage(2, make_level(0.1)).is_err());
        let out = chain.process(1.0);
        assert!((out - 0.25).abs() < 1e-6);
    }

    #[test]
    fn bypassed_stage_passes_signal_through() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(0.5)); // halves signal
        chain.add_stage(make_level(1.0));
        chain.set_bypassed(0, true);
        let out = chain.process(1.0);
        assert!(
            (out - 1.0).abs() < 1e-6,
            "bypassed stage should pass through"
        );
    }

    #[test]
    fn bypassed_stage_block_passes_through() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(0.5));
        chain.set_bypassed(0, true);
        let mut buf = [1.0_f32; 4];
        chain.process_block(&mut buf);
        for s in &buf {
            assert!(
                (*s - 1.0).abs() < 1e-6,
                "bypassed block should pass through"
            );
        }
    }

    #[test]
    fn unbypassed_stage_processes_normally() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(0.5));
        chain.set_bypassed(0, true);
        chain.set_bypassed(0, false);
        let out = chain.process(1.0);
        assert!((out - 0.5).abs() < 1e-6);
    }

    #[test]
    fn add_stage_initializes_bypass_false() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(1.0));
        // Should not be bypassed by default
        let out = chain.process(1.0);
        assert!((out - 1.0).abs() < 1e-6);
    }

    #[test]
    fn insert_stage_keeps_bypass_in_sync() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(1.0));
        chain.set_bypassed(0, true);
        assert!(chain.insert_stage(0, make_level(0.5)).is_none()); // insert before bypassed
        // idx 0 = new (active, 0.5x), idx 1 = old (bypassed, 1.0x)
        let out = chain.process(1.0);
        assert!(
            (out - 0.5).abs() < 1e-6,
            "inserted stage active, old stage bypassed"
        );
    }

    #[test]
    fn remove_stage_keeps_bypass_in_sync() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(1.0));
        chain.add_stage(make_level(0.5));
        chain.set_bypassed(1, true);
        chain.remove_stage(0); // remove first; now the bypassed one is at idx 0
        let out = chain.process(1.0);
        assert!(
            (out - 1.0).abs() < 1e-6,
            "remaining bypassed stage should pass through"
        );
    }

    /// PLUG-2: the chain must forward `reset` to every stage it holds.
    #[test]
    fn reset_clears_every_stage() {
        use crate::amp::stages::delay::DelayStage;

        let mut chain = AmplifierChain::new();
        chain.add_stage(Box::new(DelayStage::new(20.0, 0.8, 1.0, 48_000.0)));
        chain.add_stage(Box::new(DelayStage::new(30.0, 0.8, 1.0, 48_000.0)));

        // Load both delay lines up.
        for _ in 0..48_000 {
            chain.process(0.0);
        }
        chain.process(1.0);
        for _ in 0..500 {
            chain.process(0.0);
        }

        chain.reset();

        for i in 0..48_000 {
            let out = chain.process(0.0);
            assert!(out.abs() < 1e-9, "stage state survived reset at {i}: {out}");
        }
    }

    /// A bypassed stage's state is frozen, not gone. Un-bypassing one that
    /// still held pre-seek audio would spill it into the present, so `reset`
    /// covers bypassed stages too.
    #[test]
    fn reset_also_clears_bypassed_stages() {
        use crate::amp::stages::delay::DelayStage;

        let mut chain = AmplifierChain::new();
        chain.add_stage(Box::new(DelayStage::new(20.0, 0.8, 1.0, 48_000.0)));

        for _ in 0..48_000 {
            chain.process(0.0);
        }
        chain.process(1.0);

        // Bypass it, reset the chain, then bring it back.
        chain.set_bypassed(0, true);
        chain.reset();
        chain.set_bypassed(0, false);

        for i in 0..48_000 {
            let out = chain.process(0.0);
            assert!(
                out.abs() < 1e-9,
                "bypassed stage kept its state through reset at {i}: {out}"
            );
        }
    }

    #[test]
    fn swap_stages_swaps_bypass_state() {
        let mut chain = AmplifierChain::new();
        chain.add_stage(make_level(0.5));
        chain.add_stage(make_level(2.0));
        chain.set_bypassed(0, true); // bypass the 0.5x stage
        chain.swap_stages(0, 1);
        // After swap: idx 0 = 2.0x (not bypassed), idx 1 = 0.5x (bypassed)
        let out = chain.process(1.0);
        assert!(
            (out - 2.0).abs() < 1e-6,
            "swapped: active 2x, bypassed 0.5x"
        );
    }
}
