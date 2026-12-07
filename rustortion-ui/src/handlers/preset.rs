use anyhow::Result;
use iced::Element;
use iced::Task;
use log::{debug, error};
use std::path::Path;

use crate::app::SharedApp;
use crate::backend::ParamBackend;
use crate::components::preset_bar::{BarModel, PresetBar, Prompt, ShareLooks};
use crate::components::status_slot::{StatusKind, StatusSlot};
use crate::i18n::fill;
use crate::messages::{Message, PresetGuiMessage};
use crate::stages::StageConfig;
use crate::tr;
use rustortion_core::preset::{InputFilterConfig, Manager, Preset, SaveError, SaveMode};

/// The status line a `ChangedElsewhere` save raises; it goes when the prompt is answered (TB-15).
const CHANGED_ELSEWHERE: &str = "preset-changed-elsewhere";

/// The selected preset as this window loaded or last saved it (UN-7): a copy, never re-read
/// from disk and never moved by a rescan.
struct EditBaseline {
    preset: Preset,
    /// `preset.stages` serialised once (`StageConfig` has no `PartialEq`).
    stages: serde_json::Value,
    /// Loaded, and the rig not yet seen: a load leaves the IR alone where the preset names none,
    /// so those fields are taken from the rig.
    open: bool,
}

impl EditBaseline {
    fn new(preset: Preset, open: bool) -> Self {
        let stages = stages_value(&preset.stages);
        Self {
            preset,
            stages,
            open,
        }
    }

    /// Fill what the load left alone from `rig`, once.
    fn settle(&mut self, rig: &Preset) {
        if std::mem::take(&mut self.open) {
            let b = &mut self.preset;
            b.ir_name = b.ir_name.take().or_else(|| rig.ir_name.clone());
            b.ir_enabled = b.ir_enabled.or(rig.ir_enabled);
        }
    }

    /// Whether `rig` differs in anything a preset stores (UN-2); name and notes aside.
    fn differs(&self, rig: &Preset) -> bool {
        let b = &self.preset;
        let unset = |field_is_none: bool| self.open && field_is_none;
        let (bf, rf) = (&b.input_filters, &rig.input_filters);
        let same = (unset(b.ir_name.is_none()) || b.ir_name == rig.ir_name)
            && (unset(b.ir_enabled.is_none()) || b.ir_enabled == rig.ir_enabled)
            && gains_match(b.ir_gain, rig.ir_gain)
            && b.pitch_shift_semitones == rig.pitch_shift_semitones
            && bf.hp_enabled == rf.hp_enabled
            && bf.lp_enabled == rf.lp_enabled
            && cutoffs_match(bf.hp_cutoff, rf.hp_cutoff)
            && cutoffs_match(bf.lp_cutoff, rf.lp_cutoff)
            && self.stages == stages_value(&rig.stages);
        !same
    }
}

fn stages_value(stages: &[StageConfig]) -> serde_json::Value {
    serde_json::to_value(stages).unwrap_or_default()
}

/// Equal after a host parameter's normalised round trip (the plugin's `gains_match`).
fn gains_match(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0)
}

fn cutoffs_match(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.01
}

pub struct PresetHandler {
    available_presets: Vec<String>,
    preset_manager: Manager,
    selected_preset: Option<String>,
    baseline: Option<EditBaseline>,
    /// `is_edited` as of the last `refresh_edited`, for the bar's view.
    edited: bool,
    /// Refreshes left before a load this handler sent has surely arrived: its messages come
    /// after the next redraw, so until the rig matches the baseline the mark stays off.
    load_pending: usize,
    preset_bar: PresetBar,
    looks: ShareLooks,
}

impl PresetHandler {
    pub fn new(preset_dir: impl AsRef<Path>) -> Result<Self> {
        Ok(Self::with_manager(Manager::new(preset_dir)?))
    }

    /// Create a read-only preset handler from a pre-loaded list of presets.
    /// Used by the plugin to serve embedded factory presets without filesystem access.
    pub fn new_from_presets(presets: Vec<Preset>) -> Self {
        Self::with_manager(Manager::new_from_presets(presets))
    }

    /// The first preset selected.
    fn with_manager(preset_manager: Manager) -> Self {
        let available_presets = preset_names(&preset_manager);
        let first = available_presets.first().cloned();
        let mut handler = Self {
            available_presets,
            preset_manager,
            selected_preset: None,
            baseline: None,
            edited: false,
            load_pending: 0,
            preset_bar: PresetBar::new(),
            looks: ShareLooks::default(),
        };
        handler.select(first);
        handler
    }

