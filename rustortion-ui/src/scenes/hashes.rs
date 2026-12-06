//! `scenes/HASHES`: one `<sha256>  <scene-id>` line per committed render (`sha256sum` format;
//! `#` comments and blank lines skipped).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// File name of every scene render under `<scenes dir>/<id>/`.
pub const PNG_NAME: &str = "rustortion.png";

const HEADER: &str = "# sha256 of every committed scene render (rustortion-ui/scenes/<id>/rustortion.png).\n\
                      # Regenerate: cargo run -p rustortion-ui --features render --bin render-scenes -- --all --update-hashes\n";

/// `<workspace>/rustortion-ui/scenes`, fixed at compile time.
pub fn default_scenes_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("scenes")
}

/// `<workspace>/target/scene-check`: where a failing HASHES check keeps its fresh renders.
pub fn check_dir() -> PathBuf {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    crate_dir
        .parent()
        .unwrap_or(crate_dir)
        .join("target/scene-check")
}

/// Replaces `out` with `<out>/<id>/rustortion.png` for every `(id, png)`.
pub fn write_renders(out: &Path, renders: &[(&str, Vec<u8>)]) -> std::io::Result<()> {
    match std::fs::remove_dir_all(out) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    for (id, png) in renders {
        let dir = out.join(id);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(PNG_NAME), png)?;
    }
    Ok(())
}

/// Lowercase hex sha256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Parses a `HASHES` file into id → hash. Rejects malformed lines and repeated ids.
pub fn parse(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || format!("HASHES line {}: bad line `{line}`", n + 1);
        let (hash, id) = line.split_once("  ").ok_or_else(bad)?;
        let hex_ok = hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !hex_ok || id.is_empty() || id.contains(char::is_whitespace) {
            return Err(bad());
        }
        if out.insert(id.to_owned(), hash.to_owned()).is_some() {
            return Err(format!("HASHES line {}: duplicate scene id `{id}`", n + 1));
        }
    }
    Ok(out)
}

/// Formats id → hash as a `HASHES` file, sorted by id, with the header comment.
pub fn format(hashes: &BTreeMap<String, String>) -> String {
    let mut out = String::from(HEADER);
    for (id, hash) in hashes {
        out.push_str(hash);
        out.push_str("  ");
        out.push_str(id);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;

    use super::*;
    use crate::scenes::{all, render};

    #[test]
    fn sha256_matches_the_standard_test_vector() {
        // FIPS 180-2 appendix B.1.
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn parse_reads_sha256sum_lines_and_skips_comments() {
        let h = "a".repeat(64);
        let text = format!("# c\n\n{h}  plugin-amp-900x700\n");
        let parsed = parse(&text).expect("parse");
        assert_eq!(parsed.get("plugin-amp-900x700"), Some(&h));
        assert_eq!(parse(&format(&parsed)).expect("round trip"), parsed);
    }

    #[test]
    fn parse_rejects_bad_hashes_single_spaces_and_duplicates() {
        let h = "b".repeat(64);
        for bad in [
            format!("{}  x\n", "B".repeat(64)),
            format!("{}  x\n", "b".repeat(63)),
            format!("{h} x\n"),
            format!("{h}  x y\n"),
        ] {
            assert!(parse(&bad).is_err(), "{bad:?} accepted");
        }
        let dup = parse(&format!("{h}  x\n{h}  x\n")).expect_err("duplicate");
        assert!(dup.contains("duplicate"), "{dup}");
    }

    #[test]
    fn write_renders_replaces_the_output_dir() {
        let out = check_dir().with_file_name("scene-check-selftest");
        let stale = out.join("gone").join(PNG_NAME);
        fs::create_dir_all(stale.parent().expect("parent")).expect("mkdir");
        fs::write(&stale, b"old").expect("write");

        write_renders(&out, &[("a-1x1", vec![1, 2]), ("b-1x1", vec![3])]).expect("write_renders");
        assert_eq!(
            fs::read(out.join("a-1x1").join(PNG_NAME)).ok(),
            Some(vec![1, 2])
        );
        assert_eq!(
            fs::read(out.join("b-1x1").join(PNG_NAME)).ok(),
            Some(vec![3])
        );
        assert!(!stale.exists(), "stale render kept");
        fs::remove_dir_all(&out).expect("cleanup");
    }

    /// The CI gate: every scene has a HASHES line, and both a fresh render and the
    /// committed png hash to it. On failure the fresh renders go to `check_dir()`.
    #[test]
    fn committed_scenes_match_hashes() {
        let dir = default_scenes_dir();
        let text = fs::read_to_string(dir.join("HASHES")).expect("scenes/HASHES");
        let want = parse(&text).expect("valid HASHES");

        let ids: BTreeSet<&str> = all().iter().map(|s| s.id).collect();
        let hashed: BTreeSet<&str> = want.keys().map(String::as_str).collect();
        assert_eq!(hashed, ids, "HASHES and the scene list disagree");

        let out = check_dir();
        let mut problems = Vec::new();
        let mut renders = Vec::new();
        for scene in all() {
            let png = render::render(&scene)
                .and_then(|r| render::encode_png(&r))
                .expect("render");
            let rendered = sha256_hex(&png);
            let committed = fs::read(dir.join(scene.id).join(PNG_NAME))
                .map_or_else(|e| format!("unreadable ({e})"), |b| sha256_hex(&b));
            let expected = &want[scene.id];
            let fresh = out.join(scene.id).join(PNG_NAME);
            if &rendered != expected {
                problems.push(format!(
                    "{}: rendered {rendered} != HASHES {expected} (fresh render: {})",
                    scene.id,
                    fresh.display()
                ));
            }
            if &committed != expected {
                problems.push(format!(
                    "{}: committed {committed} != HASHES {expected}",
                    scene.id
                ));
            }
            renders.push((scene.id, png));
        }
        if !problems.is_empty() {
            let kept = write_renders(&out, &renders).map_or_else(
                |e| format!("could not keep fresh renders in {}: {e}", out.display()),
                |()| format!("fresh renders of every scene in {}", out.display()),
            );
            problems.push(kept);
        }
        assert!(
            problems.is_empty(),
            "scene renders changed; if intended, run render-scenes --all --update-hashes:\n{}",
            problems.join("\n")
        );
    }
}
