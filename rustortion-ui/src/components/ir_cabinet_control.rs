use iced::widget::{checkbox, column, row, slider, text};
use iced::{Alignment, Element, Length};
use rustortion_core::ir::cabinet::{DEFAULT_IR_GAIN, IR_GAIN_MAX_DB, IR_GAIN_MIN_DB};

use crate::components::widgets::common::{
    SPACING_NORMAL, TEXT_SIZE_INFO, labeled_picker, section_container, section_title,
};
use crate::messages::Message;
use crate::theme::{self, LABEL_COLUMN, ROW_HEIGHT, SLIDER_HEIGHT, VALUE_COLUMN};
use crate::tr;

pub struct IrCabinetControl {
    available_irs: Vec<String>,
    selected_ir: Option<String>,
    bypassed: bool,
    gain: f32,
}

impl Default for IrCabinetControl {
    fn default() -> Self {
        Self::new(false, DEFAULT_IR_GAIN)
    }
}

impl IrCabinetControl {
    pub const fn new(bypassed: bool, gain: f32) -> Self {
        Self {
            available_irs: Vec::new(),
            selected_ir: None,
            bypassed,
            gain,
        }
    }

    pub fn set_available_irs(&mut self, irs: Vec<String>) {
        self.available_irs = irs;
        // Auto-select first IR if none selected
        if self.selected_ir.is_none() && !self.available_irs.is_empty() {
            self.selected_ir = Some(self.available_irs[0].clone());
        }
    }

    pub fn set_selected_ir(&mut self, ir: Option<String>) {
        self.selected_ir = ir;
    }

    pub const fn set_bypassed(&mut self, bypassed: bool) {
        self.bypassed = bypassed;
    }

    pub const fn set_gain(&mut self, gain: f32) {
        self.gain = gain;
    }

    pub fn get_selected_ir(&self) -> Option<String> {
        self.selected_ir.clone()
    }

    pub const fn is_bypassed(&self) -> bool {
        self.bypassed
    }

    pub const fn get_gain(&self) -> f32 {
        self.gain
    }

    pub fn view(&self) -> Element<'static, Message> {
        let ir_selector = labeled_picker(
            tr!(ir),
            self.available_irs.clone(),
            self.selected_ir.clone(),
            Message::IrSelected,
        );

        let bypass_control = checkbox(self.bypassed)
            .label(tr!(bypassed))
            .on_toggle(Message::IrBypassed)
            .style(theme::checkbox);

        // Shown in dB over the same range as the plugin's host parameter; 0 dB is unity.
        // `max(0.0)`: a negative gain from a hand-edited preset would otherwise show as NaN.
        let gain_db = (20.0 * self.gain.max(0.0).log10()).clamp(IR_GAIN_MIN_DB, IR_GAIN_MAX_DB);
        let gain_label = format!("{}:", tr!(level));
        let gain_control = row![
            text(gain_label)
                .width(LABEL_COLUMN)
                .style(theme::text_label),
            slider(IR_GAIN_MIN_DB..=IR_GAIN_MAX_DB, gain_db, |db| {
                Message::IrGainChanged(10.0_f32.powf(db / 20.0))
            })
            .width(Length::Fill)
            .height(SLIDER_HEIGHT)
            .step(0.5_f32)
            .style(theme::slider),
            text(format!("{gain_db:+.1} dB"))
                .width(VALUE_COLUMN)
                .align_x(Alignment::End)
                .style(theme::text_title),
        ]
        .height(ROW_HEIGHT)
        .align_y(Alignment::Center);

        let status = if self.bypassed {
            let bypassed_status = format!("({})", tr!(bypassed));
            text(bypassed_status)
                .size(TEXT_SIZE_INFO)
                .style(theme::text_meta)
        } else if let Some(ref ir_name) = self.selected_ir {
            text(format!("{} {}", tr!(active), ir_name))
                .size(TEXT_SIZE_INFO)
                .style(theme::text_meta)
        } else {
            text(tr!(no_ir_loaded))
                .size(TEXT_SIZE_INFO)
                .style(theme::text_warning)
        };

        let content = column![
            section_title(tr!(cabinet_ir)),
            ir_selector,
            gain_control,
            bypass_control,
            status,
        ]
        .spacing(SPACING_NORMAL);

        section_container(content.into())
    }
}
