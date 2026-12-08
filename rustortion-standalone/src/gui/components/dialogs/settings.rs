use iced::Element;
use iced::widget::scrollable::AbsoluteOffset;

use crate::settings::{AudioSettings, Settings};
use rustortion_core::preset::stage_config::StageConfig;
use rustortion_ui::components::dialogs::settings::{SettingsView, nam_note};
use rustortion_ui::messages::Message;
use rustortion_ui::theme::ColorTheme;
use rustortion_ui::zoom::ZoomState;

/// Actual JACK settings as reported by the server
#[derive(Debug, Clone, Default)]
pub struct JackStatus {
    pub sample_rate: usize,
    pub buffer_size: usize,
}

/// What the sheet reads from the app each frame besides its own state.
pub struct SheetContext<'a> {
    /// What is applied and saved.
    pub settings: &'a Settings,
    pub theme: ColorTheme,
    pub zoom: ZoomState,
    pub oversampling_factor: u32,
    pub stages: &'a [StageConfig],
}

/// The five Audio rows, the only fields Apply writes (SE-5).
fn audio_rows(s: &AudioSettings) -> (&str, &str, &str, u32, u32) {
    (
        &s.input_port,
        &s.output_left_port,
        &s.output_right_port,
        s.buffer_size,
        s.sample_rate,
    )
}

/// Copies the five Audio rows into `applied`; the factor and the metronome port stay.
pub fn apply_audio_rows(applied: &mut AudioSettings, pending: &AudioSettings) {
    applied.input_port.clone_from(&pending.input_port);
    applied
        .output_left_port
        .clone_from(&pending.output_left_port);
    applied
        .output_right_port
        .clone_from(&pending.output_right_port);
    applied.buffer_size = pending.buffer_size;
    applied.sample_rate = pending.sample_rate;
}

/// User Settings
pub struct SettingsDialog {
    temp_settings: AudioSettings,
    /// Working copy of the NAM models directory, staged until Enter or Rescan.
    temp_nam_dir: String,
    available_inputs: Vec<String>,
    available_outputs: Vec<String>,
    show_dialog: bool,
    jack_status: JackStatus,
    /// Where the body is scrolled, put back when a child sheet returns (SE-8).
    scroll: AbsoluteOffset,
}

impl SettingsDialog {
    pub fn new(settings: &AudioSettings) -> Self {
        Self {
            temp_settings: settings.clone(),
            temp_nam_dir: String::new(),
            available_inputs: Vec::new(),
            available_outputs: Vec::new(),
            show_dialog: false,
            jack_status: JackStatus::default(),
            scroll: AbsoluteOffset::default(),
        }
    }

    /// Opens the sheet on the applied settings, scrolled to the top.
    pub fn show(
        &mut self,
        current_settings: &AudioSettings,
        nam_dir: String,
        inputs: Vec<String>,
        outputs: Vec<String>,
        jack_status: JackStatus,
    ) {
        self.temp_settings = current_settings.clone();
        self.temp_nam_dir = nam_dir;
        self.scroll = AbsoluteOffset::default();
        self.refresh(inputs, outputs, jack_status);
        self.show_dialog = true;
    }

    /// New port lists and JACK values; pending edits stay.
    pub fn refresh(&mut self, inputs: Vec<String>, outputs: Vec<String>, jack_status: JackStatus) {
        self.available_inputs = inputs;
        self.available_outputs = outputs;
        self.jack_status = jack_status;

        // Add the current selections if they're not in the lists
        if !self
            .available_inputs
            .contains(&self.temp_settings.input_port)
        {
            self.available_inputs
                .push(self.temp_settings.input_port.clone());
        }
        if !self
            .available_outputs
            .contains(&self.temp_settings.output_left_port)
        {
            self.available_outputs
                .push(self.temp_settings.output_left_port.clone());
        }
        if !self
            .available_outputs
            .contains(&self.temp_settings.output_right_port)
        {
            self.available_outputs
                .push(self.temp_settings.output_right_port.clone());
        }
    }

    /// Hides the sheet; its pending state stays until the next `show`.
    pub const fn hide(&mut self) {
        self.show_dialog = false;
    }

    /// Shows the sheet again as it was hidden, edits and all.
    pub const fn resume(&mut self) {
        self.show_dialog = true;
    }

    pub const fn is_visible(&self) -> bool {
        self.show_dialog
    }

    pub const fn pending(&self) -> &AudioSettings {
        &self.temp_settings
    }

    pub const fn pending_mut(&mut self) -> &mut AudioSettings {
        &mut self.temp_settings
    }

    pub fn nam_dir(&self) -> &str {
        &self.temp_nam_dir
    }

    pub fn set_nam_dir(&mut self, dir: String) {
        self.temp_nam_dir = dir;
    }

    pub const fn scroll(&self) -> AbsoluteOffset {
        self.scroll
    }

