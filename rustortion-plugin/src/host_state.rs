//! Detecting host state loads: the persisted stage chain and the pure decisions built on it.

use nice_plug::params::persist::{deserialize_field, serialize_field};
use nice_plug::prelude::{ParamPtr, Params};
use rustortion_core::preset::stage_config::StageConfig;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Persist key of the stage chain. Unchanged since chain persistence shipped.
pub const CHAIN_STATE_KEY: &str = "chain_state";

/// The chain that plays: `Some` stages, or `None` for the preset at `preset_idx`.
///
/// Nested into `RustortionParams` so the derive calls `deserialize_fields` after
/// every `#[persist]` field of the load is written; the bump therefore follows them.
/// The mutex is a leaf lock: nothing else is ever locked while it is held.
#[derive(Default)]
pub struct PersistedChain {
    stages: Mutex<Option<Vec<StageConfig>>>,
    /// Host state loads so far.
    generation: AtomicU64,
    /// Changes not made by the editor (loads included). Bumped under `stages`' lock.
    revision: AtomicU64,
    /// Accepted editor writes. Bumped under `stages`' lock.
    edits: AtomicU64,
}

impl PersistedChain {
    fn lock(&self) -> MutexGuard<'_, Option<Vec<StageConfig>>> {
        self.stages.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Number of host state loads so far. One atomic load: safe on the audio thread.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Number of changes the editor did not make. One atomic load.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// The chain as last loaded by the host or written by the editor.
    pub fn get(&self) -> Option<Vec<StageConfig>> {
        self.lock().clone()
    }

    /// The chain and the revision it belongs to, read under one lock.
    pub fn get_with_revision(&self) -> (Option<Vec<StageConfig>>, u64) {
        let guard = self.lock();
        (guard.clone(), self.revision())
    }

    /// Number of accepted editor writes. One atomic load.
    pub fn edits(&self) -> u64 {
        self.edits.load(Ordering::Acquire)
    }

    /// The chain and the editor-write count it reflects, read under one lock. An applier
    /// compares the count after installing, to catch an edit made meanwhile.
    pub fn get_with_edits(&self) -> (Option<Vec<StageConfig>>, u64) {
        let guard = self.lock();
        (guard.clone(), self.edits())
    }

    /// Editor write, made only if nothing else changed the chain since the editor saw
    /// `seen_revision`. Not a host load. True if written.
    pub fn store_from_editor(&self, stages: &[StageConfig], seen_revision: u64) -> bool {
        let stages = Some(stages.to_vec());
        let mut guard = self.lock();
        if self.revision() != seen_revision {
            return false;
        }
        *guard = stages;
        self.edits.fetch_add(1, Ordering::AcqRel);
        drop(guard);
        true
    }

    /// A host preset change: the preset at `preset_idx` plays from now on. Yields (false)
    /// to a host load that landed after `generation` was read; its restore follows.
    pub fn clear_for_preset(&self, generation: u64) -> bool {
        let mut guard = self.lock();
        if self.generation() != generation {
            return false;
        }
        *guard = None;
        // Bumped before the guard drops, so a snapshot never pairs the old chain with it.
        self.revision.fetch_add(1, Ordering::AcqRel);
        drop(guard);
        true
    }

    /// Record a change the editor did not make to what plays around the chain (cabinet,
    /// pitch, filters), so an open editor re-reads it.
    pub fn mark_changed(&self) {
        let _guard = self.lock();
        self.revision.fetch_add(1, Ordering::AcqRel);
    }

    fn load_from_host(&self, stages: Option<Vec<StageConfig>>) {
        let mut guard = self.lock();
        *guard = stages;
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.revision.fetch_add(1, Ordering::AcqRel);
        drop(guard);
    }
}

// SAFETY: `param_map` is empty, so there are no `ParamPtr`s whose lifetime must be upheld.
unsafe impl Params for PersistedChain {
    fn param_map(&self) -> Vec<(String, ParamPtr, String)> {
        Vec::new()
    }

    fn serialize_fields(&self) -> BTreeMap<String, String> {
        let mut serialized = BTreeMap::new();
        let result = serialize_field(&*self.lock());
        match result {
            Ok(data) => {
                serialized.insert(CHAIN_STATE_KEY.to_owned(), data);
            }
            Err(err) => {
                nice_plug::nice_debug_assert_failure!("Could not serialize chain_state: {}", err);
            }
        }
        serialized
    }

