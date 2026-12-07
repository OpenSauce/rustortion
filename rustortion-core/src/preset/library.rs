//! The preset library both hosts share: compiled-in factory presets plus a user folder.
//! Plain sync std I/O; never touched on the audio thread.

use super::factory::load_factory_presets;
use super::manager::Baseline;
use super::{Manager, Preset, SaveError, SaveMode};
use log::warn;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// Overrides [`user_preset_dir`] (tests, portable installs).
pub const PRESET_DIR_ENV: &str = "RUSTORTION_PRESET_DIR";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    Factory,
    User,
}

/// A preset's identity: a factory and a user preset may share a name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PresetRef {
    pub source: Source,
    pub name: String,
}

impl PresetRef {
    pub fn factory(name: impl Into<String>) -> Self {
        Self {
            source: Source::Factory,
            name: name.into(),
        }
    }

    pub fn user(name: impl Into<String>) -> Self {
        Self {
            source: Source::User,
            name: name.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PresetEntry {
    pub preset_ref: PresetRef,
    pub preset: Preset,
    /// The file's bytes as listed (user presets only): what an `Update` save passes back.
    pub baseline: Option<Baseline>,
}

/// Snapshot in host order: factory presets in manifest order, then user presets by name.
#[derive(Debug, Clone, Default)]
pub struct PresetList {
    entries: Vec<PresetEntry>,
}

impl PresetList {
    pub fn entries(&self) -> &[PresetEntry] {
        &self.entries
    }

    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn host_index(&self, preset_ref: &PresetRef) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| &e.preset_ref == preset_ref)
    }

    pub fn preset_at(&self, index: usize) -> Option<&PresetRef> {
        self.entries.get(index).map(|e| &e.preset_ref)
    }
}

#[derive(Debug)]
pub enum LibraryError {
    /// A new user preset may not take a factory preset's name.
    NameReserved,
    /// Factory presets cannot be changed or deleted.
    ReadOnly,
    Save(SaveError),
    Delete(anyhow::Error),
    Scan(anyhow::Error),
}

impl fmt::Display for LibraryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameReserved => f.write_str("a factory preset already has this name"),
            Self::ReadOnly => f.write_str("factory presets are read-only"),
            Self::Save(e) => e.fmt(f),
            Self::Delete(e) => write!(f, "failed to delete preset: {e:#}"),
            Self::Scan(e) => write!(f, "failed to read the preset folder: {e:#}"),
        }
    }
}

impl std::error::Error for LibraryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Save(e) => Some(e),
            Self::Delete(e) | Self::Scan(e) => Some(e.as_ref()),
            Self::NameReserved | Self::ReadOnly => None,
        }
    }
}

pub struct PresetLibrary {
    factory: Arc<[Preset]>,
    user_dir: PathBuf,
    user: Manager,
    snapshot: Arc<PresetList>,
    /// The folder fingerprint taken just before the last successful scan.
    scanned: Option<u64>,
}

impl PresetLibrary {
    /// Open with the user folder `user_dir` (created if missing). Reads no env or `dirs`.
    pub fn open(user_dir: impl AsRef<Path>) -> anyhow::Result<Self> {
        let factory: Arc<[Preset]> = load_factory_presets()?.into();
        let user_dir = user_dir.as_ref().to_path_buf();
        // A missing folder fingerprints like an empty one, so creating it is no change.
        let scanned = Some(folder_fingerprint(&user_dir));
        let user = Manager::new(&user_dir)?;
        let mut library = Self {
            factory,
            user_dir,
            user,
            snapshot: Arc::default(),
            scanned,
        };
        library.refresh_snapshot();
        Ok(library)
    }

    /// A cheap change check over the user folder's `*.json`: names, sizes, mtimes and,
    /// on unix, inodes. Lists metadata only and parses nothing.
    pub fn fingerprint(&self) -> u64 {
        folder_fingerprint(&self.user_dir)
    }

    /// Rescan only if the folder's fingerprint moved since the last scan; returns whether it did.
    pub fn rescan_if_changed(&mut self) -> Result<bool, LibraryError> {
        if self.scanned == Some(self.fingerprint()) {
            return Ok(false);
        }
        self.rescan().map(|()| true)
    }

