//! `render-scenes`: headless renders of the shared GUI (feature `render`).
//!
//! ```text
//! cargo run -p rustortion-ui --features render --bin render-scenes -- --all
//! cargo run -p rustortion-ui --features render --bin render-scenes -- <scene-id>…
//! cargo run -p rustortion-ui --features render --bin render-scenes -- --list
//! ```
//!
//! Writes `rustortion-ui/scenes/<id>/rustortion.png` (`--out-dir` moves the root). Each scene
//! is rendered twice and the buffers compared before anything is written. `--update-hashes`
//! also rewrites `<root>/HASHES` for the rendered ids. `--system-fonts` draws with the
//! machine's installed faces and needs `--out-dir`, so it can never overwrite a committed render.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use rustortion_ui::scenes::hashes::{self, PNG_NAME, default_scenes_dir, sha256_hex};
use rustortion_ui::scenes::render::{self, FontSet};
use rustortion_ui::scenes::{self, Scene};

const USAGE: &str = "usage: render-scenes [--out-dir <dir>] [--update-hashes] [--system-fonts] \
                     (--all | --list | <scene-id>…)";

#[derive(Debug, PartialEq, Eq)]
struct Args {
    out_dir: PathBuf,
    update_hashes: bool,
    fonts: FontSet,
    mode: Mode,
}

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    All,
    List,
    Help,
    /// Requested ids, de-duplicated, in first-occurrence order.
    Ids(Vec<String>),
}

fn parse_args(argv: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut out_dir = default_scenes_dir();
    let mut update_hashes = false;
    let mut fonts = FontSet::Embedded;
    let (mut all, mut list, mut help) = (false, false, false);
    let mut ids: Vec<String> = Vec::new();
    let mut argv = argv.into_iter();
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "--all" => all = true,
            "--list" => list = true,
            "--update-hashes" => update_hashes = true,
            "--system-fonts" => fonts = FontSet::System,
            "-h" | "--help" => help = true,
            "--out-dir" => {
                out_dir = argv
                    .next()
                    .map(PathBuf::from)
                    .ok_or_else(|| format!("--out-dir needs a path\n{USAGE}"))?;
            }
            s if s.starts_with('-') => return Err(format!("unknown option `{s}`\n{USAGE}")),
            s => {
                if !ids.iter().any(|known| known == s) {
                    ids.push(s.to_owned());
                }
            }
        }
    }
    let mode = if help {
        Mode::Help
    } else {
        match (all, list, ids.is_empty()) {
            (true, true, _) => {
                return Err(format!("--list cannot be combined with --all\n{USAGE}"));
            }
            (false, true, false) => {
                return Err(format!("--list cannot be combined with ids\n{USAGE}"));
            }
            (true, false, false) => {
                return Err(format!("--all cannot be combined with ids\n{USAGE}"));
            }
            (false, true, true) => Mode::List,
            // No ids means every scene.
            (_, false, true) => Mode::All,
            (false, false, false) => Mode::Ids(ids),
        }
    };
    let renders = matches!(mode, Mode::All | Mode::Ids(_));
    if renders && fonts == FontSet::System && out_dir == default_scenes_dir() {
        return Err(format!(
            "--system-fonts needs --out-dir: the committed renders use the embedded fonts\n{USAGE}"
        ));
    }
    if renders && fonts == FontSet::System && update_hashes {
        return Err(format!(
            "--system-fonts cannot be combined with --update-hashes\n{USAGE}"
        ));
    }
    Ok(Args {
        out_dir,
        update_hashes,
        fonts,
        mode,
    })
}

/// Renders one scene twice, checks the renders agree, writes the png; returns its sha256.
fn run_scene(scene: &Scene, out_dir: &Path, fonts: FontSet) -> Result<String, String> {
    let err = |e: render::Error| format!("{}: {e}", scene.id);
    let t0 = Instant::now();
    let first = render::render_with(scene, fonts).map_err(err)?;
    let t1 = Instant::now();
    let second = render::render_with(scene, fonts).map_err(err)?;
    let t2 = Instant::now();

    if first != second {
        let differing = first
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(second.rgba.as_chunks::<4>().0)
            .filter(|(a, b)| a != b)
            .count();
        return Err(format!(
            "{}: two in-process renders differ in {differing} pixel(s); refusing to write",
            scene.id
        ));
    }

    let png = render::encode_png(&first).map_err(err)?;
    let path = out_dir.join(scene.id).join(PNG_NAME);
    render::write_png(&path, &png).map_err(err)?;
    println!(
        "{id}  {w}x{h} @ {scale}  render #1 {ms1:.1} ms, #2 {ms2:.1} ms (identical)  -> {path}",
        id = scene.id,
        w = first.width,
        h = first.height,
        scale = scene.scale,
        ms1 = (t1 - t0).as_secs_f64() * 1e3,
        ms2 = (t2 - t1).as_secs_f64() * 1e3,
        path = path.display(),
    );
    Ok(sha256_hex(&png))
}

