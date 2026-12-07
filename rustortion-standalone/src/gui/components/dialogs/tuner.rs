use iced::Element;

use rustortion_core::tuner::TunerInfo;
use rustortion_ui::components::dialogs::tuner;
use rustortion_ui::messages::TunerMessage;

pub struct TunerDisplay {
    info: TunerInfo,
    show_dialog: bool,
}

impl Default for TunerDisplay {
    fn default() -> Self {
        Self::new()
    }
}

impl TunerDisplay {
    pub fn new() -> Self {
        Self {
            info: TunerInfo::default(),
            show_dialog: false,
        }
    }

    pub fn show(&mut self) {
        self.show_dialog = true;
        self.info = TunerInfo::default();
    }

    pub const fn hide(&mut self) {
        self.show_dialog = false;
    }

    pub const fn is_visible(&self) -> bool {
        self.show_dialog
    }

    pub fn update(&mut self, info: TunerInfo) {
        self.info = info;
    }

    pub fn view(&self) -> Option<Element<'_, TunerMessage>> {
        self.show_dialog.then(|| tuner::view(&self.info))
    }
}
