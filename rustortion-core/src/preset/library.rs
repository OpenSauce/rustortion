//! The preset library both hosts share: the user folder, where the shipped presets are
//! seeded as ordinary files ([`super::seed`]). Plain sync std I/O; never on the audio thread.

use super::factory::load_factory_presets;
use super::manager::Baseline;
use super::seed::{Recorded, read_record};
use super::{Manager, Preset, SaveError, SaveMode};
use log::warn;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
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

/// A preset's identity. `Factory` refs name the embedded copies: old plugin states carry
/// them, and the library lists them only as the read-only fallback.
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

/// Snapshot sorted by name; positions are list positions, not host preset numbers.
///
/// The user folder's presets, plus a read-only `Factory` entry for each shipped preset never
/// seeded there (the fallback, C1). A `Factory` and a `User` entry never share a name.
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

    /// The list position of `preset_ref` (not a host number: PS-5b computes those).
    pub fn host_index(&self, preset_ref: &PresetRef) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| &e.preset_ref == preset_ref)
    }

    /// The ref at list position `index`.
    pub fn preset_at(&self, index: usize) -> Option<&PresetRef> {
        self.entries.get(index).map(|e| &e.preset_ref)
    }

    /// The listed ref `preset_ref` stands for: itself, or for an unlisted `Factory` ref (an old
    /// state, a fallback since seeded) the user preset of that name (C5). `None`: gone.
    pub fn resolve(&self, preset_ref: &PresetRef) -> Option<&PresetRef> {
        let listed = |r: &PresetRef| self.entries.iter().find(|e| &e.preset_ref == r);
        listed(preset_ref)
            .or_else(|| {
                (preset_ref.source == Source::Factory)
                    .then(|| listed(&PresetRef::user(&preset_ref.name)))
                    .flatten()
            })
            .map(|e| &e.preset_ref)
    }
}

#[derive(Debug)]
pub enum LibraryError {
    /// A fallback (`Factory`) entry: there is no file to change or delete.
    ReadOnly,
    Save(SaveError),
    Delete(anyhow::Error),
    Scan(anyhow::Error),
}

impl fmt::Display for LibraryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnly => f.write_str("this preset is not in the preset folder"),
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
            Self::ReadOnly => None,
        }
    }
}

pub struct PresetLibrary {
    /// The embedded shipped presets, in manifest order.
    factory: Arc<[Preset]>,
    user_dir: PathBuf,
    user: Manager,
    snapshot: Arc<PresetList>,
    /// The folder fingerprint taken just before the last scan attempt.
    scanned: u64,
    /// The last scan failed, so the list (and which file holds which name, what a delete
    /// removes) may be stale even where the fingerprint agrees.
    scan_failed: bool,
}

impl PresetLibrary {
    /// Open with the user folder `user_dir` (created if missing). Reads no env or `dirs`.
    /// A folder that cannot be created still opens with the fallback (C1); one that cannot
    /// be read lists every embedded preset read-only until it can;
    /// only a factory preset that fails to parse (a broken build) is an error.
    pub fn open(user_dir: impl AsRef<Path>) -> anyhow::Result<Self> {
        let factory: Arc<[Preset]> = load_factory_presets()?.into();
        let user_dir = user_dir.as_ref().to_path_buf();
        if let Err(e) = fs::create_dir_all(&user_dir) {
            warn!(
                "Cannot create the preset folder {}: {e}",
                user_dir.display()
            );
        }
        let user = Manager::unscanned(&user_dir);
        let mut library = Self {
            factory,
            user_dir,
            user,
            snapshot: Arc::default(),
            scanned: 0,
            scan_failed: false,
        };
        if let Err(e) = library.rescan() {
            // No good list to keep: every embedded preset, read-only, so the app stays usable.
            warn!("{e}");
            library.snapshot = Arc::new(PresetList {
                entries: library.factory_entries(|_| true),
            });
        }
        Ok(library)
    }

    /// A cheap change check over the user folder's `*.json`: names, sizes, mtimes and,
    /// on unix, inodes and ctimes. Lists metadata only and parses nothing.
    pub fn fingerprint(&self) -> u64 {
        folder_fingerprint(&self.user_dir)
    }

