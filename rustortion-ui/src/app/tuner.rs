use iced::time::{self, Duration};
use iced::{Element, Subscription};

use super::SharedApp;
use crate::backend::ParamBackend;
use crate::components::dialogs::common::over;
use crate::messages::{Message, TunerMessage};

/// How often the open sheet asks the backend for a reading.
const TUNER_POLL_INTERVAL: Duration = Duration::from_millis(20);

impl<B: ParamBackend> SharedApp<B> {
    /// Toggle opens or closes the sheet and turns the tuner (and its mute) on or off with it.
    pub(super) fn handle_tuner(&mut self, message: TunerMessage) {
        match message {
            TunerMessage::Toggle => {
                if self.tuner.toggle() {
                    // Drained first, so the first reading is from after the click.
                    self.backend.reset_tuner();
                    self.backend.set_tuner_enabled(true);
                } else {
                    self.backend.set_tuner_enabled(false);
                }
            }
            TunerMessage::Update => {
                if self.tuner.is_open() {
                    self.tuner.show(self.backend.tuner_info());
                }
            }
        }
    }

    /// `root` under the open sheet; a scrim click does what Esc does, closing it (SE-9a).
    pub(super) fn with_tuner_sheet<'a>(&self, root: Element<'a, Message>) -> Element<'a, Message> {
        match self.tuner.view() {
            Some(sheet) => over(
                root,
                sheet.map(Message::Tuner),
                Message::Tuner(TunerMessage::Toggle),
            ),
            None => root,
        }
    }

    pub(super) fn tuner_subscription(&self) -> Subscription<Message> {
        if self.tuner.is_open() {
            time::every(TUNER_POLL_INTERVAL).map(|_| Message::Tuner(TunerMessage::Update))
        } else {
            Subscription::none()
        }
    }
}