    /// Select `name` and take its stored state as the baseline (UN-7).
    fn select(&mut self, name: Option<String>) {
        self.baseline = name
            .as_deref()
            .and_then(|n| self.preset_manager.get_preset_by_name(n))
            .map(|p| EditBaseline::new(p.clone(), true));
        self.selected_preset = name;
    }

    /// Whether `rig` differs from the selected preset as this window loaded or last saved it
    /// (TB-8, UN-7). Computed on every call; no preset selected is never edited.
    pub fn is_edited(&self, rig: &Preset) -> bool {
        self.baseline.as_ref().is_some_and(|b| b.differs(rig))
    }

    /// Recompute the bar's mark against `rig`; the app calls it after every message.
    pub fn refresh_edited(&mut self, rig: &Preset) {
        if let Some(baseline) = &mut self.baseline {
            baseline.settle(rig);
        }
        let differs = self.is_edited(rig);
        if differs && self.load_pending > 0 {
            self.load_pending -= 1;
            self.edited = false;
        } else {
            self.load_pending = 0;
            self.edited = differs;
        }
    }

    /// Send `messages` as a load and hold the mark off until they have had their turns.
    fn send_load(&mut self, messages: Vec<Message>) -> Task<Message> {
        // One turn for the refresh that ends this update, one per message.
        self.load_pending = messages.len() + 1;
        Task::batch(messages.into_iter().map(Task::done))
    }

    /// The edited mark the bar shows, as of the last `refresh_edited`.
    pub const fn shows_edited(&self) -> bool {
        self.edited
    }

    /// What `Revert` sends against `rig`: the baseline's load, or `None` when not edited (TB-9).
    pub fn revert_messages(&self, rig: &Preset) -> Option<Vec<Message>> {
        self.baseline
            .as_ref()
            .filter(|b| b.differs(rig))
            .map(|b| preset_load_messages(b.preset.clone()))
    }

    /// Results and failures go to `status` (SS-8).
    #[allow(clippy::too_many_arguments)] // one argument per piece of live rig state a save writes
    pub fn handle(
        &mut self,
        message: crate::messages::PresetMessage,
        status: &mut StatusSlot,
        stages: Vec<StageConfig>,
        ir_name: Option<String>,
        ir_gain: f32,
        ir_bypassed: bool,
        pitch_shift_semitones: i32,
        input_filters: InputFilterConfig,
    ) -> Task<Message> {
        use crate::messages::PresetMessage;

        let rig = rig_snapshot(
            "",
            stages,
            ir_name,
            ir_gain,
            ir_bypassed,
            pitch_shift_semitones,
            input_filters,
        );
        if let Some(baseline) = &mut self.baseline {
            baseline.settle(&rig);
        }
        let edited = self.is_edited(&rig);
        let snapshot = |name: &str| Preset {
            name: name.to_owned(),
            ..rig.clone()
        };

        match message {
            PresetMessage::Gui(msg) => {
                if matches!(
                    msg,
                    PresetGuiMessage::ConfirmOverwrite | PresetGuiMessage::CancelOverwrite
                ) {
                    status.withdraw(CHANGED_ELSEWHERE);
                }
                return self.preset_bar.handle(msg);
            }
            // TB-17: while a prompt is up a selection from any source is ignored, so the
            // pending overwrite / delete keeps its target.
            PresetMessage::Select(_) if self.preset_bar.has_prompt() => {
                debug!("Preset selection ignored while a prompt is up");
            }
            PresetMessage::Select(preset_name) => {
                if self.selected_preset.as_deref() != Some(preset_name.as_str()) {
                    self.load_preset_by_name(&preset_name);

                    if let Some(preset) = self.get_selected_preset() {
                        return self.send_load(preset_load_messages(preset));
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
                        self.save_preset(&snapshot(&name), SaveMode::New, status);
                    }
                }
            }
            PresetMessage::SaveConfirmed(name) => {
                debug!("Overwriting preset... {name}");
                if !name.trim().is_empty() {
                    self.save_preset(&snapshot(&name), SaveMode::ConfirmedOverwrite, status);
                }
            }
            // TB-5: nothing to write unless edited; a vanished file is written again (TB-15a).
            PresetMessage::Update if !edited && !self.looks.gone => {
                debug!("Update ignored: the preset is not edited");
            }
            PresetMessage::Update => {
                if let Some(name) = self.selected_preset.clone() {
                    self.save_preset(&snapshot(&name), SaveMode::Update, status);
                }
            }
            // TB-9: the baseline, not the file, in one step; off while not edited.
            PresetMessage::Revert => {
                if let Some(messages) = self.revert_messages(&rig) {
                    let name = self
                        .baseline
                        .as_ref()
                        .map_or("", |b| b.preset.name.as_str());
                    status.report(StatusKind::Info, fill(tr!(status_reverted), &[name]), None);
                    return self.send_load(messages);
                }
            }
            PresetMessage::Delete(preset_name) => {
                let was_selected = self.selected_preset.as_deref() == Some(preset_name.as_str());
                if let Err(reason) = self.delete_preset(&preset_name) {
                    status.report(
                        StatusKind::Error,
                        fill(tr!(status_delete_failed), &[&preset_name, &reason]),
                        None,
                    );
                    return Task::none();
                }
                status.report(
                    StatusKind::Success,
                    fill(tr!(status_deleted), &[&preset_name]),
                    None,
                );
                if !was_selected {
                    return Task::none();
                }
                if let Some(preset) = self.get_selected_preset() {
                    return self.send_load(preset_load_messages(preset));
                }

                return Task::done(Message::SetStages(Vec::new()));
            }
        }

        Task::none()
    }

