use anyhow::Result;
use iced::Element;
use iced::Task;
use log::{debug, error};
use std::path::Path;

use crate::components::preset_bar::PresetBar;
use crate::messages::Message;
use crate::stages::StageConfig;
use rustortion_core::preset::{InputFilterConfig, Manager, Preset, SaveError, SaveMode};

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
    pub fn new_from_presets(presets: Vec<Preset>) -> Self {
        let available_presets: Vec<String> = presets.iter().map(|p| p.name.clone()).collect();
        let selected_preset = available_presets.first().cloned();
        Self {
            available_presets,
            preset_manager: Manager::new_from_presets(presets),
            selected_preset,
            preset_bar: PresetBar::new(),
        }
    }

    #[allow(clippy::too_many_arguments)] // one argument per piece of live rig state a save writes
    pub fn handle(
        &mut self,
        message: crate::messages::PresetMessage,
        stages: Vec<StageConfig>,
        ir_name: Option<String>,
        ir_gain: f32,
        ir_bypassed: bool,
        pitch_shift_semitones: i32,
        input_filters: InputFilterConfig,
    ) -> Task<Message> {
        use crate::messages::PresetMessage;

        let snapshot = move |name: &str| {
            rig_snapshot(
                name,
                stages,
                ir_name,
                ir_gain,
                ir_bypassed,
                pitch_shift_semitones,
                input_filters,
            )
        };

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
                    // The pre-check spares a disk write; the manager rescans anyway and
                    // reports a name another instance saved meanwhile as `NameTaken`.
                    if self.preset_manager.preset_exists(&name) {
                        self.preset_bar.show_overwrite_confirmation(name);
                    } else {
                        self.save_preset(&snapshot(&name), SaveMode::New);
                    }
                }
            }
            PresetMessage::SaveConfirmed(name) => {
                debug!("Overwriting preset... {name}");
                if !name.trim().is_empty() {
                    self.save_preset(&snapshot(&name), SaveMode::ConfirmedOverwrite);
                }
            }
            PresetMessage::Update => {
                if let Some(name) = self.selected_preset.clone() {
                    self.save_preset(&snapshot(&name), SaveMode::Update);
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

    /// Whether the Save As name field is open.
    pub const fn is_save_input_visible(&self) -> bool {
        self.preset_bar.is_save_input_visible()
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

    fn save_preset(&mut self, preset: &Preset, mode: SaveMode) {
        let name = &preset.name;
        match self.preset_manager.save_preset(preset, mode) {
            Ok(()) => {
                debug!("Saved preset: {name}");
                self.selected_preset = Some(name.clone());
                self.preset_bar.show_save_input(false);

                self.available_presets = preset_names(&self.preset_manager);
            }
            // Another instance saved this name, or changed the file, since we loaded:
            // ask, and Yes sends `SaveConfirmed`. Refresh the list: a NameTaken save rescanned.
            Err(SaveError::NameTaken | SaveError::ChangedElsewhere) => {
                debug!("Preset {name} changed on disk; asking before overwriting");
                self.available_presets = preset_names(&self.preset_manager);
                self.preset_bar.show_overwrite_confirmation(name.clone());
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

/// The live rig as a preset named `name`. Every save stores the IR switch (BC-1.1).
fn rig_snapshot(
    name: &str,
    stages: Vec<StageConfig>,
    ir_name: Option<String>,
    ir_gain: f32,
    ir_bypassed: bool,
    pitch_shift_semitones: i32,
    input_filters: InputFilterConfig,
) -> Preset {
    Preset::new(
        name.to_owned(),
        stages,
        ir_name,
        ir_gain,
        pitch_shift_semitones,
        input_filters,
    )
    .with_ir_enabled(!ir_bypassed)
}

fn build_preset_load_tasks(preset: Preset) -> Task<Message> {
    Task::batch(preset_load_messages(preset).into_iter().map(Task::done))
}

/// What loading `preset` sends. A preset without `ir_enabled` leaves the IR switch alone.
fn preset_load_messages(preset: Preset) -> Vec<Message> {
    let mut messages = vec![Message::SetStages(preset.stages)];
    if let Some(ir_name) = preset.ir_name {
        messages.push(Message::IrSelected(ir_name));
    }
    if let Some(enabled) = preset.ir_enabled {
        messages.push(Message::IrBypassed(!enabled));
    }
    messages.push(Message::IrGainChanged(preset.ir_gain));
    messages.push(Message::PitchShiftChanged(preset.pitch_shift_semitones));
    messages.push(Message::SetInputFilters(preset.input_filters));
    messages
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::PresetMessage;

    fn preset(ir_name: Option<&str>, ir_enabled: Option<bool>) -> Preset {
        Preset {
            name: "P".to_owned(),
            ir_name: ir_name.map(str::to_owned),
            ir_enabled,
            ..Preset::default()
        }
    }

    /// The `IrBypassed` values a load sends.
    fn bypass_messages(preset: Preset) -> Vec<bool> {
        preset_load_messages(preset)
            .into_iter()
            .filter_map(|m| match m {
                Message::IrBypassed(b) => Some(b),
                _ => None,
            })
            .collect()
    }

    fn selects_ir(preset: Preset) -> bool {
        preset_load_messages(preset)
            .iter()
            .any(|m| matches!(m, Message::IrSelected(_)))
    }

    #[test]
    fn loading_ir_enabled_turns_the_ir_on() {
        assert_eq!(
            bypass_messages(preset(Some("cab.wav"), Some(true))),
            [false]
        );
    }

    #[test]
    fn loading_ir_disabled_bypasses_the_ir() {
        assert_eq!(
            bypass_messages(preset(Some("cab.wav"), Some(false))),
            [true]
        );
    }

    /// BC-1.3: presets written before the field leave the IR switch as it is.
    #[test]
    fn loading_a_legacy_preset_leaves_the_ir_switch_alone() {
        assert!(bypass_messages(preset(Some("cab.wav"), None)).is_empty());
        assert!(bypass_messages(preset(None, None)).is_empty());
    }

    /// BC-1.4: a "no IR" preset turns the IR off and does not pick a cab.
    #[test]
    fn loading_a_no_ir_preset_with_ir_off_bypasses_the_ir() {
        let no_ir = preset(None, Some(false));
        assert_eq!(bypass_messages(no_ir.clone()), [true]);
        assert!(!selects_ir(no_ir));
    }

    /// A preset directory beside the test binary (on disk, not tmpfs), removed on drop.
    struct ScratchDir(std::path::PathBuf);

    impl ScratchDir {
        fn new(tag: &str) -> Self {
            let exe = std::env::current_exe().unwrap();
            let dir = exe
                .parent()
                .unwrap()
                .join(format!("preset-handler-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn save(handler: &mut PresetHandler, message: PresetMessage, ir_bypassed: bool) {
        let _ = handler.handle(
            message,
            Vec::new(),
            Some("cab.wav".to_owned()),
            1.0,
            ir_bypassed,
            0,
            InputFilterConfig::default(),
        );
    }

    fn stored_ir_enabled(dir: &ScratchDir, name: &str) -> Option<bool> {
        Manager::new(&dir.0)
            .unwrap()
            .get_preset_by_name(name)
            .unwrap()
            .ir_enabled
    }

    /// BC-1.1: Save As, overwrite and Update all write `Some(!ir_bypassed)`.
    #[test]
    fn every_save_path_writes_the_ir_switch() {
        let dir = ScratchDir::new("saves");
        let mut handler = PresetHandler::new(&dir.0).unwrap();

        save(&mut handler, PresetMessage::Save("Rig".to_owned()), true);
        assert_eq!(stored_ir_enabled(&dir, "Rig"), Some(false));

        save(
            &mut handler,
            PresetMessage::SaveConfirmed("Rig".to_owned()),
            false,
        );
        assert_eq!(stored_ir_enabled(&dir, "Rig"), Some(true));

        save(&mut handler, PresetMessage::Update, true);
        assert_eq!(stored_ir_enabled(&dir, "Rig"), Some(false));
    }

    fn type_name(handler: &mut PresetHandler, name: &str) {
        use crate::messages::PresetGuiMessage;
        save(
            handler,
            PresetMessage::Gui(PresetGuiMessage::ShowSave),
            false,
        );
        save(
            handler,
            PresetMessage::Gui(PresetGuiMessage::NameChanged(name.to_owned())),
            false,
        );
    }

    /// Enter in Save As sends `Save(name)` (the bar's `on_submit`): a new name is written
    /// and closes the field; an existing one raises the overwrite prompt and writes nothing.
    #[test]
    fn enter_saves_a_new_name_and_prompts_on_an_existing_one() {
        let dir = ScratchDir::new("enter");
        let mut handler = PresetHandler::new(&dir.0).unwrap();

        type_name(&mut handler, "Rig");
        save(&mut handler, PresetMessage::Save("Rig".to_owned()), false);
        assert_eq!(stored_ir_enabled(&dir, "Rig"), Some(true));
        assert!(!handler.is_save_input_visible(), "a save closes the field");
        assert_eq!(handler.selected_preset_name(), Some("Rig"));

        type_name(&mut handler, "Rig");
        save(&mut handler, PresetMessage::Save("Rig".to_owned()), true);
        assert!(handler.is_overwrite_confirmation_visible());
        assert_eq!(
            stored_ir_enabled(&dir, "Rig"),
            Some(true),
            "nothing written before Yes"
        );
    }

    fn rig_with_ir(enabled: bool) -> Preset {
        Preset {
            name: "Rig".to_owned(),
            ir_enabled: Some(enabled),
            ..Preset::default()
        }
    }

    /// How many preset files in `dir` carry `name`.
    fn files_named(dir: &ScratchDir, name: &str) -> usize {
        std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("json"))
            .filter(|path| {
                serde_json::from_slice::<Preset>(&std::fs::read(path).unwrap())
                    .is_ok_and(|preset| preset.name == name)
            })
            .count()
    }

    /// A name another instance saved after this handler loaded raises the
    /// overwrite prompt instead of a second file or an error.
    #[test]
    fn save_of_a_name_saved_elsewhere_raises_the_prompt() {
        let dir = ScratchDir::new("saved-elsewhere");
        let mut handler = PresetHandler::new(&dir.0).unwrap();

        let mut other = Manager::new(&dir.0).unwrap();
        other
            .save_preset(&rig_with_ir(false), SaveMode::New)
            .unwrap();

        type_name(&mut handler, "Rig");
        save(&mut handler, PresetMessage::Save("Rig".to_owned()), false);

        assert!(handler.is_overwrite_confirmation_visible());
        assert_eq!(files_named(&dir, "Rig"), 1, "a second file was written");
        assert_eq!(
            stored_ir_enabled(&dir, "Rig"),
            Some(false),
            "overwritten without asking"
        );
        assert_eq!(handler.selected_preset_name(), None);
        assert!(handler.get_available_presets().contains(&"Rig".to_owned()));

        save(
            &mut handler,
            PresetMessage::SaveConfirmed("Rig".to_owned()),
            false,
        );
        assert_eq!(stored_ir_enabled(&dir, "Rig"), Some(true));
        assert_eq!(files_named(&dir, "Rig"), 1);
    }

    /// `Update` after another instance changed the file asks before overwriting it.
    #[test]
    fn update_after_an_outside_change_raises_the_prompt() {
        let dir = ScratchDir::new("changed-elsewhere");
        let mut handler = PresetHandler::new(&dir.0).unwrap();
        save(&mut handler, PresetMessage::Save("Rig".to_owned()), false);
        assert_eq!(handler.selected_preset_name(), Some("Rig"));

        let mut other = Manager::new(&dir.0).unwrap();
        other
            .save_preset(&rig_with_ir(false), SaveMode::Update)
            .unwrap();

        save(&mut handler, PresetMessage::Update, false);
        assert!(handler.is_overwrite_confirmation_visible());
        assert_eq!(
            stored_ir_enabled(&dir, "Rig"),
            Some(false),
            "outside change lost"
        );

        save(
            &mut handler,
            PresetMessage::SaveConfirmed("Rig".to_owned()),
            false,
        );
        assert_eq!(stored_ir_enabled(&dir, "Rig"), Some(true));
    }
}
