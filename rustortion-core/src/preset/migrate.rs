//! One-time copy of presets from old `./presets`-style folders into the user folder.
//! Sources are only ever read; the caller persists [`MigrationReport::sources_read`].

use super::Preset;
use super::factory::load_factory_presets;
use super::manager::{Manager, SaveError, SaveMode, parse_preset, stable_hash};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// What one [`migrate`] pass did. Skips and failures name the source file.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    /// `(name in the source file, name it was saved under)`.
    pub imported: Vec<(String, String)>,
    /// Untouched shipped presets: equal to the current factory one, or a past shipped file.
    pub skipped_shipped: Vec<PathBuf>,
    /// Already in the user folder with the same content (ignoring `name`).
    pub skipped_identical: Vec<PathBuf>,
    /// Files that could not be read or parsed; left where they are.
    pub unreadable: Vec<PathBuf>,
    /// Files that parsed but could not be written into the user folder, with the error.
    /// A source with any entry here is left out of `sources_read`, so the next pass retries it.
    pub failed: Vec<(PathBuf, String)>,
    /// Canonical paths of the sources that existed and were read in full.
    pub sources_read: Vec<PathBuf>,
}

/// Candidate source folders, in order: `configured` (relative to `cwd`), `cwd/presets`,
/// `exe_dir/presets`. Pure: no filesystem access; duplicates are dropped lexically.
pub fn default_sources(
    cwd: &Path,
    exe_dir: Option<&Path>,
    configured: Option<&Path>,
) -> Vec<PathBuf> {
    let candidates = [
        configured
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(|dir| cwd.join(dir)),
        Some(cwd.join("presets")),
        exe_dir.map(|dir| dir.join("presets")),
    ];
    let mut sources: Vec<PathBuf> = Vec::new();
    // Rebuilding from components drops interior `.` and trailing `/`.
    for path in candidates
        .into_iter()
        .flatten()
        .map(|p| p.components().collect::<PathBuf>())
    {
        if !sources.contains(&path) {
            sources.push(path);
        }
    }
    sources
}

/// Copy every personal preset in `sources` into `user_dir`, never touching a source.
/// Sources that are missing, equal to `user_dir`, or in `already_imported` are skipped.
pub fn migrate(
    sources: &[PathBuf],
    user_dir: &Path,
    already_imported: &[PathBuf],
) -> MigrationReport {
    let mut report = MigrationReport::default();
    let user_canonical = fs::canonicalize(user_dir).ok();
    let done: Vec<PathBuf> = already_imported
        .iter()
        .map(|path| fs::canonicalize(path).unwrap_or_else(|_| path.clone()))
        .collect();
    let factory: HashMap<String, serde_json::Value> = load_factory_presets()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|preset| Some((preset.name.clone(), serde_json::to_value(&preset).ok()?)))
        .collect();
    let mut pass = Pass {
        user_dir,
        manager: None,
        factory,
        report: &mut report,
    };
    let mut visited: Vec<PathBuf> = Vec::new();

    for source in sources {
        // A missing source (or a file) is not an error and is never created.
        let Ok(canonical) = fs::canonicalize(source) else {
            continue;
        };
        if !canonical.is_dir()
            || user_canonical.as_ref() == Some(&canonical)
            || done.contains(&canonical)
            || visited.contains(&canonical)
        {
            continue;
        }
        visited.push(canonical.clone());
        if pass.read_source(&canonical) {
            pass.report.sources_read.push(canonical);
        }
    }
    report
}

struct Pass<'a> {
    user_dir: &'a Path,
    /// Opened on first need, so a pass with nothing to import creates no folder.
    manager: Option<Manager>,
    factory: HashMap<String, serde_json::Value>,
    report: &'a mut MigrationReport,
}

/// The suffix chain is unbounded in principle; a thousand copies of one name is not a real folder.
const MAX_IMPORTED_SUFFIX: usize = 1000;

