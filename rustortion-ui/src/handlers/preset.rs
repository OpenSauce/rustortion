use anyhow::Result;
use iced::Element;
use iced::Task;
use log::{debug, error};
use std::path::Path;

use crate::components::preset_bar::PresetBar;
use crate::messages::Message;
use crate::stages::StageConfig;
use rustortion_core::preset::{InputFilterConfig, Manager, Preset};

pub struct PresetHandler {
    available_presets: Vec<String>,
    preset_manager: Manager,
    selected_preset: Option<String>,
    preset_bar: PresetBar,
}

impl PresetHandler {
    pub fn new(preset_dir: impl AsRef<Path>) -> Result<Self> {
        let preset_manager = Manager::new(preset_dir)?;

        let presets = preset_names(&preset_manager);
        let selected_preset = presets.first().cloned();
        let preset_bar = PresetBar::new();

        Ok(Self {
            available_presets: presets,
            preset_manager,
            selected_preset,
            preset_bar,
        })
    }

    /// Create a read-only preset handler from a pre-loaded list of presets.
    /// Used by the plugin to serve embedded factory presets without filesystem access.
    ///
    /// Nothing is selected: unlike [`Self::new`], no caller has loaded a preset yet, and a
    /// pre-selection would make the first `Select` of that preset a no-op.
    pub fn new_from_presets(presets: Vec<Preset>) -> Self {
        let available_presets: Vec<String> = presets.iter().map(|p| p.name.clone()).collect();
        Self {
            available_presets,
            preset_manager: Manager::new_from_presets(presets),
            selected_preset: None,
            preset_bar: PresetBar::new(),
        }
    }

    pub fn handle(
        &mut self,
        message: crate::messages::PresetMessage,
        stages: Vec<StageConfig>,
        ir_name: Option<String>,
        ir_gain: f32,
        pitch_shift_semitones: i32,
        input_filters: InputFilterConfig,
    ) -> Task<Message> {
        use crate::messages::PresetMessage;

        match message {
            PresetMessage::Gui(msg) => return self.preset_bar.handle(msg),
            PresetMessage::Select(preset_name) => {
                if self.selected_preset.as_deref() != Some(preset_name.as_str()) {
                    self.load_preset_by_name(&preset_name);

                    if let Some(preset) = self.get_selected_preset() {
                        return build_preset_load_tasks(preset);
                    }
                }
            }
            PresetMessage::Save(name) => {
                debug!("Saving preset... {name}");
                if !name.trim().is_empty() {
                    // Saves are destructive and not undoable, so ask before
                    // clobbering someone else's preset. `Update` is exempt:
                    // overwriting the selected preset is the whole point.
                    if self.preset_manager.preset_exists(&name) {
                        self.preset_bar.show_overwrite_confirmation(name);
                    } else {
                        self.save_preset_named(
                            &name,
                            stages,
                            ir_name,
                            ir_gain,
                            pitch_shift_semitones,
                            input_filters,
                        );
                    }
                }
            }
            PresetMessage::SaveConfirmed(name) => {
                debug!("Overwriting preset... {name}");
                if !name.trim().is_empty() {
                    self.save_preset_named(
                        &name,
                        stages,
                        ir_name,
                        ir_gain,
                        pitch_shift_semitones,
                        input_filters,
                    );
                }
            }
            PresetMessage::Update => {
                if let Some(name) = self.selected_preset.clone() {
                    self.save_preset_named(
                        &name,
                        stages,
                        ir_name,
                        ir_gain,
                        pitch_shift_semitones,
                        input_filters,
                    );
                }
            }
            PresetMessage::Delete(preset_name) => {
                self.delete_preset(&preset_name);
                if let Some(preset) = self.get_selected_preset() {
                    return build_preset_load_tasks(preset);
                }

                return Task::done(Message::SetStages(Vec::new()));
            }
        }

        Task::none()
    }

