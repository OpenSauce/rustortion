// src/gui/settings.rs
use anyhow::{Context, Result};
use log::{debug, error, info};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::i18n::Language;
use crate::midi::MidiMapping;
use rustortion_ui::hotkey::HotkeySettings;
use rustortion_ui::tabs::Tab;
use rustortion_ui::theme::ColorTheme;
use rustortion_ui::user_settings;
use rustortion_ui::zoom::UiZoom;

impl std::fmt::Display for AudioSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "Input Port: {}", self.input_port)?;
        writeln!(f, "Output Left Port: {}", self.output_left_port)?;
        writeln!(f, "Output Right Port: {}", self.output_right_port)?;
        writeln!(f, "Metronome Output Port: {}", self.metronome_out_port)?;
        writeln!(f, "Buffer Size: {}", self.buffer_size)?;
        writeln!(f, "Sample Rate: {}", self.sample_rate)?;
        writeln!(f, "Oversampling Factor: {}", self.oversampling_factor)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioSettings {
    pub input_port: String,
    pub output_left_port: String,
    pub output_right_port: String,
    pub metronome_out_port: String,
    pub buffer_size: u32,
    pub sample_rate: u32,
    pub oversampling_factor: u32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            input_port: "system:capture_1".to_string(),
            output_left_port: "system:playback_1".to_string(),
            output_right_port: "system:playback_2".to_string(),
            metronome_out_port: "system:playback_1".to_string(),
            buffer_size: 128,
            sample_rate: 48000,
            oversampling_factor: 1,
        }
    }
}

impl std::fmt::Display for MidiSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(
            f,
            "Controller Name: {}",
            self.controller_name.as_deref().unwrap_or("None")
        )?;
        writeln!(f, "Mappings:")?;
        for mapping in &self.mappings {
            writeln!(f, "  {mapping:?}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MidiSettings {
    /// The name of the selected MIDI controller
    pub controller_name: Option<String>,
    /// MIDI input to preset mappings
    pub mappings: Vec<MidiMapping>,
}

fn default_nam_dir() -> String {
    "./nam".to_string()
}

#[allow(clippy::unsafe_derive_deserialize)] // unsafe is only for set_var, unrelated to Deserialize
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub audio: AudioSettings,
    pub midi: MidiSettings,
    pub recording_dir: String,
    pub ir_dir: String,
    #[serde(default = "default_nam_dir")]
    pub nam_dir: String,
    /// Read only as a source for the one-time import; presets live in the user folder (PS-4).
    pub preset_dir: String,
    /// Canonical folders already imported into the user preset folder, never read again.
    #[serde(default)]
    pub migrated_from: Vec<PathBuf>,
    pub ir_bypassed: bool,
    pub selected_preset: Option<String>,
    /// Legacy: the language now lives in `user.json`; kept only until it is moved there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<Language>,
    #[serde(default)]
    pub hotkeys: HotkeySettings,
    #[serde(default)]
    pub collapsed_stages: HashMap<String, Vec<bool>>,
    /// Tab the window was last on, reopened on next launch.
    #[serde(default)]
    pub active_tab: Tab,
    /// The palette; absent or unknown loads as Tokyo Night.
    #[serde(default)]
    pub color_theme: ColorTheme,
    /// The chosen UI zoom (ZM-1), never the step shown; anything unknown loads as 100 %.
    #[serde(default)]
    pub ui_zoom: UiZoom,
    /// Engine input trim in dB, per user, not per preset. Clamped to -30…+12 on use.
    #[serde(default)]
    pub input_trim_db: f32,
    /// Engine output trim in dB; the recorder follows it.
    #[serde(default)]
    pub output_trim_db: f32,
}

/// The session language from `user_file`, and what stays in `settings.language` (review C2).
/// Writes `user_file` only to migrate a legacy key into a file that holds no language yet.
pub fn resolve_language(
    legacy: Option<Language>,
    user_file: &Path,
) -> (Language, Option<Language>) {
    match (user_settings::load_language_from(user_file), legacy) {
        (Ok(Some(language)), _) => (language, None),
        (Ok(None), Some(language)) => match user_settings::save_language_to(user_file, language) {
            Ok(()) => {
                info!("Moved the language to {}", user_file.display());
                (language, None)
            }
            Err(e) => {
                error!("Could not move the language out of settings.json: {e}");
                (language, Some(language))
            }
        },
        (Ok(None), None) => (Language::default(), None),
        (Err(e), Some(language)) => {
            error!("Could not read the language, using settings.json's: {e}");
            (language, Some(language))
        }
        (Err(e), None) => {
            error!("Could not read the language, using English: {e}");
            (Language::default(), None)
        }
    }
}

