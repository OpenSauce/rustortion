//! The per-user `user.json` (`<config_dir>/rustortion/user.json`), shared by both hosts.
//!
//! Holds the language and the last preset a user picked; written only on a pick or the
//! standalone's one-time migration.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::thread::ThreadId;
use std::time::{SystemTime, UNIX_EPOCH};

use log::warn;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::i18n::Language;

pub const FILE_NAME: &str = "user.json";
const LANGUAGE_KEY: &str = "language";
const LAST_PRESET_KEY: &str = "last_preset";
/// What a fresh start opens when `last_preset` is unset or no longer resolves (DEF-1).
pub const DEFAULT_PRESET: &str = "NAM Starter";

/// Serialises read-modify-write in this binary; other binaries and processes: last writer wins.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug)]
pub enum Error {
    /// No per-user config folder on this system.
    NoConfigDir,
    Read(PathBuf, io::Error),
    /// Not JSON, not an object, or a `language` this build does not know.
    Invalid(PathBuf, String),
    /// A corrupt file could not be copied aside, so it was left as it was.
    Backup(PathBuf, io::Error),
    Write(PathBuf, io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoConfigDir => write!(f, "no per-user config folder"),
            Self::Read(p, e) => write!(f, "could not read {}: {e}", p.display()),
            Self::Invalid(p, why) => write!(f, "{} is not valid: {why}", p.display()),
            Self::Backup(p, e) => write!(
                f,
                "could not back up the unreadable file to {}, so it was kept: {e}",
                p.display()
            ),
            Self::Write(p, e) => write!(f, "could not write {}: {e}", p.display()),
        }
    }
}

impl std::error::Error for Error {}

/// `<config_dir>/rustortion/user.json`; `None` without a config dir (never CWD-relative).
pub fn user_file() -> Option<PathBuf> {
    rustortion_core::user_config_dir().map(|dir| dir.join(FILE_NAME))
}

/// [`load_language_from`] on [`user_file`]; no config dir reads as no file.
pub fn load_language() -> Result<Option<Language>, Error> {
    user_file().map_or(Ok(None), |path| load_language_from(&path))
}

/// [`save_language_to`] on [`user_file`].
pub fn save_language(language: Language) -> Result<(), Error> {
    let path = user_file().ok_or(Error::NoConfigDir)?;
    save_language_to(&path, language)
}

/// `Ok(None)` for a missing file or a valid object without `language`; `Err` for anything
/// unreadable or invalid. Never writes, never backs up.
pub fn load_language_from(path: &Path) -> Result<Option<Language>, Error> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::Read(path.to_owned(), e)),
    };
    let map = parse_object(path, &bytes)?;
    map.get(LANGUAGE_KEY)
        .map(|value| {
            Language::deserialize(value)
                .map_err(|e| Error::Invalid(path.to_owned(), format!("language: {e}")))
        })
        .transpose()
}

/// Sets `language`, keeping every other key. A corrupt file is copied to
/// `<name>.corrupt-<unix-secs>` first, and left untouched if that copy fails.
pub fn save_language_to(path: &Path, language: Language) -> Result<(), Error> {
    write_language(path, language, now_secs())
}

/// [`load_last_preset_from`] on [`user_file`]; no config dir reads as no file.
pub fn load_last_preset() -> Result<Option<String>, Error> {
    user_file().map_or(Ok(None), |path| load_last_preset_from(&path))
}

/// The `last_preset` name. Reads only that key, so a bad `language` does not hide it; only an
/// unreadable or non-object file is an error. Never writes.
pub fn load_last_preset_from(path: &Path) -> Result<Option<String>, Error> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::Read(path.to_owned(), e)),
    };
    let map = parse_object(path, &bytes)?;
    Ok(map
        .get(LAST_PRESET_KEY)
        .and_then(Value::as_str)
        .map(str::to_owned))
}

