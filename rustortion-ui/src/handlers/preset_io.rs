//! The preset I/O worker: one thread owns the [`PresetLibrary`] so the GUI thread never
//! touches the disk. Replies are `oneshot` futures, so any executor can await them.

use std::fmt;
use std::future::Future;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use iced::futures::channel::oneshot;
use log::{error, warn};
use rustortion_core::preset::manager::Baseline;
use rustortion_core::preset::{
    LibraryError, Preset, PresetLibrary, PresetList, PresetRef, SaveMode,
};

/// A finished request: the library's list after it ran, and the request's own result.
#[derive(Debug)]
pub struct Reply<T> {
    pub list: Arc<PresetList>,
    pub result: Result<T, LibraryError>,
}

#[derive(Debug)]
pub enum Polled {
    Unchanged,
    Changed(Arc<PresetList>),
    /// The folder changed but could not be read; the list stays as it was.
    /// Reported once per failure: later polls reply `Unchanged` until the folder changes again.
    Failed(LibraryError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoError {
    /// The worker thread is gone (it panicked or never started).
    WorkerGone,
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WorkerGone => f.write_str("the preset I/O worker has stopped"),
        }
    }
}

impl std::error::Error for IoError {}

enum Request {
    Scan(oneshot::Sender<Reply<()>>),
    Poll(oneshot::Sender<Polled>),
    Save {
        preset: Box<Preset>,
        mode: SaveMode,
        baseline: Option<Baseline>,
        reply: oneshot::Sender<Reply<Baseline>>,
    },
    Delete {
        preset_ref: PresetRef,
        reply: oneshot::Sender<Reply<()>>,
    },
    /// Stop: everything queued before it runs, nothing after.
    Shutdown,
    #[cfg(test)]
    Panic(oneshot::Sender<()>),
}

/// Handle to the worker. Clones share one thread, which runs requests in call order
/// and ends when the last handle drops or at [`PresetIo::shutdown`]. GUI threads only:
/// never call from the audio thread.
#[derive(Clone)]
pub struct PresetIo {
    requests: mpsc::Sender<Request>,
    thread: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl PresetIo {
    pub fn spawn(library: PresetLibrary) -> Self {
        let (io, thread) = Self::spawn_thread(library);
        *io.thread.lock().unwrap_or_else(PoisonError::into_inner) = thread;
        io
    }

    /// Stop the worker for every clone and wait for its thread to end. Requests already
    /// queued (a save in flight) finish first; later ones resolve to `WorkerGone`.
    pub fn shutdown(self) {
        let _ = self.requests.send(Request::Shutdown);
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread
            && thread.join().is_err()
        {
            error!("The preset I/O thread panicked");
        }
    }

    fn spawn_thread(library: PresetLibrary) -> (Self, Option<JoinHandle<()>>) {
        let (requests, inbox) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("preset-io".into())
            .spawn(move || run(library, &inbox));
        // On failure the inbox drops with the closure, so every request resolves to `WorkerGone`.
        let thread = thread
            .inspect_err(|e| error!("Failed to start the preset I/O thread: {e}"))
            .ok();
        let io = Self {
            requests,
            thread: Arc::default(),
        };
        (io, thread)
    }

    /// Rescan the user folder unconditionally.
    pub fn scan(&self) -> impl Future<Output = Result<Reply<()>, IoError>> + Send + 'static {
        self.request(Request::Scan)
    }

    /// Rescan only if the folder's fingerprint changed since the last scan.
    pub fn poll(&self) -> impl Future<Output = Result<Polled, IoError>> + Send + 'static {
        self.request(Request::Poll)
    }

    /// `baseline` is the listed baseline of the preset this window loaded (or the last save's
    /// result); `Update` fails with `ChangedElsewhere` if the file no longer matches it.
    pub fn save(
        &self,
        preset: Preset,
        mode: SaveMode,
        baseline: Option<Baseline>,
    ) -> impl Future<Output = Result<Reply<Baseline>, IoError>> + Send + 'static {
        self.request(move |reply| Request::Save {
            preset: Box::new(preset),
            mode,
            baseline,
            reply,
        })
    }

    pub fn delete(
        &self,
        preset_ref: PresetRef,
    ) -> impl Future<Output = Result<Reply<()>, IoError>> + Send + 'static {
        self.request(move |reply| Request::Delete { preset_ref, reply })
    }

    /// Queues the request now, so ordering follows calls, not awaits.
    fn request<T: Send + 'static>(
        &self,
        make: impl FnOnce(oneshot::Sender<T>) -> Request,
    ) -> impl Future<Output = Result<T, IoError>> + Send + 'static {
        let (reply, receiver) = oneshot::channel();
        // A closed channel drops the request and its sender, which cancels `receiver`.
        let _ = self.requests.send(make(reply));
        async move { receiver.await.map_err(|_| IoError::WorkerGone) }
    }
}

