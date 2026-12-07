//! Crash-safe preset file writes: a synced hidden temp file, then an atomic placement.

use log::warn;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// Process-wide, so two managers in one process never pick the same temp name.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Temp files older than this are leftovers of a crashed save.
pub const STALE_TEMP_AGE: Duration = Duration::from_hours(1);

/// Outcome of a no-replace placement.
#[derive(Debug, PartialEq, Eq)]
pub enum Placed {
    Done,
    /// Something already exists at the target; nothing was written there.
    Taken,
}

/// Temp names tried before giving up when each one is already taken.
const MAX_TEMP_ATTEMPTS: usize = 8;

/// Write `bytes` to `.<stem>.<pid>.<n>.tmp` in `dir` and `sync_all` it.
/// On failure the temp file is removed.
pub fn write_temp(dir: &Path, stem: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    write_temp_with(dir, stem, bytes, || {
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    })
}

/// [`write_temp`] with the counter injected. A taken name belongs to someone else
/// (a second copy of this crate in the process, a reused pid): skip it, never remove it.
fn write_temp_with(
    dir: &Path,
    stem: &str,
    bytes: &[u8],
    mut next: impl FnMut() -> u64,
) -> io::Result<PathBuf> {
    for _ in 0..MAX_TEMP_ATTEMPTS {
        let tmp = dir.join(format!(".{stem}.{}.{}.tmp", std::process::id(), next()));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        // Only now is `tmp` ours to remove.
        return write_synced(&mut file, bytes)
            .map(|()| tmp.clone())
            .inspect_err(|_| remove_quietly(&tmp));
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "every temp file name tried was taken",
    ))
}

/// Move `tmp` over `target`, replacing it. `tmp` is removed if this fails.
pub fn place_replace(
    tmp: &Path,
    target: &Path,
    rename: impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    rename(tmp, target).inspect_err(|_| remove_quietly(tmp))
}

/// Place `tmp` at `target` only if nothing is there. `tmp` is gone afterwards in every case.
///
/// A hard link is the portable no-replace create. Any link error other than
/// `AlreadyExists` (vfat gives `PermissionDenied`) falls back to `create_new`.
pub fn place_no_replace(
    tmp: &Path,
    target: &Path,
    link: impl Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<Placed> {
    let result = match link(tmp, target) {
        Ok(()) => Ok(Placed::Done),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(Placed::Taken),
        Err(_) => copy_no_replace(tmp, target),
    };
    remove_quietly(tmp);
    result
}

/// The production rename. On Windows, AV and indexer handles briefly block a replace.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        const RETRIES: u32 = 3;
        const SHARING_VIOLATION: i32 = 32;
        let mut attempt = 0;
        loop {
            match fs::rename(from, to) {
                Err(e)
                    if attempt < RETRIES
                        && (e.kind() == io::ErrorKind::PermissionDenied
                            || e.raw_os_error() == Some(SHARING_VIOLATION)) =>
                {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(50));
                }
                other => return other,
            }
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to)
    }
}

/// The production link.
pub fn hard_link(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)
}

/// Is `file_name` one of our temp files: `.<stem>.<digits>.<digits>.tmp`?
pub fn is_own_temp(file_name: &str) -> bool {
    let Some(inner) = file_name
        .strip_prefix('.')
        .and_then(|s| s.strip_suffix(".tmp"))
    else {
        return false;
    };
    let mut parts = inner.rsplitn(3, '.');
    let digits =
        |s: Option<&str>| s.is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
    digits(parts.next())
        && digits(parts.next())
        && parts.next().is_some_and(|stem| !stem.is_empty())
}

/// Remove our temp files in `dir` older than [`STALE_TEMP_AGE`].
pub fn remove_stale_temps(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_str().is_some_and(is_own_temp) {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > STALE_TEMP_AGE);
        if stale {
            remove_quietly(&entry.path());
        }
    }
}

fn copy_no_replace(tmp: &Path, target: &Path) -> io::Result<Placed> {
    let bytes = fs::read(tmp)?;
    let mut file = match OpenOptions::new().write(true).create_new(true).open(target) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(Placed::Taken),
        Err(e) => return Err(e),
    };
    // We created `target`, so a failed write leaves only our own partial file to remove.
    write_synced(&mut file, &bytes)
        .map(|()| Placed::Done)
        .inspect_err(|_| remove_quietly(target))
}

