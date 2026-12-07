#![allow(clippy::float_cmp, clippy::needless_pass_by_value)]

//! NG-1: legacy noise-gate presets (`ratio` + one-pole release τ) load as Range + time to close.
//! Expected values are the literals of the approach note (§3, §7), not computed here.

use rustortion_core::amp::stages::noise_gate::NoiseGateConfig;
use rustortion_core::preset::{Preset, StageConfig};
use serde_json::{Value, json};

fn gate(value: Value) -> NoiseGateConfig {
    let StageConfig::NoiseGate(cfg) = serde_json::from_value(json!({ "NoiseGate": value }))
        .unwrap_or_else(|e| panic!("gate did not load: {e}"))
    else {
        panic!("not a gate");
    };
    cfg
}

fn assert_gate(cfg: &NoiseGateConfig, range_db: f32, release_ms: f32, what: &str) {
    assert!(
        (cfg.range_db - range_db).abs() < 1e-3,
        "{what}: range {}",
        cfg.range_db
    );
    assert!(
        (cfg.release_ms - release_ms).abs() < 0.01,
        "{what}: release {}",
        cfg.release_ms
    );
}

fn legacy(ratio: f32, release_ms: f32) -> Value {
    json!({
        "threshold_db": -20.0,
        "ratio": ratio,
        "attack_ms": 1.4,
        "hold_ms": 10.0,
        "release_ms": release_ms
    })
}

#[test]
fn legacy_gate_loads_converted() {
    let cfg = gate(legacy(10.0, 100.0));
    assert_gate(&cfg, -20.0, 430.08, "10:1 τ100");
    assert_eq!(cfg.threshold_db, -20.0);
    assert_eq!(cfg.attack_ms, 1.4);
    assert_eq!(cfg.hold_ms, 10.0);
    assert!(!cfg.bypassed);

    assert_gate(&gate(legacy(100.0, 1000.0)), -40.0, 6_698.70, "100:1 τ1000");
    assert_gate(
        &gate(legacy(1000.0, 100.0)),
        -60.0,
        901.03,
        "1000:1, past the old UI cap",
    );
    assert_gate(&gate(legacy(0.5, 100.0)), 0.0, 100.0, "boosting ratio");
}

#[test]
fn saving_writes_range_db_and_never_ratio() {
    let saved = serde_json::to_value(StageConfig::NoiseGate(gate(legacy(10.0, 100.0)))).unwrap();
    let obj = saved["NoiseGate"].as_object().unwrap();
    assert!(obj.contains_key("range_db"), "{saved}");
    assert!(!obj.contains_key("ratio"), "{saved}");
    let keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    assert_eq!(
        keys.len(),
        6,
        "unexpected keys {keys:?}: threshold_db range_db attack_ms hold_ms release_ms bypassed"
    );
}

#[test]
fn legacy_save_load_is_idempotent() {
    let once = gate(legacy(10.0, 100.0));
    let saved = serde_json::to_value(once).unwrap();
    let twice = gate(saved.clone());
    // 430.08, not ×4.3 again.
    assert_gate(&twice, -20.0, 430.08, "re-loaded");
    assert_eq!(serde_json::to_value(twice).unwrap(), saved);
}

#[test]
fn range_db_wins_over_ratio_and_release_is_verbatim() {
    let cfg = gate(json!({
        "threshold_db": -40.0,
        "range_db": -30.0,
        "ratio": 10.0,
        "attack_ms": 0.5,
        "hold_ms": 10.0,
        "release_ms": 100.0
    }));
    assert_eq!(cfg.range_db, -30.0);
    assert_eq!(cfg.release_ms, 100.0);
}

/// A null `range_db` counts as absent, so the legacy `ratio` decides.
#[test]
fn null_range_db_reads_as_legacy() {
    let mut value = legacy(10.0, 100.0);
    value["range_db"] = Value::Null;
    assert_gate(&gate(value), -20.0, 430.08, "range_db null");
}

#[test]
fn a_gate_with_neither_range_nor_ratio_is_an_error() {
    let value = json!({
        "NoiseGate": {
            "threshold_db": -40.0,
            "attack_ms": 0.5,
            "hold_ms": 10.0,
            "release_ms": 100.0
        }
    });
    assert!(serde_json::from_value::<StageConfig>(value).is_err());
}

/// The plugin persists its chain as `Vec<StageConfig>` JSON (`chain_state`).
#[test]
fn chain_state_with_a_legacy_gate_loads() {
    let json = r#"[
        {"Level": {"gain": 0.5}},
        {"NoiseGate": {"threshold_db": -40.0, "ratio": 10.0, "attack_ms": 0.5, "hold_ms": 80.0,
                       "release_ms": 150.0, "bypassed": true}}
    ]"#;
    let chain: Vec<StageConfig> = serde_json::from_str(json).unwrap();
    let StageConfig::NoiseGate(cfg) = &chain[1] else {
        panic!("expected a gate at index 1");
    };
    assert_gate(cfg, -20.0, 645.12, "chain_state");
    assert!(cfg.bypassed);
}