    /// Rescan only if the folder's fingerprint moved since the last scan; returns whether it did.
    pub fn rescan_if_changed(&mut self) -> Result<bool, LibraryError> {
        if self.scanned == self.fingerprint() {
            return Ok(false);
        }
        self.rescan().map(|()| true)
    }

    /// The embedded shipped presets in manifest order, whatever the folder holds.
    pub fn factory(&self) -> &[Preset] {
        &self.factory
    }

    pub fn list(&self) -> Arc<PresetList> {
        Arc::clone(&self.snapshot)
    }

    /// Reads the published list, which survives a failed scan; the Manager's may not.
    pub fn get(&self, preset_ref: &PresetRef) -> Option<&Preset> {
        let index = self.snapshot.host_index(preset_ref)?;
        Some(&self.snapshot.entries[index].preset)
    }

    /// Resolve a bare name (hotkey, MIDI, settings) against the list only: a deleted seeded
    /// preset is never reached through its embedded copy (C1).
    pub fn resolve_name(&self, name: &str) -> Option<PresetRef> {
        [PresetRef::user(name), PresetRef::factory(name)]
            .into_iter()
            .find(|r| self.snapshot.host_index(r).is_some())
    }

    /// [`PresetList::resolve`] over the current list.
    pub fn resolve(&self, preset_ref: &PresetRef) -> Option<PresetRef> {
        self.snapshot.resolve(preset_ref).cloned()
    }

    pub fn host_index(&self, preset_ref: &PresetRef) -> Option<usize> {
        self.snapshot.host_index(preset_ref)
    }

    pub fn preset_at(&self, index: usize) -> Option<PresetRef> {
        self.snapshot.preset_at(index).cloned()
    }

    /// Save into the user folder, under any name. `Update` checks the file against
    /// `baseline`, the bytes the caller loaded (`None`: no file). Returns the baseline of
    /// the bytes written.
    pub fn save(
        &mut self,
        preset: &Preset,
        mode: SaveMode,
        baseline: Option<Baseline>,
    ) -> Result<Baseline, LibraryError> {
        self.rescan_before_write()?;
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
        self.rescan_before_write()?;
        let result = self
            .user
            .delete_preset(&preset_ref.name)
            .map_err(LibraryError::Delete);
        self.resync();
        result
    }

    /// A failed rescan keeps the last good list. Its fingerprint is still recorded, so
    /// `rescan_if_changed` retries only once the folder looks different (an unreadable
    /// folder fingerprints by its error, so becoming readable again counts).
    pub fn rescan(&mut self) -> Result<(), LibraryError> {
        // Taken first, so a write landing mid-scan still reads as a change next time.
        self.scanned = self.fingerprint();
        self.scan_failed = true;
        self.user.reload_presets().map_err(LibraryError::Scan)?;
        self.scan_failed = false;
        self.refresh_snapshot();
        Ok(())
    }

    /// After a failed scan, always rescan (PS-3 re-review n2): a delete removes the file the
    /// last scan attributed to the name, so that scan must be current. Polls keep `rescan_if_changed`.
    fn rescan_before_write(&mut self) -> Result<(), LibraryError> {
        if self.scan_failed {
            self.rescan()
        } else {
            self.rescan_if_changed().map(drop)
        }
    }

    /// Rescan after a write: the write's own scan ran before any fingerprint could be taken.
    fn resync(&mut self) {
        if let Err(e) = self.rescan() {
            warn!("{e}");
        }
    }

    /// The user presets, plus the fallback: shipped names neither recorded as seeded nor
    /// on disk (C1). An unreadable record in a readable folder lists no fallback, as what was
    /// seeded is unknown.
    fn refresh_snapshot(&mut self) {
        let user = self.user.get_presets().iter().map(|preset| PresetEntry {
            preset_ref: PresetRef::user(preset.name.clone()),
            preset: preset.clone(),
            baseline: self.user.baseline(&preset.name),
        });
        let mut entries: Vec<PresetEntry> = user.collect();
        let on_disk: HashSet<&str> = entries.iter().map(|e| e.preset_ref.name.as_str()).collect();
        let recorded = read_record(&self.user_dir);
        let unseeded = |name: &str| match &recorded {
            Recorded::Absent => true,
            Recorded::Names(names) => !names.contains(name),
            Recorded::Unknown(_) => false,
        };
        let fallback = self.factory_entries(|name| unseeded(name) && !on_disk.contains(name));
        entries.extend(fallback);
        entries.sort_by(|a, b| a.preset_ref.name.cmp(&b.preset_ref.name));
        self.snapshot = Arc::new(PresetList { entries });
    }