    pub fn factory(&self) -> &[Preset] {
        &self.factory
    }

    pub fn list(&self) -> Arc<PresetList> {
        Arc::clone(&self.snapshot)
    }

    pub fn get(&self, preset_ref: &PresetRef) -> Option<&Preset> {
        match preset_ref.source {
            Source::Factory => self.factory_preset(&preset_ref.name),
            Source::User => self.user.get_preset_by_name(&preset_ref.name),
        }
    }

    /// Resolve a bare name (hotkey, MIDI, settings): a user preset wins over a factory one.
    pub fn resolve_name(&self, name: &str) -> Option<PresetRef> {
        if self.user.preset_exists(name) {
            Some(PresetRef::user(name))
        } else {
            self.factory_preset(name).map(|_| PresetRef::factory(name))
        }
    }

    pub fn host_index(&self, preset_ref: &PresetRef) -> Option<usize> {
        self.snapshot.host_index(preset_ref)
    }

    pub fn preset_at(&self, index: usize) -> Option<PresetRef> {
        self.snapshot.preset_at(index).cloned()
    }

    /// Save into the user folder. A save that would create a user preset under a
    /// factory name is refused; a user preset already holding one may be re-saved.
    /// `Update` checks the file against `baseline`, the bytes the caller loaded
    /// (`None`: no file). Returns the baseline of the bytes written.
    pub fn save(
        &mut self,
        preset: &Preset,
        mode: SaveMode,
        baseline: Option<Baseline>,
    ) -> Result<Baseline, LibraryError> {
        // The reserved-name decision reads the list, so it must be current (PS-1b review m1).
        self.rescan_if_changed()?;
        let reserved = self.factory_preset(&preset.name).is_some();
        if reserved && (mode == SaveMode::New || !self.user.preset_exists(&preset.name)) {
            return Err(LibraryError::NameReserved);
        }
        let result = self
            .user
            .save_preset_against(preset, mode, baseline)
            .map_err(LibraryError::Save);
        self.resync();
        result
    }

    pub fn delete(&mut self, preset_ref: &PresetRef) -> Result<(), LibraryError> {
        if preset_ref.source == Source::Factory {
            return Err(LibraryError::ReadOnly);
        }
        self.rescan_if_changed()?;
        let result = self
            .user
            .delete_preset(&preset_ref.name)
            .map_err(LibraryError::Delete);
        self.resync();
        result
    }

    pub fn rescan(&mut self) -> Result<(), LibraryError> {
        // Taken first, so a write landing mid-scan still reads as a change next time.
        let fingerprint = self.fingerprint();
        let result = self.user.load_presets().map_err(LibraryError::Scan);
        self.scanned = result.is_ok().then_some(fingerprint);
        self.refresh_snapshot();
        result
    }

    /// Rescan after a write: the write's own scan ran before any fingerprint could be taken.
    fn resync(&mut self) {
        if let Err(e) = self.rescan() {
            warn!("{e}");
        }
    }

    fn factory_preset(&self, name: &str) -> Option<&Preset> {
        self.factory.iter().find(|p| p.name == name)
    }

    fn refresh_snapshot(&mut self) {
        let factory = self.factory.iter().map(|preset| PresetEntry {
            preset_ref: PresetRef::factory(preset.name.clone()),
            preset: preset.clone(),
            baseline: None,
        });
        // Manager keeps its list sorted by name.
        let user = self.user.get_presets().iter().map(|preset| PresetEntry {
            preset_ref: PresetRef::user(preset.name.clone()),
            preset: preset.clone(),
            baseline: self.user.baseline(&preset.name),
        });
        self.snapshot = Arc::new(PresetList {
            entries: factory.chain(user).collect(),
        });
    }
}

/// One `*.json` file as the fingerprint sees it.
type FileStamp = (OsString, u64, Option<SystemTime>, u64);

