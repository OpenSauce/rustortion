use super::atomic::{self, Placed};
use super::{InputFilterConfig, Preset, StageCategory};
use anyhow::{Context, Result};
use log::{debug, warn};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// How a save treats a name that is already on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveMode {
    /// Save As. Fails with [`SaveError::NameTaken`] if the name exists on disk.
    New,
    /// The user confirmed overwriting the name.
    ConfirmedOverwrite,
    /// Re-save the loaded preset. Fails with [`SaveError::ChangedElsewhere`] if
    /// its file changed since this manager loaded it.
    Update,
}

#[derive(Debug)]
pub enum SaveError {
    ReadOnly,
    NameTaken,
    ChangedElsewhere,
    Serialize(serde_json::Error),
    WriteFailed(io::Error),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnly => f.write_str("cannot save presets in read-only mode"),
            Self::NameTaken => f.write_str("a preset with this name already exists"),
            Self::ChangedElsewhere => f.write_str("the preset file was changed elsewhere"),
            Self::Serialize(e) => write!(f, "failed to serialize preset: {e}"),
            Self::WriteFailed(e) => write!(f, "failed to write preset file: {e}"),
        }
    }
}

impl std::error::Error for SaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Serialize(e) => Some(e),
            Self::WriteFailed(e) => Some(e),
            Self::ReadOnly | Self::NameTaken | Self::ChangedElsewhere => None,
        }
    }
}

/// The bytes of a preset file as a caller loaded or wrote them (length and hash).
/// `Update` compares the file against it to detect a change made elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Baseline {
    len: usize,
    hash: u64,
}

impl Baseline {
    fn of(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len(),
            hash: stable_hash(bytes),
        }
    }

    fn matches(self, bytes: &[u8]) -> bool {
        self == Self::of(bytes)
    }
}

/// Where a loaded preset came from, and the baseline of the bytes read.
#[derive(Debug, Clone)]
struct LoadedFile {
    path: PathBuf,
    baseline: Baseline,
}

impl LoadedFile {
    fn new(path: PathBuf, bytes: &[u8]) -> Self {
        Self {
            path,
            baseline: Baseline::of(bytes),
        }
    }
}

/// What a placement does when the name turns out to be on disk already.
#[derive(Clone, Copy)]
enum IfPresent {
    NameTaken,
    Replace,
    ChangedElsewhere,
}

type FileOp<'a> = &'a dyn Fn(&Path, &Path) -> io::Result<()>;

/// The two placement syscalls, injectable so tests can fail or race them.
struct PlaceIo<'a> {
    link: FileOp<'a>,
    rename: FileOp<'a>,
}

impl PlaceIo<'static> {
    fn production() -> Self {
        Self {
            link: &atomic::hard_link,
            rename: &atomic::rename,
        }
    }
}

/// No-replace placements retried after losing a race for a filename.
const MAX_PLACE_ATTEMPTS: usize = 3;

pub struct Manager {
    presets_dir: PathBuf,
    presets: Vec<Preset>,
    /// Maps a loaded preset's `name` to the file it was read from.
    ///
    /// Presets are identified by the `name` field *inside* the JSON, never by
    /// their filename, so the on-disk name is free to change between releases.
    /// Remembering where each preset actually came from lets saves and deletes
    /// target the existing file — including files written by older versions
    /// under a different sanitising scheme — instead of orphaning them.
    preset_paths: HashMap<String, LoadedFile>,
}

impl Manager {
    pub fn new(preset_dir: impl AsRef<Path>) -> Result<Self> {
        let presets_dir = preset_dir.as_ref().to_path_buf();
        fs::create_dir_all(&presets_dir).context("Failed to create presets directory")?;

        let mut manager = Self {
            presets_dir,
            presets: Vec::new(),
            preset_paths: HashMap::new(),
        };

        manager.load_presets()?;

        Ok(manager)
    }

    /// A manager over `preset_dir` that has not read it yet: no filesystem access, so an
    /// uncreatable folder still opens (PS-SEED C1). Writes fail until the folder exists.
    pub(crate) fn unscanned(preset_dir: &Path) -> Self {
        Self {
            presets_dir: preset_dir.to_path_buf(),
            presets: Vec::new(),
            preset_paths: HashMap::new(),
        }
    }

    /// Seeding: put `bytes` verbatim under `name`, never replacing anything. A file already
    /// carrying `name` is [`SaveError::NameTaken`]. Needs a current scan.
    pub(crate) fn place_raw(&mut self, name: &str, bytes: &[u8]) -> Result<(), SaveError> {
        if self.is_read_only() {
            return Err(SaveError::ReadOnly);
        }
        self.place(name, bytes, IfPresent::NameTaken, &PlaceIo::production())
    }

    /// Seeding: replace `name`'s file with `bytes` if `replace_if` accepts the bytes it holds
    /// now. Returns whether it replaced. A file gone since the scan stays gone.
    pub(crate) fn refresh_raw(
        &self,
        name: &str,
        bytes: &[u8],
        replace_if: impl FnOnce(&[u8]) -> bool,
    ) -> Result<bool, SaveError> {
        if self.is_read_only() {
            return Err(SaveError::ReadOnly);
        }
        let Some(loaded) = self.preset_paths.get(name) else {
            return Ok(false);
        };
        // Accepted TOCTOU, as in `update`: a write landing between this read and the rename is lost.
        match fs::read(&loaded.path) {
            Ok(current) if replace_if(&current) => {
                Self::replace(&loaded.path, bytes, &PlaceIo::production()).map(|()| true)
            }
            Ok(_) => Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(SaveError::WriteFailed(e)),
        }
    }

    /// Create a manager from an in-memory list of presets (no filesystem).
    /// Save/delete operations will return errors.
    #[allow(clippy::missing_const_for_fn)] // Vec::new() is not const-stable
    pub fn new_from_presets(presets: Vec<Preset>) -> Self {
        Self {
            presets_dir: PathBuf::new(),
            presets,
            preset_paths: HashMap::new(),
        }
    }

    pub fn load_presets(&mut self) -> Result<()> {
        self.scan().map_err(Into::into)
    }

    fn is_read_only(&self) -> bool {
        self.presets_dir.as_os_str().is_empty()
    }

    /// [`Self::load_presets`], but a failed read keeps the last good list instead of clearing it.
    pub fn reload_presets(&mut self) -> Result<()> {
        let (presets, preset_paths) = self.read_folder()?;
        self.presets = presets;
        self.preset_paths = preset_paths;
        Ok(())
    }

    /// Re-read the folder; a failed read leaves the list empty.
    fn scan(&mut self) -> io::Result<()> {
        self.presets.clear();
        self.preset_paths.clear();
        let (presets, preset_paths) = self.read_folder()?;
        self.presets = presets;
        self.preset_paths = preset_paths;
        Ok(())
    }

