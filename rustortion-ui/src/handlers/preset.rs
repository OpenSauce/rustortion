use iced::Element;
use iced::Task;
use log::{debug, error, warn};
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::app::SharedApp;
use crate::backend::ParamBackend;
use crate::components::preset_bar::{BarModel, PresetBar, Prompt, ShareLooks, StepNames};
use crate::components::status_slot::{StatusAction, StatusKind, StatusSlot};
use crate::handlers::preset_io::{IoError, Polled, PresetIo, Reply};
use crate::i18n::fill;
use crate::messages::{
    Message, PresetGuiMessage, PresetMessage, StoreFailure, StoreOp, StoreOutcome,
};
use crate::stages::StageConfig;
use crate::tr;
use rustortion_core::preset::manager::Baseline;
use rustortion_core::preset::{
    InputFilterConfig, Manager, MigrationReport, Preset, PresetList, PresetRef, SaveMode, Source,
};

/// The status line an overwrite prompt raised by a save elsewhere carries; it goes when the
/// prompt is answered (TB-15).
const CHANGED_ELSEWHERE: &str = "preset-changed-elsewhere";
/// `Saving...` (TB-5a): withdrawn when the write's reply comes back.
const SAVING: &str = "preset-saving";
/// The vanished selection's warning (TB-15a): withdrawn when another preset is selected.
const DELETED_ELSEWHERE: &str = "preset-deleted-elsewhere";
/// RL-4 PR-3: the IR is still off after a load that left the switch alone; withdrawn once on.
pub(crate) const IR_STILL_OFF: &str = "preset-ir-still-off";

/// A request on its way to the preset I/O worker; resolves to the `Stored` reply.
pub type StoreFuture = Pin<Box<dyn Future<Output = PresetMessage> + Send>>;

/// The selected preset as this window loaded or last saved it (UN-7): a copy, never re-read
/// from disk and never moved by a rescan.
#[derive(Clone)]
struct EditBaseline {
    preset: Preset,
    /// `preset.stages` serialised once (`StageConfig` has no `PartialEq`).
    stages: serde_json::Value,
    /// Loaded, and the rig not yet seen: a load leaves the IR alone where the preset names none,
    /// so those fields are taken from the rig.
    open: bool,
    /// The file's bytes as loaded or written: what `Update` checks the file against (M1).
    bytes: Option<Baseline>,
}