/// Today's six factory gate objects, inlined (`presets/` is the user's live directory and the
/// re-voice will rewrite them). Approach note §7.
#[test]
fn factory_gates_load_to_the_note_values() {
    let bitey_family = r#"{"threshold_db": -20.0, "ratio": 10.0, "attack_ms": 1.4, "hold_ms": 10.0, "release_ms": 100.0}"#;
    let cases = [
        ("Bitey", bitey_family, -20.0, 1.4, 10.0, 430.08),
        ("Djent", bitey_family, -20.0, 1.4, 10.0, 430.08),
        ("Djent_Eb", bitey_family, -20.0, 1.4, 10.0, 430.08),
        ("Petrucci", bitey_family, -20.0, 1.4, 10.0, 430.08),
        (
            "Sabbath",
            r#"{"threshold_db": -9.0, "ratio": 10.0, "attack_ms": 1.0, "hold_ms": 10.0, "release_ms": 100.0}"#,
            -9.0,
            1.0,
            10.0,
            430.08,
        ),
        (
            "High_Gain",
            r#"{"threshold_db": -40.0, "ratio": 10.0, "attack_ms": 0.5, "hold_ms": 80.0, "release_ms": 150.0, "bypassed": false}"#,
            -40.0,
            0.5,
            80.0,
            645.12,
        ),
    ];
    for (name, json, threshold, attack, hold, release) in cases {
        let cfg = gate(serde_json::from_str(json).unwrap());
        assert_gate(&cfg, -20.0, release, name);
        assert_eq!(
            (cfg.threshold_db, cfg.attack_ms, cfg.hold_ms),
            (threshold, attack, hold),
            "{name}"
        );
    }
}

#[test]
fn a_whole_legacy_preset_loads_and_saves_new() {
    let json = r#"{
        "name": "Legacy",
        "description": null,
        "author": null,
        "stages": [
            {"Preamp": {"gain": 5.3, "bias": 0.0, "clipper_type": "ClassA"}},
            {"NoiseGate": {"threshold_db": -9.0, "ratio": 10.0, "attack_ms": 1.0, "hold_ms": 10.0, "release_ms": 100.0}}
        ],
        "ir_name": null,
        "ir_level": 1.0
    }"#;
    let preset: Preset = serde_json::from_str(json).unwrap();
    let StageConfig::NoiseGate(cfg) = &preset.stages[1] else {
        panic!("expected a gate at index 1");
    };
    assert_gate(cfg, -20.0, 430.08, "preset");
    let saved = serde_json::to_string(&preset).unwrap();
    assert!(saved.contains("\"range_db\":-20.0"), "{saved}");
    assert!(!saved.contains("\"ratio\""), "{saved}");
}

/// NG-6: an unkeyed gate saves exactly what builds before NG-6 wrote, byte for byte.
#[test]
fn default_gate_json_is_unchanged_by_the_key_field() {
    let saved = serde_json::to_string(&StageConfig::NoiseGate(NoiseGateConfig::default())).unwrap();
    assert_eq!(
        saved,
        r#"{"NoiseGate":{"threshold_db":-40.0,"range_db":-90.0,"attack_ms":0.5,"hold_ms":10.0,"release_ms":100.0,"bypassed":false}}"#
    );
}

/// NG-6 test 9: files without the key read unkeyed; a keyed gate saves a seventh key and reloads.
#[test]
fn key_from_input_defaults_off_and_round_trips() {
    assert!(!gate(legacy(10.0, 100.0)).key_from_input);
    assert!(
        !gate(json!({
            "threshold_db": -40.0,
            "range_db": -30.0,
            "attack_ms": 0.5,
            "hold_ms": 10.0,
            "release_ms": 100.0
        }))
        .key_from_input
    );
    let chain: Vec<StageConfig> = serde_json::from_str(
        r#"[{"NoiseGate": {"threshold_db": -40.0, "ratio": 10.0, "attack_ms": 0.5, "hold_ms": 80.0,
                           "release_ms": 150.0, "bypassed": true}}]"#,
    )
    .unwrap();
    let StageConfig::NoiseGate(cfg) = &chain[0] else {
        panic!("expected a gate");
    };
    assert!(!cfg.key_from_input);

    let keyed = NoiseGateConfig {
        key_from_input: true,
        ..NoiseGateConfig::default()
    };
    let saved = serde_json::to_value(StageConfig::NoiseGate(keyed)).unwrap();
    let obj = saved["NoiseGate"].as_object().unwrap();
    assert_eq!(obj.len(), 7, "{saved}");
    assert_eq!(obj["key_from_input"], Value::Bool(true), "{saved}");
    assert!(gate(saved["NoiseGate"].clone()).key_from_input);

    let unkeyed = serde_json::to_value(StageConfig::NoiseGate(NoiseGateConfig::default())).unwrap();
    assert_eq!(
        unkeyed["NoiseGate"].as_object().unwrap().len(),
        6,
        "{unkeyed}"
    );
}
