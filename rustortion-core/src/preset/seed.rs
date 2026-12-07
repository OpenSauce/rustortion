//! Seeding: copy the shipped presets into the user folder as ordinary files, once each.
//!
//! The folder's `.rustortion-seeded` record lists every shipped name ever placed or found
//! there, so a deleted or renamed shipped preset stays gone. Deleting the record alone (or
//! syncing the folder without dotfiles) seeds them again, as a fresh folder does. Records are
//! keyed by `name`, so shipped names are frozen like `LEGACY_FACTORY_ORDER`: renaming one
//! in a release would seed a second copy.

use super::atomic;
use super::factory::FactoryFile;
use super::manager::{Manager, SaveError, parse_preset, stable_hash};
use super::migrate::PAST_SHIPPED_HASHES;
use log::warn;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The record of seeded names, in the user folder. Not `*.json`, so scans never list it.
pub const SEED_RECORD: &str = ".rustortion-seeded";
/// Held for a whole pass; the record itself cannot be locked, as its rename replaces the inode.
pub const SEED_LOCK: &str = ".rustortion-seed.lock";
const RECORD_VERSION: u32 = 1;
/// Unlocked passes re-check the record after writing it; this bounds the rewrites.
const MAX_COMMITS: usize = 3;
/// How long a pass waits for another seeder's lock before skipping (a hung host must not
/// hang start-up). The pass itself takes milliseconds.
pub const LOCK_WAIT: Duration = Duration::from_secs(2);
const LOCK_RETRY: Duration = Duration::from_millis(25);

/// Why a whole pass, or its record write, did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeedError {
    /// The folder could not be created, locked or read: nothing was written.
    Folder(String),
    /// The record is unreadable, unparseable or from a newer version: nothing was seeded
    /// and the record was left as it is.
    Record(String),
    /// The presets were placed but the record was not written; the next pass records them.
    RecordWrite(String),
    /// Another seeder held the lock past [`LOCK_WAIT`]: skipped, nothing written, retried
    /// next pass.
    Busy,
}

impl std::fmt::Display for SeedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Folder(why) | Self::Record(why) | Self::RecordWrite(why) => f.write_str(why),
            Self::Busy => write!(f, "skipped: {SEED_LOCK} is held by another seeder"),
        }
    }
}

/// What one [`seed`] pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedReport {
    /// Names written fresh from the embedded bytes.
    pub seeded: Vec<String>,
    /// Names already carried by a file in the folder: that file was kept, and recorded.
    pub kept: Vec<String>,
    /// Untouched copies of an older shipped version, replaced by the current bytes.
    pub refreshed: Vec<String>,
    /// Entries that could not be written, with the reason. Unrecorded, so retried next pass.
    pub failed: Vec<(String, String)>,
    pub error: Option<SeedError>,
    /// An earlier pass in this process already seeded the folder; nothing was read.
    pub already_done: bool,
}

impl SeedReport {
    /// Everything was seeded and recorded.
    pub const fn is_clean(&self) -> bool {
        self.error.is_none() && self.failed.is_empty()
    }

    /// The reason for a "could not set up the preset folder" line, if there is one. An
    /// unreadable record or a busy lock is only logged: someone else set the folder up.
    pub fn failure(&self) -> Option<&str> {
        match &self.error {
            Some(SeedError::Folder(why) | SeedError::RecordWrite(why)) => Some(why),
            Some(SeedError::Record(_) | SeedError::Busy) => None,
            None => self.failed.first().map(|(_, why)| why.as_str()),
        }
    }
}

/// The record as a library reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Recorded {
    /// No record (or no folder): nothing was ever seeded here.
    Absent,
    Names(BTreeSet<String>),
    /// Unreadable, unparseable or newer: what was seeded is unknown.
    Unknown(String),
}

#[derive(Deserialize)]
struct RecordVersion {
    version: u32,
}

#[derive(Serialize, Deserialize)]
struct RecordFile {
    version: u32,
    names: BTreeSet<String>,
}

pub(crate) fn read_record(dir: &Path) -> Recorded {
    // A folder that does not exist (or cannot be reached) has seeded nothing.
    if !dir.is_dir() {
        return Recorded::Absent;
    }
    let bytes = match fs::read(dir.join(SEED_RECORD)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Recorded::Absent,
        Err(e) => return Recorded::Unknown(format!("cannot read {SEED_RECORD}: {e}")),
    };
    match serde_json::from_slice::<RecordVersion>(&bytes) {
        Ok(RecordVersion { version }) if version == RECORD_VERSION => {}
        Ok(RecordVersion { version }) => {
            return Recorded::Unknown(format!("{SEED_RECORD} is version {version}"));
        }
        Err(e) => return Recorded::Unknown(format!("{SEED_RECORD} does not parse: {e}")),
    }
    match serde_json::from_slice::<RecordFile>(&bytes) {
        Ok(record) => Recorded::Names(record.names),
        Err(e) => Recorded::Unknown(format!("{SEED_RECORD} does not parse: {e}")),
    }
}

