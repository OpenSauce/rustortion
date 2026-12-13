use iced::Task;
use iced::widget::operation::{AbsoluteOffset, scroll_to};

use super::SharedApp;
use crate::backend::{NamCatalog, ParamBackend};
use crate::components::ir_cabinet_control::IrStatus;
use crate::components::nam_browser::{self, LIST_SCROLL_ID, ListMode, selection::ChainEdit};
use crate::components::status_slot::{HintKey, StatusKind};
use crate::i18n::fill;
use crate::messages::{Message, NamTabMessage, StatusMessage};
use crate::stages::{NamMessage, StageCategory, StageConfig, StageMessage, StageType};
use crate::tabs::Tab;
use crate::tr;
use rustortion_core::amp::chain::DEFAULT_CHAIN_CAPACITY;
use rustortion_core::amp::stages::nam::NamConfig;

/// Where the how-to block's link goes (NE-13): the only address ever handed to the opener.
pub(super) const MODELS_URL: &str = "https://www.tone3000.com";

/// What decides whether iced kept the list's scroll, read before and after a message (LM-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ListPicture {
    /// The NAM tab is the open tab.
    showing: bool,
    mode: ListMode,
    filtering: bool,
    /// A shared sheet is up: `over` wraps the window, which rebuilds every widget's state.
    sheet: bool,
}

impl<B: ParamBackend> SharedApp<B> {
    pub(super) fn list_picture(&self) -> ListPicture {
        ListPicture {
            showing: self.active_tab == Tab::Nam,
            mode: self.nam_browser.mode(),
            filtering: self.nam_browser.filtering(),
            sheet: self.show_settings || self.tuner.is_open(),
        }
    }

    /// The list's scroll for the message just applied: the one place that decides it, so no
    /// path into the tab can forget one. Rebuilt or re-filled since `before` → the stored
    /// offset goes back (LM-2, LM-3).
    pub(super) fn list_scroll(&self, before: ListPicture) -> Task<Message> {
        let now = self.list_picture();
        if !now.showing || now == before {
            return Task::none();
        }
        let offset = AbsoluteOffset {
            x: None,
            y: Some(self.nam_browser.scroll()),
        };
        scroll_to(LIST_SCROLL_ID, offset)
    }

    pub(super) fn handle_nam(&mut self, msg: NamTabMessage) {
        match msg {
            NamTabMessage::ListScrolled(mode, y) => self.nam_browser.scrolled(mode, y),
            NamTabMessage::FilterChanged(filter) => self.nam_browser.set_filter(filter),
            NamTabMessage::FolderToggled(path) => self.nam_browser.toggle_folder(path),
            NamTabMessage::StageFocused(idx) => self.nam_browser.focus_stage(idx),
            NamTabMessage::OpenStage(idx) => {
                self.nam_browser.focus_stage(idx);
                self.active_tab = Tab::Nam;
            }
            NamTabMessage::ModelClicked(key) => self.load_model(key),
            NamTabMessage::ListModeChosen(mode) => self.nam_browser.set_mode(mode),
            NamTabMessage::AddStage => {
                // The new stage wants a model (LS-2).
                self.nam_browser.set_mode(ListMode::Models);
                let at = self.nam_insert_index();
                if let Some(idx) = self.insert_stage_at(at, StageConfig::from(StageType::Nam)) {
                    self.nam_browser.focus_stage(idx);
                }
            }
            NamTabMessage::Rescan => {
                // The browser reads the registry live each frame, so only the
                // already-built stages need refreshing.
                let before = self.backend.nam_catalog();
                let result = self.backend.rescan_nam_models();
                match &result {
                    Ok(count) => {
                        log::info!("Rescanned NAM models: {count} found");
                        // Built NamStages own their model: rebuild them so an
                        // in-place `.nam` edit takes effect.
                        for idx in 0..self.stages.len() {
                            if self.stages[idx].stage_type() == StageType::Nam {
                                self.backend.rebuild_stage(idx, &self.stages[idx]);
                            }
                        }
                    }
                    Err(e) => log::error!("Failed to rescan NAM models: {e}"),
                }
                // The first models (after none, or before the plugin's first scan): text typed
                // while there was no list must not blank it.
                if before != NamCatalog::Listed && self.backend.nam_catalog() == NamCatalog::Listed
                {
                    self.nam_browser.clear_models_filter();
                }
                self.report_rescan(
                    nam_browser::RESCAN_STATUS_KEY,
                    &result,
                    tr!(status_models_found),
                    Some(tr!(status_no_models_found)),
                    tr!(status_models_rescan_failed),
                );
            }
            NamTabMessage::OpenFolder => {
                if let Some(dir) = self.backend.nam_models_dir() {
                    crate::platform::open_directory(&dir);
                } else {
                    log::warn!("No NAM models directory to open");
                }
            }
            NamTabMessage::RescanIrs => self.rescan_irs(),
            NamTabMessage::OpenIrFolder => {
                if let Some(dir) = self.backend.ir_dir() {
                    crate::platform::open_directory(&dir);
                } else {
                    log::warn!("No IR folder to open");
                }
            }
            NamTabMessage::OpenModelSource => crate::platform::open_url(MODELS_URL),
        }
    }

