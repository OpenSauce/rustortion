use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use iced::keyboard::Key;
use iced::keyboard::key::Named;
use iced::widget::container;
use iced::{
    Element, Length, Size, Subscription, Task, Theme, time, time::Duration, time::Instant, window,
};
use log::{debug, error, info, warn};

use crate::audio::manager::Manager;
use crate::backend::StandaloneBackend;
use crate::gui::components::dialogs::settings::{JackStatus, SheetContext};
use crate::gui::handlers::midi::MidiHandler;
use crate::gui::handlers::settings::{LiveHost, SettingsHandler, SettingsHost, Unapplied};
use crate::midi::start_midi_manager;
use crate::settings::{AudioSettings, Settings, TrimDebounce};
use rustortion_core::audio::engine::{newly_rejected, rejected_messages_warning};
use rustortion_core::preset::{
    FACTORY_MANIFEST, MigrationReport, PresetLibrary, PresetRef, SeedReport, default_sources,
    migrate, seed, user_preset_dir,
};
use rustortion_ui::app::{SharedApp, UpdateResult};
use rustortion_ui::backend::ParamBackend;
use rustortion_ui::components::dialogs;
use rustortion_ui::components::ir_cabinet_control::IrCabinetControl;
use rustortion_ui::components::nam_browser::NamBrowser;
use rustortion_ui::components::peak_meter::PeakMeterDisplay;
use rustortion_ui::components::pitch_shift_control::PitchShiftControl;
use rustortion_ui::components::preset_bar::{Recording, elapsed_label};
use rustortion_ui::components::status_slot::{StatusAction, StatusKind, StatusSlot};
use rustortion_ui::handlers::hotkey::HotkeyHandler;
use rustortion_ui::handlers::preset::{PresetHandler, report_preset_setup};
use rustortion_ui::handlers::preset_io::PresetIo;
use rustortion_ui::i18n;
use rustortion_ui::messages::{
    HotkeyMessage, Message, MidiMessage, NamTabMessage, PresetMessage, SettingsMessage, StoreOp,
    StoreOutcome,
};
use rustortion_ui::theme::ColorTheme;
use rustortion_ui::tr;
use rustortion_ui::user_settings;
use rustortion_ui::zoom::{STANDALONE_MIN, UiZoom, ZoomState, fits, min_os};

const MIDI_POLL_INTERVAL: Duration = Duration::from_millis(10);

pub struct AmplifierApp {
    shared: SharedApp<StandaloneBackend>,
    settings: Settings,
    settings_handler: SettingsHandler,
    midi_handler: MidiHandler,
    /// Engine refusal count as of the last warning; read on the peak-meter tick.
    rejected_seen: u32,
    /// Holds trim saves back until a drag settles (not serialised, so not in `Settings`).
    trim_debounce: TrimDebounce,
    return_to_settings: ReturnToSettings,
    /// `user.json`, where a pick is remembered for both hosts' next fresh start (DEF-1).
    user_file: Option<PathBuf>,
    /// The window the zoom is fitted to (ZM-3, ZM-4).
    zoom_window: ZoomWindow,
}

impl AmplifierApp {
    /// Build the application state.
    ///
    /// Fallible on purpose, and deliberately called *before* the iced runtime
    /// starts: a missing JACK server is an expected condition and must surface
    /// as a clean error, not as a panic inside the boot closure.
    pub fn new(settings: Settings) -> Result<Self> {
        let audio_manager = Manager::new(settings.clone())?;
        let mut settings = settings;

        // After JACK, so a launch that fails writes nothing.
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let exe = std::env::current_exe().ok();
        let opened = open_presets(
            user_preset_dir().as_deref(),
            Path::new(&settings.preset_dir),
            &settings.migrated_from,
            &cwd,
            exe.as_deref().and_then(Path::parent),
        )?;
        if opened.migrated_from != settings.migrated_from {
            settings.migrated_from.clone_from(&opened.migrated_from);
            if let Err(e) = settings.save() {
                error!("Failed to save settings: {e}");
            }
        }
        let OpenedPresets {
            library,
            migration,
            seed,
            ..
        } = opened;
        let user_file = user_settings::user_file();
        let shared_last = user_file.as_deref().and_then(|path| {
            user_settings::load_last_preset_from(path)
                .inspect_err(|e| warn!("Ignoring the last preset: {e}"))
                .ok()
                .flatten()
        });
        let selected = startup_selection(
            settings.selected_preset.as_deref(),
            shared_last.as_deref(),
            &library,
        );
        let list = library.list();
        let mut preset_ir_names: Vec<String> = list
            .entries()
            .iter()
            .filter_map(|e| e.preset.ir_name.clone())
            .collect();
        let preset_handler = PresetHandler::shared(PresetIo::spawn(library), list, selected);

        let preset = preset_handler.get_selected_preset().unwrap_or_default();

        let settings_handler = SettingsHandler::new(&settings.audio);

        let ir_bypassed = startup_ir_bypassed(preset.ir_enabled, settings.ir_bypassed);
        let mut ir_cabinet_control = IrCabinetControl::new(ir_bypassed, preset.ir_gain);
        // `ParamBackend::ir_list_complete`'s default, read before the list (C-10).
        let ir_list_complete = audio_manager.sample_rate() != 0;
        ir_cabinet_control.set_available_irs(audio_manager.get_available_irs(), ir_list_complete);

        let pitch_shift_control = PitchShiftControl::new(preset.pitch_shift_semitones);

        if ir_bypassed {
            audio_manager.engine().set_ir_bypass(true);
        }

        audio_manager.engine().set_ir_gain(preset.ir_gain);

        audio_manager
            .engine()
            .set_pitch_shift(preset.pitch_shift_semitones);

        // `ir_name: None` (an old preset, or one saved with no IR) names no IR, so nothing
        // changes; at start-up nothing is loaded yet, so the first IR plays. Never `set_ir("")`.
        if let Some(ir_name) = startup_ir(preset.ir_name, ir_cabinet_control.get_selected_ir()) {
            ir_cabinet_control.set_selected_ir(Some(ir_name.clone()));
            audio_manager.request_ir_load(&ir_name);
        }

        // Preload the IRs the listed presets name.
        preset_ir_names.sort();
        preset_ir_names.dedup();
        audio_manager.preload_irs(&preset_ir_names);

        // Initialize MIDI
        let midi_handle = start_midi_manager();
        let mut midi_handler = MidiHandler::new(midi_handle);

        // Load MIDI mappings from settings
        midi_handler.set_mappings(settings.midi.mappings.clone());

        // Try to connect to saved MIDI controller
        if let Some(controller_name) = &settings.midi.controller_name {
            midi_handler.connect(controller_name);
            debug!("Attempting to reconnect to MIDI controller: {controller_name}");
        }

        let hotkey_handler = HotkeyHandler::new(settings.hotkeys.clone());

        // Sync settings with the actually loaded preset so collapse keys stay consistent
        settings.selected_preset = preset_handler.selected_preset_name().map(str::to_owned);
        // Keep the "last IR state" in step with what is playing; saved with the next settings write.
        settings.ir_bypassed = ir_bypassed;

        let collapsed_stages = Self::restore_collapsed(
            &settings.collapsed_stages,
            &preset.name,
            preset.stages.len(),
        );

        let input_filter_config = preset.input_filters;

        // Build the standalone backend
        let backend = StandaloneBackend::new(audio_manager);

        // Send initial input filters to engine
        backend.set_input_filter(&input_filter_config);

        // Build and send initial chain
        backend.set_amp_chain(&preset.stages);

        let oversampling_factor = backend.oversampling_factor();
        let mut shared = SharedApp {
            backend,
            stages: preset.stages,
            collapsed_stages,
            dirty_params: HashMap::new(),
            active_tab: settings.active_tab,
            ir_cabinet_control,
            pitch_shift_control,
            preset_handler,
            peak_meter_display: PeakMeterDisplay::new(),
            hotkey_handler,
            input_filter_config,
            oversampling_factor,
            recording: None,
            nam_browser: NamBrowser::default(),
            theme: settings.color_theme,
            show_settings: false,
            tuner: rustortion_ui::components::dialogs::tuner::TunerSheet::default(),
            status: rustortion_ui::components::status_slot::StatusSlot::default(),
            gate_meters: rustortion_ui::app::gate_meters::GateMeters::default(),
            history: rustortion_ui::history::HistoryHandle::default(),
            zoom: ZoomState::new(settings.ui_zoom),
        };
        // UN-1: before the preset lines, so an error from those outranks it (SS-3).
        if shared.report_reserved_hotkeys() {
            settings.hotkeys = shared.hotkey_handler.settings().clone();
            if let Err(e) = settings.save() {
                error!("Failed to save settings: {e}");
            }
        }
        report_preset_setup(
            &mut shared.status,
            &migration,
            seed.as_ref().and_then(SeedReport::failure),
        );

        Ok(Self {
            shared,
            settings,
            settings_handler,
            midi_handler,
            rejected_seen: 0,
            trim_debounce: TrimDebounce::default(),
            return_to_settings: ReturnToSettings::default(),
            user_file,
            zoom_window: ZoomWindow::default(),
        })
    }

    pub fn view(&self) -> Element<'_, Message> {
        let main_content = container(self.shared.view())
            .width(Length::Fill)
            .height(Length::Fill);

        let settings = SheetContext {
            settings: &self.settings,
            theme: self.shared.theme,
            zoom: self.shared.zoom,
            oversampling_factor: self.shared.oversampling_factor,
            stages: &self.shared.stages,
        };
        let dialogs = [
            self.settings_handler.view(&settings),
            self.midi_handler.view(),
            self.shared.hotkey_handler.view(),
        ];

