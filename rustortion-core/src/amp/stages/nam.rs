use crate::math::MulAdd;
use log::warn;
use nam_rs::{Model, NamModel};
use serde::{Deserialize, Serialize};

use crate::amp::stages::Stage;
use crate::amp::stages::common::{db_to_lin, finite_or};
use crate::nam::registry;

/// Valid range for the input/output gain knobs, matching the UI and plugin params.
const GAIN_DB_MIN: f32 = -24.0;
const GAIN_DB_MAX: f32 = 24.0;

/// `process_block` runs the model in chunks of this many samples, so the `dry`
/// scratch is sized once at construction whatever block length the engine passes.
const NAM_CHUNK: usize = 512;

/// Normalize target in dBFS RMS, as `targetLoudness` in NeuralAmpModelerPlugin's
/// `NeuralAmpModeler.cpp` (`_SetOutputGain`).
pub const NORMALIZE_TARGET_DBFS: f32 = -18.0;

/// Offset in dB that brings a model's metadata `loudness` to [`NORMALIZE_TARGET_DBFS`],
/// clamped to the knob range so bogus metadata can't blow up the gain.
#[must_use]
pub fn normalization_offset_db(loudness_dbfs: Option<f32>) -> Option<f32> {
    loudness_dbfs
        .filter(|l| l.is_finite())
        .map(|l| (NORMALIZE_TARGET_DBFS - l).clamp(GAIN_DB_MIN, GAIN_DB_MAX))
}

/// Linear normalization gain; unity when disabled or the model records no loudness.
#[must_use]
pub fn normalization_gain(normalize: bool, loudness_dbfs: Option<f32>) -> f32 {
    match normalization_offset_db(loudness_dbfs) {
        Some(offset) if normalize => db_to_lin(offset),
        _ => 1.0,
    }
}

/// A Neural Amp Modeler stage running a `.nam` model of any supported architecture
/// (WaveNet or LSTM), via the architecture-agnostic [`nam_rs::Model`].
///
/// With no model loaded the stage is a passthrough. Input/output gain are applied
/// around the model and the wet output is blended with the dry signal via `mix`.
pub struct NamStage {
    model: Option<Model>,
    input_gain: f32,
    output_gain: f32,
    /// Loudness normalization from model metadata, kept apart from `output_gain` so
    /// the knob reads back what the user set.
    normalization_gain: f32,
    mix: f32,
    /// Native sample rate of the loaded model (0.0 if none), for UI display.
    native_sample_rate: f32,
    /// True if the model's native rate differs from the engine rate.
    sample_rate_mismatch: bool,
    /// Dry signal of the current chunk, for the `mix` blend after the in-place
    /// `process_buffer`. Exactly [`NAM_CHUNK`] long from construction; never resized.
    dry: Vec<f32>,
}

impl NamStage {
    /// Every constructor goes through here, so `dry` is always [`NAM_CHUNK`] long.
    fn with_model(
        model: Option<Model>,
        (input_gain, output_gain, mix): (f32, f32, f32),
        normalization_gain: f32,
        native_sample_rate: f32,
        sample_rate_mismatch: bool,
    ) -> Self {
        Self {
            model,
            input_gain,
            output_gain,
            normalization_gain,
            mix,
            native_sample_rate,
            sample_rate_mismatch,
            dry: vec![0.0; NAM_CHUNK],
        }
    }

    fn passthrough(input_gain: f32, output_gain: f32, mix: f32) -> Self {
        Self::with_model(None, (input_gain, output_gain, mix), 1.0, 0.0, false)
    }

    /// Passthrough used when the model's native rate mismatches the engine rate.
    /// Carries the real native rate so the UI/params can report the bypass reason.
    fn bypassed_for_mismatch(
        input_gain: f32,
        output_gain: f32,
        mix: f32,
        native_sample_rate: f32,
    ) -> Self {
        Self::with_model(
            None,
            (input_gain, output_gain, mix),
            1.0,
            native_sample_rate,
            true,
        )
    }

    /// True when a model is loaded and running (not a passthrough or rate-mismatch bypass).
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.model.is_some()
    }
}

impl Stage for NamStage {
    fn process(&mut self, input: f32) -> f32 {
        let Some(model) = self.model.as_mut() else {
            return input;
        };
        let wet = model.process_sample(input * self.input_gain)
            * (self.output_gain * self.normalization_gain);
        self.mix.madd(wet - input, input)
    }

