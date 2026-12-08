//! Detecting host state loads: the persisted stage chain and the pure decisions built on it.

use crate::factory::PluginPresets;
use nice_plug::params::persist::{deserialize_field, serialize_field};
use nice_plug::prelude::{ParamPtr, Params};
use rustortion_core::preset::stage_config::StageConfig;
use rustortion_core::preset::{LEGACY_FACTORY_ORDER, Preset, PresetRef};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Persist key of the stage chain. Unchanged since chain persistence shipped.
pub const CHAIN_STATE_KEY: &str = "chain_state";

/// Persist key of [`CurrentPreset`]; written only when there is one.
pub const CURRENT_PRESET_KEY: &str = "current_preset";

/// Persist key marking a state taken before the instance played anything (DEF-1): loading
/// it keeps the instance fresh. Older builds ignore it.
pub const FRESH_INSERT_KEY: &str = "fresh_insert";

/// DEF-1: whether a chainless restore plays the user's last preset instead of rule 4. Only a
/// slot never loaded from a non-fresh state, still empty, at the default index.
#[must_use]
pub const fn takes_fresh_pick(
    fresh: bool,
    chained: bool,
    has_current: bool,
    preset_idx: i32,
) -> bool {
    fresh && !chained && !has_current && preset_idx == 0
}

/// The selected preset by identity, with the bytes it had when selected and the
/// `preset_idx` value it was selected under.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CurrentPreset {
    pub preset_ref: PresetRef,
    pub host_idx: i32,
    pub preset: Preset,
}

impl CurrentPreset {
    const fn identity(&self) -> (&PresetRef, i32) {
        (&self.preset_ref, self.host_idx)
    }
}

struct ChainSlot {
    stages: Option<Vec<StageConfig>>,
    current: Option<CurrentPreset>,
    /// No host state seen, or only states carrying [`FRESH_INSERT_KEY`].
    fresh: bool,
}

impl Default for ChainSlot {
    fn default() -> Self {
        Self {
            stages: None,
            current: None,
            fresh: true,
        }
    }
}

/// Chain, current preset and counters, read under one lock.
pub struct ChainView {
    pub stages: Option<Vec<StageConfig>>,
    pub current: Option<CurrentPreset>,
    /// See [`takes_fresh_pick`].
    pub fresh: bool,
    pub revision: u64,
    pub edits: u64,
    /// Host state loads and host preset picks so far: what replaced the rig (UN-8).
    pub replaced: (u64, u64),
}

impl ChainView {
    /// The preset this state shows: for a chain, the current one (else the legacy index);
    /// chainless, the one that plays. `None` while a fresh pick is still to be made.
    #[must_use]
    pub fn shown_preset(&self, preset_idx: i32, list: &PluginPresets) -> Option<CurrentPreset> {
        match (&self.stages, &self.current) {
            (Some(_), Some(current)) => Some(current.clone()),
            (Some(_), None) => resolve_chainless(None, preset_idx, list).map(|r| r.current),
            (None, _) => self.chainless(preset_idx, list).map(|r| r.current),
        }
    }

    /// See [`takes_fresh_pick`].
    #[must_use]
    pub const fn takes_fresh_pick(&self, preset_idx: i32) -> bool {
        takes_fresh_pick(
            self.fresh,
            self.stages.is_some(),
            self.current.is_some(),
            preset_idx,
        )
    }

    /// [`resolve_chainless`] for this state, except that a slot awaiting its fresh pick
    /// resolves to nothing: only a restore makes that pick, so no other path plays rule 4 for it.
    #[must_use]
    pub fn chainless(&self, preset_idx: i32, list: &PluginPresets) -> Option<Resolved> {
        if self.takes_fresh_pick(preset_idx) {
            return None;
        }
        resolve_chainless(self.current.as_ref(), preset_idx, list)
    }
}

/// The chain that plays: `Some` stages, or `None` for the preset at `preset_idx`.
///
/// Nested into `RustortionParams` so the derive calls `deserialize_fields` after
/// every `#[persist]` field of the load is written; the bump therefore follows them.
/// The mutex is a leaf lock: nothing else is ever locked while it is held.
#[derive(Default)]
pub struct PersistedChain {
    slot: Mutex<ChainSlot>,
    /// Host state loads so far.
    generation: AtomicU64,
    /// Changes not made by the editor (loads included). Bumped under the slot's lock.
    revision: AtomicU64,
    /// Accepted editor writes. Bumped under the slot's lock.
    edits: AtomicU64,
    /// Host preset picks applied (`clear_for_preset`). Bumped under the slot's lock.
    host_picks: AtomicU64,
}

