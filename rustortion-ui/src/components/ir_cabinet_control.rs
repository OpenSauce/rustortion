use iced::widget::{column, text};
use iced::{Alignment, Element};
use rustortion_core::ir::cabinet::{DEFAULT_IR_GAIN, IR_GAIN_MAX_DB, IR_GAIN_MIN_DB};

use crate::components::widgets::common::{SliderSpec, labeled_picker, labeled_slider, rail_unit};
use crate::messages::Message;
use crate::theme::{self, ColorTheme, ROW_GAP, ROW_HEIGHT};
use crate::tr;

/// The Level slider, in dB; Ctrl/Cmd-click puts it at the shipped IR gain.
fn gain_spec() -> SliderSpec {
    let default_db = 20.0 * DEFAULT_IR_GAIN.log10();
    SliderSpec::new(
        "/ir_gain_db",
        IR_GAIN_MIN_DB,
        IR_GAIN_MAX_DB,
        default_db,
        0.5,
    )
}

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

    /// What the power glyph sends: the bypass flipped, as the old "Bypassed" checkbox sent it.
    pub const fn power_message(&self) -> Message {
        Message::IrBypassed(!self.bypassed)
    }

    /// The cabinet as a rail unit (C-A): ⏻ "Cabinet IR", then the IR and Level rows, and a
    /// "No IR loaded" line in the warning colour when no IR is picked.
    pub fn view(&self, theme: ColorTheme) -> Element<'static, Message> {
        let ir_selector = labeled_picker(
            tr!(ir),
            self.available_irs.clone(),
            self.selected_ir.clone(),
            Message::IrSelected,
        );

        // Shown in dB over the same range as the plugin's host parameter; 0 dB is unity.
        // `max(0.0)`: a negative gain from a hand-edited preset would otherwise show as NaN.
        let gain_db = (20.0 * self.gain.max(0.0).log10()).clamp(IR_GAIN_MIN_DB, IR_GAIN_MAX_DB);
        let gain_control = labeled_slider(
            tr!(level),
            gain_spec(),
            gain_db,
            |db| Message::IrGainChanged(10.0_f32.powf(db / 20.0)),
            |db| format!("{db:+.1} dB"),
        );

        let mut body = column![ir_selector, gain_control].spacing(ROW_GAP);
        if self.selected_ir.is_none() {
            body = body.push(
                text(tr!(no_ir_loaded))
                    .height(ROW_HEIGHT)
                    .align_y(Alignment::Center)
                    .style(theme::text_warning),
            );
        }

        let tip = if self.bypassed {
            tr!(nam_enable_ir)
        } else {
            tr!(nam_bypass_ir)
        };
        rail_unit(
            tr!(cabinet_ir),
            self.bypassed,
            theme,
            (self.power_message(), tip),
            body.into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The state `message` leaves the control in, handled as `SharedApp::update` handles it.
    fn apply(control: &mut IrCabinetControl, message: &Message) {
        match message {
            Message::IrBypassed(bypassed) => control.set_bypassed(*bypassed),
            other => panic!("the power glyph sent {other:?}"),
        }
    }

    #[test]
    fn power_glyph_toggles_the_bypass_the_checkbox_toggled() {
        // C-A: same message as the old checkbox (`IrBypassed(!bypassed)`); accent means on.
        let mut control = IrCabinetControl::new(false, DEFAULT_IR_GAIN);
        let sent = control.power_message();
        assert!(matches!(sent, Message::IrBypassed(true)));
        apply(&mut control, &sent);
        assert!(control.is_bypassed());

        let sent = control.power_message();
        assert!(matches!(sent, Message::IrBypassed(false)));
        apply(&mut control, &sent);
        assert!(!control.is_bypassed());
    }

    #[test]
    fn level_resets_to_unity() {
        // Unity gain is 0 dB on the Level slider.
        let spec = gain_spec();
        assert!(spec.default.abs() < 1e-6);
        assert!(spec.range().contains(&spec.default));
    }
}