impl EditBaseline {
    fn new(preset: Preset, open: bool, bytes: Option<Baseline>) -> Self {
        let stages = stages_value(&preset.stages);
        Self {
            preset,
            stages,
            open,
            bytes,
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

/// Where the presets live.
enum Store {
    /// The plugin's fixed list, read-only (it has no Save or Delete). One namespace, so every
    /// ref is a user ref.
    Local(Manager),
    /// The shared library behind the I/O worker (PS-SHARE); the GUI thread never touches disk.
    Shared(Shared),
}

struct Shared {
    io: PresetIo,
    list: Arc<PresetList>,
    /// The request whose reply `list` came from (0: the list the handler opened with).
    list_seq: u64,
    next_seq: u64,
    /// The save or delete in flight (TB-5a); writes are refused until it is back.
    writing: Option<u64>,
    polling: bool,
    /// The worker is gone: polls stop.
    stopped: bool,
}

impl Shared {
    const fn take_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }
}

/// What a failed request was doing, for its status line.
#[derive(Clone, Copy)]
enum Doing<'a> {
    Saving(&'a str),
    Deleting(&'a str),
    Polling,
}

/// The selection and its baseline, as an undo step keeps them (UN-2).
#[derive(Clone)]
pub struct PresetSelection {
    selected: Option<PresetRef>,
    baseline: Option<EditBaseline>,
}

impl PresetSelection {
    pub const fn selected(&self) -> Option<&PresetRef> {
        self.selected.as_ref()
    }
}

pub struct PresetHandler {
    store: Store,
    /// The listed presets in display order: one A-Z list.
    refs: Vec<PresetRef>,
    /// Their names in that order, a name listed twice once.
    names: Vec<String>,
    selected: Option<PresetRef>,
    baseline: Option<EditBaseline>,
    /// `is_edited` as of the last `refresh_edited`, for the bar's view.
    edited: bool,
    /// Refreshes left before a load this handler sent has surely arrived: its messages come
    /// after the next redraw, so until the rig matches the baseline the mark stays off.
    load_pending: usize,
    preset_bar: PresetBar,
    /// Looks a scene forces on; the shared store adds its own (`share_looks`).
    looks: ShareLooks,
    /// The vanished selection already warned about, so it warns once (TB-15a).
    gone_warned: Option<PresetRef>,
    /// A selection `show_selected` put up already gone: warned about as a project's preset.
    gone_shown: Option<PresetRef>,
}

impl PresetHandler {
    /// Create a read-only preset handler from a pre-loaded list of presets.
    /// Used by the plugin to serve embedded factory presets without filesystem access.
    pub fn new_from_presets(presets: Vec<Preset>) -> Self {
        Self::with_store(Store::Local(Manager::new_from_presets(presets)), None)
    }

    /// Over the shared library: `list` is the worker's list as opened, `selected` the preset
    /// to start on (the first in display order when `None` or not listed).
    pub fn shared(io: PresetIo, list: Arc<PresetList>, selected: Option<PresetRef>) -> Self {
        let shared = Shared {
            io,
            list,
            list_seq: 0,
            next_seq: 1,
            writing: None,
            polling: false,
            stopped: false,
        };
        Self::with_store(Store::Shared(shared), selected)
    }

    fn with_store(store: Store, selected: Option<PresetRef>) -> Self {
        let mut handler = Self {
            store,
            refs: Vec::new(),
            names: Vec::new(),
            selected: None,
            baseline: None,
            edited: false,
            load_pending: 0,
            preset_bar: PresetBar::new(),
            looks: ShareLooks::default(),
            gone_warned: None,
            gone_shown: None,
        };
        handler.refresh_list();
        let selected = selected
            .and_then(|r| handler.resolve_ref(&r))
            .or_else(|| handler.refs.first().cloned());
        handler.select(selected);
        handler
    }

    /// The listed ref `preset_ref` stands for: itself, or for an unlisted `Factory` ref the
    /// user preset of that name (C5). `None`: not listed. The local store lists user refs only.
    fn resolve_ref(&self, preset_ref: &PresetRef) -> Option<PresetRef> {
        match &self.store {
            Store::Local(_) => self
                .entry(preset_ref)
                .map(|_| PresetRef::user(preset_ref.name.clone())),
            Store::Shared(shared) => shared.list.resolve(preset_ref).cloned(),
        }
    }

    /// C5 after a new list: a selection now listed under another ref (a fallback since
    /// seeded) moves to it, that preset the baseline; nothing is reloaded.
    fn follow_selection(&mut self) {
        let Some(selected) = self.selected.clone() else {
            return;
        };
        if let Some(resolved) = self.resolve_ref(&selected).filter(|r| *r != selected) {
            self.select(Some(resolved));
        }
    }

    /// Rebuild the display order from the store; the selection stays by ref.
    fn refresh_list(&mut self) {
        self.refs = match &self.store {
            Store::Local(manager) => manager
                .get_presets()
                .iter()
                .map(|p| PresetRef::user(p.name.clone()))
                .collect(),
            Store::Shared(shared) => display_order(&shared.list),
        };
        let mut seen = HashSet::new();
        self.names = self
            .refs
            .iter()
            .filter(|r| seen.insert(r.name.as_str()))
            .map(|r| r.name.clone())
            .collect();
    }

    /// The stored preset `preset_ref` names, and its file's bytes as listed.
    fn entry(&self, preset_ref: &PresetRef) -> Option<(&Preset, Option<Baseline>)> {
        match &self.store {
            Store::Local(manager) => manager
                .get_preset_by_name(&preset_ref.name)
                .map(|p| (p, None)),
            Store::Shared(shared) => shared.list.host_index(preset_ref).map(|index| {
                let entry = &shared.list.entries()[index];
                (&entry.preset, entry.baseline)
            }),
        }
    }

    /// A bare name (hotkey, MIDI, settings): a user preset wins over a factory one.
    fn resolve_name(&self, name: &str) -> Option<PresetRef> {
        [PresetRef::user(name), PresetRef::factory(name)]
            .into_iter()
            .find(|r| self.entry(r).is_some())
    }

    /// Select `preset_ref` and take its stored state as the baseline (UN-7).
    fn select(&mut self, preset_ref: Option<PresetRef>) {
        self.baseline = preset_ref
            .as_ref()
            .and_then(|r| self.entry(r))
            .map(|(p, bytes)| EditBaseline::new(p.clone(), true, bytes));
        self.selected = preset_ref;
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

    /// A load this handler sent has not had all its turns: its messages are not edits.
    pub const fn load_in_flight(&self) -> bool {
        self.load_pending > 0
    }

    /// The selection and its baseline, for an undo step (UN-2).
    pub fn selection(&self) -> PresetSelection {
        PresetSelection {
            selected: self.selected.clone(),
            baseline: self.baseline.clone(),
        }
    }

    /// Go back to `selection` (undo or redo), the rig already put back. The same preset keeps
    /// the baseline it has now, which a save may have moved. Returns whether the selection moved.
    pub fn restore_selection(
        &mut self,
        selection: PresetSelection,
        status: &mut StatusSlot,
    ) -> bool {
        self.load_pending = 0;
        if selection.selected == self.selected {
            return false;
        }
        self.selected = selection.selected;
        self.baseline = selection.baseline;
        self.forget_gone(status);
        true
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
        message: PresetMessage,
        status: &mut StatusSlot,
        stages: Vec<StageConfig>,
        ir_name: Option<String>,
        ir_gain: f32,
        ir_bypassed: bool,
        pitch_shift_semitones: i32,
        input_filters: InputFilterConfig,
    ) -> Task<Message> {
        let rig = rig_snapshot(
            "",
            stages,
            ir_name,
            ir_gain,
            ir_bypassed,
            pitch_shift_semitones,
            input_filters,
        );
        let (task, store) = self.step(message, status, rig);
        match store {
            Some(future) => Task::batch([task, Task::perform(future, Message::Preset)]),
            None => task,
        }
    }

    /// `handle` without the runtime: the task, and the store request to await, whose reply
    /// comes back as the next message.
    fn step(
        &mut self,
        message: PresetMessage,
        status: &mut StatusSlot,
        rig: Preset,
    ) -> (Task<Message>, Option<StoreFuture>) {
        if let Some(baseline) = &mut self.baseline {
            baseline.settle(&rig);
        }
        let edited = self.is_edited(&rig);
        let snapshot = |name: &str| Preset {
            name: name.to_owned(),
            ..rig.clone()
        };

        match message {
            PresetMessage::Gui(msg) => return (self.gui(msg, status), None),
            // TB-17: while a prompt is up a selection from any source is ignored, so the
            // pending overwrite / delete keeps its target.
            PresetMessage::Select(_) | PresetMessage::Pick(_) if self.preset_bar.has_prompt() => {
                debug!("Preset selection ignored while a prompt is up");
            }
            PresetMessage::Select(name) => {
                if let Some(preset_ref) = self.resolve_name(&name) {
                    return (self.pick(preset_ref, status, &rig), None);
                }
            }
            PresetMessage::Pick(preset_ref) => {
                return (self.pick(preset_ref, status, &rig), None);
            }
            // TB-5a: one write at a time.
            PresetMessage::Save(_)
            | PresetMessage::SaveConfirmed(_)
            | PresetMessage::Update
            | PresetMessage::Delete(_)
                if self.writing() =>
            {
                debug!("Preset write ignored: another is in flight");
            }
            PresetMessage::Save(name) => {
                debug!("Saving preset... {name}");
                if !name.trim().is_empty() {
                    // Saves are destructive and not undoable, so ask before
                    // clobbering someone else's preset. `Update` is exempt:
                    // overwriting the selected preset is the whole point.
                    // The pre-check spares a disk write; the store rescans anyway and
                    // reports a name another instance saved meanwhile as `NameTaken`.
                    if self.entry(&PresetRef::user(&name)).is_some() {
                        self.preset_bar.show_overwrite_confirmation(name);
                    } else {
                        return self.save(snapshot(&name), SaveMode::New);
                    }
                }
            }
            PresetMessage::SaveConfirmed(name) => {
                debug!("Overwriting preset... {name}");
                if !name.trim().is_empty() {
                    return self.save(snapshot(&name), SaveMode::ConfirmedOverwrite);
                }
            }
            // TB-5: nothing to write unless edited; a vanished file is written again (TB-15a).
            PresetMessage::Update if !edited && !self.share_looks().gone => {
                debug!("Update ignored: the preset is not edited");
            }
            PresetMessage::Update => {
                if let Some(selected) = self.selected.clone() {
                    return self.save(snapshot(&selected.name), SaveMode::Update);
                }
            }
            // TB-9: the baseline, not the file, in one step; off while not edited.
            PresetMessage::Revert => {
                if let Some(messages) = self.revert_messages(&rig) {
                    let name = self
                        .baseline
                        .as_ref()
                        .map_or("", |b| b.preset.name.as_str());
                    // TB-9: one undoable step; the next step withdraws the line.
                    let undo = StatusAction::new(tr!(undo), Message::Undo);
                    let line = fill(tr!(status_reverted), &[name]);
                    status.report_as(
                        crate::history::UNDO_LINE,
                        StatusKind::Info,
                        line,
                        Some(undo),
                    );
                    return (self.send_load(messages), None);
                }
            }
            PresetMessage::Delete(name) => return self.delete(&name),
            PresetMessage::Poll => return (Task::none(), self.poll()),
            PresetMessage::BusyTick => {
                if self.writing() {
                    status.report_as(SAVING, StatusKind::Info, tr!(status_saving), None);
                }
            }
            PresetMessage::Stored(outcome) => return (self.settle(outcome, status), None),
        }

        (Task::none(), None)
    }

    /// Select `preset_ref` and load it over `rig`, unless it is already selected or not listed.
    fn pick(
        &mut self,
        preset_ref: PresetRef,
        status: &mut StatusSlot,
        rig: &Preset,
    ) -> Task<Message> {
        if self.selected.as_ref() == Some(&preset_ref) {
            return Task::none();
        }
        let Some(preset) = self.entry(&preset_ref).map(|(p, _)| p.clone()) else {
            return Task::none();
        };
        debug!("Loaded preset: {}", preset_ref.name);
        self.select(Some(preset_ref));
        self.forget_gone(status);
        status.withdraw(IR_STILL_OFF);
        if leaves_ir_off(&preset, rig) {
            let turn_on = StatusAction::new(tr!(action_turn_on), Message::IrBypassed(false));
            let line = tr!(status_ir_still_off);
            status.report_for_preset(IR_STILL_OFF, StatusKind::Info, line, Some(turn_on));
        }
        self.send_load(preset_load_messages(preset))
    }

    /// The bar's own messages; Save As opens on a copy of the selected preset's name, and the
    /// delete prompt does not open for a file already gone (TB-15a).
    fn gui(&mut self, msg: PresetGuiMessage, status: &mut StatusSlot) -> Task<Message> {
        match msg {
            PresetGuiMessage::ConfirmOverwrite | PresetGuiMessage::PromptNo => {
                status.withdraw(CHANGED_ELSEWHERE);
            }
            PresetGuiMessage::ShowSave => {
                if let Some(selected) = &self.selected {
                    let name = fill(tr!(preset_copy_name), &[&selected.name]);
                    return self.preset_bar.open_save_with(name);
                }
            }
            PresetGuiMessage::AskDelete(_) if self.share_looks().gone => {
                debug!("Delete prompt refused: the selection cannot be deleted");
                return Task::none();
            }
            _ => {}
        }
        self.preset_bar.handle(msg)
    }

    /// The selection is a preset the shared list no longer has (TB-15a).
    fn selection_gone(&self) -> bool {
        matches!(self.store, Store::Shared(_))
            && self
                .selected
                .as_ref()
                .is_some_and(|r| self.entry(r).is_none())
    }

    /// Warn once that the selected file went (TB-15a); the rig and the selection stay.
    fn warn_if_gone(&mut self, status: &mut StatusSlot) {
        if !self.selection_gone() {
            self.gone_shown = None;
            self.forget_gone(status);
            return;
        }
        if self.gone_warned == self.selected {
            return;
        }
        if let Some(selected) = &self.selected {
            let words = if self.gone_shown.as_ref() == Some(selected) {
                tr!(status_gone_from_folder)
            } else {
                tr!(status_deleted_elsewhere)
            };
            let text = fill(words, &[&selected.name]);
            status.report_as(DELETED_ELSEWHERE, StatusKind::Warning, text, None);
        }
        self.gone_warned.clone_from(&self.selected);
    }

    /// The vanished preset is no longer selected: its warning goes with its look (TB-15a).
    fn forget_gone(&mut self, status: &mut StatusSlot) {
        if self.gone_warned.take().is_some() {
            status.withdraw(DELETED_ELSEWHERE);
        }
    }

    /// `forget_gone` for a selection moved without a status slot (`load_preset_by_name`).
    fn settle_gone(&mut self, status: &mut StatusSlot) {
        if self.gone_warned.is_some() && self.gone_warned != self.selected {
            self.forget_gone(status);
        }
    }

    const fn writing(&self) -> bool {
        matches!(&self.store, Store::Shared(s) if s.writing.is_some())
    }

    /// Whether the app should send `Poll` every 2 s: the shared library, while its worker runs.
    pub const fn polls(&self) -> bool {
        matches!(&self.store, Store::Shared(s) if !s.stopped)
    }

    fn save(&mut self, preset: Preset, mode: SaveMode) -> (Task<Message>, Option<StoreFuture>) {
        let from = self.selected.clone();
        // M1: Update checks the file against the bytes this window loaded or last saved.
        let bytes = self.baseline.as_ref().and_then(|b| b.bytes);
        match &mut self.store {
            Store::Local(_) => {
                debug!("Save ignored: this preset list is read-only");
                (Task::none(), None)
            }
            Store::Shared(shared) => {
                let seq = shared.take_seq();
                shared.writing = Some(seq);
                let bytes = bytes.filter(|_| mode == SaveMode::Update);
                let reply = shared.io.save(preset.clone(), mode, bytes);
                let op = StoreOp::Save {
                    preset: Box::new(preset),
                    mode,
                    from,
                };
                (Task::none(), Some(stored(seq, op, reply, Some)))
            }
        }
    }

    /// Deletes `name`; if it was selected, the selection moves to the next preset, the
    /// previous one if it was the last, or none (TB-15).
    fn delete(&mut self, name: &str) -> (Task<Message>, Option<StoreFuture>) {
        let target = self
            .selected
            .clone()
            .filter(|r| r.name == name)
            .or_else(|| self.resolve_name(name))
            .unwrap_or_else(|| PresetRef::user(name));
        // TB-15a: a file already gone has nothing to delete.
        if self.selected.as_ref() == Some(&target) && self.selection_gone() {
            debug!("Delete ignored: {name} cannot be deleted");
            return (Task::none(), None);
        }
        let next = self.after_delete(&target);
        match &mut self.store {
            Store::Local(_) => {
                debug!("Delete ignored: this preset list is read-only");
                (Task::none(), None)
            }
            Store::Shared(shared) => {
                let seq = shared.take_seq();
                shared.writing = Some(seq);
                let reply = shared.io.delete(target.clone());
                let op = StoreOp::Delete { target, next };
                (Task::none(), Some(stored(seq, op, reply, |()| None)))
            }
        }
    }

    /// TB-15: where the selection goes if `target`, selected, is deleted.
    fn after_delete(&self, target: &PresetRef) -> Option<PresetRef> {
        if self.selected.as_ref() != Some(target) {
            return None;
        }
        let refs = &self.refs;
        match refs.iter().position(|r| r == target) {
            Some(at) => refs
                .get(at + 1)
                .or_else(|| at.checked_sub(1).map(|i| &refs[i])),
            None => refs.first(),
        }
        .cloned()
    }

    /// Ask the worker whether the folder changed; skipped while a poll or a write is out.
    fn poll(&mut self) -> Option<StoreFuture> {
        let Store::Shared(shared) = &mut self.store else {
            return None;
        };
        if shared.polling || shared.writing.is_some() || shared.stopped {
            return None;
        }
        shared.polling = true;
        let seq = shared.take_seq();
        let reply = shared.io.poll();
        Some(Box::pin(async move {
            let (list, result) = match reply.await {
                Ok(Polled::Unchanged) => (None, Ok(None)),
                Ok(Polled::Changed(list)) => (Some(list), Ok(None)),
                Ok(Polled::Failed(e)) => (None, Err(e.into())),
                Err(IoError::WorkerGone) => (None, Err(StoreFailure::WorkerGone)),
            };
            PresetMessage::Stored(StoreOutcome {
                seq,
                op: StoreOp::Poll,
                list,
                result,
            })
        }))
    }

    /// Take a reply back: adopt its list if it is newer than ours, then finish the request.
    fn settle(&mut self, outcome: StoreOutcome, status: &mut StatusSlot) -> Task<Message> {
        let StoreOutcome {
            seq,
            op,
            list,
            result,
        } = outcome;
        if let Store::Shared(shared) = &mut self.store {
            if matches!(op, StoreOp::Poll) {
                shared.polling = false;
            } else if shared.writing == Some(seq) {
                shared.writing = None;
            }
            if result == Err(StoreFailure::WorkerGone) {
                shared.stopped = true;
            }
            // A failed write still brings the list its pre-write rescan read; a later poll
            // would see no change and never deliver it.
            if let Some(list) = list.filter(|_| seq > shared.list_seq) {
                shared.list = list;
                shared.list_seq = seq;
                self.refresh_list();
                self.follow_selection();
            }
        }
        if !matches!(op, StoreOp::Poll) {
            status.withdraw(SAVING);
        }
        let task = match op {
            StoreOp::Save { preset, from, .. } => {
                self.settle_save(*preset, from.as_ref(), result, status);
                Task::none()
            }
            StoreOp::Delete { target, next } => self.settle_delete(&target, next, result, status),
            StoreOp::Poll => {
                if let Err(failure) = result {
                    report_failure(status, &failure, Doing::Polling);
                }
                Task::none()
            }
        };
        self.warn_if_gone(status);
        task
    }

    /// A save's result: the written preset becomes the selection and the baseline, unless the
    /// selection moved while it was out. On failure nothing moves (SS-8).
    fn settle_save(
        &mut self,
        preset: Preset,
        from: Option<&PresetRef>,
        result: Result<Option<Baseline>, StoreFailure>,
        status: &mut StatusSlot,
    ) {
        let name = preset.name.clone();
        match result {
            Ok(bytes) => {
                debug!("Saved preset: {name}");
                if self.selected.as_ref() == from {
                    self.selected = Some(PresetRef::user(name.clone()));
                    self.baseline = Some(EditBaseline::new(preset, false, bytes));
                }
                self.preset_bar.show_save_input(false);
                status.report(StatusKind::Success, fill(tr!(status_saved), &[&name]), None);
            }
            // Another instance saved this name, or changed the file, since we loaded:
            // ask, and Yes sends `SaveConfirmed`.
            Err(StoreFailure::NameTaken | StoreFailure::ChangedElsewhere) => {
                let changed = matches!(result, Err(StoreFailure::ChangedElsewhere));
                debug!("Preset {name} changed on disk; asking before overwriting");
                self.preset_bar.show_overwrite_confirmation(name.clone());
                let line = if changed {
                    tr!(status_changed_elsewhere)
                } else {
                    tr!(status_name_taken)
                };
                status.report_as(
                    CHANGED_ELSEWHERE,
                    StatusKind::Warning,
                    fill(line, &[&name]),
                    None,
                );
            }
            Err(failure) => {
                error!("Failed to save preset {name}: {failure:?}");
                report_failure(status, &failure, Doing::Saving(&name));
            }
        }
    }

    fn settle_delete(
        &mut self,
        target: &PresetRef,
        next: Option<PresetRef>,
        result: Result<Option<Baseline>, StoreFailure>,
        status: &mut StatusSlot,
    ) -> Task<Message> {
        let name = target.name.as_str();
        if let Err(failure) = result {
            report_failure(status, &failure, Doing::Deleting(name));
            return Task::none();
        }
        status.report(
            StatusKind::Success,
            fill(tr!(status_deleted), &[name]),
            None,
        );
        if self.selected.as_ref() != Some(target) {
            return Task::none();
        }
        // A `next` deleted meanwhile elsewhere falls back to the top of the list.
        let next = next
            .filter(|r| self.entry(r).is_some())
            .or_else(|| self.refs.first().cloned());
        self.select(next);
        match self.get_selected_preset() {
            Some(preset) => self.send_load(preset_load_messages(preset)),
            None => Task::done(Message::SetStages(Vec::new())),
        }
    }

    /// The bar; `steps` are the history's, which the app holds.
    pub fn view(&self, manages_presets: bool, steps: StepNames) -> Element<'static, Message> {
        let (prev, next) = self.neighbours();
        self.preset_bar.view(BarModel {
            presets: self.refs.clone(),
            selected: self.selected.clone(),
            prev,
            next,
            by_ref: matches!(self.store, Store::Shared(_)),
            manages_presets,
            looks: self.share_looks(),
            edited: self.edited,
            steps,
        })
    }

    /// The presets `‹` and `›` select, in display order, without wrapping (TB-4). A selection
    /// no longer listed has the presets either side of where it sorted (TB-15a).
    pub fn neighbours(&self) -> (Option<PresetRef>, Option<PresetRef>) {
        let Some(selected) = self.selected.as_ref() else {
            return (None, None);
        };
        let list = &self.refs;
        let (before, after) = list.iter().position(|r| r == selected).map_or_else(
            || {
                let at = list.partition_point(|r| order_key(r) < order_key(selected));
                (at, at)
            },
            |at| (at, at + 1),
        );
        let prev = before.checked_sub(1).map(|i| list[i].clone());
        (prev, list.get(after).cloned())
    }

    /// Force the PS-SHARE looks (a save in flight, deleted elsewhere) for a scene.
    pub const fn set_share_looks(&mut self, looks: ShareLooks) {
        self.looks = looks;
    }

    /// The looks the bar draws: a write in flight (TB-5a), a vanished selection (TB-15a),
    /// each or'd with the ones a scene forces.
    pub fn share_looks(&self) -> ShareLooks {
        ShareLooks {
            busy: self.looks.busy || self.writing(),
            gone: self.looks.gone || self.selection_gone(),
        }
    }

    /// A save or delete is on its way to disk: the app runs the 1 s `BusyTick` (TB-5a).
    pub const fn is_saving(&self) -> bool {
        self.writing()
    }

    /// The name typed in the Save As field.
    pub fn save_name(&self) -> &str {
        self.preset_bar.new_preset_name()
    }

    pub fn get_selected_preset(&self) -> Option<Preset> {
        self.selected
            .as_ref()
            .and_then(|r| self.entry(r))
            .map(|(p, _)| p.clone())
    }

    /// The selected preset's identity.
    pub const fn selected_ref(&self) -> Option<&PresetRef> {
        self.selected.as_ref()
    }

    /// The listed names in display order, a name listed twice once.
    pub fn get_available_presets(&self) -> &[String] {
        &self.names
    }

    /// The preset the handler currently considers selected.
    ///
    /// Only moves when a select or save actually succeeded, so callers can use
    /// it to decide whether a `Save` did any work or merely raised the
    /// overwrite prompt.
    pub fn selected_preset_name(&self) -> Option<&str> {
        self.selected.as_ref().map(|r| r.name.as_str())
    }

    /// Whether a prompt is on screen: the overwrite or, since TB-15, the delete prompt.
    pub const fn is_prompt_visible(&self) -> bool {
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

    /// The selection's position in display order.
    pub fn selected_preset_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.refs.iter().position(|r| r == selected)
    }

    /// The preset a bare name resolves to, a user preset first.
    pub fn get_preset_by_name(&self, name: &str) -> Option<&Preset> {
        let preset_ref = self.resolve_name(name)?;
        self.entry(&preset_ref).map(|(p, _)| p)
    }

    /// Show `preset_ref` selected without loading it (the plugin's restored or host-picked
    /// preset): via C5, else unlisted and shown gone. A no-op when that preset already shows.
    pub fn show_selected(&mut self, preset_ref: &PresetRef) {
        let target = self
            .resolve_ref(preset_ref)
            .unwrap_or_else(|| preset_ref.clone());
        if self.selected.as_ref() == Some(&target) {
            return;
        }
        self.select(Some(target));
        self.load_pending = 0;
        // C2: its warning, at the next settle, says the project's settings play.
        self.gone_shown = self.selected.clone().filter(|_| self.selection_gone());
    }

    /// Select `name` (a user preset first), its stored state the new baseline; the caller
    /// loads the rig. A vanished selection's warning goes when the update ends (`settle_gone`).
    pub fn load_preset_by_name(&mut self, name: &str) {
        if let Some(preset_ref) = self.resolve_name(name) {
            self.select(Some(preset_ref));
            debug!("Loaded preset: {name}");
        }
    }
}

/// One A-Z list; of two presets with one name, the user's comes first.
fn display_order(list: &PresetList) -> Vec<PresetRef> {
    let mut refs: Vec<PresetRef> = list
        .entries()
        .iter()
        .map(|e| e.preset_ref.clone())
        .collect();
    refs.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
    refs
}

fn order_key(preset_ref: &PresetRef) -> (&str, bool) {
    (&preset_ref.name, preset_ref.source == Source::Factory)
}

/// `reply` as the `Stored` message it resolves to; `written` keeps a save's baseline.
fn stored<T: Send + 'static>(
    seq: u64,
    op: StoreOp,
    reply: impl Future<Output = Result<Reply<T>, IoError>> + Send + 'static,
    written: fn(T) -> Option<Baseline>,
) -> StoreFuture {
    Box::pin(async move {
        let (list, result) = match reply.await {
            Ok(Reply { list, result }) => {
                (Some(list), result.map(written).map_err(StoreFailure::from))
            }
            Err(IoError::WorkerGone) => (None, Err(StoreFailure::WorkerGone)),
        };
        PresetMessage::Stored(StoreOutcome {
            seq,
            op,
            list,
            result,
        })
    })
}

/// One status line per failure (§7); `NameTaken` / `ChangedElsewhere` raise the prompt instead.
fn report_failure(status: &mut StatusSlot, failure: &StoreFailure, doing: Doing<'_>) {
    let (kind, text) = match (failure, doing) {
        (StoreFailure::WorkerGone, _) => {
            (StatusKind::Error, tr!(status_preset_io_stopped).to_owned())
        }
        (StoreFailure::ReadOnly, Doing::Saving(name) | Doing::Deleting(name)) => {
            (StatusKind::Warning, fill(tr!(status_read_only), &[name]))
        }
        // A scan that failed before a write is that write's reason.
        (StoreFailure::Scan(reason), Doing::Polling) => (
            StatusKind::Error,
            fill(tr!(status_folder_unreadable), &[reason]),
        ),
        (StoreFailure::Write(reason) | StoreFailure::Scan(reason), Doing::Saving(name)) => (
            StatusKind::Error,
            fill(tr!(status_save_failed), &[name, reason]),
        ),
        (StoreFailure::Delete(reason) | StoreFailure::Scan(reason), Doing::Deleting(name)) => (
            StatusKind::Error,
            fill(tr!(status_delete_failed), &[name, reason]),
        ),
        (other, _) => {
            debug!("Preset store failure with no line of its own: {other:?}");
            return;
        }
    };
    status.report(kind, text, None);
}

/// Start-up's preset lines (SS-2).
///
/// `Imported <n> presets from <folders>`, then a warning for files the import could not read
/// (named in the log), then a folder that could not be set up; each outranks the last (SS-3).
pub fn report_preset_setup(
    status: &mut StatusSlot,
    migration: &MigrationReport,
    seed_failure: Option<&str>,
) {
    if !migration.imported.is_empty() {
        let folders: Vec<String> = migration
            .sources_read
            .iter()
            .map(|dir| dir.display().to_string())
            .collect();
        let count = migration.imported.len().to_string();
        let line = fill(tr!(status_imported), &[&count, &folders.join(", ")]);
        status.report(StatusKind::Info, line, None);
    }
    for file in &migration.unreadable {
        warn!("Could not import {}: unreadable", file.display());
    }
    for (file, why) in &migration.failed {
        warn!("Could not import {}: {why}", file.display());
    }
    let unread = migration.unreadable.len() + migration.failed.len();
    if unread > 0 {
        let line = fill(tr!(status_unreadable), &[&unread.to_string()]);
        status.report(StatusKind::Warning, line, None);
    }
    if let Some(why) = seed_failure {
        error!("Could not set up the preset folder: {why}");
        let line = fill(tr!(status_seed_failed), &[why]);
        status.report(StatusKind::Error, line, None);
    }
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
        self.preset_handler.settle_gone(&mut self.status);
        // PR-3: `Turn On`, ⏻ or the host's `IR Bypass` turned it on; the line is no longer true.
        if !self.ir_cabinet_control.is_bypassed() {
            self.status.withdraw(IR_STILL_OFF);
        }
    }
}

/// `future` resolved on a helper thread, bounded so a hung worker fails the test.
#[cfg(test)]
pub(crate) fn wait_store(future: StoreFuture) -> PresetMessage {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(iced::futures::executor::block_on(future));
    });
    rx.recv_timeout(std::time::Duration::from_secs(10))
        .expect("the store reply did not arrive")
}

