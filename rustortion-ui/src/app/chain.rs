use iced::Element;
use rustortion_core::amp::stages::nam::NamConfig;

use super::SharedApp;
use crate::backend::ParamBackend;
use crate::components::minimap;
use crate::components::nam_browser::status::{self, NamStatus};
use crate::messages::{Message, NamTabMessage};
use crate::stages::StageConfig;
use crate::tabs::{Tab, tab_for_stage};

impl<B: ParamBackend> SharedApp<B> {
    /// Device rate × oversampling, the rate a NAM model must match; 0 while the host has not
    /// given a rate (SG-13).
    pub(super) fn nam_engine_rate(&self) -> u32 {
        self.backend
            .sample_rate()
            .saturating_mul(self.backend.oversampling_factor())
    }

    /// The footer chain's blocks, from facts the GUI already holds (T-7).
    pub(super) fn chain_blocks(&self) -> Vec<minimap::Block> {
        let engine_rate = self.nam_engine_rate();
        let mut blocks = minimap::blocks(&minimap::ChainFacts {
            stages: &self.stages,
            input_filters: &self.input_filter_config,
            active_tab: self.active_tab,
            engine_rate,
            model_rate: &status::registry_rate,
            ir_loaded: self.ir_cabinet_control.get_selected_ir().is_some(),
            ir_bypassed: self.ir_cabinet_control.is_bypassed(),
        });
        apply_nam_status(&mut blocks, &self.stages, self.active_tab, &|cfg| {
            status::of_config(cfg, engine_rate)
        });
        blocks
    }

    /// The chain from the left edge (W-6); the readouts are in the tab row (TR-3).
    pub(super) fn view_footer(&self) -> Element<'_, Message> {
        minimap::view(self.chain_blocks())
    }
}

/// SG-13: each NAM word warns exactly when the shared status does. `minimap::nam_warns`
/// predates it (no empty-stage warning, warns at rate 0), so its answer is replaced here.
fn apply_nam_status(
    blocks: &mut [minimap::Block],
    stages: &[StageConfig],
    active_tab: Tab,
    status_of: &dyn Fn(&NamConfig) -> NamStatus,
) {
    for block in blocks {
        let Some(Message::Nam(NamTabMessage::OpenStage(idx))) = block.on_press else {
            continue;
        };
        let Some(stage @ StageConfig::Nam(cfg)) = stages.get(idx) else {
            continue;
        };
        block.state = minimap::block_state(
            active_tab == tab_for_stage(stage),
            stage.bypassed(),
            status_of(cfg).warns(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::minimap::BlockState;
    use crate::components::nam_browser::status::nam_status;
    use crate::components::nam_browser::status::table::{CASES, LOADED, rate};
    use crate::stages::nam::row_tag;
    use rustortion_core::preset::InputFilterConfig;

    fn nam(model: Option<&str>, bypassed: bool) -> StageConfig {
        StageConfig::Nam(NamConfig {
            model_name: model.map(str::to_owned),
            bypassed,
            ..NamConfig::default()
        })
    }

    /// The chain's NAM word for a lone stage, through the same path `chain_blocks` takes.
    fn word(stage: &StageConfig, engine: u32, tab: Tab) -> BlockState {
        let stages = std::slice::from_ref(stage);
        let mut blocks = minimap::blocks(&minimap::ChainFacts {
            stages,
            input_filters: &InputFilterConfig::default(),
            active_tab: tab,
            engine_rate: engine,
            model_rate: &rate,
            ir_loaded: true,
            ir_bypassed: false,
        });
        apply_nam_status(&mut blocks, stages, tab, &|cfg| {
            nam_status(cfg.model_name.as_deref(), engine, &rate)
        });
        blocks
            .iter()
            .find(|b| b.label == "NAM")
            .expect("a NAM word")
            .state
    }

    #[test]
    fn the_chain_word_and_the_link_row_tag_say_the_same() {
        crate::i18n::set_language(crate::i18n::Language::English);
        for (case, model, engine, want) in CASES {
            let tag = row_tag(want);
            let on = word(&nam(model, false), engine, Tab::Effects);
            assert_eq!(on == BlockState::Warning, tag.is_some(), "{case}: {on:?}");
            // SG-13 by the spec, not by the status: these four must not warn.
            let must_not_warn = matches!(case, "loaded" | "rate unknown" | "rate unknown, loaded");
            assert_eq!(on == BlockState::Warning, !must_not_warn, "{case}");
            // A bypassed stage is struck through and its link row says only BYPASSED.
            let off = word(&nam(model, true), engine, Tab::Effects);
            assert_eq!(off, BlockState::Bypassed, "{case}");
        }
    }

    #[test]
    fn a_ready_nam_word_keeps_its_tab_colour() {
        let loaded = nam(Some(LOADED), false);
        assert_eq!(word(&loaded, 48_000, Tab::Nam), BlockState::Open);
        assert_eq!(word(&loaded, 48_000, Tab::Effects), BlockState::Other);
        // The bug SG-13 fixes: rate 0 used to warn on every loaded model.
        assert_eq!(word(&loaded, 0, Tab::Effects), BlockState::Other);
    }
}