/// Hash of the folder's sorted `*.json` stamps. An unreadable or missing folder hashes as empty,
/// as the scan lists it. In-process only, so `DefaultHasher` is fine.
fn folder_fingerprint(dir: &Path) -> u64 {
    let mut stamps: Vec<FileStamp> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().and_then(|s| s.to_str()) == Some("json"))
        // `fs::metadata` follows symlinks, as the scan's `fs::read` does.
        .filter_map(|entry| {
            let meta = fs::metadata(entry.path()).ok()?;
            Some((
                entry.file_name(),
                meta.len(),
                meta.modified().ok(),
                file_id(&meta),
            ))
        })
        .collect();
    stamps.sort();
    let mut hasher = DefaultHasher::new();
    for stamp in &stamps {
        stamp.hash(&mut hasher);
    }
    hasher.finish()
}

/// Catches a same-size rewrite inside the mtime granularity (review m9): a replace gets a new inode.
#[cfg(unix)]
fn file_id(meta: &fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(meta)
}

#[cfg(not(unix))]
const fn file_id(_meta: &fs::Metadata) -> u64 {
    0
}

/// The user preset folder: a non-empty `override_dir` wins, else `<config_dir>/rustortion/presets`.
pub fn user_preset_dir_from(
    config_dir: Option<PathBuf>,
    override_dir: Option<OsString>,
) -> Option<PathBuf> {
    match override_dir {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => config_dir.map(|config| config.join("rustortion").join("presets")),
    }
}