/// Temp file, synced, then an atomic rename over the record.
fn write_record(dir: &Path, names: &BTreeSet<String>) -> io::Result<()> {
    let record = RecordFile {
        version: RECORD_VERSION,
        names: names.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&record).map_err(io::Error::other)?;
    // `..rustortion-seeded.<pid>.<n>.tmp`: not `*.json`, and cleaned up like any save temp.
    let tmp = atomic::write_temp(dir, SEED_RECORD, &bytes)?;
    atomic::place_replace(&tmp, &dir.join(SEED_RECORD), atomic::rename)
}

/// Seed `user_dir` from `manifest`, at most once per folder per process (plugin instances
/// share one process). Plain sync I/O: never call it on the audio thread.
pub fn seed(user_dir: &Path, manifest: &[FactoryFile]) -> SeedReport {
    static SEEDED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    // Held for the whole pass, so a second instance waits and then finds the folder done.
    let mut seeded = SEEDED.lock().unwrap_or_else(PoisonError::into_inner);
    let key = || fs::canonicalize(user_dir).unwrap_or_else(|_| user_dir.to_path_buf());
    if seeded.contains(&key()) {
        return SeedReport {
            already_done: true,
            ..SeedReport::default()
        };
    }
    let mut place =
        |manager: &mut Manager, name: &str, bytes: &[u8]| manager.place_raw(name, bytes);
    let mut seam = Seam {
        place: &mut place,
        lock: File::try_lock,
        lock_wait: LOCK_WAIT,
        hook: &mut |_| {},
    };
    let report = seed_with(user_dir, manifest, PAST_SHIPPED_HASHES, &mut seam);
    if report.is_clean() {
        seeded.push(key());
    }
    report
}

/// Points in a pass where tests race or break it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Point {
    /// The record was re-read and merged; the write is next.
    BeforeCommit,
    /// The record was written; an unlocked pass checks it next.
    AfterCommit,
}

type PlaceFn<'a> = dyn FnMut(&mut Manager, &str, &[u8]) -> Result<(), SaveError> + 'a;

/// The pass's injectable operations.
struct Seam<'a> {
    place: &'a mut PlaceFn<'a>,
    lock: fn(&File) -> Result<(), TryLockError>,
    lock_wait: Duration,
    hook: &'a mut (dyn FnMut(Point) + 'a),
}

/// One pass under the folder lock: place unrecorded names, refresh untouched copies, then
/// write the record last. `past` is [`PAST_SHIPPED_HASHES`] outside tests.
fn seed_with(
    dir: &Path,
    manifest: &[FactoryFile],
    past: &[u64],
    seam: &mut Seam<'_>,
) -> SeedReport {
    let mut report = SeedReport::default();
    if let Err(e) = fs::create_dir_all(dir) {
        report.error = Some(SeedError::Folder(e.to_string()));
        return report;
    }
    let lock = match acquire_lock(dir, seam.lock, seam.lock_wait) {
        Ok(lock) => lock,
        Err(e) => {
            report.error = Some(e);
            return report;
        }
    };
    let mut ours = match read_record(dir) {
        Recorded::Absent => BTreeSet::new(),
        Recorded::Names(names) => names,
        Recorded::Unknown(why) => {
            warn!("Not seeding presets: {why}");
            report.error = Some(SeedError::Record(why));
            return report;
        }
    };
    let mut manager = match Manager::new(dir) {
        Ok(manager) => manager,
        Err(e) => {
            report.error = Some(SeedError::Folder(format!("{e:#}")));
            return report;
        }
    };

    let mut shipped = Vec::with_capacity(manifest.len());
    let mut recorded_now = false;
    for file in manifest {
        let name = match parse_preset(file.json.as_bytes()) {
            Ok(preset) => preset.name,
            Err(e) => {
                report.failed.push((file.stem.to_owned(), format!("{e:#}")));
                continue;
            }
        };
        if !ours.contains(&name) {
            // Record only what is on disk now, so a failed name is retried, not "deleted".
            match (seam.place)(&mut manager, &name, file.json.as_bytes()) {
                Ok(()) => report.seeded.push(name.clone()),
                Err(SaveError::NameTaken) => report.kept.push(name.clone()),
                Err(e) => {
                    report.failed.push((name, e.to_string()));
                    continue;
                }
            }
            ours.insert(name.clone());
            recorded_now = true;
        }
        shipped.push((name, file.json.as_bytes()));
    }

    refresh(&mut manager, &shipped, past, &mut report);

    if recorded_now && let Err(e) = commit(dir, &ours, lock.is_some(), &mut *seam.hook) {
        warn!("Could not record seeded presets: {e}");
        report.error = Some(e);
    }
    drop(lock);
    report
}

/// Replace every recorded copy still holding an older shipped version (m1: kept names too).
fn refresh(
    manager: &mut Manager,
    shipped: &[(String, &[u8])],
    past: &[u64],
    report: &mut SeedReport,
) {
    if let Err(e) = manager.reload_presets() {
        warn!("Not refreshing seeded presets: {e:#}");
        return;
    }
    for (name, bytes) in shipped {
        let current = stable_hash(bytes);
        let untouched_old_copy = |on_disk: &[u8]| {
            let hash = stable_hash(on_disk);
            hash != current
                && past.contains(&hash)
                && parse_preset(on_disk).is_ok_and(|p| &p.name == name)
        };
        match manager.refresh_raw(name, bytes, untouched_old_copy) {
            Ok(true) => report.refreshed.push(name.clone()),
            Ok(false) => {}
            Err(e) => report.failed.push((name.clone(), e.to_string())),
        }
    }
}

