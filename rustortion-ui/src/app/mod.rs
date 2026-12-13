mod chain;
pub mod gate_meters;
mod header;
mod keys;
mod layout;
mod nam;
mod tab_views;
#[cfg(test)]
mod tests;
mod tuner;

use std::collections::HashMap;

use iced::widget::column;
use iced::{Element, Subscription, Task, keyboard, time, time::Duration};

use crate::backend::{ExternalEvent, ParamBackend, Trim};
use crate::components::dialogs::tuner::TunerSheet;
use crate::components::ir_cabinet_control::IrCabinetControl;
use crate::components::level_block;
use crate::components::nam_browser::NamBrowser;
use crate::components::nam_browser::selection::ChainEdit;
use crate::components::peak_meter::PeakMeterDisplay;
use crate::components::pitch_shift_control::PitchShiftControl;
use crate::components::preset_bar::{REDO_HINT, Recording, UNDO_HINT};
use crate::components::settings_sheet;
use crate::components::status_slot::{self, HintKey, StatusAction, StatusKind, StatusSlot};
use crate::components::widgets::common::SPACING_NORMAL;
use crate::components::widgets::gate_dot::{self, DotState};
use crate::handlers::hotkey::HotkeyHandler;
use crate::handlers::preset::{IR_STILL_OFF, PresetHandler};
use crate::history::{self, Group, HistoryHandle, Snapshot};
use crate::i18n::{self, fill};
use crate::messages::{
    LevelsMessage, Message, NamTabMessage, PresetMessage, StatusMessage, StoreOp, StoreOutcome,
    TunerMessage,
};
use crate::stages::{ParamUpdate, StageCategory, StageConfig, StageType, apply_stage_config};
use crate::tabs::{Tab, tab_for_stage};
use crate::theme::ColorTheme;
pub use crate::theme::{tab_active as tab_button_active, tab_inactive as tab_button_inactive};
use crate::tr;
use crate::zoom::ZoomState;
use gate_meters::GateMeters;
pub use keys::unless_typing;
pub use layout::view_tab_panel;
use layout::{content_column, on_list_edge, on_word_edge};
use rustortion_core::preset::{InputFilterConfig, Preset};

const REBUILD_INTERVAL: Duration = Duration::from_millis(100);
/// How often the shared preset folder is checked for changes made elsewhere (PS-4).
const PRESET_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// A write still out after this says `Saving...` (TB-5a); `every` first fires one interval in.
const PRESET_BUSY_INTERVAL: Duration = Duration::from_secs(1);

/// Result of `SharedApp::update()` — either handled (with a task) or unhandled
/// (the message is returned so the outer shell can process it).
pub enum UpdateResult {
    Handled(Task<Message>),
    Unhandled(Message),
}

/// Shared application state that is common across standalone and plugin GUIs.
/// Generic over the audio backend (`B: ParamBackend`).
pub struct SharedApp<B: ParamBackend> {
    pub backend: B,
    pub stages: Vec<StageConfig>,
    pub collapsed_stages: Vec<bool>,
    pub dirty_params: HashMap<(usize, &'static str), f32>,
    pub active_tab: Tab,
    pub ir_cabinet_control: IrCabinetControl,
    pub pitch_shift_control: PitchShiftControl,
    pub preset_handler: PresetHandler,
    pub peak_meter_display: PeakMeterDisplay,
    pub hotkey_handler: HotkeyHandler,
    pub input_filter_config: InputFilterConfig,
    pub oversampling_factor: u32,
    /// The recording in progress, from its start instant; the standalone sets it (TB-16).
    pub recording: Option<Recording>,
    pub nam_browser: NamBrowser,
    /// The palette the GUI draws with; each shell persists it.
    pub theme: ColorTheme,
    /// The plugin's ⚙ settings sheet is open.
    pub show_settings: bool,
    /// The Tuner sheet; open means the backend's tuner is on and the output muted.
    pub tuner: TunerSheet,
    /// The status and hint slot in the tab row; `status.report(..)` shows a result there.
    pub status: StatusSlot,
    /// Stage readings per chain position, for the gate dots (NG-4).
    pub gate_meters: GateMeters,
    /// Undo / Redo (RL-3 §UN); the shell creates it (the plugin's editor, for now).
    pub history: HistoryHandle,
    /// The UI zoom picked and the step drawn (ZM); the shell fits `shown` to its window.
    pub zoom: ZoomState,
}

/// `task` and the NAM list's `scroll` side by side: a preset's load must not hold a scroll up.
fn and_scroll(task: Task<Message>, scroll: Task<Message>) -> Task<Message> {
    match (task.units(), scroll.units()) {
        (_, 0) => task,
        (0, _) => scroll,
        _ => Task::batch([task, scroll]),
    }
}

/// What a message records, worked out before it is applied (UN-2, UN-4).
enum StepPlan {
    /// A further change to the control the step on top is taking.
    Join,
    New(Box<NewStep>),
}

struct NewStep {
    name: StepName,
    group: Option<Group>,
    /// The state the step returns to.
    before: Snapshot,
    /// A step even though nothing has changed yet (Revert's load arrives later).
    force: bool,
    /// A switch away from this edited preset says its edits are kept (TB-10).
    kept: Option<String>,
    /// The message itself posts a line whose `Undo` takes this step (AM-6, TB-9).
    posts_line: bool,
}

enum StepName {
    Fixed(String),
    /// `Load '<name>'`, named after the preset selected once the message is applied.
    Load,
}

impl<B: ParamBackend> SharedApp<B> {
    /// The iced theme both shells hand to iced.
    pub fn iced_theme(&self) -> iced::Theme {
        self.theme.theme()
    }

