use crate::host_state::CurrentPreset;
use rust_embed::RustEmbed;
use rustortion_core::preset::{Preset, PresetEntry, PresetList, PresetRef};
use std::sync::OnceLock;

/// The highest `preset_idx` value (its range is 0..=255). Names ranked past it have no number.
pub const MAX_HOST_NUMBER: i32 = 255;

#[derive(RustEmbed)]
#[folder = "../impulse_responses/"]
#[include = "*.wav"]
struct FactoryIrs;

/// The plugin's preset list: host order (a position is a `preset_idx` value) plus a
/// display order by name. Immutable once built.
#[derive(Debug, Default)]
pub struct PluginPresets {
    entries: Vec<PresetEntry>,
    /// Host indices sorted by name.
    display: Vec<usize>,
}

impl PluginPresets {
    /// A list over `entries` in host order.
    pub fn new(entries: Vec<PresetEntry>) -> Self {
        let mut display: Vec<usize> = (0..entries.len()).collect();
        display.sort_by(|&a, &b| entries[a].preset.name.cmp(&entries[b].preset.name));
        Self { entries, display }
    }

    /// Factory presets in host order.
    pub fn factory(presets: Vec<Preset>) -> Self {
        Self::new(
            presets
                .into_iter()
                .map(|preset| PresetEntry {
                    preset_ref: PresetRef::factory(preset.name.clone()),
                    preset,
                    baseline: None,
                })
                .collect(),
        )
    }

    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn entries(&self) -> &[PresetEntry] {
        &self.entries
    }

    /// The entry a `preset_idx` value selects.
    pub fn at_host(&self, idx: i32) -> Option<&PresetEntry> {
        self.entries.get(usize::try_from(idx).ok()?)
    }

    pub fn host_index(&self, preset_ref: &PresetRef) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| &e.preset_ref == preset_ref)
    }

    /// The host index and entry shown at `display_idx` in the editor's list.
    pub fn by_display(&self, display_idx: usize) -> Option<(usize, &PresetEntry)> {
        let host = *self.display.get(display_idx)?;
        Some((host, &self.entries[host]))
    }

    /// The presets in display order, for the editor's `PresetHandler`.
    pub fn display_presets(&self) -> Vec<Preset> {
        self.display
            .iter()
            .map(|&i| self.entries[i].preset.clone())
            .collect()
    }

    /// The preset at `idx` as a snapshot paired with that index.
    pub fn current_at(&self, idx: i32) -> Option<CurrentPreset> {
        self.at_host(idx).map(|entry| paired(entry, idx))
    }

    fn manifest_position(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.preset.name == name)
    }

    /// `name`'s host number. This list is the manifest, so a name in it is its position; any
    /// other is N plus its rank among the `listed` names not in it, in `String` order.
    pub fn host_number<'a>(
        &self,
        name: &str,
        listed: impl IntoIterator<Item = &'a str>,
    ) -> Option<i32> {
        let number = if let Some(position) = self.manifest_position(name) {
            position
        } else {
            let mut user_only: Vec<&str> = listed
                .into_iter()
                .filter(|n| self.manifest_position(n).is_none())
                .collect();
            user_only.sort_unstable();
            user_only.dedup();
            self.len() + user_only.binary_search(&name).ok()?
        };
        i32::try_from(number).ok().filter(|&n| n <= MAX_HOST_NUMBER)
    }

    /// What a host pick of `idx` loads from the folder's `list`: below N the user file of that
    /// manifest name, else its embedded copy; from N the user-only name of rank `idx - N`.
    pub fn live_current_at(&self, idx: i32, list: &PresetList) -> Option<CurrentPreset> {
        let i = usize::try_from(idx).ok()?;
        let entry = if let Some(embedded) = self.entries.get(i) {
            let user = PresetRef::user(embedded.preset.name.clone());
            list.entries()
                .iter()
                .find(|e| e.preset_ref == user)
                .unwrap_or(embedded)
        } else {
            let mut user_only: Vec<&PresetEntry> = list
                .entries()
                .iter()
                .filter(|e| self.manifest_position(&e.preset_ref.name).is_none())
                .collect();
            user_only.sort_by(|a, b| a.preset_ref.name.cmp(&b.preset_ref.name));
            *user_only.get(i - self.len())?
        };
        Some(paired(entry, idx))
    }
}