impl PersistedChain {
    fn lock(&self) -> MutexGuard<'_, ChainSlot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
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
        self.lock().stages.clone()
    }

    /// The chain and the revision it belongs to, read under one lock.
    pub fn get_with_revision(&self) -> (Option<Vec<StageConfig>>, u64) {
        let guard = self.lock();
        (guard.stages.clone(), self.revision())
    }

    /// Number of accepted editor writes. One atomic load.
    pub fn edits(&self) -> u64 {
        self.edits.load(Ordering::Acquire)
    }

    /// The chain and the editor-write count it reflects, read under one lock. An applier
    /// compares the count after installing, to catch an edit made meanwhile.
    pub fn get_with_edits(&self) -> (Option<Vec<StageConfig>>, u64) {
        let guard = self.lock();
        (guard.stages.clone(), self.edits())
    }

    /// Chain, current preset and both counters in one read, for a restore or the editor.
    pub fn snapshot(&self) -> ChainView {
        let guard = self.lock();
        ChainView {
            stages: guard.stages.clone(),
            current: guard.current.clone(),
            fresh: guard.fresh,
            revision: self.revision(),
            edits: self.edits(),
            replaced: (self.generation(), self.host_picks.load(Ordering::Acquire)),
        }
    }

    /// The selected preset, if one was recorded.
    pub fn current(&self) -> Option<CurrentPreset> {
        self.lock().current.clone()
    }

    /// The selected preset's identity, without its snapshot.
    pub fn current_ref(&self) -> Option<PresetRef> {
        self.lock().current.as_ref().map(|c| c.preset_ref.clone())
    }

    /// The current preset's identity, whether a chain is stored and whether the slot is
    /// fresh, in one read.
    pub fn identity(&self) -> (Option<(PresetRef, i32)>, bool, bool) {
        let guard = self.lock();
        let identity = guard
            .current
            .as_ref()
            .map(|c| (c.preset_ref.clone(), c.host_idx));
        (identity, guard.stages.is_some(), guard.fresh)
    }

    /// Editor write, made only if nothing else changed the chain since the editor saw
    /// `seen_revision`. Not a host load. True if written.
    pub fn store_from_editor(&self, stages: &[StageConfig], seen_revision: u64) -> bool {
        let stages = Some(stages.to_vec());
        let mut guard = self.lock();
        if self.revision() != seen_revision {
            return false;
        }
        guard.stages = stages;
        self.edits.fetch_add(1, Ordering::AcqRel);
        drop(guard);
        true
    }

    /// The editor picked `current`; refused (false) for an editor that has not seen the
    /// latest change. Bumps nothing: the pick's own chain write uses the same revision.
    pub fn store_current_from_editor(&self, current: CurrentPreset, seen_revision: u64) -> bool {
        let mut guard = self.lock();
        if self.revision() != seen_revision {
            return false;
        }
        guard.current = Some(current);
        drop(guard);
        true
    }

    /// Record what a chainless restore resolved, unless anything changed since it read
    /// the state at `seen_revision` with `expected` as the current identity. Bumps nothing.
    pub fn adopt_resolved(
        &self,
        seen_revision: u64,
        expected: Option<(&PresetRef, i32)>,
        current: CurrentPreset,
    ) -> bool {
        let mut guard = self.lock();
        if self.revision() != seen_revision
            || guard.stages.is_some()
            || guard.current.as_ref().map(CurrentPreset::identity) != expected
        {
            return false;
        }
        guard.current = Some(current);
        drop(guard);
        true
    }

    /// A host preset change: `current` plays from now on. Yields (false) to a host load
    /// that landed after `generation` was read; its restore follows.
    pub fn clear_for_preset(&self, generation: u64, current: CurrentPreset) -> bool {
        let mut guard = self.lock();
        if self.generation() != generation {
            return false;
        }
        guard.stages = None;
        guard.current = Some(current);
        // Bumped before the guard drops, so a snapshot never pairs the old chain with them.
        self.host_picks.fetch_add(1, Ordering::AcqRel);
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

    fn load_from_host(
        &self,
        stages: Option<Vec<StageConfig>>,
        current: Option<CurrentPreset>,
        fresh: bool,
    ) {
        let mut guard = self.lock();
        *guard = ChainSlot {
            stages,
            current,
            fresh,
        };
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
        let guard = self.lock();
        match serialize_field(&guard.stages) {
            Ok(data) => {
                serialized.insert(CHAIN_STATE_KEY.to_owned(), data);
            }
            Err(err) => {
                nice_plug::nice_debug_assert_failure!("Could not serialize chain_state: {}", err);
            }
        }
        // Omitted when `None`, so a state with no current preset keeps today's bytes.
        if let Some(current) = &guard.current {
            match serialize_field(current) {
                Ok(data) => {
                    serialized.insert(CURRENT_PRESET_KEY.to_owned(), data);
                }
                Err(err) => log::warn!("Could not serialize current_preset: {err}"),
            }
        }
        if guard.fresh && guard.stages.is_none() && guard.current.is_none() {
            serialized.insert(FRESH_INSERT_KEY.to_owned(), "true".to_owned());
        }
        drop(guard);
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
        // Absent (an older state) or unreadable: `None`, and the legacy index rule applies.
        let current = serialized.get(CURRENT_PRESET_KEY).and_then(|data| {
            deserialize_field::<CurrentPreset>(data)
                .inspect_err(|err| log::warn!("Could not deserialize current_preset: {err}"))
                .ok()
        });
        // Presence only: this can run on the audio thread, so nothing else is read (DEF-1 B5).
        let fresh = serialized.contains_key(FRESH_INSERT_KEY);
        self.load_from_host(stages, current, fresh);
    }
}