    /// Files are visited in path order, so when two carry one `name` the same one
    /// wins on every read; the other is skipped, never attributed.
    fn read_folder(&self) -> io::Result<(Vec<Preset>, HashMap<String, LoadedFile>)> {
        let mut presets = Vec::new();
        let mut preset_paths: HashMap<String, LoadedFile> = HashMap::new();

        if !self.presets_dir.exists() {
            return Ok((presets, preset_paths));
        }

        atomic::remove_stale_temps(&self.presets_dir);

        let mut paths = Vec::new();
        for entry in fs::read_dir(&self.presets_dir)? {
            let path = entry?.path();
            if path.extension().and_then(|s| s.to_str()) == Some("json") {
                paths.push(path);
            }
        }
        paths.sort();

        for path in paths {
            let loaded = fs::read(&path)
                .context("Failed to read preset file")
                .and_then(|bytes| parse_preset(&bytes).map(|preset| (preset, bytes)));
            match loaded {
                Ok((preset, bytes)) => {
                    if let Some(first) = preset_paths.get(&preset.name) {
                        warn!(
                            "Ignoring {}: preset {:?} is already loaded from {}",
                            path.display(),
                            preset.name,
                            first.path.display()
                        );
                        continue;
                    }
                    preset_paths.insert(preset.name.clone(), LoadedFile::new(path, &bytes));
                    presets.push(preset);
                }
                Err(e) => {
                    warn!("Failed to load preset {}: {e}", path.display());
                }
            }
        }

        // Sort presets by name
        presets.sort_by(|a, b| a.name.cmp(&b.name));

        Ok((presets, preset_paths))
    }

    fn rescan(&mut self) -> Result<(), SaveError> {
        self.scan().map_err(SaveError::WriteFailed)
    }

    /// Write `preset` crash-safely: a synced temp file, then an atomic placement.
    /// `Update` compares the file against the last scan.
    pub fn save_preset(&mut self, preset: &Preset, mode: SaveMode) -> Result<(), SaveError> {
        let baseline = self.baseline(&preset.name);
        self.save_with(preset, mode, baseline, &PlaceIo::production())
            .map(drop)
    }

    /// [`Self::save_preset`], but `Update` compares the file against the caller's
    /// `baseline` (`None`: it loaded no file). Returns the baseline of the bytes written.
    pub fn save_preset_against(
        &mut self,
        preset: &Preset,
        mode: SaveMode,
        baseline: Option<Baseline>,
    ) -> Result<Baseline, SaveError> {
        self.save_with(preset, mode, baseline, &PlaceIo::production())
    }

    /// The baseline of `name`'s file as of the last scan.
    pub fn baseline(&self, name: &str) -> Option<Baseline> {
        self.preset_paths.get(name).map(|loaded| loaded.baseline)
    }

    fn save_with(
        &mut self,
        preset: &Preset,
        mode: SaveMode,
        baseline: Option<Baseline>,
        io: &PlaceIo<'_>,
    ) -> Result<Baseline, SaveError> {
        if self.is_read_only() {
            return Err(SaveError::ReadOnly);
        }
        let json = serde_json::to_string_pretty(preset).map_err(SaveError::Serialize)?;
        let (name, bytes) = (&preset.name, json.as_bytes());

        match mode {
            // Rescan in the same call, or a stale list lets `path_for` step aside
            // onto a digest stem and create a second file carrying this name (M4).
            SaveMode::New => {
                self.rescan()?;
                self.place(name, bytes, IfPresent::NameTaken, io)?;
            }
            SaveMode::ConfirmedOverwrite => {
                self.rescan()?;
                self.place(name, bytes, IfPresent::Replace, io)?;
            }
            SaveMode::Update => self.update(name, bytes, baseline, io)?,
        }

        // Reload presets to include the new/updated one
        self.rescan()?;
        Ok(Baseline::of(bytes))
    }

    /// Overwrite the loaded file only if it still holds the `baseline` bytes.
    fn update(
        &mut self,
        name: &str,
        bytes: &[u8],
        baseline: Option<Baseline>,
        io: &PlaceIo<'_>,
    ) -> Result<(), SaveError> {
        let Some(loaded) = self.preset_paths.get(name) else {
            self.rescan()?;
            return self.place(name, bytes, IfPresent::ChangedElsewhere, io);
        };
        // Accepted TOCTOU: a write landing between this compare and the rename is lost.
        match fs::read(&loaded.path) {
            Ok(current) if baseline.is_some_and(|b| b.matches(&current)) => {
                let target = loaded.path.clone();
                Self::replace(&target, bytes, io)
            }
            Ok(_) => Err(SaveError::ChangedElsewhere),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.rescan()?;
                self.place(name, bytes, IfPresent::ChangedElsewhere, io)
            }
            Err(e) => Err(SaveError::WriteFailed(e)),
        }
    }

    /// Put `bytes` at the file for `name`. A free filename is claimed without
    /// replacing anything; losing that race rescans and tries again.
    fn place(
        &mut self,
        name: &str,
        bytes: &[u8],
        if_present: IfPresent,
        io: &PlaceIo<'_>,
    ) -> Result<(), SaveError> {
        let plain = self.file_for_stem(&sanitize_filename(name));
        let mut rescanned_for_step_aside = false;
        for _ in 0..MAX_PLACE_ATTEMPTS {
            let mut target = self.path_for(name);
            // Stepping aside means the plain filename is occupied, possibly by another
            // writer's save of this very name that landed after our scan listed the folder.
            if !rescanned_for_step_aside && target != plain && !self.preset_paths.contains_key(name)
            {
                rescanned_for_step_aside = true;
                self.rescan()?;
                target = self.path_for(name);
            }
            if self.preset_paths.contains_key(name) {
                return match if_present {
                    IfPresent::NameTaken => Err(SaveError::NameTaken),
                    IfPresent::ChangedElsewhere => Err(SaveError::ChangedElsewhere),
                    IfPresent::Replace => Self::replace(&target, bytes, io),
                };
            }

            let tmp = write_temp_beside(&target, bytes)?;
            match atomic::place_no_replace(&tmp, &target, io.link)
                .map_err(SaveError::WriteFailed)?
            {
                Placed::Done => return Ok(()),
                Placed::Taken => self.rescan()?,
            }
        }

        Err(SaveError::WriteFailed(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "preset filename kept being taken by another writer",
        )))
    }

    fn replace(target: &Path, bytes: &[u8], io: &PlaceIo<'_>) -> Result<(), SaveError> {
        let tmp = write_temp_beside(target, bytes)?;
        atomic::place_replace(&tmp, target, io.rename).map_err(SaveError::WriteFailed)
    }

    pub fn delete_preset(&mut self, preset_name: &str) -> Result<()> {
        if self.is_read_only() {
            return Err(anyhow::anyhow!("Cannot delete presets in read-only mode"));
        }

        // Only ever remove a file we positively attributed to this preset when
        // it was loaded. Deriving a path from the name instead would let
        // `delete_preset("My_Preset")` delete `My_Preset.json` — which may well
        // hold a *different* preset named `My Preset` — and report success.
        let path = self
            .preset_paths
            .get(preset_name)
            .ok_or_else(|| anyhow::anyhow!("Preset file not found: {preset_name}"))?
            .path
            .clone();

        match fs::remove_file(&path) {
            Ok(()) => {}
            // Someone else deleted it first: that is the outcome we wanted.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                debug!("Preset file already gone: {}", path.display());
            }
            Err(e) => return Err(e).context("Failed to delete preset file"),
        }

        // Reload presets to reflect the deletion
        self.load_presets()?;

        Ok(())
    }

    pub fn preset_exists(&self, name: &str) -> bool {
        self.presets.iter().any(|p| p.name == name)
    }

    pub fn get_presets(&self) -> &[Preset] {
        &self.presets
    }

    pub fn get_preset_by_name(&self, name: &str) -> Option<&Preset> {
        self.presets.iter().find(|p| p.name == name)
    }

    /// Resolve the file a preset should be written to.
    ///
    /// If the preset is already on disk we reuse the exact path it was loaded
    /// from, so presets saved by older versions keep their existing filenames
    /// and never end up duplicated.
    ///
    /// A preset we have never seen gets a freshly encoded filename — but only
    /// if nothing else already occupies it. Encoding is the identity on names
    /// drawn from `[A-Za-z0-9-_]`, which is exactly the alphabet the old lossy
    /// scheme emitted, so a *new* preset called `High_Gain` would otherwise
    /// land on the shipped `High_Gain.json` holding `High Gain` and destroy it.
    /// When the candidate is taken we fall back to the digest-suffixed stem
    /// instead. Filenames carry no user-visible identity — the `name` field
    /// inside the JSON does — so disambiguating silently is strictly
    /// data-preserving and invisible to the user. Same-*name* overwrites are a
    /// separate question, gated by the GUI's confirmation prompt.
    fn path_for(&self, preset_name: &str) -> PathBuf {
        if let Some(existing) = self.preset_paths.get(preset_name) {
            return existing.path.clone();
        }

        let candidate = self.file_for_stem(&sanitize_filename(preset_name));
        if self.is_unoccupied(&candidate) {
            return candidate;
        }

        let hashed = hashed_stem(preset_name);
        let candidate = self.file_for_stem(&hashed);
        if self.is_unoccupied(&candidate) {
            return candidate;
        }

        // The digest stem is taken too — only reachable if some preset is
        // literally named after it. Walk a counter; every step is still a
        // deterministic filename. Exhausting the range would need a thousand
        // such presets, so falling back to the digest stem is unreachable in
        // practice rather than a silent overwrite waiting to happen.
        (1..=MAX_DISAMBIGUATION_ATTEMPTS)
            .map(|n| self.file_for_stem(&format!("{hashed}-{n}")))
            .find(|path| self.is_unoccupied(path))
            .unwrap_or(candidate)
    }

    fn file_for_stem(&self, stem: &str) -> PathBuf {
        self.presets_dir.join(format!("{stem}.json"))
    }

    /// Is `path` free for a preset we are about to write?
    ///
    /// Callers reach this only after `path_for` has ruled out the preset's own
    /// file, so anything already on disk belongs to something else — including
    /// files that failed to parse and so never made it into `preset_paths`.
    fn is_unoccupied(&self, path: &Path) -> bool {
        !path.exists() && !self.preset_paths.values().any(|owned| owned.path == path)
    }
}

