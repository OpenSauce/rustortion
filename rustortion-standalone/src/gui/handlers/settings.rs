use iced::widget::operation::scroll_to;
use iced::widget::scrollable::AbsoluteOffset;
use iced::{Element, Task};
use log::{debug, error};

use crate::audio::manager::Manager;
use crate::gui::components::dialogs::settings::{
    JackStatus, SettingsDialog, SheetContext, apply_audio_rows,
};
use crate::i18n;
use crate::settings::{AudioSettings, Settings};
use rustortion_ui::components::dialogs::settings::BODY_ID;
use rustortion_ui::messages::{Message, SettingsMessage};

/// What the Settings sheet needs from outside the GUI: JACK in the app, a fake in tests.
pub trait SettingsHost {
    /// Input ports, then output ports.
    fn ports(&self) -> (Vec<String>, Vec<String>);
    fn jack_status(&self) -> JackStatus;
    fn apply_audio(&mut self, audio: AudioSettings);
    fn rescan_nam_models(&mut self, dir: &str) -> Result<usize, String>;
    fn save(&mut self, settings: &Settings);
    /// Writes the per-user `user.json`.
    fn save_language(&mut self, language: i18n::Language) -> Result<(), String>;
    fn open_folder(&mut self, path: &str);
}

/// The running app: the audio manager, `settings.json` and the file manager.
pub struct LiveHost<'a>(pub &'a mut Manager);

impl SettingsHost for LiveHost<'_> {
    fn ports(&self) -> (Vec<String>, Vec<String>) {
        (
            self.0.get_available_inputs(),
            self.0.get_available_outputs(),
        )
    }

    fn jack_status(&self) -> JackStatus {
        JackStatus {
            sample_rate: self.0.sample_rate(),
            buffer_size: self.0.buffer_size(),
        }
    }

    fn apply_audio(&mut self, audio: AudioSettings) {
        if let Err(e) = self.0.apply_settings(audio) {
            error!("Failed to apply audio settings: {e}");
        }
    }

    fn rescan_nam_models(&mut self, dir: &str) -> Result<usize, String> {
        self.0.rescan_nam_models(dir)
    }

    fn save(&mut self, settings: &Settings) {
        if let Err(e) = settings.save() {
            error!("Failed to save settings: {e}");
        }
    }

    fn save_language(&mut self, language: i18n::Language) -> Result<(), String> {
        rustortion_ui::user_settings::save_language(language).map_err(|e| e.to_string())
    }

    fn open_folder(&mut self, path: &str) {
        rustortion_ui::platform::open_directory(std::path::Path::new(path));
    }
}

/// See [`SettingsHandler::unapplied`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unapplied {
    pub audio: bool,
    pub models_path: bool,
}

pub struct SettingsHandler {
    dialog: SettingsDialog,
}

impl SettingsHandler {
    pub fn new(audio_settings: &AudioSettings) -> Self {
        Self {
            dialog: SettingsDialog::new(audio_settings),
        }
    }