        // An open dialog is a sheet over the still-drawn window (RL-2 D-1); a click on its
        // scrim does what Esc does there (SE-9a).
        match dialogs.into_iter().flatten().next() {
            Some(sheet) => {
                let close = scrim_message(self.topmost_own_sheet(), &self.shared.hotkey_handler);
                dialogs::common::over(main_content, sheet, close)
            }
            None => main_content.into(),
        }
    }

    pub fn theme(&self) -> Theme {
        self.shared.iced_theme()
    }

    /// The zoom iced draws at: the step the window holds, not always the pick (ZM-4).
    pub const fn scale_factor(&self) -> f32 {
        self.shared.zoom.shown.factor()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let shared_sub = self.shared.subscription();

        let midi_sub = if self.midi_handler.is_visible()
            || self.midi_handler.get_selected_controller().is_some()
        {
            time::every(MIDI_POLL_INTERVAL).map(|_| Message::Midi(MidiMessage::Update))
        } else {
            Subscription::none()
        };

        // Tagged with the zoom iced converts these events with: it changes with `shown`,
        // and the subscription restarts with it (review C2).
        let window_sub = window::events()
            .with(self.shared.zoom.shown)
            .filter_map(|(zoom, (id, event))| window_message(zoom, id, event));

        Subscription::batch(vec![shared_sub, midi_sub, window_sub])
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        update_shell(self, message)
    }

    fn update_inner(&mut self, message: Message) -> Task<Message> {
        // Detect messages that need standalone-side persistence *before*
        // shared handles them (because shared may consume the variant).
        let needs_collapse_persist = needs_collapse_persist(&message);

        let ir_bypassed_value = match &message {
            Message::IrBypassed(b) => Some(*b),
            _ => None,
        };
        let needs_ir_bypass_persist = ir_bypassed_value.is_some();

        let needs_hotkey_save = matches!(
            message,
            Message::Hotkey(HotkeyMessage::ConfirmMapping | HotkeyMessage::RemoveMapping(_))
        );

        let is_meter_tick = matches!(message, Message::PeakMeterUpdate);

        let deleted_preset = deleted_by(&message);

        // Fitted to the window after the shared arm stores the pick (review C11).
        let zoom_pick = matches!(message, Message::ZoomChanged(_));
        let shown_before = self.shared.zoom.shown;

        if let Message::KeyPressed(key, modifiers) = &message {
            match route_key(
                key,
                self.topmost_own_sheet(),
                self.other_dialog_visible(),
                &self.shared.hotkey_handler,
            ) {
                KeyRoute::Own(close) => return self.update(close),
                KeyRoute::Blocked => return Task::none(),
                KeyRoute::Shared => {
                    // UN-1: Ctrl/Cmd+Z and Ctrl/Cmd+Shift+Z, in the standalone only, and not
                    // while a text field has focus.
                    if let Some(step) = self.shared.history_key_message(key, *modifiers) {
                        return rustortion_ui::app::unless_typing(step);
                    }
                }
            }
        }

        // An undo or redo puts the IR switch back without an `IrBypassed` message.
        let travels = matches!(message, Message::Undo | Message::Redo);

        // Handle SetStages with collapse state restoration from settings
        if let Message::SetStages(ref stages) = message
            && let Some(preset_name) = self.settings.selected_preset.as_deref()
        {
            self.shared.collapsed_stages =
                Self::restore_collapsed(&self.settings.collapsed_stages, preset_name, stages.len());
        }

        // Try shared update first
        let mut task = match self.shared.update(message) {
            UpdateResult::Handled(task) => task,
            UpdateResult::Unhandled(msg) => self.handle_standalone(msg),
        };

        if zoom_pick {
            let ask = self
                .zoom_window
                .on_pick(&mut self.shared.zoom, shown_before);
            task = Task::batch([task, ask.task()]);
        }

        if is_meter_tick {
            let now = self.shared.backend.manager().engine().rejected_messages();
            if let Some(text) = rejected_warning(&mut self.rejected_seen, now) {
                warn!("{text}");
            }
        }

        // Post-update persistence
        if needs_collapse_persist {
            self.persist_collapse_state();
        }

        if needs_ir_bypass_persist && let Some(bypassed) = ir_bypassed_value {
            self.settings.ir_bypassed = bypassed;
            self.save_settings();
        }

        let bypassed = self.shared.ir_cabinet_control.is_bypassed();
        if travels && self.settings.ir_bypassed != bypassed {
            self.settings.ir_bypassed = bypassed;
            self.save_settings();
        }

        if needs_hotkey_save {
            self.settings.hotkeys = self.shared.hotkey_handler.settings().clone();
            self.save_settings();
        }

        if self.shared.active_tab != self.settings.active_tab {
            self.settings.active_tab = self.shared.active_tab;
            self.save_settings();
        }

        if adopt_theme(&mut self.settings, self.shared.theme) {
            self.save_settings();
        }

        if adopt_zoom(&mut self.settings, self.shared.zoom.chosen) {
            self.save_settings();
        }

        // Persist oversampling changes from the shared IO tab
        if self.shared.oversampling_factor != self.settings.audio.oversampling_factor {
            self.settings.audio.oversampling_factor = self.shared.oversampling_factor;
            self.save_settings();
        }

        if settle_presets(
            &mut self.settings,
            &self.shared.preset_handler,
            deleted_preset.as_deref(),
            self.user_file.as_deref(),
        ) {
            self.save_settings();
        }

        // Trims: saved once still for a moment, not once per drag step.
        if is_meter_tick {
            let backend = &self.shared.backend;
            let live = (backend.input_trim_db(), backend.output_trim_db());
            let now = std::time::Instant::now();
            if let Some((i, o)) = self.trim_debounce.poll(&self.settings, live, now) {
                (self.settings.input_trim_db, self.settings.output_trim_db) = (i, o);
                self.save_settings();
            }
        }

        task
    }

    /// Handle standalone-only messages.
    fn handle_standalone(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::StartRecording => {
                let sample_rate = self.shared.backend.manager().sample_rate();
                // Size the recorder pool for the worst-case JACK period, not the
                // current one: JACK can raise the buffer size mid-recording, and
                // a pool sized to the smaller period would then drop every block
                // as an overrun. See `ProcessHandler::MAX_BUFFER_FRAMES`.
                let max_block_samples = self
                    .shared
                    .backend
                    .manager()
                    .buffer_size()
                    .max(crate::audio::jack::ProcessHandler::MAX_BUFFER_FRAMES);
                let recording_dir = &self.settings.recording_dir;
                let started = self.shared.backend.manager().engine().start_recording(
                    sample_rate,
                    recording_dir,
                    max_block_samples,
                );
                recording_started(&mut self.shared, started, Instant::now());
            }
            Message::StopRecording => {
                self.shared.backend.manager().engine().stop_recording();
                recording_stopped(
                    &mut self.shared,
                    &self.settings.recording_dir,
                    Instant::now(),
                );
            }
            Message::Settings(msg) => {
                let discards =
                    discards_edits(&msg, self.settings_handler.unapplied(&self.settings));
                let mut host = Rescans::new(LiveHost(self.shared.backend.manager_mut()));
                let task = self
                    .settings_handler
                    .handle(msg, &mut self.settings, &mut host);
                report_rescan(&mut self.shared.status, host.result);
                if discards {
                    let line = tr!(status_settings_discarded);
                    self.shared.status.report(StatusKind::Info, line, None);
                }
                return task;
            }
            Message::Midi(msg) => return self.handle_midi(msg),
            Message::WindowResized {
                id,
                size,
                zoom,
                opened,
            } => {
                let zoom_state = &mut self.shared.zoom;
                return self
                    .zoom_window
                    .on_event(zoom_state, id, size, zoom, opened)
                    .task();
            }
            other => {
                debug!("Unhandled message: {other:?}");
            }
        }

        Task::none()
    }

    fn handle_midi(&mut self, msg: MidiMessage) -> Task<Message> {
        if matches!(msg, MidiMessage::Open) {
            let presets = self.shared.preset_handler.get_available_presets().to_vec();
            let mappings = self.settings.midi.mappings.clone();
            self.midi_handler.open(presets, mappings);
            return Task::none();
        }

        let controller_update = match &msg {
            MidiMessage::ControllerSelected(name) => Some(Some(name.clone())),
            MidiMessage::Disconnect => Some(None),
            _ => None,
        };
        let save_mappings = matches!(
            msg,
            MidiMessage::ConfirmMapping | MidiMessage::RemoveMapping(_)
        );

        let task = self.midi_handler.handle(msg);

        if let Some(name) = controller_update {
            self.settings.midi.controller_name = name;
            self.save_settings();
        } else if save_mappings {
            self.settings.midi.mappings = self.midi_handler.get_mappings();
            self.save_settings();
        }

        task
    }

    /// The topmost of this shell's sheets, in `view`'s order (the hotkey sheet is shared's).
    const fn topmost_own_sheet(&self) -> Option<OwnSheet> {
        topmost_own_sheet(
            self.settings_handler.is_visible(),
            if self.midi_handler.is_visible() {
                Some(self.midi_handler.is_learning())
            } else {
                None
            },
        )
    }

    /// Dialogs other than the hotkey dialog; any of them swallows every key press.
    const fn other_dialog_visible(&self) -> bool {
        other_dialog_visible(
            self.settings_handler.is_visible(),
            self.midi_handler.is_visible(),
            &self.shared,
        )
    }

    fn persist_collapse_state(&mut self) {
        let Some(key) = self.settings.selected_preset.clone() else {
            return;
        };
        let saved = self.settings.collapsed_stages.get(&key);
        if saved != Some(&self.shared.collapsed_stages) {
            self.settings
                .collapsed_stages
                .insert(key, self.shared.collapsed_stages.clone());
            self.save_settings();
        }
    }

    fn restore_collapsed(
        saved: &std::collections::HashMap<String, Vec<bool>>,
        preset_name: &str,
        stage_count: usize,
    ) -> Vec<bool> {
        let mut result = saved.get(preset_name).cloned().unwrap_or_default();
        result.resize(stage_count, false);
        result
    }

    fn save_settings(&self) {
        if let Err(e) = self.settings.save() {
            error!("Failed to save settings: {e}");
        }
    }
}

impl Shell for AmplifierApp {
    fn return_to_settings(&mut self) -> (&mut ReturnToSettings, &mut SettingsHandler) {
        (&mut self.return_to_settings, &mut self.settings_handler)
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        self.update_inner(message)
    }

    fn hotkeys(&self) -> &HotkeyHandler {
        &self.shared.hotkey_handler
    }

    fn midi_visible(&self) -> bool {
        self.midi_handler.is_visible()
    }
}

/// What `update` drives around each message: Settings, its child sheets and the rest.
trait Shell {
    fn return_to_settings(&mut self) -> (&mut ReturnToSettings, &mut SettingsHandler);
    /// Everything else `update` does with the message.
    fn handle(&mut self, message: Message) -> Task<Message>;
    fn hotkeys(&self) -> &HotkeyHandler;
    fn midi_visible(&self) -> bool;
}

/// `AmplifierApp::update`: Settings steps aside for a child sheet it opened and comes back
/// once the child is gone (SE-8).
fn update_shell(shell: &mut impl Shell, message: Message) -> Task<Message> {
    let (back, settings) = shell.return_to_settings();
    back.before(&message, settings);
    let task = shell.handle(message);
    let child_visible = shell.hotkeys().is_visible() || shell.midi_visible();
    let (back, settings) = shell.return_to_settings();
    match back.after(child_visible, settings) {
        Some(back) => Task::batch([task, back]),
        None => task,
    }
}

/// Settings, MIDI, the shared Tuner sheet or the overwrite prompt is up: keys are swallowed.
const fn other_dialog_visible<B: ParamBackend>(
    settings: bool,
    midi: bool,
    shared: &SharedApp<B>,
) -> bool {
    settings
        || midi
        || shared.tuner.is_open()
        // A preset-switch hotkey fired between Save and Yes would swap the
        // whole chain out from under the pending confirmation, which then
        // writes the newly loaded chain over the confirmed name.
        || shared.preset_handler.is_prompt_visible()
}

/// The topmost of this shell's sheets, in `view`'s order; `midi` is its learning flag.
const fn topmost_own_sheet(settings: bool, midi: Option<bool>) -> Option<OwnSheet> {
    if settings {
        Some(OwnSheet::Settings)
    } else if let Some(learning) = midi {
        Some(OwnSheet::Midi { learning })
    } else {
        None
    }
}

/// A sheet the standalone shell draws itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnSheet {
    Settings,
    Midi { learning: bool },
}

impl OwnSheet {
    /// What Esc sends: the sheet's Close, or Cancel while learning.
    const fn escape_message(self) -> Message {
        match self {
            Self::Settings => Message::Settings(SettingsMessage::Close),
            Self::Midi { learning: true } => Message::Midi(MidiMessage::CancelLearning),
            Self::Midi { learning: false } => Message::Midi(MidiMessage::Close),
        }
    }
}

/// What a click on the scrim sends: what Esc does in the topmost sheet (SE-9a). Without an
/// own sheet up the sheet is Hotkeys, where Esc cancels a capture or closes.
const fn scrim_message(own_sheet: Option<OwnSheet>, hotkeys: &HotkeyHandler) -> Message {
    match own_sheet {
        Some(sheet) => sheet.escape_message(),
        None if hotkeys.is_learning() => Message::Hotkey(HotkeyMessage::CancelLearning),
        None => Message::Hotkey(HotkeyMessage::Close),
    }
}

/// Settings hidden, edits kept, behind the Hotkeys or MIDI sheet it opened (SE-8, F-10).
#[derive(Debug, Default)]
struct ReturnToSettings {
    waiting: bool,
}

impl ReturnToSettings {
    /// Before `message` is handled: hides Settings if the message opens a child from it.
    const fn before(&mut self, message: &Message, settings: &mut SettingsHandler) {
        let opens_child = matches!(
            message,
            Message::Hotkey(HotkeyMessage::Open) | Message::Midi(MidiMessage::Open)
        );
        if opens_child && settings.is_visible() {
            settings.suspend();
            self.waiting = true;
        }
    }

    /// After it: once the child is gone (Close, Esc, scrim), Settings comes back as it was.
    fn after(
        &mut self,
        child_visible: bool,
        settings: &mut SettingsHandler,
    ) -> Option<Task<Message>> {
        if !self.waiting || child_visible {
            return None;
        }
        self.waiting = false;
        Some(settings.resume())
    }
}

/// Where `AmplifierApp::update` sends a key press.
enum KeyRoute {
    /// Esc over one of this shell's sheets: send that sheet's message instead.
    Own(Message),
    /// The shared update handles it (hotkeys, the hotkey sheet, Save As, the overwrite prompt).
    Shared,
    Blocked,
}

