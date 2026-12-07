use iced::Element;

use crate::settings::AudioSettings;
use rustortion_ui::components::dialogs::settings::SettingsView;
use rustortion_ui::messages::Message;
use rustortion_ui::theme::ColorTheme;

/// Actual JACK settings as reported by the server
#[derive(Debug, Clone, Default)]
pub struct JackStatus {
    pub sample_rate: usize,
    pub buffer_size: usize,
}

/// User Settings
pub struct SettingsDialog {
    temp_settings: AudioSettings,
    /// Working copy of the NAM models directory, staged until Apply/Rescan.
    temp_nam_dir: String,
    available_inputs: Vec<String>,
    available_outputs: Vec<String>,
    show_dialog: bool,
    jack_status: JackStatus,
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
        }
    }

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

        self.show_dialog = true;
    }

    pub const fn hide(&mut self) {
        self.show_dialog = false;
    }

    pub const fn is_visible(&self) -> bool {
        self.show_dialog
    }

    pub fn get_settings(&self) -> AudioSettings {
        self.temp_settings.clone()
    }

    pub fn update_temp_settings(&mut self, settings: AudioSettings) {
        self.temp_settings = settings;
    }

    pub fn get_nam_dir(&self) -> String {
        self.temp_nam_dir.clone()
    }

    pub fn set_nam_dir(&mut self, dir: String) {
        self.temp_nam_dir = dir;
    }

    /// The sheet; the Theme row sends the shared `ThemeChanged`, so it applies at once (P-2).
    /// The JACK status compares against the field values, so a new rate shows before Apply.
    pub fn view(&self, color_theme: ColorTheme) -> Option<Element<'static, Message>> {
        self.show_dialog.then(|| {
            SettingsView {
                jack_sample_rate: self.jack_status.sample_rate,
                jack_buffer_size: self.jack_status.buffer_size,
                sample_rate: self.temp_settings.sample_rate,
                buffer_size: self.temp_settings.buffer_size,
                inputs: self.available_inputs.clone(),
                outputs: self.available_outputs.clone(),
                input_port: self.temp_settings.input_port.clone(),
                output_left_port: self.temp_settings.output_left_port.clone(),
                output_right_port: self.temp_settings.output_right_port.clone(),
                nam_dir: self.temp_nam_dir.clone(),
                theme: color_theme,
            }
            .view()
        })
    }
}