    pub fn view(&self, read_only: bool) -> Element<'static, Message> {
        self.preset_bar.view(
            self.selected_preset.clone(),
            self.available_presets.clone(),
            read_only,
        )
    }

    pub fn get_selected_preset(&self) -> Option<Preset> {
        self.selected_preset
            .as_ref()
            .and_then(|name| self.preset_manager.get_preset_by_name(name))
            .cloned()
    }

    pub fn get_available_presets(&self) -> &[String] {
        &self.available_presets
    }

    /// The preset the handler currently considers selected.
    ///
    /// Only moves when a select or save actually succeeded, so callers can use
    /// it to decide whether a `Save` did any work or merely raised the
    /// overwrite prompt.
    pub fn selected_preset_name(&self) -> Option<&str> {
        self.selected_preset.as_deref()
    }

    /// Whether the overwrite confirmation prompt is on screen.
    pub const fn is_overwrite_confirmation_visible(&self) -> bool {
        self.preset_bar.is_overwrite_confirmation_visible()
    }

    pub fn selected_preset_index(&self) -> Option<usize> {
        let name = self.selected_preset.as_ref()?;
        self.available_presets.iter().position(|n| n == name)
    }

    pub fn get_preset_by_name(&self, name: &str) -> Option<&Preset> {
        self.preset_manager.get_preset_by_name(name)
    }

    pub fn load_preset_by_name(&mut self, name: &str) {
        if self.preset_manager.get_preset_by_name(name).is_some() {
            self.selected_preset = Some(name.to_owned());
            debug!("Loaded preset: {name}");
        }
    }

    fn delete_preset(&mut self, preset_name: &str) {
        if let Err(e) = self.preset_manager.delete_preset(preset_name) {
            error!("Failed to delete preset: {e}");
            return;
        }

        debug!("Deleted preset: {preset_name}");

        self.available_presets = preset_names(&self.preset_manager);

        if self.selected_preset.as_deref() == Some(preset_name) {
            if let Some(first) = self.available_presets.first() {
                self.selected_preset = Some(first.clone());
            } else {
                self.selected_preset = None;
            }
        }
    }

    fn save_preset_named(
        &mut self,
        name: &str,
        stages: Vec<StageConfig>,
        ir_name: Option<String>,
        ir_gain: f32,
        pitch_shift_semitones: i32,
        input_filters: InputFilterConfig,
    ) {
        let preset = Preset::new(
            name.to_owned(),
            stages,
            ir_name,
            ir_gain,
            pitch_shift_semitones,
            input_filters,
        );
        match self.preset_manager.save_preset(&preset) {
            Ok(()) => {
                debug!("Saved preset: {name}");
                self.selected_preset = Some(name.to_owned());
                self.preset_bar.show_save_input(false);

                self.available_presets = preset_names(&self.preset_manager);
            }
            Err(e) => error!("Failed to save preset: {e}"),
        }
    }
}

fn preset_names(manager: &Manager) -> Vec<String> {
    manager
        .get_presets()
        .iter()
        .map(|p| p.name.clone())
        .collect()
}

fn build_preset_load_tasks(preset: Preset) -> Task<Message> {
    let set_stage_task = Task::done(Message::SetStages(preset.stages));
    let set_ir_task = match preset.ir_name {
        Some(ir_name) => Task::done(Message::IrSelected(ir_name)),
        None => Task::none(),
    };
    let set_ir_gain_task = Task::done(Message::IrGainChanged(preset.ir_gain));
    let set_pitch_shift_task = Task::done(Message::PitchShiftChanged(preset.pitch_shift_semitones));
    let set_input_filters_task = Task::done(Message::SetInputFilters(preset.input_filters));

    Task::batch(vec![
        set_stage_task,
        set_ir_task,
        set_ir_gain_task,
        set_pitch_shift_task,
        set_input_filters_task,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::PresetMessage;

    fn preset(name: &str) -> Preset {
        Preset {
            name: name.to_owned(),
            ..Preset::default()
        }
    }

    fn select(handler: &mut PresetHandler, name: &str) -> Task<Message> {
        handler.handle(
            PresetMessage::Select(name.to_owned()),
            Vec::new(),
            None,
            1.0,
            0,
            InputFilterConfig::default(),
        )
    }

    #[test]
    fn first_select_after_new_from_presets_loads_the_first_preset() {
        let mut handler = PresetHandler::new_from_presets(vec![preset("A"), preset("B")]);
        assert_eq!(handler.selected_preset_name(), None);

        assert!(select(&mut handler, "A").units() > 0, "loads A");
        assert_eq!(handler.selected_preset_name(), Some("A"));
        // Re-selecting the loaded preset is still a no-op, so edits survive.
        assert_eq!(select(&mut handler, "A").units(), 0);
    }
}