#[cfg(test)]
impl<B: ParamBackend> SharedApp<B> {
    /// `message` as `update` handles it, with its store request awaited and the reply sent
    /// through `update` too (tests have no runtime to run `Task::perform`).
    pub(crate) fn update_preset_and_wait(&mut self, message: PresetMessage) {
        let rig = self.rig_preset();
        let (_, store) = self.preset_handler.step(message, &mut self.status, rig);
        self.refresh_edited();
        if let Some(future) = store {
            let _ = self.update(Message::Preset(wait_store(future)));
        }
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

/// PR-3: loading `preset` over `rig` leaves an off IR off although the preset names one.
fn leaves_ir_off(preset: &Preset, rig: &Preset) -> bool {
    preset.ir_enabled.is_none()
        && rig.ir_enabled == Some(false)
        && preset.ir_name.as_deref().is_some_and(|n| !n.is_empty())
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

    fn shipped(name: &str) -> Preset {
        rustortion_core::preset::load_factory_presets()
            .unwrap()
            .into_iter()
            .find(|p| p.name == name)
            .unwrap()
    }

    /// DEF-1: NAM Starter turns the cab off and picks none; every other shipped preset turns
    /// it back on (Bitey after NAM Starter), Crunch included, though it names no IR.
    #[test]
    fn shipped_presets_set_the_ir_switch() {
        let nam = shipped("NAM Starter");
        assert_eq!(bypass_messages(nam.clone()), [true]);
        assert!(!selects_ir(nam));
        for name in [
            "Bitey",
            "Clean",
            "Clean Eb",
            "Clean Overdrive",
            "Crunch",
            "Djent",
            "Djent Eb",
            "Funky Bass",
            "High Gain",
            "Petrucci",
            "Sabbath",
        ] {
            assert_eq!(bypass_messages(shipped(name)), [false], "{name}");
        }
        assert!(
            !selects_ir(shipped("Crunch")),
            "Crunch keeps the cab it finds"
        );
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

    /// `message` through the handler with `status` as the slot, a store request awaited and its
    /// reply fed back; the messages the tasks send.
    fn send(
        handler: &mut PresetHandler,
        status: &mut StatusSlot,
        message: PresetMessage,
        ir_bypassed: bool,
    ) -> usize {
        let live = rig_snapshot(
            "",
            Vec::new(),
            Some("cab.wav".to_owned()),
            1.0,
            ir_bypassed,
            0,
            InputFilterConfig::default(),
        );
        drive(handler, status, message, &live)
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
        on_disk(dir)
    }

    /// The shared library over `dir` with every shipped name recorded as seeded, so only the
    /// folder's own files are listed; the first selected.
    fn on_disk(dir: &ScratchDir) -> PresetHandler {
        use rustortion_core::preset::load_factory_presets;
        use rustortion_core::preset::seed::SEED_RECORD;
        std::fs::create_dir_all(&dir.0).unwrap();
        let names: Vec<String> = load_factory_presets()
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        let record = serde_json::json!({ "version": 1, "names": names });
        std::fs::write(dir.0.join(SEED_RECORD), record.to_string()).unwrap();
        let library = PresetLibrary::open(&dir.0).unwrap();
        let list = library.list();
        PresetHandler::shared(PresetIo::spawn(library), list, None)
    }

    fn select(handler: &mut PresetHandler, name: &str) {
        save(handler, PresetMessage::Select(name.to_owned()), false);
    }

    /// The shown line's text and its action word with the message it sends.
    fn line_and_action(status: &StatusSlot) -> Option<(String, Option<(String, Message)>)> {
        use crate::components::status_slot::{BarState, Shown};
        match status.shown(BarState::default())? {
            Shown::Line { text, action, .. } => Some((
                text.to_owned(),
                action.map(|a| (a.label.to_string(), a.message.clone())),
            )),
            Shown::Hint(_) => None,
        }
    }

    /// RL-4 PR-3: picking `b` with the IR off (`ir_bypassed`) beforehand; the line shown.
    fn pick_b(b: Preset, ir_bypassed: bool) -> Option<(String, Option<(String, Message)>)> {
        let mut handler = PresetHandler::new_from_presets(vec![a(), b]);
        let mut status = StatusSlot::default();
        let pick = PresetMessage::Select("B".to_owned());
        send(&mut handler, &mut status, pick, ir_bypassed);
        assert_eq!(handler.selected_preset_name(), Some("B"));
        line_and_action(&status)
    }

    /// The first in the list, so selected at the start.
    fn a() -> Preset {
        Preset {
            name: "A".to_owned(),
            ..preset(None, None)
        }
    }

    fn b(ir_name: Option<&str>, ir_enabled: Option<bool>) -> Preset {
        Preset {
            name: "B".to_owned(),
            ..preset(ir_name, ir_enabled)
        }
    }

    /// PR-3: the switch unset, the IR off and an IR named: the line, with `Turn On`.
    #[test]
    fn a_preset_that_leaves_the_ir_off_says_so_with_turn_on() {
        let (text, action) = pick_b(b(Some("cab.wav"), None), true).expect("the line");
        assert_eq!(text, "Cabinet IR is still off: not set by this preset.");
        let (label, message) = action.expect("an action");
        assert_eq!(label, "Turn On");
        assert!(matches!(message, Message::IrBypassed(false)), "{message:?}");
    }

    /// PR-3: no line when the IR is on after the load, the preset stores the switch, or it
    /// names no IR.
    #[test]
    fn no_ir_line_unless_the_switch_is_unset_the_ir_off_and_an_ir_named() {
        let cases = [
            ("IR on", b(Some("cab.wav"), None), false),
            ("stores on", b(Some("cab.wav"), Some(true)), true),
            ("stores off", b(Some("cab.wav"), Some(false)), true),
            ("names no IR", b(None, None), true),
            ("names an empty IR", b(Some(""), None), true),
        ];
        for (case, preset, ir_bypassed) in cases {
            assert!(pick_b(preset, ir_bypassed).is_none(), "{case}");
        }
    }

    /// PR-6: the host's preset change goes through `show_selected`, which says nothing.
    #[test]
    fn showing_a_host_picked_preset_says_nothing_about_the_ir() {
        let mut handler = PresetHandler::new_from_presets(vec![a(), b(Some("cab.wav"), None)]);
        handler.show_selected(&PresetRef::user("B"));
        assert_eq!(handler.selected_preset_name(), Some("B"));
        let mut status = StatusSlot::default();
        send(&mut handler, &mut status, PresetMessage::Poll, true);
        assert!(line_and_action(&status).is_none());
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
        let some = |s: &str| Some(PresetRef::user(s));
        assert_eq!(handler.neighbours(), (None, some("B")), "first: ‹ off");

        let (_, next) = handler.neighbours();
        select(&mut handler, &next.unwrap().name);
        assert_eq!(handler.selected_preset_name(), Some("B"));
        assert_eq!(handler.neighbours(), (some("A"), some("C")));

        let (_, next) = handler.neighbours();
        select(&mut handler, &next.unwrap().name);
        assert_eq!(handler.neighbours(), (some("B"), None), "last: › off");

        let (prev, _) = handler.neighbours();
        select(&mut handler, &prev.unwrap().name);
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
        handler.selected = Some(PresetRef::user("B"));
        assert_eq!(
            handler.neighbours(),
            (Some(PresetRef::user("A")), Some(PresetRef::user("C")))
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

        let no = PresetMessage::Gui(PresetGuiMessage::PromptNo);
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
        assert_eq!(files_named(&dir, "B"), 1, "asking deletes nothing on disk");

        // Yes sends `Delete`, which the app routes back here.
        let yes = PresetMessage::Gui(PresetGuiMessage::ConfirmOverwrite);
        assert_eq!(send(&mut handler, &mut status, yes, false), 1);
        assert!(!handler.is_prompt_visible());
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
    /// (A file already gone counts as deleted, so the failure is a folder it cannot leave.)
    #[cfg(unix)]
    #[test]
    fn a_failed_delete_reports_the_reason_and_keeps_the_selection() {
        use std::os::unix::fs::PermissionsExt;
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("delete-fails");
        let mut handler = handler_with(&dir, &["A", "B"]);
        let _guard = RestorePerms(&dir.0);
        std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o500)).unwrap();
        if std::fs::write(dir.0.join("probe.txt"), "x").is_ok() {
            eprintln!("skipped: mode 500 does not block this user (root?)");
            return;
        }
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
        let reason = std::io::Error::from_raw_os_error(13).to_string();
        assert_eq!(
            shown(&status),
            Some((StatusKind::Error, format!("Could not delete 'A': {reason}")))
        );
    }

    #[test]
    fn a_save_says_saved() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("saved");
        let mut handler = on_disk(&dir);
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

    /// A-2: Update on a file changed elsewhere raises the prompt and a warning saying why,
    /// which goes once the prompt is answered.
    #[test]
    fn changed_elsewhere_warns_until_the_prompt_is_answered() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("changed-warning");
        let mut handler = on_disk(&dir);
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
        let no = PresetMessage::Gui(PresetGuiMessage::PromptNo);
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

    /// `message` through the handler with `rig` as the live rig (as `handle` snapshots it);
    /// the messages the tasks send.
    fn send_rig(
        handler: &mut PresetHandler,
        status: &mut StatusSlot,
        message: PresetMessage,
        rig: &Preset,
    ) -> usize {
        let live = rig_snapshot(
            "",
            rig.stages.clone(),
            rig.ir_name.clone(),
            rig.ir_gain,
            rig.ir_enabled == Some(false),
            rig.pitch_shift_semitones,
            rig.input_filters,
        );
        drive(handler, status, message, &live)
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
        let mut handler = on_disk(&dir);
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
        let mut handler = on_disk(&dir);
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
        assert!(!handler.is_prompt_visible(), "it never wrote");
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
        let mut handler = on_disk(&dir);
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
        assert!(handler.is_prompt_visible());
        assert_eq!(
            handler
                .get_preset_by_name("Rig")
                .unwrap()
                .pitch_shift_semitones,
            9,
            "the rescan read the disk"
        );
        let no = PresetMessage::Gui(PresetGuiMessage::PromptNo);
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
        let mut handler = on_disk(&dir);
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
        let mut handler = on_disk(&dir);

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
        let mut handler = on_disk(&dir);

        type_name(&mut handler, "Rig");
        save(&mut handler, PresetMessage::Save("Rig".to_owned()), false);
        assert_eq!(stored_ir_enabled(&dir, "Rig"), Some(true));
        assert!(!handler.is_save_input_visible(), "a save closes the field");
        assert_eq!(handler.selected_preset_name(), Some("Rig"));

        type_name(&mut handler, "Rig");
        save(&mut handler, PresetMessage::Save("Rig".to_owned()), true);
        assert!(handler.is_prompt_visible());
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
        let mut handler = on_disk(&dir);

        let mut other = Manager::new(&dir.0).unwrap();
        other
            .save_preset(&rig_with_ir(false), SaveMode::New)
            .unwrap();

        type_name(&mut handler, "Rig");
        save(&mut handler, PresetMessage::Save("Rig".to_owned()), false);

        assert!(handler.is_prompt_visible());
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
        let mut handler = on_disk(&dir);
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
        assert!(handler.is_prompt_visible());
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

    // -- The shared library behind the I/O worker (PS-4a) ---------------------------------

    use crate::handlers::preset_io::PresetIo;
    use rustortion_core::preset::PresetLibrary;

    /// The factory presets A-Z (the manifest's names, name-sorted as the plugin lists them).
    const FACTORY_A_Z: [&str; 12] = [
        "Bitey",
        "Clean",
        "Clean Eb",
        "Clean Overdrive",
        "Crunch",
        "Djent",
        "Djent Eb",
        "Funky Bass",
        "High Gain",
        "NAM Starter",
        "Petrucci",
        "Sabbath",
    ];

    fn wait(future: StoreFuture) -> PresetMessage {
        wait_store(future)
    }

    /// `message` with `rig` live; a store request is awaited and its reply fed back (a reply
    /// sends none). The messages the tasks send.
    fn drive(
        handler: &mut PresetHandler,
        status: &mut StatusSlot,
        message: PresetMessage,
        rig: &Preset,
    ) -> usize {
        let (task, store) = handler.step(message, status, rig.clone());
        let mut sent = task.units();
        if let Some(future) = store {
            let (task, store) = handler.step(wait(future), status, rig.clone());
            assert!(store.is_none(), "a reply sent another request");
            sent += task.units();
        }
        sent
    }

    /// A user preset file written behind the handler's back, as another window would.
    fn write_user(dir: &ScratchDir, name: &str, pitch: i32) {
        let preset = Preset {
            name: name.to_owned(),
            ..rig(pitch)
        };
        std::fs::create_dir_all(&dir.0).unwrap();
        let json = serde_json::to_string_pretty(&preset).unwrap();
        std::fs::write(dir.0.join(format!("{name}.json")), json).unwrap();
    }

    /// A shared handler over `dir` with the user presets `user` (name, pitch).
    fn shared_with(
        dir: &ScratchDir,
        user: &[(&str, i32)],
        selected: Option<PresetRef>,
    ) -> PresetHandler {
        for (name, pitch) in user {
            write_user(dir, name, *pitch);
        }
        let library = PresetLibrary::open(&dir.0).unwrap();
        let list = library.list();
        PresetHandler::shared(PresetIo::spawn(library), list, selected)
    }

    fn poll_outcome(seq: u64, list: Option<Arc<PresetList>>) -> PresetMessage {
        PresetMessage::Stored(StoreOutcome {
            seq,
            op: StoreOp::Poll,
            list,
            result: Ok(None),
        })
    }

    fn failed_poll(seq: u64, failure: StoreFailure) -> PresetMessage {
        PresetMessage::Stored(StoreOutcome {
            seq,
            op: StoreOp::Poll,
            list: None,
            result: Err(failure),
        })
    }

    /// One A-Z list, shipped and the player's together; the first is selected. Unseeded, so
    /// the shipped names not on disk are the fallback, and a user file takes its name from
    /// the fallback entry (PS-SEED C1).
    #[test]
    fn list_order_is_one_a_to_z_list() {
        let dir = ScratchDir::new("shared-order");
        let handler = shared_with(&dir, &[("Zed", 0), ("Crunch", 0), ("Alpha", 0)], None);
        let fallback = FACTORY_A_Z.into_iter().filter(|n| *n != "Crunch");
        let mut expected: Vec<PresetRef> = fallback.map(PresetRef::factory).collect();
        expected.extend(["Alpha", "Crunch", "Zed"].map(PresetRef::user));
        expected.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(expected[0], PresetRef::user("Alpha"));
        assert_eq!(expected.last(), Some(&PresetRef::user("Zed")));
        assert!(!expected.contains(&PresetRef::factory("Crunch")));
        assert_eq!(handler.refs, expected);
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Alpha")));
        let crunch = handler.get_available_presets().iter();
        assert_eq!(crunch.filter(|n| *n == "Crunch").count(), 1, "names once");
        assert!(handler.polls());
        assert!(!PresetHandler::new_from_presets(Vec::new()).polls());
    }

    /// Hotkeys and MIDI send a bare name: the user preset wins, else a fallback entry.
    #[test]
    fn hotkey_name_resolves_user_first() {
        let dir = ScratchDir::new("shared-resolve");
        let start = Some(PresetRef::factory("Bitey"));
        let mut handler = shared_with(&dir, &[("Crunch", -3)], start);
        let mut status = StatusSlot::default();

        let select = PresetMessage::Select("Crunch".into());
        assert!(
            drive(&mut handler, &mut status, select, &rig(0)) > 0,
            "loaded"
        );
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Crunch")));
        let pitch = |p: Option<&Preset>| p.unwrap().pitch_shift_semitones;
        assert_eq!(pitch(handler.get_selected_preset().as_ref()), -3);
        assert_eq!(pitch(handler.get_preset_by_name("Crunch")), -3);

        let select = PresetMessage::Select("Clean".into());
        drive(&mut handler, &mut status, select, &rig(0));
        assert_eq!(handler.selected_ref(), Some(&PresetRef::factory("Clean")));
    }

    /// TB-5a: while a write is out, every other write and the poll send nothing; the reply
    /// frees them.
    #[test]
    fn save_group_disabled_while_in_flight() {
        let dir = ScratchDir::new("shared-busy");
        let mut handler = shared_with(&dir, &[("A", 1)], None);
        let mut status = StatusSlot::default();

        let save = PresetMessage::Save("Rig".into());
        let (_, first) = handler.step(save, &mut status, rig(4));
        let first = first.expect("the save was sent");
        assert!(handler.share_looks().busy);
        for message in [
            PresetMessage::Save("Other".into()),
            PresetMessage::SaveConfirmed("A".into()),
            PresetMessage::Update,
            PresetMessage::Delete("A".into()),
            PresetMessage::Poll,
        ] {
            let (task, store) = handler.step(message.clone(), &mut status, rig(5));
            assert!(store.is_none(), "{message:?} was sent");
            assert_eq!(task.units(), 0, "{message:?}");
        }

        let (_, store) = handler.step(wait(first), &mut status, rig(4));
        assert!(store.is_none());
        assert!(!handler.share_looks().busy);
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Rig")));
        assert!(
            handler.get_preset_by_name("Other").is_none(),
            "nothing else written"
        );
        assert_eq!(stored(&dir, "A").pitch_shift_semitones, 1);
        let (_, poll) = handler.step(PresetMessage::Poll, &mut status, rig(4));
        assert!(poll.is_some(), "polls resume");
    }

    /// Restores a folder's permissions on drop, so a failed assert cannot strand it.
    #[cfg(unix)]
    struct RestorePerms<'a>(&'a std::path::Path);

    #[cfg(unix)]
    impl Drop for RestorePerms<'_> {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o755));
        }
    }

    /// SS-8 over the worker: a failed save is an error line with the system's reason; the
    /// selection, the baseline, the list and the open name field stay.
    #[cfg(unix)]
    #[test]
    fn failed_save_keeps_selection_and_reports() {
        use std::os::unix::fs::PermissionsExt;
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-save-fails");
        let mut handler = shared_with(&dir, &[("A", 1)], None);
        let refs = handler.refs.clone();
        type_name(&mut handler, "Rig");

        let _guard = RestorePerms(&dir.0);
        std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o500)).unwrap();
        if std::fs::write(dir.0.join("probe.txt"), "x").is_ok() {
            eprintln!("skipped: mode 500 does not block this user (root?)");
            return;
        }
        let mut status = StatusSlot::default();
        let save = PresetMessage::Save("Rig".into());
        drive(&mut handler, &mut status, save, &rig(4));

        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("A")));
        assert_eq!(handler.refs, refs);
        assert!(handler.is_save_input_visible(), "the field stays open");
        assert!(!handler.is_edited(&rig(1)), "the baseline stays");
        assert!(handler.is_edited(&rig(4)));
        assert!(!handler.share_looks().busy);
        let reason = std::io::Error::from_raw_os_error(13).to_string();
        assert_eq!(
            shown(&status),
            Some((StatusKind::Error, format!("Could not save 'Rig': {reason}")))
        );
    }

    /// A rescan keeps the selection by ref: its row moves and nothing is loaded.
    #[test]
    fn rescan_keeps_selection_by_ref() {
        let dir = ScratchDir::new("shared-rescan");
        let mut handler = shared_with(&dir, &[("Mine", 1)], Some(PresetRef::user("Mine")));
        let mut status = StatusSlot::default();
        let at = handler.selected_preset_index().expect("listed");

        write_user(&dir, "Aaa", 2);
        let sent = drive(&mut handler, &mut status, PresetMessage::Poll, &rig(1));
        assert_eq!(sent, 0, "a rescan loads nothing");
        assert_eq!(handler.refs[0], PresetRef::user("Aaa"));
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Mine")));
        assert_eq!(handler.selected_preset_index(), Some(at + 1));
        assert!(!handler.is_edited(&rig(1)));
    }

    /// M1: Update checks the file against the bytes this window loaded, not the last scan, so
    /// an outside rewrite the poll read still raises the prompt.
    #[test]
    fn update_uses_the_loaded_bytes_not_the_last_scan() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-m1");
        let mut handler = shared_with(&dir, &[("Lead", 1)], Some(PresetRef::user("Lead")));
        let mut status = StatusSlot::default();

        write_user(&dir, "Lead", 22);
        drive(&mut handler, &mut status, PresetMessage::Poll, &rig(1));
        let polled = handler.get_selected_preset().unwrap();
        assert_eq!(polled.pitch_shift_semitones, 22, "the poll read it");
        assert!(!handler.is_edited(&rig(1)), "a rescan moves no baseline");

        drive(&mut handler, &mut status, PresetMessage::Update, &rig(5));
        assert_eq!(
            handler.prompt(),
            Some(&Prompt::Overwrite("Lead".to_owned()))
        );
        assert_eq!(
            stored(&dir, "Lead").pitch_shift_semitones,
            22,
            "outside change lost"
        );
        assert_eq!(
            shown(&status),
            Some((
                StatusKind::Warning,
                "'Lead' was changed in another window.".to_owned()
            ))
        );

        let yes = PresetMessage::SaveConfirmed("Lead".into());
        drive(&mut handler, &mut status, yes, &rig(5));
        assert_eq!(stored(&dir, "Lead").pitch_shift_semitones, 5);
        assert!(!handler.is_edited(&rig(5)), "what it wrote is the baseline");
    }

    /// M1: a save's reply carries the written bytes, so the next Update goes straight through.
    #[test]
    fn update_after_save_as_checks_the_bytes_it_wrote() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-written");
        let mut handler = shared_with(&dir, &[], None);
        let mut status = StatusSlot::default();

        let save = PresetMessage::Save("Rig".into());
        drive(&mut handler, &mut status, save, &rig(0));
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Rig")));
        assert!(!handler.is_edited(&rig(0)));

        drive(&mut handler, &mut status, PresetMessage::Update, &rig(3));
        assert!(
            handler.prompt().is_none(),
            "the written bytes were not kept"
        );
        assert_eq!(stored(&dir, "Rig").pitch_shift_semitones, 3);
        assert!(!handler.is_edited(&rig(3)));
        assert_eq!(
            shown(&status),
            Some((StatusKind::Success, "Saved 'Rig'".to_owned()))
        );
    }

    /// PS-SEED: no name is reserved. Saving under a shipped name writes a user preset, which
    /// takes the name over from the fallback entry.
    #[test]
    fn a_shipped_name_saves_as_a_user_preset() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-shipped-name");
        let mut handler = shared_with(&dir, &[], None);
        type_name(&mut handler, "Crunch");
        let mut status = StatusSlot::default();
        let save = PresetMessage::Save("Crunch".into());
        drive(&mut handler, &mut status, save, &rig(3));

        assert_eq!(handler.prompt(), None);
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Crunch")));
        assert!(!handler.refs.contains(&PresetRef::factory("Crunch")));
        assert_eq!(stored(&dir, "Crunch").pitch_shift_semitones, 3);
        assert_eq!(
            shown(&status),
            Some((StatusKind::Success, "Saved 'Crunch'".to_owned()))
        );
    }

    /// M1: a read-only fallback entry cannot be deleted, and says why in the status slot.
    #[test]
    fn deleting_a_fallback_entry_reports_read_only() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-read-only");
        let start = Some(PresetRef::factory("Bitey"));
        let mut handler = shared_with(&dir, &[], start.clone());
        let mut status = StatusSlot::default();
        let delete = PresetMessage::Delete("Bitey".into());
        let sent = drive(&mut handler, &mut status, delete, &rig(0));

        assert_eq!(sent, 0, "nothing loaded");
        assert_eq!(handler.selected_ref(), start.as_ref());
        assert_eq!(
            shown(&status),
            Some((
                StatusKind::Warning,
                "'Bitey' is read-only: the preset folder could not be written.".to_owned()
            ))
        );
    }

    /// TB-15 over the worker: deleting the selected preset loads the next in display order.
    #[test]
    fn shared_delete_selects_the_next_and_loads_it() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-delete");
        // Named to sort after every shipped preset, so they end the one A-Z list.
        let user = [("X", 1), ("Y", 2), ("Z", 3)];
        let mut handler = shared_with(&dir, &user, Some(PresetRef::user("Y")));
        let mut status = StatusSlot::default();

        let delete = PresetMessage::Delete("Y".into());
        let sent = drive(&mut handler, &mut status, delete, &rig(2));
        assert!(sent > 0, "the next one is loaded");
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Z")));
        assert!(!handler.is_edited(&rig(3)));
        assert!(!dir.0.join("Y.json").exists());
        assert_eq!(
            shown(&status),
            Some((StatusKind::Success, "Deleted 'Y'".to_owned()))
        );

        // The last in the list is followed by the one before it.
        let delete = PresetMessage::Delete("Z".into());
        drive(&mut handler, &mut status, delete, &rig(3));
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("X")));
    }

    /// Replies can arrive out of order: a list only replaces one from an earlier request.
    #[test]
    fn stale_reply_does_not_replace_newer_list() {
        let dir = ScratchDir::new("shared-stale");
        let mut library = PresetLibrary::open(&dir.0).unwrap();
        let old = library.list();
        let mine = Preset {
            name: "Mine".into(),
            ..rig(0)
        };
        library.save(&mine, SaveMode::New, None).unwrap();
        let new = library.list();
        let io = PresetIo::spawn(library);
        let mut handler = PresetHandler::shared(io, Arc::clone(&old), None);
        let mut status = StatusSlot::default();
        let mine = PresetRef::user("Mine");

        drive(
            &mut handler,
            &mut status,
            poll_outcome(5, Some(new)),
            &rig(0),
        );
        assert!(handler.refs.contains(&mine));
        let stale = poll_outcome(3, Some(Arc::clone(&old)));
        drive(&mut handler, &mut status, stale, &rig(0));
        assert!(
            handler.refs.contains(&mine),
            "an older list replaced a newer one"
        );
        drive(
            &mut handler,
            &mut status,
            poll_outcome(6, Some(old)),
            &rig(0),
        );
        assert!(!handler.refs.contains(&mine));
    }

    /// §7: an unreadable folder and a dead worker each get their line; polls stop with the
    /// worker.
    #[test]
    fn a_poll_failure_and_a_stopped_worker_each_say_so() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-failures");
        let mut handler = shared_with(&dir, &[], None);
        let mut status = StatusSlot::default();

        let unreadable = failed_poll(1, StoreFailure::Scan("Permission denied".into()));
        drive(&mut handler, &mut status, unreadable, &rig(0));
        assert_eq!(
            shown(&status),
            Some((
                StatusKind::Error,
                "Could not read the preset folder: Permission denied".to_owned()
            ))
        );
        assert!(handler.polls());

        let gone = failed_poll(2, StoreFailure::WorkerGone);
        drive(&mut handler, &mut status, gone, &rig(0));
        assert_eq!(
            shown(&status),
            Some((
                StatusKind::Error,
                "Presets can no longer be saved or deleted. Restart Rustortion.".to_owned()
            ))
        );
        assert!(!handler.polls());
    }

    /// A NameTaken save warns beside the prompt; answering it either way withdraws the line.
    #[test]
    fn name_taken_warns_until_the_prompt_is_answered() {
        crate::i18n::set_language(crate::i18n::Language::English);
        for answer in [
            PresetGuiMessage::PromptNo,
            PresetGuiMessage::ConfirmOverwrite,
        ] {
            let dir = ScratchDir::new("name-taken-warning");
            let mut handler = on_disk(&dir);
            let mut other = Manager::new(&dir.0).unwrap();
            other
                .save_preset(&rig_with_ir(false), SaveMode::New)
                .unwrap();

            let mut status = StatusSlot::default();
            type_name(&mut handler, "Rig");
            send(
                &mut handler,
                &mut status,
                PresetMessage::Save("Rig".to_owned()),
                false,
            );
            assert_eq!(handler.prompt(), Some(&Prompt::Overwrite("Rig".to_owned())));
            assert_eq!(
                shown(&status),
                Some((
                    StatusKind::Warning,
                    "'Rig' was just saved in another window.".to_owned()
                ))
            );
            send(
                &mut handler,
                &mut status,
                PresetMessage::Gui(answer.clone()),
                false,
            );
            assert_eq!(shown(&status), None, "{answer:?} left the warning up");
        }
    }

    /// A save reply that lands after the player picked another preset leaves that preset
    /// selected with its own baseline, so the next Update writes its file, not the saved one.
    #[test]
    fn a_late_save_reply_keeps_the_selection_the_player_moved_to() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-late-save");
        let mut handler = shared_with(&dir, &[("A", 1), ("B", 2)], None);
        let mut status = StatusSlot::default();

        let save = PresetMessage::Save("Rig".into());
        let (_, reply) = handler.step(save, &mut status, rig(4));
        let reply = reply.expect("the save was sent");
        let pick = PresetMessage::Pick(PresetRef::user("B"));
        assert!(
            drive(&mut handler, &mut status, pick, &rig(4)) > 0,
            "B loaded"
        );

        let (task, store) = handler.step(wait(reply), &mut status, rig(2));
        assert!(store.is_none());
        assert_eq!(task.units(), 0, "the reply loads nothing");
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("B")));
        assert!(!handler.is_edited(&rig(2)), "B's baseline stays");
        assert_eq!(
            shown(&status),
            Some((StatusKind::Success, "Saved 'Rig'".to_owned()))
        );

        drive(&mut handler, &mut status, PresetMessage::Update, &rig(7));
        assert_eq!(stored(&dir, "B").pitch_shift_semitones, 7);
        assert_eq!(
            stored(&dir, "Rig").pitch_shift_semitones,
            4,
            "Update hit Rig"
        );
    }

    /// A delete reply that lands after the player picked another preset loads nothing over
    /// it, so their edits stay.
    #[test]
    fn a_late_delete_reply_keeps_the_preset_the_player_moved_to() {
        let dir = ScratchDir::new("shared-late-delete");
        let user = [("A", 1), ("B", 2), ("C", 3)];
        let mut handler = shared_with(&dir, &user, Some(PresetRef::user("B")));
        let mut status = StatusSlot::default();

        let delete = PresetMessage::Delete("B".into());
        let (_, reply) = handler.step(delete, &mut status, rig(2));
        let reply = reply.expect("the delete was sent");
        let pick = PresetMessage::Pick(PresetRef::user("A"));
        drive(&mut handler, &mut status, pick, &rig(2));

        // The player has edited A by the time the reply lands.
        let (task, store) = handler.step(wait(reply), &mut status, rig(5));
        assert!(store.is_none());
        assert_eq!(task.units(), 0, "a load would drop the edits");
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("A")));
        assert!(handler.is_edited(&rig(5)), "the edits are still edits");
        assert!(!handler.is_edited(&rig(1)), "A's baseline stays");
        assert!(!dir.0.join("B.json").exists());
    }

    /// A poll tick while the last poll is still out sends nothing (m1).
    #[test]
    fn a_poll_is_skipped_while_another_is_out() {
        let dir = ScratchDir::new("shared-poll-overlap");
        let mut handler = shared_with(&dir, &[], None);
        let mut status = StatusSlot::default();

        let (_, first) = handler.step(PresetMessage::Poll, &mut status, rig(0));
        let first = first.expect("the poll was sent");
        let (_, second) = handler.step(PresetMessage::Poll, &mut status, rig(0));
        assert!(second.is_none(), "a second poll went out");

        let _ = handler.step(wait(first), &mut status, rig(0));
        let (_, next) = handler.step(PresetMessage::Poll, &mut status, rig(0));
        assert!(next.is_some(), "polls resume after the reply");
    }

    // -- The looks over the shared library (PS-4c) ----------------------------------------

    fn gui(message: crate::messages::PresetGuiMessage) -> PresetMessage {
        PresetMessage::Gui(message)
    }

    fn warning(text: &str) -> Option<(StatusKind, String)> {
        Some((StatusKind::Warning, text.to_owned()))
    }

    /// Save As opens on "<name> copy" of the selected preset, shipped or the player's, focused
    /// then selected so typing replaces it; with nothing selected it opens empty.
    #[test]
    fn save_as_opens_on_a_copy_of_the_selected_name() {
        use crate::messages::PresetGuiMessage;
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-copy-name");
        let mut handler = shared_with(&dir, &[("A", 1)], Some(PresetRef::factory("Crunch")));
        let mut status = StatusSlot::default();

        let (task, _) = handler.step(gui(PresetGuiMessage::ShowSave), &mut status, rig(0));
        assert!(handler.is_save_input_visible());
        assert_eq!(handler.save_name(), "Crunch copy");
        assert_eq!(task.units(), 2, "focus, then select all");

        let _ = handler.step(gui(PresetGuiMessage::CancelSave), &mut status, rig(0));
        let pick = PresetMessage::Pick(PresetRef::user("A"));
        drive(&mut handler, &mut status, pick, &rig(1));
        let _ = handler.step(gui(PresetGuiMessage::ShowSave), &mut status, rig(1));
        assert_eq!(handler.save_name(), "A copy");

        let mut empty = PresetHandler::new_from_presets(Vec::new());
        let _ = empty.step(gui(PresetGuiMessage::ShowSave), &mut status, rig(0));
        assert!(empty.is_save_input_visible());
        assert_eq!(empty.save_name(), "", "nothing selected");
    }

    /// A shipped preset is an ordinary preset: Update on its fallback entry writes a user
    /// file under its name (PS-SEED: no name is reserved), which then takes Delete.
    #[test]
    fn a_shipped_preset_takes_update_and_delete() {
        use crate::messages::PresetGuiMessage;
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-shipped");
        let start = Some(PresetRef::factory("Crunch"));
        let mut handler = shared_with(&dir, &[("A", 1)], start);
        let mut status = StatusSlot::default();
        assert_eq!(handler.share_looks(), ShareLooks::default());

        drive(&mut handler, &mut status, PresetMessage::Update, &rig(7));
        assert_eq!(stored(&dir, "Crunch").pitch_shift_semitones, 7);
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Crunch")));
        assert!(!handler.refs.contains(&PresetRef::factory("Crunch")));
        assert_eq!(
            shown(&status),
            Some((StatusKind::Success, "Saved 'Crunch'".to_owned()))
        );

        let ask = gui(PresetGuiMessage::AskDelete("Crunch".into()));
        let _ = handler.step(ask, &mut status, rig(7));
        assert_eq!(handler.prompt(), Some(&Prompt::Delete("Crunch".into())));
        let _ = handler.step(gui(PresetGuiMessage::PromptNo), &mut status, rig(7));
        let delete = PresetMessage::Delete("Crunch".into());
        drive(&mut handler, &mut status, delete, &rig(7));
        assert!(!dir.0.join("Crunch.json").exists(), "Delete was refused");
        assert_eq!(
            shown(&status),
            Some((StatusKind::Success, "Deleted 'Crunch'".to_owned()))
        );
    }

    /// TB-15a: the selected file deleted elsewhere keeps the rig and the name, takes the
    /// deleted look and warns once; Delete is refused, ‹ › go to where it sorted, and Update
    /// writes the file again, edited or not.
    #[test]
    fn deleted_elsewhere_shows_tag_and_keeps_rig() {
        use crate::components::status_slot::BarState;
        use crate::messages::StatusMessage;
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-gone");
        let mut handler = shared_with(&dir, &[("A", 1), ("B", 2)], None);
        let mut status = StatusSlot::default();
        let live = rig(1);
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("A")));
        assert!(!handler.share_looks().gone);

        std::fs::remove_file(dir.0.join("A.json")).unwrap();
        let sent = drive(&mut handler, &mut status, PresetMessage::Poll, &live);
        assert_eq!(sent, 0, "nothing is loaded");
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("A")));
        assert!(!handler.refs.contains(&PresetRef::user("A")));
        let looks = handler.share_looks();
        assert!(looks.gone && !looks.busy, "{looks:?}");
        assert!(!handler.is_edited(&live), "the rig is still A as loaded");
        assert_eq!(
            shown(&status),
            warning("'A' was deleted in another window. It is still loaded.")
        );

        // Once: after it is dismissed, a later change does not warn again.
        status.update(StatusMessage::Dismiss, BarState::default());
        write_user(&dir, "C", 3);
        drive(&mut handler, &mut status, PresetMessage::Poll, &live);
        assert!(handler.share_looks().gone);
        assert_eq!(shown(&status), None);

        let delete = PresetMessage::Delete("A".into());
        let (_, store) = handler.step(delete, &mut status, live.clone());
        assert!(store.is_none(), "Delete is off for a vanished file");
        assert_eq!(handler.neighbours(), (None, Some(PresetRef::user("B"))));

        drive(&mut handler, &mut status, PresetMessage::Update, &live);
        assert!(!handler.share_looks().gone);
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("A")));
        assert_eq!(stored(&dir, "A").pitch_shift_semitones, 1);
        assert_eq!(
            shown(&status),
            Some((StatusKind::Success, "Saved 'A'".to_owned()))
        );
    }

    /// TB-15a: picking another preset drops the vanished one for good: its warning goes with
    /// its Deleted look, whether the pick comes from the list or a bare name.
    #[test]
    fn picking_another_preset_withdraws_the_deleted_warning() {
        crate::i18n::set_language(crate::i18n::Language::English);
        for pick in [
            PresetMessage::Pick(PresetRef::user("B")),
            PresetMessage::Select("B".into()),
        ] {
            let dir = ScratchDir::new("shared-gone-pick");
            let mut handler = shared_with(&dir, &[("A", 1), ("B", 2)], None);
            let mut status = StatusSlot::default();
            std::fs::remove_file(dir.0.join("A.json")).unwrap();
            drive(&mut handler, &mut status, PresetMessage::Poll, &rig(1));
            assert_eq!(
                shown(&status),
                warning("'A' was deleted in another window. It is still loaded.")
            );

            drive(&mut handler, &mut status, pick.clone(), &rig(1));
            assert_eq!(handler.selected_ref(), Some(&PresetRef::user("B")));
            assert!(!handler.share_looks().gone, "{pick:?}");
            assert_eq!(shown(&status), None, "{pick:?}: the warning stayed");
        }
    }

    /// The gone warning, then a newer one over it: picking another preset withdraws only the
    /// gone warning's own line, so the newer one survives.
    #[test]
    fn picking_keeps_other_warnings() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-pick-other");
        let mut handler = shared_with(&dir, &[("A", 1), ("B", 2)], None);
        let mut status = StatusSlot::default();
        std::fs::remove_file(dir.0.join("A.json")).unwrap();
        drive(&mut handler, &mut status, PresetMessage::Poll, &rig(1));
        assert_eq!(
            shown(&status),
            warning("'A' was deleted in another window. It is still loaded.")
        );
        status.report(StatusKind::Warning, "Input clipped.", None);

        let pick = PresetMessage::Pick(PresetRef::user("B"));
        drive(&mut handler, &mut status, pick, &rig(1));
        assert!(!handler.share_looks().gone);
        assert_eq!(handler.gone_warned, None, "the gone warning is withdrawn");
        assert_eq!(shown(&status), warning("Input clipped."));
    }

    /// TB-5a: a save or delete still out at the 1 s tick says `Saving...`; its reply takes the
    /// line. Ticks with nothing written, or only a poll out, say nothing.
    #[test]
    fn saving_shows_on_the_tick_until_the_reply() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("shared-saving");
        let mut handler = shared_with(&dir, &[("A", 1)], None);
        let mut status = StatusSlot::default();

        let _ = handler.step(PresetMessage::BusyTick, &mut status, rig(4));
        assert!(!handler.is_saving());
        assert_eq!(shown(&status), None);
        let (_, poll) = handler.step(PresetMessage::Poll, &mut status, rig(4));
        let _ = handler.step(PresetMessage::BusyTick, &mut status, rig(4));
        assert_eq!(shown(&status), None, "a poll is not a save");
        let _ = handler.step(wait(poll.expect("poll")), &mut status, rig(4));

        let save = PresetMessage::Save("Rig".into());
        let (_, store) = handler.step(save, &mut status, rig(4));
        assert!(handler.is_saving());
        let _ = handler.step(PresetMessage::BusyTick, &mut status, rig(4));
        assert_eq!(
            shown(&status),
            Some((StatusKind::Info, "Saving...".to_owned()))
        );
        let _ = handler.step(wait(store.expect("save")), &mut status, rig(4));
        assert!(!handler.is_saving());
        assert_eq!(
            shown(&status),
            Some((StatusKind::Success, "Saved 'Rig'".to_owned()))
        );
    }

    /// The plugin's local store never takes the vanished or busy look; its Save As opens on the
    /// copy's name too.
    #[test]
    fn a_local_store_never_takes_the_share_looks() {
        use crate::messages::PresetGuiMessage;
        let mut handler = PresetHandler::new_from_presets(
            ["Crunch", "Mine"]
                .map(|name| Preset {
                    name: name.to_owned(),
                    ..Preset::default()
                })
                .to_vec(),
        );
        let mut status = StatusSlot::default();
        assert_eq!(handler.share_looks(), ShareLooks::default());
        let _ = handler.step(PresetMessage::Select("Crunch".into()), &mut status, rig(0));
        assert_eq!(handler.share_looks(), ShareLooks::default());
        let _ = handler.step(gui(PresetGuiMessage::ShowSave), &mut status, rig(0));
        assert_eq!(handler.save_name(), "Crunch copy");
    }

    // -- PS-4b: start-up lines, and a factory selection following its file (C5) -----------

    use std::path::PathBuf;

    /// SS-2 / §L: an import says how many and from where, folders comma-joined (Q5); files it
    /// could not read outrank it as a warning with a count, named in the log (Q2); a folder
    /// that could not be set up outranks both as an error.
    #[test]
    fn start_up_reports_the_import_then_what_failed() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let migration = MigrationReport {
            imported: vec![
                ("Mine".into(), "Mine".into()),
                ("Crunch".into(), "Crunch (imported)".into()),
            ],
            sources_read: vec![
                PathBuf::from("/old/presets"),
                PathBuf::from("/opt/rustortion/presets"),
            ],
            ..MigrationReport::default()
        };
        let mut status = StatusSlot::default();
        report_preset_setup(&mut status, &migration, None);
        assert_eq!(
            shown(&status),
            Some((
                StatusKind::Info,
                "Imported 2 presets from /old/presets, /opt/rustortion/presets".to_owned()
            ))
        );

        let failing = MigrationReport {
            unreadable: vec![PathBuf::from("/old/presets/Broken.json")],
            failed: vec![(PathBuf::from("/old/presets/Big.json"), "denied".into())],
            ..migration
        };
        let mut status = StatusSlot::default();
        report_preset_setup(&mut status, &failing, None);
        assert_eq!(
            shown(&status),
            warning("2 preset files could not be read. See the log.")
        );

        let mut status = StatusSlot::default();
        report_preset_setup(&mut status, &failing, Some("Permission denied"));
        assert_eq!(
            shown(&status),
            Some((
                StatusKind::Error,
                "Could not set up the preset folder: Permission denied".to_owned()
            ))
        );
    }

    /// A launch with nothing imported and a folder set up says nothing.
    #[test]
    fn a_quiet_start_up_says_nothing() {
        let mut status = StatusSlot::default();
        let read = MigrationReport {
            sources_read: vec![PathBuf::from("/old/presets")],
            ..MigrationReport::default()
        };
        report_preset_setup(&mut status, &read, None);
        assert_eq!(shown(&status), None);
    }

    /// C5: a `Factory` selection (an old state, a fallback entry since seeded) with a user
    /// preset of its name is that preset, on open and when a new list arrives; never gone.
    #[test]
    fn a_factory_selection_resolves_to_the_same_name_user_preset() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("c5-open");
        let handler = shared_with(&dir, &[("Crunch", 7)], Some(PresetRef::factory("Crunch")));
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Crunch")));
        assert_eq!(
            handler.get_selected_preset().unwrap().pitch_shift_semitones,
            7
        );

        let dir = ScratchDir::new("c5-settle");
        let mut handler = shared_with(&dir, &[], Some(PresetRef::factory("Crunch")));
        assert_eq!(handler.selected_ref(), Some(&PresetRef::factory("Crunch")));
        let mut status = StatusSlot::default();
        write_user(&dir, "Crunch", 0);
        let list = PresetLibrary::open(&dir.0).unwrap().list();
        let sent = drive(
            &mut handler,
            &mut status,
            poll_outcome(1, Some(list)),
            &rig(0),
        );
        assert_eq!(sent, 0, "nothing is loaded");
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Crunch")));
        assert!(!handler.share_looks().gone);
        assert_eq!(shown(&status), None);
    }

    const GONE_FROM_FOLDER: &str =
        "'Gone' is no longer in the preset folder. The project's saved settings are loaded.";

    /// Q1/C2: the plugin shows a preset the folder no longer has: it stays selected with the
    /// deleted look, nothing loads, and the next settle words it for a project. A pick
    /// withdraws it; a later delete elsewhere is worded as before.
    #[test]
    fn show_selected_keeps_an_unlisted_ref_as_deleted() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let dir = ScratchDir::new("show-gone");
        let mut handler = shared_with(&dir, &[("A", 1), ("B", 2)], None);
        let mut status = StatusSlot::default();
        handler.show_selected(&PresetRef::user("Gone"));
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Gone")));
        assert!(handler.share_looks().gone);
        assert!(!handler.load_in_flight(), "show_selected loads nothing");
        assert!(
            !handler.is_edited(&rig(9)),
            "no baseline for a file that is gone"
        );

        let sent = drive(&mut handler, &mut status, PresetMessage::Poll, &rig(1));
        assert_eq!(sent, 0);
        assert_eq!(shown(&status), warning(GONE_FROM_FOLDER));

        drive(
            &mut handler,
            &mut status,
            PresetMessage::Pick(PresetRef::user("B")),
            &rig(1),
        );
        assert_eq!(shown(&status), None, "the pick withdrew the line");

        std::fs::remove_file(dir.0.join("B.json")).unwrap();
        drive(&mut handler, &mut status, PresetMessage::Poll, &rig(2));
        assert_eq!(
            shown(&status),
            warning("'B' was deleted in another window. It is still loaded.")
        );
    }

    /// C5 through `show_selected`: a `Factory` ref with a user file of its name shows that file,
    /// whose bytes are the baseline.
    #[test]
    fn show_selected_resolves_factory_to_user() {
        let dir = ScratchDir::new("show-c5");
        let mut handler = shared_with(&dir, &[("A", 1), ("Crunch", 7)], None);
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("A")));
        handler.show_selected(&PresetRef::factory("Crunch"));
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Crunch")));
        assert!(!handler.share_looks().gone);
        assert!(!handler.is_edited(&rig(7)));
        assert!(handler.is_edited(&rig(1)));

        // The local store has one namespace: the listed (user) ref of that name.
        let mut local = PresetHandler::new_from_presets(
            ["A", "B"]
                .map(|name| Preset {
                    name: name.to_owned(),
                    ..Preset::default()
                })
                .to_vec(),
        );
        local.show_selected(&PresetRef::factory("B"));
        assert_eq!(local.selected_ref(), Some(&PresetRef::user("B")));
        assert_eq!(local.selected_preset_index(), Some(1));
    }

    /// C8: showing what is already shown keeps the baseline (the bytes this window loaded, not
    /// the file's newer ones), also when the ref given is the `Factory` ref the shown user file
    /// resolves from.
    #[test]
    fn show_selected_is_a_no_op_when_shown() {
        let dir = ScratchDir::new("show-no-op");
        let mut handler = shared_with(&dir, &[("A", 1), ("Crunch", 7)], None);
        let mut status = StatusSlot::default();
        write_user(&dir, "A", 3);
        drive(&mut handler, &mut status, PresetMessage::Poll, &rig(1));
        assert_eq!(
            handler.get_selected_preset().unwrap().pitch_shift_semitones,
            3
        );
        handler.show_selected(&PresetRef::user("A"));
        handler.refresh_edited(&rig(1));
        assert!(
            !handler.shows_edited(),
            "the baseline was reset to the file"
        );

        handler.show_selected(&PresetRef::factory("Crunch"));
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Crunch")));
        write_user(&dir, "Crunch", 8);
        drive(&mut handler, &mut status, PresetMessage::Poll, &rig(7));
        handler.show_selected(&PresetRef::factory("Crunch"));
        assert_eq!(handler.selected_ref(), Some(&PresetRef::user("Crunch")));
        handler.refresh_edited(&rig(7));
        assert!(
            !handler.shows_edited(),
            "the baseline was reset to the file"
        );
    }
}
