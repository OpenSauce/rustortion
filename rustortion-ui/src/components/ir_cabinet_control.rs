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

/// Whether the selected IR is in the list (C-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrStatus {
    NoneSelected,
    /// Not in a complete list: the engine cannot load it.
    Missing,
    /// In the list, or the list is not complete yet (a plugin before activation).
    Present,
}

pub struct IrCabinetControl {
    available_irs: Vec<String>,
    selected_ir: Option<String>,
    bypassed: bool,
    gain: f32,
    /// The list holds every IR the engine can load; until then nothing counts as missing.
    list_complete: bool,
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
            list_complete: false,
        }
    }

    /// The initial fetch; picks the first IR when none is selected. `complete` is
    /// `ParamBackend::ir_list_complete`, read before the list.
    pub fn set_available_irs(&mut self, irs: Vec<String>, complete: bool) {
        self.replace_available_irs(irs, complete);
        if self.selected_ir.is_none() && !self.available_irs.is_empty() {
            self.selected_ir = Some(self.available_irs[0].clone());
        }
    }

    /// A re-fetch: the selection stays, since the engine is not told of any change (LB-5).
    pub fn replace_available_irs(&mut self, irs: Vec<String>, complete: bool) {
        self.available_irs = irs;
        self.list_complete = complete;
    }

    pub fn available_irs(&self) -> &[String] {
        &self.available_irs
    }

    pub const fn is_list_complete(&self) -> bool {
        self.list_complete
    }

    /// Missing only against a complete list (SG-14, C-10).
    pub fn ir_status(&self) -> IrStatus {
        match &self.selected_ir {
            None => IrStatus::NoneSelected,
            Some(name) if self.list_complete && !self.available_irs.contains(name) => {
                IrStatus::Missing
            }
            Some(_) => IrStatus::Present,
        }
    }

    /// The warning line under Level, if any (CA-1, CA-2).
    fn warning_line(&self) -> Option<String> {
        match self.ir_status() {
            IrStatus::NoneSelected => Some(tr!(no_ir_loaded).to_owned()),
            IrStatus::Missing => Some(format!(
                "{} · {}",
                tr!(nam_ir_not_found),
                tr!(nam_ir_previous_playing)
            )),
            IrStatus::Present => None,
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
    /// warning line when no IR is picked or the picked one is missing.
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
        // A missing name still shows as the pick list's selection (iced draws `selected` as is).
        if let Some(line) = self.warning_line() {
            body = body.push(
                text(line)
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

    /// A control fetched with `list` (complete or not), then given `selected` as a preset would.
    fn control(list: &[&str], complete: bool, selected: Option<&str>) -> IrCabinetControl {
        let mut c = IrCabinetControl::default();
        c.set_available_irs(list.iter().map(|&s| s.to_owned()).collect(), complete);
        c.set_selected_ir(selected.map(str::to_owned));
        c
    }

    #[test]
    fn ir_status_is_missing_only_against_a_complete_list() {
        // SG-14 / C-10: an incomplete list never makes a selected IR missing.
        let list = ["Factory/A", "User/B"];
        for (complete, selected, expected) in [
            (true, None, IrStatus::NoneSelected),
            (false, None, IrStatus::NoneSelected),
            (true, Some("User/B"), IrStatus::Present),
            (true, Some("User/Gone"), IrStatus::Missing),
            (false, Some("User/Gone"), IrStatus::Present),
        ] {
            let c = control(&list, complete, selected);
            assert_eq!(c.ir_status(), expected, "{complete} {selected:?}");
        }
    }

    #[test]
    fn the_initial_fetch_picks_the_first_ir_and_a_refetch_does_not() {
        let mut c = IrCabinetControl::default();
        c.set_available_irs(Vec::new(), false);
        c.replace_available_irs(vec!["Factory/A".to_owned()], true);
        assert_eq!(c.get_selected_ir(), None);
        assert!(c.is_list_complete());

        let mut c = IrCabinetControl::default();
        c.set_available_irs(vec!["Factory/A".to_owned()], true);
        assert_eq!(c.get_selected_ir().as_deref(), Some("Factory/A"));
    }

    #[test]
    fn the_line_under_level_names_each_problem() {
        // CA-1 / CA-2: the EN `no_ir_loaded`, and `nam_ir_not_found` · `nam_ir_previous_playing`.
        crate::i18n::set_language(crate::i18n::Language::English);
        let list = ["Factory/A"];
        assert_eq!(
            control(&list, true, None).warning_line().as_deref(),
            Some("No IR loaded")
        );
        assert_eq!(
            control(&list, true, Some("User/Gone"))
                .warning_line()
                .as_deref(),
            Some("IR not found · The previous cab may still be playing.")
        );
        assert_eq!(control(&list, true, Some("Factory/A")).warning_line(), None);
        assert_eq!(
            control(&list, false, Some("User/Gone")).warning_line(),
            None
        );
    }

    #[test]
    fn level_resets_to_unity() {
        // Unity gain is 0 dB on the Level slider.
        let spec = gain_spec();
        assert!(spec.default.abs() < 1e-6);
        assert!(spec.range().contains(&spec.default));
    }
}
