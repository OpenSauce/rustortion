//! `--install-desktop` writes the freedesktop entry and hicolor icons into a data home.
#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use rustortion::desktop_entry::{data_home_from, install, refresh_plan, uninstall};

const ID: &str = "io.github.opensauce.rustortion";
const SIZES: [u32; 8] = [16, 24, 32, 48, 64, 128, 256, 512];

// Under the target dir, not /tmp (RAM on dev machines).
fn temp_data_home() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("desktop-entry-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap()
}

fn asset(name: &str) -> Vec<u8> {
    fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets/icon")
            .join(name),
    )
    .unwrap()
}

/// Every file the spec names, relative to the data home.
fn expected_files() -> Vec<PathBuf> {
    let mut files = vec![PathBuf::from(format!("applications/{ID}.desktop"))];
    for n in SIZES {
        files.push(PathBuf::from(format!(
            "icons/hicolor/{n}x{n}/apps/{ID}.png"
        )));
    }
    files.push(PathBuf::from(format!(
        "icons/hicolor/scalable/apps/{ID}.svg"
    )));
    files.sort();
    files
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.push(path.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn sorted_relative(root: &Path, paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = paths
        .iter()
        .map(|p| p.strip_prefix(root).unwrap().to_path_buf())
        .collect();
    out.sort();
    out
}

#[test]
fn install_writes_the_entry_and_every_icon() {
    let home = temp_data_home();
    let exe = Path::new("/opt/rustortion/target/release/rustortion");
    let cwd = Path::new("/opt/rustortion");

    let report = install(home.path(), exe, cwd).unwrap();

    assert_eq!(files_under(home.path()), expected_files());
    assert_eq!(
        sorted_relative(home.path(), &report.changed),
        expected_files()
    );
    assert!(report.unchanged.is_empty());

    for n in SIZES {
        let installed = fs::read(
            home.path()
                .join(format!("icons/hicolor/{n}x{n}/apps/{ID}.png")),
        );
        assert_eq!(
            installed.unwrap(),
            asset(&format!("rustortion-{n}.png")),
            "{n} px"
        );
    }
    let svg = fs::read(
        home.path()
            .join(format!("icons/hicolor/scalable/apps/{ID}.svg")),
    );
    assert_eq!(svg.unwrap(), asset("rustortion.svg"));

    let entry = fs::read_to_string(home.path().join(format!("applications/{ID}.desktop"))).unwrap();
    let lines: Vec<&str> = entry.lines().collect();
    assert!(
        lines.contains(&"Exec=/opt/rustortion/target/release/rustortion"),
        "{entry}"
    );
    assert!(lines.contains(&"Path=/opt/rustortion"), "{entry}");
    assert!(
        lines.contains(&"Icon=io.github.opensauce.rustortion"),
        "{entry}"
    );
    assert!(
        lines.contains(&"StartupWMClass=io.github.opensauce.rustortion"),
        "{entry}"
    );
    assert!(lines.contains(&"[Desktop Entry]"), "{entry}");
    assert!(!entry.contains('@'), "placeholder left unfilled: {entry}");
}

#[test]
fn second_install_writes_nothing_and_repairs_only_what_changed() {
    let home = temp_data_home();
    let exe = Path::new("/opt/rustortion/rustortion");
    let cwd = Path::new("/opt/rustortion");
    install(home.path(), exe, cwd).unwrap();

    let again = install(home.path(), exe, cwd).unwrap();
    assert!(again.changed.is_empty(), "rewrote {:?}", again.changed);
    assert_eq!(
        sorted_relative(home.path(), &again.unchanged),
        expected_files()
    );

    let damaged = home
        .path()
        .join(format!("icons/hicolor/48x48/apps/{ID}.png"));
    fs::write(&damaged, b"stale").unwrap();
    let repair = install(home.path(), exe, cwd).unwrap();
    assert_eq!(repair.changed, std::slice::from_ref(&damaged));
    assert_eq!(fs::read(&damaged).unwrap(), asset("rustortion-48.png"));

    // A moved binary rewrites the entry only.
    let moved = install(home.path(), Path::new("/usr/local/bin/rustortion"), cwd).unwrap();
    assert_eq!(
        moved.changed,
        [home.path().join(format!("applications/{ID}.desktop"))]
    );
}

#[test]
fn uninstall_removes_exactly_the_installed_files() {
    let home = temp_data_home();
    install(
        home.path(),
        Path::new("/opt/r/rustortion"),
        Path::new("/opt/r"),
    )
    .unwrap();
    // Neighbours that are not ours must survive.
    let other_entry = home.path().join("applications/org.example.other.desktop");
    let other_icon = home
        .path()
        .join("icons/hicolor/48x48/apps/org.example.other.png");
    fs::write(&other_entry, b"[Desktop Entry]\n").unwrap();
    fs::write(&other_icon, b"png").unwrap();

    let report = uninstall(home.path()).unwrap();

    assert_eq!(
        sorted_relative(home.path(), &report.changed),
        expected_files()
    );
    assert_eq!(
        files_under(home.path()),
        [
            PathBuf::from("applications/org.example.other.desktop"),
            PathBuf::from("icons/hicolor/48x48/apps/org.example.other.png"),
        ]
    );

    let again = uninstall(home.path()).unwrap();
    assert!(again.changed.is_empty());
    assert_eq!(
        sorted_relative(home.path(), &again.unchanged),
        expected_files()
    );
}

#[test]
fn exec_with_reserved_characters_is_quoted_per_the_desktop_entry_spec() {
    let home = temp_data_home();
    // Desktop Entry spec "The Exec key": a space forces double quotes; inside them `"` `$`
    // are backslash-escaped, then the string-value level doubles every backslash; `%` is `%%`.
    let exe = Path::new("/opt/my amps/50%/a\"b$c/rustortion");
    install(home.path(), exe, Path::new("/opt/my amps")).unwrap();

    let entry = fs::read_to_string(home.path().join(format!("applications/{ID}.desktop"))).unwrap();
    let lines: Vec<&str> = entry.lines().collect();
    assert!(
        lines.contains(&r#"Exec="/opt/my amps/50%%/a\\"b\\$c/rustortion""#),
        "{entry}"
    );
    assert!(lines.contains(&"Path=/opt/my amps"), "{entry}");
}

#[test]
fn data_home_follows_xdg_then_falls_back_to_local_share() {
    let os = |s: &str| Some(OsString::from(s));
    assert_eq!(
        data_home_from(os("/data/xdg"), os("/home/u")),
        Some(PathBuf::from("/data/xdg"))
    );
    assert_eq!(
        data_home_from(None, os("/home/u")),
        Some(PathBuf::from("/home/u/.local/share"))
    );
    // The XDG base-dir spec says empty or relative values are ignored.
    assert_eq!(
        data_home_from(os(""), os("/home/u")),
        Some(PathBuf::from("/home/u/.local/share"))
    );
    assert_eq!(
        data_home_from(os("rel/dir"), os("/home/u")),
        Some(PathBuf::from("/home/u/.local/share"))
    );
    assert_eq!(data_home_from(None, None), None);
    // HOME gets the same treatment: never resolve against the current directory.
    assert_eq!(data_home_from(None, os("")), None);
    assert_eq!(data_home_from(None, os("rel")), None);
    assert_eq!(data_home_from(os("rel/dir"), os("rel")), None);
}

fn plan_tools(data_home: &Path) -> Vec<&'static str> {
    refresh_plan(data_home)
        .into_iter()
        .map(|(tool, _)| tool)
        .collect()
}

#[test]
fn icon_cache_is_refreshed_only_if_it_already_exists() {
    let home = temp_data_home();
    install(
        home.path(),
        Path::new("/opt/r/rustortion"),
        Path::new("/opt/r"),
    )
    .unwrap();
    // A user hicolor dir normally has no cache; creating one would leave it stale for others.
    assert_eq!(
        plan_tools(home.path()),
        ["update-desktop-database", "kbuildsycoca6"]
    );

    let cache = home.path().join("icons/hicolor/icon-theme.cache");
    fs::write(&cache, b"cache").unwrap();
    let plan = refresh_plan(home.path());
    let (_, args) = plan
        .iter()
        .find(|(tool, _)| *tool == "gtk-update-icon-cache")
        .expect("an existing cache is kept fresh");
    assert_eq!(
        args.last().map(PathBuf::from),
        Some(home.path().join("icons/hicolor"))
    );
}

#[test]
fn placeholders_inside_substituted_values_are_left_alone() {
    let home = temp_data_home();
    install(
        home.path(),
        Path::new("/opt/@PATH@/rustortion"),
        Path::new("/opt/@EXEC@"),
    )
    .unwrap();
    let entry = fs::read_to_string(home.path().join(format!("applications/{ID}.desktop"))).unwrap();
    let lines: Vec<&str> = entry.lines().collect();
    assert!(lines.contains(&"Exec=/opt/@PATH@/rustortion"), "{entry}");
    assert!(lines.contains(&"Path=/opt/@EXEC@"), "{entry}");
}