/// [`user_preset_dir_from`] fed by `dirs::config_dir()` and [`PRESET_DIR_ENV`].
/// Production entry points only; tests inject a dir instead.
pub fn user_preset_dir() -> Option<PathBuf> {
    user_preset_dir_from(dirs::config_dir(), std::env::var_os(PRESET_DIR_ENV))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::InputFilterConfig;

    /// Today's host order, from the plugin's name-sorted factory list.
    const FACTORY_NAMES: [&str; 12] = [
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

    fn preset(name: &str, pitch: i32) -> Preset {
        Preset::new(
            name.to_owned(),
            Vec::new(),
            None,
            1.0,
            pitch,
            InputFilterConfig::default(),
        )
    }

    /// A user file written behind the library's back, as migration or another host would.
    fn write_user_file(dir: &Path, stem: &str, preset: &Preset) {
        let json = serde_json::to_string_pretty(preset).unwrap();
        fs::write(dir.join(format!("{stem}.json")), json).unwrap();
    }

    fn refs(list: &PresetList) -> Vec<PresetRef> {
        list.entries()
            .iter()
            .map(|e| e.preset_ref.clone())
            .collect()
    }

    fn baseline_of(list: &PresetList, name: &str) -> Option<Baseline> {
        let index = list.host_index(&PresetRef::user(name))?;
        list.entries()[index].baseline
    }

    fn file_count(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn merged_list_is_factory_then_user() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        library
            .save(&preset("Zed", 0), SaveMode::New, None)
            .unwrap();
        library
            .save(&preset("Alpha", 0), SaveMode::New, None)
            .unwrap();

        let mut expected: Vec<PresetRef> = FACTORY_NAMES.map(PresetRef::factory).to_vec();
        expected.push(PresetRef::user("Alpha"));
        expected.push(PresetRef::user("Zed"));
        assert_eq!(refs(&library.list()), expected);
    }

    #[test]
    fn an_old_snapshot_is_unchanged_by_later_saves() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        let before = library.list();
        library
            .save(&preset("Mine", 0), SaveMode::New, None)
            .unwrap();
        assert_eq!(before.len(), 12);
        assert_eq!(library.list().len(), 13);
    }

    #[test]
    fn name_reference_resolves_user_first() {
        let dir = tempfile::tempdir().unwrap();
        write_user_file(dir.path(), "Crunch", &preset("Crunch", -3));
        write_user_file(dir.path(), "Mine", &preset("Mine", 0));
        let library = PresetLibrary::open(dir.path()).unwrap();

        assert_eq!(
            library.resolve_name("Crunch"),
            Some(PresetRef::user("Crunch"))
        );
        assert_eq!(
            library.resolve_name("Bitey"),
            Some(PresetRef::factory("Bitey"))
        );
        assert_eq!(library.resolve_name("Mine"), Some(PresetRef::user("Mine")));
        assert_eq!(library.resolve_name("Nobody"), None);

        // Both stay listed and fetchable by ref.
        let user = library.get(&PresetRef::user("Crunch")).unwrap();
        assert_eq!(user.pitch_shift_semitones, -3);
        assert!(library.get(&PresetRef::factory("Crunch")).is_some());
        assert!(library.get(&PresetRef::factory("Mine")).is_none());
    }

    #[test]
    fn factory_names_are_reserved_for_new_saves() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        for name in FACTORY_NAMES {
            let err = library
                .save(&preset(name, 0), SaveMode::New, None)
                .unwrap_err();
            assert!(matches!(err, LibraryError::NameReserved), "{name}: {err}");
        }
        assert_eq!(file_count(dir.path()), 0);
        assert_eq!(library.list().len(), 12);
    }

    /// Overwrite and Update would create the same shadowing file when no user copy exists.
    #[test]
    fn factory_name_without_user_copy_is_refused_in_every_mode() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        for mode in [SaveMode::ConfirmedOverwrite, SaveMode::Update] {
            let err = library.save(&preset("Crunch", 0), mode, None).unwrap_err();
            assert!(matches!(err, LibraryError::NameReserved), "{mode:?}: {err}");
        }
        assert_eq!(file_count(dir.path()), 0);
    }

    /// A user preset that already holds a factory name (migration) can still be re-saved.
    #[test]
    fn user_copy_of_a_factory_name_can_be_updated() {
        let dir = tempfile::tempdir().unwrap();
        write_user_file(dir.path(), "Crunch", &preset("Crunch", -3));
        let mut library = PresetLibrary::open(dir.path()).unwrap();

        let loaded = baseline_of(&library.list(), "Crunch");
        library
            .save(&preset("Crunch", 5), SaveMode::Update, loaded)
            .unwrap();
        let user = library.get(&PresetRef::user("Crunch")).unwrap();
        assert_eq!(user.pitch_shift_semitones, 5);
        assert_eq!(file_count(dir.path()), 1);
    }

    #[test]
    fn listed_baseline_is_the_written_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        let written = library
            .save(&preset("Mine", 0), SaveMode::New, None)
            .unwrap();
        assert_eq!(baseline_of(&library.list(), "Mine"), Some(written));
        assert_eq!(library.list().entries()[0].baseline, None);
    }

    #[test]
    fn fingerprint_tracks_json_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let library = PresetLibrary::open(dir.path().join("created")).unwrap();
        let empty = library.fingerprint();
        assert_eq!(empty, folder_fingerprint(&dir.path().join("missing")));

        let user_dir = dir.path().join("created");
        fs::write(user_dir.join("notes.txt"), "x").unwrap();
        fs::write(user_dir.join(".Lead.1.0.tmp"), "x").unwrap();
        assert_eq!(library.fingerprint(), empty, "non-json files count");

        write_user_file(&user_dir, "A", &preset("A", 0));
        let one = library.fingerprint();
        assert_ne!(one, empty);
        assert_eq!(library.fingerprint(), one, "not deterministic");

        fs::rename(user_dir.join("A.json"), user_dir.join("B.json")).unwrap();
        assert_ne!(library.fingerprint(), one, "a rename went unseen");
    }

    #[test]
    fn rescan_if_changed_scans_only_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        assert!(!library.rescan_if_changed().unwrap());

        write_user_file(dir.path(), "Ext", &preset("Ext", 0));
        assert!(library.rescan_if_changed().unwrap());
        assert!(library.get(&PresetRef::user("Ext")).is_some());
        assert!(!library.rescan_if_changed().unwrap());

        // Our own writes resync, so they are no change either.
        library
            .save(&preset("Mine", 0), SaveMode::New, None)
            .unwrap();
        library.delete(&PresetRef::user("Ext")).unwrap();
        assert!(!library.rescan_if_changed().unwrap());
    }

    #[test]
    fn library_moves_to_a_worker_thread() {
        const fn assert_send<T: Send + 'static>() {}
        assert_send::<PresetLibrary>();
        assert_send::<LibraryError>();
    }

    #[test]
    fn user_save_errors_are_wrapped() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        library
            .save(&preset("Mine", 0), SaveMode::New, None)
            .unwrap();
        let err = library
            .save(&preset("Mine", 1), SaveMode::New, None)
            .unwrap_err();
        assert!(
            matches!(err, LibraryError::Save(SaveError::NameTaken)),
            "{err}"
        );
    }

    #[test]
    fn delete_factory_is_read_only() {
        let dir = tempfile::tempdir().unwrap();
        write_user_file(dir.path(), "Crunch", &preset("Crunch", -3));
        let mut library = PresetLibrary::open(dir.path()).unwrap();

        let err = library.delete(&PresetRef::factory("Crunch")).unwrap_err();
        assert!(matches!(err, LibraryError::ReadOnly), "{err}");
        assert!(dir.path().join("Crunch.json").exists());
        assert_eq!(library.list().len(), 13);

        library.delete(&PresetRef::user("Crunch")).unwrap();
        assert!(!dir.path().join("Crunch.json").exists());
        assert_eq!(
            library.resolve_name("Crunch"),
            Some(PresetRef::factory("Crunch"))
        );
    }

    #[test]
    fn host_index_is_stable_when_user_presets_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        let check_factory = |library: &PresetLibrary| {
            for (index, name) in FACTORY_NAMES.iter().enumerate() {
                assert_eq!(library.host_index(&PresetRef::factory(*name)), Some(index));
            }
        };
        check_factory(&library);

        // "Aardvark" sorts before every factory name; user rows still follow.
        library
            .save(&preset("Aardvark", 0), SaveMode::New, None)
            .unwrap();
        library
            .save(&preset("Zulu", 0), SaveMode::New, None)
            .unwrap();
        check_factory(&library);
        assert_eq!(library.host_index(&PresetRef::user("Aardvark")), Some(12));
        assert_eq!(library.host_index(&PresetRef::user("Zulu")), Some(13));

        library.delete(&PresetRef::user("Aardvark")).unwrap();
        check_factory(&library);
        assert_eq!(library.host_index(&PresetRef::user("Zulu")), Some(12));

        write_user_file(dir.path(), "Added", &preset("Added", 0));
        library.rescan().unwrap();
        check_factory(&library);
    }

    #[test]
    fn preset_at_round_trips_host_index() {
        let dir = tempfile::tempdir().unwrap();
        write_user_file(dir.path(), "Crunch", &preset("Crunch", -3));
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        library
            .save(&preset("Mine", 0), SaveMode::New, None)
            .unwrap();

        let len = library.list().len();
        assert_eq!(len, 14);
        for index in 0..len {
            let preset_ref = library.preset_at(index).unwrap();
            assert_eq!(
                library.host_index(&preset_ref),
                Some(index),
                "{preset_ref:?}"
            );
        }
        assert_eq!(library.preset_at(len), None);
        assert_eq!(library.host_index(&PresetRef::user("Nobody")), None);
        assert_eq!(library.host_index(&PresetRef::factory("Mine")), None);
    }

    #[test]
    fn user_preset_dir_honours_override() {
        let config = Some(PathBuf::from("/home/u/.config"));
        let default = PathBuf::from("/home/u/.config")
            .join("rustortion")
            .join("presets");
        assert_eq!(
            user_preset_dir_from(config.clone(), Some(OsString::from("/portable/presets"))),
            Some(PathBuf::from("/portable/presets"))
        );
        assert_eq!(
            user_preset_dir_from(config.clone(), None),
            Some(default.clone())
        );
        // An empty variable counts as unset.
        assert_eq!(
            user_preset_dir_from(config, Some(OsString::new())),
            Some(default)
        );
        assert_eq!(
            user_preset_dir_from(None, Some(OsString::from("/p"))),
            Some(PathBuf::from("/p"))
        );
        assert_eq!(user_preset_dir_from(None, None), None);
    }

    /// PS-5a persists refs in the host state, so the wire form is pinned.
    #[test]
    fn preset_ref_serialises_stably() {
        let json = serde_json::to_string(&PresetRef::user("Lead")).unwrap();
        assert_eq!(json, r#"{"source":"User","name":"Lead"}"#);
        let back: PresetRef =
            serde_json::from_str(r#"{"source":"Factory","name":"Crunch"}"#).unwrap();
        assert_eq!(back, PresetRef::factory("Crunch"));
    }
}