    pub fn handle(
        &mut self,
        message: SettingsMessage,
        settings: &mut Settings,
        host: &mut impl SettingsHost,
    ) -> Task<Message> {
        match message {
            SettingsMessage::Open => {
                let (inputs, outputs) = host.ports();
                self.dialog.show(
                    &settings.audio,
                    settings.nam_dir.clone(),
                    inputs,
                    outputs,
                    host.jack_status(),
                );
            }
            SettingsMessage::RefreshPorts => {
                let (inputs, outputs) = host.ports();
                self.dialog.refresh(inputs, outputs, host.jack_status());
            }
            SettingsMessage::Close => {
                self.dialog.hide();
            }
            SettingsMessage::Apply => {
                // The five Audio rows only: the factor applies live, the path on Enter / Rescan.
                apply_audio_rows(&mut settings.audio, self.dialog.pending());
                host.apply_audio(settings.audio.clone());
                host.save(settings);
                self.dialog.hide();
                debug!("Audio settings applied successfully");
            }
            SettingsMessage::InputPortChanged(p) => self.dialog.pending_mut().input_port = p,
            SettingsMessage::OutputLeftPortChanged(p) => {
                self.dialog.pending_mut().output_left_port = p;
            }
            SettingsMessage::OutputRightPortChanged(p) => {
                self.dialog.pending_mut().output_right_port = p;
            }
            SettingsMessage::BufferSizeChanged(x) => self.dialog.pending_mut().buffer_size = x,
            SettingsMessage::SampleRateChanged(x) => self.dialog.pending_mut().sample_rate = x,
            SettingsMessage::NamDirChanged(dir) => self.dialog.set_nam_dir(dir),
            SettingsMessage::RescanNamModels => {
                let nam_dir = self.dialog.nam_dir().to_owned();
                match host.rescan_nam_models(&nam_dir) {
                    Ok(count) => {
                        // Persist the directory so the new path survives a restart.
                        settings.nam_dir = nam_dir;
                        host.save(settings);
                        debug!("Rescanned NAM models: {count} found");
                    }
                    Err(e) => error!("{e}"),
                }
            }
            SettingsMessage::OpenRecordingsFolder => host.open_folder(&settings.recording_dir),
            SettingsMessage::Scrolled(offset) => self.dialog.set_scroll(offset),
            SettingsMessage::LanguageChanged(lang) => {
                i18n::set_language(lang);
                match host.save_language(lang) {
                    // `user.json` is the source now; the legacy key goes at the next save.
                    Ok(()) => settings.language = None,
                    // Still on the legacy key (review C4): keep it current there instead.
                    Err(e) if settings.language.is_some() => {
                        error!("Failed to save the language, kept in settings.json: {e}");
                        settings.language = Some(lang);
                        host.save(settings);
                    }
                    Err(e) => error!("Failed to save the language: {e}"),
                }
            }
        }

        Task::none()
    }

    /// Hides the sheet behind a child sheet it opened, keeping its edits (SE-8).
    pub const fn suspend(&mut self) {
        self.dialog.hide();
    }

    /// Shows the sheet again as it was, scrolled where it was.
    pub fn resume(&mut self) -> Task<Message> {
        self.dialog.resume();
        let AbsoluteOffset { x, y } = self.dialog.scroll();
        scroll_to(
            BODY_ID,
            AbsoluteOffset {
                x: Some(x),
                y: Some(y),
            },
        )
    }

