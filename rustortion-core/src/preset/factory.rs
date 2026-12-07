//! Factory presets, compiled in so debug and release builds ship the same bytes.

use super::Preset;
use super::manager::parse_preset;
use anyhow::{Context, Result};

/// One shipped preset: the stem of its file in `presets/` and its JSON.
#[derive(Debug, Clone, Copy)]
pub struct FactoryFile {
    pub stem: &'static str,
    pub json: &'static str,
}

macro_rules! shipped {
    ($($stem:literal),* $(,)?) => {
        [$(FactoryFile {
            stem: $stem,
            json: include_str!(concat!("../../../presets/", $stem, ".json")),
        }),*]
    };
}

/// The `name`s of the first 12 manifest entries: the plugin's name-sorted preset list
/// before this manifest existed, which old projects' `preset_idx` indexes. Frozen.
pub const LEGACY_FACTORY_ORDER: [&str; 12] = [
    "Bitey",
    "Clean",
    "Clean Eb",
    "Clean Overdrive",
    "Crunch",
    "Djent",
    "Djent Eb",
    "Funky Bass",
    "High Gain",
    "NAM Starter",
    "Petrucci",
    "Sabbath",
];

/// Shipped presets in host order: a position is a host-facing preset number, so this
/// list is append-only. Display order is free to differ.
pub const FACTORY_MANIFEST: &[FactoryFile] = &shipped![
    "Bitey",
    "Clean",
    "Clean_Eb",
    "Clean_Overdrive",
    "Crunch",
    "Djent",
    "Djent_Eb",
    "Funky_Bass",
    "High_Gain",
    "NAM_Starter",
    "Petrucci",
    "Sabbath",
];

/// Parse the factory manifest in host order through Manager's load path.
pub fn load_factory_presets() -> Result<Vec<Preset>> {
    load_manifest(FACTORY_MANIFEST)
}

