use iced::widget::{container, row};
use iced::{Alignment, Element, Length, Padding};

use super::SharedApp;
use crate::backend::ParamBackend;
use crate::components::minimap::{self, CHAIN_LINE};
use crate::components::nam_browser::status::{self, NamStatus};
use crate::components::status_slot::HintKey;
use crate::i18n::Translations;
use crate::messages::{Message, StatusMessage};
use crate::theme::{self, SPACE_S, TOP_ROW_HEIGHT};
use crate::tr;
use rustortion_core::amp::stages::nam::NamConfig;

/// The chain's first line sits this far below the signal row's top, on the ends' centre line
/// (SG-9).
const CHAIN_TOP: f32 = 3.0;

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
            ir_loaded: self.ir_cabinet_control.get_selected_ir().is_some(),
            ir_bypassed: self.ir_cabinet_control.is_bypassed(),
        })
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

    /// The chain line, the window's last: `IN › … › CAB › OUT`, wrapping upward (SG-15).
    pub(super) fn view_signal_row(&self) -> Element<'_, Message> {
        self.signal_row_in(tr!())
    }

    /// The chain line with `IN` / `OUT` in `t` (the chain's words are not translated).
    pub(super) fn signal_row_in(&self, t: &'static Translations) -> Element<'_, Message> {
        minimap::view_between(
            self.chain_blocks(),
            Some(end_word(t.meter_in).into()),
            Some(end_word(t.meter_out).into()),
        )
    }
}

/// An end's word: 12 px, meta, on the chain's line (SG-2, SG-9).
fn end_word(label: &'static str) -> iced::widget::Text<'static> {
    minimap::word(label).style(theme::text_meta)
}