    /// Read-only entries for the embedded presets `keep` accepts, sorted by name.
    fn factory_entries(&self, keep: impl Fn(&str) -> bool) -> Vec<PresetEntry> {
        let mut entries: Vec<PresetEntry> = self
            .factory
            .iter()
            .filter(|p| keep(&p.name))
            .map(|preset| PresetEntry {
                preset_ref: PresetRef::factory(preset.name.clone()),
                preset: preset.clone(),
                baseline: None,
            })
            .collect();
        entries.sort_by(|a, b| a.preset_ref.name.cmp(&b.preset_ref.name));
        entries
    }
}

/// One `*.json` file as the fingerprint sees it.
type FileStamp = (OsString, u64, Option<SystemTime>, UnixIds);

/// Hash of the folder's sorted `*.json` stamps. A missing folder hashes as empty, as the scan
/// lists it; an unreadable one hashes by its error kind. In-process only, so `DefaultHasher` is fine.
fn folder_fingerprint(dir: &Path) -> u64 {
    let mut hasher = DefaultHasher::new();
    match json_stamps(dir) {
        Ok(stamps) => {
            for stamp in &stamps {
                stamp.hash(&mut hasher);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            "unreadable".hash(&mut hasher);
            e.kind().hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn json_stamps(dir: &Path) -> io::Result<Vec<FileStamp>> {
    let mut stamps = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        // `fs::metadata` follows symlinks, as the scan's `fs::read` does. A file gone since
        // the listing is skipped, as the scan would.
        if let Ok(meta) = fs::metadata(entry.path()) {
            let stamp = (
                entry.file_name(),
                meta.len(),
                meta.modified().ok(),
                unix_ids(&meta),
            );
            stamps.push(stamp);
        }
    }
    stamps.sort();
    Ok(stamps)
}

/// Inode, ctime seconds, ctime nanoseconds: a replace gets a new inode and an in-place
/// rewrite moves ctime, even at the same size inside the mtime granularity (review m9, C1).
type UnixIds = (u64, i64, i64);

#[cfg(unix)]
fn unix_ids(meta: &fs::Metadata) -> UnixIds {
    use std::os::unix::fs::MetadataExt;
    (meta.ino(), meta.ctime(), meta.ctime_nsec())
}

#[cfg(not(unix))]
const fn unix_ids(_meta: &fs::Metadata) -> UnixIds {
    (0, 0, 0)
}

/// The user preset folder: a non-empty `override_dir` wins, else `<config_dir>/rustortion/presets`.
pub fn user_preset_dir_from(
    config_dir: Option<PathBuf>,
    override_dir: Option<OsString>,
) -> Option<PathBuf> {
    match override_dir {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => config_dir.map(|config| crate::user_config_dir_in(&config).join("presets")),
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

    /// An unseeded folder: its files plus every shipped name not on disk, A-Z together.
    #[test]
    fn list_is_user_files_plus_the_fallback_a_to_z() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        library
            .save(&preset("Zed", 0), SaveMode::New, None)
            .unwrap();
        library
            .save(&preset("Crunch", 0), SaveMode::New, None)
            .unwrap();
        library
            .save(&preset("Alpha", 0), SaveMode::New, None)
            .unwrap();

        let mut expected: Vec<PresetRef> = FACTORY_NAMES
            .iter()
            .filter(|n| **n != "Crunch")
            .map(|n| PresetRef::factory(*n))
            .collect();
        expected.extend(["Alpha", "Crunch", "Zed"].map(PresetRef::user));
        expected.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(refs(&library.list()), expected);
    }

    /// C1: once recorded as seeded, a shipped name has no fallback entry, file or not.
    #[test]
    fn recorded_names_have_no_fallback() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(crate::preset::seed::SEED_RECORD),
            r#"{"version": 1, "names": ["Bitey", "Crunch"]}"#,
        )
        .unwrap();
        write_user_file(dir.path(), "Crunch", &preset("Crunch", 1));
        let library = PresetLibrary::open(dir.path()).unwrap();

        let list = library.list();
        assert_eq!(
            list.len(),
            11,
            "10 unseeded shipped names and the user Crunch"
        );
        assert!(library.get(&PresetRef::factory("Bitey")).is_none());
        assert!(library.get(&PresetRef::factory("Crunch")).is_none());
        assert!(library.get(&PresetRef::user("Crunch")).is_some());
        assert!(library.get(&PresetRef::factory("Clean")).is_some());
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

        // The user file takes the name: no factory entry shares it.
        let user = library.get(&PresetRef::user("Crunch")).unwrap();
        assert_eq!(user.pitch_shift_semitones, -3);
        assert!(library.get(&PresetRef::factory("Crunch")).is_none());
        assert!(library.get(&PresetRef::factory("Mine")).is_none());
    }

    /// C1: a bare name reaches only listed presets, never an embedded copy the folder
    /// recorded as seeded and the player deleted.
    #[test]
    fn resolve_name_never_returns_an_unlisted_embedded_preset() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(crate::preset::seed::SEED_RECORD),
            r#"{"version": 1, "names": ["Bitey"]}"#,
        )
        .unwrap();
        let library = PresetLibrary::open(dir.path()).unwrap();
        assert_eq!(library.resolve_name("Bitey"), None);
        assert_eq!(
            library.resolve_name("Clean"),
            Some(PresetRef::factory("Clean"))
        );
    }

    /// C5: an unlisted `Factory` ref (an old plugin state, a fallback since seeded) stands
    /// for the user preset of that name; only a name with neither entry is gone.
    #[test]
    fn a_factory_ref_resolves_to_the_same_name_user_preset() {
        let dir = tempfile::tempdir().unwrap();
        write_user_file(dir.path(), "Crunch", &preset("Crunch", -3));
        fs::write(
            dir.path().join(crate::preset::seed::SEED_RECORD),
            r#"{"version": 1, "names": ["Bitey", "Crunch"]}"#,
        )
        .unwrap();
        let library = PresetLibrary::open(dir.path()).unwrap();

        assert_eq!(
            library.resolve(&PresetRef::factory("Crunch")),
            Some(PresetRef::user("Crunch"))
        );
        assert_eq!(
            library.resolve(&PresetRef::factory("Clean")),
            Some(PresetRef::factory("Clean"))
        );
        assert_eq!(library.resolve(&PresetRef::factory("Bitey")), None);
        // A user ref never falls back to a factory entry.
        assert_eq!(library.resolve(&PresetRef::user("Clean")), None);
        assert_eq!(
            library.resolve(&PresetRef::user("Crunch")),
            Some(PresetRef::user("Crunch"))
        );
    }

    /// No name is reserved: a shipped name saves as an ordinary user preset in every mode.
    #[test]
    fn shipped_names_save_as_user_presets() {
        for mode in [
            SaveMode::New,
            SaveMode::ConfirmedOverwrite,
            SaveMode::Update,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut library = PresetLibrary::open(dir.path()).unwrap();
            library
                .save(&preset("Crunch", 4), mode, None)
                .unwrap_or_else(|e| panic!("{mode:?}: {e}"));
            assert_eq!(file_count(dir.path()), 1);
            let user = library.get(&PresetRef::user("Crunch")).unwrap();
            assert_eq!(user.pitch_shift_semitones, 4);
            assert!(library.get(&PresetRef::factory("Crunch")).is_none());
        }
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
        let bitey = library
            .list()
            .host_index(&PresetRef::factory("Bitey"))
            .unwrap();
        assert_eq!(library.list().entries()[bitey].baseline, None);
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

    /// Restores a folder's permissions on drop, so the temp dir can be removed.
    #[cfg(unix)]
    struct Unlock<'a>(&'a Path);

    #[cfg(unix)]
    impl Drop for Unlock<'_> {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(self.0, fs::Permissions::from_mode(0o755));
        }
    }

    /// PS-SEED ruling: a folder that cannot be read at open lists every embedded preset
    /// read-only, so the app stays usable; nothing is written. Once readable, the real list.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_folder_opens_with_every_embedded_preset() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        write_user_file(dir.path(), "Mine", &preset("Mine", 2));
        fs::write(
            dir.path().join(crate::preset::seed::SEED_RECORD),
            r#"{"version": 1, "names": ["Bitey"]}"#,
        )
        .unwrap();

        let unlock = Unlock(dir.path());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(dir.path()).is_ok() {
            eprintln!("skipped: mode 000 does not block this user (root?)");
            return;
        }
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        let expected: Vec<PresetRef> = FACTORY_NAMES.map(PresetRef::factory).to_vec();
        assert_eq!(refs(&library.list()), expected);
        assert_eq!(
            library.resolve_name("Bitey"),
            Some(PresetRef::factory("Bitey"))
        );

        drop(unlock);
        assert!(library.rescan_if_changed().unwrap(), "recovery went unseen");
        let list = library.list();
        assert!(list.host_index(&PresetRef::user("Mine")).is_some());
        assert!(list.host_index(&PresetRef::factory("Bitey")).is_none());
        assert_eq!(list.len(), 12, "Mine and the 11 unrecorded shipped names");
    }

    /// Review C2: an unreadable folder must not wipe the user presets or fail on every poll.
    #[cfg(unix)]
    #[test]
    fn a_failed_rescan_keeps_the_last_good_list() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        write_user_file(dir.path(), "Mine", &preset("Mine", 2));
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        let has_mine = |library: &PresetLibrary| {
            library
                .list()
                .host_index(&PresetRef::user("Mine"))
                .is_some()
                && library.get(&PresetRef::user("Mine")).is_some()
                && library.resolve_name("Mine") == Some(PresetRef::user("Mine"))
        };

        let unlock = Unlock(dir.path());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(dir.path()).is_ok() {
            eprintln!("skipped: mode 000 does not block this user (root?)");
            return;
        }
        assert!(library.rescan_if_changed().is_err());
        assert!(has_mine(&library), "a failed poll dropped the user presets");
        for _ in 0..3 {
            assert!(
                !library.rescan_if_changed().unwrap(),
                "retried the same failure"
            );
        }
        assert!(library.rescan().is_err());
        assert!(
            has_mine(&library),
            "a failed rescan dropped the user presets"
        );

        drop(unlock);
        assert!(library.rescan_if_changed().unwrap(), "recovery went unseen");
        assert!(has_mine(&library));
    }

    /// PS-3 re-review n2, re-aimed by PS-4 review M2: a scan that failed after its
    /// fingerprint was taken leaves stale attributions the fingerprint calls current. A
    /// delete removes the file the last scan named, so it must rescan anyway.
    #[cfg(unix)]
    #[test]
    fn failed_scan_forces_rescan_before_next_write() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        write_user_file(dir.path(), "A", &preset("A", 1));
        let mut library = PresetLibrary::open(dir.path()).unwrap();
        // Elsewhere, `A` goes and `B` lands in its file.
        write_user_file(dir.path(), "A", &preset("B", 2));

        let unlock = Unlock(dir.path());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(dir.path()).is_ok() {
            eprintln!("skipped: mode 000 does not block this user (root?)");
            return;
        }
        assert!(library.rescan().is_err());
        drop(unlock);
        // The race: the folder now fingerprints as scanned, but the scan never read it.
        library.scanned = library.fingerprint();
        assert!(library.get(&PresetRef::user("A")).is_some(), "stale list");

        assert!(library.delete(&PresetRef::user("A")).is_err());
        let survivor: Preset =
            serde_json::from_slice(&fs::read(dir.path().join("A.json")).unwrap()).unwrap();
        assert_eq!(survivor.name, "B", "the stale attribution deleted B");
        assert!(library.get(&PresetRef::user("B")).is_some());

        // Polls keep their once-per-failure rule: no change, no scan.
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
        assert_eq!(library.list().len(), 12);

        // Unseeded, so the shipped Crunch is listed again once the file is gone.
        library.delete(&PresetRef::user("Crunch")).unwrap();
        assert!(!dir.path().join("Crunch.json").exists());
        assert_eq!(
            library.resolve_name("Crunch"),
            Some(PresetRef::factory("Crunch"))
        );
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
        assert_eq!(len, 13);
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
