//! Detecting host state loads: the persisted stage chain and the pure decisions built on it.

use nice_plug::params::persist::{deserialize_field, serialize_field};
use nice_plug::prelude::{ParamPtr, Params};
use rustortion_core::preset::stage_config::StageConfig;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Persist key of the stage chain. Unchanged since chain persistence shipped.
pub const CHAIN_STATE_KEY: &str = "chain_state";

/// The persisted stage chain, plus a counter bumped by every host state load.
///
/// Nested into `RustortionParams` so the derive calls `deserialize_fields` after
/// every `#[persist]` field of the load is written; the bump therefore follows them.
#[derive(Default)]
pub struct PersistedChain {
    stages: Mutex<Option<Vec<StageConfig>>>,
    generation: AtomicU64,
}

impl PersistedChain {
    fn lock(&self) -> MutexGuard<'_, Option<Vec<StageConfig>>> {
        self.stages.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Number of host state loads so far. One atomic load: safe on the audio thread.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// The chain as last loaded by the host or written by the editor.
    pub fn get(&self) -> Option<Vec<StageConfig>> {
        self.lock().clone()
    }

    /// Editor write: persists the chain without counting as a host load.
    pub fn store_from_editor(&self, stages: &[StageConfig]) {
        *self.lock() = Some(stages.to_vec());
    }

    fn load_from_host(&self, stages: Option<Vec<StageConfig>>) {
        *self.lock() = stages;
        self.generation.fetch_add(1, Ordering::Release);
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

/// The chain an activation restores; `None` means load the preset at `preset_idx`.
///
/// After a host load the loaded chain wins, even when it is `None`. Otherwise the
/// editor's in-session chain wins over the persisted one.
pub fn activation_stages<T>(loaded: bool, session: Option<T>, persisted: Option<T>) -> Option<T> {
    if loaded {
        persisted
    } else {
        session.or(persisted)
    }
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

        chain.store_from_editor(&two_stages());
        assert_eq!(chain.generation(), 0);
        assert_eq!(levels(&chain.get().unwrap()), [(0.5, false), (2.0, true)]);

        chain.deserialize_fields(&fields(Some("[]")));
        assert_eq!(chain.generation(), 1);
        assert_eq!(chain.get().map(|s| s.len()), Some(0));

        chain.store_from_editor(&two_stages());
        assert_eq!(chain.generation(), 1);
    }

    #[test]
    fn serialises_byte_identical_to_the_old_option_vec_format() {
        let chain = PersistedChain::default();
        assert_eq!(chain.serialize_fields(), fields(Some("null")));

        chain.store_from_editor(&[]);
        assert_eq!(chain.serialize_fields(), fields(Some("[]")));

        chain.store_from_editor(&two_stages());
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
        chain.store_from_editor(&two_stages());
        chain.deserialize_fields(&fields(None));
        assert!(chain.get().is_none());
        assert_eq!(chain.generation(), 1);
    }

    #[test]
    fn exposes_no_parameters() {
        assert!(PersistedChain::default().param_map().is_empty());
    }

    #[test]
    fn activation_prefers_the_loaded_chain_after_a_host_load() {
        assert_eq!(
            activation_stages(true, Some("session"), Some("loaded")),
            Some("loaded")
        );
        // A loaded null chain must not resurrect the session chain.
        assert_eq!(activation_stages(true, Some("session"), None), None);
    }

    #[test]
    fn activation_prefers_the_session_chain_otherwise() {
        assert_eq!(
            activation_stages(false, Some("session"), Some("persisted")),
            Some("session")
        );
        assert_eq!(
            activation_stages(false, None, Some("persisted")),
            Some("persisted")
        );
    }

    #[test]
    fn activation_falls_back_to_the_preset_with_no_chain() {
        assert_eq!(activation_stages::<&str>(false, None, None), None);
        assert_eq!(activation_stages::<&str>(true, None, None), None);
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