fn paired(entry: &PresetEntry, host_idx: i32) -> CurrentPreset {
    CurrentPreset {
        preset_ref: entry.preset_ref.clone(),
        host_idx,
        preset: entry.preset.clone(),
    }
}

static PRESETS: OnceLock<PluginPresets> = OnceLock::new();

/// The process-global embedded list (the core factory manifest), built on first use.
/// Parses JSON: never call it first on the audio thread.
pub fn plugin_presets() -> &'static PluginPresets {
    PRESETS.get_or_init(|| {
        let presets = rustortion_core::preset::load_factory_presets().unwrap_or_else(|e| {
            log::error!("Factory presets failed to load: {e:#}");
            Vec::new()
        });
        PluginPresets::factory(presets)
    })
}

/// List all embedded IR names (relative paths with `/` separators).
pub fn factory_ir_names() -> Vec<String> {
    let mut names: Vec<String> = FactoryIrs::iter().map(|f| f.to_string()).collect();
    names.sort();
    names
}

/// Get the raw bytes of an embedded IR file.
pub fn get_factory_ir(name: &str) -> Option<Vec<u8>> {
    FactoryIrs::get(name).map(|f| f.data.to_vec())
}

/// Scratch preset folders for tests: under the build directory (never /tmp), removed on drop.
#[cfg(test)]
pub mod scratch {
    use rustortion_core::amp::stages::level::LevelConfig;
    use rustortion_core::preset::stage_config::StageConfig;
    use rustortion_core::preset::{InputFilterConfig, Preset, PresetLibrary, PresetList};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub struct ScratchDir(PathBuf);