    pub fn update(&mut self, message: Message) -> UpdateResult {
        // Ticks change no rig state: no preset copy per tick, and no turn of a load (m2, m3).
        let tick = matches!(
            message,
            Message::StageMeterPoll(_)
                | Message::PeakMeterUpdate
                | Message::RebuildTick
                | Message::Status(StatusMessage::Tick(_))
                | Message::Preset(PresetMessage::Poll | PresetMessage::BusyTick)
                | Message::Tuner(TunerMessage::Update)
                | Message::Nam(NamTabMessage::ListScrolled(..))
        );
        let list = self.list_picture();
        let now = self.history.now();
        let step = self.begin_step(&message, now);
        let result = self.apply(message);
        if let Some(step) = step {
            self.end_step(step, now);
        }
        // UN-7: the edited mark is recomputed after every change, never set by one. A message
        // left to the shell (its MIDI ticks among them) has not happened yet.
        if !tick && matches!(result, UpdateResult::Handled(_)) {
            self.refresh_edited();
        }
        self.retext_chain_hint();
        self.retext_nam_hints();
        if !self.gate_poll_wanted() {
            self.gate_meters.stopped();
        }
        match result {
            UpdateResult::Handled(task) => {
                UpdateResult::Handled(and_scroll(task, self.list_scroll(list)))
            }
            unhandled @ UpdateResult::Unhandled(_) => unhandled,
        }
    }

