use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const CLIP_THRESHOLD: f32 = 0.95;
const SILENCE_DB: f32 = -100.0;

/// Lock-free, allocation-free shared peak-meter readout.
///
/// `PeakMeterInfo` is plain data with no need for reference counting, so the
/// three fields are stored as atomics rather than swapped behind an `Arc`.
/// This keeps `PeakMeter::process` (called per audio block on the RT thread)
/// free of the `Arc::new` allocation the previous `ArcSwap` design incurred.
///
/// `f32` values are stored as their bit patterns. All access is `Relaxed`:
/// the fields are independent and a momentarily-torn read across them is
/// cosmetically irrelevant for a level meter.
struct PeakMeterShared {
    peak_db: AtomicU32,
    peak_linear: AtomicU32,
    is_clipping: AtomicBool,
}

impl PeakMeterShared {
    const fn new() -> Self {
        let silence = PeakMeterInfo::silence();
        Self {
            peak_db: AtomicU32::new(silence.peak_db.to_bits()),
            peak_linear: AtomicU32::new(silence.peak_linear.to_bits()),
            is_clipping: AtomicBool::new(silence.is_clipping),
        }
    }

    fn store(&self, peak_db: f32, peak_linear: f32, is_clipping: bool) {
        self.peak_db.store(peak_db.to_bits(), Ordering::Relaxed);
        self.peak_linear
            .store(peak_linear.to_bits(), Ordering::Relaxed);
        self.is_clipping.store(is_clipping, Ordering::Relaxed);
    }

    fn load(&self) -> PeakMeterInfo {
        PeakMeterInfo {
            peak_db: f32::from_bits(self.peak_db.load(Ordering::Relaxed)),
            peak_linear: f32::from_bits(self.peak_linear.load(Ordering::Relaxed)),
            is_clipping: self.is_clipping.load(Ordering::Relaxed),
        }
    }
}

pub struct PeakMeter {
    current_peak: f32,
    samples_since_peak: usize,
    peak_hold_samples: usize,
    shared: Arc<PeakMeterShared>,
}

/// Cloning shares the same readout (an `Arc` clone).
#[derive(Clone)]
pub struct PeakMeterHandle {
    shared: Arc<PeakMeterShared>,
}

#[derive(Debug, Clone, Default)]
pub struct PeakMeterInfo {
    pub peak_db: f32,
    pub peak_linear: f32,
    pub is_clipping: bool,
}

impl PeakMeterInfo {
    /// The reading of a silent or reset meter. `default()` is 0 dB, a full bar.
    pub const fn silence() -> Self {
        Self {
            peak_db: SILENCE_DB,
            peak_linear: 0.0,
            is_clipping: false,
        }
    }
}

impl PeakMeter {
    pub fn new(sample_rate: usize) -> (Self, PeakMeterHandle) {
        Self::with_hold_samples(sample_rate * 2) // 2 seconds
    }

    fn with_hold_samples(peak_hold_samples: usize) -> (Self, PeakMeterHandle) {
        let shared = Arc::new(PeakMeterShared::new());

        (
            Self {
                current_peak: 0.0,
                samples_since_peak: 0,
                peak_hold_samples,
                shared: Arc::clone(&shared),
            },
            PeakMeterHandle { shared },
        )
    }

    /// A new, independent meter with this one's hold time (so the same sample rate).
    pub(crate) fn new_like(&self) -> (Self, PeakMeterHandle) {
        Self::with_hold_samples(self.peak_hold_samples)
    }

    /// Another handle onto this meter's readout.
    pub fn handle(&self) -> PeakMeterHandle {
        PeakMeterHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    pub fn process(&mut self, samples: &[f32]) {
        let block_peak = samples.iter().map(|s| s.abs()).fold(0.0f32, f32::max);

        if block_peak > self.current_peak {
            self.current_peak = block_peak;
            self.samples_since_peak = 0;
        } else {
            self.samples_since_peak += samples.len();

            if self.samples_since_peak > self.peak_hold_samples {
                self.current_peak = block_peak;
                self.samples_since_peak = 0;
            }
        }

        let peak_db = if self.current_peak > 1e-10 {
            20.0 * self.current_peak.log10()
        } else {
            SILENCE_DB
        };

        let is_clipping = self.current_peak >= CLIP_THRESHOLD;

        self.shared.store(peak_db, self.current_peak, is_clipping);
    }

    pub fn reset(&mut self) {
        self.current_peak = 0.0;
        self.samples_since_peak = 0;
        let silence = PeakMeterInfo::silence();
        self.shared
            .store(silence.peak_db, silence.peak_linear, silence.is_clipping);
    }
}

impl PeakMeterHandle {
    pub fn get_info(&self) -> PeakMeterInfo {
        self.shared.load()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TEST_SAMPLE_RATE: usize = 48_000;

    #[test]
    fn test_peak_meter_detects_peaks() {
        let (mut meter, handle) = PeakMeter::new(TEST_SAMPLE_RATE);

        let silence = vec![0.0f32; 128];
        meter.process(&silence);

        let info = handle.get_info();
        assert!(info.peak_linear < 0.01);
        assert!(!info.is_clipping);

        let loud = vec![0.8f32; 128];
        meter.process(&loud);

        let info = handle.get_info();
        assert!((info.peak_linear - 0.8).abs() < 0.01);
        assert!(!info.is_clipping);

        let clipping = vec![0.99f32; 128];
        meter.process(&clipping);

        let info = handle.get_info();
        assert!(info.is_clipping);
        assert!(info.peak_linear > 0.95);
    }

    fn assert_silent(info: &PeakMeterInfo) {
        assert_eq!(
            info.peak_db, -100.0,
            "silence is -100 dB, got {}",
            info.peak_db
        );
        assert_eq!(info.peak_linear, 0.0);
        assert!(!info.is_clipping);
    }

    #[test]
    fn reset_reads_silence() {
        let (mut meter, handle) = PeakMeter::new(TEST_SAMPLE_RATE);
        meter.process(&[0.99f32; 128]);
        assert!(handle.get_info().is_clipping);

        meter.reset();
        assert_silent(&handle.get_info());
    }

    #[test]
    fn new_meter_reads_silence_before_first_block() {
        let (_meter, handle) = PeakMeter::new(TEST_SAMPLE_RATE);
        assert_silent(&handle.get_info());
    }

    #[test]
    fn handle_clone_reads_the_same_meter() {
        let (mut meter, handle) = PeakMeter::new(TEST_SAMPLE_RATE);
        let from_meter = meter.handle();
        let cloned = handle.clone();
        meter.process(&[0.5f32; 64]);
        assert_eq!(from_meter.get_info().peak_linear, 0.5);
        assert_eq!(cloned.get_info().peak_linear, 0.5);
        assert_eq!(handle.get_info().peak_linear, 0.5);
    }

    #[test]
    fn test_peak_meter_holds_peak() {
        let (mut meter, handle) = PeakMeter::new(TEST_SAMPLE_RATE);

        let loud = vec![0.8f32; 128];
        meter.process(&loud);

        let quiet = vec![0.2f32; 128];
        meter.process(&quiet);

        let info = handle.get_info();
        assert!(info.peak_linear > 0.7);
    }
}