/// A chainless restore's answer: the preset to play, and whether to record it.
pub struct Resolved {
    pub current: CurrentPreset,
    pub capture: bool,
}

/// Where a chainless state's preset comes from.
enum Source {
    Snapshot,
    /// This host index of the list.
    Listed(usize),
}

/// The restore rules for a chainless state with a snapshot taken at `snapshot_idx`.
fn source(snapshot_idx: Option<i32>, preset_idx: i32, list: &PluginPresets) -> Option<Source> {
    let Some(snapshot_idx) = snapshot_idx else {
        // Rule 4: a state saved before `current_preset`; its index meant the legacy list.
        let name = LEGACY_FACTORY_ORDER.get(usize::try_from(preset_idx).ok()?)?;
        return list
            .host_index(&PresetRef::factory(*name))
            .map(Source::Listed);
    };
    if snapshot_idx == preset_idx {
        // Rule 2: the index it was saved with.
        return Some(Source::Snapshot);
    }
    // Rule 3: the index moved without a task. One with no preset leaves the snapshot playing.
    Some(match list.at_host(preset_idx) {
        Some(_) => Source::Listed(usize::try_from(preset_idx).ok()?),
        None => Source::Snapshot,
    })
}

/// The preset a chainless state plays, or `None` to leave the engine's chain alone.
#[must_use]
pub fn resolve_chainless(
    current: Option<&CurrentPreset>,
    preset_idx: i32,
    list: &PluginPresets,
) -> Option<Resolved> {
    match source(current.map(|c| c.host_idx), preset_idx, list)? {
        Source::Snapshot => Some(Resolved {
            current: current?.clone(),
            capture: false,
        }),
        Source::Listed(host) => {
            let entry = list.entries().get(host)?;
            Some(Resolved {
                current: CurrentPreset {
                    preset_ref: entry.preset_ref.clone(),
                    host_idx: preset_idx,
                    preset: entry.preset.clone(),
                },
                capture: true,
            })
        }
    }
}