/// How long the trims must be still before they are written to settings.json.
pub const TRIM_SAVE_DELAY: Duration = Duration::from_millis(500);

/// Holds a trim change back until it has been still for [`TRIM_SAVE_DELAY`], so a drag saves once.
#[derive(Debug, Default)]
pub struct TrimDebounce {
    pending: Option<((f32, f32), Instant)>,
}

impl TrimDebounce {
    /// `live` is the backend's `(input, output)` trims. Returns them once they differ from
    /// `settings` and have not moved for [`TRIM_SAVE_DELAY`].
    pub fn poll(
        &mut self,
        settings: &Settings,
        live: (f32, f32),
        now: Instant,
    ) -> Option<(f32, f32)> {
        if live == (settings.input_trim_db, settings.output_trim_db) {
            self.pending = None;
            return None;
        }
        match self.pending {
            Some((value, since)) if value == live => {
                if now.saturating_duration_since(since) < TRIM_SAVE_DELAY {
                    return None;
                }
                self.pending = None;
                Some(live)
            }
            _ => {
                self.pending = Some((live, now));
                None
            }
        }
    }
}

impl std::fmt::Display for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "------------------------------")?;

        writeln!(f, "Audio Settings:")?;
        writeln!(f, "{}", self.audio)?;

        writeln!(f, "MIDI Settings:")?;
        writeln!(f, "{}", self.midi)?;

        writeln!(f, "Hotkey Settings:")?;
        writeln!(f, "{}", self.hotkeys)?;

        writeln!(f, "Settings:")?;
        writeln!(f, "Recording Directory: {}", self.recording_dir)?;
        writeln!(f, "Impulse Response Directory: {}", self.ir_dir)?;
        writeln!(f, "NAM Directory: {}", self.nam_dir)?;
        writeln!(f, "Preset Directory: {}", self.preset_dir)?;
        writeln!(f, "IR Bypassed: {}", self.ir_bypassed)?;
        writeln!(
            f,
            "Selected Preset: {}",
            self.selected_preset.as_deref().unwrap_or("None")
        )?;
        if let Some(language) = self.language {
            writeln!(f, "Language (not yet in user.json): {language}")?;
        }
        writeln!(f, "Theme: {}", self.color_theme.key())?;
        writeln!(f, "Zoom: {}", self.ui_zoom)?;
        writeln!(f, "Input Trim: {:+.1} dB", self.input_trim_db)?;
        writeln!(f, "Output Trim: {:+.1} dB", self.output_trim_db)?;
        Ok(())
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            audio: AudioSettings::default(),
            midi: MidiSettings::default(),
            recording_dir: "./recordings".to_string(),
            ir_dir: "./impulse_responses".to_string(),
            nam_dir: default_nam_dir(),
            preset_dir: "./presets".to_string(),
            migrated_from: Vec::new(),
            ir_bypassed: false,
            selected_preset: None,
            language: None,
            hotkeys: HotkeySettings::default(),
            collapsed_stages: HashMap::new(),
            active_tab: Tab::default(),
            color_theme: ColorTheme::DEFAULT,
            ui_zoom: UiZoom::P100,
            input_trim_db: 0.0,
            output_trim_db: 0.0,
        }
    }
}