    pub fn view(&self, ctx: &SheetContext<'_>) -> Option<Element<'_, Message>> {
        self.dialog.view(ctx)
    }

    pub const fn is_visible(&self) -> bool {
        self.dialog.is_visible()
    }

    /// What the open sheet holds that `settings` does not: Audio edits not applied, and a
    /// models path typed but not committed (SE-9). `None` while the sheet is closed.
    pub fn unapplied(&self, settings: &Settings) -> Option<Unapplied> {
        self.is_visible().then(|| Unapplied {
            audio: self.dialog.audio_dirty(&settings.audio),
            models_path: self.dialog.nam_dir() != settings.nam_dir,
        })
    }

    #[cfg(test)]
    pub const fn dialog(&self) -> &SettingsDialog {
        &self.dialog
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Records what the sheet asked of the outside world; never touches JACK or disk.
    #[derive(Default)]
    pub struct FakeHost {
        pub applied: Vec<AudioSettings>,
        pub saved: Vec<Settings>,
        pub scanned: Vec<String>,
        pub opened: Vec<String>,
        /// Every rescan fails, as on a path that is not a folder.
        pub rescan_fails: bool,
        /// `save_language` calls, in order.
        pub languages: Vec<i18n::Language>,
        /// Every `save_language` fails, as on an unwritable config folder.
        pub language_fails: bool,
    }

    impl SettingsHost for FakeHost {
        fn ports(&self) -> (Vec<String>, Vec<String>) {
            (vec!["in".into()], vec!["l".into(), "r".into()])
        }
        fn jack_status(&self) -> JackStatus {
            JackStatus {
                sample_rate: 48_000,
                buffer_size: 256,
            }
        }
        fn apply_audio(&mut self, audio: AudioSettings) {
            self.applied.push(audio);
        }
        fn rescan_nam_models(&mut self, dir: &str) -> Result<usize, String> {
            self.scanned.push(dir.to_owned());
            if self.rescan_fails {
                Err(format!("Failed to rescan NAM directory '{dir}'"))
            } else {
                Ok(3)
            }
        }
        fn save(&mut self, settings: &Settings) {
            self.saved.push(settings.clone());
        }
        fn save_language(&mut self, language: i18n::Language) -> Result<(), String> {
            self.languages.push(language);
            if self.language_fails {
                Err("read-only".to_owned())
            } else {
                Ok(())
            }
        }
        fn open_folder(&mut self, path: &str) {
            self.opened.push(path.to_owned());
        }
    }

    pub fn saved_settings() -> Settings {
        Settings {
            nam_dir: "/saved/nam".to_owned(),
            recording_dir: "/saved/rec".to_owned(),
            ..Settings::default()
        }
    }

    fn send(
        handler: &mut SettingsHandler,
        settings: &mut Settings,
        host: &mut FakeHost,
        messages: impl IntoIterator<Item = SettingsMessage>,
    ) {
        for message in messages {
            let _ = handler.handle(message, settings, host);
        }
    }

    #[test]
    fn apply_after_a_live_factor_change_keeps_the_factor_and_the_saved_path() {
        let mut settings = saved_settings();
        let mut host = FakeHost::default();
        let mut handler = SettingsHandler::new(&settings.audio);
        send(
            &mut handler,
            &mut settings,
            &mut host,
            [
                SettingsMessage::Open,
                SettingsMessage::BufferSizeChanged(1024),
                SettingsMessage::NamDirChanged("/typed/nam".into()),
            ],
        );
        // The Engine row applies at once; the app mirrors it into `settings.audio` (SE-6).
        settings.audio.oversampling_factor = 8;
        send(
            &mut handler,
            &mut settings,
            &mut host,
            [SettingsMessage::Apply],
        );

        assert_eq!(settings.audio.buffer_size, 1024);
        assert_eq!(settings.audio.oversampling_factor, 8, "SE-5");
        assert_eq!(
            settings.nam_dir, "/saved/nam",
            "SE-5: Apply leaves the path"
        );
        let applied = host.applied.last().expect("the manager got the rows");
        assert_eq!(
            (applied.buffer_size, applied.oversampling_factor),
            (1024, 8)
        );
        assert_eq!(
            host.saved.last().map(|s| s.audio.oversampling_factor),
            Some(8)
        );
        assert!(host.scanned.is_empty(), "Apply does not rescan");
        assert!(!handler.is_visible(), "Apply closes the sheet");
    }

    #[test]
    fn the_models_path_commits_on_rescan_only() {
        let mut settings = saved_settings();
        let mut host = FakeHost::default();
        let mut handler = SettingsHandler::new(&settings.audio);
        send(
            &mut handler,
            &mut settings,
            &mut host,
            [
                SettingsMessage::Open,
                SettingsMessage::NamDirChanged("/typed".into()),
                SettingsMessage::NamDirChanged("/typed/nam".into()),
            ],
        );
        assert_eq!(settings.nam_dir, "/saved/nam", "typing alone saves nothing");
        assert!(host.saved.is_empty() && host.scanned.is_empty());

        send(
            &mut handler,
            &mut settings,
            &mut host,
            [SettingsMessage::Close],
        );
        assert_eq!(
            settings.nam_dir, "/saved/nam",
            "Close discards the typed path"
        );

        // Rescan Models and Enter in the field send the same message (SE-10).
        send(
            &mut handler,
            &mut settings,
            &mut host,
            [
                SettingsMessage::Open,
                SettingsMessage::NamDirChanged("/typed/nam".into()),
                SettingsMessage::RescanNamModels,
            ],
        );
        assert_eq!(host.scanned, ["/typed/nam"]);
        assert_eq!(settings.nam_dir, "/typed/nam");
        assert_eq!(
            host.saved.last().map(|s| s.nam_dir.as_str()),
            Some("/typed/nam")
        );
        assert!(handler.is_visible(), "a rescan keeps the sheet open");
    }

    #[test]
    fn refresh_ports_keeps_pending_edits() {
        let mut settings = saved_settings();
        let mut host = FakeHost::default();
        let mut handler = SettingsHandler::new(&settings.audio);
        send(
            &mut handler,
            &mut settings,
            &mut host,
            [
                SettingsMessage::Open,
                SettingsMessage::SampleRateChanged(96_000),
                SettingsMessage::RefreshPorts,
            ],
        );
        assert_eq!(handler.dialog().pending().sample_rate, 96_000);
        assert!(host.applied.is_empty());
    }

    #[test]
    fn a_failed_rescan_stores_nothing() {
        let mut settings = saved_settings();
        let mut host = FakeHost {
            rescan_fails: true,
            ..FakeHost::default()
        };
        let mut handler = SettingsHandler::new(&settings.audio);
        send(
            &mut handler,
            &mut settings,
            &mut host,
            [
                SettingsMessage::Open,
                SettingsMessage::NamDirChanged("/bad".into()),
                SettingsMessage::RescanNamModels,
            ],
        );
        assert_eq!(host.scanned, ["/bad"], "the rescan was tried");
        assert_eq!(settings.nam_dir, "/saved/nam");
        assert!(host.saved.is_empty(), "nothing written");
        assert!(handler.is_visible(), "the sheet stays open");
        assert_eq!(
            handler.dialog().nam_dir(),
            "/bad",
            "the typed path stays to fix"
        );
    }

    // English picks only: the language is process-global and other tests here read English.
    #[test]
    fn a_language_pick_writes_user_json_and_drops_the_legacy_key() {
        use i18n::Language;
        for legacy in [None, Some(Language::ZhCn)] {
            let mut settings = Settings {
                language: legacy,
                ..saved_settings()
            };
            let mut host = FakeHost::default();
            let mut handler = SettingsHandler::new(&settings.audio);
            send(
                &mut handler,
                &mut settings,
                &mut host,
                [SettingsMessage::LanguageChanged(Language::English)],
            );
            assert_eq!(host.languages, [Language::English], "{legacy:?}");
            assert_eq!(settings.language, None, "{legacy:?}");
            assert!(
                host.saved.is_empty(),
                "{legacy:?}: settings.json not written"
            );
        }
    }

    #[test]
    fn a_failed_language_write_falls_back_to_the_legacy_key_only_while_it_is_set() {
        use i18n::Language;
        // Migration pending: the legacy key is still the source, so it follows the pick.
        let mut settings = Settings {
            language: Some(Language::ZhCn),
            ..saved_settings()
        };
        let mut host = FakeHost {
            language_fails: true,
            ..FakeHost::default()
        };
        let mut handler = SettingsHandler::new(&settings.audio);
        send(
            &mut handler,
            &mut settings,
            &mut host,
            [SettingsMessage::LanguageChanged(Language::English)],
        );
        assert_eq!(host.languages, [Language::English]);
        assert_eq!(settings.language, Some(Language::English));
        assert_eq!(
            host.saved.last().map(|s| s.language),
            Some(Some(Language::English))
        );

        // `user.json` is the source: the key is never re-added.
        let mut settings = saved_settings();
        let mut host = FakeHost {
            language_fails: true,
            ..FakeHost::default()
        };
        send(
            &mut handler,
            &mut settings,
            &mut host,
            [SettingsMessage::LanguageChanged(Language::English)],
        );
        assert_eq!(host.languages, [Language::English]);
        assert_eq!(settings.language, None);
        assert!(host.saved.is_empty());
    }

    #[test]
    fn open_folder_opens_the_saved_recordings_dir() {
        let mut settings = saved_settings();
        let mut host = FakeHost::default();
        let mut handler = SettingsHandler::new(&settings.audio);
        send(
            &mut handler,
            &mut settings,
            &mut host,
            [SettingsMessage::Open, SettingsMessage::OpenRecordingsFolder],
        );
        assert_eq!(host.opened, ["/saved/rec"]);
    }
}