/// Fails rather than skipping a bad entry, which would shift every later host number.
fn load_manifest(files: &[FactoryFile]) -> Result<Vec<Preset>> {
    files
        .iter()
        .map(|file| {
            parse_preset(file.json.as_bytes())
                .with_context(|| format!("factory preset {} does not parse", file.stem))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::{Manager, StageConfig};
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    fn shipped_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../presets")
    }

    fn names() -> Vec<String> {
        load_factory_presets()
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect()
    }

    /// `git ls-files presets/*.json` stems, or `None` outside a git checkout.
    fn tracked_stems() -> Option<BTreeSet<String>> {
        let out = std::process::Command::new("git")
            .args(["ls-files", "--", "*.json"])
            .current_dir(shipped_dir())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let stems: BTreeSet<String> = String::from_utf8(out.stdout)
            .ok()?
            .lines()
            .filter(|line| !line.contains('/'))
            .filter_map(|line| line.strip_suffix(".json").map(str::to_owned))
            .collect();
        (!stems.is_empty()).then_some(stems)
    }

    /// The shipped files, by stem. Untracked personal presets in `presets/` are not in it.
    const SHIPPED_STEMS: [&str; 12] = [
        "Bitey",
        "Clean",
        "Clean_Eb",
        "Clean_Overdrive",
        "Crunch",
        "Djent",
        "Djent_Eb",
        "Funky_Bass",
        "High_Gain",
        "NAM_Starter",
        "Petrucci",
        "Sabbath",
    ];

    #[test]
    fn factory_manifest_matches_shipped_files() {
        let manifest: BTreeSet<String> =
            FACTORY_MANIFEST.iter().map(|f| f.stem.to_owned()).collect();
        assert_eq!(manifest.len(), FACTORY_MANIFEST.len(), "duplicate stem");

        let shipped: BTreeSet<String> = SHIPPED_STEMS.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(manifest, shipped);
        if let Some(tracked) = tracked_stems() {
            assert_eq!(
                manifest, tracked,
                "manifest differs from git-tracked presets/"
            );
        }

        for file in FACTORY_MANIFEST {
            let on_disk =
                std::fs::read_to_string(shipped_dir().join(format!("{}.json", file.stem))).unwrap();
            assert_eq!(file.json, on_disk, "{} embeds other bytes", file.stem);
        }
    }

    #[test]
    fn every_factory_preset_parses_with_a_unique_name() {
        let names = names();
        assert_eq!(names.len(), FACTORY_MANIFEST.len());
        let unique: BTreeSet<&String> = names.iter().collect();
        assert_eq!(
            unique.len(),
            names.len(),
            "duplicate factory name: {names:?}"
        );
    }

    /// The plugin's list on main before this manifest: `load_factory_presets` sorted by
    /// `name` (`rustortion-plugin/src/factory.rs`), the list old `preset_idx` values index.
    #[test]
    fn legacy_factory_order_is_frozen() {
        const FROZEN: [&str; 12] = [
            "Bitey",
            "Clean",
            "Clean Eb",
            "Clean Overdrive",
            "Crunch",
            "Djent",
            "Djent Eb",
            "Funky Bass",
            "High Gain",
            "NAM Starter",
            "Petrucci",
            "Sabbath",
        ];
        assert_eq!(LEGACY_FACTORY_ORDER, FROZEN);
        assert_eq!(&names()[..12], FROZEN);
    }

    #[test]
    fn factory_order_is_append_only() {
        let names = names();
        assert!(names.len() >= LEGACY_FACTORY_ORDER.len());
        for (index, name) in names.iter().enumerate() {
            match LEGACY_FACTORY_ORDER
                .iter()
                .position(|legacy| legacy == name)
            {
                Some(legacy_index) => assert_eq!(index, legacy_index, "{name} moved"),
                None => assert!(
                    index >= LEGACY_FACTORY_ORDER.len(),
                    "{name} inserted at {index}"
                ),
            }
        }
    }

    #[test]
    fn factory_presets_normalise_like_user_presets() {
        let dir = tempfile::tempdir().unwrap();
        for file in FACTORY_MANIFEST {
            std::fs::write(dir.path().join(format!("{}.json", file.stem)), file.json).unwrap();
        }
        let manager = Manager::new(dir.path()).unwrap();
        for preset in load_factory_presets().unwrap() {
            let from_disk = manager.get_preset_by_name(&preset.name).unwrap();
            assert_eq!(
                serde_json::to_value(&preset).unwrap(),
                serde_json::to_value(from_disk).unwrap(),
                "{}",
                preset.name
            );
        }
    }

    /// The shipped files are already normal, so prove the loader normalises with an
    /// entry that needs it: a legacy `Filter` stage and an effect before an amp stage.
    #[test]
    fn factory_loader_migrates_and_orders_stages_like_manager() {
        use crate::amp::stages::{delay::DelayConfig, level::LevelConfig};
        let legacy = serde_json::json!({
            "name": "Old Shape",
            "description": null,
            "author": null,
            "stages": [
                {"Filter": {"filter_type": "Highpass", "cutoff_hz": 120.0}},
                {"Delay": DelayConfig::default()},
                {"Level": LevelConfig::default()},
            ],
            "ir_name": null,
        })
        .to_string();
        let legacy: &'static str = legacy.leak();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Old.json"), legacy).unwrap();
        let manager = Manager::new(dir.path()).unwrap();
        let expected = manager.get_preset_by_name("Old Shape").unwrap();
        assert_eq!(expected.stages.len(), 2, "fixture no longer migrates");
        assert!(
            matches!(expected.stages[0], StageConfig::Level(_)),
            "fixture not reordered"
        );

        let loaded = load_manifest(&[FactoryFile {
            stem: "Old",
            json: legacy,
        }])
        .unwrap();
        assert_eq!(
            serde_json::to_value(&loaded[0]).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }

    #[test]
    fn a_bad_entry_fails_instead_of_shifting_positions() {
        let files = [
            FACTORY_MANIFEST[0],
            FactoryFile {
                stem: "Broken",
                json: "{",
            },
        ];
        let err = load_manifest(&files).unwrap_err();
        assert!(err.to_string().contains("Broken"), "{err}");
    }
}
