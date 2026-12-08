use iced::Element;

use super::SharedApp;
use crate::backend::ParamBackend;
use crate::components::minimap;
use crate::components::nam_browser::status::{self, NamStatus};
use crate::components::status_slot::HintKey;
use crate::i18n::Translations;
use crate::messages::{Message, StatusMessage};
use crate::theme;
use crate::tr;
use rustortion_core::amp::stages::nam::NamConfig;

impl<B: ParamBackend> SharedApp<B> {
    /// Device rate × oversampling, the rate a NAM model must match; 0 while the host has not
    /// given a rate (SG-13).
    pub(super) fn nam_engine_rate(&self) -> u32 {
        self.backend
            .sample_rate()
            .saturating_mul(self.backend.oversampling_factor())
    }

    /// The chain's words, from facts the GUI already holds (T-7).
    pub(super) fn chain_blocks(&self) -> Vec<minimap::Block> {
        self.chain_blocks_with(&status::of_config)
    }

    /// [`Self::chain_blocks`] with `nam_status(cfg, engine_rate)` as the NAM status: the link
    /// row's [`status::of_config`] in the app, a fixture registry in tests (SG-13).
    pub(super) fn chain_blocks_with(
        &self,
        nam_status: &dyn Fn(&NamConfig, u32) -> NamStatus,
    ) -> Vec<minimap::Block> {
        let engine_rate = self.nam_engine_rate();
        minimap::blocks(&minimap::ChainFacts {
            stages: &self.stages,
            input_filters: &self.input_filter_config,
            pitch_semitones: self.pitch_shift_control.get_semitones(),
            active_tab: self.active_tab,
            focused_nam: self.nam_browser.focused_stage(&self.stages),
            nam_status: &|cfg| nam_status(cfg, engine_rate),
            ir_status: self.ir_cabinet_control.ir_status(),
            ir_bypassed: self.ir_cabinet_control.is_bypassed(),
        })
    }

    /// LB-5: a list fetched before the backend could give all of it is fetched again, once,
    /// when it can. The selection stays: the engine is not told of a new one.
    pub(super) fn refetch_irs_when_ready(&mut self) {
        if self.ir_cabinet_control.is_list_complete() || !self.backend.ir_list_complete() {
            return;
        }
        let irs = self.backend.get_available_irs();
        self.ir_cabinet_control.replace_available_irs(irs, true);
    }

    /// A chain-word hint still up names the word now at its place, or goes with it: iced sends
    /// no exit when a chain change moves or removes the word under a still pointer (M1).
    pub(super) fn retext_chain_hint(&mut self) {
        let Some(key @ HintKey::Indexed(minimap::HINT_KEY, i)) = self.status.hint_key() else {
            return;
        };
        match self.chain_blocks().into_iter().nth(i).and_then(|b| b.hint) {
            Some(text) => self.status.retext_hint(key, text),
            None => self
                .status
                .update(StatusMessage::HintEnd(key), self.bar_state()),
        }
    }

    /// The chain line, the window's last row: `IN › … › CAB › OUT`, wrapping upward (SG-15).
    pub(super) fn view_chain_line(&self) -> Element<'_, Message> {
        self.chain_line_in(tr!())
    }

    /// The chain line with `IN` / `OUT` in `t` (the chain's words are not translated).
    pub(super) fn chain_line_in(&self, t: &'static Translations) -> Element<'_, Message> {
        minimap::view(
            self.chain_blocks(),
            end_word(t.meter_in).into(),
            end_word(t.meter_out).into(),
        )
    }
}

/// `IN` / `OUT`: plain 12 px words in the meta colour, inline in the chain; never pressable.
fn end_word(label: &'static str) -> iced::widget::Text<'static> {
    minimap::word(label).style(theme::text_meta)
}