impl Pass<'_> {
    /// Handle every `*.json` in `dir` in filename byte order. False if the source must be retried.
    fn read_source(&mut self, dir: &Path) -> bool {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => {
                self.report.failed.push((dir.to_path_buf(), e.to_string()));
                return false;
            }
        };
        let mut names: Vec<OsString> = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    self.report.failed.push((dir.to_path_buf(), e.to_string()));
                    return false;
                }
            };
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("json") && !path.is_dir() {
                names.push(entry.file_name());
            }
        }
        names.sort();

        let mut complete = true;
        for name in names {
            let path = dir.join(name);
            if let Err(e) = self.handle_file(&path) {
                self.report.failed.push((path, e));
                complete = false;
            }
        }
        complete
    }

    fn handle_file(&mut self, path: &Path) -> Result<(), String> {
        let Some((preset, bytes)) = fs::read(path)
            .ok()
            .and_then(|bytes| parse_preset(&bytes).ok().map(|preset| (preset, bytes)))
        else {
            self.report.unreadable.push(path.to_path_buf());
            return Ok(());
        };

        let value = serde_json::to_value(&preset).map_err(|e| e.to_string())?;
        if PAST_SHIPPED_HASHES.contains(&stable_hash(&bytes))
            || self.factory.get(&preset.name) == Some(&value)
        {
            self.report.skipped_shipped.push(path.to_path_buf());
            return Ok(());
        }
        self.import(path, preset)
    }

    /// Save under the preset's own name, or the first free `"X (imported N)"` when the
    /// name holds different content. Any existing copy with equal content means skip.
    fn import(&mut self, path: &Path, preset: Preset) -> Result<(), String> {
        let manager = match &mut self.manager {
            Some(manager) => manager,
            empty => empty.insert(Manager::new(self.user_dir).map_err(|e| format!("{e:#}"))?),
        };
        let base = preset.name.clone();
        let content = without_name(&preset);

        let copies_of_base = |manager: &Manager| -> bool {
            manager
                .get_presets()
                .iter()
                .filter(|p| p.name == base || is_imported_copy(&p.name, &base))
                .any(|p| without_name(p) == content)
        };
        if copies_of_base(manager) {
            self.report.skipped_identical.push(path.to_path_buf());
            return Ok(());
        }

        let candidates = std::iter::once(base.clone())
            .chain(std::iter::once(format!("{base} (imported)")))
            .chain((2..=MAX_IMPORTED_SUFFIX).map(|n| format!("{base} (imported {n})")));
        for name in candidates {
            if manager.preset_exists(&name) {
                continue;
            }
            let renamed = Preset {
                name: name.clone(),
                ..preset.clone()
            };
            match manager.save_preset(&renamed, SaveMode::New) {
                Ok(()) => {
                    self.report.imported.push((base, name));
                    return Ok(());
                }
                // Another writer took the name since our scan; the save rescanned.
                Err(SaveError::NameTaken) => {
                    if copies_of_base(manager) {
                        self.report.skipped_identical.push(path.to_path_buf());
                        return Ok(());
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Err(format!("every \"{base} (imported N)\" name is taken"))
    }
}

/// `"X (imported)"` or `"X (imported N)"` for `base` X.
fn is_imported_copy(name: &str, base: &str) -> bool {
    let Some(rest) = name
        .strip_prefix(base)
        .and_then(|rest| rest.strip_prefix(" (imported"))
        .and_then(|rest| rest.strip_suffix(')'))
    else {
        return false;
    };
    rest.is_empty()
        || rest
            .strip_prefix(' ')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The normalised preset as JSON with `name` removed.
fn without_name(preset: &Preset) -> Option<serde_json::Value> {
    let mut value = serde_json::to_value(preset).ok()?;
    value.as_object_mut()?.remove("name");
    Some(value)
}

/// FNV-1a ([`stable_hash`]) of the raw bytes of every `presets/*.json` blob of a shipped
/// name in release history (main and tags). Append when a factory preset changes; keep it sorted.
/// Regenerate from the repo root (output gains `_` grouping by hand):
///
/// ```text
/// git rev-list origin/main --tags -- presets/ | while read -r c; do git ls-tree "$c" -- presets/; done |
///   grep -E 'presets/(Bitey|Clean|Clean_Eb|Clean_Overdrive|Crunch|Djent|Djent_Eb|Funky_Bass|High_Gain|NAM_Starter|Petrucci|Sabbath)\.json$' |
///   awk '{print $3}' | sort -u | while read -r b; do git cat-file blob "$b" |
///   python3 -c 'import sys,functools as f;print("0x%016x"%f.reduce(lambda h,b:((h^b)*0x100000001b3)%2**64,sys.stdin.buffer.read(),0xcbf29ce484222325))'; done | sort
/// ```
pub(crate) const PAST_SHIPPED_HASHES: &[u64] = &[
    0x062b_656c_837b_d2de,
    0x0f28_af70_b715_af92,
    0x0fe4_ee66_9117_794e,
    0x1996_09f8_08de_7583,
    0x1a53_0a0b_431f_cb07,
    0x1b88_e1c7_a0d7_e465,
    0x1d58_3d91_f1eb_cfd4,
    0x1d5e_6db5_db96_68ad,
    0x2114_2bd3_4d0c_4baa,
    0x22aa_bd0b_0071_aedd,
    0x2534_559c_e999_dc3d,
    0x27b0_ac5d_16d1_b573,
    0x2b23_39d4_42c8_4405,
    0x2eb8_9c42_6199_2b60,
    0x302c_e2ba_c9e8_f820,
    0x36d5_65d2_67d5_d3dd,
    0x3a10_79fa_41a0_a931,
    0x40f8_b538_30aa_b3ca,
    0x457d_5de5_dee9_b427,
    0x4646_87d7_b30c_a11f,
    0x4b25_2e86_6fcc_89c6,
    0x5984_d835_68a4_7793,
    0x5a45_c701_b4ef_b328,
    0x5ba3_7107_4276_6c1c,
    0x5e1a_c87a_1ca6_75a7,
    0x60f2_a67c_3e7a_65c5,
    0x6ac6_f51c_a2fb_c285,
    0x6c09_0103_2518_6a82,
    0x6ea8_5f69_b052_4be4,
    0x6fbf_6ecf_4fb2_d151,
    0x7335_ecf1_7b6c_0acf,
    0x74d0_5e76_5a11_78e6,
    0x7b57_74c9_12cd_ab4f,
    0x7bbc_bd4d_9b2b_2d0a,
    0x7d23_1e9a_a01f_f956,
    0x8583_a1a1_f3b4_b68e,
    0x8f2b_8c34_a861_3f7f,
    0x9171_794b_b4d0_6671,
    0x9348_c95d_9901_4c10,
    0x99a6_fe20_5494_4f7c,
    0x9b55_94e6_0c55_f0c8,
    0x9c2f_b130_a421_766d,
    0xa0fc_5035_a12e_0266,
    0xa44c_2ac2_6a59_7457,
    0xb0a2_cf49_a8a6_3e7e,
    0xb9e5_28f9_1a7f_29ee,
    0xbc62_302c_471d_7057,
    0xc491_7632_0b07_6e8a,
    0xc9e0_2720_5185_e572,
    0xcc23_7aca_0970_c4b9,
    0xd03a_8f45_4201_90b5,
    0xd28e_78c7_f5c9_4c93,
    0xd3d1_ca03_8e18_72db,
    0xd44d_697c_e5b6_ebdc,
    0xd7c3_7d82_5f21_64b1,
    0xd85a_405b_8b70_f33f,
    0xda8a_7030_9eb4_79c7,
    0xdccc_b9d2_cdca_b564,
    0xde79_6dde_b4d1_99f1,
    0xe07f_bfce_4988_de14,
    0xe287_3920_060d_881d,
    0xe2a7_453f_2440_cded,
    0xe697_7c80_322d_e8ac,
    0xeaa2_5ece_231a_2f5f,
    0xf58c_6edc_4fe6_a5dc,
    0xf738_fe01_4110_162f,
    0xfb51_3f93_ab47_4024,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::FACTORY_MANIFEST;
    use std::collections::BTreeMap;
    use std::time::{Duration, SystemTime};

    fn factory_json(stem: &str) -> &'static str {
        FACTORY_MANIFEST
            .iter()
            .find(|file| file.stem == stem)
            .unwrap()
            .json
    }

    fn preset_json(name: &str, pitch: i32) -> String {
        serde_json::to_string_pretty(&Preset {
            name: name.to_owned(),
            pitch_shift_semitones: pitch,
            ..Preset::default()
        })
        .unwrap()
    }

    fn write(dir: &Path, file: &str, contents: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(file), contents).unwrap();
    }

    /// Seed the user folder through the real save path.
    fn seed_user(dir: &Path, name: &str, pitch: i32) {
        let preset: Preset = serde_json::from_str(&preset_json(name, pitch)).unwrap();
        Manager::new(dir)
            .unwrap()
            .save_preset(&preset, SaveMode::New)
            .unwrap();
    }

    fn canon(path: &Path) -> PathBuf {
        fs::canonicalize(path).unwrap()
    }

    /// Every file in `dir`: name → bytes.
    fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        let Ok(entries) = fs::read_dir(dir) else {
            return BTreeMap::new();
        };
        entries
            .map(|e| e.unwrap())
            .map(|e| {
                (
                    e.file_name().into_string().unwrap(),
                    fs::read(e.path()).unwrap(),
                )
            })
            .collect()
    }

    /// Preset name → pitch, for every preset in `dir`.
    fn presets(dir: &Path) -> BTreeMap<String, i32> {
        files(dir)
            .values()
            .map(|bytes| parse_preset(bytes).unwrap())
            .map(|p| (p.name, p.pitch_shift_semitones))
            .collect()
    }

    fn pitches(entries: &[(&str, i32)]) -> BTreeMap<String, i32> {
        entries.iter().map(|&(n, p)| (n.to_owned(), p)).collect()
    }

    fn imported(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|&(a, b)| (a.to_owned(), b.to_owned()))
            .collect()
    }

    #[test]
    fn migration_copies_personal_presets_and_skips_shipped_copies() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, user) = (tmp.path().join("presets"), tmp.path().join("user"));
        write(&src, "Crunch.json", factory_json("Crunch"));
        write(&src, "High_Gain.json", factory_json("High_Gain"));
        write(&src, "My_Tone.json", &preset_json("My Tone", 3));

        let report = migrate(std::slice::from_ref(&src), &user, &[]);

        assert_eq!(report.imported, imported(&[("My Tone", "My Tone")]));
        let s = canon(&src);
        assert_eq!(
            report.skipped_shipped,
            vec![s.join("Crunch.json"), s.join("High_Gain.json")]
        );
        assert_eq!(report.sources_read, vec![s]);
        assert!(report.unreadable.is_empty() && report.failed.is_empty());
        assert_eq!(presets(&user), pitches(&[("My Tone", 3)]));
    }

    type Snapshot = BTreeMap<PathBuf, (Option<Vec<u8>>, SystemTime)>;

    /// Bytes and mtime of every entry under `root`, root included.
    fn snapshot(root: &Path) -> Snapshot {
        let mut out = Snapshot::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(path) = stack.pop() {
            let meta = fs::symlink_metadata(&path).unwrap();
            let bytes = if meta.is_dir() {
                stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                None
            } else {
                Some(fs::read(&path).unwrap())
            };
            out.insert(path, (bytes, meta.modified().unwrap()));
        }
        out
    }

    fn age(path: &Path, by: Duration) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - by).unwrap();
    }

    #[test]
    fn migration_never_modifies_the_source() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, user) = (tmp.path().join("presets"), tmp.path().join("user"));
        seed_user(&user, "Lead", 9);
        write(&src, "Crunch.json", factory_json("Crunch"));
        write(&src, "Lead.json", &preset_json("Lead", 1));
        write(&src, "Mine.json", &preset_json("Mine", 2));
        write(&src, "broken.json", "{ not json");
        write(&src, "notes.txt", "keep me");
        write(&src.join("sub"), "Nested.json", &preset_json("Nested", 4));
        // Manager's scan would delete a stale temp like this one; the source must keep it.
        write(&src, ".Old.123.4.tmp", "half-written");
        for file in [
            "Crunch.json",
            "Lead.json",
            "Mine.json",
            "broken.json",
            ".Old.123.4.tmp",
        ] {
            age(&src.join(file), Duration::from_hours(2));
        }
        let before = snapshot(&src);

        let report = migrate(std::slice::from_ref(&src), &user, &[]);
        migrate(std::slice::from_ref(&src), &user, &[]);

        assert_eq!(snapshot(&src), before);
        assert_eq!(
            report.imported,
            imported(&[("Lead", "Lead (imported)"), ("Mine", "Mine")])
        );
        assert_eq!(report.unreadable, vec![canon(&src).join("broken.json")]);
    }

    #[test]
    fn migration_is_idempotent_after_partial_run() {
        let tmp = tempfile::tempdir().unwrap();
        let mut crunch: serde_json::Value = serde_json::from_str(factory_json("Crunch")).unwrap();
        crunch["pitch_shift_semitones"] = 5.into();
        let source_files = [
            ("a_Lead.json", preset_json("Lead", 1)),
            ("b_Lead.json", preset_json("Lead", 2)),
            (
                "c_Crunch.json",
                serde_json::to_string_pretty(&crunch).unwrap(),
            ),
            ("d_Pad.json", preset_json("Pad", 3)),
            ("e_Lead.json", preset_json("Lead", 4)),
        ];
        let full = tmp.path().join("full");
        for (file, json) in &source_files {
            write(&full, file, json);
        }

        let reference = tmp.path().join("reference");
        seed_user(&reference, "Lead", 9);
        migrate(std::slice::from_ref(&full), &reference, &[]);
        let end_state = files(&reference);
        assert_eq!(
            presets(&reference),
            pitches(&[
                ("Crunch", 5),
                ("Lead", 9),
                ("Lead (imported)", 1),
                ("Lead (imported 2)", 2),
                ("Lead (imported 3)", 4),
                ("Pad", 3),
            ])
        );

        // A run killed after k files has handled exactly the first k in byte order.
        for k in 0..=source_files.len() {
            let partial = tmp.path().join(format!("partial{k}"));
            fs::create_dir_all(&partial).unwrap();
            for (file, json) in &source_files[..k] {
                write(&partial, file, json);
            }
            let user = tmp.path().join(format!("user{k}"));
            seed_user(&user, "Lead", 9);
            migrate(&[partial], &user, &[]);

            let rerun = migrate(std::slice::from_ref(&full), &user, &[]);

            assert_eq!(files(&user), end_state, "killed after {k} files");
            assert_eq!(rerun.imported.len(), source_files.len() - k, "k = {k}");
            assert_eq!(rerun.skipped_identical.len(), k, "k = {k}");
        }

        let again = migrate(std::slice::from_ref(&full), &reference, &[]);
        assert!(again.imported.is_empty(), "{again:?}");
        assert_eq!(files(&reference), end_state);
    }

    #[test]
    fn edited_shipped_preset_imports_under_its_name() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, user) = (tmp.path().join("presets"), tmp.path().join("user"));
        let mut crunch: serde_json::Value = serde_json::from_str(factory_json("Crunch")).unwrap();
        crunch["pitch_shift_semitones"] = (-2).into();
        write(
            &src,
            "Crunch.json",
            &serde_json::to_string_pretty(&crunch).unwrap(),
        );

        let report = migrate(&[src], &user, &[]);

        assert_eq!(report.imported, imported(&[("Crunch", "Crunch")]));
        assert!(report.skipped_shipped.is_empty());
        assert_eq!(presets(&user), pitches(&[("Crunch", -2)]));
    }

    #[test]
    fn untouched_shipped_preset_without_new_keys_is_skipped() {
        let raw: serde_json::Value = serde_json::from_str(factory_json("Bitey")).unwrap();
        assert!(
            raw.get("ir_level").is_none(),
            "Bitey ships without ir_level"
        );
        // Reformatted bytes, and an `Update` with no edit (which writes `ir_level`).
        let compact = serde_json::to_string(&raw).unwrap();
        let resaved =
            serde_json::to_string_pretty(&parse_preset(factory_json("Bitey").as_bytes()).unwrap())
                .unwrap();
        assert!(resaved.contains("\"ir_level\""));

        for (label, bytes) in [("compact", compact), ("resaved", resaved)] {
            assert!(
                !PAST_SHIPPED_HASHES.contains(&stable_hash(bytes.as_bytes())),
                "{label} must be caught by normalising, not by the table"
            );
            let tmp = tempfile::tempdir().unwrap();
            let (src, user) = (tmp.path().join("presets"), tmp.path().join("user"));
            write(&src, "Bitey.json", &bytes);

            let report = migrate(std::slice::from_ref(&src), &user, &[]);

            assert!(report.imported.is_empty(), "{label}: {report:?}");
            assert_eq!(report.skipped_shipped, vec![canon(&src).join("Bitey.json")]);
            assert!(presets(&user).is_empty(), "{label}");
        }
    }

    /// `presets/Clean.json` as shipped in v0.1.0: blob ca396b31, byte for byte
    /// (no trailing newline, the old `Filter` stage).
    const CLEAN_V0_1_0: &str = r#"{
  "name": "Clean",
  "description": null,
  "author": null,
  "stages": [
    {
      "Filter": {
        "filter_type": "Highpass",
        "cutoff_hz": 80.0,
        "resonance": 0.0
      }
    },
    {
      "Compressor": {
        "attack_ms": 1.0,
        "release_ms": 100.0,
        "threshold_db": -20.0,
        "ratio": 4.0,
        "makeup_db": 3.9000003
      }
    },
    {
      "Preamp": {
        "gain": 2.0,
        "bias": 0.0,
        "clipper_type": "Soft"
      }
    },
    {
      "ToneStack": {
        "model": "British",
        "bass": 0.6,
        "mid": 0.65000004,
        "treble": 0.7,
        "presence": 0.4
      }
    },
    {
      "Level": {
        "gain": 2.0
      }
    }
  ]
}"#;

    #[test]
    fn stale_shipped_copy_from_an_old_release_is_skipped() {
        // FNV-1a of the blob, computed outside Rust by the table's regeneration command.
        assert_eq!(stable_hash(CLEAN_V0_1_0.as_bytes()), 0x9b55_94e6_0c55_f0c8);
        let old = serde_json::to_value(parse_preset(CLEAN_V0_1_0.as_bytes()).unwrap()).unwrap();
        let current =
            serde_json::to_value(parse_preset(factory_json("Clean").as_bytes()).unwrap()).unwrap();
        assert_ne!(old, current, "only the table can recognise this copy");

        let tmp = tempfile::tempdir().unwrap();
        let (src, user) = (tmp.path().join("presets"), tmp.path().join("user"));
        write(&src, "Clean.json", CLEAN_V0_1_0);

        let report = migrate(std::slice::from_ref(&src), &user, &[]);

        assert!(report.imported.is_empty(), "{report:?}");
        assert_eq!(report.skipped_shipped, vec![canon(&src).join("Clean.json")]);
    }

    #[test]
    fn differing_existing_user_preset_imports_as_imported() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, user) = (tmp.path().join("presets"), tmp.path().join("user"));
        seed_user(&user, "Lead", 9);
        seed_user(&user, "Pad", 3);
        write(&src, "Lead.json", &preset_json("Lead", 1));
        // Same content as the user's Pad, in another file and format: nothing to import.
        let pad: serde_json::Value = serde_json::from_str(&preset_json("Pad", 3)).unwrap();
        write(&src, "old_pad.json", &serde_json::to_string(&pad).unwrap());

        let report = migrate(std::slice::from_ref(&src), &user, &[]);

        assert_eq!(report.imported, imported(&[("Lead", "Lead (imported)")]));
        assert_eq!(
            report.skipped_identical,
            vec![canon(&src).join("old_pad.json")]
        );
        assert_eq!(
            presets(&user),
            pitches(&[("Lead", 9), ("Lead (imported)", 1), ("Pad", 3)])
        );
    }

    #[test]
    fn imported_suffix_numbers_when_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, user) = (tmp.path().join("presets"), tmp.path().join("user"));
        seed_user(&user, "Lead", 9);
        seed_user(&user, "Lead (imported)", 8);
        write(&src, "Lead.json", &preset_json("Lead", 1));

        let report = migrate(std::slice::from_ref(&src), &user, &[]);
        assert_eq!(report.imported, imported(&[("Lead", "Lead (imported 2)")]));

        // With "(imported)" free again, a rerun still finds its copy at "(imported 2)".
        Manager::new(&user)
            .unwrap()
            .delete_preset("Lead (imported)")
            .unwrap();
        let rerun = migrate(std::slice::from_ref(&src), &user, &[]);

        assert!(rerun.imported.is_empty(), "{rerun:?}");
        assert_eq!(rerun.skipped_identical, vec![canon(&src).join("Lead.json")]);
        assert_eq!(
            presets(&user),
            pitches(&[("Lead", 9), ("Lead (imported 2)", 1)])
        );
    }

    #[test]
    fn duplicate_names_in_source_are_deterministic() {
        let tmp = tempfile::tempdir().unwrap();
        let mut results = Vec::new();
        // The same two files, created in opposite orders.
        for (run, order) in [["a.json", "z.json"], ["z.json", "a.json"]]
            .iter()
            .enumerate()
        {
            let (src, user) = (
                tmp.path().join(format!("src{run}")),
                tmp.path().join(format!("user{run}")),
            );
            for file in order {
                let pitch = if *file == "a.json" { 1 } else { 2 };
                write(&src, file, &preset_json("X", pitch));
            }
            let report = migrate(&[src], &user, &[]);
            assert_eq!(
                report.imported,
                imported(&[("X", "X"), ("X", "X (imported)")])
            );
            results.push(files(&user));
        }
        assert_eq!(results[0], results[1]);
        assert_eq!(
            presets(&tmp.path().join("user0")),
            pitches(&[("X", 1), ("X (imported)", 2)])
        );
    }

    #[test]
    fn failed_write_leaves_source_out_of_sources_read() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, user) = (tmp.path().join("presets"), tmp.path().join("user"));
        write(&src, "Crunch.json", factory_json("Crunch"));
        write(&src, "Mine.json", &preset_json("Mine", 2));
        // A regular file where the user folder should be: Manager::new cannot open it.
        fs::write(&user, "not a folder").unwrap();
        let before = snapshot(&src);

        let report = migrate(std::slice::from_ref(&src), &user, &[]);

        let failed: Vec<&PathBuf> = report.failed.iter().map(|(path, _)| path).collect();
        assert_eq!(failed, vec![&canon(&src).join("Mine.json")], "{report:?}");
        assert!(report.sources_read.is_empty(), "{report:?}");
        assert!(report.imported.is_empty());
        assert_eq!(snapshot(&src), before);

        // Once the user folder can be created, the next pass imports and records the source.
        fs::remove_file(&user).unwrap();
        let retry = migrate(std::slice::from_ref(&src), &user, &report.sources_read);
        assert_eq!(retry.imported, imported(&[("Mine", "Mine")]));
        assert_eq!(retry.sources_read, vec![canon(&src)]);
    }

    #[test]
    fn migration_from_missing_source_reads_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, user) = (tmp.path().join("presets"), tmp.path().join("user"));

        let report = migrate(std::slice::from_ref(&src), &user, &[]);

        assert_eq!(report, MigrationReport::default());
        assert!(!src.exists(), "the source must never be created");
        assert!(!user.exists(), "nothing to import, nothing created");
    }

    #[test]
    fn source_equal_to_user_dir_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join("user");
        seed_user(&user, "Lead", 9);
        let before = files(&user);
        let spelled_differently = user.join("..").join("user").join(".");

        let report = migrate(&[spelled_differently], &user, &[]);

        assert_eq!(report, MigrationReport::default());
        assert_eq!(files(&user), before);
    }

    #[test]
    fn already_imported_source_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, user) = (tmp.path().join("presets"), tmp.path().join("user"));
        write(&src, "Mine.json", &preset_json("Mine", 2));
        let first = migrate(std::slice::from_ref(&src), &user, &[]);
        assert_eq!(first.sources_read, vec![canon(&src)]);
        fs::remove_dir_all(&user).unwrap();

        let again = migrate(&[src.join(".")], &user, &first.sources_read);

        assert_eq!(again, MigrationReport::default());
        assert!(!user.exists());
    }

    #[test]
    fn current_factory_files_are_in_past_shipped_table() {
        for file in FACTORY_MANIFEST {
            assert!(
                PAST_SHIPPED_HASHES.contains(&stable_hash(file.json.as_bytes())),
                "{}.json changed: append its hash to PAST_SHIPPED_HASHES (see the command above it)",
                file.stem
            );
        }
        assert!(
            PAST_SHIPPED_HASHES.windows(2).all(|w| w[0] < w[1]),
            "sorted, no duplicates"
        );
    }

    #[test]
    fn default_sources_dedupes() {
        let rig = Path::new("/home/u/rig");
        let rig_presets = PathBuf::from("/home/u/rig/presets");
        assert_eq!(
            default_sources(rig, Some(rig), Some(Path::new("./presets"))),
            vec![rig_presets.clone()]
        );
        assert_eq!(
            default_sources(rig, None, Some(Path::new("presets/"))),
            vec![rig_presets.clone()]
        );
        assert_eq!(
            default_sources(rig, Some(rig), Some(Path::new(""))),
            vec![rig_presets.clone()]
        );
        assert_eq!(
            default_sources(
                rig,
                Some(Path::new("/opt/rustortion")),
                Some(Path::new("/srv/p"))
            ),
            vec![
                PathBuf::from("/srv/p"),
                rig_presets,
                PathBuf::from("/opt/rustortion/presets"),
            ]
        );
    }
}