    fn apply(&mut self, message: Message) -> UpdateResult {
        match message {
            Message::TabSelected(tab) => {
                self.active_tab = tab;
                // Pin the implicit "first NAM stage" so a later reorder can't change what is shown.
                if tab == Tab::Nam
                    && let Some(idx) = self.nam_browser.focused_stage(&self.stages)
                {
                    self.nam_browser.focus_stage(idx);
                }
            }
            Message::OpenStage(idx) => return UpdateResult::Handled(self.open_stage(idx)),
            Message::SetStages(stages) => {
                self.show_stages(stages);
                let mark = self.gate_meters.mark();
                self.update_processor_chain();
                self.gate_meters.edit_sent(mark);
                self.backend.persist_chain_state(&self.stages);
            }
            Message::SetInputFilters(config) => {
                self.input_filter_config = config;
                self.backend.set_input_filter(&self.input_filter_config);
            }
            Message::InputFilterHighpassToggle(enabled) => {
                self.input_filter_config.hp_enabled = enabled;
                self.backend.set_input_filter(&self.input_filter_config);
            }
            Message::InputFilterHighpassCutoff(cutoff) => {
                self.input_filter_config.hp_cutoff = cutoff;
                self.backend.set_input_filter(&self.input_filter_config);
            }
            Message::InputFilterLowpassToggle(enabled) => {
                self.input_filter_config.lp_enabled = enabled;
                self.backend.set_input_filter(&self.input_filter_config);
            }
            Message::InputFilterLowpassCutoff(cutoff) => {
                self.input_filter_config.lp_cutoff = cutoff;
                self.backend.set_input_filter(&self.input_filter_config);
            }
            Message::RebuildTick => self.flush_dirty_params(),
            Message::AddStage(kind) => {
                let mark = self.gate_meters.mark();
                if self.insert_stage(StageConfig::from(kind)).is_some() {
                    self.gate_meters.edit_sent(mark);
                }
            }
            Message::RemoveStage(idx) => {
                if idx < self.stages.len() {
                    self.flush_dirty_params();
                    // AM-6, with its Undo.
                    let label = history::stage_label(self.stages[idx].stage_type(), idx);
                    let line = fill(tr!(status_removed), &[&label]);
                    report_undoable(&mut self.status, line);
                    self.stages.remove(idx);
                    self.collapsed_stages.remove(idx);
                    self.nam_browser.chain_edited(ChainEdit::Removed(idx));
                    let mark = self.gate_meters.mark();
                    self.backend.remove_stage(idx);
                    self.gate_meters.edit_sent(mark);
                    self.backend.persist_chain_state(&self.stages);
                }
            }
            Message::MoveStageUp(idx) => {
                if idx < self.stages.len() {
                    let category = self.stages[idx].category();
                    if let Some(prev) = (0..idx)
                        .rev()
                        .find(|&i| self.stages[i].category() == category)
                    {
                        self.flush_dirty_params();
                        self.stages.swap(prev, idx);
                        self.collapsed_stages.swap(prev, idx);
                        self.nam_browser.chain_edited(ChainEdit::Swapped(prev, idx));
                        let mark = self.gate_meters.mark();
                        self.backend.swap_stages(prev, idx);
                        self.gate_meters.edit_sent(mark);
                        self.backend.persist_chain_state(&self.stages);
                    }
                }
            }
            Message::MoveStageDown(idx) => {
                if idx < self.stages.len() {
                    let category = self.stages[idx].category();
                    if let Some(next) = (idx + 1..self.stages.len())
                        .find(|&i| self.stages[i].category() == category)
                    {
                        self.flush_dirty_params();
                        self.stages.swap(idx, next);
                        self.collapsed_stages.swap(idx, next);
                        self.nam_browser.chain_edited(ChainEdit::Swapped(idx, next));
                        let mark = self.gate_meters.mark();
                        self.backend.swap_stages(idx, next);
                        self.gate_meters.edit_sent(mark);
                        self.backend.persist_chain_state(&self.stages);
                    }
                }
            }
            Message::ToggleStageCollapse(idx) => {
                if let Some(collapsed) = self.collapsed_stages.get_mut(idx) {
                    *collapsed = !*collapsed;
                }
            }
            Message::ToggleAllStagesCollapse => {
                if let Some(cat) = self.active_tab.stage_category() {
                    let category_indices: Vec<usize> = self
                        .stages
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| s.category() == cat && !matches!(s, StageConfig::Nam(_)))
                        .map(|(i, _)| i)
                        .collect();

                    let any_expanded = category_indices
                        .iter()
                        .any(|&i| !self.collapsed_stages.get(i).copied().unwrap_or(false));

                    for &i in &category_indices {
                        if let Some(c) = self.collapsed_stages.get_mut(i) {
                            *c = any_expanded;
                        }
                    }
                }
            }
            Message::ToggleStageBypass(idx) => {
                if let Some(stage) = self.stages.get_mut(idx) {
                    let new_state = !stage.bypassed();
                    stage.set_bypassed(new_state);
                    self.backend.set_bypass(idx, new_state);
                    self.backend.persist_chain_state(&self.stages);
                }
            }
            Message::IrSelected(ir_name) => {
                self.ir_cabinet_control
                    .set_selected_ir(Some(ir_name.clone()));
                self.backend.set_ir(&ir_name);
            }
            Message::IrBypassed(bypassed) => {
                self.ir_cabinet_control.set_bypassed(bypassed);
                self.backend.set_ir_bypass(bypassed);
            }
            Message::IrGainChanged(gain) => {
                self.ir_cabinet_control.set_gain(gain);
                self.backend.set_ir_gain(gain);
            }
            Message::PitchShiftChanged(semitones) => {
                self.pitch_shift_control.set_semitones(semitones);
                self.backend.set_pitch_shift(semitones);
            }
            Message::OversamplingChanged(factor) => {
                self.oversampling_factor = factor;
                self.backend.set_oversampling(factor);
                self.flush_dirty_params();
                let mark = self.gate_meters.mark();
                self.backend.set_amp_chain(&self.stages);
                self.gate_meters.rebuild_sent(mark);
            }
            Message::Stage(idx, stage_msg) => {
                if let Some(stage) = self.stages.get_mut(idx) {
                    match apply_stage_config(stage, stage_msg) {
                        Some(ParamUpdate::Changed(name, value)) => {
                            self.dirty_params.insert((idx, name), value);
                            self.backend.persist_chain_state(&self.stages);
                        }
                        Some(ParamUpdate::NeedsStageRebuild) => {
                            self.flush_dirty_params();
                            let mark = self.gate_meters.mark();
                            self.backend.rebuild_stage(idx, &self.stages[idx]);
                            self.gate_meters.rebuild_sent(mark);
                            self.backend.persist_chain_state(&self.stages);
                        }
                        None => {}
                    }
                }
            }
            Message::Nam(msg) => {
                // A model click can add a stage; a rescan rebuilds every NAM stage.
                let mark = self.gate_meters.mark();
                let (len, rescan) = (self.stages.len(), matches!(msg, NamTabMessage::Rescan));
                self.handle_nam(msg);
                let rebuilt =
                    rescan && self.stages.iter().any(|s| matches!(s, StageConfig::Nam(_)));
                if self.stages.len() != len {
                    self.gate_meters.edit_sent(mark);
                } else if rebuilt {
                    self.gate_meters.rebuild_sent(mark);
                }
            }
            Message::Undo => self.travel(true),
            Message::Redo => self.travel(false),
            Message::Hotkey(msg) => return self.handle_hotkey(msg),
            Message::KeyPressed(key, modifiers) => {
                return self.handle_key_pressed(&key, modifiers);
            }
            Message::PeakMeterUpdate => {
                self.poll_levels();
                self.refetch_irs_when_ready();
            }
            Message::Levels(msg) => self.update_levels(msg),
            Message::StageMeterPoll(now) => self.poll_stage_meters(now),
            Message::ThemeChanged(theme) => self.theme = theme,
            Message::ZoomChanged(zoom) => self.zoom.pick(zoom),
            // A failed save keeps the pick for this session (RL-3l §4).
            Message::LanguageChanged(language) => {
                if let Some(line) = pick_language(&self.backend, language, i18n::set_language) {
                    self.status.report(StatusKind::Error, line, None);
                }
            }
            // Only a shell without a Settings dialog has the ⚙ that opens the sheet.
            Message::OpenSettingsSheet => {
                self.show_settings = !self.backend.capabilities().has_settings_dialog;
            }
            Message::CloseSettingsSheet => self.show_settings = false,
            Message::Status(msg) => {
                if let (StatusMessage::Tick(now), Some(recording)) = (&msg, &mut self.recording) {
                    recording.tick(*now);
                }
                self.status.update(msg, self.bar_state());
            }
            Message::Preset(msg) => {
                let selecting = match &msg {
                    PresetMessage::Select(name) => Some((None, name.clone())),
                    PresetMessage::Pick(preset_ref) => {
                        Some((Some(preset_ref.clone()), preset_ref.name.clone()))
                    }
                    _ => None,
                };
                let task = self.preset_handler.handle(
                    msg,
                    &mut self.status,
                    self.stages.clone(),
                    self.ir_cabinet_control.get_selected_ir(),
                    self.ir_cabinet_control.get_gain(),
                    self.ir_cabinet_control.is_bypassed(),
                    self.pitch_shift_control.get_semitones(),
                    self.input_filter_config,
                );
                // TB-18: the description of the preset now selected (not of one a guard refused).
                if let Some((by_ref, name)) = selecting
                    && self.preset_handler.selected_preset_name() == Some(name.as_str())
                    && by_ref.is_none_or(|r| self.preset_handler.selected_ref() == Some(&r))
                {
                    let preset = self.preset_handler.get_selected_preset();
                    self.status
                        .describe_preset(preset.as_ref().and_then(|p| p.description.as_deref()));
                }
                // Notify backend of the new preset index for DAW state persistence
                if let Some(idx) = self.preset_handler.selected_preset_index() {
                    self.backend.set_preset_index(idx);
                }
                return UpdateResult::Handled(task);
            }
            Message::Tuner(msg) => self.handle_tuner(msg),
            other => return UpdateResult::Unhandled(other),
        }