/// Esc goes to the topmost sheet, else to the shared update. Other keys are blocked by any
/// dialog; the hotkey dialog passes them only while learning, where shared captures them.
const fn route_key(
    key: &Key,
    own_sheet: Option<OwnSheet>,
    other_dialog_visible: bool,
    hotkeys: &HotkeyHandler,
) -> KeyRoute {
    if matches!(key, Key::Named(Named::Escape)) {
        return match own_sheet {
            Some(sheet) => KeyRoute::Own(sheet.escape_message()),
            None => KeyRoute::Shared,
        };
    }
    if other_dialog_visible || (hotkeys.is_visible() && !hotkeys.is_learning()) {
        KeyRoute::Blocked
    } else {
        KeyRoute::Shared
    }
}

/// BC-1.5: the selected preset's stored IR switch wins at start-up; presets without one
/// keep the persisted state.
const fn startup_ir_bypassed(preset_ir_enabled: Option<bool>, persisted_bypassed: bool) -> bool {
    match preset_ir_enabled {
        Some(enabled) => !enabled,
        None => persisted_bypassed,
    }
}

/// The IR start-up loads: the preset's, else (`ir_name: None`) the first listed, as nothing
/// is loaded yet. Never `set_ir("")`.
fn startup_ir(preset_ir: Option<String>, first_listed: Option<String>) -> Option<String> {
    preset_ir.or(first_listed)
}

/// DEF-1: the remembered preset if it still resolves, else the last one picked in either host,
/// else NAM Starter, each by name (a user preset first). `None` leaves the handler's first.
fn startup_selection(
    remembered: Option<&str>,
    shared_last: Option<&str>,
    library: &PresetLibrary,
) -> Option<PresetRef> {
    [remembered, shared_last, Some(user_settings::DEFAULT_PRESET)]
        .into_iter()
        .flatten()
        .find_map(|name| library.resolve_name(name))
}

/// The warning to log when the engine has refused more messages since `last_seen`; advances it.
fn rejected_warning(last_seen: &mut u32, now: u32) -> Option<String> {
    let count = newly_rejected(*last_seen, now)?;
    *last_seen = now;
    Some(rejected_messages_warning(count))
}

/// Mirror the chosen zoom (never the step shown) into `settings`; `true` when it changed.
fn adopt_zoom(settings: &mut Settings, chosen: UiZoom) -> bool {
    let changed = settings.ui_zoom != chosen;
    settings.ui_zoom = chosen;
    changed
}

/// A window event as the zoom fit reads it; `zoom` is the step iced converted `event` with.
fn window_message(zoom: UiZoom, id: window::Id, event: window::Event) -> Option<Message> {
    let (size, opened) = match event {
        window::Event::Opened { size, .. } => (size, true),
        window::Event::Resized(size) => (size, false),
        _ => return None,
    };
    Some(Message::WindowResized {
        id,
        size,
        zoom,
        opened,
    })
}

/// The window as the zoom fit knows it (ZM-3, ZM-4; review C1–C3).
///
/// Why one fit settles: iced_winit keeps the physical size on a zoom change, so `os` does not
/// depend on `shown`; `shown` is a threshold fn of `os`, so refitting the same `os` changes
/// nothing; the minimum sent (800×600 at `shown`) is ≤ the window whenever `shown` fits, so it
/// never forces a resize; the one size the app asks for is the bounded grow on a pick.
#[derive(Debug, Default)]
struct ZoomWindow {
    id: Option<window::Id>,
    /// The last size in OS px: layout px × the zoom iced converted it with (review C2).
    os: Option<Size>,
    /// The step whose minimum was last sent; `None` until the first fit after `Opened` (C1).
    min_sent: Option<UiZoom>,
}

/// What the shell asks of the window, in layout px (iced multiplies by the zoom shown).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct WindowAsk {
    id: Option<window::Id>,
    resize: Option<Size>,
    min_size: Option<Size>,
    /// Ask the size again, tagged with this step (review m2): a change of `shown` restarts the
    /// window subscription, which can drop an event. iced answers at the new step.
    size_query: Option<UiZoom>,
}

impl WindowAsk {
    fn task(self) -> Task<Message> {
        let Some(id) = self.id else {
            return Task::none();
        };
        let resize = self.resize.map(|size| window::resize(id, size));
        let min = self
            .min_size
            .map(|size| window::set_min_size(id, Some(size)));
        let query = self.size_query.map(|zoom| {
            window::size(id).map(move |size| Message::WindowResized {
                id,
                size,
                zoom,
                opened: false,
            })
        });
        Task::batch(resize.into_iter().chain(min).chain(query))
    }
}

impl ZoomWindow {
    /// `Opened` or `Resized`: refit, and send the minimum of a step not sent yet.
    fn on_event(
        &mut self,
        zoom: &mut ZoomState,
        id: window::Id,
        size: Size,
        converted: UiZoom,
        opened: bool,
    ) -> WindowAsk {
        let os = size * converted.factor();
        self.id = Some(id);
        self.os = Some(os);
        if opened {
            // The boot minimum is in OS px (iced_winit `conversion.rs:64-69`): resend it.
            self.min_sent = None;
        }
        let changed = zoom.fit(os, STANDALONE_MIN);
        WindowAsk {
            id: self.id,
            resize: None,
            min_size: self.min_for(zoom.shown),
            size_query: changed.then_some(zoom.shown),
        }
    }

    /// After a pick: fit at once from the last size, and ask a smaller window to grow to the
    /// pick's minimum (ZM-3). An unknown window keeps the pick as shown. `before`: the step
    /// shown before the pick.
    fn on_pick(&mut self, zoom: &mut ZoomState, before: UiZoom) -> WindowAsk {
        let Some(os) = self.os else {
            return WindowAsk::default();
        };
        zoom.fit(os, STANDALONE_MIN);
        let resize = (!fits(os, zoom.chosen, STANDALONE_MIN)).then(|| {
            let want = min_os(STANDALONE_MIN, zoom.chosen);
            Size::new(os.width.max(want.width), os.height.max(want.height)) / zoom.shown.factor()
        });
        WindowAsk {
            id: self.id,
            resize,
            min_size: self.min_for(zoom.shown),
            size_query: (zoom.shown != before).then_some(zoom.shown),
        }
    }

    fn min_for(&mut self, shown: UiZoom) -> Option<Size> {
        if self.id.is_none() || self.min_sent == Some(shown) {
            return None;
        }
        self.min_sent = Some(shown);
        Some(STANDALONE_MIN)
    }
}

/// Mirror the shown theme into `settings`; `true` when it changed and needs saving.
fn adopt_theme(settings: &mut Settings, shown: ColorTheme) -> bool {
    let changed = settings.color_theme != shown;
    settings.color_theme = shown;
    changed
}

const fn needs_collapse_persist(message: &Message) -> bool {
    matches!(
        message,
        Message::AddStage(_)
            | Message::RemoveStage(_)
            | Message::MoveStageUp(_)
            | Message::MoveStageDown(_)
            | Message::ToggleStageCollapse(_)
            | Message::ToggleAllStagesCollapse
            | Message::Nam(NamTabMessage::ModelClicked(_))
    )
}

/// A start attempt: the recording runs from `now`, or the slot shows why it did not (TB-16).
fn recording_started<B: ParamBackend>(
    shared: &mut SharedApp<B>,
    started: anyhow::Result<()>,
    now: Instant,
) {
    match started {
        Ok(()) => {
            shared.recording = Some(Recording::started(now));
            debug!("Recording started");
        }
        Err(e) => {
            error!("Failed to start recording: {e}");
            let line = i18n::fill(tr!(status_record_failed), &[&format!("{e:#}")]);
            shared.status.report(StatusKind::Error, line, None);
        }
    }
}

/// On stop the slot says how long and where, with `Open Folder` (TB-16). The recorder does
/// not hand its file name back, so the line names the folder it writes to.
fn recording_stopped<B: ParamBackend>(shared: &mut SharedApp<B>, folder: &str, now: Instant) {
    let Some(recording) = shared.recording.take() else {
        return;
    };
    debug!("Recording stopped");
    let time = elapsed_label(now.saturating_duration_since(recording.since()));
    let line = i18n::fill(tr!(status_recorded), &[&time, folder]);
    let open = StatusAction::new(
        tr!(nam_open_folder),
        Message::Settings(SettingsMessage::OpenRecordingsFolder),
    );
    shared.status.report(StatusKind::Success, line, Some(open));
}

/// The settings host, noting what a `Rescan Models` found so the slot can say it (SE-10).
struct Rescans<H> {
    host: H,
    result: Option<Result<usize, String>>,
}

impl<H> Rescans<H> {
    const fn new(host: H) -> Self {
        Self { host, result: None }
    }
}

impl<H: SettingsHost> SettingsHost for Rescans<H> {
    fn ports(&self) -> (Vec<String>, Vec<String>) {
        self.host.ports()
    }
    fn jack_status(&self) -> JackStatus {
        self.host.jack_status()
    }
    fn apply_audio(&mut self, audio: AudioSettings) {
        self.host.apply_audio(audio);
    }
    fn rescan_nam_models(&mut self, dir: &str) -> Result<usize, String> {
        let result = self.host.rescan_nam_models(dir);
        self.result = Some(result.clone());
        result
    }
    fn save(&mut self, settings: &Settings) {
        self.host.save(settings);
    }
    fn save_language(&mut self, language: i18n::Language) -> Result<(), String> {
        self.host.save_language(language)
    }
    fn open_folder(&mut self, path: &str) {
        self.host.open_folder(path);
    }
}

/// The standalone's presets as start-up opened them, and what start-up reports (PS-4).
struct OpenedPresets {
    library: PresetLibrary,
    migration: MigrationReport,
    /// `None` without a user folder: nothing is seeded.
    seed: Option<SeedReport>,
    /// `migrated_from` plus the folders this launch read in full.
    migrated_from: Vec<PathBuf>,
}

/// Start-up, before the window: import the old folders once, seed the shipped presets, then
/// open the user folder. Migrating first keeps an edited shipped preset under its own name.
/// Without a user folder the configured one is the store, and nothing is imported or seeded.
fn open_presets(
    user_dir: Option<&Path>,
    preset_dir: &Path,
    migrated_from: &[PathBuf],
    cwd: &Path,
    exe_dir: Option<&Path>,
) -> Result<OpenedPresets> {
    let mut migrated = migrated_from.to_vec();
    let Some(user_dir) = user_dir else {
        let dir = cwd.join(preset_dir);
        warn!("No config folder: presets are read from {}", dir.display());
        return Ok(OpenedPresets {
            library: open_library(&dir)?,
            migration: MigrationReport::default(),
            seed: None,
            migrated_from: migrated,
        });
    };
    // Created first so the containment check compares canonical paths.
    if let Err(e) = std::fs::create_dir_all(user_dir) {
        warn!(
            "Cannot create the preset folder {}: {e}",
            user_dir.display()
        );
    }
    let sources: Vec<PathBuf> = default_sources(cwd, exe_dir, Some(preset_dir))
        .into_iter()
        .filter(|source| {
            let holds_user_dir = contains_dir(source, user_dir);
            if holds_user_dir {
                warn!(
                    "Not importing presets from {}: it holds the preset folder",
                    source.display()
                );
            }
            !holds_user_dir
        })
        .collect();
    let migration = migrate(&sources, user_dir, migrated_from);
    for (from, to) in &migration.imported {
        info!("Imported preset '{from}' as '{to}'");
    }
    for source in &migration.sources_read {
        if !migrated.contains(source) {
            migrated.push(source.clone());
        }
    }
    let seed = seed(user_dir, FACTORY_MANIFEST);
    if let Some(e) = &seed.error {
        warn!("Seeding {} skipped: {e}", user_dir.display());
    }
    for (name, why) in &seed.failed {
        warn!("Could not seed '{name}': {why}");
    }
    Ok(OpenedPresets {
        library: open_library(user_dir)?,
        migration,
        seed: Some(seed),
        migrated_from: migrated,
    })
}

/// Fails only on a broken build (an embedded preset that does not parse).
fn open_library(dir: &Path) -> Result<PresetLibrary> {
    PresetLibrary::open(dir)
        .with_context(|| format!("failed to open the preset folder {}", dir.display()))
}

/// `outer` is `inner` or holds it, compared canonically where the paths exist.
fn contains_dir(outer: &Path, inner: &Path) -> bool {
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canonical(inner).starts_with(canonical(outer))
}

/// The preset a `Stored` reply says was deleted.
fn deleted_by(message: &Message) -> Option<String> {
    match message {
        Message::Preset(PresetMessage::Stored(StoreOutcome {
            op: StoreOp::Delete { target, .. },
            result: Ok(_),
            ..
        })) => Some(target.name.clone()),
        _ => None,
    }
}

