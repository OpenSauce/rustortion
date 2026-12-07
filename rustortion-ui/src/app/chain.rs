use iced::widget::{container, row};
use iced::{Alignment, Element};

use super::SharedApp;
use crate::backend::ParamBackend;
use crate::components::minimap;
use crate::messages::Message;
use crate::theme::SPACE_L;

impl<B: ParamBackend> SharedApp<B> {
    /// The footer chain's blocks, from facts the GUI already holds (T-7).
    pub(super) fn chain_blocks(&self) -> Vec<minimap::Block> {
        let model_rate = |key: &str| {
            rustortion_core::nam::registry::get(key).map(|m| m.expected_sample_rate() as u32)
        };
        minimap::blocks(&minimap::ChainFacts {
            stages: &self.stages,
            input_filters: &self.input_filter_config,
            active_tab: self.active_tab,
            engine_rate: self.backend.sample_rate() * self.backend.oversampling_factor(),
            model_rate: &model_rate,
            ir_loaded: self.ir_cabinet_control.get_selected_ir().is_some(),
            ir_bypassed: self.ir_cabinet_control.is_bypassed(),
        })
    }

    /// The chain from the left edge; the readouts on the first line's right end (W-6, T-8).
    pub(super) fn view_footer(&self) -> Element<'_, Message> {
        let chain = minimap::view(self.chain_blocks());
        let mut footer = row![chain].spacing(SPACE_L).align_y(Alignment::Start);
        if self.backend.capabilities().has_peak_meter {
            footer = footer.push(
                container(self.peak_meter_display.view_status())
                    .height(minimap::CHAIN_LINE)
                    .align_y(Alignment::Center),
            );
        }
        footer.into()
    }
}