/// Merges `fresh` into `<out_dir>/HASHES`, dropping ids no scene has any more.
fn update_hashes(out_dir: &Path, fresh: BTreeMap<String, String>) -> Result<(), String> {
    let path = out_dir.join("HASHES");
    let mut merged = match fs::read_to_string(&path) {
        Ok(text) => hashes::parse(&text)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    merged.extend(fresh);
    let known: Vec<&str> = scenes::all().iter().map(|s| s.id).collect();
    merged.retain(|id, _| known.contains(&id.as_str()));
    fs::write(&path, hashes::format(&merged)).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("updated {}", path.display());
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };

    let selected: Vec<Scene> = match args.mode {
        Mode::Help => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Mode::List => {
            for s in scenes::all() {
                println!("{}  {}x{} @ {}", s.id, s.size.width, s.size.height, s.scale);
            }
            return ExitCode::SUCCESS;
        }
        Mode::All => scenes::all(),
        Mode::Ids(ids) => {
            let mut selected = Vec::with_capacity(ids.len());
            for id in &ids {
                let Some(scene) = scenes::by_id(id) else {
                    let known: Vec<&str> = scenes::all().iter().map(|s| s.id).collect();
                    eprintln!(
                        "render-scenes: unknown scene id `{id}`; known: {}",
                        known.join(", ")
                    );
                    return ExitCode::from(1);
                };
                selected.push(scene);
            }
            selected
        }
    };

    let mut failed = false;
    let mut fresh = BTreeMap::new();
    for scene in &selected {
        match run_scene(scene, &args.out_dir, args.fonts) {
            Ok(hash) => {
                fresh.insert(scene.id.to_owned(), hash);
            }
            Err(msg) => {
                eprintln!("render-scenes: {msg}");
                failed = true;
            }
        }
    }
    if args.update_hashes
        && !failed
        && let Err(msg) = update_hashes(&args.out_dir, fresh)
    {
        eprintln!("render-scenes: {msg}");
        failed = true;
    }
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        parse_args(args.iter().map(|s| (*s).to_owned()))
    }

    fn mode(args: &[&str]) -> Mode {
        parse(args).expect("valid args").mode
    }

    #[test]
    fn no_arguments_means_all_into_the_committed_dir() {
        assert_eq!(mode(&[]), Mode::All);
        assert_eq!(mode(&["--all"]), Mode::All);
        let a = parse(&[]).expect("ok");
        assert_eq!(a.out_dir, default_scenes_dir());
        assert!(a.out_dir.ends_with("rustortion-ui/scenes"));
        assert_eq!(a.fonts, FontSet::Embedded);
        assert!(!a.update_hashes);
    }

    #[test]
    fn ids_are_deduplicated_in_first_occurrence_order() {
        assert_eq!(
            mode(&["b", "a", "b", "c"]),
            Mode::Ids(vec!["b".into(), "a".into(), "c".into()])
        );
    }

    #[test]
    fn conflicting_modes_are_rejected_with_usage() {
        for args in [
            &["--list", "x"][..],
            &["--list", "--all"],
            &["--all", "x"],
            &["--bogus"],
            &["--out-dir"],
        ] {
            let err = parse(args).expect_err("must be rejected");
            assert!(err.ends_with(USAGE), "{args:?}: {err}");
        }
        assert_eq!(mode(&["--list"]), Mode::List);
        assert_eq!(mode(&["-h", "--list", "x"]), Mode::Help);
    }

    #[test]
    fn system_fonts_need_an_out_dir_and_no_hash_update() {
        let err = parse(&["--system-fonts", "--all"]).expect_err("no out dir");
        assert!(err.contains("needs --out-dir"), "{err}");
        let err = parse(&["--system-fonts", "--out-dir", "o", "--update-hashes"])
            .expect_err("hash update");
        assert!(err.contains("--update-hashes"), "{err}");
        let a = parse(&["--system-fonts", "--out-dir", "o", "x"]).expect("ok");
        assert_eq!(
            (a.fonts, a.out_dir, a.mode),
            (
                FontSet::System,
                PathBuf::from("o"),
                Mode::Ids(vec!["x".into()])
            )
        );
        assert_eq!(mode(&["--system-fonts", "--list"]), Mode::List);
    }
}