/// After every message: settings follow the selection wherever it moved (a pick, a save or
/// delete reply, a rescan), and a deleted preset's collapse state goes unless a preset of
/// that name is still listed. Returns whether `settings` changed.
///
/// A selection that moved to a preset is also written to `user_file` as `last_preset` (DEF-1);
/// a failure is only logged, as the pick itself worked.
fn settle_presets(
    settings: &mut Settings,
    presets: &PresetHandler,
    deleted: Option<&str>,
    user_file: Option<&Path>,
) -> bool {
    let mut changed = false;
    if let Some(name) = deleted
        && presets.get_preset_by_name(name).is_none()
    {
        changed |= settings.collapsed_stages.remove(name).is_some();
    }
    let selected = presets.selected_preset_name();
    if settings.selected_preset.as_deref() != selected {
        settings.selected_preset = selected.map(str::to_owned);
        changed = true;
        if let (Some(path), Some(name)) = (user_file, selected)
            && let Err(e) = user_settings::save_last_preset_to(path, name)
        {
            warn!("Could not remember the last preset: {e}");
        }
    }
    changed
}

/// Whether `message` closes Settings with something still unsaved (SE-9): Close (also Esc and
/// the scrim) drops Audio edits and a typed path; Apply applies the Audio rows, not the path.
const fn discards_edits(message: &SettingsMessage, unapplied: Option<Unapplied>) -> bool {
    match (message, unapplied) {
        (SettingsMessage::Close, Some(u)) => u.audio || u.models_path,
        (SettingsMessage::Apply, Some(u)) => u.models_path,
        _ => false,
    }
}