/// The lock file, locked; `None` to go on unlocked. An unopenable lock file means a folder
/// no one can write, so there is nothing to race; `Unsupported` is some network filesystems.
/// A lock still held elsewhere after `wait` is [`SeedError::Busy`].
fn acquire_lock(
    dir: &Path,
    try_lock: fn(&File) -> Result<(), TryLockError>,
    wait: Duration,
) -> Result<Option<File>, SeedError> {
    let file = match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(SEED_LOCK))
    {
        Ok(file) => file,
        Err(e) => {
            warn!("Seeding presets unlocked: cannot open {SEED_LOCK}: {e}");
            return Ok(None);
        }
    };
    let start = Instant::now();
    loop {
        match try_lock(&file) {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if start.elapsed() < wait => {
                std::thread::sleep(LOCK_RETRY);
            }
            Err(TryLockError::WouldBlock) => {
                warn!("Not seeding presets: {}", SeedError::Busy);
                return Err(SeedError::Busy);
            }
            Err(TryLockError::Error(e)) if e.kind() == io::ErrorKind::Unsupported => {
                warn!("Seeding presets unlocked: {e}");
                return Ok(None);
            }
            Err(TryLockError::Error(e)) => {
                warn!("Not seeding presets: cannot lock {SEED_LOCK}: {e}");
                return Err(SeedError::Folder(format!("cannot lock {SEED_LOCK}: {e}")));
            }
        }
    }
}