    fn process_block(&mut self, input: &mut [f32]) {
        let (input_gain, mix) = (self.input_gain, self.mix);
        let wet_gain = self.output_gain * self.normalization_gain;
        // No model → dry passthrough (matches `process`'s early return).
        let Self {
            model: Some(model),
            dry,
            ..
        } = self
        else {
            return;
        };

        // `process_buffer` is sequential, so fixed chunks give the same output as one call.
        for chunk in input.chunks_mut(NAM_CHUNK) {
            let dry = &mut dry[..chunk.len()];
            for (d, x) in dry.iter_mut().zip(chunk.iter_mut()) {
                *d = *x;
                *x *= input_gain;
            }
            model.process_buffer(chunk);
            // Output gain and wet/dry blend, same formula as `process`.
            for (x, &d) in chunk.iter_mut().zip(dry.iter()) {
                let wet = *x * wet_gain;
                *x = mix.madd(wet - d, d);
            }
        }
    }

    /// Returns the neural model to its initial conditions —
    /// [`nam_rs::Model::reset`] clears the WaveNet ring buffers / LSTM
    /// recurrent state (and every submodel of a slimmable model), allocating
    /// nothing. A passthrough or rate-mismatch bypass has no state at all.
    ///
    /// The `dry` scratch buffer is deliberately left alone: every sample of it
    /// that `process_block` reads is written earlier in the same call, and
    /// keeping the allocation is the whole point of holding it.
    fn reset(&mut self) {
        if let Some(model) = self.model.as_mut() {
            model.reset();
        }
    }

    fn set_parameter(&mut self, name: &str, value: f32) -> Result<(), &'static str> {
        match name {
            "input_gain_db" => {
                if (GAIN_DB_MIN..=GAIN_DB_MAX).contains(&value) {
                    self.input_gain = db_to_lin(value);
                    Ok(())
                } else {
                    Err("Input gain must be between -24 and 24 dB")
                }
            }
            "output_gain_db" => {
                if (GAIN_DB_MIN..=GAIN_DB_MAX).contains(&value) {
                    self.output_gain = db_to_lin(value);
                    Ok(())
                } else {
                    Err("Output gain must be between -24 and 24 dB")
                }
            }
            "mix" => {
                if (0.0..=1.0).contains(&value) {
                    self.mix = value;
                    Ok(())
                } else {
                    Err("Mix must be between 0.0 and 1.0")
                }
            }
            "native_sample_rate" | "sample_rate_mismatch" => Err("Parameter is read-only"),
            _ => Err("Unknown parameter"),
        }
    }

    fn get_parameter(&self, name: &str) -> Result<f32, &'static str> {
        match name {
            "input_gain_db" => Ok(20.0 * self.input_gain.log10()),
            "output_gain_db" => Ok(20.0 * self.output_gain.log10()),
            "mix" => Ok(self.mix),
            "native_sample_rate" => Ok(self.native_sample_rate),
            "sample_rate_mismatch" => Ok(f32::from(u8::from(self.sample_rate_mismatch))),
            _ => Err("Unknown parameter name"),
        }
    }
}

// --- Config ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NamConfig {
    /// Display name of the selected model, or `None` for passthrough.
    #[serde(default)]
    pub model_name: Option<String>,
    pub input_gain_db: f32,
    pub output_gain_db: f32,
    pub mix: f32,
    #[serde(default)]
    pub bypassed: bool,
    /// Level-match the model to [`NORMALIZE_TARGET_DBFS`] using its metadata loudness.
    #[serde(default = "default_normalize")]
    pub normalize: bool,
}

const fn default_normalize() -> bool {
    true
}

impl Default for NamConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl NamConfig {
    /// Also the fallback for non-finite gains and mix.
    pub const DEFAULT: Self = Self {
        model_name: None,
        input_gain_db: 0.0,
        output_gain_db: 0.0,
        mix: 1.0,
        bypassed: false,
        normalize: true,
    };

    fn clamped_gains(&self) -> (f32, f32, f32) {
        let d = Self::DEFAULT;
        (
            db_to_lin(
                finite_or(self.input_gain_db, d.input_gain_db).clamp(GAIN_DB_MIN, GAIN_DB_MAX),
            ),
            db_to_lin(
                finite_or(self.output_gain_db, d.output_gain_db).clamp(GAIN_DB_MIN, GAIN_DB_MAX),
            ),
            finite_or(self.mix, d.mix).clamp(0.0, 1.0),
        )
    }

