use super::SharedApp;
use crate::backend::ParamBackend;
use crate::components::nam_browser::selection::ChainEdit;
use crate::messages::{Message, NamTabMessage};
use crate::stages::{NamMessage, StageCategory, StageConfig, StageMessage, StageType};
use crate::tabs::Tab;
use rustortion_core::amp::chain::DEFAULT_CHAIN_CAPACITY;
use rustortion_core::amp::stages::nam::NamConfig;

impl<B: ParamBackend> SharedApp<B> {
    pub(super) fn handle_nam(&mut self, msg: NamTabMessage) {
        match msg {
            NamTabMessage::FilterChanged(filter) => self.nam_browser.set_filter(filter),
            NamTabMessage::FolderToggled(path) => self.nam_browser.toggle_folder(path),
            NamTabMessage::StageFocused(idx) => self.nam_browser.focus_stage(idx),
            NamTabMessage::OpenStage(idx) => {
                self.nam_browser.focus_stage(idx);
                self.active_tab = Tab::Nam;
            }
            NamTabMessage::ModelClicked(key) => self.load_model(key),
            NamTabMessage::AddStage => {
                let at = self.nam_insert_index();
                if let Some(idx) = self.insert_stage_at(at, StageConfig::from(StageType::Nam)) {
                    self.nam_browser.focus_stage(idx);
                }
            }
            NamTabMessage::Rescan => {
                // The browser reads the registry live each frame, so only the
                // already-built stages need refreshing.
                match self.backend.rescan_nam_models() {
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
            }
            NamTabMessage::OpenFolder => {
                if let Some(dir) = self.backend.nam_models_dir() {
                    crate::platform::open_directory(&dir);
                } else {
                    log::warn!("No NAM models directory to open");
                }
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