fn write_synced(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

fn remove_quietly(path: &Path) {
    if let Err(e) = fs::remove_file(path)
        && e.kind() != io::ErrorKind::NotFound
    {
        warn!("Failed to remove {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_temp_pattern() {
        assert!(is_own_temp(".x.1.2.tmp"));
        assert!(is_own_temp(".My%20Preset.4242.17.tmp"));
        assert!(!is_own_temp("notes.tmp"));
        assert!(!is_own_temp(".notes.tmp"));
        assert!(!is_own_temp(".x.1.tmp"));
        assert!(!is_own_temp("..1.2.tmp"));
        assert!(!is_own_temp(".x.1.2.json"));
    }

    #[test]
    fn write_temp_names_are_hidden_and_unique() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_temp(dir.path(), "Lead", b"a").unwrap();
        let b = write_temp(dir.path(), "Lead", b"b").unwrap();
        assert_ne!(a, b);
        for path in [&a, &b] {
            let name = path.file_name().unwrap().to_str().unwrap();
            assert!(is_own_temp(name), "{name}");
            assert!(name.starts_with(".Lead."), "{name}");
        }
        assert_eq!(fs::read(&a).unwrap(), b"a");
    }

    /// Someone else's file at our temp name is skipped and left alone, never removed.
    #[test]
    fn write_temp_skips_a_taken_name_without_removing_it() {
        let dir = tempfile::tempdir().unwrap();
        let pid = std::process::id();
        let theirs = dir.path().join(format!(".Lead.{pid}.7.tmp"));
        fs::write(&theirs, b"theirs").unwrap();

        let mut counter = [7, 8].into_iter();
        let ours =
            write_temp_with(dir.path(), "Lead", b"ours", || counter.next().unwrap()).unwrap();
        assert_eq!(ours, dir.path().join(format!(".Lead.{pid}.8.tmp")));
        assert_eq!(fs::read(&ours).unwrap(), b"ours");
        assert_eq!(fs::read(&theirs).unwrap(), b"theirs");

        // Every name taken: fail, and still leave the other file alone.
        let err = write_temp_with(dir.path(), "Lead", b"ours", || 7).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&theirs).unwrap(), b"theirs");
    }

    /// M5: vfat's `link(2)` gives `EPERM`; only `AlreadyExists` means "taken".
    #[test]
    fn no_replace_falls_back_when_links_fail() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("Lead.json");

        let tmp = write_temp(dir.path(), "Lead", b"mine").unwrap();
        let placed = place_no_replace(&tmp, &target, |_, _| {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        })
        .unwrap();
        assert_eq!(placed, Placed::Done);
        assert_eq!(fs::read(&target).unwrap(), b"mine");
        assert!(!tmp.exists());

        // `AlreadyExists` reports taken and never falls back, even onto a free path.
        let free = dir.path().join("Free.json");
        let tmp = write_temp(dir.path(), "Free", b"other").unwrap();
        let placed = place_no_replace(&tmp, &free, |_, _| {
            Err(io::Error::from(io::ErrorKind::AlreadyExists))
        })
        .unwrap();
        assert_eq!(placed, Placed::Taken);
        assert!(!free.exists(), "fell back after AlreadyExists");
        assert!(!tmp.exists());

        // The fallback itself never replaces: an occupied target is taken, untouched.
        let tmp = write_temp(dir.path(), "Lead", b"late").unwrap();
        let placed = place_no_replace(&tmp, &target, |_, _| {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        })
        .unwrap();
        assert_eq!(placed, Placed::Taken);
        assert_eq!(fs::read(&target).unwrap(), b"mine");
        assert!(!tmp.exists());
    }

    #[test]
    fn real_hard_link_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("Lead.json");
        fs::write(&target, b"first").unwrap();
        let tmp = write_temp(dir.path(), "Lead", b"second").unwrap();
        assert_eq!(
            place_no_replace(&tmp, &target, hard_link).unwrap(),
            Placed::Taken
        );
        assert_eq!(fs::read(&target).unwrap(), b"first");
        assert!(!tmp.exists());
    }

    #[test]
    fn place_replace_failure_removes_the_temp() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = write_temp(dir.path(), "x", b"new").unwrap();
        let target = dir.path().join("x.json");
        let err = place_replace(&tmp, &target, |_, _| Err(io::Error::other("injected")));
        assert!(err.is_err());
        assert!(!tmp.exists());
        assert!(!target.exists());
    }
}
