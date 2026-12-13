use anyhow::{Context, Result, anyhow};
use hound::WavReader;
use log::{debug, info, warn};
use realfft::RealFftPlanner;
use std::fs;
use std::path::{Path, PathBuf};

use crate::ir::cabinet::DEFAULT_MAX_IR_MS;

use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{
    Async, FixedAsync, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

const MAX_IR_LENGTH_SECONDS: u64 = 5;

/// Band a loaded IR is scaled to unity gain over — where a guitar cab does its work.
const UNITY_BAND_HZ: (f32, f32) = (80.0, 5000.0);

/// Samples below this fraction of the IR's peak count as silence when trimming.
const SILENCE_RATIO: f32 = 1e-6;

/// An IR whose in-band RMS response is below this share of its full-band RMS response is
/// not a cab (a tone, a click), and level-matching it would apply a huge make-up gain.
/// Real cab IRs sit well above 1.0.
const MIN_BAND_SHARE: f32 = 0.25;

/// Shortest FFT used to measure an IR's response; keeps the band well resolved for short IRs.
const MIN_RESPONSE_FFT_LEN: usize = 16_384;

const RESAMPLE_CHUNK: usize = 1024;

/// Source samples of resampler pre-ring kept ahead of the IR. Cutting it all off at the
/// first sample bends the response by several dB; 8 samples is under 0.2 ms of latency.
const RESAMPLE_PRE_RING: usize = 8;

/// Length of the resampler's sinc filter, in source samples.
const RESAMPLE_SINC_LEN: usize = 256;

/// Source samples kept past the cut: each output reads `RESAMPLE_SINC_LEN / 2 + 1` samples
/// ahead, so one full sinc length covers that look-ahead with room to spare.
const RESAMPLE_MARGIN: usize = RESAMPLE_SINC_LEN;

pub struct IrLoader {
    available_ir_paths: Vec<(String, PathBuf)>,
    ir_directory: PathBuf,
    target_sample_rate: usize,
}

impl IrLoader {
    pub fn new(directory: &Path, target_sample_rate: usize) -> Result<Self> {
        let mut loader = Self {
            available_ir_paths: Vec::new(),
            ir_directory: directory.to_path_buf(),
            target_sample_rate,
        };

        loader.scan_ir_directory()?;

        Ok(loader)
    }

    /// [`Self::new`] over a folder that must exist: a missing one is an error naming it, and
    /// is not created (`new` would make it and list nothing).
    pub fn open_existing(directory: &Path, target_sample_rate: usize) -> Result<Self> {
        if !directory.is_dir() {
            return Err(anyhow!("IR folder '{}' not found", directory.display()));
        }
        Self::new(directory, target_sample_rate)
            .with_context(|| format!("Failed to scan IR folder '{}'", directory.display()))
    }

    /// A fresh scan of this loader's folder at this loader's rate.
    pub fn rescanned(&self) -> Result<Self> {
        Self::open_existing(&self.ir_directory, self.target_sample_rate)
    }

    /// The rate IRs are resampled to.
    pub const fn sample_rate(&self) -> usize {
        self.target_sample_rate
    }

    pub fn get_first(&self) -> Result<Vec<f32>> {
        if self.available_ir_paths.is_empty() {
            return Err(anyhow!("available_ir_paths is empty"));
        }

        self.load_ir(&self.available_ir_paths[0].1)
    }

    pub fn load_by_name(&self, name: &str) -> Result<Vec<f32>> {
        for (ir_name, ir_path) in &self.available_ir_paths {
            if ir_name == name {
                return self.load_ir(ir_path);
            }
        }

        Err(anyhow!("ir name '{name}' not found"))
    }

    // available ir names returns a string list of impulse response names
    pub fn available_ir_names(&self) -> Vec<String> {
        self.available_ir_paths
            .iter()
            .map(|(name, _)| name.clone())
            .collect()
    }

    pub fn load_ir(&self, path: &Path) -> Result<Vec<f32>> {
        let reader = WavReader::open(path).context("Failed to open WAV file")?;
        self.decode_wav_reader(reader)
    }

    pub fn load_ir_from_bytes(&self, bytes: &[u8]) -> Result<Vec<f32>> {
        let cursor = std::io::Cursor::new(bytes);
        let reader = WavReader::new(cursor).context("Failed to read WAV from bytes")?;
        self.decode_wav_reader(reader)
    }

    fn decode_wav_reader<R: std::io::Read>(&self, reader: WavReader<R>) -> Result<Vec<f32>> {
        let spec = reader.spec();

        if reader.duration() as u64 > spec.sample_rate as u64 * MAX_IR_LENGTH_SECONDS {
            return Err(anyhow::anyhow!(
                "Failed to load IR as the IR is too long: {} seconds (max {}).",
                reader.duration() as f64 / spec.sample_rate as f64,
                MAX_IR_LENGTH_SECONDS
            ));
        }

        let samples: Vec<f32> = if spec.sample_format == hound::SampleFormat::Float {
            reader
                .into_samples::<f32>()
                .collect::<Result<Vec<_>, _>>()
                .context("Failed to read float samples")?
        } else {
            // i64: `1 << 31` is negative as an i32, which inverted 32-bit files.
            let max_val = (1_i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .into_samples::<i32>()
                .map(|s| s.map(|v| v as f32 / max_val))
                .collect::<Result<Vec<_>, _>>()
                .context("Failed to read integer samples")?
        };

        let mono = if spec.channels > 1 {
            samples
                .chunks(spec.channels as usize)
                .map(|c| c.iter().sum::<f32>() / spec.channels as f32)
                .collect()
        } else {
            samples
        };

        // Trim before resampling: afterwards the resampler's pre-ring hides the silence.
        let mono = skip_leading_silence(&mono)?;

        let source_rate = spec.sample_rate as usize;
        let resampled = if source_rate == self.target_sample_rate {
            log_truncation(mono.len(), max_ir_len(source_rate), source_rate);
            mono.to_vec()
        } else {
            debug!(
                "Resampling IR from {} Hz to {} Hz",
                spec.sample_rate, self.target_sample_rate
            );
            // Cut before resampling: resampling the seconds `prepare_ir` drops was slow.
            let keep = (DEFAULT_MAX_IR_MS * source_rate).div_ceil(1000);
            log_truncation(mono.len(), keep, source_rate);
            let mono = &mono[..mono.len().min(keep + RESAMPLE_MARGIN)];

            // Zeros ahead of the IR give the resampler room for its pre-ring.
            let mut padded = vec![0.0; RESAMPLE_PRE_RING];
            padded.extend_from_slice(mono);
            resample(&padded, spec.sample_rate, self.target_sample_rate as u32)?
        };

        prepare_ir(&resampled, self.target_sample_rate)
    }

    pub fn scan_ir_directory(&mut self) -> Result<()> {
        if !self.ir_directory.exists() {
            fs::create_dir_all(&self.ir_directory).context("Failed to create IR directory")?;
            warn!("IR directory created at {}", self.ir_directory.display());
            return Ok(());
        }

        self.available_ir_paths.clear();
        let base = self.ir_directory.clone();
        self.scan_recursive(&base, &base)?;

        self.available_ir_paths.sort_by(|a, b| {
            let a_sep_count = a.0.matches('/').count();
            let b_sep_count = b.0.matches('/').count();
            a_sep_count.cmp(&b_sep_count).then_with(|| a.0.cmp(&b.0))
        });

        debug!(
            "Found {} impulse response files",
            self.available_ir_paths.len()
        );
        Ok(())
    }

    fn scan_recursive(&mut self, current_dir: &Path, base_dir: &Path) -> Result<()> {
        for entry in fs::read_dir(current_dir)? {
            let entry = entry?;
            let path = entry.path();

            if path.is_dir() {
                self.scan_recursive(&path, base_dir)?;
            } else if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
            {
                let relative_path = path
                    .strip_prefix(base_dir)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");

                self.available_ir_paths.push((relative_path, path));
            }
        }
        Ok(())
    }
}

/// Turn decoded samples into convolver coefficients: trim silence, cap the length at
/// `DEFAULT_MAX_IR_MS`, then scale to unity gain across `UNITY_BAND_HZ` (not to a sample
/// peak, which says nothing about how loud the cab is).
fn prepare_ir(samples: &[f32], sample_rate: usize) -> Result<Vec<f32>> {
    let samples = skip_leading_silence(samples)?;
    let threshold = peak_of(samples) * SILENCE_RATIO;

    let max_len = max_ir_len(sample_rate);
    let mut ir = samples[..samples.len().min(max_len)].to_vec();
    while ir.last().is_some_and(|x| x.abs() <= threshold) {
        ir.pop();
    }

    // Measure at peak 1.0: squaring the samples of a very quiet file underflows f32.
    let peak = peak_of(&ir);
    for sample in &mut ir {
        *sample /= peak;
    }

    // By Parseval this is the RMS response over the whole spectrum.
    let full_band_gain = ir.iter().map(|x| x * x).sum::<f32>().sqrt();
    let band_gain = band_rms_gain(&ir, sample_rate)?;
    if !band_gain.is_finite() || band_gain < full_band_gain * MIN_BAND_SHARE {
        return Err(anyhow!(
            "IR has too little response between {} Hz and {} Hz to be a cabinet",
            UNITY_BAND_HZ.0,
            UNITY_BAND_HZ.1
        ));
    }

    for sample in &mut ir {
        *sample /= band_gain;
    }

    Ok(ir)
}

/// Longest IR the convolver gets, in samples at `sample_rate`.
const fn max_ir_len(sample_rate: usize) -> usize {
    sample_rate * DEFAULT_MAX_IR_MS / 1000
}

/// Log the cap once, in source samples (the resampling path cuts before resampling).
fn log_truncation(source_len: usize, kept: usize, source_rate: usize) {
    if source_len > kept {
        info!(
            "IR truncated from {source_len} to {kept} source samples at {source_rate} Hz \
             ({DEFAULT_MAX_IR_MS} ms)"
        );
    }
}

fn peak_of(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0_f32, |m, x| m.max(x.abs()))
}

/// Drop the samples ahead of the first one above `SILENCE_RATIO` of the peak.
fn skip_leading_silence(samples: &[f32]) -> Result<&[f32]> {
    // Checked per sample: `f32::max` skips NaN, so the peak alone would miss it.
    if samples.iter().any(|x| !x.is_finite()) {
        return Err(anyhow!("IR contains invalid (non-finite) samples"));
    }
    let peak = peak_of(samples);
    if peak <= 0.0 {
        return Err(anyhow!("IR is silent"));
    }

    let threshold = peak * SILENCE_RATIO;
    let start = samples
        .iter()
        .position(|x| x.abs() > threshold)
        .unwrap_or(0);
    Ok(&samples[start..])
}

/// RMS magnitude of the IR's frequency response across `UNITY_BAND_HZ`.
fn band_rms_gain(ir: &[f32], sample_rate: usize) -> Result<f32> {
    let fft_len = ir.len().next_power_of_two().max(MIN_RESPONSE_FFT_LEN);
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(fft_len);

    let mut padded = fft.make_input_vec();
    padded[..ir.len()].copy_from_slice(ir);
    let mut spectrum = fft.make_output_vec();
    fft.process(&mut padded, &mut spectrum)
        .map_err(|e| anyhow!("IR response FFT failed: {e}"))?;

    let bin_hz = sample_rate as f32 / fft_len as f32;
    let lo = (UNITY_BAND_HZ.0 / bin_hz).ceil() as usize;
    let hi = ((UNITY_BAND_HZ.1 / bin_hz).floor() as usize).min(spectrum.len() - 1);
    if lo > hi {
        return Err(anyhow!("sample rate {sample_rate} Hz is too low for an IR"));
    }

    let band = &spectrum[lo..=hi];
    let power: f64 = band.iter().map(|c| f64::from(c.norm_sqr())).sum();
    Ok((power / band.len() as f64).sqrt() as f32)
}

/// Resample `samples` from `from_rate` to `to_rate`, time-aligned with the input: the
/// resampler's own delay is trimmed off the front and its tail is flushed out the back.
fn resample(samples: &[f32], from_rate: u32, to_rate: u32) -> Result<Vec<f32>> {
    if from_rate == to_rate {
        return Ok(samples.to_vec());
    }

    let ratio = to_rate as f64 / from_rate as f64;

    let params = SincInterpolationParameters {
        sinc_len: RESAMPLE_SINC_LEN,
        f_cutoff: Some(0.95),
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 256,
        window: WindowFunction::BlackmanHarris2,
    };

    let mut resampler =
        Async::<f32>::new_sinc(ratio, 1.0, &params, RESAMPLE_CHUNK, 1, FixedAsync::Input)?;

    let input = vec![samples.to_vec()];
    let input_adapter = SequentialSliceOfVecs::new(&input, 1, samples.len())
        .map_err(|e| anyhow!("resampler input adapter: {e:?}"))?;

    let out_frames = resampler.process_all_needed_output_len(samples.len());
    let mut output = vec![vec![0.0f32; out_frames]; 1];
    let mut output_adapter = SequentialSliceOfVecs::new_mut(&mut output, 1, out_frames)
        .map_err(|e| anyhow!("resampler output adapter: {e:?}"))?;

    // `process_all_into_buffer` compensates for the resampler delay; a single
    // `process_into_buffer` call does not, and left it in the IR as latency.
    let (_, frames_written) = resampler.process_all_into_buffer(
        &input_adapter,
        &mut output_adapter,
        samples.len(),
        None,
    )?;

    let mut resampled = output
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("Resampling failed"))?;
    resampled.truncate(frames_written);
    Ok(resampled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::cabinet::DEFAULT_MAX_IR_MS;
    use tempfile::TempDir;

    #[test]
    fn test_scan_ir_directory_finds_wavs() -> anyhow::Result<()> {
        let tmp = TempDir::new()?;
        let ir_dir = tmp.path().join("irs");
        std::fs::create_dir_all(ir_dir.join("nested"))?;

        std::fs::write(ir_dir.join("a.wav"), "")?;
        std::fs::write(ir_dir.join("nested").join("b.wav"), "")?;

        let mut cab = IrLoader::new(&ir_dir, 48000)?;
        cab.scan_ir_directory()?;

        let names = cab
            .available_ir_paths
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<&str>>();
        assert_eq!(names, vec!["a.wav", "nested/b.wav"]);

        Ok(())
    }

    #[test]
    fn test_resample_halves_length() -> anyhow::Result<()> {
        let input: Vec<f32> = (0..48000).map(|x| (x as f32).sin()).collect();
        let output = resample(&input, 48000, 24000)?;

        // It's not guarenteed to be exactly half but it should be approximately
        assert!(output.len() > 23000 && output.len() < 25000);
        Ok(())
    }

    #[test]
    fn test_resample_same_rate_unchanged() -> anyhow::Result<()> {
        let input: Vec<f32> = (0..1000).map(|x| (x as f32).sin()).collect();
        let output = resample(&input, 48000, 48000)?;

        assert_eq!(output.len(), input.len());
        assert_eq!(output, input);
        Ok(())
    }

    fn wav_bytes(samples: &[f32], sample_rate: u32) -> Vec<u8> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut cursor = std::io::Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(&mut cursor, spec).unwrap();
        for &s in samples {
            writer.write_sample(s).unwrap();
        }
        writer.finalize().unwrap();
        cursor.into_inner()
    }

    fn loader_at(sample_rate: usize) -> (TempDir, IrLoader) {
        let tmp = TempDir::new().unwrap();
        let loader = IrLoader::new(tmp.path(), sample_rate).unwrap();
        (tmp, loader)
    }

    /// A cab-shaped response defined in continuous time, so sampling it at any
    /// rate describes the same waveform: a few decaying resonances, 40 ms long.
    fn cab_ir(sample_rate: u32) -> Vec<f32> {
        let modes = [
            (110.0_f32, 0.008_f32, 0.6_f32),
            (900.0, 0.003, 0.5),
            (2800.0, 0.0015, 1.0),
        ];
        (0..sample_rate * 40 / 1000)
            .map(|n| {
                let t = n as f32 / sample_rate as f32;
                modes
                    .iter()
                    .map(|&(hz, tau, amp)| {
                        amp * (-t / tau).exp() * (std::f32::consts::TAU * hz * t).cos()
                    })
                    .sum::<f32>()
                    * 0.3
            })
            .collect()
    }

    /// |H(f)| by direct DTFT evaluation — deliberately not the FFT the loader uses.
    fn gain_at(ir: &[f32], hz: f64, sample_rate: usize) -> f64 {
        let w = std::f64::consts::TAU * hz / sample_rate as f64;
        let (re, im) = ir.iter().enumerate().fold((0.0, 0.0), |(re, im), (n, &h)| {
            let phase = w * n as f64;
            (
                f64::from(h).mul_add(phase.cos(), re),
                f64::from(h).mul_add(-phase.sin(), im),
            )
        });
        re.hypot(im)
    }

    fn band_rms_gain(ir: &[f32], sample_rate: usize) -> f64 {
        let steps = 400;
        let power: f64 = (0..=steps)
            .map(|i| {
                gain_at(
                    ir,
                    80.0 + (5000.0 - 80.0) * f64::from(i) / f64::from(steps),
                    sample_rate,
                )
                .powi(2)
            })
            .sum();
        (power / f64::from(steps + 1)).sqrt()
    }

    fn db(gain: f64) -> f64 {
        20.0 * gain.log10()
    }

    /// The reported bug: a peak-normalised IR had ~+14 dB of gain where a guitar
    /// lives, so the cab needed its level pulled to 10% to sound level.
    #[test]
    fn loaded_ir_has_unity_gain_across_guitar_band() {
        let (_tmp, loader) = loader_at(48_000);
        let ir = loader
            .load_ir_from_bytes(&wav_bytes(&cab_ir(48_000), 48_000))
            .unwrap();

        let gain_db = db(band_rms_gain(&ir, 48_000));
        assert!(
            gain_db.abs() < 0.2,
            "in-band gain should be 0 dB, got {gain_db:+.2} dB"
        );
    }

    #[test]
    fn ir_level_does_not_depend_on_file_level() {
        let (_tmp, loader) = loader_at(48_000);
        let quiet: Vec<f32> = cab_ir(48_000).iter().map(|s| s * 0.01).collect();
        let loud = loader
            .load_ir_from_bytes(&wav_bytes(&cab_ir(48_000), 48_000))
            .unwrap();
        let quiet = loader
            .load_ir_from_bytes(&wav_bytes(&quiet, 48_000))
            .unwrap();

        let diff_db = db(gain_at(&loud, 1000.0, 48_000) / gain_at(&quiet, 1000.0, 48_000));
        assert!(
            diff_db.abs() < 0.01,
            "file level leaked through: {diff_db:+.3} dB"
        );
    }

    /// The same file must be the same cab at every engine rate. Peak
    /// normalisation made it 6 dB louder at 96 kHz than at 48 kHz.
    #[test]
    fn ir_level_does_not_depend_on_engine_sample_rate() {
        let file = wav_bytes(&cab_ir(96_000), 96_000);
        let (_a, at_48k) = loader_at(48_000);
        let (_b, at_96k) = loader_at(96_000);
        let ir_48k = at_48k.load_ir_from_bytes(&file).unwrap();
        let ir_96k = at_96k.load_ir_from_bytes(&file).unwrap();

        for hz in [110.0, 900.0, 2800.0] {
            let diff_db = db(gain_at(&ir_96k, hz, 96_000) / gain_at(&ir_48k, hz, 48_000));
            assert!(
                diff_db.abs() < 0.3,
                "{hz} Hz: 96k vs 48k differ by {diff_db:+.2} dB"
            );
        }
    }

    /// Resampling must not shift the IR later (latency) or drop its tail.
    #[test]
    fn resample_keeps_timing_and_length() -> anyhow::Result<()> {
        // Longer than `RESAMPLE_CHUNK`, so the multi-chunk path real IRs take is covered.
        let mut input = vec![0.0_f32; 5000];
        input[100] = 1.0;
        input[3000] = -1.0;
        let output = resample(&input, 44_100, 48_000)?;

        let peak_near = |centre: usize| {
            (centre - 20..centre + 20)
                .max_by(|&a, &b| output[a].abs().total_cmp(&output[b].abs()))
                .unwrap()
        };
        // 100 * 48000 / 44100 = 108.8 and 3000 * 48000 / 44100 = 3265.3
        let (first, second) = (peak_near(109), peak_near(3265));
        assert!((108..=110).contains(&first), "impulse moved to {first}");
        assert!((3264..=3266).contains(&second), "impulse moved to {second}");
        assert!(output[second] < 0.0, "polarity lost");
        // 5000 * 48000 / 44100 = 5442.2
        assert!(
            (5442..=5443).contains(&output.len()),
            "length {}",
            output.len()
        );
        Ok(())
    }

    #[test]
    fn loaded_ir_is_trimmed_and_capped() {
        let (_tmp, loader) = loader_at(48_000);
        // 10 ms of silence, then 200 ms of decaying noise.
        let mut seed = 0x2545_f491_u32;
        let mut samples = vec![0.0_f32; 480];
        samples.extend((0..9600).map(|n| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 8) as f32 / (1 << 23) as f32 - 1.0;
            noise * (-(n as f32) / 2000.0).exp()
        }));
        let ir = loader
            .load_ir_from_bytes(&wav_bytes(&samples, 48_000))
            .unwrap();

        assert!(ir[0] != 0.0, "leading silence should be trimmed");
        assert_eq!(ir.len(), 48_000 * DEFAULT_MAX_IR_MS / 1000);
    }

    /// Resampling must not change the cab. Cutting the resampler's pre-ring off
    /// right at the IR's first sample cost several dB at some frequencies.
    #[test]
    fn resampled_ir_keeps_its_response() {
        for (from, to) in [(48_000, 96_000), (44_100, 48_000), (96_000, 48_000)] {
            let file = wav_bytes(&cab_ir(from), from);
            let (_a, native_loader) = loader_at(from as usize);
            let (_b, resampling_loader) = loader_at(to);
            let native = native_loader.load_ir_from_bytes(&file).unwrap();
            let resampled = resampling_loader.load_ir_from_bytes(&file).unwrap();

            let worst_db = (0..=246)
                .map(|i| 20.0_f64.mul_add(f64::from(i), 80.0))
                .map(|hz| {
                    db(gain_at(&resampled, hz, to) / gain_at(&native, hz, from as usize)).abs()
                })
                .fold(0.0, f64::max);
            assert!(
                worst_db < 0.3,
                "{from} -> {to} Hz: response off by {worst_db:.2} dB"
            );
        }
    }

    /// Silence ahead of the impulse is latency. Trimming it after resampling left
    /// most of it in, because the resampler's pre-ring is not silent.
    #[test]
    fn leading_silence_is_trimmed_at_every_engine_rate() {
        let mut samples = vec![0.0_f32; 220]; // 5 ms at 44.1 kHz
        samples.extend(cab_ir(44_100));
        let file = wav_bytes(&samples, 44_100);

        for sample_rate in [44_100, 48_000, 96_000] {
            let (_tmp, loader) = loader_at(sample_rate);
            let ir = loader.load_ir_from_bytes(&file).unwrap();
            let peak = ir.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
            let onset = ir.iter().position(|x| x.abs() > 0.1 * peak).unwrap();
            // Nothing but the resampler's short pre-ring may precede the IR.
            let onset_ms = onset as f32 * 1000.0 / sample_rate as f32;
            assert!(
                onset_ms < 0.25,
                "{sample_rate} Hz: IR starts {onset_ms:.2} ms late"
            );
        }
    }

    /// The loader before IR-TRUNC, kept as the reference: resample the whole
    /// source, then let `prepare_ir` cut it to `DEFAULT_MAX_IR_MS`.
    fn load_resampling_whole(samples: &[f32], from: u32, to: usize) -> Vec<f32> {
        let mono = skip_leading_silence(samples).unwrap();
        let resampled = if from as usize == to {
            mono.to_vec()
        } else {
            let mut padded = vec![0.0; RESAMPLE_PRE_RING];
            padded.extend_from_slice(mono);
            resample(&padded, from, to as u32).unwrap()
        };
        prepare_ir(&resampled, to).unwrap()
    }

    /// 5 ms of silence, then `seconds` of noise decaying with a 0.3 s time constant.
    fn long_room_ir(sample_rate: u32, seconds: f32) -> Vec<f32> {
        let mut seed = 0x9e37_79b9_u32;
        let mut samples = vec![0.0_f32; sample_rate as usize / 200];
        samples.extend((0..(sample_rate as f32 * seconds) as usize).map(|n| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 8) as f32 / (1 << 23) as f32 - 1.0;
            noise * (-(n as f32) / (0.3 * sample_rate as f32)).exp()
        }));
        samples
    }

    /// Cutting a long IR before resampling must give the convolver the IR that
    /// resampling it whole and cutting afterwards gave.
    #[test]
    fn long_ir_cut_before_resampling_matches_whole_resample() {
        for (from, to) in [(44_100, 48_000), (96_000, 48_000), (48_000, 96_000)] {
            let samples = long_room_ir(from, 1.0);
            let (_tmp, loader) = loader_at(to);
            let new = loader
                .load_ir_from_bytes(&wav_bytes(&samples, from))
                .unwrap();
            let old = load_resampling_whole(&samples, from, to);

            assert!(
                new.len().abs_diff(old.len()) <= 1,
                "{from} -> {to} Hz: length {} vs {}",
                new.len(),
                old.len()
            );
            let peak = old.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
            let worst = new
                .iter()
                .zip(&old)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(
                worst <= 1e-5 * peak,
                "{from} -> {to} Hz: differs by {:.2e} of peak",
                worst / peak
            );
        }
    }

    /// Nothing changes where nothing is resampled or nothing is cut.
    #[test]
    fn same_rate_and_short_irs_load_exactly_as_before() {
        let long = long_room_ir(48_000, 1.0);
        let (_tmp, loader) = loader_at(48_000);
        let new = loader
            .load_ir_from_bytes(&wav_bytes(&long, 48_000))
            .unwrap();
        assert_eq!(new, load_resampling_whole(&long, 48_000, 48_000));

        for (from, to) in [(44_100, 48_000), (96_000, 48_000), (48_000, 48_000)] {
            let short = cab_ir(from);
            let (_tmp, loader) = loader_at(to);
            let new = loader.load_ir_from_bytes(&wav_bytes(&short, from)).unwrap();
            assert_eq!(
                new,
                load_resampling_whole(&short, from, to),
                "{from} -> {to} Hz"
            );
        }
    }

    /// `1 << 31` as an `i32` is negative, which used to flip 32-bit integer files.
    #[test]
    fn int32_wav_keeps_its_polarity() {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Int,
        };
        let mut cursor = std::io::Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(&mut cursor, spec).unwrap();
        for n in 0..512 {
            let decay = (-(n as f32) / 40.0).exp();
            writer.write_sample((decay * 1.0e9) as i32).unwrap();
        }
        writer.finalize().unwrap();

        let (_tmp, loader) = loader_at(48_000);
        let ir = loader.load_ir_from_bytes(&cursor.into_inner()).unwrap();
        assert!(ir[0] > 0.0, "positive impulse loaded as {}", ir[0]);
    }

    #[test]
    fn scan_finds_uppercase_wav_extension() -> anyhow::Result<()> {
        let tmp = TempDir::new()?;
        std::fs::write(tmp.path().join("loud.WAV"), "")?;
        std::fs::write(tmp.path().join("notes.txt"), "")?;

        let loader = IrLoader::new(tmp.path(), 48_000)?;
        assert_eq!(loader.available_ir_names(), vec!["loud.WAV"]);
        Ok(())
    }

    /// Squaring the samples of a very quiet file underflows f32; measured at
    /// that scale the response read as zero and the IR came out as `inf`.
    #[test]
    fn very_quiet_ir_loads_at_unity() {
        let (_tmp, loader) = loader_at(48_000);
        let quiet: Vec<f32> = cab_ir(48_000).iter().map(|s| s * 1e-25).collect();
        let ir = loader
            .load_ir_from_bytes(&wav_bytes(&quiet, 48_000))
            .unwrap();

        assert!(ir.iter().all(|s| s.is_finite()), "non-finite coefficients");
        let gain_db = db(band_rms_gain(&ir, 48_000));
        assert!(gain_db.abs() < 0.2, "in-band gain {gain_db:+.2} dB");
    }

    /// Not a cab: level-matching this would put ~+40 dB on its 10 kHz ring.
    #[test]
    fn out_of_band_file_is_rejected() {
        let (_tmp, loader) = loader_at(48_000);
        let tone: Vec<f32> = (0..2400)
            .map(|n| {
                let t = n as f32 / 48_000.0;
                (-t / 0.005).exp() * (std::f32::consts::TAU * 10_000.0 * t).cos()
            })
            .collect();
        let err = loader
            .load_ir_from_bytes(&wav_bytes(&tone, 48_000))
            .unwrap_err();
        assert!(err.to_string().contains("cabinet"), "{err}");
    }

    #[test]
    fn single_sample_ir_is_a_unity_passthrough() {
        let (_tmp, loader) = loader_at(48_000);
        let ir = loader
            .load_ir_from_bytes(&wav_bytes(&[0.0, 0.5, 0.0, 0.0], 48_000))
            .unwrap();
        assert_eq!(ir.len(), 1);
        assert!((ir[0] - 1.0).abs() < 1e-4, "got {}", ir[0]);
    }

    #[test]
    fn non_finite_samples_are_rejected_as_invalid() {
        let (_tmp, loader) = loader_at(48_000);
        let mut samples = cab_ir(48_000);
        samples[10] = f32::NAN;
        let err = loader
            .load_ir_from_bytes(&wav_bytes(&samples, 48_000))
            .unwrap_err();
        assert!(err.to_string().contains("invalid"), "{err}");
    }

    #[test]
    fn silent_ir_is_rejected() {
        let (_tmp, loader) = loader_at(48_000);
        assert!(
            loader
                .load_ir_from_bytes(&wav_bytes(&[0.0; 256], 48_000))
                .is_err()
        );
    }

    /// A scratch folder under the build directory (never /tmp), removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../target/ir-loader-tests")
                .join(format!("{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_rescan_lists_a_file_added_after_the_first_scan() {
        let dir = Scratch::new("rescan-added");
        fs::write(dir.0.join("a.wav"), "").unwrap();
        let first = IrLoader::new(&dir.0, 48_000).unwrap();
        assert_eq!(first.available_ir_names(), ["a.wav"]);

        fs::create_dir(dir.0.join("room")).unwrap();
        fs::write(dir.0.join("room").join("b.wav"), "").unwrap();
        fs::remove_file(dir.0.join("a.wav")).unwrap();
        fs::write(dir.0.join("c.wav"), "").unwrap();
        // The first scan is a snapshot; the rescan is the folder as it is now.
        assert_eq!(first.available_ir_names(), ["a.wav"]);
        assert_eq!(
            first.rescanned().unwrap().available_ir_names(),
            ["c.wav", "room/b.wav"]
        );
    }

    #[test]
    fn a_missing_folder_is_an_error_that_names_it_and_does_not_create_it() {
        let dir = Scratch::new("rescan-missing");
        let gone = dir.0.join("not-here");
        let Err(err) = IrLoader::open_existing(&gone, 48_000) else {
            panic!("a missing folder opened");
        };
        let message = err.to_string();
        assert!(message.contains("not-here"), "{message}");
        assert!(message.contains("not found"), "{message}");
        assert!(!gone.exists(), "the folder was created");

        // The same through a loader whose folder went away after its scan.
        fs::create_dir(&gone).unwrap();
        let loader = IrLoader::new(&gone, 48_000).unwrap();
        fs::remove_dir(&gone).unwrap();
        assert!(loader.rescanned().is_err());
        assert!(!gone.exists(), "the rescan created the folder");
    }

    #[test]
    fn a_rescan_keeps_the_loaders_rate() {
        let dir = Scratch::new("rescan-rate");
        for rate in [44_100, 96_000] {
            let loader = IrLoader::new(&dir.0, rate).unwrap();
            assert_eq!(loader.sample_rate(), rate);
            assert_eq!(loader.rescanned().unwrap().sample_rate(), rate);
        }
        // And it decodes at that rate: 40 ms of a 48 kHz file is 1764 samples at 44.1 kHz.
        let at_44k = IrLoader::new(&dir.0, 44_100).unwrap().rescanned().unwrap();
        let ir = at_44k
            .load_ir_from_bytes(&wav_bytes(&cab_ir(48_000), 48_000))
            .unwrap();
        assert!((1755..=1775).contains(&ir.len()), "length {}", ir.len());
    }

    #[test]
    fn test_load_ir_from_bytes() -> anyhow::Result<()> {
        let tmp = TempDir::new()?;
        let ir_dir = tmp.path().join("irs");
        std::fs::create_dir_all(&ir_dir)?;

        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = hound::WavWriter::new(&mut cursor, spec)?;
            for i in 0..100 {
                writer.write_sample(((i as f32) / 100.0).sin())?;
            }
            writer.finalize()?;
        }
        let wav_bytes = cursor.into_inner();

        let loader = IrLoader::new(&ir_dir, 48000)?;
        let samples = loader.load_ir_from_bytes(&wav_bytes)?;

        // The first sample is sin(0) = 0, which is trimmed as leading silence.
        assert_eq!(samples.len(), 99);
        Ok(())
    }
}
