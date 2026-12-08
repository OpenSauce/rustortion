use iced::advanced::widget::operation::scrollable::{self, AbsoluteOffset, Scrollable};
use iced::advanced::widget::operation::{Operation, Outcome};
use iced::advanced::widget::{Id, operate};
use iced::{Element, Rectangle, Task, Vector};

use super::SharedApp;
use super::layout::LIST_ID;
use crate::backend::ParamBackend;
use crate::components::minimap;
use crate::components::nam_browser::status::{self, NamStatus};
use crate::components::status_slot::HintKey;
use crate::i18n::Translations;
use crate::messages::{Message, StatusMessage};
use crate::stages::StageConfig;
use crate::tabs::tab_for_stage;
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

    /// A stage word's click: its tab opens, then its header goes to the top of the list (F-13).
    pub(super) fn open_stage(&mut self, idx: usize) -> Task<Message> {
        match self.open_stage_step(idx) {
            Some(StageOpen::Scroll) => operate(ScrollToStage::new(idx)).discard(),
            // The new tab is laid out by the time the message comes back.
            Some(StageOpen::AfterLayout) => Task::done(Message::OpenStage(idx)),
            None => Task::none(),
        }
    }

    /// Opens stage `idx`'s tab and says when to scroll; `None` for a NAM stage (its word sends
    /// `NamTabMessage::OpenStage`) or an index removed since the click.
    pub(super) fn open_stage_step(&mut self, idx: usize) -> Option<StageOpen> {
        let stage = self.stages.get(idx)?;
        if matches!(stage, StageConfig::Nam(_)) {
            return None;
        }
        let tab = tab_for_stage(stage);
        if self.active_tab == tab {
            return Some(StageOpen::Scroll);
        }
        self.active_tab = tab;
        Some(StageOpen::AfterLayout)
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

/// When a stage word's scroll runs (F-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StageOpen {
    /// The stage's tab is the one shown: scroll now.
    Scroll,
    /// The click switched tab: scroll once the new tab is laid out.
    AfterLayout,
}

/// The id of stage `idx`'s card in its tab's list. Word and card both take the chain index
/// from the same `stages`, so they agree after any reorder, add or remove.
pub(super) fn stage_id(idx: usize) -> Id {
    Id::from(format!("stage-{idx}"))
}

/// The list offset that puts a header at `header_top` at the top of the list, clamped to the
/// scroll range. Layout coordinates: content bounds do not move as the list scrolls.
pub(super) fn header_offset(
    header_top: f32,
    content_top: f32,
    content_height: f32,
    list_height: f32,
) -> f32 {
    (header_top - content_top).clamp(0.0, (content_height - list_height).max(0.0))
}

/// Reads the list's and a stage card's bounds, then scrolls the list to that card (F-13).
pub(super) struct ScrollToStage {
    card: Id,
    /// The list's bounds and its content's.
    list: Option<(Rectangle, Rectangle)>,
    header: Option<Rectangle>,
}

impl ScrollToStage {
    pub(super) fn new(idx: usize) -> Self {
        Self {
            card: stage_id(idx),
            list: None,
            header: None,
        }
    }

    /// The offset to scroll to, once both the list and the card were found.
    pub(super) fn offset(&self) -> Option<f32> {
        let (list, content) = self.list?;
        let header = self.header?;
        Some(header_offset(
            header.y,
            content.y,
            content.height,
            list.height,
        ))
    }
}

impl Operation for ScrollToStage {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&self.card) {
            self.header = Some(bounds);
        }
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        _translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        if id == Some(&Id::new(LIST_ID)) {
            self.list = Some((bounds, content_bounds));
        }
    }

    fn finish(&self) -> Outcome<()> {
        self.offset().map_or(Outcome::None, |y| {
            Outcome::Chain(Box::new(scrollable::scroll_to(
                Id::new(LIST_ID),
                AbsoluteOffset {
                    x: None,
                    y: Some(y),
                },
            )))
        })
    }
}