/// Write `bytes` to a hidden temp file in `target`'s folder, named after its stem.
fn write_temp_beside(target: &Path, bytes: &[u8]) -> Result<PathBuf, SaveError> {
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let stem = target
        .file_stem()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    // The stem is cosmetic (pid and counter make the name unique); keep it short.
    let mut cut = stem.len().min(MAX_STEM_BYTES);
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    atomic::write_temp(dir, &stem[..cut], bytes).map_err(SaveError::WriteFailed)
}

/// The one load path: migrate old formats, then enforce stage order. Factory presets use it too.
pub(crate) fn parse_preset(bytes: &[u8]) -> Result<Preset> {
    let mut preset: Preset = if let Ok(preset) = serde_json::from_slice(bytes) {
        preset
    } else {
        // Try migration: parse as Value, strip Filter entries, extract input filters
        let mut value: serde_json::Value =
            serde_json::from_slice(bytes).context("Failed to parse preset JSON")?;
        migrate_preset(&mut value);
        serde_json::from_value(value).context("Failed to parse migrated preset")?
    };

    enforce_stage_ordering(&mut preset);
    Ok(preset)
}

/// Migrate old preset format: strip `"Filter"` entries from stages and extract
/// highpass/lowpass cutoffs into an `input_filters` field.
fn migrate_preset(value: &mut serde_json::Value) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };

    // Already migrated?
    if obj.contains_key("input_filters") {
        return;
    }

    let Some(stages) = obj.get("stages").and_then(|s| s.as_array()).cloned() else {
        return;
    };

    let mut hp_found = false;
    let mut lp_found = false;
    let mut hp_cutoff = 100.0_f32;
    let mut lp_cutoff = 8000.0_f32;
    let mut non_filter_stages = Vec::new();

    for stage in &stages {
        if let Some(filter_obj) = stage.get("Filter") {
            let filter_type = filter_obj
                .get("filter_type")
                .and_then(|v| v.as_str())
                .unwrap_or("");

            match filter_type {
                "Highpass" if !hp_found => {
                    hp_found = true;
                    if let Some(v) = filter_obj
                        .get("cutoff_hz")
                        .and_then(serde_json::Value::as_f64)
                    {
                        hp_cutoff = v as f32;
                    }
                }
                "Lowpass" if !lp_found => {
                    lp_found = true;
                    if let Some(v) = filter_obj
                        .get("cutoff_hz")
                        .and_then(serde_json::Value::as_f64)
                    {
                        lp_cutoff = v as f32;
                    }
                }
                _ => {
                    // Drop additional/duplicate filter stages
                }
            }
        } else {
            non_filter_stages.push(stage.clone());
        }
    }

    // Build input_filters — enabled tracks stage presence, cutoff defaults if missing
    let input_filters = InputFilterConfig {
        hp_enabled: hp_found,
        hp_cutoff,
        lp_enabled: lp_found,
        lp_cutoff,
    };

    obj.insert(
        "stages".to_string(),
        serde_json::Value::Array(non_filter_stages),
    );
    if let Ok(filters_value) = serde_json::to_value(input_filters) {
        obj.insert("input_filters".to_string(), filters_value);
    }
}

/// Enforce stage ordering: Amp stages first, then Effect stages.
/// Preserves relative order within each category.
fn enforce_stage_ordering(preset: &mut Preset) {
    let mut amp_stages = Vec::new();
    let mut effect_stages = Vec::new();

    for stage in preset.stages.drain(..) {
        match stage.category() {
            StageCategory::Amp => amp_stages.push(stage),
            StageCategory::Effect => effect_stages.push(stage),
        }
    }

    preset.stages = amp_stages;
    preset.stages.append(&mut effect_stages);
}

