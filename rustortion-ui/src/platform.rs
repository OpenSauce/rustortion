//! Small platform shims for the shared GUI.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};

use log::warn;

/// The platform's "open this" command, for a folder (the file manager) or a web address
/// (the browser). A plain process spawn rather than a file-dialog crate: `rfd` pulls in
/// gtk3, which breaks CI.
const fn opener() -> &'static str {
    if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        // Linux/BSD: part of xdg-utils, present on any desktop that can run a GUI.
        "xdg-open"
    }
}

/// Reveal `path` in the user's file manager.
///
/// Returns immediately; spawn and reap happen on a detached thread so a slow file
/// manager can't stall the GUI. The child is waited on rather than dropped — a
/// dropped `Child` leaves a zombie per click. Failures are logged: the path is
/// already displayed next to the button.
pub fn open_directory(path: &Path) {
    spawn_detached(open_command(path), path.display().to_string());
}

/// Open `url` in the user's browser: detached and reaped as [`open_directory`] does, a
/// failure logged.
pub fn open_url(url: &str) {
    spawn_detached(open_url_command(url), url.to_owned());
}

/// Spawn `command` and reap it, on a thread of its own; `target` names it in the log.
fn spawn_detached(mut command: Command, target: String) {
    std::thread::spawn(move || match command.spawn() {
        Ok(mut child) => {
            if let Err(e) = child.wait() {
                warn!("Failed to wait on '{}': {e}", opener());
            }
        }
        Err(e) => warn!("Failed to open '{target}' with '{}': {e}", opener()),
    });
}

/// Build (but do not run) the command that reveals `path`. Separate so tests can
/// assert on it without spawning a real file manager on the developer's desktop.
fn open_command(path: &Path) -> Command {
    opener_command(path.as_os_str())
}

/// Build (but do not run) the command that opens `url`, for the same reason.
fn open_url_command(url: &str) -> Command {
    opener_command(OsStr::new(url))
}

/// The opener with `target` as its one argument, never through a shell.
fn opener_command(target: &OsStr) -> Command {
    let mut command = Command::new(opener());
    command
        .arg(target)
        // Detach the child's stdio: inheriting the host's handles can wedge a
        // plugin host, and nothing reads the output anyway.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opener_is_the_platform_command() {
        // One assertion per target so a wrong `cfg!` arm can't pass by accident.
        #[cfg(target_os = "windows")]
        assert_eq!(opener(), "explorer");
        #[cfg(target_os = "macos")]
        assert_eq!(opener(), "open");
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(opener(), "xdg-open");
    }

    /// Asserts what would be run, without running it. Nothing in this module's
    /// tests may actually spawn the opener: doing so pops a file manager window
    /// (and an error dialog, for a path that doesn't exist) on whatever machine is
    /// running the suite, and would be flaky on a headless CI box besides.
    #[test]
    fn command_is_the_opener_with_the_path_as_its_only_argument() {
        let command = open_command(Path::new("/tmp/some nam dir"));

        assert_eq!(command.get_program(), opener());
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["/tmp/some nam dir"]);
    }

    /// As above for a web address: the same opener, the URL as its one argument (query
    /// string and all, since no shell reads it).
    #[test]
    fn url_command_is_the_opener_with_the_url_as_its_only_argument() {
        let url = "https://www.tone3000.com/search?gear=amp&sort=newest";
        let command = open_url_command(url);

        #[cfg(target_os = "windows")]
        assert_eq!(command.get_program(), "explorer");
        #[cfg(target_os = "macos")]
        assert_eq!(command.get_program(), "open");
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(command.get_program(), "xdg-open");
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, [url]);
    }

    /// A path with spaces or shell metacharacters is passed as one argument, never
    /// through a shell — so it needs no quoting and cannot be word-split.
    #[test]
    fn path_is_passed_as_a_single_unquoted_argument() {
        let nasty = Path::new("/tmp/nam models; rm -rf $HOME/'quoted'");
        let command = open_command(nasty);

        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args.len(), 1, "must be exactly one argument");
        assert_eq!(args[0], nasty.as_os_str());
    }
}