/// Sets `last_preset` as [`save_language_to`] sets `language`.
pub fn save_last_preset_to(path: &Path, name: &str) -> Result<(), Error> {
    write_key(path, LAST_PRESET_KEY, Value::from(name), now_secs())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn write_language(path: &Path, language: Language, secs: u64) -> Result<(), Error> {
    let value = serde_json::to_value(language)
        .map_err(|e| Error::Write(path.to_owned(), io::Error::other(e)))?;
    write_key(path, LANGUAGE_KEY, value, secs)
}

/// Read-modify-write of one key; an unchanged value writes nothing.
fn write_key(path: &Path, key: &str, value: Value, secs: u64) -> Result<(), Error> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut map = match fs::read(path) {
        Ok(bytes) => match parse_object(path, &bytes) {
            Ok(map) if map.get(key) == Some(&value) => return Ok(()),
            Ok(map) => map,
            Err(e) => {
                let backup = backup_corrupt(path, secs)?;
                warn!("{e}; the original is kept at {}", backup.display());
                Map::new()
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(Error::Read(path.to_owned(), e)),
    };
    map.insert(key.to_owned(), value);
    let json = serde_json::to_vec_pretty(&Value::Object(map))
        .map_err(|e| Error::Write(path.to_owned(), io::Error::other(e)))?;
    replace(path, &json).map_err(|e| Error::Write(path.to_owned(), e))
}

fn parse_object(path: &Path, bytes: &[u8]) -> Result<Map<String, Value>, Error> {
    match serde_json::from_slice(bytes) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(Error::Invalid(path.to_owned(), "not an object".to_owned())),
        Err(e) => Err(Error::Invalid(path.to_owned(), e.to_string())),
    }
}

/// The standalone's `backup_corrupt` naming: `<name>.corrupt-<unix-secs>` beside the file.
fn backup_corrupt(path: &Path, secs: u64) -> Result<PathBuf, Error> {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".corrupt-{secs}"));
    let backup = path.with_file_name(name);
    fs::copy(path, &backup).map_err(|e| Error::Backup(backup.clone(), e))?;
    Ok(backup)
}