impl Settings {
    pub fn load() -> Result<Self> {
        Self::load_from(&Self::get_settings_path())
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::get_settings_path())
    }

    /// A file that exists but does not parse is copied to `settings.json.corrupt-<unix-secs>`
    /// before returning the error, so the next save on defaults cannot lose it.
    fn load_from(settings_path: &Path) -> Result<Self> {
        if settings_path.exists() {
            let contents = fs::read(settings_path).context("Failed to read settings file")?;
            match serde_json::from_slice(&contents) {
                Ok(settings) => {
                    debug!("Loaded settings from {}", settings_path.display());
                    Ok(settings)
                }
                Err(parse_err) => {
                    let backup = Self::backup_corrupt(settings_path)?;
                    Err(anyhow::Error::new(parse_err).context(format!(
                        "Failed to parse {}; the original is kept at {}",
                        settings_path.display(),
                        backup.display()
                    )))
                }
            }
        } else {
            info!("No settings file found, using defaults");
            let settings = Self::default();
            // Try to save defaults, but don't fail if we can't
            let _ = settings.save_to(settings_path);
            Ok(settings)
        }
    }

    fn backup_corrupt(settings_path: &Path) -> Result<PathBuf> {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut name = settings_path.file_name().unwrap_or_default().to_owned();
        name.push(format!(".corrupt-{secs}"));
        let backup = settings_path.with_file_name(name);
        fs::copy(settings_path, &backup).with_context(|| {
            format!(
                "Failed to parse {} and failed to back it up to {}",
                settings_path.display(),
                backup.display()
            )
        })?;
        Ok(backup)
    }

    /// Writes a sibling temp file and renames it over the target, so a crash mid-save
    /// never leaves a truncated settings file.
    fn save_to(&self, settings_path: &Path) -> Result<()> {
        // Ensure the config directory exists
        if let Some(parent) = settings_path.parent() {
            fs::create_dir_all(parent).context("Failed to create config directory")?;
        }

        let json = serde_json::to_string_pretty(self).context("Failed to serialize settings")?;

        let mut tmp_name = settings_path.file_name().unwrap_or_default().to_owned();
        tmp_name.push(format!(".tmp-{}", std::process::id()));
        let tmp_path = settings_path.with_file_name(tmp_name);
        let written = fs::File::create(&tmp_path)
            .and_then(|mut f| f.write_all(json.as_bytes()).and_then(|()| f.sync_all()))
            .and_then(|()| fs::rename(&tmp_path, settings_path));
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp_path);
            return Err(e).context("Failed to write settings file");
        }

        debug!("Saved settings to {}", settings_path.display());
        Ok(())
    }

    fn get_settings_path() -> PathBuf {
        const SETTINGS_FILENAME: &str = "settings.json";

        // Try to use XDG config directory on Linux
        if let Ok(config_dir) = std::env::var("XDG_CONFIG_HOME") {
            PathBuf::from(config_dir)
                .join("rustortion")
                .join(SETTINGS_FILENAME)
        } else if let Ok(home) = std::env::var("HOME") {
            PathBuf::from(home)
                .join(".config")
                .join("rustortion")
                .join(SETTINGS_FILENAME)
        } else {
            // Fallback to current directory
            PathBuf::from(".").join(SETTINGS_FILENAME)
        }
    }

    /// Half the deal of working with PipeWire JACK is setting the right environment variables
    pub fn apply_to_environment(&self) {
        unsafe {
            // Try and configure PipeWire JACK settings
            std::env::set_var("PIPEWIRE_LATENCY", self.get_pipewire_latency());
            if std::env::var("JACK_PROMISCUOUS_SERVER").is_err() {
                std::env::set_var("JACK_PROMISCUOUS_SERVER", "pipewire");
            }
        }
    }

    fn get_pipewire_latency(&self) -> String {
        format!("{}/{}", self.audio.buffer_size, self.audio.sample_rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORRUPT: &[u8] = b"{ \"audio\": { \"input_port\": \"my:in\", truncated";

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn backups_in(dir: &Path) -> Vec<PathBuf> {
        names_in(dir)
            .into_iter()
            .filter(|n| n.starts_with("settings.json.corrupt-"))
            .map(|n| dir.join(n))
            .collect()
    }

    fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    #[test]
    fn invalid_settings_are_backed_up_before_anything_can_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, CORRUPT).unwrap();

        let before = now_secs();
        let err = Settings::load_from(&path).expect_err("corrupt JSON must not load");
        let after = now_secs();

        let backups = backups_in(dir.path());
        assert_eq!(backups.len(), 1, "one backup: {:?}", names_in(dir.path()));
        let backup = &backups[0];
        assert_eq!(
            fs::read(backup).unwrap(),
            CORRUPT,
            "backup holds the original"
        );
        let secs: u64 = backup
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .trim_start_matches("settings.json.corrupt-")
            .parse()
            .expect("suffix is unix seconds");
        assert!((before..=after).contains(&secs));
        assert!(
            format!("{err:#}").contains(&backup.display().to_string()),
            "the error names the backup: {err:#}"
        );

        // The routine save that follows on defaults leaves the backup alone.
        Settings::default().save_to(&path).unwrap();
        assert_eq!(fs::read(backup).unwrap(), CORRUPT);
        assert_eq!(backups_in(dir.path()).len(), 1);
    }

    #[test]
    fn non_utf8_settings_count_as_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(Settings::load_from(&path).is_err());
        assert_eq!(backups_in(dir.path()).len(), 1);
    }

    #[test]
    fn valid_settings_round_trip_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut settings = Settings::default();
        settings.audio.input_port = "my:in".to_owned();
        settings.midi.controller_name = Some("Pedal".to_owned());
        settings.selected_preset = Some("Lead".to_owned());
        settings.save_to(&path).unwrap();

        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded.audio.input_port, "my:in");
        assert_eq!(loaded.midi.controller_name.as_deref(), Some("Pedal"));
        assert_eq!(loaded.selected_preset.as_deref(), Some("Lead"));
        assert_eq!(
            serde_json::to_string(&loaded).unwrap(),
            serde_json::to_string(&settings).unwrap()
        );
        assert!(backups_in(dir.path()).is_empty());
    }

    #[test]
    fn save_replaces_the_file_instead_of_rewriting_it_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rustortion").join("settings.json");
        Settings::default().save_to(&path).unwrap();
        let old = fs::read(&path).unwrap();
        // A hard link keeps the old inode: an in-place write would change it, a rename does not.
        let snapshot = dir.path().join("snapshot");
        fs::hard_link(&path, &snapshot).unwrap();

        let settings = Settings {
            preset_dir: "./elsewhere".to_owned(),
            ..Settings::default()
        };
        settings.save_to(&path).unwrap();

        assert_eq!(fs::read(&snapshot).unwrap(), old);
        assert_eq!(names_in(path.parent().unwrap()), ["settings.json"]);
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["preset_dir"], "./elsewhere");
    }

    #[test]
    fn color_theme_survives_a_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let settings = Settings {
            color_theme: ColorTheme::Rail,
            ..Settings::default()
        };
        settings.save_to(&path).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["color_theme"], "rail");
        assert_eq!(
            Settings::load_from(&path).unwrap().color_theme,
            ColorTheme::Rail
        );
    }

    #[test]
    fn settings_from_before_the_theme_picker_load_tokyo_night() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut json = serde_json::to_value(Settings::default()).unwrap();
        json.as_object_mut().unwrap().remove("color_theme");
        json["language"] = "zh-CN".into();
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();

        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded.color_theme, ColorTheme::TokyoNight);
        assert_eq!(
            loaded.language,
            Some(Language::ZhCn),
            "the rest still loads"
        );
        assert!(backups_in(dir.path()).is_empty());

        // A name from a newer build loads too, as the default.
        json["color_theme"] = "solarized".into();
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        assert_eq!(
            Settings::load_from(&path).unwrap().color_theme,
            ColorTheme::TokyoNight
        );
    }

    #[test]
    fn ui_zoom_survives_a_save_and_load_as_the_integer_percent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let settings = Settings {
            ui_zoom: UiZoom::P150,
            ..Settings::default()
        };
        settings.save_to(&path).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["ui_zoom"], 150);
        assert_eq!(Settings::load_from(&path).unwrap().ui_zoom, UiZoom::P150);
    }

    /// Review C5: a missing or bad `ui_zoom` is 100 % and never costs the rest of the file.
    #[test]
    fn a_missing_or_unknown_ui_zoom_loads_as_100_with_the_rest_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut json = serde_json::to_value(Settings {
            color_theme: ColorTheme::Rail,
            preset_dir: "./mine".to_owned(),
            ..Settings::default()
        })
        .unwrap();
        json.as_object_mut().unwrap().remove("ui_zoom");
        let values = [
            None,
            Some(serde_json::json!(137)),
            Some(serde_json::json!("big")),
            Some(serde_json::json!(175)),
            Some(serde_json::json!(125.0)),
            Some(serde_json::Value::Null),
        ];
        for value in values {
            if let Some(v) = &value {
                json["ui_zoom"] = v.clone();
            }
            fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
            let loaded = Settings::load_from(&path).unwrap();
            assert_eq!(loaded.ui_zoom, UiZoom::P100, "{value:?}");
            assert_eq!(loaded.color_theme, ColorTheme::Rail, "{value:?}");
            assert_eq!(loaded.preset_dir, "./mine", "{value:?}");
        }
        assert!(backups_in(dir.path()).is_empty(), "no .corrupt copy");
    }

    #[test]
    fn trims_survive_a_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let settings = Settings {
            input_trim_db: -12.5,
            output_trim_db: 6.0,
            ..Settings::default()
        };
        settings.save_to(&path).unwrap();
        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!(loaded.input_trim_db, -12.5);
        assert_eq!(loaded.output_trim_db, 6.0);
    }

    #[test]
    fn settings_from_before_the_trims_load_them_at_0_db() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut json = serde_json::to_value(Settings::default()).unwrap();
        let obj = json.as_object_mut().unwrap();
        obj.remove("input_trim_db");
        obj.remove("output_trim_db");
        obj.insert("preset_dir".into(), "./mine".into());
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();

        let loaded = Settings::load_from(&path).unwrap();
        assert_eq!((loaded.input_trim_db, loaded.output_trim_db), (0.0, 0.0));
        assert_eq!(loaded.preset_dir, "./mine", "the rest still loads");
        assert!(backups_in(dir.path()).is_empty());
    }

    #[test]
    fn trim_debounce_saves_once_the_trims_are_still() {
        let settings = Settings::default();
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut debounce = TrimDebounce::default();

        assert_eq!(debounce.poll(&settings, (0.0, 0.0), t0), None, "unchanged");
        // A drag: the value moves every 20 ms tick, so nothing is written.
        for (i, n) in (0..40_u16).zip((20..).step_by(20)) {
            let live = (-0.5 * f32::from(i + 1), 0.0);
            assert_eq!(debounce.poll(&settings, live, ms(n)), None, "moving");
        }
        // Released at -20 dB at 800 ms: still for 480 ms is not enough, 500 ms is.
        assert_eq!(debounce.poll(&settings, (-20.0, 0.0), ms(1280)), None);
        assert_eq!(
            debounce.poll(&settings, (-20.0, 0.0), ms(1300)),
            Some((-20.0, 0.0))
        );

        let saved = Settings {
            input_trim_db: -20.0,
            ..Settings::default()
        };
        assert_eq!(
            debounce.poll(&saved, (-20.0, 0.0), ms(2000)),
            None,
            "equal to settings"
        );
        // Moved back to what is saved before the delay ran out: nothing to write.
        assert_eq!(debounce.poll(&saved, (-19.5, 0.0), ms(2020)), None);
        assert_eq!(debounce.poll(&saved, (-20.0, 0.0), ms(2040)), None);
        assert_eq!(debounce.poll(&saved, (-20.0, 0.0), ms(3000)), None);
        // The output trim counts too.
        assert_eq!(debounce.poll(&saved, (-20.0, 3.0), ms(4000)), None);
        assert_eq!(
            debounce.poll(&saved, (-20.0, 3.0), ms(4500)),
            Some((-20.0, 3.0))
        );
    }

    /// PS-4: settings written before the one-time import load with nothing imported yet.
    #[test]
    fn settings_without_migrated_from_load_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut json = serde_json::to_value(Settings::default()).unwrap();
        json.as_object_mut().unwrap().remove("migrated_from");
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        assert!(Settings::load_from(&path).unwrap().migrated_from.is_empty());

        let settings = Settings {
            migrated_from: vec![PathBuf::from("/old/presets")],
            ..Settings::default()
        };
        settings.save_to(&path).unwrap();
        assert_eq!(
            Settings::load_from(&path).unwrap().migrated_from,
            [PathBuf::from("/old/presets")]
        );
    }

    fn load_with_language(dir: &Path, language: Option<&str>) -> Settings {
        let path = dir.join("settings.json");
        let mut json = serde_json::to_value(Settings::default()).unwrap();
        if let Some(language) = language {
            json["language"] = language.into();
        }
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        Settings::load_from(&path).unwrap()
    }

    #[test]
    fn the_legacy_language_key_loads_as_an_option() {
        let dir = tempfile::tempdir().unwrap();
        for (stored, expected) in [
            (Some("zh-CN"), Some(Language::ZhCn)),
            (Some("Chinese"), Some(Language::ZhCn)),
            (Some("English"), Some(Language::English)),
            (None, None),
        ] {
            assert_eq!(
                load_with_language(dir.path(), stored).language,
                expected,
                "{stored:?}"
            );
        }
        assert!(backups_in(dir.path()).is_empty());
    }

    #[test]
    fn saving_without_a_language_writes_no_language_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        Settings::default().save_to(&path).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(json.get("language").is_none(), "{json}");

        let legacy = Settings {
            language: Some(Language::ZhCn),
            ..Settings::default()
        };
        legacy.save_to(&path).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["language"], "zh-CN", "a pending legacy key is kept");
    }

    fn user_json(dir: &Path) -> PathBuf {
        dir.join("rustortion").join("user.json")
    }

    #[test]
    fn resolve_prefers_a_valid_user_file_and_drops_the_legacy_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = user_json(dir.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, br#"{"language":"English","zoom":1.5}"#).unwrap();
        let before = fs::read(&path).unwrap();

        assert_eq!(
            resolve_language(Some(Language::ZhCn), &path),
            (Language::English, None)
        );
        assert_eq!(fs::read(&path).unwrap(), before, "nothing written");
    }

    #[test]
    fn resolve_migrates_the_legacy_key_into_a_file_without_a_language() {
        // Missing file: created.
        let dir = tempfile::tempdir().unwrap();
        let path = user_json(dir.path());
        assert_eq!(
            resolve_language(Some(Language::ZhCn), &path),
            (Language::ZhCn, None)
        );
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({ "language": "zh-CN" }));

        // A valid object without the key: merged, other keys kept.
        fs::write(&path, br#"{"zoom":1.25}"#).unwrap();
        assert_eq!(
            resolve_language(Some(Language::ZhCn), &path),
            (Language::ZhCn, None)
        );
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "language": "zh-CN", "zoom": 1.25 })
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_keeps_the_legacy_key_when_the_migration_cannot_write() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = user_json(dir.path());
        let folder = path.parent().unwrap();
        fs::create_dir(folder).unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
        // Root ignores the mode: nothing to prove there.
        let probe_ok = fs::write(folder.join("probe"), b"").is_ok();

        // No `user.json` reads as `Ok(None)`, so resolve takes the migrate branch and its write fails.
        let read = user_settings::load_language_from(&path);
        let result = resolve_language(Some(Language::ZhCn), &path);
        let written = path.exists();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        if probe_ok {
            return;
        }
        assert!(matches!(read, Ok(None)), "{read:?}");
        assert_eq!(result, (Language::ZhCn, Some(Language::ZhCn)));
        assert!(!written, "no user.json");
    }

    #[test]
    fn resolve_without_a_file_or_a_legacy_key_is_english_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = user_json(dir.path());
        assert_eq!(resolve_language(None, &path), (Language::English, None));
        assert!(!path.exists(), "nothing written");
    }

    #[test]
    fn resolve_uses_and_keeps_the_legacy_key_over_an_unreadable_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = user_json(dir.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{ broken").unwrap();

        assert_eq!(
            resolve_language(Some(Language::ZhCn), &path),
            (Language::ZhCn, Some(Language::ZhCn))
        );
        assert_eq!(fs::read(&path).unwrap(), b"{ broken", "nothing written");
        assert_eq!(names_in(path.parent().unwrap()), ["user.json"], "no backup");
    }

    #[test]
    fn resolve_an_unreadable_file_without_a_legacy_key_is_english() {
        let dir = tempfile::tempdir().unwrap();
        let path = user_json(dir.path());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, br#"{"language":"Klingon"}"#).unwrap();

        assert_eq!(resolve_language(None, &path), (Language::English, None));
        assert_eq!(fs::read(&path).unwrap(), br#"{"language":"Klingon"}"#);
    }

    #[test]
    fn missing_settings_load_defaults_and_save_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let settings = Settings::load_from(&path).unwrap();
        assert_eq!(settings.preset_dir, Settings::default().preset_dir);
        assert!(path.exists(), "defaults are written on first launch");
        assert!(backups_in(dir.path()).is_empty());
    }
}
