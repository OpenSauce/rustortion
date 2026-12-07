mod chain;
pub mod gate_meters;
mod header;
mod keys;
mod layout;
mod nam;
mod tab_views;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use iced::widget::column;
use iced::{Element, Subscription, Task, keyboard, time, time::Duration};

use crate::backend::{ExternalEvent, ParamBackend};
use crate::components::ir_cabinet_control::IrCabinetControl;
use crate::components::nam_browser::NamBrowser;
use crate::components::nam_browser::selection::ChainEdit;
use crate::components::peak_meter::PeakMeterDisplay;
use crate::components::pitch_shift_control::PitchShiftControl;
use crate::components::preset_bar::Recording;
use crate::components::settings_sheet;
use crate::components::status_slot::{self, HintKey, StatusKind, StatusSlot};
use crate::components::widgets::common::SPACING_NORMAL;
use crate::components::widgets::gate_dot::{self, DotState};
use crate::handlers::hotkey::HotkeyHandler;
use crate::handlers::preset::PresetHandler;
use crate::i18n::fill;
use crate::messages::{Message, NamTabMessage, PresetMessage, StatusMessage};
use crate::stages::{
    ParamUpdate, StageCategory, StageConfig, StageType, apply_stage_config, stage_type_label,
};
use crate::tabs::{Tab, tab_for_stage};
use crate::theme::ColorTheme;
pub use crate::theme::{tab_active as tab_button_active, tab_inactive as tab_button_inactive};
use crate::tr;
use gate_meters::GateMeters;
pub use layout::view_tab_panel;
use layout::{content_column, on_list_edge, on_word_edge};
use rustortion_core::preset::InputFilterConfig;

const REBUILD_INTERVAL: Duration = Duration::from_millis(100);
const PEAK_METER_POLL_INTERVAL: Duration = Duration::from_millis(20);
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
    pub selected_stage_type: StageType,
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
    /// The status and hint slot in the tab row; `status.report(..)` shows a result there.
    pub status: StatusSlot,
    /// Stage readings per chain position, for the gate dots (NG-4).
    pub gate_meters: GateMeters,
}

impl<B: ParamBackend> SharedApp<B> {
    /// The iced theme both shells hand to iced.
    pub fn iced_theme(&self) -> iced::Theme {
        self.theme.theme()
    }

    pub fn update(&mut self, message: Message) -> UpdateResult {
        // The poll changes no rig state: no preset copy per tick, and no turn of a load (m2, m3).
        let refresh = !matches!(message, Message::StageMeterPoll(_));
        let result = self.apply(message);
        // UN-7: the edited mark is recomputed after every change, never set by one.
        if refresh {
            self.refresh_edited();
        }
        if !self.gate_poll_wanted() {
            self.gate_meters.stopped();
        }
        result
    }

    fn apply(&mut self, message: Message) -> UpdateResult {
        match message {
            Message::TabSelected(tab) => {
                self.active_tab = tab;
                self.sync_stage_type_with_tab(tab);
                // Pin the implicit "first NAM stage" so a later reorder can't change what is shown.
                if tab == Tab::Nam
                    && let Some(idx) = self.nam_browser.focused_stage(&self.stages)
                {
                    self.nam_browser.focus_stage(idx);
                }
            }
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
            Message::AddStage => {
                let mark = self.gate_meters.mark();
                if self
                    .insert_stage(StageConfig::from(self.selected_stage_type))
                    .is_some()
                {
                    self.gate_meters.edit_sent(mark);
                }
            }
            Message::RemoveStage(idx) => {
                if idx < self.stages.len() {
                    self.flush_dirty_params();
                    // AM-6; its Undo action comes with the history (RL-3d2).
                    let removed = stage_type_label(&self.stages[idx].stage_type());
                    let label = format!("{removed} {}", idx + 1);
                    let line = fill(tr!(status_removed), &[&label]);
                    self.status.report(StatusKind::Info, line, None);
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
            Message::StageTypeSelected(stage_type) => {
                self.selected_stage_type = stage_type;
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
            Message::Hotkey(msg) => return self.handle_hotkey(msg),
            Message::KeyPressed(key, modifiers) => {
                return self.handle_key_pressed(&key, modifiers);
            }
            Message::PeakMeterUpdate => {
                if let Some(ExternalEvent::PeakMeterUpdate {
                    info,
                    xrun_count,
                    cpu_load,
                }) = self.backend.get_peak_meter_info()
                {
                    self.peak_meter_display.update(info, xrun_count, cpu_load);
                }
            }
            Message::StageMeterPoll(now) => self.poll_stage_meters(now),
            Message::ThemeChanged(theme) => self.theme = theme,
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

    // -- Gate dots (NG-4) ------------------------------------------------------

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

    /// Main content view (header, preset bar, tab bar, tab content, footer).
    /// Does NOT include dialog overlays — those are added by the outer shell.
    pub fn view(&self) -> Element<'_, Message> {
        let tab_bar = self.view_tab_bar();
        let tab_content = match self.active_tab {
            Tab::Amp => self.view_amp_tab(),
            Tab::Effects => self.view_effects_tab(),
            Tab::Cabinet => self.view_cabinet_tab(),
            Tab::Io => self.view_io_tab(),
            Tab::Nam => self.view_nam_tab(),
        };
        let footer = self.view_footer();

        // Row 1 is the preset bar in both hosts (TB-1); the ⚙ ends on the edge, its cell's
        // padding past it (TB-6). Row 2 holds the OUT meter where the engine meters (K-1).
        let mut main = column![on_word_edge(self.view_header())].spacing(SPACING_NORMAL);
        if let Some(meter_row) = self.view_meter_row() {
            main = main.push(on_list_edge(meter_row));
        }
        let main = main
            .push(on_list_edge(tab_bar))
            .push(tab_content)
            .push(on_list_edge(footer));

        let root = content_column(main);
        if self.show_settings {
            settings_sheet::over(root, self.theme)
        } else {
            root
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
            time::every(PEAK_METER_POLL_INTERVAL).map(|_| Message::PeakMeterUpdate)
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
        ])
    }

    // -- Helpers -------------------------------------------------------------

    /// Reset `selected_stage_type` to the first stage of the new tab's category.
    fn sync_stage_type_with_tab(&mut self, tab: Tab) {
        let Some(category) = tab.stage_category() else {
            return;
        };

        if self.selected_stage_type.category() == category {
            return;
        }

        if let Some(first) = StageType::ALL
            .iter()
            .copied()
            .find(|s| s.category() == category)
        {
            self.selected_stage_type = first;
        }
    }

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