    /// Rescan the IR folder and re-fetch the list (N-1). The selection stays as it is.
    fn rescan_irs(&mut self) {
        let before = self.ir_cabinet_control.ir_status();
        let result = self.backend.rescan_irs();
        match &result {
            Ok(count) => {
                log::info!("Rescanned IR folder: {count} found");
                // The flag before the list, as every fetch reads them (C-10).
                let complete = self.backend.ir_list_complete();
                let irs = self.backend.get_available_irs();
                self.ir_cabinet_control.replace_available_irs(irs, complete);
                // Its load failed while it was missing, so the engine kept the old cab:
                // now that the file is there, load it.
                if before == IrStatus::Missing
                    && self.ir_cabinet_control.ir_status() == IrStatus::Present
                    && let Some(name) = self.ir_cabinet_control.get_selected_ir()
                {
                    self.backend.set_ir(&name);
                }
            }
            Err(e) => log::error!("Failed to rescan IR folder: {e}"),
        }
        self.report_rescan(
            "ir_rescan",
            &result,
            tr!(status_irs_found),
            None,
            tr!(status_irs_rescan_failed),
        );
    }

    /// What a rescan says in the status slot (N-3): the count it found, or why it failed.
    /// Finding nothing says `nothing`, when the rescan has words for it (NE-21).
    /// `key` ties a failure line to its rescan, so the retry that works takes it down.
    fn report_rescan(
        &mut self,
        key: &'static str,
        result: &Result<usize, String>,
        found: &str,
        nothing: Option<&str>,
        failed: &str,
    ) {
        self.status.withdraw(key);
        match result {
            Ok(0) => {
                if let Some(line) = nothing {
                    self.status.report(StatusKind::Info, line, None);
                }
            }
            Ok(count) => {
                let line = fill(found, &[&count.to_string()]);
                self.status.report(StatusKind::Info, line, None);
            }
            Err(e) => {
                self.status
                    .report_as(key, StatusKind::Error, fill(failed, &[e]), None);
            }
        }
    }

    /// Load `key` into the selected NAM stage, or add a NAM stage holding it.
    fn load_model(&mut self, key: String) {
        if let Some(idx) = self.nam_browser.focused_stage(&self.stages) {
            let already_loaded = matches!(
                &self.stages[idx],
                StageConfig::Nam(cfg) if cfg.model_name.as_deref() == Some(key.as_str())
            );
            // `apply`, not `update`: the click is the step (UN-2), not this message.
            if !already_loaded {
                self.apply(Message::Stage(
                    idx,
                    StageMessage::Nam(NamMessage::ModelSelected(key)),
                ));
            }
        } else if let Some(idx) = self.insert_stage(StageConfig::Nam(NamConfig {
            model_name: Some(key),
            ..NamConfig::default()
        })) {
            self.nam_browser.focus_stage(idx);
        }
    }

    /// Re-text the switcher's hint while the pointer stays on it, so it follows the stage and
    /// the chain (SW-5, SW-8): `+ NAM`'s own press can fill the chain under the pointer.
    pub(super) fn retext_nam_hints(&mut self) {
        match self.status.hint_key() {
            Some(key @ HintKey::Named(nam_browser::ADD_HINT)) => {
                let text = nam_browser::add_hint(
                    self.stages.len() >= DEFAULT_CHAIN_CAPACITY,
                    self.nam_browser.focused_stage(&self.stages).is_some(),
                );
                self.status.retext_hint(key, text);
            }
            Some(key @ HintKey::Indexed(nam_browser::WORD_HINT, idx)) => match self.stages.get(idx)
            {
                Some(StageConfig::Nam(cfg)) => {
                    let engine_hz = self.backend.sample_rate() * self.backend.oversampling_factor();
                    let text = nam_browser::word_hint(idx, cfg, engine_hz);
                    self.status.retext_hint(key, text);
                }
                // The word is gone with its stage.
                _ => self
                    .status
                    .update(StatusMessage::HintEnd(key), self.bar_state()),
            },
            _ => {}
        }
    }

    /// Where `+ NAM` puts its stage: right after the selected NAM stage, else at the end of
    /// the Amp section (SW-7).
    pub(super) fn nam_insert_index(&self) -> usize {
        self.nam_browser.focused_stage(&self.stages).map_or_else(
            || self.category_end_index(StageCategory::Amp),
            |idx| idx + 1,
        )
    }

    /// Insert `stage` at the end of its category and tell the backend. Returns its
    /// index, or `None` when the chain is full.
    pub(super) fn insert_stage(&mut self, stage: StageConfig) -> Option<usize> {
        let idx = self.category_end_index(stage.category());
        self.insert_stage_at(idx, stage)
    }

    /// Insert `stage` at `idx` and tell the backend; `None` when the chain is full.
    fn insert_stage_at(&mut self, idx: usize, stage: StageConfig) -> Option<usize> {
        // Cap the chain so the engine's stage list never has to grow on the RT
        // thread. See `DEFAULT_CHAIN_CAPACITY`.
        if self.stages.len() >= DEFAULT_CHAIN_CAPACITY {
            return None;
        }
        // Pending edits carry indices this insert would shift.
        self.flush_dirty_params();
        self.stages.insert(idx, stage);
        self.collapsed_stages.insert(idx, false);
        self.nam_browser.chain_edited(ChainEdit::Inserted(idx));
        self.backend.add_stage(idx, &self.stages[idx]);
        self.backend.persist_chain_state(&self.stages);
        Some(idx)
    }
}