/// A sibling temp file, synced, then renamed over `path`; the temp is removed on failure.
fn replace(path: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp_name = temp_name(
        path.file_name().unwrap_or_default(),
        std::process::id(),
        std::thread::current().id(),
        nanos,
    );
    let tmp = path.with_file_name(tmp_name);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let written = file
        .write_all(contents)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            drop(file);
            fs::rename(&tmp, path)
        });
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// Unique per writer: the CLAP and VST3 binaries in one host share a pid but not a lock.
fn temp_name(file_name: &OsStr, pid: u32, thread: ThreadId, nanos: u128) -> OsString {
    let thread: String = format!("{thread:?}")
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    let mut name = file_name.to_owned();
    name.push(format!(".tmp-{pid}-{thread}-{nanos}"));
    name
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::TempDir;

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn json_at(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn load_str(dir: &TempDir, contents: &[u8]) -> Result<Option<Language>, Error> {
        let path = dir.path().join(FILE_NAME);
        fs::write(&path, contents).unwrap();
        load_language_from(&path)
    }

    #[test]
    fn a_missing_file_or_folder_reads_as_no_language() {
        let dir = TempDir::new();
        assert!(matches!(
            load_language_from(&dir.path().join(FILE_NAME)),
            Ok(None)
        ));
        assert!(matches!(
            load_language_from(&dir.path().join("absent").join(FILE_NAME)),
            Ok(None)
        ));
        assert!(names_in(dir.path()).is_empty(), "a read writes nothing");
    }

    #[test]
    fn a_valid_object_without_language_reads_as_no_language() {
        let dir = TempDir::new();
        assert!(matches!(load_str(&dir, b"{}"), Ok(None)));
        assert!(matches!(load_str(&dir, br#"{"other":1}"#), Ok(None)));
    }

    #[test]
    fn known_language_values_and_their_aliases_read() {
        let dir = TempDir::new();
        for (json, expected) in [
            (r#"{"language":"zh-CN"}"#, Language::ZhCn),
            (r#"{"language":"Chinese"}"#, Language::ZhCn),
            (r#"{"language":"English"}"#, Language::English),
            (r#"{"language":"zh-CN","zoom":1.25}"#, Language::ZhCn),
        ] {
            assert_eq!(
                load_str(&dir, json.as_bytes()).unwrap(),
                Some(expected),
                "{json}"
            );
        }
    }

    #[test]
    fn invalid_or_unreadable_files_are_errors_and_are_not_backed_up() {
        let dir = TempDir::new();
        for bad in [
            &b"not json"[..],
            b"[\"zh-CN\"]",
            br#"{"language":"Klingon"}"#,
            b"{\"language\":",
            &[0xff, 0xfe, 0x00],
        ] {
            assert!(
                load_str(&dir, bad).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
        assert_eq!(names_in(dir.path()), [FILE_NAME], "no backup at read time");

        // Unreadable: the path is a folder.
        let folder = dir.path().join("as-folder");
        fs::create_dir(&folder).unwrap();
        assert!(matches!(load_language_from(&folder), Err(Error::Read(..))));
    }

    #[test]
    fn a_write_creates_the_folder_and_the_file() {
        let dir = TempDir::new();
        let path = dir.path().join("rustortion").join(FILE_NAME);
        save_language_to(&path, Language::ZhCn).unwrap();
        assert_eq!(json_at(&path), serde_json::json!({ "language": "zh-CN" }));
        assert_eq!(load_language_from(&path).unwrap(), Some(Language::ZhCn));
        assert_eq!(
            names_in(path.parent().unwrap()),
            [FILE_NAME],
            "no temp left"
        );
    }

    #[test]
    fn a_write_keeps_keys_it_does_not_know() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        fs::write(
            &path,
            br#"{"language":"zh-CN","zoom":1.25,"future":{"a":[1,2]}}"#,
        )
        .unwrap();
        save_language_to(&path, Language::English).unwrap();
        assert_eq!(
            json_at(&path),
            serde_json::json!({ "language": "English", "zoom": 1.25, "future": { "a": [1, 2] } })
        );
    }

    #[test]
    fn an_unknown_language_value_is_replaced_without_a_backup() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        fs::write(&path, br#"{"language":"de","zoom":2}"#).unwrap();
        save_language_to(&path, Language::ZhCn).unwrap();
        assert_eq!(
            json_at(&path),
            serde_json::json!({ "language": "zh-CN", "zoom": 2 })
        );
        assert_eq!(names_in(dir.path()), [FILE_NAME]);
    }

    #[test]
    fn a_corrupt_file_is_backed_up_then_replaced() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        let corrupt = b"{ \"language\": \"zh-CN\", trunc";
        fs::write(&path, corrupt).unwrap();

        let before = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        save_language_to(&path, Language::English).unwrap();
        let after = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();

        let names = names_in(dir.path());
        assert_eq!(names.len(), 2, "{names:?}");
        let backup = names
            .iter()
            .find(|n| n.starts_with("user.json.corrupt-"))
            .expect("a backup");
        let secs: u64 = backup
            .trim_start_matches("user.json.corrupt-")
            .parse()
            .expect("suffix is unix seconds");
        assert!((before..=after).contains(&secs));
        assert_eq!(fs::read(dir.path().join(backup)).unwrap(), corrupt);
        assert_eq!(json_at(&path), serde_json::json!({ "language": "English" }));
    }

    #[test]
    fn a_corrupt_file_whose_backup_fails_is_left_untouched() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        fs::write(&path, b"[1, 2").unwrap();
        // The backup path is taken by a folder, so the copy cannot be made.
        fs::create_dir(dir.path().join("user.json.corrupt-1000")).unwrap();

        let err = write_language(&path, Language::ZhCn, 1000).expect_err("must refuse");
        assert!(matches!(err, Error::Backup(..)), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"[1, 2", "original untouched");
        assert_eq!(names_in(dir.path()), [FILE_NAME, "user.json.corrupt-1000"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_corrupt_file_in_a_read_only_folder_is_left_untouched() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new();
        let folder = dir.path().join("ro");
        fs::create_dir(&folder).unwrap();
        let path = folder.join(FILE_NAME);
        fs::write(&path, b"nope").unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        // Root ignores the mode: nothing to prove there.
        let probe_ok = fs::write(folder.join("probe"), b"").is_ok();

        let result = save_language_to(&path, Language::ZhCn);
        let contents = fs::read(&path).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        if probe_ok {
            return;
        }
        assert!(matches!(result, Err(Error::Backup(..))), "{result:?}");
        assert_eq!(contents, b"nope");
    }

    #[test]
    fn temp_names_differ_per_thread_and_per_instant_for_one_pid() {
        let main = std::thread::current().id();
        let other = std::thread::spawn(|| std::thread::current().id())
            .join()
            .unwrap();
        let name = |thread, nanos| temp_name(OsStr::new(FILE_NAME), 42, thread, nanos);

        assert_ne!(name(main, 7), name(other, 7), "two threads, same pid");
        assert_ne!(name(main, 7), name(main, 8), "one thread, two writes");
        let n = name(main, 7).into_string().unwrap();
        assert!(n.starts_with("user.json.tmp-42-"), "{n}");
        assert!(n.ends_with("-7"), "{n}");
    }

    // -- last_preset (DEF-1) -----------------------------------------------------------------

    #[test]
    fn last_preset_round_trips_and_keeps_the_other_keys() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        fs::write(&path, br#"{"language":"zh-CN","future":{"a":[1,2]}}"#).unwrap();
        save_last_preset_to(&path, "Crunch").unwrap();
        assert_eq!(
            json_at(&path),
            serde_json::json!({ "language": "zh-CN", "future": { "a": [1, 2] }, "last_preset": "Crunch" })
        );
        assert_eq!(
            load_last_preset_from(&path).unwrap().as_deref(),
            Some("Crunch")
        );
        assert_eq!(load_language_from(&path).unwrap(), Some(Language::ZhCn));
        assert_eq!(names_in(dir.path()), [FILE_NAME], "no temp left");
    }

    #[test]
    fn a_language_write_keeps_last_preset() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        save_last_preset_to(&path, "Bitey").unwrap();
        save_language_to(&path, Language::English).unwrap();
        assert_eq!(
            json_at(&path),
            serde_json::json!({ "last_preset": "Bitey", "language": "English" })
        );
    }

    #[test]
    fn a_missing_file_or_key_reads_as_no_last_preset() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        assert!(matches!(load_last_preset_from(&path), Ok(None)));
        assert!(names_in(dir.path()).is_empty(), "a read writes nothing");
        fs::write(&path, br#"{"language":"zh-CN"}"#).unwrap();
        assert!(matches!(load_last_preset_from(&path), Ok(None)));
        fs::write(&path, br#"{"last_preset":3}"#).unwrap();
        assert!(
            matches!(load_last_preset_from(&path), Ok(None)),
            "not a name"
        );
    }

    #[test]
    fn a_bad_language_does_not_hide_last_preset() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        fs::write(&path, br#"{"language":"Klingon","last_preset":"Djent"}"#).unwrap();
        assert!(load_language_from(&path).is_err());
        assert_eq!(
            load_last_preset_from(&path).unwrap().as_deref(),
            Some("Djent")
        );
    }

    #[test]
    fn a_non_object_file_is_an_error_for_last_preset() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        for bad in [&b"not json"[..], b"[\"Crunch\"]", b"\"Crunch\""] {
            fs::write(&path, bad).unwrap();
            assert!(
                matches!(load_last_preset_from(&path), Err(Error::Invalid(..))),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn a_non_object_file_is_backed_up_on_a_last_preset_write() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        fs::write(&path, b"[1, 2").unwrap();
        write_key(&path, LAST_PRESET_KEY, Value::from("Clean"), 1000).unwrap();
        assert_eq!(names_in(dir.path()), [FILE_NAME, "user.json.corrupt-1000"]);
        assert_eq!(
            fs::read(dir.path().join("user.json.corrupt-1000")).unwrap(),
            b"[1, 2"
        );
        assert_eq!(
            json_at(&path),
            serde_json::json!({ "last_preset": "Clean" })
        );
    }

    #[test]
    fn an_equal_value_is_not_rewritten() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        // Compact bytes: any rewrite would pretty-print them, and a rename changes the inode.
        let compact = br#"{"language":"zh-CN","last_preset":"Sabbath"}"#;
        fs::write(&path, compact).unwrap();
        let inode = |p: &Path| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                fs::metadata(p).unwrap().ino()
            }
            #[cfg(not(unix))]
            {
                let _ = p;
                0
            }
        };
        let before = (
            inode(&path),
            fs::metadata(&path).unwrap().modified().unwrap(),
        );

        save_last_preset_to(&path, "Sabbath").unwrap();

        assert_eq!(fs::read(&path).unwrap(), compact);
        assert_eq!(
            (
                inode(&path),
                fs::metadata(&path).unwrap().modified().unwrap()
            ),
            before
        );
        assert_eq!(names_in(dir.path()), [FILE_NAME]);

        save_last_preset_to(&path, "Petrucci").unwrap();
        assert_eq!(
            load_last_preset_from(&path).unwrap().as_deref(),
            Some("Petrucci")
        );
    }

    #[test]
    fn concurrent_writers_leave_one_valid_file_and_no_temp() {
        let dir = TempDir::new();
        let path = dir.path().join(FILE_NAME);
        let writers: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let lang = if i % 2 == 0 {
                        Language::English
                    } else {
                        Language::ZhCn
                    };
                    save_language_to(&path, lang)
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap().unwrap();
        }
        assert!(load_language_from(&path).unwrap().is_some());
        assert_eq!(names_in(dir.path()), [FILE_NAME]);
    }
}
