use core::f32;
use hound::WavReader;
use log::{debug, error};
use std::fs::File;
use std::io::BufReader;

pub struct Metronome {
    bpm: f32,
    sample_rate: usize,
    enabled: bool,
    tick_buffer: Vec<f32>,
    interval: usize,
    samples_processed: usize,
    buffer_index: usize,
}

impl Metronome {
    /// What a non-finite or non-positive `bpm` falls back to (the tempo every caller uses).
    pub const DEFAULT_BPM: f32 = 120.0;

    pub fn new(bpm: f32, sample_rate: usize) -> Self {
        // NaN or a negative tempo saturates `interval` to 0: a tick every sample.
        let bpm = if bpm.is_finite() && bpm > 0.0 {
            bpm
        } else {
            Self::DEFAULT_BPM
        };
        Self {
            bpm,
            sample_rate,
            enabled: false,
            tick_buffer: Vec::new(),
            interval: (sample_rate as f32 / (bpm / 60.0)) as usize,
            samples_processed: 0,
            buffer_index: 0,
        }
    }

    pub const fn bpm(&self) -> f32 {
        self.bpm
    }

    pub fn load_wav_file(&mut self, file_path: &str) {
        let file = match File::open(file_path) {
            Ok(f) => f,
            Err(e) => {
                error!("Failed to read file '{file_path}' : {e}");
                return;
            }
        };
        let mut reader = match WavReader::new(BufReader::new(file)) {
            Ok(r) => r,
            Err(e) => {
                error!("Failed to parse WAV file '{file_path}': {e}");
                return;
            }
        };
        let spec = reader.spec();
        debug!("Loaded WAV: {spec:?}");
        let raw_samples: Vec<i16> = match reader.samples::<i16>().collect::<Result<Vec<_>, _>>() {
            Ok(s) => s,
            Err(e) => {
                error!("Failed to decode samples from WAV file '{file_path}': {e}");
                return;
            }
        };
        let samples: Vec<f32> = raw_samples
            .into_iter()
            .map(|s| s as f32 / i16::MAX as f32)
            .collect();
        if spec.sample_rate != self.sample_rate as u32 {
            self.tick_buffer =
                Self::resample_tick_file(&samples, spec.sample_rate, self.sample_rate as u32);
        } else {
            self.tick_buffer = samples;
        }
    }

    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn process_block(&mut self, output: &mut [f32]) {
        //handle metronome logic
        for i in output.iter_mut() {
            if self.buffer_index < self.tick_buffer.len() {
                *i = self.tick_buffer[self.buffer_index];
                self.buffer_index += 1;
            } else {
                *i = 0.0;
            }
            self.samples_processed += 1;
            if self.samples_processed >= self.interval {
                self.samples_processed = 0;
                self.buffer_index = 0;
            }
        }
    }

    pub fn resample_tick_file(samples: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
        let ratio = from_rate as f64 / to_rate as f64;
        let new_len = (samples.len() as f64 / ratio) as usize;
        let mut out = Vec::with_capacity(new_len);

        for i in 0..new_len {
            let src_pos = i as f64 * ratio;
            let src_idx = src_pos as usize;
            let frac = src_pos - src_idx as f64;

            let s = if src_idx + 1 < samples.len() {
                samples[src_idx].mul_add(1.0 - frac as f32, samples[src_idx + 1] * frac as f32)
            } else if src_idx < samples.len() {
                samples[src_idx]
            } else {
                0.0
            };
            out.push(s);
        }
        out
    }

    pub const fn toggle_metronome(&mut self) {
        self.enabled = !self.enabled;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_bpm_ticks_at_120_not_every_sample() {
        // 120 bpm at 48 kHz is one beat per 24 000 samples.
        for bpm in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -60.0] {
            let metronome = Metronome::new(bpm, 48_000);
            assert_eq!(metronome.interval, 24_000, "bpm {bpm}");
        }
        assert_eq!(Metronome::new(60.0, 48_000).interval, 48_000);
    }
}