    pub fn view(&self, manages_presets: bool) -> Element<'static, Message> {
        let (prev, next) = self.neighbours();
        self.preset_bar.view(BarModel {
            presets: self.available_presets.clone(),
            selected: self.selected_preset.clone(),
            prev,
            next,
            manages_presets,
            looks: self.looks,
            edited: self.edited,
        })
    }

    /// The presets `‹` and `›` select, in list order, without wrapping (TB-4). A selection no
    /// longer in the list has the presets either side of where its name sorted (TB-15a).
    pub fn neighbours(&self) -> (Option<String>, Option<String>) {
        let Some(selected) = self.selected_preset.as_deref() else {
            return (None, None);
        };
        let list = &self.available_presets;
        let (before, after) = list.iter().position(|n| n == selected).map_or_else(
            || {
                let at = list.partition_point(|n| n.as_str() < selected);
                (at, at)
            },
            |at| (at, at + 1),
        );
        let prev = before.checked_sub(1).map(|i| list[i].clone());
        (prev, list.get(after).cloned())
    }

    /// Draw the PS-SHARE states (factory, a save in flight, deleted elsewhere); PS-4 sets them.
    pub const fn set_share_looks(&mut self, looks: ShareLooks) {
        self.looks = looks;
    }

    pub const fn share_looks(&self) -> ShareLooks {
        self.looks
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

    /// Whether a prompt is on screen: the overwrite or, since TB-15, the delete prompt.
    pub const fn is_overwrite_confirmation_visible(&self) -> bool {
        self.preset_bar.has_prompt()
    }

    /// The question the bar is asking, if any.
    pub const fn prompt(&self) -> Option<&Prompt> {
        self.preset_bar.prompt()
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

    /// Select `name`, its stored state the new baseline; the caller loads the rig.
    pub fn load_preset_by_name(&mut self, name: &str) {
        if self.preset_manager.get_preset_by_name(name).is_some() {
            self.select(Some(name.to_owned()));
            debug!("Loaded preset: {name}");
        }
    }

    /// Deletes `preset_name`; the selection moves to the next preset, the previous one if it
    /// was the last, or none (TB-15). On failure nothing changes and the reason is returned.
    fn delete_preset(&mut self, preset_name: &str) -> Result<(), String> {
        let at = self.available_presets.iter().position(|n| n == preset_name);
        if let Err(e) = self.preset_manager.delete_preset(preset_name) {
            error!("Failed to delete preset: {e:#}");
            return Err(e.root_cause().to_string());
        }

        debug!("Deleted preset: {preset_name}");

        self.available_presets = preset_names(&self.preset_manager);

        if self.selected_preset.as_deref() == Some(preset_name) {
            let list = &self.available_presets;
            let at = at.unwrap_or(0).min(list.len().saturating_sub(1));
            self.select(list.get(at).cloned());
        }
        Ok(())
    }

    fn save_preset(&mut self, preset: &Preset, mode: SaveMode, status: &mut StatusSlot) {
        let name = &preset.name;
        match self.preset_manager.save_preset(preset, mode) {
            Ok(()) => {
                debug!("Saved preset: {name}");
                self.selected_preset = Some(name.clone());
                self.baseline = Some(EditBaseline::new(preset.clone(), false));
                self.preset_bar.show_save_input(false);

                self.available_presets = preset_names(&self.preset_manager);
                status.report(StatusKind::Success, fill(tr!(status_saved), &[name]), None);
            }
            // Another instance saved this name, or changed the file, since we loaded:
            // ask, and Yes sends `SaveConfirmed`. Refresh the list: a NameTaken save rescanned.
            Err(e @ (SaveError::NameTaken | SaveError::ChangedElsewhere)) => {
                debug!("Preset {name} changed on disk; asking before overwriting");
                self.available_presets = preset_names(&self.preset_manager);
                self.preset_bar.show_overwrite_confirmation(name.clone());
                if matches!(e, SaveError::ChangedElsewhere) {
                    status.report_as(
                        CHANGED_ELSEWHERE,
                        StatusKind::Warning,
                        fill(tr!(status_changed_elsewhere), &[name]),
                        None,
                    );
                }
            }
            // SS-8: the selection and the list stay as they were.
            Err(e) => {
                error!("Failed to save preset: {e}");
                status.report(
                    StatusKind::Error,
                    fill(tr!(status_save_failed), &[name, &save_reason(&e)]),
                    None,
                );
            }
        }
    }
}

/// The system's reason a save failed (SS-5), without the manager's own wording around it.
fn save_reason(e: &SaveError) -> String {
    match e {
        SaveError::WriteFailed(io) => io.to_string(),
        other => other.to_string(),
    }
}

fn preset_names(manager: &Manager) -> Vec<String> {
    manager
        .get_presets()
        .iter()
        .map(|p| p.name.clone())
        .collect()
}

impl<B: ParamBackend> SharedApp<B> {
    /// The live rig as an unnamed preset: what a save would write.
    pub fn rig_preset(&self) -> Preset {
        rig_snapshot(
            "",
            self.stages.clone(),
            self.ir_cabinet_control.get_selected_ir(),
            self.ir_cabinet_control.get_gain(),
            self.ir_cabinet_control.is_bypassed(),
            self.pitch_shift_control.get_semitones(),
            self.input_filter_config,
        )
    }

    /// TB-8 / UN-7: the rig differs from the selected preset as this window loaded or saved it.
    pub fn is_edited(&self) -> bool {
        self.preset_handler.is_edited(&self.rig_preset())
    }

    /// Bring the bar's edited mark up to date; `update` calls it after every message.
    pub fn refresh_edited(&mut self) {
        let rig = self.rig_preset();
        self.preset_handler.refresh_edited(&rig);
    }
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

/// What loading `preset` sends. A preset without `ir_enabled` leaves the IR switch alone.
pub(crate) fn preset_load_messages(preset: Preset) -> Vec<Message> {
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
        let _ = send(handler, &mut StatusSlot::default(), message, ir_bypassed);
    }

    /// `message` through the handler with `status` as the slot; the messages its task sends.
    fn send(
        handler: &mut PresetHandler,
        status: &mut StatusSlot,
        message: PresetMessage,
        ir_bypassed: bool,
    ) -> usize {
        handler
            .handle(
                message,
                status,
                Vec::new(),
                Some("cab.wav".to_owned()),
                1.0,
                ir_bypassed,
                0,
                InputFilterConfig::default(),
            )
            .units()
    }

    /// The line the slot shows: its kind and text.
    fn shown(status: &StatusSlot) -> Option<(StatusKind, String)> {
        use crate::components::status_slot::{BarState, Shown};
        match status.shown(BarState::default())? {
            Shown::Line { kind, text, .. } => Some((kind, text.to_owned())),
            Shown::Hint(_) => None,
        }
    }

    /// A handler over `dir` holding presets named `names`, the first selected.
    fn handler_with(dir: &ScratchDir, names: &[&str]) -> PresetHandler {
        let mut manager = Manager::new(&dir.0).unwrap();
        for name in names {
            let preset = Preset {
                name: (*name).to_owned(),
                ..Preset::default()
            };
            manager.save_preset(&preset, SaveMode::New).unwrap();
        }
        PresetHandler::new(&dir.0).unwrap()
    }

    fn select(handler: &mut PresetHandler, name: &str) {
        save(handler, PresetMessage::Select(name.to_owned()), false);
    }

    /// TB-4: ‹ and › select the neighbours in list order and stop at the ends, never wrapping.
    #[test]
    fn prev_and_next_step_through_the_list_without_wrapping() {
        let mut handler = PresetHandler::new_from_presets(
            ["A", "B", "C"]
                .map(|name| Preset {
                    name: name.to_owned(),
                    ..Preset::default()
                })
                .to_vec(),
        );
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(handler.neighbours(), (None, some("B")), "first: ‹ off");

        let (_, next) = handler.neighbours();
        select(&mut handler, &next.unwrap());
        assert_eq!(handler.selected_preset_name(), Some("B"));
        assert_eq!(handler.neighbours(), (some("A"), some("C")));

        let (_, next) = handler.neighbours();
        select(&mut handler, &next.unwrap());
        assert_eq!(handler.neighbours(), (some("B"), None), "last: › off");

        let (prev, _) = handler.neighbours();
        select(&mut handler, &prev.unwrap());
        assert_eq!(handler.selected_preset_name(), Some("B"));
    }

    #[test]
    fn prev_and_next_are_off_with_no_preset() {
        let handler = PresetHandler::new_from_presets(Vec::new());
        assert_eq!(handler.neighbours(), (None, None));
    }

    /// TB-15a: a selection no longer listed steps to the names either side of where it sorted.
    #[test]
    fn a_vanished_selection_steps_from_where_it_sorted() {
        let mut handler = PresetHandler::new_from_presets(
            ["A", "C"]
                .map(|name| Preset {
                    name: name.to_owned(),
                    ..Preset::default()
                })
                .to_vec(),
        );
        handler.selected_preset = Some("B".to_owned());
        assert_eq!(
            handler.neighbours(),
            (Some("A".to_owned()), Some("C".to_owned()))
        );
    }

    /// TB-17: while a prompt is up, a Select from any source is ignored and the prompt keeps
    /// its target; after No, selection works again.
    #[test]
    fn select_is_ignored_while_a_prompt_is_up() {
        let mut handler = PresetHandler::new_from_presets(
            ["A", "B"]
                .map(|name| Preset {
                    name: name.to_owned(),
                    ..Preset::default()
                })
                .to_vec(),
        );
        let mut status = StatusSlot::default();
        let ask = PresetMessage::Gui(PresetGuiMessage::AskDelete("A".to_owned()));
        send(&mut handler, &mut status, ask, false);
        let sent = send(
            &mut handler,
            &mut status,
            PresetMessage::Select("B".to_owned()),
            false,
        );
        assert_eq!(sent, 0, "no load");
        assert_eq!(handler.selected_preset_name(), Some("A"));
        assert_eq!(handler.prompt(), Some(&Prompt::Delete("A".to_owned())));

        let no = PresetMessage::Gui(PresetGuiMessage::CancelOverwrite);
        send(&mut handler, &mut status, no, false);
        select(&mut handler, "B");
        assert_eq!(handler.selected_preset_name(), Some("B"));
    }

    #[test]
    fn the_overwrite_prompt_also_locks_selection() {
        let dir = ScratchDir::new("overwrite-lock");
        let mut handler = handler_with(&dir, &["A", "B"]);
        type_name(&mut handler, "B");
        save(&mut handler, PresetMessage::Save("B".to_owned()), false);
        assert_eq!(handler.prompt(), Some(&Prompt::Overwrite("B".to_owned())));
        select(&mut handler, "B");
        assert_eq!(handler.selected_preset_name(), Some("A"));
    }

    /// TB-15: the Delete word only asks; Yes deletes, says so, and selects the next preset.
    #[test]
    fn delete_asks_first_and_yes_deletes_and_selects_the_next() {
        let dir = ScratchDir::new("delete");
        let mut handler = handler_with(&dir, &["A", "B", "C"]);
        select(&mut handler, "B");
        let mut status = StatusSlot::default();

        let ask = PresetMessage::Gui(PresetGuiMessage::AskDelete("B".to_owned()));
        send(&mut handler, &mut status, ask, false);
        assert!(
            handler.get_preset_by_name("B").is_some(),
            "asking deletes nothing"
        );
        assert!(dir.0.read_dir().unwrap().count() == 3);

        // Yes sends `Delete`, which the app routes back here.
        let yes = PresetMessage::Gui(PresetGuiMessage::ConfirmOverwrite);
        assert_eq!(send(&mut handler, &mut status, yes, false), 1);
        assert!(!handler.is_overwrite_confirmation_visible());
        send(
            &mut handler,
            &mut status,
            PresetMessage::Delete("B".to_owned()),
            false,
        );
        assert!(handler.get_preset_by_name("B").is_none());
        assert_eq!(handler.selected_preset_name(), Some("C"), "the next one");
        assert_eq!(
            shown(&status),
            Some((StatusKind::Success, "Deleted 'B'".to_owned()))
        );
    }

    #[test]
    fn deleting_the_last_selects_the_previous_then_none() {
        let dir = ScratchDir::new("delete-last");
        let mut handler = handler_with(&dir, &["A", "B"]);
        select(&mut handler, "B");
        save(&mut handler, PresetMessage::Delete("B".to_owned()), false);
        assert_eq!(handler.selected_preset_name(), Some("A"));
        save(&mut handler, PresetMessage::Delete("A".to_owned()), false);
        assert_eq!(handler.selected_preset_name(), None);
    }

    /// SS-8: a failed delete is an error line with the system's reason; nothing moves.
    /// (A file already gone counts as deleted, so the failure is a folder in its place.)
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_delete_reports_the_reason_and_keeps_the_selection() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("delete-fails");
        let mut handler = handler_with(&dir, &["A", "B"]);
        let file = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                serde_json::from_slice::<Preset>(&std::fs::read(path).unwrap())
                    .is_ok_and(|preset| preset.name == "A")
            })
            .unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let mut status = StatusSlot::default();
        let sent = send(
            &mut handler,
            &mut status,
            PresetMessage::Delete("A".to_owned()),
            false,
        );
        assert_eq!(sent, 0, "the rig is not reloaded");
        assert_eq!(handler.selected_preset_name(), Some("A"));
        assert_eq!(handler.get_available_presets(), ["A", "B"]);
        // EISDIR: unlink(2) on a directory.
        let reason = std::io::Error::from_raw_os_error(21).to_string();
        assert_eq!(
            shown(&status),
            Some((StatusKind::Error, format!("Could not delete 'A': {reason}")))
        );
    }

    #[test]
    fn a_save_says_saved() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("saved");
        let mut handler = PresetHandler::new(&dir.0).unwrap();
        let mut status = StatusSlot::default();
        send(
            &mut handler,
            &mut status,
            PresetMessage::Save("Rig".to_owned()),
            false,
        );
        assert_eq!(
            shown(&status),
            Some((StatusKind::Success, "Saved 'Rig'".to_owned()))
        );
    }

    /// SS-8: a failed save is an error line with the system's reason; the selection, the list
    /// and the open name field stay.
    #[test]
    fn a_failed_save_reports_the_reason_and_leaves_the_selection() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("save-fails");
        let mut handler = handler_with(&dir, &["A"]);
        std::fs::remove_dir_all(&dir.0).unwrap();
        type_name(&mut handler, "Rig");
        let mut status = StatusSlot::default();
        send(
            &mut handler,
            &mut status,
            PresetMessage::Save("Rig".to_owned()),
            false,
        );
        assert_eq!(handler.selected_preset_name(), Some("A"));
        assert_eq!(handler.get_available_presets(), ["A"]);
        assert!(handler.is_save_input_visible(), "the field stays open");
        let reason = std::io::Error::from_raw_os_error(2).to_string();
        assert_eq!(
            shown(&status),
            Some((StatusKind::Error, format!("Could not save 'Rig': {reason}")))
        );
    }

    /// A-2: Update on a file changed elsewhere raises the prompt and a warning saying why,
    /// which goes once the prompt is answered.
    #[test]
    fn changed_elsewhere_warns_until_the_prompt_is_answered() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("changed-warning");
        let mut handler = PresetHandler::new(&dir.0).unwrap();
        save(&mut handler, PresetMessage::Save("Rig".to_owned()), false);
        let mut other = Manager::new(&dir.0).unwrap();
        other
            .save_preset(&rig_with_ir(false), SaveMode::Update)
            .unwrap();

        let mut status = StatusSlot::default();
        // Bypassing the IR is the edit Update has to write.
        send(&mut handler, &mut status, PresetMessage::Update, true);
        assert_eq!(handler.prompt(), Some(&Prompt::Overwrite("Rig".to_owned())));
        assert_eq!(
            shown(&status),
            Some((
                StatusKind::Warning,
                "'Rig' was changed in another window.".to_owned()
            ))
        );
        let no = PresetMessage::Gui(PresetGuiMessage::CancelOverwrite);
        send(&mut handler, &mut status, no, false);
        assert_eq!(shown(&status), None);
    }

    /// The PS-SHARE looks are off until PS-4 sets them.
    #[test]
    fn the_share_looks_start_off() {
        let handler = PresetHandler::new_from_presets(Vec::new());
        assert_eq!(handler.looks, ShareLooks::default());
        assert_eq!(
            ShareLooks::default(),
            ShareLooks {
                factory: false,
                busy: false,
                gone: false
            }
        );
    }

    /// `name` as it is on disk now.
    fn stored(dir: &ScratchDir, name: &str) -> Preset {
        Manager::new(&dir.0)
            .unwrap()
            .get_preset_by_name(name)
            .unwrap()
            .clone()
    }

    /// `message` through the handler with `rig` as the live rig; the messages its task sends.
    fn send_rig(
        handler: &mut PresetHandler,
        status: &mut StatusSlot,
        message: PresetMessage,
        rig: &Preset,
    ) -> usize {
        handler
            .handle(
                message,
                status,
                rig.stages.clone(),
                rig.ir_name.clone(),
                rig.ir_gain,
                rig.ir_enabled == Some(false),
                rig.pitch_shift_semitones,
                rig.input_filters,
            )
            .units()
    }

    /// A rig as the app holds one (every field set, the IR on), at `pitch` semitones.
    fn rig(pitch: i32) -> Preset {
        Preset {
            name: String::new(),
            stages: vec![StageConfig::from(crate::stages::StageType::Preamp)],
            ir_name: Some("cab.wav".to_owned()),
            ir_gain: 0.5,
            pitch_shift_semitones: pitch,
            ir_enabled: Some(true),
            ..Preset::default()
        }
    }

    fn pitches(messages: &[Message]) -> Vec<i32> {
        messages
            .iter()
            .filter_map(|m| match m {
                Message::PitchShiftChanged(p) => Some(*p),
                _ => None,
            })
            .collect()
    }

    /// UN-7: Save As, Update and an overwrite each make what they wrote the baseline.
    #[test]
    fn every_save_moves_the_baseline() {
        let dir = ScratchDir::new("baseline-saves");
        let mut handler = PresetHandler::new(&dir.0).unwrap();
        let mut status = StatusSlot::default();
        assert!(!handler.is_edited(&rig(5)), "no preset is never edited");

        send_rig(
            &mut handler,
            &mut status,
            PresetMessage::Save("Rig".into()),
            &rig(0),
        );
        assert!(!handler.is_edited(&rig(0)), "Save As");
        assert!(handler.is_edited(&rig(2)));

        send_rig(&mut handler, &mut status, PresetMessage::Update, &rig(2));
        assert_eq!(stored(&dir, "Rig").pitch_shift_semitones, 2);
        assert!(!handler.is_edited(&rig(2)), "Update");
        assert!(handler.is_edited(&rig(0)));

        let confirmed = PresetMessage::SaveConfirmed("Rig".into());
        send_rig(&mut handler, &mut status, confirmed, &rig(3));
        assert!(!handler.is_edited(&rig(3)), "overwrite");
    }

    /// TB-5 / TB-9: unedited, Update writes nothing (not even to find the file changed) and
    /// Revert sends nothing; neither says anything.
    #[test]
    fn update_and_revert_do_nothing_unless_edited() {
        let dir = ScratchDir::new("baseline-unedited");
        let mut handler = PresetHandler::new(&dir.0).unwrap();
        save_rig(&mut handler, "Rig", &rig(0));
        let mut other = Manager::new(&dir.0).unwrap();
        let outside = Preset {
            name: "Rig".into(),
            ..rig(9)
        };
        other.save_preset(&outside, SaveMode::Update).unwrap();

        let mut status = StatusSlot::default();
        assert_eq!(
            send_rig(&mut handler, &mut status, PresetMessage::Update, &rig(0)),
            0
        );
        assert!(
            !handler.is_overwrite_confirmation_visible(),
            "it never wrote"
        );
        assert_eq!(stored(&dir, "Rig").pitch_shift_semitones, 9);
        assert!(handler.revert_messages(&rig(0)).is_none());
        assert_eq!(
            send_rig(&mut handler, &mut status, PresetMessage::Revert, &rig(0)),
            0
        );
        assert_eq!(shown(&status), None);
    }

    fn save_rig(handler: &mut PresetHandler, name: &str, rig: &Preset) {
        let save = PresetMessage::Save(name.to_owned());
        send_rig(handler, &mut StatusSlot::default(), save, rig);
    }

    /// UN-7 / TB-15a: a rescan reads the changed file, but the baseline and the mark stay;
    /// Revert sends the copy in memory, not the disk, and says so (TB-9).
    #[test]
    fn a_rescan_moves_nothing_and_revert_sends_the_copy_in_memory() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("baseline-rescan");
        let mut handler = PresetHandler::new(&dir.0).unwrap();
        save_rig(&mut handler, "Rig", &rig(0));

        let mut other = Manager::new(&dir.0).unwrap();
        let changed = Preset {
            name: "Rig".into(),
            ..rig(9)
        };
        other.save_preset(&changed, SaveMode::Update).unwrap();
        let taken = Preset {
            name: "Other".into(),
            ..rig(1)
        };
        other.save_preset(&taken, SaveMode::New).unwrap();

        // Save As a name the other window took: the manager rescans and the prompt comes up.
        let mut status = StatusSlot::default();
        send_rig(
            &mut handler,
            &mut status,
            PresetMessage::Save("Other".into()),
            &rig(4),
        );
        assert!(handler.is_overwrite_confirmation_visible());
        assert_eq!(
            handler
                .get_preset_by_name("Rig")
                .unwrap()
                .pitch_shift_semitones,
            9,
            "the rescan read the disk"
        );
        let no = PresetMessage::Gui(PresetGuiMessage::CancelOverwrite);
        send_rig(&mut handler, &mut status, no, &rig(4));
        assert_eq!(handler.selected_preset_name(), Some("Rig"));
        assert!(!handler.is_edited(&rig(0)), "the baseline did not move");
        assert!(handler.is_edited(&rig(4)));

        let messages = handler.revert_messages(&rig(4)).unwrap();
        assert_eq!(pitches(&messages), [0], "the copy in memory, not the file");
        let mut status = StatusSlot::default();
        let sent = send_rig(&mut handler, &mut status, PresetMessage::Revert, &rig(4));
        assert_eq!(sent, messages.len());
        assert_eq!(
            shown(&status),
            Some((StatusKind::Info, "Reverted to 'Rig'".to_owned()))
        );
    }

    /// A preset without an IR or IR switch leaves both as they were on load, so the baseline
    /// takes them from the rig: not edited until they change, and Revert puts them back.
    #[test]
    fn a_legacy_preset_takes_the_ir_the_load_left_alone() {
        let legacy = Preset {
            name: "Old".into(),
            ir_name: None,
            ir_enabled: None,
            ..rig(0)
        };
        let mut handler = PresetHandler::new_from_presets(vec![legacy]);
        let playing = Preset {
            ir_enabled: Some(false),
            ..rig(0)
        };
        assert!(!handler.is_edited(&playing), "before the rig is seen");
        handler.refresh_edited(&playing);
        assert!(!handler.shows_edited());

        let other_ir = Preset {
            ir_name: Some("other.wav".into()),
            ..playing.clone()
        };
        assert!(handler.is_edited(&other_ir));
        assert!(handler.is_edited(&rig(0)), "the IR switched back on");
        let messages = handler.revert_messages(&other_ir).unwrap();
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::IrBypassed(true)))
        );
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::IrSelected(n) if n == "cab.wav"))
        );
    }

    /// TB-15: deleting the selected preset loads the next, whose stored state is the baseline.
    #[test]
    fn deleting_the_selected_preset_takes_the_next_one_as_baseline() {
        let dir = ScratchDir::new("baseline-delete");
        let mut manager = Manager::new(&dir.0).unwrap();
        for (name, pitch) in [("A", 1), ("B", 2)] {
            let preset = Preset {
                name: name.into(),
                ..rig(pitch)
            };
            manager.save_preset(&preset, SaveMode::New).unwrap();
        }
        let mut handler = PresetHandler::new(&dir.0).unwrap();
        assert!(!handler.is_edited(&rig(1)));
        send_rig(
            &mut handler,
            &mut StatusSlot::default(),
            PresetMessage::Delete("A".into()),
            &rig(1),
        );
        assert_eq!(handler.selected_preset_name(), Some("B"));
        assert!(!handler.is_edited(&rig(2)));
        assert!(handler.is_edited(&rig(1)));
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
        let outside = Preset {
            pitch_shift_semitones: 7,
            ..rig_with_ir(true)
        };
        other.save_preset(&outside, SaveMode::Update).unwrap();

        // Edited (IR bypassed), so Update acts, and finds the file changed.
        save(&mut handler, PresetMessage::Update, true);
        assert!(handler.is_overwrite_confirmation_visible());
        assert_eq!(
            stored(&dir, "Rig").pitch_shift_semitones,
            7,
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