        UpdateResult::Handled(Task::none())
    }

    /// Show `stages` as the chain without telling the backend (a chain the engine
    /// already runs, such as one a plugin host loaded).
    pub fn show_stages(&mut self, stages: Vec<StageConfig>) {
        self.collapsed_stages.resize(stages.len(), false);
        self.stages = stages;
        self.dirty_params.clear();
        self.nam_browser.chain_edited(ChainEdit::Replaced);
        // C3e: readings belong to the old list's positions.
        self.gate_meters.clear();
    }

    // -- Undo / Redo (RL-3 §UN) ---------------------------------------------------

    /// The rig, the selection and its baseline, as a step keeps them.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            rig: self.rig_preset(),
            selection: self.preset_handler.selection(),
        }
    }

    /// The step `message` would make: its name, the slider it joins, the state before (UN-6,
    /// UN-4). `None` for what is not covered (UN-3) and for the messages of a load in flight.
    fn begin_step(&self, message: &Message, now: iced::time::Instant) -> Option<StepPlan> {
        let fixed = StepName::Fixed;
        let loading = self.preset_handler.load_in_flight();
        let stage_label = |idx: usize| {
            self.stages
                .get(idx)
                .map(|s| history::stage_label(s.stage_type(), idx))
        };
        let (name, group, force) = match message {
            Message::Stage(idx, msg) => {
                let (name, continuous) = history::stage_step(self.stages.get(*idx)?, *idx, msg);
                let group = continuous.then(|| Group::StageParam {
                    stage: *idx,
                    param: name.clone(),
                });
                (fixed(name), group, false)
            }
            Message::ToggleStageBypass(idx) => {
                let words = if self.stages.get(*idx)?.bypassed() {
                    tr!(step_on)
                } else {
                    tr!(step_off)
                };
                (fixed(fill(words, &[&stage_label(*idx)?])), None, false)
            }
            Message::AddStage(kind) => {
                let kind = *kind;
                let at = self.category_end_index(kind.category());
                let label = history::stage_label(kind, at);
                (fixed(fill(tr!(step_add), &[&label])), None, false)
            }
            Message::RemoveStage(idx) => (
                fixed(fill(tr!(step_remove), &[&stage_label(*idx)?])),
                None,
                false,
            ),
            Message::MoveStageUp(idx) | Message::MoveStageDown(idx) => (
                fixed(fill(tr!(step_move), &[&stage_label(*idx)?])),
                None,
                false,
            ),
            Message::Nam(NamTabMessage::ModelClicked(_)) => {
                let name = if self.nam_browser.focused_stage(&self.stages).is_some() {
                    tr!(step_model).to_owned()
                } else {
                    let at = self.category_end_index(StageCategory::Amp);
                    fill(tr!(step_add), &[&history::stage_label(StageType::Nam, at)])
                };
                (fixed(name), None, false)
            }
            Message::Nam(NamTabMessage::AddStage) => {
                let label = history::stage_label(StageType::Nam, self.nam_insert_index());
                (fixed(fill(tr!(step_add), &[&label])), None, false)
            }
            Message::IrSelected(_) | Message::IrBypassed(_) if !loading => {
                (fixed(tr!(step_cabinet_ir).to_owned()), None, false)
            }
            Message::IrGainChanged(_) if !loading => (
                fixed(tr!(step_cabinet_ir).to_owned()),
                Some(Group::IrGain),
                false,
            ),
            Message::PitchShiftChanged(_) if !loading => {
                (fixed(tr!(step_pitch_shift).to_owned()), None, false)
            }
            Message::InputFilterHighpassToggle(_) | Message::InputFilterLowpassToggle(_) => {
                (fixed(tr!(step_input_filters).to_owned()), None, false)
            }
            Message::InputFilterHighpassCutoff(_) => (
                fixed(tr!(step_input_filters).to_owned()),
                Some(Group::HighpassCutoff),
                false,
            ),
            Message::InputFilterLowpassCutoff(_) => (
                fixed(tr!(step_input_filters).to_owned()),
                Some(Group::LowpassCutoff),
                false,
            ),
            // A delete of the selected preset loads the next one (TB-15).
            Message::Preset(
                PresetMessage::Select(_)
                | PresetMessage::Pick(_)
                | PresetMessage::Stored(StoreOutcome {
                    op: StoreOp::Delete { .. },
                    ..
                }),
            ) => (StepName::Load, None, false),
            Message::Preset(PresetMessage::Revert) => {
                let reverts = self
                    .preset_handler
                    .revert_messages(&self.rig_preset())
                    .is_some();
                (fixed(tr!(revert).to_owned()), None, reverts)
            }
            _ => return None,
        };
        if self.history.joins(group.as_ref(), now) {
            return Some(StepPlan::Join);
        }
        // A switch, not the load after a delete, which says `Deleted` instead (m3).
        let switch = matches!(
            message,
            Message::Preset(PresetMessage::Select(_) | PresetMessage::Pick(_))
        );
        let posts_line = matches!(
            message,
            Message::RemoveStage(_) | Message::Preset(PresetMessage::Revert)
        );
        let kept = (switch && self.preset_handler.shows_edited())
            .then(|| {
                self.preset_handler
                    .selected_preset_name()
                    .map(str::to_owned)
            })
            .flatten();
        Some(StepPlan::New(Box::new(NewStep {
            name,
            group,
            before: self.snapshot(),
            force,
            kept,
            posts_line,
        })))
    }

    /// Record the planned step if the message changed anything.
    fn end_step(&mut self, plan: StepPlan, now: iced::time::Instant) {
        let step = match plan {
            StepPlan::Join => return self.history.touch(now),
            StepPlan::New(step) => step,
        };
        let moved = step.before.selection.selected() != self.preset_handler.selected_ref();
        if !(step.force || moved || !same_rig(&step.before.rig, &self.rig_preset())) {
            return;
        }
        let name = match step.name {
            StepName::Fixed(name) => name,
            // A delete that leaves nothing to load is no step (ruling 3).
            StepName::Load => match self.preset_handler.selected_preset_name() {
                Some(selected) => fill(tr!(step_load), &[selected]),
                None => return,
            },
        };
        self.history.push(name, step.group, step.before, now);
        // An earlier line's `Undo` would now take this step instead of its own.
        if !step.posts_line {
            self.status.withdraw(history::UNDO_LINE);
        }
        // The same switch's IR line stays up: it asks for an answer, this one only tells (C2).
        let ir_line = self.status.shows(IR_STILL_OFF);
        if let Some(old) = step.kept.filter(|_| moved && !ir_line) {
            report_undoable(&mut self.status, fill(tr!(status_edits_kept), &[&old]));
        }
        self.retext_history_hints();
    }

    /// Undo (`back`) or redo one step and say which (UN-6). Nothing moves under a prompt (TB-17).
    fn travel(&mut self, back: bool) {
        if self.preset_handler.is_prompt_visible() {
            return;
        }
        self.flush_dirty_params();
        let current = self.snapshot();
        let taken = if back {
            self.history.undo(current)
        } else {
            self.history.redo(current)
        };
        let Some((name, snapshot)) = taken else {
            return;
        };
        self.status.withdraw(history::UNDO_LINE);
        self.apply_snapshot(snapshot);
        let words = if back {
            tr!(status_undid)
        } else {
            tr!(status_redid)
        };
        self.status
            .report(StatusKind::Info, fill(words, &[&name]), None);
        self.retext_history_hints();
    }

    /// Put `snapshot` back at once, telling the backend only what differs.
    fn apply_snapshot(&mut self, snapshot: Snapshot) {
        let Snapshot { rig, selection } = snapshot;
        let now = self.rig_preset();
        if serde_json::to_value(&rig.stages).ok() != serde_json::to_value(&now.stages).ok() {
            self.show_stages(rig.stages);
            let mark = self.gate_meters.mark();
            self.update_processor_chain();
            self.gate_meters.edit_sent(mark);
            self.backend.persist_chain_state(&self.stages);
        }
        // As a load: a rig without an IR leaves the IR alone.
        if let Some(ir) = rig.ir_name.filter(|ir| now.ir_name.as_ref() != Some(ir)) {
            self.backend.set_ir(&ir);
            self.ir_cabinet_control.set_selected_ir(Some(ir));
        }
        if let Some(bypassed) = rig.ir_enabled.map(|on| !on)
            && bypassed != self.ir_cabinet_control.is_bypassed()
        {
            self.ir_cabinet_control.set_bypassed(bypassed);
            self.backend.set_ir_bypass(bypassed);
        }
        if rig.ir_gain.to_bits() != now.ir_gain.to_bits() {
            self.ir_cabinet_control.set_gain(rig.ir_gain);
            self.backend.set_ir_gain(rig.ir_gain);
        }
        if rig.pitch_shift_semitones != now.pitch_shift_semitones {
            self.pitch_shift_control
                .set_semitones(rig.pitch_shift_semitones);
            self.backend.set_pitch_shift(rig.pitch_shift_semitones);
        }
        if serde_json::to_value(rig.input_filters).ok()
            != serde_json::to_value(now.input_filters).ok()
        {
            self.input_filter_config = rig.input_filters;
            self.backend.set_input_filter(&self.input_filter_config);
        }
        if self
            .preset_handler
            .restore_selection(selection, &mut self.status)
            && let Some(idx) = self.preset_handler.selected_preset_index()
        {
            self.backend.set_preset_index(idx);
        }
    }

    /// A glyph hint still up names the step the glyph takes now.
    fn retext_history_hints(&mut self) {
        let steps = self.history.names();
        let Some(key) = self.status.hint_key() else {
            return;
        };
        let text = match key {
            HintKey::Named(UNDO_HINT) => history::hint_text(true, steps.undo.as_deref()),
            HintKey::Named(REDO_HINT) => history::hint_text(false, steps.redo.as_deref()),
            _ => return,
        };
        let hint = StatusMessage::Hint {
            key,
            text: text.into(),
        };
        self.status.update(hint, self.bar_state());
    }

    // -- Gate dots (NG-4) ------------------------------------------------------

    /// One meter poll: both peaks, xruns and CPU. A peak reaching 0 dB latches its block's
    /// clip mark and posts the sticky warning once (SG-5).
    fn poll_levels(&mut self) {
        let out = match self.backend.get_peak_meter_info() {
            Some(ExternalEvent::PeakMeterUpdate {
                info,
                xrun_count,
                cpu_load,
            }) => Some((info, xrun_count, cpu_load)),
            _ => None,
        };
        let input = self.backend.get_input_peak_info();
        let polled = self.peak_meter_display.poll(out, input);
        for (trim, clipped) in [
            (Trim::Input, polled.clipped_in),
            (Trim::Output, polled.clipped_out),
        ] {
            if clipped {
                self.status.report_as(
                    level_block::clip_status_key(trim),
                    StatusKind::Warning,
                    level_block::clip_status_text(trim, tr!()),
                    None,
                );
            }
        }
    }

    /// A trim or clip-mark message (SG-5, SG-6). A drag opens the host gesture before every
    /// set (the backend ignores a second begin, and reopens one after its idle end).
    fn update_levels(&mut self, message: LevelsMessage) {
        match message {
            LevelsMessage::TrimDragged(trim, db) => {
                self.backend.begin_trim_edit(trim);
                self.set_trim(trim, db);
                self.peak_meter_display.drag_moved(trim);
            }
            LevelsMessage::TrimReset(trim) => {
                self.set_trim(trim, level_block::TRIM_DEFAULT_DB);
            }
            LevelsMessage::TrimReleased(trim) => {
                self.peak_meter_display.drag_ended(trim);
                self.backend.end_trim_edit(trim);
            }
            LevelsMessage::TrimLeft(trim) => {
                let bar = self.bar_state();
                self.status
                    .update(StatusMessage::HintEnd(level_block::trim_hint(trim)), bar);
                if self.peak_meter_display.drag_ended(trim) {
                    self.backend.end_trim_edit(trim);
                }
            }
            LevelsMessage::ClearClip(trim) => {
                if self.peak_meter_display.clear_clip(trim) {
                    self.status.withdraw(level_block::clip_status_key(trim));
                }
                // The meter's hint goes with the latch; its exit may never come.
                let bar = self.bar_state();
                self.status
                    .update(StatusMessage::HintEnd(level_block::meter_hint(trim)), bar);
            }
        }
    }

    fn set_trim(&self, trim: Trim, db: f32) {
        match trim {
            Trim::Input => self.backend.set_input_trim_db(db),
            Trim::Output => self.backend.set_output_trim_db(db),
        }
    }

    /// Poll only with stage meters and a gate that is not bypassed on the open tab (R-3).
    pub fn gate_poll_wanted(&self) -> bool {
        self.backend.capabilities().has_stage_meters
            && self.stages.iter().any(|s| {
                matches!(s, StageConfig::NoiseGate(_))
                    && !s.bypassed()
                    && tab_for_stage(s) == self.active_tab
            })
    }

    /// The dot for the stage at `idx`, by D-4: none unless a gate, not bypassed, with meters.
    pub fn gate_dot(&self, idx: usize) -> Option<DotState> {
        let stage @ StageConfig::NoiseGate(cfg) = self.stages.get(idx)? else {
            return None;
        };
        if stage.bypassed() || !self.backend.capabilities().has_stage_meters {
            return None;
        }
        Some(gate_dot::dot_state(
            self.gate_meters.reading(idx),
            cfg.range_db,
        ))
    }

    /// One take, then the hint follows the dot under the pointer (D-7).
    fn poll_stage_meters(&mut self, now: iced::time::Instant) {
        self.gate_meters.poll(&self.backend, now);
        if let Some(key @ HintKey::GateDot { stage }) = self.status.hint_key()
            && let Some(state) = self.gate_dot(stage)
        {
            self.status.retext_hint(key, gate_dot::hint_text(state));
        }
    }

    // -- View methods --------------------------------------------------------

    /// Main content view: preset bar, levels row, tab row, tab content, chain line (layout C),
    /// and the shared sheets (⚙, Tuner); the shell adds its own dialogs over it.
    pub fn view(&self) -> Element<'_, Message> {
        let tab_content = match self.active_tab {
            Tab::Amp => self.view_amp_tab(),
            Tab::Effects => self.view_effects_tab(),
            Tab::Cabinet => self.view_cabinet_tab(),
            Tab::Io => self.view_io_tab(),
            Tab::Nam => self.view_nam_tab(),
        };

        // The ⚙ ends on the edge, its cell's padding past it (TB-6). The content is the one
        // Fill, so a wrapping chain line takes its height from the content alone (FR-4).
        let mut main = column![on_word_edge(self.view_header())].spacing(SPACING_NORMAL);
        if let Some(meter_row) = self.view_meter_row() {
            main = main.push(on_list_edge(meter_row));
        }
        let main = main
            .push(on_list_edge(self.view_tab_bar()))
            .push(tab_content)
            .push(on_list_edge(self.view_chain_line()));

        let root = content_column(main);
        if self.show_settings {
            let sheet = settings_sheet::SheetView::of(
                &self.stages,
                self.theme,
                self.zoom.chosen,
                self.oversampling_factor,
                self.backend.sample_rate(),
            );
            settings_sheet::over(root, sheet, Message::CloseSettingsSheet)
        } else {
            self.with_tuner_sheet(root)
        }
    }

    // -- Subscription --------------------------------------------------------

    pub fn subscription(&self) -> Subscription<Message> {
        let rebuild_sub = if self.dirty_params.is_empty() {
            Subscription::none()
        } else {
            time::every(REBUILD_INTERVAL).map(|_| Message::RebuildTick)
        };

        let peak_meter_sub = if self.backend.capabilities().has_peak_meter {
            // m2: slower once the readings stop moving, so an idle window stops redrawing at
            // 50 fps (iced redraws after every message).
            time::every(self.peak_meter_display.poll_interval()).map(|_| Message::PeakMeterUpdate)
        } else {
            Subscription::none()
        };

        let keyboard_sub = iced::event::listen_with(key_message);

        // F-12: only while a timed status line or a recording is live.
        let status_sub = if self.status.needs_tick() || self.recording.is_some() {
            time::every(status_slot::TICK).map(|now| Message::Status(StatusMessage::Tick(now)))
        } else {
            Subscription::none()
        };

        let preset_sub = if self.preset_handler.polls() {
            time::every(PRESET_POLL_INTERVAL).map(|_| Message::Preset(PresetMessage::Poll))
        } else {
            Subscription::none()
        };

        let gate_sub = if self.gate_poll_wanted() {
            time::every(gate_meters::POLL_INTERVAL).map(Message::StageMeterPoll)
        } else {
            Subscription::none()
        };

        let busy_sub = if self.preset_handler.is_saving() {
            time::every(PRESET_BUSY_INTERVAL).map(|_| Message::Preset(PresetMessage::BusyTick))
        } else {
            Subscription::none()
        };

        Subscription::batch(vec![
            rebuild_sub,
            peak_meter_sub,
            keyboard_sub,
            status_sub,
            preset_sub,
            busy_sub,
            gate_sub,
            self.tuner_subscription(),
        ])
    }

    // -- Helpers -------------------------------------------------------------

    /// Find the index after the last stage of the given category.
    fn category_end_index(&self, category: StageCategory) -> usize {
        match category {
            StageCategory::Amp => self
                .stages
                .iter()
                .enumerate()
                .filter(|(_, s)| s.category() == StageCategory::Amp)
                .map(|(i, _)| i + 1)
                .next_back()
                .unwrap_or(0),
            StageCategory::Effect => self.stages.len(),
        }
    }

    pub fn flush_dirty_params(&mut self) {
        for ((idx, name), value) in self.dirty_params.drain() {
            self.backend.begin_edit(idx, name);
            self.backend.set_parameter(idx, name, value);
            self.backend.end_edit(idx, name);
        }
    }

    fn update_processor_chain(&self) {
        self.backend.set_amp_chain(&self.stages);
    }
}

