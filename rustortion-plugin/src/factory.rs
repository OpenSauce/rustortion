use crate::host_state::CurrentPreset;
use rust_embed::RustEmbed;
use rustortion_core::preset::{Preset, PresetEntry, PresetRef};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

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
        let entry = self.at_host(idx)?;
        Some(CurrentPreset {
            preset_ref: entry.preset_ref.clone(),
            host_idx: idx,
            preset: entry.preset.clone(),
        })
    }
}

static PRESETS: OnceLock<PluginPresets> = OnceLock::new();

/// Length of [`plugin_presets`], set when it is built. `process()` bounds `preset_idx` by it.
pub static PRESET_COUNT: AtomicUsize = AtomicUsize::new(0);

/// The process-global preset list (the core factory manifest), built on first use.
/// Parses JSON: call off the audio thread (activation, editor open).
pub fn plugin_presets() -> &'static PluginPresets {
    PRESETS.get_or_init(|| {
        let presets = rustortion_core::preset::load_factory_presets().unwrap_or_else(|e| {
            log::error!("Factory presets failed to load: {e:#}");
            Vec::new()
        });
        let list = PluginPresets::factory(presets);
        PRESET_COUNT.store(list.len(), Ordering::Release);
        list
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

#[cfg(test)]
mod tests {
    use super::{FactoryIrs, PRESET_COUNT, PluginPresets, factory_ir_names, plugin_presets};
    use rustortion_core::preset::{Preset, PresetRef};
    use std::sync::atomic::Ordering;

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

    #[test]
    fn count_matches_list_after_init() {
        let list = plugin_presets();
        assert_eq!(PRESET_COUNT.load(Ordering::Acquire), list.len());
        assert_eq!(PRESET_COUNT.load(Ordering::Acquire), 12);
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