    /// Only the framework's state loader calls this, so it always counts as a load.
    fn deserialize_fields(&self, serialized: &BTreeMap<String, String>) {
        // Absent (state saved before chain persistence) or unreadable: the preset applies.
        let stages =
            serialized
                .get(CHAIN_STATE_KEY)
                .and_then(|data| match deserialize_field(data) {
                    Ok(stages) => stages,
                    Err(err) => {
                        nice_plug::nice_debug_assert_failure!(
                            "Could not deserialize chain_state: {}",
                            err
                        );
                        None
                    }
                });
        self.load_from_host(stages);
    }
}

/// Whether a host load has been seen but not yet applied to an engine.
#[must_use]
pub const fn host_load_pending(generation: u64, applied: u64) -> bool {
    generation != applied
}

/// What `process()` must queue this block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockAction {
    Nothing,
    RestoreHostState,
    LoadPreset,
}

/// A new host load takes precedence over (and swallows) a `preset_idx` change,
/// which would otherwise reload the preset over the loaded chain.
#[must_use]
pub const fn block_action(
    generation: u64,
    last_seen_generation: u64,
    preset_idx: i32,
    last_preset_idx: i32,
) -> BlockAction {
    if generation != last_seen_generation {
        BlockAction::RestoreHostState
    } else if preset_idx != last_preset_idx {
        BlockAction::LoadPreset
    } else {
        BlockAction::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustortion_core::amp::stages::level::LevelConfig;

    const TWO_STAGES_JSON: &str =
        r#"[{"Level":{"gain":0.5,"bypassed":false}},{"Level":{"gain":2.0,"bypassed":true}}]"#;

    fn two_stages() -> Vec<StageConfig> {
        vec![
            StageConfig::Level(LevelConfig {
                gain: 0.5,
                bypassed: false,
            }),
            StageConfig::Level(LevelConfig {
                gain: 2.0,
                bypassed: true,
            }),
        ]
    }

    fn fields(chain_json: Option<&str>) -> BTreeMap<String, String> {
        chain_json
            .map(|json| (CHAIN_STATE_KEY.to_owned(), json.to_owned()))
            .into_iter()
            .collect()
    }

    /// An editor write made by an editor that is up to date.
    fn editor_store(chain: &PersistedChain, stages: &[StageConfig]) {
        assert!(chain.store_from_editor(stages, chain.revision()));
    }

    fn levels(stages: &[StageConfig]) -> Vec<(f32, bool)> {
        stages
            .iter()
            .map(|s| match s {
                StageConfig::Level(c) => (c.gain, c.bypassed),
                other => panic!("unexpected stage {other:?}"),
            })
            .collect()
    }

    #[test]
    fn host_load_bumps_the_generation_and_editor_write_does_not() {
        let chain = PersistedChain::default();
        assert_eq!(chain.generation(), 0);

        editor_store(&chain, &two_stages());
        assert_eq!(chain.generation(), 0);
        assert_eq!(levels(&chain.get().unwrap()), [(0.5, false), (2.0, true)]);

        chain.deserialize_fields(&fields(Some("[]")));
        assert_eq!(chain.generation(), 1);
        assert_eq!(chain.get().map(|s| s.len()), Some(0));

        editor_store(&chain, &two_stages());
        assert_eq!(chain.generation(), 1);
    }

    #[test]
    fn serialises_byte_identical_to_the_old_option_vec_format() {
        let chain = PersistedChain::default();
        assert_eq!(chain.serialize_fields(), fields(Some("null")));

        editor_store(&chain, &[]);
        assert_eq!(chain.serialize_fields(), fields(Some("[]")));

        editor_store(&chain, &two_stages());
        assert_eq!(chain.serialize_fields(), fields(Some(TWO_STAGES_JSON)));
    }

    #[test]
    fn old_format_json_loads() {
        let chain = PersistedChain::default();
        chain.deserialize_fields(&fields(Some(TWO_STAGES_JSON)));
        assert_eq!(levels(&chain.get().unwrap()), [(0.5, false), (2.0, true)]);

        // Saved before stages had a `bypassed` field.
        chain.deserialize_fields(&fields(Some(r#"[{"Level":{"gain":0.25}}]"#)));
        assert_eq!(levels(&chain.get().unwrap()), [(0.25, false)]);

        chain.deserialize_fields(&fields(Some("null")));
        assert!(chain.get().is_none());
        assert_eq!(chain.generation(), 3);
    }

    #[test]
    fn absent_key_loads_none_and_still_bumps() {
        let chain = PersistedChain::default();
        editor_store(&chain, &two_stages());
        chain.deserialize_fields(&fields(None));
        assert!(chain.get().is_none());
        assert_eq!(chain.generation(), 1);
    }

    #[test]
    fn exposes_no_parameters() {
        assert!(PersistedChain::default().param_map().is_empty());
    }

    #[test]
    fn an_editor_write_is_refused_after_a_change_it_did_not_see() {
        let chain = PersistedChain::default();
        let seen = chain.revision();
        chain.deserialize_fields(&fields(Some(r#"[{"Level":{"gain":0.25}}]"#)));
        assert!(!chain.store_from_editor(&two_stages(), seen));
        assert_eq!(levels(&chain.get().unwrap()), [(0.25, false)]);

        let seen = chain.revision();
        assert!(chain.clear_for_preset(chain.generation()));
        assert!(!chain.store_from_editor(&two_stages(), seen));
        assert!(chain.get().is_none());

        let seen = chain.revision();
        chain.mark_changed();
        assert!(!chain.store_from_editor(&two_stages(), seen));
        assert!(chain.store_from_editor(&two_stages(), chain.revision()));
        assert_eq!(levels(&chain.get().unwrap()), [(0.5, false), (2.0, true)]);
    }

    #[test]
    fn a_preset_clear_yields_to_a_host_load_that_landed_meanwhile() {
        let chain = PersistedChain::default();
        editor_store(&chain, &two_stages());
        let generation = chain.generation();
        chain.deserialize_fields(&fields(Some(r#"[{"Level":{"gain":0.25}}]"#)));
        assert!(!chain.clear_for_preset(generation));
        assert_eq!(levels(&chain.get().unwrap()), [(0.25, false)]);
    }

    #[test]
    fn a_preset_clear_bumps_the_revision_and_not_the_generation() {
        let chain = PersistedChain::default();
        editor_store(&chain, &two_stages());
        let (generation, revision) = (chain.generation(), chain.revision());
        assert!(chain.clear_for_preset(generation));
        assert!(chain.get().is_none());
        assert_eq!(
            chain.generation(),
            generation,
            "a bump would queue RestoreHostState"
        );
        assert_eq!(chain.revision(), revision + 1);
        // Serialised as a chainless state, exactly as before.
        assert_eq!(chain.serialize_fields(), fields(Some("null")));
    }

    #[test]
    fn a_snapshot_never_pairs_a_chain_with_another_revision() {
        // Load k stores gain k and is revision k, so a torn read shows up as a mismatch.
        const LOADS: u16 = 3000;
        let chain = std::sync::Arc::new(PersistedChain::default());
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (chain, done) = (chain.clone(), done.clone());
            std::thread::spawn(move || {
                let mut torn = 0_u32;
                while !done.load(Ordering::Acquire) {
                    if let (Some(stages), revision) = chain.get_with_revision() {
                        let gain = levels(&stages)[0].0;
                        torn += u32::from(
                            gain.to_bits() != f32::from(u16::try_from(revision).unwrap()).to_bits(),
                        );
                    }
                }
                torn
            })
        };
        for k in 1..=LOADS {
            let json = format!(r#"[{{"Level":{{"gain":{k}}}}}]"#);
            chain.deserialize_fields(&fields(Some(&json)));
        }
        done.store(true, Ordering::Release);
        assert_eq!(
            reader.join().unwrap(),
            0,
            "snapshots paired a chain with another revision"
        );
    }
    #[test]
    fn a_new_generation_restores_and_swallows_a_preset_change() {
        assert_eq!(block_action(2, 1, 5, 3), BlockAction::RestoreHostState);
        assert_eq!(block_action(2, 1, 3, 3), BlockAction::RestoreHostState);
    }

    #[test]
    fn an_unchanged_generation_leaves_the_preset_path_as_before() {
        assert_eq!(block_action(1, 1, 5, 3), BlockAction::LoadPreset);
        assert_eq!(block_action(1, 1, 3, 3), BlockAction::Nothing);
    }

    #[test]
    fn load_preset_yields_only_while_a_host_load_is_pending() {
        assert!(host_load_pending(3, 2));
        assert!(!host_load_pending(3, 3));
    }
}