/// A line whose `Undo` word takes the step just made (SS-6); the next step withdraws it.
fn report_undoable(status: &mut StatusSlot, line: String) {
    let undo = StatusAction::new(tr!(undo), Message::Undo);
    status.report_as(history::UNDO_LINE, StatusKind::Info, line, Some(undo));
}

/// Applies a language pick through `set` and saves it per user; `Some` is the line saying the
/// save failed. Tests pass a recording `set`: the global language is shared across test threads.
fn pick_language(
    backend: &impl ParamBackend,
    language: i18n::Language,
    set: impl FnOnce(i18n::Language),
) -> Option<String> {
    set(language);
    backend
        .save_language(language)
        .err()
        .map(|e| fill(tr!(status_language_not_saved), &[&e]))
}

/// The rigs store the same (a preset's JSON; `StageConfig` has no `PartialEq`).
fn same_rig(a: &Preset, b: &Preset) -> bool {
    serde_json::to_value(a).ok() == serde_json::to_value(b).ok()
}

/// Key presses no widget took, plus Esc even when a focused text field took it to blur
/// itself (Esc must still cancel Save As).
fn key_message(
    event: iced::Event,
    status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    let iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modifiers,
        repeat: false,
        ..
    }) = event
    else {
        return None;
    };
    let escape = matches!(key, keyboard::Key::Named(keyboard::key::Named::Escape));
    (escape || status == iced::event::Status::Ignored)
        .then_some(Message::KeyPressed(key, modifiers))
}