    /// Build a runnable stage. Resolves the model from the global registry and
    /// allocates the model here (off the real-time thread). On any failure the
    /// stage falls back to passthrough with a warning.
    pub fn to_stage(&self, sample_rate: f32) -> NamStage {
        let (input_gain, output_gain, mix) = self.clamped_gains();

        let Some(name) = self.model_name.as_deref() else {
            return NamStage::passthrough(input_gain, output_gain, mix);
        };

        let Some(model) = registry::get(name) else {
            warn!("NAM model '{name}' not found in registry; using passthrough");
            return NamStage::passthrough(input_gain, output_gain, mix);
        };
        self.build(name, &model, sample_rate)
    }

    /// Build a stage around an already-resolved model.
    fn build(&self, name: &str, model: &NamModel, sample_rate: f32) -> NamStage {
        let (input_gain, output_gain, mix) = self.clamped_gains();

        let native_sample_rate = model.expected_sample_rate() as f32;
        if (native_sample_rate - sample_rate).abs() > 1.0 {
            // Resampling is intentionally avoided (too expensive on the RT path), so a
            // rate mismatch bypasses the model entirely: pass the dry signal through.
            warn!(
                "NAM model '{name}' native rate {native_sample_rate} Hz differs from engine \
                 rate {sample_rate} Hz; bypassing model (dry passthrough)"
            );
            return NamStage::bypassed_for_mismatch(
                input_gain,
                output_gain,
                mix,
                native_sample_rate,
            );
        }

        match Model::from_nam(model) {
            // Rates match (mismatch returned early above).
            Ok(runtime) => NamStage::with_model(
                Some(runtime),
                (input_gain, output_gain, mix),
                normalization_gain(self.normalize, model.loudness()),
                native_sample_rate,
                false,
            ),
            Err(e) => {
                warn!("Failed to build NAM model '{name}': {e}; using passthrough");
                NamStage::passthrough(input_gain, output_gain, mix)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn passthrough_when_no_model() {
        let stage = NamConfig::default().to_stage(48_000.0);
        let mut stage = stage;
        for x in [-1.0, 0.0, 0.25, 0.9] {
            assert_eq!(stage.process(x), x);
        }
    }

    #[test]
    fn mismatch_bypass_is_dry_passthrough() {
        // A rate-mismatch stage is built without a model but records the real native
        // rate and the mismatch flag. We construct it directly here because building a
        // real model requires loading a `.nam` file into the registry, which unit
        // tests can't do; this still verifies the RT-path passthrough contract and the
        // params reported to the UI.
        let mut stage =
            NamStage::bypassed_for_mismatch(db_to_lin(6.0), db_to_lin(-3.0), 0.5, 44_100.0);

        // No model runs: output is the dry input, with no gain or mix applied.
        for x in [-1.0, 0.0, 0.25, 0.9] {
            assert_eq!(stage.process(x), x);
        }

        assert!((stage.get_parameter("native_sample_rate").unwrap() - 44_100.0).abs() < 1e-3);
        assert!((stage.get_parameter("sample_rate_mismatch").unwrap() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn gain_and_mix_round_trip() {
        let mut stage = NamConfig::default().to_stage(48_000.0);
        stage.set_parameter("mix", 0.5).unwrap();
        assert!((stage.get_parameter("mix").unwrap() - 0.5).abs() < 1e-6);

        stage.set_parameter("input_gain_db", 6.0).unwrap();
        assert!((stage.get_parameter("input_gain_db").unwrap() - 6.0).abs() < 1e-3);

        assert!(stage.set_parameter("mix", 2.0).is_err());
        assert!(stage.set_parameter("native_sample_rate", 1.0).is_err());

        // Gains outside ±24 dB (and NaN) are rejected.
        assert!(stage.set_parameter("input_gain_db", 30.0).is_err());
        assert!(stage.set_parameter("output_gain_db", -30.0).is_err());
        assert!(stage.set_parameter("input_gain_db", f32::NAN).is_err());
    }

    #[test]
    fn normalization_gain_moves_loudness_to_target() {
        let db = |g: f32| 20.0 * g.log10();
        assert!((db(normalization_gain(true, Some(-10.0))) - -8.0).abs() < 1e-4);
        assert!((db(normalization_gain(true, Some(-30.0))) - 12.0).abs() < 1e-4);
        assert!((normalization_gain(true, Some(NORMALIZE_TARGET_DBFS)) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn normalization_gain_is_unity_when_off_or_without_metadata() {
        assert!((normalization_gain(false, Some(-30.0)) - 1.0).abs() < f32::EPSILON);
        assert!((normalization_gain(true, None) - 1.0).abs() < f32::EPSILON);
        assert!((normalization_gain(true, Some(f32::NAN)) - 1.0).abs() < f32::EPSILON);
        assert!((normalization_gain(true, Some(f32::INFINITY)) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn normalization_offset_is_clamped_to_knob_range() {
        assert_eq!(normalization_offset_db(Some(-80.0)), Some(GAIN_DB_MAX));
        assert_eq!(normalization_offset_db(Some(-1000.0)), Some(GAIN_DB_MAX));
        assert_eq!(normalization_offset_db(Some(30.0)), Some(GAIN_DB_MIN));
        assert!(normalization_gain(true, Some(-1000.0)).is_finite());
    }

    #[test]
    fn presets_without_normalize_field_load_with_it_on() {
        let json = r#"{"model_name":"amp","input_gain_db":0.0,"output_gain_db":0.0,"mix":1.0}"#;
        let cfg: NamConfig = serde_json::from_str(json).expect("old preset parses");
        assert!(cfg.normalize);
    }

    /// The vendored fixture, with `metadata` replaced so the test controls `loudness`.
    fn fixture_with_metadata(metadata: &serde_json::Value) -> NamModel {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reference_standard.nam");
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("fixture readable"))
                .expect("fixture is JSON");
        json["metadata"] = metadata.clone();
        NamModel::from_json_str(&json.to_string()).expect("fixture parses")
    }

    /// Normalization scales the wet signal only, identically in `process` and `process_block`.
    #[test]
    fn normalize_scales_wet_only_in_both_paths() {
        let model = fixture_with_metadata(&serde_json::json!({ "loudness": -26.0 }));
        let blended = NamConfig {
            output_gain_db: -3.0,
            mix: 0.5,
            ..NamConfig::default()
        };
        let wet_only = NamConfig {
            mix: 1.0,
            normalize: false,
            ..blended.clone()
        };
        let gain = db_to_lin(NORMALIZE_TARGET_DBFS - -26.0);

        let input: Vec<f32> = (0..256).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
        let mut wet = input.clone();
        wet_only
            .build("fixture", &model, 48_000.0)
            .process_block(&mut wet);
        let mut block = input.clone();
        blended
            .build("fixture", &model, 48_000.0)
            .process_block(&mut block);
        let mut per_sample = blended.build("fixture", &model, 48_000.0);

        for ((&x, &w), &b) in input.iter().zip(&wet).zip(&block) {
            let expected = blended.mix.mul_add(gain.mul_add(w, -x), x);
            let got = per_sample.process(x);
            assert!((got - expected).abs() < 1e-4, "process {got} != {expected}");
            assert!(
                (b - expected).abs() < 1e-4,
                "process_block {b} != {expected}"
            );
        }
    }

    #[test]
    fn normalized_output_scales_by_metadata_gain() {
        let loudness = -26.0;
        let model = fixture_with_metadata(&serde_json::json!({ "loudness": loudness }));
        let on = NamConfig {
            output_gain_db: -3.0,
            ..NamConfig::default()
        };
        let off = NamConfig {
            normalize: false,
            ..on.clone()
        };
        let mut normalized = on.build("fixture", &model, 48_000.0);
        let mut raw = off.build("fixture", &model, 48_000.0);
        assert!(normalized.is_active() && raw.is_active());
        // The knob still reads back the user's setting, not the folded-in total.
        assert!((normalized.get_parameter("output_gain_db").unwrap() - -3.0).abs() < 1e-4);

        let input: Vec<f32> = (0..256).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
        let mut block_norm = input.clone();
        let mut block_raw = input.clone();
        normalized.process_block(&mut block_norm);
        raw.process_block(&mut block_raw);

        let expected = db_to_lin(NORMALIZE_TARGET_DBFS - loudness);
        let mut checked = 0;
        for (&n, &r) in block_norm.iter().zip(&block_raw) {
            if r.abs() > 1e-4 {
                assert!(
                    (n / r - expected).abs() < 1e-3,
                    "ratio {} != {expected}",
                    n / r
                );
                checked += 1;
            }
        }
        assert!(
            checked > 100,
            "fixture produced too little output to compare"
        );

        // Without metadata, normalize has nothing to act on.
        let bare = fixture_with_metadata(&serde_json::Value::Null);
        let mut unmeta = on.build("fixture", &bare, 48_000.0);
        let mut block_bare = input;
        unmeta.process_block(&mut block_bare);
        assert_eq!(block_bare, block_raw);
    }

    /// Chunking inside `process_block` is invisible: any host block size gives the same
    /// output as one long block. Bitwise, because every output sample runs the same ops.
    #[test]
    fn block_size_does_not_change_output() {
        let model = fixture_with_metadata(&serde_json::json!({ "loudness": -20.0 }));
        let config = NamConfig {
            input_gain_db: 6.0,
            output_gain_db: -3.0,
            mix: 0.5,
            ..NamConfig::default()
        };
        let input: Vec<f32> = (0..4096)
            .map(|i| {
                let t = i as f32;
                0.3f32.mul_add((t * 0.05).sin(), 0.1 * (t * 0.31).cos())
            })
            .collect();

        let mut reference = input.clone();
        let mut whole = config.build("fixture", &model, 48_000.0);
        assert!(whole.is_active());
        whole.process_block(&mut reference);
        assert!(reference.iter().any(|&y| y.abs() > 1e-3), "model is silent");

        // The pre-chunking path: one `process_buffer` call over the whole input.
        let mut bare = config.build("fixture", &model, 48_000.0);
        let wet_gain = bare.output_gain * bare.normalization_gain;
        let mut unchunked: Vec<f32> = input.iter().map(|x| x * bare.input_gain).collect();
        bare.model
            .as_mut()
            .expect("model")
            .process_buffer(&mut unchunked);
        for (x, &d) in unchunked.iter_mut().zip(&input) {
            let wet = *x * wet_gain;
            *x = bare.mix.mul_add(wet - d, d);
        }
        for (i, (r, u)) in reference.iter().zip(&unchunked).enumerate() {
            assert!(
                r.to_bits() == u.to_bits(),
                "sample {i}: chunked {r} != single process_buffer {u}"
            );
        }

        for block in [1, 64, 511, 512, 513] {
            let mut stage = config.build("fixture", &model, 48_000.0);
            let mut got = input.clone();
            for chunk in got.chunks_mut(block) {
                stage.process_block(chunk);
            }
            for (i, (r, g)) in reference.iter().zip(&got).enumerate() {
                assert!(
                    r.to_bits() == g.to_bits(),
                    "block {block}, sample {i}: one block {r} != chunked {g}"
                );
            }
        }
    }

    /// `process_block` (batched `process_buffer` + gain/mix wrapper) must match the
    /// per-sample `process` path bit-for-bit (within float tolerance). Uses the vendored
    /// MIT reference model in `tests/fixtures/`, so this runs in CI.
    #[test]
    fn block_matches_per_sample_with_real_model() {
        use crate::nam::{NamLoader, registry};

        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let Ok(loader) = NamLoader::new(&dir) else {
            return;
        };
        registry::init_from_loader(&loader);
        let Some(name) = registry::available_names().into_iter().next() else {
            eprintln!("skipping NAM parity test: no model available");
            return;
        };

        let config = NamConfig {
            model_name: Some(name),
            input_gain_db: 6.0,
            output_gain_db: -3.0,
            mix: 0.5,
            bypassed: false,
            normalize: true,
        };

        // Two stages from the same config evolve identical internal state given the
        // same input, so per-sample and block paths should agree.
        let mut per_sample = config.to_stage(48_000.0);
        let mut block = config.to_stage(48_000.0);
        if !per_sample.is_active() {
            eprintln!("skipping NAM parity test: model bypassed at 48 kHz");
            return;
        }

        // A non-trivial signal so gain/mix differences would show up.
        let input: Vec<f32> = (0..256)
            .map(|i| {
                let t = i as f32;
                0.3f32.mul_add((t * 0.05).sin(), 0.1 * (t * 0.31).cos())
            })
            .collect();

        let expected: Vec<f32> = input.iter().map(|&x| per_sample.process(x)).collect();
        let mut got = input; // moved: input is not needed after this
        block.process_block(&mut got);

        for (i, (e, g)) in expected.iter().zip(got.iter()).enumerate() {
            assert!(
                (e - g).abs() < 1e-5,
                "mismatch at {i}: per-sample={e}, block={g}"
            );
        }
    }
}