/// Write the record as the union of what is on disk and `ours`. Unlocked, check it after
/// writing and write the union again if a racing writer replaced it.
fn commit(
    dir: &Path,
    ours: &BTreeSet<String>,
    locked: bool,
    hook: &mut dyn FnMut(Point),
) -> Result<(), SeedError> {
    for _ in 0..MAX_COMMITS {
        let mut merged = match read_record(dir) {
            Recorded::Absent => BTreeSet::new(),
            Recorded::Names(names) => names,
            // Never overwrite a record this version cannot read.
            Recorded::Unknown(why) => return Err(SeedError::Record(why)),
        };
        merged.extend(ours.iter().cloned());
        hook(Point::BeforeCommit);
        write_record(dir, &merged).map_err(|e| SeedError::RecordWrite(e.to_string()))?;
        hook(Point::AfterCommit);
        if locked {
            return Ok(());
        }
        match read_record(dir) {
            Recorded::Names(names) if ours.is_subset(&names) => return Ok(()),
            _ => {}
        }
    }
    Err(SeedError::RecordWrite(
        "the record kept being replaced by another writer".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::{FACTORY_MANIFEST, PresetLibrary, PresetRef, SaveMode, Source};
    use std::collections::BTreeMap;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::SystemTime;

    /// A pass without the process guard, with production I/O.
    fn pass(dir: &Path, manifest: &[FactoryFile]) -> SeedReport {
        pass_with(dir, manifest, &mut |m, n, b| m.place_raw(n, b))
    }

    fn pass_with(dir: &Path, manifest: &[FactoryFile], place: &mut PlaceFn<'_>) -> SeedReport {
        pass_waiting(dir, manifest, LOCK_WAIT, place)
    }

    /// [`pass_with`] waiting up to `lock_wait` for another seeder's lock.
    fn pass_waiting(
        dir: &Path,
        manifest: &[FactoryFile],
        lock_wait: Duration,
        place: &mut PlaceFn<'_>,
    ) -> SeedReport {
        let mut seam = Seam {
            place,
            lock: File::try_lock,
            lock_wait,
            hook: &mut |_| {},
        };
        seed_with(dir, manifest, PAST_SHIPPED_HASHES, &mut seam)
    }

    fn name_of(file: &FactoryFile) -> String {
        parse_preset(file.json.as_bytes()).unwrap().name
    }

    fn manifest_names() -> BTreeSet<String> {
        FACTORY_MANIFEST.iter().map(name_of).collect()
    }

    /// `file` as a later release would ship it: same name, other bytes.
    fn changed(file: FactoryFile) -> FactoryFile {
        let mut value: serde_json::Value = serde_json::from_str(file.json).unwrap();
        value["description"] = serde_json::Value::from("v2");
        let json = serde_json::to_string_pretty(&value).unwrap();
        assert_ne!(json, file.json);
        FactoryFile {
            stem: file.stem,
            json: json.leak(),
        }
    }

    fn entry(name: &str) -> FactoryFile {
        *FACTORY_MANIFEST
            .iter()
            .find(|f| name_of(f) == name)
            .unwrap()
    }

    fn recorded(dir: &Path) -> BTreeSet<String> {
        match read_record(dir) {
            Recorded::Names(names) => names,
            other => panic!("no readable record: {other:?}"),
        }
    }

    /// Every `*.json` in `dir` by the `name` inside, with its bytes.
    fn files_by_name(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .map(|p| {
                let bytes = fs::read(&p).unwrap();
                (parse_preset(&bytes).unwrap().name, bytes)
            })
            .collect()
    }

    /// Every entry with its bytes and mtime: what "writes nothing" compares.
    fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .map(|p| {
                let modified = fs::metadata(&p).unwrap().modified().unwrap();
                (p.clone(), (fs::read(&p).unwrap(), modified))
            })
            .collect()
    }

    fn write_user(dir: &Path, stem: &str, json: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(format!("{stem}.json")), json).unwrap();
    }

    fn edited(name: &str) -> String {
        format!(
            r#"{{"name": "{name}", "stages": [], "ir_name": null, "pitch_shift_semitones": 7}}"#
        )
    }

    fn factory_entries(dir: &Path) -> BTreeSet<String> {
        let library = PresetLibrary::open(dir).unwrap();
        let list = library.list();
        list.entries()
            .iter()
            .filter(|e| e.preset_ref.source == Source::Factory)
            .map(|e| e.preset_ref.name.clone())
            .collect()
    }

    #[test]
    fn seeds_all_on_first_run() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("presets");
        let report = pass(&dir, FACTORY_MANIFEST);

        assert!(report.is_clean(), "{report:?}");
        let names: BTreeSet<String> = report.seeded.iter().cloned().collect();
        assert_eq!(names, manifest_names());
        let files = files_by_name(&dir);
        for file in FACTORY_MANIFEST {
            assert_eq!(files[&name_of(file)], file.json.as_bytes(), "{}", file.stem);
        }
        assert_eq!(recorded(&dir), manifest_names());
        assert!(
            factory_entries(&dir).is_empty(),
            "a seeded folder has no fallback"
        );
    }

    #[test]
    fn second_run_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        pass(tmp.path(), FACTORY_MANIFEST);
        let before = snapshot(tmp.path());
        // Coarse mtimes would hide a rewrite inside the same tick.
        std::thread::sleep(Duration::from_millis(20));

        let report = pass(tmp.path(), FACTORY_MANIFEST);
        assert_eq!(report, SeedReport::default());
        assert_eq!(snapshot(tmp.path()), before);
    }

    #[test]
    fn seeds_a_new_shipped_name_once() {
        let tmp = tempfile::tempdir().unwrap();
        let (old, new) = FACTORY_MANIFEST.split_at(FACTORY_MANIFEST.len() - 1);
        pass(tmp.path(), old);
        let new_name = name_of(&new[0]);
        assert!(!files_by_name(tmp.path()).contains_key(&new_name));

        let report = pass(tmp.path(), FACTORY_MANIFEST);
        assert_eq!(report.seeded, vec![new_name.clone()]);
        assert!(files_by_name(tmp.path()).contains_key(&new_name));

        let stem = new[0].stem;
        fs::remove_file(tmp.path().join(format!("{stem}.json"))).unwrap();
        let report = pass(tmp.path(), FACTORY_MANIFEST);
        assert!(report.seeded.is_empty(), "{report:?}");
        assert!(!files_by_name(tmp.path()).contains_key(&new_name));
    }

    /// C1: a deleted seeded preset is not seeded again, not listed as a fallback, and not
    /// reachable by name.
    #[test]
    fn deleted_seeded_preset_stays_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        pass(tmp.path(), FACTORY_MANIFEST);
        fs::remove_file(tmp.path().join("Crunch.json")).unwrap();

        let report = pass(tmp.path(), FACTORY_MANIFEST);
        assert!(report.seeded.is_empty(), "{report:?}");
        assert!(!tmp.path().join("Crunch.json").exists());

        let library = PresetLibrary::open(tmp.path()).unwrap();
        assert_eq!(library.list().len(), FACTORY_MANIFEST.len() - 1);
        assert!(library.get(&PresetRef::factory("Crunch")).is_none());
        assert!(library.get(&PresetRef::user("Crunch")).is_none());
        assert_eq!(library.resolve_name("Crunch"), None);
    }

    #[test]
    fn renamed_seeded_preset_stays_gone() {
        let tmp = tempfile::tempdir().unwrap();
        pass(tmp.path(), FACTORY_MANIFEST);
        let path = tmp.path().join("Crunch.json");
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        value["name"] = serde_json::Value::from("My Crunch");
        fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

        pass(tmp.path(), FACTORY_MANIFEST);
        let files = files_by_name(tmp.path());
        assert!(files.contains_key("My Crunch"));
        assert!(!files.contains_key("Crunch"));
        assert!(factory_entries(tmp.path()).is_empty());
    }

    /// The player's own `Crunch` is kept and recorded; an old shipped copy kept the same way
    /// is refreshed in the same pass (m1).
    #[test]
    fn existing_name_is_kept_and_recorded() {
        let tmp = tempfile::tempdir().unwrap();
        let crunch = edited("Crunch");
        write_user(tmp.path(), "Crunch", &crunch);
        // Today's shipped Clean is in the table; the "release" ships a newer one.
        let clean = entry("Clean");
        write_user(tmp.path(), "Clean", clean.json);
        let release = [changed(clean), entry("Crunch"), entry("Bitey")];

        let report = pass(tmp.path(), &release);
        assert_eq!(report.kept, vec!["Clean".to_owned(), "Crunch".to_owned()]);
        assert_eq!(report.seeded, vec!["Bitey".to_owned()]);
        assert_eq!(report.refreshed, vec!["Clean".to_owned()]);
        let files = files_by_name(tmp.path());
        assert_eq!(
            files["Crunch"],
            crunch.as_bytes(),
            "the player's file changed"
        );
        assert_eq!(files["Clean"], release[0].json.as_bytes());
        let names = ["Bitey", "Clean", "Crunch"].map(str::to_owned);
        assert_eq!(recorded(tmp.path()), BTreeSet::from(names));
    }

    #[test]
    fn untouched_copy_is_refreshed() {
        let tmp = tempfile::tempdir().unwrap();
        pass(tmp.path(), FACTORY_MANIFEST);
        let mut release = FACTORY_MANIFEST.to_vec();
        let at = release.iter().position(|f| f.stem == "Crunch").unwrap();
        release[at] = changed(release[at]);

        let report = pass(tmp.path(), &release);
        assert_eq!(report.refreshed, vec!["Crunch".to_owned()]);
        assert!(report.seeded.is_empty() && report.kept.is_empty());
        assert_eq!(
            fs::read(tmp.path().join("Crunch.json")).unwrap(),
            release[at].json.as_bytes()
        );
    }

    /// C3: the "differs from the current bytes" clause stops a rewrite (and a rescan in every
    /// other process) on every launch.
    #[test]
    fn refresh_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        pass(tmp.path(), FACTORY_MANIFEST);
        let mut release = FACTORY_MANIFEST.to_vec();
        let at = release.iter().position(|f| f.stem == "Crunch").unwrap();
        release[at] = changed(release[at]);
        // Make the new bytes a "past shipped" version too, as the next release would.
        let mut past = PAST_SHIPPED_HASHES.to_vec();
        past.push(stable_hash(release[at].json.as_bytes()));
        let run = |dir: &Path| {
            let mut place = |m: &mut Manager, n: &str, b: &[u8]| m.place_raw(n, b);
            let mut seam = Seam {
                place: &mut place,
                lock: File::try_lock,
                lock_wait: LOCK_WAIT,
                hook: &mut |_| {},
            };
            seed_with(dir, &release, &past, &mut seam)
        };
        assert_eq!(run(tmp.path()).refreshed, vec!["Crunch".to_owned()]);
        let before = snapshot(tmp.path());
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(run(tmp.path()), SeedReport::default());
        assert_eq!(snapshot(tmp.path()), before);
    }

    /// A file the player saved, even unchanged, is normalised JSON: never refreshed.
    #[test]
    fn edited_copy_is_never_refreshed() {
        let tmp = tempfile::tempdir().unwrap();
        pass(tmp.path(), FACTORY_MANIFEST);
        let mut manager = Manager::new(tmp.path()).unwrap();
        let crunch = manager.get_preset_by_name("Crunch").unwrap().clone();
        manager.save_preset(&crunch, SaveMode::Update).unwrap();
        let saved = fs::read(tmp.path().join("Crunch.json")).unwrap();
        assert_ne!(
            saved,
            entry("Crunch").json.as_bytes(),
            "the save wrote raw bytes"
        );

        let mut release = FACTORY_MANIFEST.to_vec();
        let at = release.iter().position(|f| f.stem == "Crunch").unwrap();
        release[at] = changed(release[at]);
        let report = pass(tmp.path(), &release);
        assert!(report.refreshed.is_empty(), "{report:?}");
        assert_eq!(fs::read(tmp.path().join("Crunch.json")).unwrap(), saved);
    }

    /// C2: the record comes last. A pass that dies after some files leaves no record, and
    /// the next pass records those files as present; nothing is recorded but missing.
    #[test]
    fn a_crash_between_files_leaves_no_recorded_but_missing_name() {
        let tmp = tempfile::tempdir().unwrap();
        let mut placed = 0;
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            pass_with(tmp.path(), FACTORY_MANIFEST, &mut |m, n, b| {
                assert!(placed < 3, "crash");
                placed += 1;
                m.place_raw(n, b)
            })
        }));
        assert!(crashed.is_err());
        assert!(
            !tmp.path().join(SEED_RECORD).exists(),
            "recorded before the files"
        );
        assert_eq!(files_by_name(tmp.path()).len(), 3);

        let report = pass(tmp.path(), FACTORY_MANIFEST);
        assert_eq!(report.kept.len(), 3, "{report:?}");
        let files = files_by_name(tmp.path());
        for name in recorded(tmp.path()) {
            assert!(files.contains_key(&name), "{name} recorded but missing");
        }
        assert_eq!(recorded(tmp.path()), manifest_names());
    }

    /// C2: a write that fails (disk full on the 7th file) leaves that name unrecorded, so the
    /// next pass places it instead of treating it as deleted.
    #[test]
    fn a_failed_write_leaves_the_name_unrecorded() {
        let tmp = tempfile::tempdir().unwrap();
        let seventh = name_of(&FACTORY_MANIFEST[6]);
        let report = pass_with(tmp.path(), FACTORY_MANIFEST, &mut |m, n, b| {
            if n == seventh {
                return Err(SaveError::WriteFailed(io::Error::other("disk full")));
            }
            m.place_raw(n, b)
        });
        assert_eq!(
            report.failed,
            vec![(
                seventh.clone(),
                "failed to write preset file: disk full".to_owned()
            )]
        );
        assert_eq!(
            report.failure(),
            Some("failed to write preset file: disk full")
        );
        let names = recorded(tmp.path());
        assert!(!names.contains(&seventh));
        assert_eq!(names.len(), FACTORY_MANIFEST.len() - 1);
        assert_eq!(
            factory_entries(tmp.path()),
            BTreeSet::from([seventh.clone()])
        );

        let report = pass(tmp.path(), FACTORY_MANIFEST);
        assert_eq!(report.seeded, vec![seventh]);
        assert_eq!(recorded(tmp.path()), manifest_names());
    }

    /// C2: an unparseable or newer record means nothing seeded, the record untouched, and no
    /// fallback entries (what was seeded is unknown).
    #[test]
    fn corrupt_or_newer_record_seeds_nothing() {
        for record in [
            "not json",
            r#"{"version": 2, "names": [], "more": 1}"#,
            r#"{"version": 1}"#,
        ] {
            let tmp = tempfile::tempdir().unwrap();
            fs::write(tmp.path().join(SEED_RECORD), record).unwrap();
            let report = pass(tmp.path(), FACTORY_MANIFEST);
            assert!(
                matches!(report.error, Some(SeedError::Record(_))),
                "{record}: {report:?}"
            );
            assert_eq!(report.failure(), None);
            assert!(report.seeded.is_empty());
            assert!(files_by_name(tmp.path()).is_empty(), "{record}: seeded");
            assert_eq!(
                fs::read_to_string(tmp.path().join(SEED_RECORD)).unwrap(),
                record
            );
            assert!(
                factory_entries(tmp.path()).is_empty(),
                "{record}: fallback listed"
            );
        }
    }

    /// C2: a newer binary's record landing mid-pass is not downgraded by the commit.
    #[test]
    fn commit_never_overwrites_an_unknown_record() {
        let tmp = tempfile::tempdir().unwrap();
        let newer = r#"{"version": 2, "seeded": {}}"#;
        let mut wrote = false;
        let report = pass_with(tmp.path(), FACTORY_MANIFEST, &mut |m, n, b| {
            if !wrote {
                wrote = true;
                fs::write(tmp.path().join(SEED_RECORD), newer).unwrap();
            }
            m.place_raw(n, b)
        });
        assert!(
            matches!(report.error, Some(SeedError::Record(_))),
            "{report:?}"
        );
        assert_eq!(
            fs::read_to_string(tmp.path().join(SEED_RECORD)).unwrap(),
            newer
        );
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_record_seeds_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let record = tmp.path().join(SEED_RECORD);
        fs::write(&record, r#"{"version": 1, "names": []}"#).unwrap();
        fs::set_permissions(&record, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&record).is_ok() {
            eprintln!("skipped: mode 000 does not block this user (root?)");
            return;
        }
        let report = pass(tmp.path(), FACTORY_MANIFEST);
        assert!(
            matches!(report.error, Some(SeedError::Record(_))),
            "{report:?}"
        );
        assert!(files_by_name(tmp.path()).is_empty());
        fs::set_permissions(&record, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            fs::read_to_string(&record).unwrap(),
            r#"{"version": 1, "names": []}"#
        );
    }

    /// Waits for `flag`, bounded so a broken test fails instead of hanging.
    fn wait_for(flag: &AtomicBool) {
        let start = Instant::now();
        while !flag.load(Ordering::SeqCst) {
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// C3: two seeders with their own lock handles. B starts while A is mid-pass; the player
    /// deletes a preset A placed before A records it. B must not place it again, and the
    /// record must hold every name.
    #[test]
    fn concurrent_seed_never_clobbers() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let deleted = AtomicBool::new(false);
        let (a_inside, inside) = mpsc::channel();
        let (a_placed_all, placed_all) = mpsc::channel();
        let (b_placing, b_scanned) = mpsc::channel();
        let total = FACTORY_MANIFEST.len();
        let (dir, deleted) = (&dir, &deleted);

        std::thread::scope(|scope| {
            let a = scope.spawn(move || {
                let mut count = 0;
                pass_with(dir, FACTORY_MANIFEST, &mut |m, n, b| {
                    let placed = m.place_raw(n, b);
                    count += 1;
                    if count == 1 {
                        a_inside.send(()).unwrap();
                        // Unlocked, B scans now (seeing one file) and reaches its first
                        // placement; locked, B waits for A's whole pass and this times out.
                        let _ = b_scanned.recv_timeout(Duration::from_millis(500));
                    }
                    if count == total {
                        a_placed_all.send(()).unwrap();
                        wait_for(deleted);
                    }
                    placed
                })
            });
            inside.recv_timeout(Duration::from_secs(10)).unwrap();
            let b = scope.spawn(|| {
                pass_waiting(
                    dir,
                    FACTORY_MANIFEST,
                    Duration::from_secs(30),
                    &mut |m, n, b| {
                        let _ = b_placing.send(());
                        wait_for(deleted);
                        m.place_raw(n, b)
                    },
                )
            });
            placed_all.recv_timeout(Duration::from_secs(10)).unwrap();
            fs::remove_file(dir.join("Crunch.json")).unwrap();
            deleted.store(true, Ordering::SeqCst);
            assert!(a.join().unwrap().is_clean());
            assert!(b.join().unwrap().is_clean());
        });

        assert!(
            !files_by_name(dir).contains_key("Crunch"),
            "re-created after a delete"
        );
        assert_eq!(recorded(dir), manifest_names());
    }

    fn unsupported(_: &File) -> Result<(), TryLockError> {
        Err(TryLockError::Error(io::Error::from(
            io::ErrorKind::Unsupported,
        )))
    }

    /// C3: without a lock (some network filesystems) the record is read, merged and written,
    /// so a pass that finished meanwhile keeps its names.
    #[test]
    fn unlocked_pass_merges_the_record() {
        let tmp = tempfile::tempdir().unwrap();
        let (first, second) = FACTORY_MANIFEST.split_at(6);
        let mut b_ran = false;
        let mut place = |m: &mut Manager, n: &str, b: &[u8]| {
            if !b_ran {
                b_ran = true;
                let mut place_b = |m: &mut Manager, n: &str, b: &[u8]| m.place_raw(n, b);
                let mut seam = Seam {
                    place: &mut place_b,
                    lock: unsupported,
                    lock_wait: LOCK_WAIT,
                    hook: &mut |_| {},
                };
                assert!(seed_with(tmp.path(), second, PAST_SHIPPED_HASHES, &mut seam).is_clean());
            }
            m.place_raw(n, b)
        };
        let mut seam = Seam {
            place: &mut place,
            lock: unsupported,
            lock_wait: LOCK_WAIT,
            hook: &mut |_| {},
        };
        assert!(seed_with(tmp.path(), first, PAST_SHIPPED_HASHES, &mut seam).is_clean());
        assert_eq!(recorded(tmp.path()), manifest_names());
    }

    /// C3: an unlocked pass checks the record after writing it and writes the union again
    /// when a racing writer's stale record replaced it.
    #[test]
    fn unlocked_pass_rewrites_a_record_that_lost_its_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut clobbered = false;
        let mut hook = |point: Point| {
            if point == Point::AfterCommit && !clobbered {
                clobbered = true;
                write_record(dir, &BTreeSet::from(["Other".to_owned()])).unwrap();
            }
        };
        let mut place = |m: &mut Manager, n: &str, b: &[u8]| m.place_raw(n, b);
        let mut seam = Seam {
            place: &mut place,
            lock: unsupported,
            lock_wait: LOCK_WAIT,
            hook: &mut hook,
        };
        assert!(seed_with(dir, FACTORY_MANIFEST, PAST_SHIPPED_HASHES, &mut seam).is_clean());
        let mut expected = manifest_names();
        expected.insert("Other".to_owned());
        assert_eq!(recorded(dir), expected);
    }

    /// C3: plugin instances in one process seed a folder once: a second call reads nothing,
    /// even with the record gone.
    #[test]
    fn a_folder_is_seeded_once_per_process() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(seed(tmp.path(), FACTORY_MANIFEST).is_clean());
        fs::remove_file(tmp.path().join(SEED_RECORD)).unwrap();
        fs::remove_file(tmp.path().join("Crunch.json")).unwrap();

        let again = seed(tmp.path(), FACTORY_MANIFEST);
        assert!(again.already_done, "{again:?}");
        assert!(!tmp.path().join("Crunch.json").exists());
    }

    /// A lock held elsewhere (a host hung mid-pass) makes `seed` give up after `LOCK_WAIT`:
    /// nothing written, the record untouched, and the next call retries.
    #[test]
    fn a_held_lock_skips_the_pass_within_the_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let record = r#"{"version": 1, "names": ["Bitey"]}"#;
        fs::write(dir.join(SEED_RECORD), record).unwrap();
        let holder = File::create(dir.join(SEED_LOCK)).unwrap();
        holder.lock().unwrap();

        let (tx, rx) = mpsc::channel();
        let worker = {
            let dir = dir.clone();
            std::thread::spawn(move || {
                let _ = tx.send(seed(&dir, FACTORY_MANIFEST));
            })
        };
        // A blocking wait fails here; unwinding drops `holder`, which frees the worker.
        let report = rx
            .recv_timeout(LOCK_WAIT + Duration::from_secs(3))
            .expect("seed waited on the lock");
        assert_eq!(report.error, Some(SeedError::Busy), "{report:?}");
        assert_eq!(report.failure(), None);
        assert!(files_by_name(&dir).is_empty(), "wrote while locked out");
        assert_eq!(fs::read_to_string(dir.join(SEED_RECORD)).unwrap(), record);

        drop(holder);
        worker.join().unwrap();
        assert!(seed(&dir, FACTORY_MANIFEST).is_clean(), "not retried");
        assert_eq!(files_by_name(&dir).len(), FACTORY_MANIFEST.len() - 1);
    }

    /// Restores a path's permissions on drop, so the temp dir can be removed.
    #[cfg(unix)]
    struct RestorePerms<'a>(&'a Path);

    #[cfg(unix)]
    impl Drop for RestorePerms<'_> {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(self.0, fs::Permissions::from_mode(0o755));
        }
    }

    /// C1: a folder that cannot be written records nothing; the library lists, read-only,
    /// only the shipped names neither recorded nor on disk.
    #[cfg(unix)]
    #[test]
    fn unwritable_folder_falls_back_read_only() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_record(dir, &BTreeSet::from(["Crunch".to_owned()])).unwrap();
        write_user(dir, "Clean", &edited("Clean"));
        let record = fs::read(dir.join(SEED_RECORD)).unwrap();

        let _guard = RestorePerms(dir);
        fs::set_permissions(dir, fs::Permissions::from_mode(0o500)).unwrap();
        if fs::write(dir.join("probe.txt"), "x").is_ok() {
            eprintln!("skipped: mode 500 does not block this user (root?)");
            return;
        }
        let report = pass(dir, FACTORY_MANIFEST);
        assert!(!report.is_clean());
        assert!(report.failure().is_some(), "{report:?}");
        assert_eq!(report.kept, vec!["Clean".to_owned()]);
        assert_eq!(fs::read(dir.join(SEED_RECORD)).unwrap(), record);

        let mut expected = manifest_names();
        expected.remove("Crunch");
        expected.remove("Clean");
        assert_eq!(factory_entries(dir), expected);
        let library = PresetLibrary::open(dir).unwrap();
        assert_eq!(
            library.resolve_name("Clean"),
            Some(PresetRef::user("Clean"))
        );
        assert_eq!(library.resolve_name("Crunch"), None);
        assert_eq!(
            library.resolve_name("Bitey"),
            Some(PresetRef::factory("Bitey"))
        );
    }

    /// C1: a folder that cannot even be created still opens, every shipped preset listed
    /// read-only; a later successful seed replaces the fallback by itself.
    #[cfg(unix)]
    #[test]
    fn uncreatable_folder_opens_with_the_fallback() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("locked");
        fs::create_dir(&parent).unwrap();
        let dir = parent.join("presets");
        let guard = RestorePerms(&parent);
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o500)).unwrap();
        if fs::create_dir(&dir).is_ok() {
            eprintln!("skipped: mode 500 does not block this user (root?)");
            return;
        }
        let report = pass(&dir, FACTORY_MANIFEST);
        assert!(
            matches!(report.error, Some(SeedError::Folder(_))),
            "{report:?}"
        );
        assert!(report.failure().is_some());
        let mut library = PresetLibrary::open(&dir).unwrap();
        assert_eq!(factory_entries(&dir), manifest_names());

        drop(guard);
        assert!(pass(&dir, FACTORY_MANIFEST).is_clean());
        library.rescan_if_changed().unwrap();
        let list = library.list();
        assert_eq!(list.len(), FACTORY_MANIFEST.len());
        assert!(
            list.entries()
                .iter()
                .all(|e| e.preset_ref.source == Source::User)
        );
    }

    #[test]
    fn record_is_ignored_by_scan() {
        let tmp = tempfile::tempdir().unwrap();
        pass(tmp.path(), FACTORY_MANIFEST);
        assert!(tmp.path().join(SEED_RECORD).exists());
        assert!(tmp.path().join(SEED_LOCK).exists());
        let library = PresetLibrary::open(tmp.path()).unwrap();
        let before = library.fingerprint();
        assert_eq!(library.list().len(), FACTORY_MANIFEST.len());

        write_record(tmp.path(), &BTreeSet::from(["Zed".to_owned()])).unwrap();
        fs::write(tmp.path().join(SEED_LOCK), "x").unwrap();
        assert_eq!(
            library.fingerprint(),
            before,
            "the record or lock moved the fingerprint"
        );
        let manager = Manager::new(tmp.path()).unwrap();
        assert_eq!(manager.get_presets().len(), FACTORY_MANIFEST.len());
    }

    /// M4: the embedded bytes are the shipped bytes, LF and all, so an untouched seeded copy
    /// hashes into the table on every platform.
    #[test]
    fn embedded_presets_hash_into_past_shipped_hashes() {
        for file in FACTORY_MANIFEST {
            assert!(!file.json.contains('\r'), "{} embeds CRLF", file.stem);
            assert!(
                PAST_SHIPPED_HASHES.contains(&stable_hash(file.json.as_bytes())),
                "{}.json is not in PAST_SHIPPED_HASHES",
                file.stem
            );
        }
        let attributes = include_str!("../../../.gitattributes");
        assert!(
            attributes
                .lines()
                .any(|l| l.split_whitespace().eq(["presets/*.json", "-text"])),
            ".gitattributes must keep presets/*.json byte-exact"
        );
    }
}
