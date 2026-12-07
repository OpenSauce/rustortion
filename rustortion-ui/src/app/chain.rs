use iced::widget::{container, row};
use iced::{Alignment, Element, Length, Padding};

use super::SharedApp;
use crate::backend::ParamBackend;
use crate::components::minimap::{self, CHAIN_LINE};
use crate::components::nam_browser::status;
use crate::i18n::Translations;
use crate::messages::Message;
use crate::theme::{self, SPACE_S, TOP_ROW_HEIGHT};
use crate::tr;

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
        self.chain_blocks_with(&status::registry_rate)
    }

    /// [`Self::chain_blocks`] with `model_rate` standing in for the NAM registry (tests).
    pub(super) fn chain_blocks_with(
        &self,
        model_rate: &dyn Fn(&str) -> Option<u32>,
    ) -> Vec<minimap::Block> {
        let engine_rate = self.nam_engine_rate();
        minimap::blocks(&minimap::ChainFacts {
            stages: &self.stages,
            input_filters: &self.input_filter_config,
            pitch_semitones: self.pitch_shift_control.get_semitones(),
            active_tab: self.active_tab,
            focused_nam: self.nam_browser.focused_stage(&self.stages),
            nam_status: &|cfg| {
                status::nam_status(cfg.model_name.as_deref(), engine_rate, model_rate)
            },
            ir_loaded: self.ir_cabinet_control.get_selected_ir().is_some(),
            ir_bypassed: self.ir_cabinet_control.is_bypassed(),
        })
    }

    /// The signal row, the window's last (FR-1, SG-1): `IN ›`, the chain, `OUT`. Extra chain
    /// lines go below its first, between the ends, so the row grows upward (SG-15).
    pub(super) fn view_signal_row(&self) -> Element<'_, Message> {
        self.signal_row_in(tr!())
    }

    /// The signal row with its ends in `t` (the chain's words are not translated).
    pub(super) fn signal_row_in(&self, t: &'static Translations) -> Element<'_, Message> {
        let chain = container(minimap::view(self.chain_blocks()))
            .width(Length::Fill)
            .padding(Padding {
                top: CHAIN_TOP,
                ..Padding::ZERO
            });
        row![
            signal_in(t),
            row_end(minimap::separator()),
            chain,
            self.signal_out(t)
        ]
        .align_y(Alignment::Start)
        .into()
    }

    /// The right end: `OUT`, then the built meter where the engine meters (FR-5). RL-3i puts
    /// the OUT level block here.
    fn signal_out(&self, t: &'static Translations) -> Element<'_, Message> {
        let mut out = row![end_word(t.meter_out)]
            .spacing(SPACE_S)
            .align_y(Alignment::Center);
        if self.backend.capabilities().has_peak_meter {
            out = out.push(self.peak_meter_display.view());
        }
        row_end(out)
    }
}

/// The left end: `IN`. RL-3i puts the IN level block here.
fn signal_in(t: &'static Translations) -> Element<'static, Message> {
    row_end(end_word(t.meter_in))
}

/// An end's word: 12 px, meta, on the chain's line (SG-2, SG-9).
fn end_word(label: &'static str) -> iced::widget::Text<'static> {
    minimap::word(label).style(theme::text_meta)
}

/// One end of the signal row: 25 px tall, its content centred on the chain's first line.
fn row_end<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .height(TOP_ROW_HEIGHT)
        .padding(Padding {
            top: CHAIN_TOP,
            bottom: TOP_ROW_HEIGHT - CHAIN_TOP - CHAIN_LINE,
            ..Padding::ZERO
        })
        .align_y(Alignment::Center)
        .into()
}