fn run(mut library: PresetLibrary, inbox: &mpsc::Receiver<Request>) {
    // Reply sends ignore a dropped receiver: the caller stopped waiting, the work still stands.
    while let Ok(request) = inbox.recv() {
        match request {
            Request::Scan(reply) => {
                let result = library.rescan();
                let _ = reply.send(Reply {
                    list: library.list(),
                    result,
                });
            }
            Request::Poll(reply) => {
                let polled = match library.rescan_if_changed() {
                    Ok(false) => Polled::Unchanged,
                    Ok(true) => Polled::Changed(library.list()),
                    // Only the first poll of a failure gets here; the library keeps its last good list.
                    Err(e) => {
                        warn!("{e}");
                        Polled::Failed(e)
                    }
                };
                let _ = reply.send(polled);
            }
            Request::Save {
                preset,
                mode,
                baseline,
                reply,
            } => {
                let result = library.save(&preset, mode, baseline);
                let _ = reply.send(Reply {
                    list: library.list(),
                    result,
                });
            }
            Request::Delete { preset_ref, reply } => {
                let result = library.delete(&preset_ref);
                let _ = reply.send(Reply {
                    list: library.list(),
                    result,
                });
            }
            // Requests behind it drop with the inbox, so their callers read `WorkerGone`.
            Request::Shutdown => break,
            #[cfg(test)]
            Request::Panic(_reply) => panic!("injected preset I/O panic"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustortion_core::preset::{InputFilterConfig, SaveError, Source};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    const TIMEOUT: Duration = Duration::from_secs(10);

    /// A scratch folder removed on drop (the ui crate has no `tempfile`).
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("rustortion-preset-io-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// `block_on` on a helper thread, bounded so a hung worker fails the test instead of the run.
    fn wait<T: Send + 'static>(future: impl Future<Output = T> + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(iced::futures::executor::block_on(future));
        });
        rx.recv_timeout(TIMEOUT)
            .expect("future did not resolve in time")
    }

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

    fn spawn(dir: &TempDir) -> PresetIo {
        PresetIo::spawn(PresetLibrary::open(dir.path()).unwrap())
    }

    fn write_user_file(dir: &Path, stem: &str, preset: &Preset) {
        let json = serde_json::to_string_pretty(preset).unwrap();
        fs::write(dir.join(format!("{stem}.json")), json).unwrap();
    }

    fn stored(path: &Path) -> Preset {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn user_names(list: &PresetList) -> Vec<String> {
        list.entries()
            .iter()
            .filter(|e| e.preset_ref.source == Source::User)
            .map(|e| e.preset_ref.name.clone())
            .collect()
    }

    fn listed<'a>(list: &'a PresetList, name: &str) -> &'a rustortion_core::preset::PresetEntry {
        let index = list.host_index(&PresetRef::user(name)).unwrap();
        &list.entries()[index]
    }

    #[test]
    fn save_reply_arrives_on_oneshot() {
        let dir = TempDir::new();
        let io = spawn(&dir);

        let reply = wait(io.save(preset("Mine", 3), SaveMode::New, None)).unwrap();
        let written = reply.result.unwrap();

        let entry = listed(&reply.list, "Mine");
        assert_eq!(entry.preset.pitch_shift_semitones, 3);
        assert_eq!(entry.baseline, Some(written));
        assert_eq!(
            stored(&dir.path().join("Mine.json")).pitch_shift_semitones,
            3
        );
    }

    #[test]
    fn requests_are_serialised() {
        let dir = TempDir::new();
        let io = spawn(&dir);

        // Queue everything first; each scan must see exactly the saves queued before it.
        const N: usize = 8;
        let names: Vec<String> = (0..N).map(|i| format!("P{i}")).collect();
        let mut scans = Vec::new();
        let mut saves = Vec::new();
        for name in &names {
            saves.push(io.save(preset(name, 0), SaveMode::New, None));
            scans.push(io.scan());
        }
        // Await in reverse, so arrival order cannot come from await order.
        for (i, scan) in scans.into_iter().enumerate().rev() {
            let reply = wait(scan).unwrap();
            reply.result.unwrap();
            assert_eq!(user_names(&reply.list), names[..=i], "scan {i}");
        }
        for save in saves {
            wait(save).unwrap().result.unwrap();
        }

        // N overwrites of one name land in order: the last one wins.
        let overwrites: Vec<_> = (1..=N as i32)
            .map(|pitch| io.save(preset("Lead", pitch), SaveMode::ConfirmedOverwrite, None))
            .collect();
        let reply = wait(io.scan()).unwrap();
        assert_eq!(
            listed(&reply.list, "Lead").preset.pitch_shift_semitones,
            N as i32
        );
        assert_eq!(
            stored(&dir.path().join("Lead.json")).pitch_shift_semitones,
            N as i32
        );
        for overwrite in overwrites {
            wait(overwrite).unwrap().result.unwrap();
        }
    }

    #[test]
    fn poll_replies_only_on_fingerprint_change() {
        let dir = TempDir::new();
        let io = spawn(&dir);
        assert!(matches!(wait(io.poll()).unwrap(), Polled::Unchanged));

        write_user_file(dir.path(), "Ext", &preset("Ext", 1));
        let Polled::Changed(list) = wait(io.poll()).unwrap() else {
            panic!("an external write went unseen");
        };
        assert_eq!(listed(&list, "Ext").preset.pitch_shift_semitones, 1);
        assert!(matches!(wait(io.poll()).unwrap(), Polled::Unchanged));

        // Our own save is in its reply, so the next poll has nothing new.
        wait(io.save(preset("Mine", 0), SaveMode::New, None))
            .unwrap()
            .result
            .unwrap();
        assert!(matches!(wait(io.poll()).unwrap(), Polled::Unchanged));

        #[cfg(unix)]
        {
            // Same name, size and mtime; only the inode differs (review m9).
            let path = dir.path().join("Ext.json");
            let before = fs::metadata(&path).unwrap();
            let json = serde_json::to_string_pretty(&preset("Ext", 2)).unwrap();
            assert_eq!(json.len() as u64, before.len(), "test setup: sizes differ");
            let tmp = dir.path().join("swap.tmp");
            fs::write(&tmp, &json).unwrap();
            fs::File::options()
                .write(true)
                .open(&tmp)
                .unwrap()
                .set_modified(before.modified().unwrap())
                .unwrap();
            fs::rename(&tmp, &path).unwrap();
            let after = fs::metadata(&path).unwrap();
            assert_eq!(after.len(), before.len());
            assert_eq!(after.modified().unwrap(), before.modified().unwrap());

            let Polled::Changed(list) = wait(io.poll()).unwrap() else {
                panic!("a same-size, same-mtime replace went unseen");
            };
            assert_eq!(listed(&list, "Ext").preset.pitch_shift_semitones, 2);
        }
    }

    /// Review C1: same inode, size and mtime; only ctime moves.
    #[cfg(unix)]
    #[test]
    fn poll_sees_an_in_place_same_size_rewrite() {
        use std::os::unix::fs::MetadataExt;
        let dir = TempDir::new();
        let io = spawn(&dir);
        let path = dir.path().join("Ext.json");
        write_user_file(dir.path(), "Ext", &preset("Ext", 1));
        assert!(matches!(wait(io.poll()).unwrap(), Polled::Changed(_)));

        let before = fs::metadata(&path).unwrap();
        // Let a coarse ctime clock tick past the first write.
        thread::sleep(Duration::from_millis(20));
        let json = serde_json::to_string_pretty(&preset("Ext", 2)).unwrap();
        assert_eq!(json.len() as u64, before.len(), "test setup: sizes differ");
        fs::write(&path, &json).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(before.modified().unwrap())
            .unwrap();
        let after = fs::metadata(&path).unwrap();
        assert_eq!(after.ino(), before.ino());
        assert_eq!(after.len(), before.len());
        assert_eq!(after.modified().unwrap(), before.modified().unwrap());
        assert_ne!(
            (after.ctime(), after.ctime_nsec()),
            (before.ctime(), before.ctime_nsec()),
            "test setup: ctime did not move"
        );

        let Polled::Changed(list) = wait(io.poll()).unwrap() else {
            panic!("an in-place same-size rewrite went unseen");
        };
        assert_eq!(listed(&list, "Ext").preset.pitch_shift_semitones, 2);
    }

    /// Restores a folder's permissions on drop, so a failed assert cannot strand it (n3).
    #[cfg(unix)]
    struct RestorePerms<'a>(&'a Path);

    #[cfg(unix)]
    impl Drop for RestorePerms<'_> {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(self.0, fs::Permissions::from_mode(0o755));
        }
    }

    /// Review C2: polls during a folder failure report it once and keep the user presets.
    #[cfg(unix)]
    #[test]
    fn polls_during_a_folder_failure_keep_the_user_presets() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new();
        let io = spawn(&dir);
        wait(io.save(preset("Mine", 3), SaveMode::New, None))
            .unwrap()
            .result
            .unwrap();

        let guard = RestorePerms(dir.path());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(dir.path()).is_ok() {
            eprintln!("skipped: mode 000 does not block this user (root?)");
            return;
        }
        let first = wait(io.poll()).unwrap();
        let repeats: Vec<Polled> = (0..3).map(|_| wait(io.poll()).unwrap()).collect();
        let scan = wait(io.scan()).unwrap();
        drop(guard);

        assert!(
            matches!(first, Polled::Failed(LibraryError::Scan(_))),
            "{first:?}"
        );
        for polled in repeats {
            assert!(matches!(polled, Polled::Unchanged), "{polled:?}");
        }
        assert!(scan.result.is_err());
        assert_eq!(user_names(&scan.list), ["Mine"]);

        let Polled::Changed(list) = wait(io.poll()).unwrap() else {
            panic!("recovery went unseen");
        };
        assert_eq!(listed(&list, "Mine").preset.pitch_shift_semitones, 3);
    }

    #[test]
    fn save_rescans_first_when_folder_changed() {
        let dir = TempDir::new();
        let io = spawn(&dir);

        // Another host adds a file carrying a shipped name: the overwrite replaces it.
        write_user_file(dir.path(), "Crunch", &preset("Crunch", -3));
        let reply = wait(io.save(preset("Crunch", 5), SaveMode::ConfirmedOverwrite, None)).unwrap();
        reply.result.unwrap();
        assert_eq!(
            stored(&dir.path().join("Crunch.json")).pitch_shift_semitones,
            5
        );

        // ...and once it is gone again, the name is free: no name is reserved (PS-SEED).
        fs::remove_file(dir.path().join("Crunch.json")).unwrap();
        let reply = wait(io.save(preset("Crunch", 6), SaveMode::ConfirmedOverwrite, None)).unwrap();
        reply.result.unwrap();
        assert_eq!(
            stored(&dir.path().join("Crunch.json")).pitch_shift_semitones,
            6
        );
        fs::remove_file(dir.path().join("Crunch.json")).unwrap();

        // Delete finds a file that appeared after the last scan.
        write_user_file(dir.path(), "Ext", &preset("Ext", 0));
        let reply = wait(io.delete(PresetRef::user("Ext"))).unwrap();
        reply.result.unwrap();
        assert!(!dir.path().join("Ext.json").exists());
        assert!(user_names(&reply.list).is_empty());
    }

    #[test]
    fn update_uses_the_callers_baseline() {
        let dir = TempDir::new();
        let io = spawn(&dir);
        let path = dir.path().join("Lead.json");
        let loaded = wait(io.save(preset("Lead", 1), SaveMode::New, None))
            .unwrap()
            .result
            .unwrap();

        // Another host rewrites it; the worker rescans and lists the new bytes.
        write_user_file(dir.path(), "Lead", &preset("Lead", 22));
        let Polled::Changed(list) = wait(io.poll()).unwrap() else {
            panic!("the rewrite went unseen");
        };
        let rescanned = listed(&list, "Lead").baseline;
        assert_ne!(rescanned, Some(loaded));

        let reply = wait(io.save(preset("Lead", 9), SaveMode::Update, Some(loaded))).unwrap();
        assert!(
            matches!(
                reply.result,
                Err(LibraryError::Save(SaveError::ChangedElsewhere))
            ),
            "{:?}",
            reply.result
        );
        assert_eq!(stored(&path).pitch_shift_semitones, 22);

        // Having seen the new bytes, Update goes through.
        wait(io.save(preset("Lead", 9), SaveMode::Update, rescanned))
            .unwrap()
            .result
            .unwrap();
        assert_eq!(stored(&path).pitch_shift_semitones, 9);
    }

    #[test]
    fn worker_thread_ends_on_drop() {
        let dir = TempDir::new();
        let (io, thread) = PresetIo::spawn_thread(PresetLibrary::open(dir.path()).unwrap());
        let thread = thread.unwrap();
        let clone = io.clone();

        drop(io);
        wait(clone.scan()).unwrap().result.unwrap();
        assert!(!thread.is_finished(), "ended while a handle was alive");

        drop(clone);
        let deadline = Instant::now() + TIMEOUT;
        while !thread.is_finished() {
            assert!(Instant::now() < deadline, "worker outlived its last handle");
            thread::sleep(Duration::from_millis(5));
        }
        thread.join().unwrap();
    }

    #[test]
    fn dropped_receiver_does_not_kill_worker() {
        let dir = TempDir::new();
        let io = spawn(&dir);

        drop(io.save(preset("Mine", 4), SaveMode::New, None));
        drop(io.poll());

        let reply = wait(io.scan()).unwrap();
        assert_eq!(listed(&reply.list, "Mine").preset.pitch_shift_semitones, 4);
    }

    #[test]
    fn panicking_request_yields_worker_gone_not_hang() {
        let dir = TempDir::new();
        let io = spawn(&dir);
        let clone = io.clone();

        let panicked = io.request(Request::Panic);
        assert_eq!(wait(panicked).unwrap_err(), IoError::WorkerGone);
        assert_eq!(wait(io.scan()).unwrap_err(), IoError::WorkerGone);
        assert_eq!(wait(clone.poll()).unwrap_err(), IoError::WorkerGone);
        let save = clone.save(preset("Late", 0), SaveMode::New, None);
        assert_eq!(wait(save).unwrap_err(), IoError::WorkerGone);
    }

    /// Saves queued before `shutdown` are all written and answered before it returns; the
    /// thread is gone afterwards, so a clone's request reads `WorkerGone`.
    #[test]
    fn shutdown_waits_for_pending_saves_and_loses_nothing() {
        let dir = TempDir::new();
        let io = spawn(&dir);
        let clone = io.clone();
        let names: Vec<String> = (0..20).map(|i| format!("Pending{i:02}")).collect();
        let saves: Vec<_> = names
            .iter()
            .map(|name| io.save(preset(name, 3), SaveMode::New, None))
            .collect();

        io.shutdown();
        for name in &names {
            assert!(
                dir.path().join(format!("{name}.json")).exists(),
                "{name} lost"
            );
        }
        for save in saves {
            wait(save).unwrap().result.unwrap();
        }
        assert_eq!(wait(clone.poll()).unwrap_err(), IoError::WorkerGone);
    }

    #[test]
    fn shutdown_with_nothing_pending_returns_at_once() {
        let dir = TempDir::new();
        let io = spawn(&dir);
        let clone = io.clone();
        let started = Instant::now();
        io.shutdown();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(wait(clone.scan()).unwrap_err(), IoError::WorkerGone);
        // A second shutdown, from a clone, finds no thread and returns.
        clone.shutdown();
    }
}