    pub const fn set_scroll(&mut self, offset: AbsoluteOffset) {
        self.scroll = offset;
    }

    /// An Audio row differs from what is applied: `Not applied yet`, and Apply enabled.
    pub fn audio_dirty(&self, applied: &AudioSettings) -> bool {
        audio_rows(&self.temp_settings) != audio_rows(applied)
    }

    /// The sheet; the Theme row sends the shared `ThemeChanged`, so it applies at once (P-2).
    /// JACK's values are compared with the applied request, as the mockups show.
    pub fn view(&self, ctx: &SheetContext<'_>) -> Option<Element<'static, Message>> {
        self.show_dialog.then(|| {
            let applied = &ctx.settings.audio;
            let model_rate = |key: &str| {
                rustortion_core::nam::registry::get(key).map(|m| m.expected_sample_rate() as u32)
            };
            let engine_rate =
                (self.jack_status.sample_rate as u32).saturating_mul(ctx.oversampling_factor);
            SettingsView {
                jack_sample_rate: self.jack_status.sample_rate,
                jack_buffer_size: self.jack_status.buffer_size,
                requested_sample_rate: applied.sample_rate,
                requested_buffer_size: applied.buffer_size,
                sample_rate: self.temp_settings.sample_rate,
                buffer_size: self.temp_settings.buffer_size,
                inputs: self.available_inputs.clone(),
                outputs: self.available_outputs.clone(),
                input_port: self.temp_settings.input_port.clone(),
                output_left_port: self.temp_settings.output_left_port.clone(),
                output_right_port: self.temp_settings.output_right_port.clone(),
                audio_dirty: self.audio_dirty(applied),
                oversampling_factor: ctx.oversampling_factor,
                nam_note: nam_note(ctx.stages, engine_rate, &model_rate),
                nam_dir: self.temp_nam_dir.clone(),
                nam_dir_dirty: self.temp_nam_dir != ctx.settings.nam_dir,
                recording_dir: ctx.settings.recording_dir.clone(),
                theme: ctx.theme,
                zoom: ctx.zoom,
            }
            .view()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio(factor: u32) -> AudioSettings {
        AudioSettings {
            oversampling_factor: factor,
            ..AudioSettings::default()
        }
    }

    #[test]
    fn apply_copies_the_five_audio_rows_and_nothing_else() {
        let mut applied = audio(4);
        applied.metronome_out_port = "system:playback_9".to_owned();
        let pending = AudioSettings {
            input_port: "in".to_owned(),
            output_left_port: "l".to_owned(),
            output_right_port: "r".to_owned(),
            metronome_out_port: "m".to_owned(),
            buffer_size: 512,
            sample_rate: 96_000,
            oversampling_factor: 1,
        };
        apply_audio_rows(&mut applied, &pending);
        assert_eq!(
            (
                applied.input_port.as_str(),
                applied.output_left_port.as_str(),
                applied.output_right_port.as_str(),
                applied.buffer_size,
                applied.sample_rate,
            ),
            ("in", "l", "r", 512, 96_000)
        );
        assert_eq!(applied.oversampling_factor, 4, "the live factor stays");
        assert_eq!(applied.metronome_out_port, "system:playback_9");
    }

    #[test]
    fn only_the_audio_rows_make_the_sheet_dirty() {
        let mut dialog = SettingsDialog::new(&audio(1));
        dialog.show(
            &audio(1),
            String::new(),
            vec![],
            vec![],
            JackStatus::default(),
        );
        // The factor applies live, so a different one is not an unapplied edit.
        assert!(!dialog.audio_dirty(&audio(8)));
        dialog.pending_mut().buffer_size = 4096;
        assert!(dialog.audio_dirty(&audio(1)));
    }

    #[test]
    fn hidden_and_resumed_keeps_edits_and_scroll() {
        let mut dialog = SettingsDialog::new(&audio(1));
        dialog.show(
            &audio(1),
            "/nam".into(),
            vec![],
            vec![],
            JackStatus::default(),
        );
        dialog.pending_mut().sample_rate = 44_100;
        dialog.set_nam_dir("/typed".into());
        dialog.set_scroll(AbsoluteOffset { x: 0.0, y: 60.0 });
        dialog.hide();
        dialog.resume();
        assert!(dialog.is_visible());
        assert_eq!(dialog.pending().sample_rate, 44_100);
        assert_eq!(dialog.nam_dir(), "/typed");
        assert_eq!(dialog.scroll(), AbsoluteOffset { x: 0.0, y: 60.0 });
        // A fresh open starts over from what is applied, at the top.
        dialog.show(
            &audio(1),
            "/nam".into(),
            vec![],
            vec![],
            JackStatus::default(),
        );
        assert_eq!(dialog.pending().sample_rate, audio(1).sample_rate);
        assert_eq!(dialog.nam_dir(), "/nam");
        assert_eq!(dialog.scroll(), AbsoluteOffset::default());
    }
}