/// Bytes that survive into a filename verbatim. Deliberately the same set the
/// previous (lossy) scheme kept, so any preset name that was already safe keeps
/// the exact filename it has today.
const fn is_unreserved(byte: u8) -> bool {
    matches!(byte, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_')
}

/// Longest filename stem we will produce, in bytes. Almost every filesystem
/// caps a single path component at 255 bytes; this leaves room for `.json`
/// plus a little slack.
const MAX_STEM_BYTES: usize = 200;

/// `'-'` plus 16 hex digits, appended to truncated stems.
const HASH_SUFFIX_BYTES: usize = 17;

/// How far `Manager::path_for` will count when even the digest-suffixed stem is
/// already occupied. Reaching the end needs a preset named after the digest
/// stem *and* a thousand more named after its numbered variants.
const MAX_DISAMBIGUATION_ATTEMPTS: u32 = 1000;

const HEX_DIGITS: [u8; 16] = *b"0123456789ABCDEF";

/// 64-bit FNV-1a.
///
/// Hand-rolled rather than using `DefaultHasher`, whose algorithm is explicitly
/// not stable across Rust releases — these hashes end up in filenames, so they
/// have to survive a toolchain upgrade.
pub(crate) fn stable_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Percent-encode `name` into at most `budget` bytes. Returns the encoded text
/// and whether it had to stop early. Only whole units (one plain byte or one
/// complete `%XX` triplet) are emitted, so the result is never a split escape.
fn percent_encode(name: &str, budget: usize) -> (String, bool) {
    let mut out = String::with_capacity(name.len());

    for &byte in name.as_bytes() {
        let width = if is_unreserved(byte) { 1 } else { 3 };
        if out.len() + width > budget {
            return (out, true);
        }

        if is_unreserved(byte) {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX_DIGITS[(byte >> 4) as usize] as char);
            out.push(HEX_DIGITS[(byte & 0x0f) as usize] as char);
        }
    }

    (out, false)
}

/// A readable prefix of `name` plus a digest of the whole of it, short enough
/// to survive the filesystem's per-component byte limit.
///
/// Used both for pathologically long names and, by `Manager::path_for`, to step
/// aside when the plain encoding is already occupied.
fn hashed_stem(name: &str) -> String {
    let (stem, _) = percent_encode(name, MAX_STEM_BYTES - HASH_SUFFIX_BYTES);
    let hash = stable_hash(name.as_bytes());
    format!("{stem}-{hash:016x}")
}