/// [`ChainView::shown_preset`]'s identity, from [`PersistedChain::identity`].
#[must_use]
pub fn shown_ref(
    identity: Option<(&PresetRef, i32)>,
    chained: bool,
    fresh: bool,
    preset_idx: i32,
    list: &PluginPresets,
) -> Option<PresetRef> {
    if takes_fresh_pick(fresh, chained, identity.is_some(), preset_idx) {
        return None;
    }
    let snapshot_idx = match identity {
        Some((preset_ref, _)) if chained => return Some(preset_ref.clone()),
        Some((_, host_idx)) => Some(host_idx),
        None => None,
    };
    match source(snapshot_idx, preset_idx, list)? {
        Source::Snapshot => identity.map(|(r, _)| r.clone()),
        Source::Listed(host) => list.entries().get(host).map(|e| e.preset_ref.clone()),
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

    /// A factory preset `name` at `host_idx` whose snapshot is one Level stage of `gain`.
    fn current(name: &str, host_idx: i32, gain: f32) -> CurrentPreset {
        CurrentPreset {
            preset_ref: PresetRef::factory(name),
            host_idx,
            preset: Preset {
                name: name.to_owned(),
                stages: vec![StageConfig::Level(LevelConfig {
                    gain,
                    bypassed: false,
                })],
                ..Preset::default()
            },
        }
    }

    fn identity_of(chain: &PersistedChain) -> Option<(String, i32)> {
        chain.current().map(|c| (c.preset_ref.name, c.host_idx))
    }

    fn snapshot_gain(current: &CurrentPreset) -> f32 {
        levels(&current.preset.stages)[0].0
    }

    // --- PS-5a: `current_preset` ---

    #[test]
    fn current_preset_round_trips_in_state() {
        let saved = PersistedChain::default();
        assert!(saved.clear_for_preset(0, current("Crunch", 4, 0.3)));
        let state = saved.serialize_fields();
        assert_eq!(state["chain_state"], "null");
        assert!(state.contains_key(CURRENT_PRESET_KEY));

        let restored = PersistedChain::default();
        restored.deserialize_fields(&state);
        let back = restored.current().expect("current_preset restored");
        assert_eq!(back.preset_ref, PresetRef::factory("Crunch"));
        assert_eq!(back.host_idx, 4);
        assert_eq!(back.preset.name, "Crunch");
        assert!((snapshot_gain(&back) - 0.3).abs() < f32::EPSILON);
        assert!(restored.get().is_none());
    }

    /// A state loaded without the marker: no longer fresh, so it serialises as before DEF-1.
    fn loaded_empty() -> PersistedChain {
        let chain = PersistedChain::default();
        chain.deserialize_fields(&fields(Some("null")));
        chain
    }

    /// [`fields`] plus the DEF-1 fresh marker.
    fn fresh_fields() -> BTreeMap<String, String> {
        let mut state = fields(Some("null"));
        state.insert("fresh_insert".to_owned(), "true".to_owned());
        state
    }

    #[test]
    fn absent_current_preset_is_not_serialised() {
        let chain = loaded_empty();
        assert_eq!(chain.serialize_fields(), fields(Some("null")));
        editor_store(&chain, &two_stages());
        assert_eq!(chain.serialize_fields(), fields(Some(TWO_STAGES_JSON)));
    }

    #[test]
    fn a_state_without_current_preset_clears_it() {
        let chain = PersistedChain::default();
        assert!(chain.clear_for_preset(0, current("Crunch", 4, 0.3)));
        chain.deserialize_fields(&fields(Some("null")));
        assert!(chain.current().is_none());
        assert_eq!(chain.generation(), 1);
    }

    #[test]
    fn an_unreadable_current_preset_loads_none_and_keeps_the_chain() {
        let chain = PersistedChain::default();
        assert!(chain.clear_for_preset(0, current("Crunch", 4, 0.3)));
        let mut state = fields(Some(TWO_STAGES_JSON));
        state.insert(
            CURRENT_PRESET_KEY.to_owned(),
            r#"{"host_idx":"four"}"#.to_owned(),
        );
        chain.deserialize_fields(&state);
        assert!(chain.current().is_none());
        assert_eq!(levels(&chain.get().unwrap()), [(0.5, false), (2.0, true)]);
        assert_eq!(chain.generation(), 1);
    }

    #[test]
    fn a_stale_editors_current_preset_is_refused() {
        let chain = PersistedChain::default();
        assert!(chain.store_current_from_editor(current("Clean", 1, 0.3), chain.revision()));
        let old = chain.revision();
        chain.mark_changed();
        assert!(!chain.store_current_from_editor(current("Crunch", 4, 1.0), old));
        assert_eq!(identity_of(&chain), Some(("Clean".to_owned(), 1)));

        // Accepted with the latest revision, and it bumps nothing.
        let revision = chain.revision();
        assert!(chain.store_current_from_editor(current("Crunch", 4, 1.0), revision));
        assert_eq!(identity_of(&chain), Some(("Crunch".to_owned(), 4)));
        assert_eq!(chain.revision(), revision);
        assert!(chain.store_from_editor(&two_stages(), revision));
    }

    #[test]
    fn adopt_resolved_writes_when_nothing_moved() {
        let chain = PersistedChain::default();
        let revision = chain.revision();
        assert!(chain.adopt_resolved(revision, None, current("Bitey", 0, 1.0)));
        assert_eq!(identity_of(&chain), Some(("Bitey".to_owned(), 0)));
        assert_eq!(chain.revision(), revision, "a bump would refuse the editor");

        let crunch = PresetRef::factory("Bitey");
        assert!(chain.adopt_resolved(revision, Some((&crunch, 0)), current("Crunch", 4, 1.0)));
        assert_eq!(identity_of(&chain), Some(("Crunch".to_owned(), 4)));
    }

    #[test]
    fn adopt_resolved_is_refused_after_the_revision_moved() {
        let chain = PersistedChain::default();
        let revision = chain.revision();
        chain.mark_changed();
        assert!(!chain.adopt_resolved(revision, None, current("Bitey", 0, 1.0)));
        assert!(chain.current().is_none());
    }

    #[test]
    fn adopt_resolved_is_refused_once_a_chain_is_stored() {
        let chain = PersistedChain::default();
        let revision = chain.revision();
        editor_store(&chain, &two_stages());
        assert_eq!(chain.revision(), revision);
        assert!(!chain.adopt_resolved(revision, None, current("Bitey", 0, 1.0)));
        assert!(chain.current().is_none());
    }

    #[test]
    fn adopt_resolved_is_refused_when_the_current_preset_changed() {
        let chain = PersistedChain::default();
        let revision = chain.revision();
        // A GUI pick between the restore's read and its capture (no revision bump).
        assert!(chain.store_current_from_editor(current("Djent", 5, 1.0), revision));
        assert!(!chain.adopt_resolved(revision, None, current("Bitey", 0, 1.0)));
        assert_eq!(identity_of(&chain), Some(("Djent".to_owned(), 5)));

        let djent = PresetRef::factory("Djent");
        assert!(!chain.adopt_resolved(revision, Some((&djent, 4)), current("Bitey", 0, 1.0)));
        let clean = PresetRef::factory("Clean");
        assert!(!chain.adopt_resolved(revision, Some((&clean, 5)), current("Bitey", 0, 1.0)));
        assert_eq!(identity_of(&chain), Some(("Djent".to_owned(), 5)));
    }

    #[test]
    fn a_preset_clear_sets_the_current_preset_with_the_chain() {
        let chain = PersistedChain::default();
        editor_store(&chain, &two_stages());
        let view = chain.snapshot();
        assert!(view.current.is_none() && view.stages.is_some());
        assert!(chain.clear_for_preset(chain.generation(), current("Crunch", 4, 0.3)));
        let view = chain.snapshot();
        assert!(view.stages.is_none());
        assert_eq!(view.current.map(|c| c.host_idx), Some(4));
        assert_eq!(view.revision, chain.revision());
        assert_eq!(view.edits, 1);
        // A clear refused for a newer load leaves the loaded state alone.
        let generation = chain.generation();
        chain.deserialize_fields(&fields(Some(TWO_STAGES_JSON)));
        assert!(!chain.clear_for_preset(generation, current("Djent", 5, 1.0)));
        assert!(chain.current().is_none());
    }

    /// RL-3d3: the view counts host loads and accepted host picks; editor writes count neither.
    #[test]
    fn the_view_counts_what_replaced_the_rig() {
        let chain = PersistedChain::default();
        assert_eq!(chain.snapshot().replaced, (0, 0));
        editor_store(&chain, &two_stages());
        assert!(chain.store_current_from_editor(current("Clean", 1, 1.0), chain.revision()));
        chain.mark_changed();
        assert_eq!(chain.snapshot().replaced, (0, 0));
        assert!(chain.clear_for_preset(chain.generation(), current("Crunch", 4, 0.3)));
        assert_eq!(chain.snapshot().replaced, (0, 1));
        let generation = chain.generation();
        chain.deserialize_fields(&fields(Some(TWO_STAGES_JSON)));
        assert_eq!(chain.snapshot().replaced, (1, 1));
        assert!(!chain.clear_for_preset(generation, current("Djent", 5, 1.0)));
        assert_eq!(
            chain.snapshot().replaced,
            (1, 1),
            "a refused clear is no pick"
        );
    }

    // --- PS-5a: the restore rules, over a list in non-name order ---

    /// Host order Zed, Alpha, Mid: display order (by name) differs from it.
    fn three() -> PluginPresets {
        let named = |name: &str| Preset {
            name: name.to_owned(),
            ..Preset::default()
        };
        PluginPresets::factory(vec![named("Zed"), named("Alpha"), named("Mid")])
    }

    fn resolved(
        current: Option<&CurrentPreset>,
        idx: i32,
        list: &PluginPresets,
    ) -> Option<(String, i32, bool)> {
        resolve_chainless(current, idx, list)
            .map(|r| (r.current.preset_ref.name, r.current.host_idx, r.capture))
    }

    #[test]
    fn rule_2_plays_the_snapshot_at_its_own_index() {
        let snap = current("Alpha", 1, 0.3);
        let r = resolve_chainless(Some(&snap), 1, &three()).unwrap();
        assert!(!r.capture);
        assert!((snapshot_gain(&r.current) - 0.3).abs() < f32::EPSILON);
    }

    #[test]
    fn rule_3_resolves_a_moved_index_through_the_list() {
        let snap = current("Alpha", 1, 0.3);
        assert_eq!(
            resolved(Some(&snap), 2, &three()),
            Some(("Mid".to_owned(), 2, true))
        );
    }

    #[test]
    fn rule_3_with_no_preset_at_the_index_keeps_the_snapshot() {
        let snap = current("Alpha", 1, 0.3);
        let r = resolve_chainless(Some(&snap), 200, &three()).unwrap();
        assert_eq!(r.current.preset_ref, PresetRef::factory("Alpha"));
        assert_eq!(r.current.host_idx, 1);
        assert!(!r.capture);
        assert!((snapshot_gain(&r.current) - 0.3).abs() < f32::EPSILON);
    }

    #[test]
    fn rule_4_reads_the_index_through_the_legacy_order() {
        let list = crate::factory::plugin_presets();
        assert_eq!(
            resolved(None, 4, list),
            Some(("Crunch".to_owned(), 4, true))
        );
        assert_eq!(resolved(None, 0, list), Some(("Bitey".to_owned(), 0, true)));
        assert_eq!(
            resolved(None, 11, list),
            Some(("Sabbath".to_owned(), 11, true))
        );
        // Out of range, or a legacy name the list lacks: nothing (today's fallback).
        assert_eq!(resolved(None, 12, list), None);
        assert_eq!(resolved(None, -1, list), None);
        assert_eq!(resolved(None, 0, &three()), None);
    }

    #[test]
    fn the_shown_ref_follows_the_same_rules() {
        let list = three();
        let alpha = PresetRef::factory("Alpha");
        // Chained: the current preset, whatever the index.
        assert_eq!(
            shown_ref(Some((&alpha, 1)), true, false, 0, &list),
            Some(alpha.clone())
        );
        // Chainless: rule 2, rule 3 (and its out-of-range case).
        assert_eq!(
            shown_ref(Some((&alpha, 1)), false, false, 1, &list),
            Some(alpha.clone())
        );
        assert_eq!(
            shown_ref(Some((&alpha, 1)), false, false, 0, &list),
            Some(PresetRef::factory("Zed"))
        );
        assert_eq!(
            shown_ref(Some((&alpha, 1)), false, false, 9, &list),
            Some(alpha)
        );
        // No current preset: rule 4, chained or not.
        let factory = crate::factory::plugin_presets();
        assert_eq!(
            shown_ref(None, true, false, 4, factory),
            Some(PresetRef::factory("Crunch"))
        );
        assert_eq!(shown_ref(None, false, false, 12, factory), None);
    }

    // --- DEF-1: the fresh-insert marker ---

    #[test]
    fn the_marker_is_written_only_while_fresh_and_empty() {
        assert_eq!(PersistedChain::default().serialize_fields(), fresh_fields());

        // Gone after an adopt, an editor pick, an editor chain write or a host pick.
        let adopted = PersistedChain::default();
        assert!(adopted.adopt_resolved(adopted.revision(), None, current("Crunch", 0, 1.0)));
        let picked = PersistedChain::default();
        assert!(picked.store_current_from_editor(current("Crunch", 4, 1.0), picked.revision()));
        let edited = PersistedChain::default();
        editor_store(&edited, &two_stages());
        let host_picked = PersistedChain::default();
        assert!(host_picked.clear_for_preset(0, current("Crunch", 4, 1.0)));
        for chain in [adopted, picked, edited, host_picked] {
            assert!(!chain.serialize_fields().contains_key(FRESH_INSERT_KEY));
        }
    }

    #[test]
    fn loading_the_marker_keeps_the_slot_fresh_and_its_absence_clears_it() {
        let chain = PersistedChain::default();
        assert!(chain.snapshot().fresh);
        chain.deserialize_fields(&fields(Some("null")));
        assert!(!chain.snapshot().fresh, "a state without the marker");
        assert_eq!(chain.generation(), 1);

        chain.deserialize_fields(&fresh_fields());
        let view = chain.snapshot();
        assert!(view.fresh && view.stages.is_none() && view.current.is_none());
        assert_eq!(
            chain.generation(),
            2,
            "a marker load still counts as a load"
        );
        assert_eq!(chain.serialize_fields(), fresh_fields());
    }

    #[test]
    fn the_fresh_rule_needs_an_empty_fresh_slot_at_index_0() {
        assert!(takes_fresh_pick(true, false, false, 0));
        assert!(!takes_fresh_pick(false, false, false, 0), "a legacy state");
        assert!(!takes_fresh_pick(true, true, false, 0), "a chain");
        assert!(!takes_fresh_pick(true, false, true, 0), "a current preset");
        assert!(!takes_fresh_pick(true, false, false, 4), "a moved index");
    }

    /// B7: until a restore makes the pick, no other resolver plays or shows rule 4's Bitey.
    #[test]
    fn a_slot_awaiting_its_fresh_pick_resolves_to_nothing_elsewhere() {
        let list = crate::factory::plugin_presets();
        let chain = PersistedChain::default();
        chain.deserialize_fields(&fresh_fields());
        let view = chain.snapshot();
        assert!(view.chainless(0, list).is_none());
        assert!(view.shown_preset(0, list).is_none());
        let (identity, chained, fresh) = chain.identity();
        assert_eq!(
            shown_ref(
                identity.as_ref().map(|(r, i)| (r, *i)),
                chained,
                fresh,
                0,
                list
            ),
            None
        );

        // A marker state at a moved index keeps rule 4: Crunch at 4.
        assert_eq!(
            view.chainless(4, list).map(|r| r.current.preset_ref),
            Some(PresetRef::factory("Crunch"))
        );
        assert_eq!(
            shown_ref(None, false, true, 4, list),
            Some(PresetRef::factory("Crunch"))
        );
        // A legacy state at 0 keeps rule 4: Bitey.
        let legacy = loaded_empty().snapshot();
        assert_eq!(
            legacy.chainless(0, list).map(|r| r.current.preset_ref),
            Some(PresetRef::factory("Bitey"))
        );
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
        // DEF-1 B3: a never-loaded empty chain adds the fresh marker; a loaded one does not.
        assert_eq!(PersistedChain::default().serialize_fields(), fresh_fields());
        let chain = loaded_empty();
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
        assert!(chain.clear_for_preset(chain.generation(), current("Crunch", 4, 1.0)));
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
        assert!(!chain.clear_for_preset(generation, current("Crunch", 4, 1.0)));
        assert_eq!(levels(&chain.get().unwrap()), [(0.25, false)]);
    }

    #[test]
    fn a_preset_clear_bumps_the_revision_and_not_the_generation() {
        let chain = PersistedChain::default();
        editor_store(&chain, &two_stages());
        let (generation, revision) = (chain.generation(), chain.revision());
        assert!(chain.clear_for_preset(generation, current("Crunch", 4, 1.0)));
        assert!(chain.get().is_none());
        assert_eq!(
            chain.generation(),
            generation,
            "a bump would queue RestoreHostState"
        );
        assert_eq!(chain.revision(), revision + 1);
        // Serialised as a chainless state, as before, plus the preset that now plays.
        let state = chain.serialize_fields();
        assert_eq!(state["chain_state"], "null");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&state[CURRENT_PRESET_KEY]).unwrap()["host_idx"],
            4
        );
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
