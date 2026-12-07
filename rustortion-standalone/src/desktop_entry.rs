//! Installs the freedesktop entry and hicolor icons, so the Wayland compositor can match the
//! window's `app_id` to an icon. Only ever run on explicit request, never at startup.

use std::borrow::Cow;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow};

use crate::gui::APP_ID;

const DESKTOP_TEMPLATE: &str =
    include_str!("../assets/icon/io.github.opensauce.rustortion.desktop.in");
const ICON_SVG: &[u8] = include_bytes!("../assets/icon/rustortion.svg");
const ICON_PNGS: [(u32, &[u8]); 8] = [
    (16, include_bytes!("../assets/icon/rustortion-16.png")),
    (24, include_bytes!("../assets/icon/rustortion-24.png")),
    (32, include_bytes!("../assets/icon/rustortion-32.png")),
    (48, include_bytes!("../assets/icon/rustortion-48.png")),
    (64, include_bytes!("../assets/icon/rustortion-64.png")),
    (128, include_bytes!("../assets/icon/rustortion-128.png")),
    (256, include_bytes!("../assets/icon/rustortion-256.png")),
    (512, include_bytes!("../assets/icon/rustortion-512.png")),
];

/// Files touched by one run, as absolute paths.
#[derive(Debug, Default)]
pub struct Report {
    /// Written (install) or removed (uninstall).
    pub changed: Vec<PathBuf>,
    /// Already up to date (install) or already absent (uninstall).
    pub unchanged: Vec<PathBuf>,
}

/// `$XDG_DATA_HOME`, else `$HOME/.local/share`; empty or relative values are ignored (XDG spec).
pub fn data_home_from(xdg_data_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let absolute = |p: OsString| Some(PathBuf::from(p)).filter(|p| p.is_absolute());
    xdg_data_home
        .and_then(absolute)
        .or_else(|| home.and_then(absolute).map(|h| h.join(".local/share")))
}

/// The current user's data home, from the environment.
pub fn data_home() -> Result<PathBuf> {
    data_home_from(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME")).ok_or_else(|| {
        anyhow!("neither XDG_DATA_HOME nor HOME is an absolute path; nothing was written")
    })
}

fn desktop_path() -> PathBuf {
    PathBuf::from(format!("applications/{APP_ID}.desktop"))
}

/// Every installed file relative to the data home, with its contents.
fn files(exe: &Path, cwd: &Path) -> Result<Vec<(PathBuf, Cow<'static, [u8]>)>> {
    // One pass per line, so a placeholder inside a substituted value stays literal.
    let (exec, path) = (exec_value(exe)?, string_value(utf8(cwd)?));
    let entry: String = DESKTOP_TEMPLATE
        .lines()
        .map(|line| match line {
            "Exec=@EXEC@" => format!("Exec={exec}\n"),
            "Path=@PATH@" => format!("Path={path}\n"),
            _ => format!("{line}\n"),
        })
        .collect();
    let mut files = vec![(desktop_path(), Cow::Owned(entry.into_bytes()))];
    for (n, png) in ICON_PNGS {
        let path = format!("icons/hicolor/{n}x{n}/apps/{APP_ID}.png");
        files.push((PathBuf::from(path), Cow::Borrowed(png)));
    }
    let svg = format!("icons/hicolor/scalable/apps/{APP_ID}.svg");
    files.push((PathBuf::from(svg), Cow::Borrowed(ICON_SVG)));
    Ok(files)
}

/// Writes each file that is missing or differs; identical files are left alone.
pub fn install(data_home: &Path, exe: &Path, cwd: &Path) -> Result<Report> {
    let mut report = Report::default();
    for (relative, contents) in files(exe, cwd)? {
        let path = data_home.join(relative);
        if fs::read(&path).is_ok_and(|existing| existing == *contents) {
            report.unchanged.push(path);
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        fs::write(&path, &contents).with_context(|| format!("writing {}", path.display()))?;
        report.changed.push(path);
    }
    Ok(report)
}

/// Removes exactly the files `install` writes; nothing else, not even emptied directories.
pub fn uninstall(data_home: &Path) -> Result<Report> {
    let mut report = Report::default();
    // Contents are irrelevant here; only the names are used.
    for (relative, _) in files(Path::new("/"), Path::new("/"))? {
        let path = data_home.join(relative);
        match fs::remove_file(&path) {
            Ok(()) => report.changed.push(path),
            Err(e) if e.kind() == ErrorKind::NotFound => report.unchanged.push(path),
            Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
        }
    }
    Ok(report)
}

/// The cache-refresh commands `refresh_caches` would run, as `(tool, args)`.
pub fn refresh_plan(data_home: &Path) -> Vec<(&'static str, Vec<OsString>)> {
    let apps = data_home.join("applications");
    let hicolor = data_home.join("icons/hicolor");
    let mut plan = vec![("update-desktop-database", vec![apps.into_os_string()])];
    // Only keep an existing cache fresh: creating one leaves it stale for apps that never refresh it.
    // -t: a user hicolor dir usually has no index.theme.
    if hicolor.join("icon-theme.cache").is_file() {
        let args = vec!["-f".into(), "-t".into(), hicolor.into_os_string()];
        plan.push(("gtk-update-icon-cache", args));
    }
    plan.push(("kbuildsycoca6", vec![]));
    plan
}

/// Refreshes the desktop and icon caches with whichever tools exist, ignoring failures.
/// Returns the names of the tools that ran successfully.
pub fn refresh_caches(data_home: &Path) -> Vec<&'static str> {
    refresh_plan(data_home)
        .into_iter()
        .filter(|(tool, args)| {
            Command::new(tool)
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        })
        .map(|(tool, _)| tool)
        .collect()
}

fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| anyhow!("{} is not valid UTF-8", path.display()))
}

/// Desktop Entry "string" escaping: backslash and control characters.
fn string_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

/// The `Exec=` value for one program path: quoted if it holds a reserved character, `%` doubled,
/// then string-escaped (Desktop Entry spec, "The Exec key").
fn exec_value(exe: &Path) -> Result<String> {
    const RESERVED: &str = " \t\n\"'\\><~|&;$*?#()`";
    let exe = utf8(exe)?;
    let arg = if exe.chars().any(|c| RESERVED.contains(c)) {
        let mut quoted = String::from('"');
        for c in exe.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                quoted.push('\\');
            }
            quoted.push(c);
        }
        quoted.push('"');
        quoted
    } else {
        exe.to_owned()
    };
    Ok(string_value(&arg.replace('%', "%%")))
}