/// Turn a preset name into a filename stem.
///
/// Percent-encoding every byte outside `[A-Za-z0-9-_]` is stable, reversible,
/// and — crucially for existing installs — the identity on names that only use
/// the allowed characters, which is exactly the set of names the old scheme
/// left untouched. The old scheme mapped everything else to `_`, which
/// collapsed *every* non-ASCII name (a whole locale's worth of preset names)
/// onto a single file.
///
/// **The mapping is not injective.** It is injective on names short enough to
/// encode whole, but longer names are truncated and digest-suffixed, and `-`
/// and `0-9a-f` are all unreserved — so the suffixed stem is itself a valid
/// identity encoding of some other, shorter name. `"x".repeat(500)` and a
/// preset named literally `xxx…x-b6822c71b0501b75` produce the same stem.
/// Callers must not assume distinct names yield distinct filenames;
/// `Manager::path_for` checks that its candidate is unoccupied before handing
/// it out, which is what actually keeps two presets off one file.
fn sanitize_filename(name: &str) -> String {
    if name.is_empty() {
        // The encoder never emits a bare `%` — every `%` it writes is followed
        // by two hex digits — so this cannot collide with a real name.
        return "%".to_owned();
    }

    let (encoded, truncated) = percent_encode(name, MAX_STEM_BYTES);
    if truncated {
        hashed_stem(name)
    } else {
        encoded
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::amp::stages::level::LevelConfig;
    use crate::preset::StageConfig;
    use std::collections::HashSet;

    fn preset_named(name: &str) -> Preset {
        Preset::new(
            name.to_owned(),
            vec![StageConfig::Level(LevelConfig::default())],
            Some("cab.wav".to_owned()),
            0.25,
            -2,
            InputFilterConfig::default(),
        )
    }

    fn json_files(dir: &Path) -> HashSet<PathBuf> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect()
    }

    /// Existing installs already have files on disk. Any name the old scheme
    /// left alone must still map to the same filename, or every ASCII preset
    /// would be orphaned on upgrade.
    #[test]
    fn sanitize_filename_leaves_already_safe_names_unchanged() {
        for name in ["Rock", "lead-tone_2", "ABC123", "_", "-", "a"] {
            assert_eq!(sanitize_filename(name), name, "name {name:?} was rewritten");
        }
    }

    /// The bug: every ZH_CN name used to collapse to a run of underscores, so a
    /// Chinese-locale user effectively had a single preset slot.
    #[test]
    fn sanitize_filename_distinguishes_zh_cn_names() {
        let metal = sanitize_filename("重金属");
        let clean = sanitize_filename("清音");

        assert_eq!(metal, "%E9%87%8D%E9%87%91%E5%B1%9E");
        assert_eq!(clean, "%E6%B8%85%E9%9F%B3");
        assert_ne!(metal, clean);
        // Nothing collapses to the old all-underscore stem.
        assert!(!metal.contains('_'));
        assert!(!clean.contains('_'));
    }

    #[test]
    fn sanitize_filename_distinguishes_punctuation_only_differences() {
        let names = [
            "My Preset",
            "My-Preset",
            "My_Preset",
            "My.Preset",
            "My/Preset",
            "My:Preset",
            "MyPreset",
            // `%` must itself be escaped or the encoding would not be injective:
            // "My%20Preset" and "My Preset" would otherwise share a file.
            "My%20Preset",
        ];

        let stems: HashSet<String> = names.iter().map(|n| sanitize_filename(n)).collect();
        assert_eq!(stems.len(), names.len(), "punctuation variants collided");

        assert_eq!(sanitize_filename("My Preset"), "My%20Preset");
        assert_eq!(sanitize_filename("My%20Preset"), "My%2520Preset");
        // A path separator can never survive into the filename.
        assert!(!sanitize_filename("My/Preset").contains('/'));
    }

    #[test]
    fn sanitize_filename_bounds_length_without_colliding() {
        let long_ascii = "x".repeat(500);
        let long_zh = "重".repeat(500);

        for stem in [
            sanitize_filename(&long_ascii),
            sanitize_filename(&long_zh),
            sanitize_filename(&format!("{long_ascii}y")),
        ] {
            assert!(
                stem.len() <= MAX_STEM_BYTES,
                "stem too long: {}",
                stem.len()
            );
        }

        // Names sharing a long prefix still get distinct filenames.
        assert_ne!(
            sanitize_filename(&format!("{long_ascii}a")),
            sanitize_filename(&format!("{long_ascii}b"))
        );
        assert_ne!(
            sanitize_filename(&format!("{long_zh}重")),
            sanitize_filename(&format!("{long_zh}金"))
        );
    }

    /// The empty name has no encoding of its own, so it gets a stem the encoder
    /// can never produce. Justified by a comment since the PR that added it,
    /// but never actually checked.
    #[test]
    fn sanitize_filename_handles_the_empty_name() {
        assert_eq!(sanitize_filename(""), "%");
        assert_eq!(sanitize_filename("%"), "%25");
        assert_ne!(sanitize_filename(""), sanitize_filename("%"));
    }

    /// `stable_hash` is hand-rolled FNV-1a precisely because `DefaultHasher`'s
    /// algorithm is not stable across Rust releases, and these digests end up in
    /// filenames. Determinism *within* a process proves nothing about that — pin
    /// literals so a toolchain that changed them fails here instead of silently
    /// orphaning every long-named preset.
    #[test]
    fn stable_hash_matches_pinned_values() {
        assert_eq!(stable_hash(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(stable_hash(b"rustortion"), 0x79c8_6023_c73e_36c0);
        assert_eq!(stable_hash("重金属".as_bytes()), 0x980e_d7b0_0cf5_300d);
        assert_eq!(
            stable_hash("x".repeat(500).as_bytes()),
            0xb682_2c71_b050_1b75
        );

        // ...and the filename that digest produces.
        assert_eq!(
            sanitize_filename(&"x".repeat(500)),
            format!(
                "{}-b6822c71b0501b75",
                "x".repeat(MAX_STEM_BYTES - HASH_SUFFIX_BYTES)
            )
        );
    }

    #[test]
    fn sanitize_filename_is_deterministic() {
        assert_eq!(sanitize_filename("重金属"), sanitize_filename("重金属"));
        let long = "重".repeat(500);
        assert_eq!(sanitize_filename(&long), sanitize_filename(&long));
    }

    #[test]
    fn save_preset_round_trips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = Manager::new(dir.path()).unwrap();

        manager
            .save_preset(&preset_named("重金属 v2"), SaveMode::New)
            .unwrap();

        // Re-read from scratch to prove the file, not the in-memory copy.
        let reloaded = Manager::new(dir.path()).unwrap();
        let preset = reloaded
            .get_preset_by_name("重金属 v2")
            .expect("preset missing after reload");

        assert_eq!(preset.name, "重金属 v2");
        assert_eq!(preset.stages.len(), 1);
        assert_eq!(preset.ir_name.as_deref(), Some("cab.wav"));
        assert!((preset.ir_gain - 0.25).abs() < f32::EPSILON);
        assert_eq!(preset.pitch_shift_semitones, -2);
    }

    #[test]
    fn distinct_zh_cn_presets_do_not_overwrite_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = Manager::new(dir.path()).unwrap();

        for name in ["重金属", "清音", "布鲁斯"] {
            manager
                .save_preset(&preset_named(name), SaveMode::New)
                .unwrap();
        }

        assert_eq!(manager.get_presets().len(), 3);
        let reloaded = Manager::new(dir.path()).unwrap();
        assert_eq!(reloaded.get_presets().len(), 3);
        for name in ["重金属", "清音", "布鲁斯"] {
            assert!(reloaded.get_preset_by_name(name).is_some(), "lost {name}");
        }
    }

    /// Backward compatibility: a preset written by an older version under the
    /// lossy scheme must be updated in place, not duplicated under a new name.
    #[test]
    fn saving_over_a_legacy_filename_reuses_that_file() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_path = dir.path().join("My_Preset.json");
        let legacy = Preset::new(
            "My Preset".to_owned(),
            Vec::new(),
            None,
            0.1,
            0,
            InputFilterConfig::default(),
        );
        fs::write(&legacy_path, serde_json::to_string(&legacy).unwrap()).unwrap();

        let mut manager = Manager::new(dir.path()).unwrap();
        assert_eq!(manager.get_presets().len(), 1);

        manager
            .save_preset(&preset_named("My Preset"), SaveMode::ConfirmedOverwrite)
            .unwrap();

        assert!(legacy_path.exists(), "legacy file was orphaned");
        assert!(!dir.path().join("My%20Preset.json").exists());
        assert_eq!(manager.get_presets().len(), 1, "preset was duplicated");
        assert_eq!(
            manager
                .get_preset_by_name("My Preset")
                .unwrap()
                .stages
                .len(),
            1
        );
    }

    /// The path-occupancy hole. `presets/High_Gain.json` ships with the app and
    /// holds a preset *named* `High Gain`. Encoding is the identity on
    /// `High_Gain`, so saving a preset under that literal name computed the very
    /// same path — no dialog, since the overwrite gate compares names — and the
    /// factory preset was gone.
    #[test]
    fn saving_a_name_that_lands_on_another_presets_file_keeps_both() {
        let dir = tempfile::tempdir().unwrap();
        let factory_path = dir.path().join("High_Gain.json");
        fs::write(
            &factory_path,
            serde_json::to_string(&preset_named("High Gain")).unwrap(),
        )
        .unwrap();

        let mut manager = Manager::new(dir.path()).unwrap();
        manager
            .save_preset(&preset_named("High_Gain"), SaveMode::New)
            .unwrap();

        // The shipped file still holds the shipped preset.
        let on_disk: Preset =
            serde_json::from_str(&fs::read_to_string(&factory_path).unwrap()).unwrap();
        assert_eq!(on_disk.name, "High Gain", "factory preset was clobbered");

        // The new preset stepped aside onto the digest-suffixed stem.
        let disambiguated = dir
            .path()
            .join(format!("High_Gain-{:016x}.json", stable_hash(b"High_Gain")));
        assert!(disambiguated.exists(), "no separate file for `High_Gain`");

        // Two presets, two files, nothing lost — proven through a fresh reload.
        assert_eq!(json_files(dir.path()).len(), 2);
        let reloaded = Manager::new(dir.path()).unwrap();
        assert_eq!(reloaded.get_presets().len(), 2);
        assert!(reloaded.get_preset_by_name("High Gain").is_some());
        assert!(reloaded.get_preset_by_name("High_Gain").is_some());
    }

    /// `sanitize_filename` is injective only below the truncation boundary: a
    /// digest-suffixed stem is itself a valid identity encoding. `path_for`'s
    /// occupancy check, not the encoding, is what keeps the two names apart.
    #[test]
    fn a_long_name_and_its_digest_stem_namesake_get_separate_files() {
        let long = "x".repeat(500);
        let namesake = sanitize_filename(&long);
        assert_eq!(
            sanitize_filename(&namesake),
            namesake,
            "expected the stems to collide"
        );

        let dir = tempfile::tempdir().unwrap();
        let mut manager = Manager::new(dir.path()).unwrap();
        manager
            .save_preset(&preset_named(&long), SaveMode::New)
            .unwrap();
        manager
            .save_preset(&preset_named(&namesake), SaveMode::New)
            .unwrap();

        assert_eq!(json_files(dir.path()).len(), 2);
        let reloaded = Manager::new(dir.path()).unwrap();
        assert_eq!(reloaded.get_presets().len(), 2);
        assert!(reloaded.get_preset_by_name(&long).is_some());
        assert!(reloaded.get_preset_by_name(&namesake).is_some());
    }

    /// Deleting by name must never fall back to a name-derived path: the file it
    /// computes may belong to a different preset entirely.
    #[test]
    fn deleting_a_name_that_lands_on_another_presets_file_fails() {
        let dir = tempfile::tempdir().unwrap();
        let other_path = dir.path().join("My_Preset.json");
        fs::write(
            &other_path,
            serde_json::to_string(&preset_named("My Preset")).unwrap(),
        )
        .unwrap();

        let mut manager = Manager::new(dir.path()).unwrap();
        let err = manager.delete_preset("My_Preset").unwrap_err();

        assert!(
            err.to_string().contains("Preset file not found"),
            "unexpected error: {err}"
        );
        assert!(other_path.exists(), "deleted another preset's file");
        assert!(manager.get_preset_by_name("My Preset").is_some());
    }

    #[test]
    fn deleting_a_legacy_filename_works() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_path = dir.path().join("____.json");
        let legacy = Preset::new(
            "重金属".to_owned(),
            Vec::new(),
            None,
            0.1,
            0,
            InputFilterConfig::default(),
        );
        fs::write(&legacy_path, serde_json::to_string(&legacy).unwrap()).unwrap();

        let mut manager = Manager::new(dir.path()).unwrap();
        manager.delete_preset("重金属").unwrap();

        assert!(!legacy_path.exists());
        assert!(manager.get_presets().is_empty());
    }

    fn preset_with_pitch(name: &str, pitch: i32) -> Preset {
        let mut preset = preset_named(name);
        preset.pitch_shift_semitones = pitch;
        preset
    }

    fn stored(path: &Path) -> Preset {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    /// Every `.json` file in `dir` whose `name` field is `name`, sorted.
    fn files_named(dir: &Path, name: &str) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = json_files(dir)
            .into_iter()
            .filter(|path| stored(path).name == name)
            .collect();
        files.sort();
        files
    }

    fn temp_files(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("tmp"))
            .collect()
    }

    #[test]
    fn save_writes_via_temp_and_rename() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = Manager::new(dir.path()).unwrap();
        manager
            .save_preset(&preset_with_pitch("Lead", 3), SaveMode::New)
            .unwrap();

        let path = dir.path().join("Lead.json");
        assert_eq!(stored(&path).pitch_shift_semitones, 3);
        assert!(temp_files(dir.path()).is_empty());

        // Fail the placement after the temp file is written and synced.
        let original = fs::read(&path).unwrap();
        let failing = |_: &Path, _: &Path| -> io::Result<()> { Err(io::Error::other("injected")) };
        let io = PlaceIo {
            link: &failing,
            rename: &failing,
        };
        for mode in [SaveMode::Update, SaveMode::ConfirmedOverwrite] {
            let baseline = manager.baseline("Lead");
            let err = manager
                .save_with(&preset_with_pitch("Lead", -5), mode, baseline, &io)
                .unwrap_err();
            assert!(matches!(err, SaveError::WriteFailed(_)), "{mode:?}: {err}");
            assert_eq!(
                fs::read(&path).unwrap(),
                original,
                "{mode:?} changed the file"
            );
            assert!(temp_files(dir.path()).is_empty(), "{mode:?} left a temp");
        }
    }

    /// Two stale managers race a `New` save of one name (M4: no clobber, no duplicate name).
    #[test]
    fn new_name_race_never_clobbers() {
        for round in 0..50 {
            let dir = tempfile::tempdir().unwrap();
            let mut a = Manager::new(dir.path()).unwrap();
            let mut b = Manager::new(dir.path()).unwrap();
            let barrier = std::sync::Barrier::new(2);

            let (ra, rb) = std::thread::scope(|s| {
                let ta = s.spawn(|| {
                    barrier.wait();
                    a.save_preset(&preset_with_pitch("Lead", 1), SaveMode::New)
                });
                let tb = s.spawn(|| {
                    barrier.wait();
                    b.save_preset(&preset_with_pitch("Lead", 2), SaveMode::New)
                });
                (ta.join().unwrap(), tb.join().unwrap())
            });

            let winner = match (&ra, &rb) {
                (Ok(()), Err(SaveError::NameTaken)) => 1,
                (Err(SaveError::NameTaken), Ok(())) => 2,
                other => panic!("round {round}: want one Ok and one NameTaken, got {other:?}"),
            };
            let files = files_named(dir.path(), "Lead");
            assert_eq!(files.len(), 1, "round {round}: duplicate names {files:?}");
            assert_eq!(stored(&files[0]).pitch_shift_semitones, winner);
            assert_eq!(json_files(dir.path()).len(), 1, "round {round}");
            assert!(temp_files(dir.path()).is_empty(), "round {round}");
        }
    }

    /// The race forced deterministically: the winner lands between the loser's rescan and link.
    #[test]
    fn new_name_race_loser_gets_name_taken() {
        let dir = tempfile::tempdir().unwrap();
        let winner = std::cell::RefCell::new(Manager::new(dir.path()).unwrap());
        let mut loser = Manager::new(dir.path()).unwrap();
        let raced = std::cell::Cell::new(false);

        let link = |from: &Path, to: &Path| -> io::Result<()> {
            if !raced.replace(true) {
                winner
                    .borrow_mut()
                    .save_preset(&preset_with_pitch("Lead", 1), SaveMode::New)
                    .unwrap();
            }
            fs::hard_link(from, to)
        };
        let io = PlaceIo {
            link: &link,
            rename: &atomic::rename,
        };

        let err = loser
            .save_with(&preset_with_pitch("Lead", 2), SaveMode::New, None, &io)
            .unwrap_err();
        assert!(matches!(err, SaveError::NameTaken), "{err}");
        assert!(raced.get(), "the link hook never ran");

        let files = files_named(dir.path(), "Lead");
        assert_eq!(files.len(), 1, "duplicate names {files:?}");
        assert_eq!(stored(&files[0]).pitch_shift_semitones, 1);
        assert!(temp_files(dir.path()).is_empty());
    }

    /// The race the opening rescan cannot see: A's file lands after B's scan listed the
    /// folder. B's `path_for` steps aside from the occupied plain name; the step-aside
    /// rescan must find "Lead" rather than write a second file carrying it.
    #[test]
    fn step_aside_rescans_before_writing_a_second_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Manager::new(dir.path()).unwrap();
        let mut b = Manager::new(dir.path()).unwrap();
        a.save_preset(&preset_with_pitch("Lead", 1), SaveMode::New)
            .unwrap();

        // Straight to placement, skipping `save_with`'s opening rescan: B is still stale.
        assert!(!b.preset_exists("Lead"));
        let bytes = serde_json::to_vec_pretty(&preset_with_pitch("Lead", 2)).unwrap();
        let err = b
            .place("Lead", &bytes, IfPresent::NameTaken, &PlaceIo::production())
            .unwrap_err();

        assert!(matches!(err, SaveError::NameTaken), "{err}");
        assert_eq!(files_named(dir.path(), "Lead").len(), 1, "duplicate name");
        assert_eq!(json_files(dir.path()).len(), 1);
        assert!(temp_files(dir.path()).is_empty());
    }

    #[test]
    fn new_save_rescans_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Manager::new(dir.path()).unwrap();
        let mut b = Manager::new(dir.path()).unwrap();

        a.save_preset(&preset_with_pitch("Lead", 1), SaveMode::New)
            .unwrap();
        let err = b
            .save_preset(&preset_with_pitch("Lead", 2), SaveMode::New)
            .unwrap_err();

        assert!(matches!(err, SaveError::NameTaken), "{err}");
        assert_eq!(json_files(dir.path()).len(), 1, "a second file was written");
        assert_eq!(
            stored(&dir.path().join("Lead.json")).pitch_shift_semitones,
            1
        );
        assert!(b.preset_exists("Lead"), "B's list was not refreshed");
    }

    #[test]
    fn update_detects_change_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        Manager::new(dir.path())
            .unwrap()
            .save_preset(&preset_with_pitch("Lead", 1), SaveMode::New)
            .unwrap();
        let path = dir.path().join("Lead.json");

        let mut a = Manager::new(dir.path()).unwrap();
        let mut b = Manager::new(dir.path()).unwrap();
        b.save_preset(&preset_with_pitch("Lead", 2), SaveMode::Update)
            .unwrap();
        let b_bytes = fs::read(&path).unwrap();

        let err = a
            .save_preset(&preset_with_pitch("Lead", 3), SaveMode::Update)
            .unwrap_err();
        assert!(matches!(err, SaveError::ChangedElsewhere), "{err}");
        assert_eq!(
            fs::read(&path).unwrap(),
            b_bytes,
            "B's save was overwritten"
        );

        a.save_preset(&preset_with_pitch("Lead", 3), SaveMode::ConfirmedOverwrite)
            .unwrap();
        assert_eq!(stored(&path).pitch_shift_semitones, 3);
        assert_eq!(files_named(dir.path(), "Lead"), [path]);
    }

    #[test]
    fn update_recreates_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Manager::new(dir.path()).unwrap();
        a.save_preset(&preset_with_pitch("Lead", 1), SaveMode::New)
            .unwrap();
        let path = dir.path().join("Lead.json");

        // Unchanged since load: Update replaces it.
        a.save_preset(&preset_with_pitch("Lead", 2), SaveMode::Update)
            .unwrap();
        assert_eq!(stored(&path).pitch_shift_semitones, 2);

        fs::remove_file(&path).unwrap();
        a.save_preset(&preset_with_pitch("Lead", 4), SaveMode::Update)
            .unwrap();
        assert_eq!(stored(&path).pitch_shift_semitones, 4);
        assert!(a.preset_exists("Lead"));
    }

    /// Our own saves refresh the Update baseline, so back-to-back saves are never "changed elsewhere".
    #[test]
    fn update_after_own_save_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Manager::new(dir.path()).unwrap();
        let path = dir.path().join("Lead.json");

        let saves = [
            (SaveMode::New, 1),
            (SaveMode::Update, 2),
            (SaveMode::Update, 3),
            (SaveMode::ConfirmedOverwrite, 4),
            (SaveMode::Update, 5),
        ];
        for (mode, pitch) in saves {
            a.save_preset(&preset_with_pitch("Lead", pitch), mode)
                .unwrap_or_else(|e| panic!("{mode:?} after own save: {e}"));
            assert_eq!(stored(&path).pitch_shift_semitones, pitch, "{mode:?}");
        }
    }

    /// A rescan refreshes the scan's baseline but never the caller's (PS-1a review M1).
    #[test]
    fn update_against_the_callers_baseline_survives_a_rescan() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Lead.json");
        let mut a = Manager::new(dir.path()).unwrap();
        let loaded = a
            .save_preset_against(&preset_with_pitch("Lead", 1), SaveMode::New, None)
            .unwrap();
        assert_eq!(a.baseline("Lead"), Some(loaded));

        // Another writer changes the file; A rescans and now lists the new bytes.
        let other = serde_json::to_string_pretty(&preset_with_pitch("Lead", 2)).unwrap();
        fs::write(&path, &other).unwrap();
        a.load_presets().unwrap();
        assert_ne!(a.baseline("Lead"), Some(loaded));

        for baseline in [Some(loaded), None] {
            let err = a
                .save_preset_against(&preset_with_pitch("Lead", 3), SaveMode::Update, baseline)
                .unwrap_err();
            assert!(
                matches!(err, SaveError::ChangedElsewhere),
                "{baseline:?}: {err}"
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), other);
        }

        // The written bytes become the next baseline.
        let current = a.baseline("Lead");
        let written = a
            .save_preset_against(&preset_with_pitch("Lead", 4), SaveMode::Update, current)
            .unwrap();
        assert_eq!(written, Baseline::of(&fs::read(&path).unwrap()));
        a.save_preset_against(
            &preset_with_pitch("Lead", 5),
            SaveMode::Update,
            Some(written),
        )
        .unwrap();
        assert_eq!(stored(&path).pitch_shift_semitones, 5);
    }

    #[test]
    fn scan_ignores_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let ghost = serde_json::to_string(&preset_named("Ghost")).unwrap();
        fs::write(dir.path().join(".Ghost.1.2.tmp"), &ghost).unwrap();
        fs::write(dir.path().join("Ghost.json.tmp"), &ghost).unwrap();

        let manager = Manager::new(dir.path()).unwrap();
        assert!(manager.get_presets().is_empty());
    }

    #[test]
    fn scan_removes_only_own_stale_temps() {
        let dir = tempfile::tempdir().unwrap();
        let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_hours(2);
        let old_own = dir.path().join(".x.1.2.tmp");
        let fresh_own = dir.path().join(".y.3.4.tmp");
        let old_notes = dir.path().join("notes.tmp");
        let old_hidden = dir.path().join(".notes.tmp");
        for path in [&old_own, &fresh_own, &old_notes, &old_hidden] {
            fs::write(path, b"x").unwrap();
        }
        for path in [&old_own, &old_notes, &old_hidden] {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(two_hours_ago)
                .unwrap();
        }

        Manager::new(dir.path()).unwrap();

        assert!(!old_own.exists(), "stale temp kept");
        assert!(fresh_own.exists(), "a temp still being written was removed");
        assert!(old_notes.exists(), "a user's file was removed");
        assert!(old_hidden.exists(), "a user's hidden file was removed");
    }

    #[test]
    fn scan_dedupes_duplicate_names() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("A.json");
        let second = dir.path().join("B.json");
        // Written in reverse so creation order cannot be what decides.
        fs::write(
            &second,
            serde_json::to_string(&preset_with_pitch("Lead", 2)).unwrap(),
        )
        .unwrap();
        fs::write(
            &first,
            serde_json::to_string(&preset_with_pitch("Lead", 1)).unwrap(),
        )
        .unwrap();
        let second_bytes = fs::read(&second).unwrap();

        let mut manager = Manager::new(dir.path()).unwrap();
        assert_eq!(manager.get_presets().len(), 1);
        assert_eq!(
            manager
                .get_preset_by_name("Lead")
                .unwrap()
                .pitch_shift_semitones,
            1
        );

        // Overwriting by name touches only the winner.
        manager
            .save_preset(&preset_with_pitch("Lead", 5), SaveMode::ConfirmedOverwrite)
            .unwrap();
        assert_eq!(stored(&first).pitch_shift_semitones, 5);
        assert_eq!(fs::read(&second).unwrap(), second_bytes);

        manager.delete_preset("Lead").unwrap();
        assert!(!first.exists());
        assert_eq!(
            fs::read(&second).unwrap(),
            second_bytes,
            "the duplicate was touched"
        );
    }

    /// Restores a folder's permissions on drop, so a failed assert cannot strand it.
    #[cfg(unix)]
    struct RestorePerms<'a>(&'a Path);

    #[cfg(unix)]
    impl Drop for RestorePerms<'_> {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(self.0, fs::Permissions::from_mode(0o755));
        }
    }

    /// PS-3 re-review n1: an unreadable folder fails the reload and keeps the last good list.
    #[cfg(unix)]
    #[test]
    fn reload_presets_keeps_the_list_on_read_failure() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mut manager = Manager::new(dir.path()).unwrap();
        manager
            .save_preset(&preset_named("Lead"), SaveMode::New)
            .unwrap();

        let guard = RestorePerms(dir.path());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(dir.path()).is_ok() {
            eprintln!("skipped: mode 000 does not block this user (root?)");
            return;
        }
        assert!(manager.reload_presets().is_err());
        drop(guard);

        assert!(manager.preset_exists("Lead"), "the list was cleared");
        assert!(
            manager.baseline("Lead").is_some(),
            "the path map was cleared"
        );
    }

    #[test]
    fn delete_of_missing_file_is_ok() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = Manager::new(dir.path()).unwrap();
        manager
            .save_preset(&preset_named("Lead"), SaveMode::New)
            .unwrap();
        fs::remove_file(dir.path().join("Lead.json")).unwrap();

        manager.delete_preset("Lead").unwrap();
        assert!(!manager.preset_exists("Lead"));
    }

    #[test]
    fn read_only_manager_refuses_saves() {
        let mut manager = Manager::new_from_presets(vec![preset_named("Lead")]);
        let err = manager
            .save_preset(&preset_named("Lead"), SaveMode::Update)
            .unwrap_err();
        assert!(matches!(err, SaveError::ReadOnly), "{err}");
    }

    #[test]
    fn test_migrate_preset_extracts_filters() {
        let mut value: serde_json::Value = serde_json::from_str(
            r#"{
                "name": "Test",
                "stages": [
                    {"Filter": {"filter_type": "Highpass", "cutoff_hz": 150.0}},
                    {"Filter": {"filter_type": "Lowpass", "cutoff_hz": 7000.0}},
                    {"Preamp": {"gain": 1.0, "bias": 0.0, "clipper_type": "ClassA"}},
                    {"Level": {"gain": 1.0}}
                ],
                "ir_name": null,
                "ir_gain": 0.1,
                "pitch_shift_semitones": 0
            }"#,
        )
        .unwrap();

        migrate_preset(&mut value);

        let obj = value.as_object().unwrap();
        assert!(obj.contains_key("input_filters"));

        let filters: InputFilterConfig =
            serde_json::from_value(obj["input_filters"].clone()).unwrap();
        assert!(filters.hp_enabled);
        assert!((filters.hp_cutoff - 150.0).abs() < f32::EPSILON);
        assert!(filters.lp_enabled);
        assert!((filters.lp_cutoff - 7000.0).abs() < f32::EPSILON);

        let stages = obj["stages"].as_array().unwrap();
        assert_eq!(stages.len(), 2);
        assert!(stages[0].get("Preamp").is_some());
        assert!(stages[1].get("Level").is_some());
    }

    #[test]
    fn test_migrate_preset_skips_if_already_migrated() {
        let mut value: serde_json::Value = serde_json::from_str(
            r#"{
                "name": "Test",
                "stages": [{"Preamp": {"gain": 1.0, "bias": 0.0, "clipper_type": "ClassA"}}],
                "input_filters": {"hp_enabled": true, "hp_cutoff": 100.0, "lp_enabled": false, "lp_cutoff": 8000.0},
                "ir_name": null,
                "ir_gain": 0.1,
                "pitch_shift_semitones": 0
            }"#,
        )
        .unwrap();

        migrate_preset(&mut value);

        let stages = value["stages"].as_array().unwrap();
        assert_eq!(stages.len(), 1);
    }

    #[test]
    fn test_migrate_preset_filter_without_cutoff() {
        let mut value: serde_json::Value = serde_json::from_str(
            r#"{
                "name": "Test",
                "stages": [
                    {"Filter": {"filter_type": "Highpass"}},
                    {"Preamp": {"gain": 1.0, "bias": 0.0, "clipper_type": "ClassA"}}
                ],
                "ir_name": null,
                "ir_gain": 0.1,
                "pitch_shift_semitones": 0
            }"#,
        )
        .unwrap();

        migrate_preset(&mut value);

        let filters: InputFilterConfig =
            serde_json::from_value(value["input_filters"].clone()).unwrap();
        assert!(filters.hp_enabled);
        assert!((filters.hp_cutoff - 100.0).abs() < f32::EPSILON); // default cutoff
        assert!(!filters.lp_enabled);
    }

    /// Seeding never re-creates a file the player deleted after the scan (PS-SEED C3).
    #[test]
    fn refresh_raw_leaves_a_vanished_file_gone() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Old.json"),
            r#"{"name":"Old","stages":[],"ir_name":null}"#,
        )
        .unwrap();
        let manager = Manager::new(dir.path()).unwrap();
        fs::remove_file(dir.path().join("Old.json")).unwrap();

        let replaced = manager.refresh_raw("Old", b"new", |_| true).unwrap();
        assert!(!replaced);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn refresh_raw_replaces_only_what_the_predicate_accepts() {
        let dir = tempfile::tempdir().unwrap();
        let old = r#"{"name":"Old","stages":[],"ir_name":null}"#;
        fs::write(dir.path().join("Old.json"), old).unwrap();
        let manager = Manager::new(dir.path()).unwrap();

        assert!(!manager.refresh_raw("Old", b"new", |_| false).unwrap());
        assert_eq!(
            fs::read_to_string(dir.path().join("Old.json")).unwrap(),
            old
        );
        let seen = std::cell::RefCell::new(Vec::new());
        let replaced = manager
            .refresh_raw("Old", b"new", |bytes| {
                seen.borrow_mut().extend_from_slice(bytes);
                true
            })
            .unwrap();
        assert!(replaced);
        assert_eq!(
            seen.into_inner(),
            old.as_bytes(),
            "the predicate saw other bytes"
        );
        assert_eq!(fs::read(dir.path().join("Old.json")).unwrap(), b"new");
        assert!(!manager.refresh_raw("Nobody", b"x", |_| true).unwrap());
    }

    /// Raw placement writes the bytes verbatim and never replaces a file carrying the name.
    #[test]
    fn place_raw_is_verbatim_and_no_replace() {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = Manager::new(dir.path()).unwrap();
        let raw = "{\"name\":\"Raw\",  \"stages\":[],\"ir_name\":null}";
        manager.place_raw("Raw", raw.as_bytes()).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("Raw.json")).unwrap(),
            raw
        );

        manager.reload_presets().unwrap();
        let err = manager.place_raw("Raw", b"other").unwrap_err();
        assert!(matches!(err, SaveError::NameTaken), "{err}");
        assert_eq!(
            fs::read_to_string(dir.path().join("Raw.json")).unwrap(),
            raw
        );
    }

    #[test]
    fn unscanned_touches_no_disk() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let manager = Manager::unscanned(&missing);
        assert!(manager.get_presets().is_empty());
        assert!(!missing.exists());
    }
}