    impl ScratchDir {
        pub fn new(name: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../target/ps5b-tests")
                .join(format!("{name}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }

        /// Write `preset` as `<stem>.json`, as a save would.
        pub fn write(&self, stem: &str, preset: &Preset) {
            let bytes = serde_json::to_vec_pretty(preset).unwrap();
            std::fs::write(self.0.join(format!("{stem}.json")), bytes).unwrap();
        }

        pub fn remove(&self, stem: &str) {
            std::fs::remove_file(self.0.join(format!("{stem}.json"))).unwrap();
        }

        /// The folder as the library lists it now.
        pub fn list(&self) -> Arc<PresetList> {
            PresetLibrary::open(&self.0).unwrap().list()
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A preset named `name` whose only stage is a Level of `gain`: no cabinet, pitch or filters.
    pub fn level_preset(name: &str, gain: f32) -> Preset {
        Preset {
            name: name.to_owned(),
            stages: vec![StageConfig::Level(LevelConfig {
                gain,
                bypassed: false,
            })],
            ir_name: None,
            pitch_shift_semitones: 0,
            input_filters: InputFilterConfig {
                hp_enabled: false,
                lp_enabled: false,
                ..InputFilterConfig::DEFAULT
            },
            ..Preset::default()
        }
    }

    /// The Level gains of `preset`'s stages.
    pub fn gains(preset: &Preset) -> Vec<f32> {
        preset
            .stages
            .iter()
            .map(|s| match s {
                StageConfig::Level(l) => l.gain,
                _ => f32::NAN,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::scratch::{ScratchDir, gains, level_preset};
    use super::{FactoryIrs, PluginPresets, factory_ir_names, plugin_presets};
    use rustortion_core::preset::{FACTORY_MANIFEST, Preset, PresetRef};

    /// The shipped manifest by preset name (core `FACTORY_MANIFEST`), in host order.
    const MANIFEST_NAMES: [&str; 12] = [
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

    fn named(name: &str) -> Preset {
        Preset {
            name: name.to_owned(),
            ..Preset::default()
        }
    }

    #[test]
    fn plugin_list_is_manifest_order() {
        let list = plugin_presets();
        let names: Vec<&str> = list
            .entries()
            .iter()
            .map(|e| e.preset.name.as_str())
            .collect();
        // Exactly the manifest: no user preset from `presets/` (the old embed took the folder).
        assert_eq!(names, MANIFEST_NAMES);
        for entry in list.entries() {
            assert_eq!(entry.preset_ref, PresetRef::factory(&entry.preset.name));
        }
    }

    /// The shipped file of `name`, as core parses it.
    fn shipped(name: &str) -> Preset {
        rustortion_core::preset::load_factory_presets()
            .unwrap()
            .into_iter()
            .find(|p| p.name == name)
            .unwrap()
    }

    fn stages_json(preset: &Preset) -> String {
        serde_json::to_string(&preset.stages).unwrap()
    }

    #[test]
    fn host_numbers_are_manifest_then_user_only_a_to_z() {
        let list = plugin_presets();
        let listed = ["Crunch", "My Lead", "Zed", "alpha", "Bitey"];
        let expected = [
            ("Crunch", Some(4)),
            ("My Lead", Some(12)),
            ("Zed", Some(13)),
            ("alpha", Some(14)),
            ("Bitey", Some(0)),
            ("Sabbath", Some(11)),
            ("Gone", None),
        ];
        for (name, number) in expected {
            assert_eq!(list.host_number(name, listed), number, "{name}");
        }
        // A manifest name keeps its number when its file is gone.
        assert_eq!(list.host_number("Clean", ["My Lead"]), Some(1));
    }

    #[test]
    fn host_numbers_stop_at_the_param_range() {
        let names: Vec<String> = (0..250).map(|i| format!("U{i:03}")).collect();
        let listed = || names.iter().map(String::as_str);
        // 12 manifest numbers, then ranks 0..=243 fill 12..=255.
        assert_eq!(plugin_presets().host_number("U243", listed()), Some(255));
        assert_eq!(plugin_presets().host_number("U244", listed()), None);
    }

    #[test]
    fn live_table_prefers_the_user_file_below_n() {
        let dir = ScratchDir::new("live-below-n");
        dir.write("Crunch", &level_preset("Crunch", 0.25));
        let list = dir.list();
        let crunch = plugin_presets().live_current_at(4, &list).unwrap();
        assert_eq!(crunch.preset_ref, PresetRef::user("Crunch"));
        assert_eq!(crunch.host_idx, 4);
        assert_eq!(gains(&crunch.preset), [0.25]);

        // No file of that name: the embedded copy.
        let clean = plugin_presets().live_current_at(1, &list).unwrap();
        assert_eq!(clean.preset_ref, PresetRef::factory("Clean"));
        assert_eq!(clean.host_idx, 1);
        assert_eq!(stages_json(&clean.preset), stages_json(&shipped("Clean")));

        // A seeded file deleted: not listed at all, and the embedded copy still answers.
        let seeded = ScratchDir::new("live-below-n-seeded");
        assert!(rustortion_core::preset::seed(seeded.path(), FACTORY_MANIFEST).is_clean());
        seeded.remove("Crunch");
        let list = seeded.list();
        assert!(list.resolve(&PresetRef::factory("Crunch")).is_none());
        let crunch = plugin_presets().live_current_at(4, &list).unwrap();
        assert_eq!(crunch.preset_ref, PresetRef::factory("Crunch"));
        assert_eq!(stages_json(&crunch.preset), stages_json(&shipped("Crunch")));
    }

    #[test]
    fn live_table_ranks_user_only_names_at_and_above_n() {
        let dir = ScratchDir::new("live-above-n");
        dir.write("Zed", &level_preset("Zed", 0.3));
        dir.write("My_Lead", &level_preset("My Lead", 0.2));
        dir.write("alpha", &level_preset("alpha", 0.4));
        dir.write("Crunch", &level_preset("Crunch", 0.25));
        let list = dir.list();
        let picked = |idx| {
            plugin_presets()
                .live_current_at(idx, &list)
                .map(|c| (c.preset_ref, c.host_idx, gains(&c.preset)))
        };
        assert_eq!(
            picked(12),
            Some((PresetRef::user("My Lead"), 12, vec![0.2]))
        );
        assert_eq!(picked(13), Some((PresetRef::user("Zed"), 13, vec![0.3])));
        assert_eq!(picked(14), Some((PresetRef::user("alpha"), 14, vec![0.4])));
        assert_eq!(picked(15), None);
        assert_eq!(picked(-1), None);
    }

    /// C6(e): one folder gives one table, whichever side asks.
    #[test]
    fn host_numbers_and_the_live_table_agree() {
        // Never seeded: every manifest name without a file is listed as a fallback entry.
        let dir = ScratchDir::new("numbers-agree");
        dir.write("Crunch", &level_preset("Crunch", 0.25));
        dir.write("My_Lead", &level_preset("My Lead", 0.2));
        dir.write("Zed", &level_preset("Zed", 0.3));
        let list = dir.list();
        assert_eq!(list.len(), 14);
        let names: Vec<&str> = list
            .entries()
            .iter()
            .map(|e| e.preset_ref.name.as_str())
            .collect();
        for entry in list.entries() {
            let name = entry.preset_ref.name.as_str();
            let number = plugin_presets()
                .host_number(name, names.iter().copied())
                .unwrap();
            let picked = plugin_presets().live_current_at(number, &list).unwrap();
            assert_eq!(picked.preset_ref, entry.preset_ref, "{name} at {number}");
        }
        // An unlisted (deleted) selection takes no rank and moves no one.
        assert_eq!(
            plugin_presets().host_number("Gone", names.iter().copied()),
            None
        );
        assert_eq!(
            plugin_presets().host_number("Zed", names.iter().copied()),
            Some(13)
        );
    }

    #[test]
    fn display_order_is_by_name() {
        let list = PluginPresets::factory(vec![named("Zed"), named("Alpha"), named("Mid")]);
        let shown: Vec<String> = list.display_presets().into_iter().map(|p| p.name).collect();
        assert_eq!(shown, ["Alpha", "Mid", "Zed"]);
        let (host, entry) = list.by_display(0).unwrap();
        assert_eq!((host, entry.preset.name.as_str()), (1, "Alpha"));
        assert_eq!(list.by_display(2).map(|(h, _)| h), Some(0));
        assert!(list.by_display(3).is_none());
        assert_eq!(list.host_index(&PresetRef::factory("Mid")), Some(2));
        assert_eq!(list.at_host(0).map(|e| e.preset.name.as_str()), Some("Zed"));
        assert!(list.at_host(-1).is_none());
        assert!(list.at_host(3).is_none());

        // The factory names are unique and already sorted, so there display = host order.
        let factory: Vec<String> = plugin_presets()
            .display_presets()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(factory, MANIFEST_NAMES);
    }

    #[test]
    fn current_at_pairs_the_preset_with_its_index() {
        let current = plugin_presets().current_at(4).unwrap();
        assert_eq!(current.preset_ref, PresetRef::factory("Crunch"));
        assert_eq!(current.host_idx, 4);
        assert_eq!(current.preset.name, "Crunch");
        assert!(plugin_presets().current_at(12).is_none());
        assert!(plugin_presets().current_at(-1).is_none());
    }

    /// Narrowing the shipped IR set must not orphan a preset. A missing IR
    /// doesn't fail loudly or even leave the preset cabinet-less — neither
    /// binary clears the convolver on a failed load, so the *previous*
    /// preset's cabinet stays installed while the GUI shows the missing one as
    /// active.
    #[test]
    fn every_preset_ir_is_embedded() {
        let embedded = factory_ir_names();
        let referenced: Vec<String> = plugin_presets()
            .entries()
            .iter()
            .filter_map(|e| e.preset.ir_name.clone())
            .collect();

        // Renaming `ir_name` would deserialize to None everywhere without
        // erroring, leaving the check below iterating nothing.
        assert!(
            !referenced.is_empty(),
            "no factory preset references an IR — has Preset::ir_name been \
             renamed or removed? This guard is vacuous until it is fixed"
        );

        let missing: Vec<&String> = referenced
            .iter()
            .filter(|ir| !embedded.contains(ir))
            .collect();

        assert!(
            missing.is_empty(),
            "factory presets reference IRs that are not embedded: {missing:?}\n\
             either restore them under impulse_responses/ or repoint the preset"
        );
    }

    /// Same vacuity guard for the IR embed, plus the round-trip every caller
    /// relies on: a name from `factory_ir_names` must resolve to bytes.
    #[test]
    fn every_factory_ir_name_resolves() {
        let names = factory_ir_names();
        assert!(
            !names.is_empty(),
            "no IRs embedded — check the RustEmbed folder path"
        );

        for name in &names {
            let data = FactoryIrs::get(name)
                .unwrap_or_else(|| panic!("IR {name} listed but not retrievable"));
            assert!(!data.data.is_empty(), "IR {name} is empty");
        }
    }
}