/// `Found <n> models` after a rescan from Settings (SE-10); a failure is only logged, as built.
fn report_rescan(status: &mut StatusSlot, result: Option<Result<usize, String>>) {
    if let Some(Ok(count)) = result {
        let line = i18n::fill(tr!(status_models_found), &[&count.to_string()]);
        status.report(StatusKind::Info, line, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::handlers::settings::tests::FakeHost;
    use iced::keyboard::{Key, Modifiers};
    use iced::widget::scrollable::AbsoluteOffset;
    use rustortion_core::preset::InputFilterConfig;
    use rustortion_core::preset::stage_config::StageConfig;
    use rustortion_ui::backend::{Capabilities, ExternalEvent};
    use rustortion_ui::hotkey::{HotkeyMapping, HotkeySettings};
    use rustortion_ui::tabs::Tab;

    /// The second field records every `set_tuner_enabled`.
    struct NullBackend(Capabilities, std::sync::Mutex<Vec<bool>>);

    impl ParamBackend for NullBackend {
        fn set_parameter(&self, _: usize, _: &'static str, _: f32) {}
        fn rebuild_stage(&self, _: usize, _: &StageConfig) {}
        fn set_amp_chain(&self, _: &[StageConfig]) {}
        fn set_bypass(&self, _: usize, _: bool) {}
        fn add_stage(&self, _: usize, _: &StageConfig) {}
        fn remove_stage(&self, _: usize) {}
        fn swap_stages(&self, _: usize, _: usize) {}
        fn set_ir(&self, _: &str) {}
        fn set_ir_bypass(&self, _: bool) {}
        fn set_ir_gain(&self, _: f32) {}
        fn set_input_filter(&self, _: &InputFilterConfig) {}
        fn set_pitch_shift(&self, _: i32) {}
        fn set_oversampling(&self, _: u32) {}
        fn sample_rate(&self) -> u32 {
            48_000
        }
        fn oversampling_factor(&self) -> u32 {
            1
        }
        fn capabilities(&self) -> &Capabilities {
            &self.0
        }
        fn get_available_irs(&self) -> Vec<String> {
            Vec::new()
        }
        fn get_peak_meter_info(&self) -> Option<ExternalEvent> {
            None
        }
        fn nam_models_dir(&self) -> Option<std::path::PathBuf> {
            None
        }
        fn rescan_nam_models(&self) -> Result<usize, String> {
            Ok(0)
        }
        fn set_tuner_enabled(&self, enabled: bool) {
            self.1.lock().unwrap().push(enabled);
        }
    }

    /// Shared app whose hotkeys map `k` to the preset "Lead".
    fn shared_with_k_mapped() -> SharedApp<NullBackend> {
        let hotkeys = HotkeySettings {
            mappings: vec![HotkeyMapping::new("k".into(), vec![], "Lead".into())],
        };
        SharedApp {
            backend: NullBackend(Capabilities::standalone(), std::sync::Mutex::default()),
            stages: Vec::new(),
            collapsed_stages: Vec::new(),
            dirty_params: HashMap::new(),
            active_tab: Tab::default(),
            ir_cabinet_control: IrCabinetControl::default(),
            pitch_shift_control: PitchShiftControl::new(0),
            preset_handler: PresetHandler::new_from_presets(Vec::new()),
            peak_meter_display: PeakMeterDisplay::default(),
            hotkey_handler: HotkeyHandler::new(hotkeys),
            input_filter_config: InputFilterConfig::default(),
            oversampling_factor: 1,
            recording: None,
            nam_browser: NamBrowser::default(),
            theme: rustortion_ui::theme::ColorTheme::default(),
            show_settings: false,
            tuner: rustortion_ui::components::dialogs::tuner::TunerSheet::default(),
            status: rustortion_ui::components::status_slot::StatusSlot::default(),
            gate_meters: rustortion_ui::app::gate_meters::GateMeters::default(),
            history: rustortion_ui::history::HistoryHandle::default(),
            zoom: ZoomState::default(),
        }
    }

    /// The key path of `AmplifierApp::update`: `None` if the guard swallowed the
    /// press, otherwise the task the shared update returned.
    fn press(
        app: &mut SharedApp<NullBackend>,
        other_dialog_visible: bool,
        key: &str,
    ) -> Option<Task<Message>> {
        let key = Key::Character(key.into());
        match route_key(&key, None, other_dialog_visible, &app.hotkey_handler) {
            KeyRoute::Blocked => return None,
            KeyRoute::Own(msg) => panic!("{msg:?} with no own sheet open"),
            KeyRoute::Shared => {}
        }
        Some(shared_key(app, key))
    }

    fn shared_key(app: &mut SharedApp<NullBackend>, key: Key) -> Task<Message> {
        match app.update(Message::KeyPressed(key, Modifiers::empty())) {
            UpdateResult::Handled(task) => task,
            UpdateResult::Unhandled(msg) => panic!("shared update left {msg:?} unhandled"),
        }
    }

    fn esc() -> Key {
        Key::Named(Named::Escape)
    }

    /// The Esc path of `AmplifierApp::update` with no own sheet open: the shared task.
    fn escape_to_shared(
        app: &mut SharedApp<NullBackend>,
        other_dialog_visible: bool,
    ) -> Task<Message> {
        match route_key(&esc(), None, other_dialog_visible, &app.hotkey_handler) {
            KeyRoute::Shared => shared_key(app, esc()),
            KeyRoute::Blocked => panic!("Esc was blocked"),
            KeyRoute::Own(msg) => panic!("{msg:?} with no own sheet open"),
        }
    }

    fn own_escape(sheet: OwnSheet, other_dialog_visible: bool) -> Message {
        let hotkeys = HotkeyHandler::new(HotkeySettings::default());
        match route_key(&esc(), Some(sheet), other_dialog_visible, &hotkeys) {
            KeyRoute::Own(msg) => msg,
            KeyRoute::Shared => panic!("Esc over {sheet:?} went to shared"),
            KeyRoute::Blocked => panic!("Esc over {sheet:?} was blocked"),
        }
    }

    fn hotkey(app: &mut SharedApp<NullBackend>, msg: HotkeyMessage) {
        let _ = app.update(Message::Hotkey(msg));
    }

    #[test]
    fn meter_tick_warns_once_per_move_of_the_refusal_counter() {
        let mut seen = 0;
        let warnings: Vec<String> = [0, 2, 2, 2, 5, 5]
            .into_iter()
            .filter_map(|now| rejected_warning(&mut seen, now))
            .collect();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings[0].contains("refused 2 message(s)"),
            "{}",
            warnings[0]
        );
        assert!(
            warnings[1].contains("refused 3 message(s)"),
            "{}",
            warnings[1]
        );
        assert_eq!(seen, 5);
    }

    #[test]
    fn startup_uses_the_presets_ir_switch_when_it_has_one() {
        assert!(!startup_ir_bypassed(Some(true), true));
        assert!(startup_ir_bypassed(Some(false), false));
    }

    #[test]
    fn startup_falls_back_to_the_persisted_ir_switch() {
        assert!(startup_ir_bypassed(None, true));
        assert!(!startup_ir_bypassed(None, false));
    }

    #[test]
    fn hotkey_dialog_learning_captures_the_pressed_key() {
        let mut app = shared_with_k_mapped();
        hotkey(&mut app, HotkeyMessage::Open);
        hotkey(&mut app, HotkeyMessage::StartLearning);
        let task = press(&mut app, false, "j").expect("learn mode must see the key");
        assert_eq!(task.units(), 0, "learning must not fire a mapped hotkey");
        hotkey(&mut app, HotkeyMessage::PresetSelected("Clean".into()));
        hotkey(&mut app, HotkeyMessage::ConfirmMapping);

        let learned = app
            .hotkey_handler
            .settings()
            .mappings
            .iter()
            .find(|m| m.preset_name == "Clean")
            .expect("the learned mapping was saved");
        assert_eq!(learned.key, "j");
        assert!(learned.modifiers.is_empty());
    }

    #[test]
    fn learning_a_mapped_key_does_not_fire_its_hotkey() {
        let mut app = shared_with_k_mapped();
        hotkey(&mut app, HotkeyMessage::Open);
        hotkey(&mut app, HotkeyMessage::StartLearning);
        let task = press(&mut app, false, "k").expect("learn mode must see the key");
        assert_eq!(task.units(), 0, "the preset switch for k must not fire");
    }

    #[test]
    fn hotkey_dialog_open_and_idle_swallows_mapped_keys() {
        let mut app = shared_with_k_mapped();
        hotkey(&mut app, HotkeyMessage::Open);
        assert!(press(&mut app, false, "k").is_none());
    }

    #[test]
    fn other_dialogs_still_swallow_every_key() {
        let mut app = shared_with_k_mapped();
        assert!(press(&mut app, true, "k").is_none());
        // Even with the hotkey dialog learning underneath another dialog.
        hotkey(&mut app, HotkeyMessage::Open);
        hotkey(&mut app, HotkeyMessage::StartLearning);
        assert!(press(&mut app, true, "j").is_none());
    }

    #[test]
    fn with_no_dialog_a_mapped_key_fires_its_hotkey() {
        let mut app = shared_with_k_mapped();
        let fired = press(&mut app, false, "k").expect("no dialog: key reaches shared");
        assert_eq!(fired.units(), 1, "k selects its mapped preset");
        let unmapped = press(&mut app, false, "x").expect("no dialog: key reaches shared");
        assert_eq!(unmapped.units(), 0, "an unmapped key does nothing");
    }

    #[test]
    fn escape_sends_each_own_sheets_close_button_message() {
        // The same messages as the sheets' Close buttons (`dialogs/{settings,midi}.rs`).
        assert!(matches!(
            own_escape(OwnSheet::Settings, true),
            Message::Settings(SettingsMessage::Close)
        ));
        assert!(matches!(
            own_escape(OwnSheet::Midi { learning: false }, true),
            Message::Midi(MidiMessage::Close)
        ));
    }

    #[test]
    fn escape_while_learning_midi_cancels_the_learning_not_the_sheet() {
        assert!(matches!(
            own_escape(OwnSheet::Midi { learning: true }, true),
            Message::Midi(MidiMessage::CancelLearning)
        ));
    }

    #[test]
    fn escape_closes_the_idle_hotkey_sheet_past_the_key_guard() {
        let mut app = shared_with_k_mapped();
        hotkey(&mut app, HotkeyMessage::Open);
        let _ = escape_to_shared(&mut app, false);
        assert!(!app.hotkey_handler.is_visible());
    }

    #[test]
    fn escape_cancels_hotkey_learning_and_keeps_the_sheet() {
        let mut app = shared_with_k_mapped();
        hotkey(&mut app, HotkeyMessage::Open);
        hotkey(&mut app, HotkeyMessage::StartLearning);
        let task = escape_to_shared(&mut app, false);
        assert_eq!(task.units(), 0);
        assert!(!app.hotkey_handler.is_learning());
        assert!(app.hotkey_handler.is_visible());
    }

    #[test]
    fn escape_cancels_the_overwrite_prompt_past_the_key_guard() {
        use rustortion_core::preset::Preset;
        use rustortion_ui::messages::PresetGuiMessage;
        let mut app = shared_with_k_mapped();
        app.preset_handler = PresetHandler::new_from_presets(vec![Preset {
            name: "Lead".to_owned(),
            ..Preset::default()
        }]);
        let _ = app.update(Message::Preset(PresetMessage::Gui(
            PresetGuiMessage::ShowSave,
        )));
        let _ = app.update(Message::Preset(PresetMessage::Save("Lead".to_owned())));
        assert!(app.preset_handler.is_prompt_visible());
        // `other_dialog_visible` is true while the prompt is up.
        let _ = escape_to_shared(&mut app, true);
        assert!(!app.preset_handler.is_prompt_visible());
    }

    #[test]
    fn escape_with_nothing_open_fires_no_hotkey() {
        let mut app = shared_with_k_mapped();
        app.hotkey_handler = HotkeyHandler::new(HotkeySettings {
            mappings: vec![HotkeyMapping::new("Escape".into(), vec![], "Lead".into())],
        });
        assert_eq!(escape_to_shared(&mut app, false).units(), 0);
    }

    #[test]
    fn a_scrim_click_on_an_own_sheet_sends_what_esc_sends() {
        let hotkeys = HotkeyHandler::new(HotkeySettings::default());
        for sheet in [
            OwnSheet::Settings,
            OwnSheet::Midi { learning: false },
            OwnSheet::Midi { learning: true },
        ] {
            let scrim = format!("{:?}", scrim_message(Some(sheet), &hotkeys));
            let esc = format!("{:?}", own_escape(sheet, true));
            assert_eq!(scrim, esc, "{sheet:?}");
        }
        // Learning MIDI: the scrim cancels the learning and keeps the sheet.
        assert!(matches!(
            scrim_message(Some(OwnSheet::Midi { learning: true }), &hotkeys),
            Message::Midi(MidiMessage::CancelLearning)
        ));
    }

    #[test]
    fn a_scrim_click_on_the_idle_hotkey_sheet_closes_it() {
        let mut app = shared_with_k_mapped();
        hotkey(&mut app, HotkeyMessage::Open);
        let _ = app.update(scrim_message(None, &app.hotkey_handler));
        assert!(!app.hotkey_handler.is_visible());
    }

    #[test]
    fn a_scrim_click_while_capturing_a_hotkey_cancels_and_keeps_the_sheet() {
        let mut app = shared_with_k_mapped();
        hotkey(&mut app, HotkeyMessage::Open);
        hotkey(&mut app, HotkeyMessage::StartLearning);
        let _ = app.update(scrim_message(None, &app.hotkey_handler));
        assert!(!app.hotkey_handler.is_learning());
        assert!(app.hotkey_handler.is_visible());
    }

    /// `AmplifierApp` without JACK: the real Settings handler on a fake host, the shared app
    /// (owner of the Hotkeys sheet) and a MIDI sheet reduced to its two flags. `update` is
    /// the real `update_shell`; `handle` stands in for `update_inner`'s dispatch.
    struct TestShell {
        back: ReturnToSettings,
        settings: SettingsHandler,
        applied: Settings,
        host: FakeHost,
        shared: SharedApp<NullBackend>,
        /// `Some(learning)` while the MIDI sheet is up.
        midi: Option<bool>,
    }

    impl Shell for TestShell {
        fn return_to_settings(&mut self) -> (&mut ReturnToSettings, &mut SettingsHandler) {
            (&mut self.back, &mut self.settings)
        }

        fn handle(&mut self, message: Message) -> Task<Message> {
            match message {
                Message::KeyPressed(ref key, _) => {
                    let own = topmost_own_sheet(self.settings.is_visible(), self.midi);
                    let other = other_dialog_visible(
                        self.settings.is_visible(),
                        self.midi.is_some(),
                        &self.shared,
                    );
                    match route_key(key, own, other, &self.shared.hotkey_handler) {
                        KeyRoute::Own(close) => update_shell(self, close),
                        KeyRoute::Blocked => Task::none(),
                        KeyRoute::Shared => shared_key(&mut self.shared, key.clone()),
                    }
                }
                Message::Settings(msg) => {
                    self.settings.handle(msg, &mut self.applied, &mut self.host)
                }
                Message::Midi(msg) => {
                    self.midi = match msg {
                        MidiMessage::Open | MidiMessage::CancelLearning => Some(false),
                        MidiMessage::StartLearning => Some(true),
                        MidiMessage::Close => None,
                        _ => self.midi,
                    };
                    Task::none()
                }
                other => match self.shared.update(other) {
                    UpdateResult::Handled(task) => task,
                    UpdateResult::Unhandled(_) => Task::none(),
                },
            }
        }

        fn hotkeys(&self) -> &HotkeyHandler {
            &self.shared.hotkey_handler
        }

        fn midi_visible(&self) -> bool {
            self.midi.is_some()
        }
    }

    impl TestShell {
        fn new() -> Self {
            let applied = crate::gui::handlers::settings::tests::saved_settings();
            Self {
                back: ReturnToSettings::default(),
                settings: SettingsHandler::new(&applied.audio),
                applied,
                host: FakeHost::default(),
                shared: shared_with_k_mapped(),
                midi: None,
            }
        }

        /// Settings open with an unapplied buffer size, a typed models path and a scroll.
        fn with_settings_edits() -> Self {
            let mut shell = Self::new();
            for message in [
                SettingsMessage::Open,
                SettingsMessage::BufferSizeChanged(2048),
                SettingsMessage::NamDirChanged("/typed".into()),
                SettingsMessage::Scrolled(AbsoluteOffset { x: 0.0, y: 84.0 }),
            ] {
                shell.send(Message::Settings(message));
            }
            shell
        }

        /// The task's unit count: one more than the handler's when Settings came back.
        fn send(&mut self, message: Message) -> usize {
            update_shell(self, message).units()
        }

        /// What a click on the scrim sends now, as `AmplifierApp::view` computes it.
        fn scrim(&self) -> Message {
            let own = topmost_own_sheet(self.settings.is_visible(), self.midi);
            scrim_message(own, &self.shared.hotkey_handler)
        }

        fn assert_edits_kept(&self) {
            assert!(self.settings.is_visible(), "back on Settings");
            let dialog = self.settings.dialog();
            assert_eq!(dialog.pending().buffer_size, 2048);
            assert_eq!(dialog.nam_dir(), "/typed");
            assert_eq!(dialog.scroll(), AbsoluteOffset { x: 0.0, y: 84.0 });
            assert_eq!(
                self.applied.audio.buffer_size,
                Settings::default().audio.buffer_size
            );
        }
    }

    /// TUNER-P C5(c): the Tuner is a shared sheet now. Esc reaches the shared update and closes
    /// it, turning the tuner off once; any other key is swallowed while it is open.
    #[test]
    fn escape_closes_the_shared_tuner_and_other_keys_are_blocked() {
        use rustortion_ui::messages::TunerMessage;
        let mut shell = TestShell::new();
        shell.send(Message::Tuner(TunerMessage::Toggle));
        assert!(shell.shared.tuner.is_open());
        let k = Key::Character("k".into());
        assert!(matches!(
            route_key(
                &k,
                topmost_own_sheet(false, None),
                other_dialog_visible(false, false, &shell.shared),
                &shell.shared.hotkey_handler,
            ),
            KeyRoute::Blocked
        ));
        assert!(matches!(
            route_key(
                &esc(),
                topmost_own_sheet(false, None),
                true,
                &shell.shared.hotkey_handler
            ),
            KeyRoute::Shared
        ));
        assert_eq!(shell.send(Message::KeyPressed(k, Modifiers::empty())), 0);
        assert!(
            shell.shared.tuner.is_open(),
            "k neither closes it nor fires"
        );

        shell.send(Message::KeyPressed(esc(), Modifiers::empty()));
        assert!(!shell.shared.tuner.is_open());
        assert_eq!(*shell.shared.backend.1.lock().unwrap(), [true, false]);
    }

    #[test]
    fn hotkeys_opened_from_settings_return_to_it_with_the_edits() {
        for close in [
            Message::Hotkey(HotkeyMessage::Close),
            Message::KeyPressed(esc(), Modifiers::empty()),
        ] {
            let mut shell = TestShell::with_settings_edits();
            shell.send(Message::Hotkey(HotkeyMessage::Open));
            assert!(
                !shell.settings.is_visible(),
                "Hotkeys is drawn in Settings' place"
            );
            assert!(shell.shared.hotkey_handler.is_visible());

            // A capture cancelled from the scrim stays on Hotkeys.
            shell.send(Message::Hotkey(HotkeyMessage::StartLearning));
            shell.send(shell.scrim());
            assert!(shell.shared.hotkey_handler.is_visible());
            assert!(!shell.shared.hotkey_handler.is_learning());
            assert!(!shell.settings.is_visible());

            assert_eq!(shell.send(close), 1, "the scroll task brings Settings back");
            shell.assert_edits_kept();
        }
    }

    #[test]
    fn a_scrim_click_on_a_child_sheet_returns_to_settings() {
        let mut shell = TestShell::with_settings_edits();
        shell.send(Message::Hotkey(HotkeyMessage::Open));
        shell.send(shell.scrim());
        shell.assert_edits_kept();

        shell.send(Message::Midi(MidiMessage::Open));
        assert!(!shell.settings.is_visible());
        shell.send(shell.scrim());
        shell.assert_edits_kept();
    }

    #[test]
    fn midi_opened_from_settings_returns_to_it_once_closed() {
        for close in [
            Message::Midi(MidiMessage::Close),
            Message::KeyPressed(esc(), Modifiers::empty()),
        ] {
            let mut shell = TestShell::with_settings_edits();
            shell.send(Message::Midi(MidiMessage::Open));
            assert!(!shell.settings.is_visible());
            // Esc while learning cancels the learning and stays on MIDI.
            shell.send(Message::Midi(MidiMessage::StartLearning));
            shell.send(Message::KeyPressed(esc(), Modifiers::empty()));
            assert_eq!(shell.midi, Some(false));
            assert!(!shell.settings.is_visible());

            shell.send(close);
            assert_eq!(shell.midi, None);
            shell.assert_edits_kept();
        }
    }

    #[test]
    fn hotkeys_opened_from_the_header_do_not_open_settings() {
        let mut shell = TestShell::new();
        shell.send(Message::Hotkey(HotkeyMessage::Open));
        assert_eq!(shell.send(Message::Hotkey(HotkeyMessage::Close)), 0);
        assert!(!shell.settings.is_visible());
    }

    #[test]
    fn settings_closed_while_a_child_was_up_does_not_come_back() {
        // Apply and Close end the wait: a later MIDI close opens nothing.
        let mut shell = TestShell::with_settings_edits();
        shell.send(Message::Settings(SettingsMessage::Apply));
        shell.send(Message::Midi(MidiMessage::Open));
        shell.send(Message::Midi(MidiMessage::Close));
        assert!(!shell.settings.is_visible());
    }

    #[test]
    fn chain_layout_changes_persist_the_collapsed_state() {
        use rustortion_ui::messages::NamTabMessage;
        for message in [
            Message::AddStage(rustortion_ui::stages::StageType::Preamp),
            Message::RemoveStage(0),
            Message::MoveStageUp(0),
            Message::MoveStageDown(0),
            Message::ToggleStageCollapse(0),
            Message::ToggleAllStagesCollapse,
            Message::Nam(NamTabMessage::ModelClicked("a".to_owned())),
        ] {
            assert!(
                needs_collapse_persist(&message),
                "{message:?} changes the chain layout"
            );
        }
        for message in [
            Message::Nam(NamTabMessage::FilterChanged("x".to_owned())),
            Message::Nam(NamTabMessage::Rescan),
            Message::RebuildTick,
        ] {
            assert!(
                !needs_collapse_persist(&message),
                "{message:?} does not change the chain layout"
            );
        }
    }

    #[test]
    fn a_theme_pick_is_saved_once_and_only_when_it_changes() {
        let mut app = shared_with_k_mapped();
        let mut settings = Settings::default();
        assert!(
            !adopt_theme(&mut settings, app.theme),
            "nothing to save at start"
        );

        let _ = app.update(Message::ThemeChanged(ColorTheme::Rail));
        assert!(adopt_theme(&mut settings, app.theme));
        assert_eq!(settings.color_theme, ColorTheme::Rail);
        assert!(!adopt_theme(&mut settings, app.theme), "saved already");
    }

    #[test]
    fn a_zoom_pick_is_saved_once_and_the_shown_step_never_is() {
        let mut app = shared_with_k_mapped();
        let mut settings = Settings::default();
        assert!(
            !adopt_zoom(&mut settings, app.zoom.chosen),
            "nothing at start"
        );
        let _ = app.update(Message::ZoomChanged(UiZoom::P200));
        assert!(adopt_zoom(&mut settings, app.zoom.chosen));
        assert_eq!(settings.ui_zoom, UiZoom::P200);
        assert!(!adopt_zoom(&mut settings, app.zoom.chosen), "saved already");
        // A fit to a small window moves only the step shown; the pick stays stored.
        app.zoom.fit(Size::new(1200.0, 900.0), STANDALONE_MIN);
        assert_eq!(app.zoom.shown, UiZoom::P150);
        assert!(!adopt_zoom(&mut settings, app.zoom.chosen));
        assert_eq!(settings.ui_zoom, UiZoom::P200);
    }

    /// Every minimum is asked as 800×600 layout px; iced multiplies by the zoom shown.
    const LAYOUT_MIN: Option<Size> = Some(Size::new(800.0, 600.0));

    /// `Opened` for a window of `os` OS px, as iced reports it: layout px at the zoom shown.
    fn opened_at(
        zoom: &mut ZoomState,
        window: &mut ZoomWindow,
        id: window::Id,
        os: Size,
    ) -> WindowAsk {
        let converted = zoom.shown;
        window.on_event(zoom, id, os / converted.factor(), converted, true)
    }

    /// A pick as the shell runs it: the shared arm stores it, then the window fits it.
    fn picked(zoom: &mut ZoomState, window: &mut ZoomWindow, to: UiZoom) -> WindowAsk {
        let before = zoom.shown;
        zoom.pick(to);
        window.on_pick(zoom, before)
    }

    /// C1: a stored 150 % on a large screen never changes `shown`, yet the minimum goes out.
    #[test]
    fn a_boot_at_a_stored_zoom_sends_its_minimum_on_open() {
        let id = window::Id::unique();
        let mut zoom = ZoomState::new(UiZoom::P150);
        let mut window = ZoomWindow::default();
        let ask = opened_at(&mut zoom, &mut window, id, Size::new(1920.0, 1080.0));
        assert_eq!(zoom, ZoomState::new(UiZoom::P150));
        assert_eq!(
            ask,
            WindowAsk {
                id: Some(id),
                resize: None,
                min_size: LAYOUT_MIN,
                size_query: None,
            }
        );
        // The same step again asks nothing; a second Opened resends.
        let size = Size::new(1280.0, 720.0);
        let again = window.on_event(&mut zoom, id, size, UiZoom::P150, false);
        assert_eq!(again.min_size, None);
        let reopened = opened_at(&mut zoom, &mut window, id, Size::new(1920.0, 1080.0));
        assert_eq!(reopened.min_size, LAYOUT_MIN);
    }

    #[test]
    fn a_boot_at_200_on_a_small_screen_shows_150_and_its_minimum() {
        let id = window::Id::unique();
        let mut zoom = ZoomState::new(UiZoom::P200);
        let mut window = ZoomWindow::default();
        let ask = opened_at(&mut zoom, &mut window, id, Size::new(1366.0, 1000.0));
        assert_eq!((zoom.chosen, zoom.shown), (UiZoom::P200, UiZoom::P150));
        assert_eq!(ask.min_size, LAYOUT_MIN);
        assert_eq!(ask.resize, None, "only a pick asks the window to grow");
    }

    #[test]
    fn a_pick_too_big_for_the_window_shows_the_largest_step_and_asks_to_grow_once() {
        let id = window::Id::unique();
        let mut zoom = ZoomState::new(UiZoom::P100);
        let mut window = ZoomWindow::default();
        let _ = opened_at(&mut zoom, &mut window, id, Size::new(1200.0, 900.0));

        let ask = picked(&mut zoom, &mut window, UiZoom::P200);
        assert_eq!((zoom.chosen, zoom.shown), (UiZoom::P200, UiZoom::P150));
        // Grow to 1600×1200 OS px (ZM-3), asked in layout px at the 150 % now shown.
        let resize = ask.resize.expect("a grow request");
        assert!((resize.width - 1600.0 / 1.5).abs() < 1e-3, "{resize:?}");
        assert!((resize.height - 800.0).abs() < 1e-3, "{resize:?}");
        assert_eq!(ask.min_size, LAYOUT_MIN, "the 150 % minimum, once");
        assert_eq!(ask.id, Some(id));

        // The window manager grants it: iced reports it at 150 %, and the pick comes back.
        let granted = window.on_event(&mut zoom, id, resize, UiZoom::P150, false);
        assert_eq!(zoom.shown, UiZoom::P200);
        assert_eq!(granted.resize, None);
        assert_eq!(granted.min_size, LAYOUT_MIN, "now the 200 % minimum");
        // A fixed point: the same window again asks nothing.
        let size = Size::new(800.0, 600.0);
        let again = window.on_event(&mut zoom, id, size, UiZoom::P200, false);
        assert_eq!((again.resize, again.min_size), (None, None));
        assert_eq!(zoom.shown, UiZoom::P200);
    }

    #[test]
    fn a_pick_the_window_holds_asks_no_resize() {
        let id = window::Id::unique();
        let mut zoom = ZoomState::new(UiZoom::P100);
        let mut window = ZoomWindow::default();
        let _ = opened_at(&mut zoom, &mut window, id, Size::new(1920.0, 1200.0));
        let ask = picked(&mut zoom, &mut window, UiZoom::P150);
        assert_eq!(zoom.shown, UiZoom::P150);
        assert_eq!((ask.resize, ask.min_size), (None, LAYOUT_MIN));
        // Back to 100 %: the smaller minimum goes out, still no resize.
        let ask = picked(&mut zoom, &mut window, UiZoom::P100);
        assert_eq!((ask.resize, ask.min_size), (None, LAYOUT_MIN));
        // Picking the step already shown sends nothing.
        let ask = picked(&mut zoom, &mut window, UiZoom::P100);
        assert_eq!((ask.resize, ask.min_size), (None, None));
    }

    #[test]
    fn a_resize_below_the_minimum_changes_only_the_step_shown() {
        let id = window::Id::unique();
        let mut zoom = ZoomState::new(UiZoom::P200);
        let mut window = ZoomWindow::default();
        let _ = opened_at(&mut zoom, &mut window, id, Size::new(1600.0, 1200.0));
        assert_eq!(zoom.shown, UiZoom::P200);
        // A tiling WM sets 1100×850 OS px (550×425 layout at 200 %): 125 % fits, 150 % not.
        let size = Size::new(550.0, 425.0);
        let ask = window.on_event(&mut zoom, id, size, UiZoom::P200, false);
        assert_eq!((zoom.chosen, zoom.shown), (UiZoom::P200, UiZoom::P125));
        assert_eq!(ask.resize, None, "a resize never asks for another");
        assert_eq!(ask.min_size, LAYOUT_MIN);
        // Enlarged later, the pick comes back.
        let size = Size::new(1280.0, 960.0);
        let _ = window.on_event(&mut zoom, id, size, UiZoom::P125, false);
        assert_eq!(zoom.shown, UiZoom::P200);
    }

    /// C2: a size is read at the zoom iced converted it with, not the one shown since.
    #[test]
    fn a_size_converted_at_the_old_zoom_is_read_at_that_zoom() {
        let id = window::Id::unique();
        let mut zoom = ZoomState::new(UiZoom::P100);
        let mut window = ZoomWindow::default();
        let _ = opened_at(&mut zoom, &mut window, id, Size::new(1000.0, 750.0));
        let _ = picked(&mut zoom, &mut window, UiZoom::P200);
        assert_eq!(zoom.shown, UiZoom::P125);
        // A resize converted before the pick reached iced: 1000×750 OS px at 100 %. Read at
        // the 125 % shown it would be 1250×937.5 OS px, which holds 150 %.
        let size = Size::new(1000.0, 750.0);
        let _ = window.on_event(&mut zoom, id, size, UiZoom::P100, false);
        assert_eq!(zoom.shown, UiZoom::P125, "1000×750 OS px holds 125 %");
    }

    /// m2: a change of `shown` restarts the window subscription, which can drop one event, so
    /// the size is asked again, tagged with the new step; the answer is a fixed point.
    #[test]
    fn a_change_of_the_step_shown_asks_for_the_size_again() {
        let id = window::Id::unique();
        let mut zoom = ZoomState::new(UiZoom::P200);
        let mut window = ZoomWindow::default();
        let ask = opened_at(&mut zoom, &mut window, id, Size::new(1600.0, 1200.0));
        assert_eq!(ask.size_query, None, "200 % opened and still shown");

        // 1100×850 OS px (550×425 layout at 200 %): 125 % shown, so ask again at 125 %.
        let size = Size::new(550.0, 425.0);
        let ask = window.on_event(&mut zoom, id, size, UiZoom::P200, false);
        assert_eq!(zoom.shown, UiZoom::P125);
        assert_eq!(ask.size_query, Some(UiZoom::P125));

        // The answer: the same window, 880×680 layout px at 125 %. Nothing changes.
        let size = Size::new(880.0, 680.0);
        let ask = window.on_event(&mut zoom, id, size, UiZoom::P125, false);
        assert_eq!(zoom.shown, UiZoom::P125);
        assert_eq!(
            ask,
            WindowAsk {
                id: Some(id),
                ..WindowAsk::default()
            }
        );

        // A pick that moves the step asks too; a pick that does not, does not.
        assert_eq!(
            picked(&mut zoom, &mut window, UiZoom::P100).size_query,
            Some(UiZoom::P100)
        );
        assert_eq!(
            picked(&mut zoom, &mut window, UiZoom::P100).size_query,
            None
        );
    }

    #[test]
    fn an_unknown_window_keeps_the_pick_and_asks_nothing() {
        let mut zoom = ZoomState::new(UiZoom::P100);
        let ask = picked(&mut zoom, &mut ZoomWindow::default(), UiZoom::P200);
        assert_eq!(ask, WindowAsk::default());
        assert_eq!(zoom.shown, UiZoom::P200);
    }

    #[test]
    fn opened_and_resized_reach_the_fit_and_nothing_else_does() {
        let id = window::Id::unique();
        let size = Size::new(800.0, 600.0);
        let opened = window::Event::Opened {
            position: None,
            size,
        };
        assert!(matches!(
            window_message(UiZoom::P150, id, opened),
            Some(Message::WindowResized {
                zoom: UiZoom::P150,
                opened: true,
                ..
            })
        ));
        assert!(matches!(
            window_message(UiZoom::P125, id, window::Event::Resized(size)),
            Some(Message::WindowResized {
                zoom: UiZoom::P125,
                opened: false,
                ..
            })
        ));
        assert!(window_message(UiZoom::P100, id, window::Event::Focused).is_none());
    }

    /// The slot's line: kind, text and action label.
    fn slot_line(app: &SharedApp<NullBackend>) -> Option<(StatusKind, String, Option<String>)> {
        use rustortion_ui::components::status_slot::{BarState, Shown};
        match app.status.shown(BarState::default())? {
            Shown::Line { kind, text, action } => {
                Some((kind, text.to_owned(), action.map(|a| a.label.to_string())))
            }
            Shown::Hint(_) => None,
        }
    }

    /// TB-16: recording runs from its start instant; the stop says how long and where, with
    /// Open Folder, and clears the recording.
    #[test]
    fn a_recording_counts_from_its_start_and_reports_on_stop() {
        i18n::set_language(i18n::Language::English);
        let mut app = shared_with_k_mapped();
        let t0 = Instant::now();
        recording_started(&mut app, Ok(()), t0);
        assert_eq!(app.recording.map(|r| r.since()), Some(t0));

        // The 1 s tick moves the shown time.
        let _ = app.update(Message::Status(
            rustortion_ui::messages::StatusMessage::Tick(t0 + Duration::from_secs(42)),
        ));
        assert_eq!(
            app.recording.map(|r| elapsed_label(r.elapsed())),
            Some("0:42".to_owned())
        );

        recording_stopped(&mut app, "/rec", t0 + Duration::from_secs(43));
        assert!(app.recording.is_none());
        assert_eq!(
            slot_line(&app),
            Some((
                StatusKind::Success,
                "Recorded 0:43 to /rec".to_owned(),
                Some("Open Folder".to_owned())
            ))
        );
    }

    #[test]
    fn a_failed_start_is_an_error_line_and_no_recording() {
        i18n::set_language(i18n::Language::English);
        let mut app = shared_with_k_mapped();
        recording_started(&mut app, Err(anyhow::anyhow!("disk full")), Instant::now());
        assert!(app.recording.is_none());
        assert_eq!(
            slot_line(&app),
            Some((
                StatusKind::Error,
                "Could not start recording: disk full".to_owned(),
                None
            ))
        );
    }

    /// SE-9: closing with Audio edits or a typed path drops them, and says so; Apply applies
    /// the Audio rows, so only an uncommitted path makes it say so.
    #[test]
    fn closing_settings_with_unapplied_edits_says_they_were_dropped() {
        let mut handler = SettingsHandler::new(&AudioSettings::default());
        let mut settings = Settings::default();
        let mut host = FakeHost::default();
        assert_eq!(handler.unapplied(&settings), None, "closed");
        assert!(!discards_edits(&SettingsMessage::Close, None));

        let _ = handler.handle(SettingsMessage::Open, &mut settings, &mut host);
        let clean = handler.unapplied(&settings);
        assert!(!discards_edits(&SettingsMessage::Close, clean));
        assert!(!discards_edits(&SettingsMessage::Apply, clean));

        let other = settings.audio.buffer_size * 2;
        let _ = handler.handle(
            SettingsMessage::BufferSizeChanged(other),
            &mut settings,
            &mut host,
        );
        let audio = handler.unapplied(&settings);
        assert!(discards_edits(&SettingsMessage::Close, audio));
        assert!(!discards_edits(&SettingsMessage::Apply, audio));
        assert!(!discards_edits(&SettingsMessage::RefreshPorts, audio));

        let _ = handler.handle(
            SettingsMessage::NamDirChanged("/typed".into()),
            &mut settings,
            &mut host,
        );
        let path = handler.unapplied(&settings);
        assert_eq!(
            path,
            Some(Unapplied {
                audio: true,
                models_path: true
            })
        );
        assert!(discards_edits(&SettingsMessage::Apply, path));
    }

    /// SE-10: Rescan Models in Settings says how many models it found; a failure stays a log line.
    #[test]
    fn a_settings_rescan_reports_the_model_count() {
        i18n::set_language(i18n::Language::English);
        let mut app = shared_with_k_mapped();
        let mut handler = SettingsHandler::new(&AudioSettings::default());
        let mut settings = Settings::default();
        let mut host = Rescans::new(FakeHost::default());
        let _ = handler.handle(SettingsMessage::RescanNamModels, &mut settings, &mut host);
        report_rescan(&mut app.status, host.result);
        assert_eq!(
            slot_line(&app),
            Some((StatusKind::Info, "Found 3 models".to_owned(), None))
        );

        let mut quiet = shared_with_k_mapped();
        let mut host = Rescans::new(FakeHost {
            rescan_fails: true,
            ..FakeHost::default()
        });
        let _ = handler.handle(SettingsMessage::RescanNamModels, &mut settings, &mut host);
        report_rescan(&mut quiet.status, host.result);
        assert_eq!(slot_line(&quiet), None);

        let mut idle = shared_with_k_mapped();
        let mut host = Rescans::new(FakeHost::default());
        let _ = handler.handle(SettingsMessage::Close, &mut settings, &mut host);
        report_rescan(&mut idle.status, host.result);
        assert_eq!(slot_line(&idle), None, "no rescan, no line");
    }

    // -- Presets: start-up and the settle after every message (PS-4b) ----------------------

    use rustortion_core::preset::{
        FACTORY_MANIFEST, Manager, Preset, PresetLibrary, PresetRef, SaveMode, Source,
        load_factory_presets,
    };
    use rustortion_ui::handlers::preset_io::PresetIo;
    use rustortion_ui::messages::{PresetGuiMessage, StoreFailure, StoreOp, StoreOutcome};

    /// A first launch's folders: `cwd` (its `presets/` the old folder) and the user folder.
    struct Launch {
        root: tempfile::TempDir,
    }

    impl Launch {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("cwd")).unwrap();
            Self { root }
        }

        fn cwd(&self) -> PathBuf {
            self.root.path().join("cwd")
        }

        fn old(&self) -> PathBuf {
            self.cwd().join("presets")
        }

        fn user(&self) -> PathBuf {
            self.root.path().join("config/rustortion/presets")
        }

        fn open(&self, migrated_from: &[PathBuf]) -> OpenedPresets {
            let configured = Path::new("./presets");
            open_presets(
                Some(&self.user()),
                configured,
                migrated_from,
                &self.cwd(),
                None,
            )
            .unwrap()
        }
    }

    fn write_preset(dir: &Path, name: &str, pitch: i32) {
        let preset = Preset {
            name: name.to_owned(),
            pitch_shift_semitones: pitch,
            ..Preset::default()
        };
        std::fs::create_dir_all(dir).unwrap();
        let json = serde_json::to_string_pretty(&preset).unwrap();
        std::fs::write(dir.join(format!("{name}.json")), json).unwrap();
    }

    /// The `*.json` file in `dir` whose preset is called `name`.
    fn file_of(dir: &Path, name: &str) -> PathBuf {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .find(|p| {
                serde_json::from_slice::<Preset>(&std::fs::read(p).unwrap())
                    .is_ok_and(|preset| preset.name == name)
            })
            .unwrap()
    }

    /// Every file in `dir` and its bytes, sorted by name.
    fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .map(|p| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                (name, std::fs::read(&p).unwrap())
            })
            .collect();
        files.sort();
        files
    }

    /// The listed presets as `(ref, pitch)`.
    fn listed(opened: &OpenedPresets) -> Vec<(PresetRef, i32)> {
        opened
            .library
            .list()
            .entries()
            .iter()
            .map(|e| (e.preset_ref.clone(), e.preset.pitch_shift_semitones))
            .collect()
    }

    fn listed_names(opened: &OpenedPresets) -> Vec<String> {
        listed(opened).into_iter().map(|(r, _)| r.name).collect()
    }

    fn shipped_count() -> usize {
        load_factory_presets().unwrap().len()
    }

    /// PS-4: the old folder's own presets come over once, untouched shipped copies stay
    /// behind (seeding supplies them), the source is never written, and its canonical path
    /// is recorded so a later launch never imports again.
    #[test]
    fn first_launch_imports_once_and_records_sources() {
        let launch = Launch::new();
        write_preset(&launch.old(), "Mine", 3);
        let crunch = FACTORY_MANIFEST
            .iter()
            .find(|f| f.stem == "Crunch")
            .unwrap();
        std::fs::write(launch.old().join("Crunch.json"), crunch.json).unwrap();
        let before = files(&launch.old());

        let opened = launch.open(&[]);
        assert_eq!(
            opened.migration.imported,
            [("Mine".to_owned(), "Mine".to_owned())]
        );
        let old = std::fs::canonicalize(launch.old()).unwrap();
        assert_eq!(opened.migrated_from, std::slice::from_ref(&old));
        let listed = listed(&opened);
        assert!(listed.contains(&(PresetRef::user("Mine"), 3)));
        assert_eq!(listed.len(), shipped_count() + 1, "{listed:?}");
        assert!(listed.iter().all(|(r, _)| r.source == Source::User));
        assert_eq!(files(&launch.old()), before, "the source was written");

        // The player deletes the import; the next launch does not bring it back.
        std::fs::remove_file(file_of(&launch.user(), "Mine")).unwrap();
        let again = launch.open(&opened.migrated_from);
        assert!(again.migration.imported.is_empty());
        assert_eq!(again.migrated_from, [old]);
        assert!(!listed_names(&again).contains(&"Mine".to_owned()));
    }

    /// A folder that is not there is not "imported": once it appears, it is read.
    #[test]
    fn missing_source_does_not_mark_migrated() {
        let launch = Launch::new();
        let opened = launch.open(&[]);
        assert!(opened.migrated_from.is_empty());
        assert!(opened.migration.imported.is_empty());

        write_preset(&launch.old(), "Mine", 3);
        let later = launch.open(&opened.migrated_from);
        assert_eq!(
            later.migration.imported,
            [("Mine".to_owned(), "Mine".to_owned())]
        );
        assert_eq!(
            later.migrated_from,
            [std::fs::canonicalize(launch.old()).unwrap()]
        );
    }

    /// PS-2 review m2: a source that holds the user folder is never read (its presets
    /// would be written under it); a sibling source still is.
    #[test]
    fn source_containing_user_dir_is_rejected() {
        let launch = Launch::new();
        let home = launch.root.path().join("home");
        let user = home.join(".config/rustortion/presets");
        write_preset(&home, "Parent", 1);
        write_preset(&launch.old(), "Sibling", 2);

        let opened = open_presets(Some(&user), &home, &[], &launch.cwd(), None).unwrap();
        let imported: Vec<&str> = opened
            .migration
            .imported
            .iter()
            .map(|(from, _)| from.as_str())
            .collect();
        assert_eq!(imported, ["Sibling"]);
        assert!(!listed_names(&opened).contains(&"Parent".to_owned()));
        assert_eq!(
            opened.migrated_from,
            [std::fs::canonicalize(launch.old()).unwrap()]
        );
    }

    /// Amendment (2): migrate runs before seed, so an edited shipped preset keeps its name
    /// and seeding keeps it rather than pushing it aside as "Crunch (imported)".
    #[test]
    fn migrated_edit_survives_seeding() {
        let launch = Launch::new();
        let mut crunch = load_factory_presets()
            .unwrap()
            .into_iter()
            .find(|p| p.name == "Crunch")
            .unwrap();
        crunch.pitch_shift_semitones = 5;
        std::fs::create_dir_all(launch.old()).unwrap();
        let json = serde_json::to_string_pretty(&crunch).unwrap();
        std::fs::write(launch.old().join("Crunch.json"), json).unwrap();

        let opened = launch.open(&[]);
        let crunches: Vec<(PresetRef, i32)> = listed(&opened)
            .into_iter()
            .filter(|(r, _)| r.name.starts_with("Crunch"))
            .collect();
        assert_eq!(crunches, [(PresetRef::user("Crunch"), 5)]);
        let seed = opened.seed.as_ref().unwrap();
        assert_eq!(seed.kept, ["Crunch"]);
        assert_eq!(seed.seeded.len(), shipped_count() - 1);
    }

    /// No config folder: the configured folder is the store, and nothing is imported or seeded.
    #[test]
    fn without_a_user_folder_the_configured_folder_is_used_and_left_alone() {
        let launch = Launch::new();
        write_preset(&launch.old(), "Mine", 3);
        let before = files(&launch.old());
        let opened = open_presets(None, Path::new("./presets"), &[], &launch.cwd(), None).unwrap();
        assert!(listed(&opened).contains(&(PresetRef::user("Mine"), 3)));
        assert!(opened.seed.is_none() && opened.migrated_from.is_empty());
        assert_eq!(files(&launch.old()), before, "start-up wrote to the folder");
    }

    /// Presets "Zone A", "Zone B", "Zone C" in `dir` (after every shipped name, so they
    /// neighbour each other), "Zone B" selected, and settings to match.
    fn deleting_setup(dir: &Path) -> (SharedApp<NullBackend>, Settings) {
        let mut manager = Manager::new(dir).unwrap();
        for name in ["Zone A", "Zone B", "Zone C"] {
            let preset = Preset {
                name: name.to_owned(),
                ..Preset::default()
            };
            manager.save_preset(&preset, SaveMode::New).unwrap();
        }
        let library = PresetLibrary::open(dir).unwrap();
        let list = library.list();
        let mut app = shared_with_k_mapped();
        app.preset_handler = PresetHandler::shared(
            PresetIo::spawn(library),
            list,
            Some(PresetRef::user("Zone B")),
        );
        let mut settings = Settings {
            selected_preset: Some("Zone B".to_owned()),
            ..Settings::default()
        };
        settings
            .collapsed_stages
            .insert("Zone B".to_owned(), vec![true]);
        settings
            .collapsed_stages
            .insert("Zone C".to_owned(), vec![false, true]);
        (app, settings)
    }

    /// The worker's reply to deleting "Zone B" (selected, "Zone C" next): `result`, and the
    /// folder's list as it is now.
    fn delete_reply(dir: &Path, result: Result<(), StoreFailure>) -> Message {
        let list = PresetLibrary::open(dir).unwrap().list();
        Message::Preset(PresetMessage::Stored(StoreOutcome {
            seq: 1,
            op: StoreOp::Delete {
                target: PresetRef::user("Zone B"),
                next: Some(PresetRef::user("Zone C")),
            },
            list: Some(list),
            result: result.map(|()| None),
        }))
    }

    /// TB-15: a delete that worked stores the preset the bar moved to, so a restart opens it
    /// with its own collapse state; the deleted preset's state goes.
    #[test]
    fn a_delete_stores_the_preset_the_bar_moved_to() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, mut settings) = deleting_setup(dir.path());
        std::fs::remove_file(file_of(dir.path(), "Zone B")).unwrap();
        let reply = delete_reply(dir.path(), Ok(()));
        let deleted = deleted_by(&reply);
        let _ = app.update(reply);
        assert_eq!(app.preset_handler.selected_preset_name(), Some("Zone C"));

        assert!(settle_presets(
            &mut settings,
            &app.preset_handler,
            deleted.as_deref(),
            None
        ));
        assert_eq!(settings.selected_preset.as_deref(), Some("Zone C"));
        assert!(!settings.collapsed_stages.contains_key("Zone B"));
        assert_eq!(settings.collapsed_stages["Zone C"], [false, true]);
    }

    /// SS-8: a failed delete keeps the selection on screen, so settings keep it too.
    #[test]
    fn a_failed_delete_leaves_the_settings_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, mut settings) = deleting_setup(dir.path());
        let before = (
            settings.selected_preset.clone(),
            settings.collapsed_stages.clone(),
        );
        let reply = delete_reply(dir.path(), Err(StoreFailure::Delete("busy".into())));
        let deleted = deleted_by(&reply);
        let _ = app.update(reply);
        assert_eq!(app.preset_handler.selected_preset_name(), Some("Zone B"));

        assert!(!settle_presets(
            &mut settings,
            &app.preset_handler,
            deleted.as_deref(),
            None
        ));
        assert_eq!(
            (settings.selected_preset, settings.collapsed_stages),
            before
        );
    }

    /// The selection is stored when it moved (a pick), not when a message only asked: Save
    /// over an existing name raises the prompt and moves nothing.
    #[test]
    fn the_selection_is_stored_only_when_it_moved() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, mut settings) = deleting_setup(dir.path());
        let _ = app.update(Message::Preset(PresetMessage::Save("Zone A".to_owned())));
        assert!(app.preset_handler.is_prompt_visible());
        assert!(!settle_presets(
            &mut settings,
            &app.preset_handler,
            None,
            None
        ));
        assert_eq!(settings.selected_preset.as_deref(), Some("Zone B"));

        let no = PresetGuiMessage::PromptNo;
        let _ = app.update(Message::Preset(PresetMessage::Gui(no)));
        let pick = PresetMessage::Pick(PresetRef::user("Zone A"));
        let _ = app.update(Message::Preset(pick));
        assert!(settle_presets(
            &mut settings,
            &app.preset_handler,
            None,
            None
        ));
        assert_eq!(settings.selected_preset.as_deref(), Some("Zone A"));
    }

    // -- First launch and the shared last preset (DEF-1) -----------------------------------

    /// The name `startup_selection` picks on `opened` for `(remembered, shared_last)`.
    fn picked(
        opened: &OpenedPresets,
        remembered: Option<&str>,
        last: Option<&str>,
    ) -> Option<String> {
        startup_selection(remembered, last, &opened.library).map(|r| r.name)
    }

    /// A resolvable remembered preset wins; then the shared last preset; then NAM Starter.
    #[test]
    fn startup_selection_falls_through_remembered_last_then_nam_starter() {
        let launch = Launch::new();
        let opened = launch.open(&[]);
        let pick = |remembered, last| picked(&opened, remembered, last);
        let named = |n: &str| Some(n.to_owned());

        assert_eq!(pick(Some("Crunch"), Some("Bitey")), named("Crunch"));
        assert_eq!(pick(Some("Crunch"), None), named("Crunch"));
        assert_eq!(pick(Some("Gone"), Some("Bitey")), named("Bitey"), "Q1");
        assert_eq!(pick(None, Some("Bitey")), named("Bitey"));
        assert_eq!(pick(None, None), named("NAM Starter"));
        assert_eq!(pick(None, Some("Gone")), named("NAM Starter"));
        assert_eq!(pick(Some("Gone"), Some("Gone")), named("NAM Starter"));
    }

    /// A user-only preset named in `user.json` opens as that user preset.
    #[test]
    fn startup_selection_resolves_a_user_preset_by_name() {
        let launch = Launch::new();
        write_preset(&launch.user(), "Mine", 2);
        let opened = launch.open(&[]);
        assert_eq!(
            startup_selection(None, Some("Mine"), &opened.library),
            Some(PresetRef::user("Mine"))
        );
    }

    /// An imported preset that sorts before every shipped name does not take the first launch:
    /// NAM Starter is found by name, not by list position.
    #[test]
    fn an_imported_preset_sorting_first_does_not_change_the_first_launch() {
        let launch = Launch::new();
        write_preset(&launch.old(), "Aardvark", 0);
        let opened = launch.open(&[]);
        assert_eq!(
            listed_names(&opened)[0],
            "Aardvark",
            "the import sorts first"
        );

        let selected = startup_selection(None, None, &opened.library);
        let list = opened.library.list();
        let handler = PresetHandler::shared(PresetIo::spawn(opened.library), list, selected);
        assert_eq!(handler.selected_preset_name(), Some("NAM Starter"));
    }

    /// A user who deleted NAM Starter (and set no last preset) gets the handler's first, as
    /// before DEF-1; the embedded copy is not reached.
    #[test]
    fn a_deleted_nam_starter_falls_back_to_the_first_listed() {
        let launch = Launch::new();
        let _ = launch.open(&[]);
        std::fs::remove_file(file_of(&launch.user(), "NAM Starter")).unwrap();
        let opened = launch.open(&[]);

        let selected = startup_selection(None, None, &opened.library);
        assert_eq!(selected, None);
        let list = opened.library.list();
        let handler = PresetHandler::shared(PresetIo::spawn(opened.library), list, selected);
        assert_eq!(handler.selected_preset_name(), Some("Bitey"));
    }

    /// A first launch plays NAM Starter with the cab off, whatever the last IR switch was; the
    /// first IR still loads, bypassed.
    #[test]
    fn the_first_launch_plays_nam_starter_without_a_cabinet() {
        let launch = Launch::new();
        let opened = launch.open(&[]);
        let selected = startup_selection(None, None, &opened.library).unwrap();
        let preset = opened.library.get(&selected).unwrap().clone();
        assert_eq!(preset.name, "NAM Starter");
        for persisted in [false, true] {
            assert!(
                startup_ir_bypassed(preset.ir_enabled, persisted),
                "{persisted}"
            );
        }
        assert_eq!(
            startup_ir(preset.ir_name, Some("first.wav".to_owned())).as_deref(),
            Some("first.wav")
        );
    }

    /// Crunch names no IR: it still starts on the first IR, switched on.
    #[test]
    fn crunch_starts_on_the_first_ir_switched_on() {
        let launch = Launch::new();
        let opened = launch.open(&[]);
        let selected = startup_selection(Some("Crunch"), None, &opened.library).unwrap();
        let crunch = opened.library.get(&selected).unwrap().clone();
        assert!(!startup_ir_bypassed(crunch.ir_enabled, false));
        assert_eq!(
            startup_ir(crunch.ir_name, Some("first.wav".to_owned())).as_deref(),
            Some("first.wav")
        );
        assert_eq!(
            startup_ir(Some("own.wav".to_owned()), Some("first.wav".to_owned())).as_deref(),
            Some("own.wav")
        );
    }

    fn last_preset_in(user_json: &Path) -> Option<String> {
        rustortion_ui::user_settings::load_last_preset_from(user_json).unwrap()
    }

    /// A pick records `last_preset`, keeping the language beside it; a delete records the
    /// preset the bar moved to.
    #[test]
    fn a_pick_or_a_delete_records_the_last_preset() {
        let dir = tempfile::tempdir().unwrap();
        let presets = dir.path().join("presets");
        let user_json = dir.path().join("user.json");
        std::fs::write(&user_json, br#"{"language":"zh-CN"}"#).unwrap();
        let (mut app, mut settings) = deleting_setup(&presets);

        let pick = PresetMessage::Pick(PresetRef::user("Zone A"));
        let _ = app.update(Message::Preset(pick));
        assert!(settle_presets(
            &mut settings,
            &app.preset_handler,
            None,
            Some(&user_json)
        ));
        assert_eq!(last_preset_in(&user_json).as_deref(), Some("Zone A"));
        assert_eq!(
            rustortion_ui::user_settings::load_language_from(&user_json).unwrap(),
            Some(i18n::Language::ZhCn)
        );

        let pick = PresetMessage::Pick(PresetRef::user("Zone B"));
        let _ = app.update(Message::Preset(pick));
        settle_presets(&mut settings, &app.preset_handler, None, Some(&user_json));
        std::fs::remove_file(file_of(&presets, "Zone B")).unwrap();
        let reply = delete_reply(&presets, Ok(()));
        let deleted = deleted_by(&reply);
        let _ = app.update(reply);
        assert!(settle_presets(
            &mut settings,
            &app.preset_handler,
            deleted.as_deref(),
            Some(&user_json)
        ));
        assert_eq!(last_preset_in(&user_json).as_deref(), Some("Zone C"));
    }

    /// Nothing is recorded when the selection does not move: a Save that only raised the
    /// prompt, or the start-up sync (settings already hold the start-up choice).
    #[test]
    fn an_unmoved_selection_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let presets = dir.path().join("presets");
        let user_json = dir.path().join("user.json");
        let (mut app, mut settings) = deleting_setup(&presets);

        // Start-up: `settings.selected_preset` was synced to the handler's choice.
        assert!(!settle_presets(
            &mut settings,
            &app.preset_handler,
            None,
            Some(&user_json)
        ));
        let _ = app.update(Message::Preset(PresetMessage::Save("Zone A".to_owned())));
        assert!(app.preset_handler.is_prompt_visible());
        assert!(!settle_presets(
            &mut settings,
            &app.preset_handler,
            None,
            Some(&user_json)
        ));
        assert!(!user_json.exists(), "nothing written");
    }

    /// A selection that goes to no preset records nothing.
    #[test]
    fn a_selection_going_to_none_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let user_json = dir.path().join("user.json");
        let presets = PresetHandler::new_from_presets(Vec::new());
        assert_eq!(presets.selected_preset_name(), None);
        let mut settings = Settings {
            selected_preset: Some("Zone B".to_owned()),
            ..Settings::default()
        };
        assert!(settle_presets(
            &mut settings,
            &presets,
            None,
            Some(&user_json)
        ));
        assert_eq!(settings.selected_preset, None);
        assert!(!user_json.exists());
    }

    /// An unwritable `user.json` is only logged: the pick and the settings still move.
    #[test]
    fn a_failed_last_preset_write_still_settles() {
        let dir = tempfile::tempdir().unwrap();
        let presets = dir.path().join("presets");
        let user_json = dir.path().join("user.json");
        std::fs::create_dir(&user_json).unwrap();
        let (mut app, mut settings) = deleting_setup(&presets);

        let pick = PresetMessage::Pick(PresetRef::user("Zone A"));
        let _ = app.update(Message::Preset(pick));
        assert!(settle_presets(
            &mut settings,
            &app.preset_handler,
            None,
            Some(&user_json)
        ));
        assert_eq!(settings.selected_preset.as_deref(), Some("Zone A"));
        assert!(user_json.is_dir());
    }
}
