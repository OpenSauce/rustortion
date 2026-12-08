//! The Tuner sheet (RL-2 §D-8), its state and its cents bar, drawn with widgets (F-7).
//! `SharedApp` owns it in both hosts (TUNER-P).

use iced::widget::{Space, column, container, row, stack, text};
use iced::{Alignment, Element, Length};
use rustortion_core::tuner::TunerInfo;

use super::common::{ROW_INSET, Sheet};
use crate::font::HEAD_FONT;
use crate::messages::TunerMessage;
use crate::theme::{
    self, HEADER_LABEL_COLUMN, SLIDER_HEIGHT, SPACE_M, SPACE_XS, TUNER_SHEET_WIDTH, TYPE_BODY,
    TYPE_META,
};
use crate::tr;

const NOTE_SIZE: f32 = 96.0;
const CENTS_SIZE: f32 = 20.0;
const STATUS_SIZE: f32 = 16.0;
/// The bar's track, centre tick and marker (F-7).
const TRACK: f32 = 2.0;
const TICK_WIDTH: f32 = 1.0;
const MARKER_WIDTH: f32 = 4.0;
/// Cents shown either side of centre.
const RANGE_CENTS: f32 = 50.0;
/// FLAT and SHARP sit in cells this wide at the bar's ends.
const END_LABEL: f32 = HEADER_LABEL_COLUMN;
/// The marker's position in portions; fine enough for a sub-pixel step on a 300 px bar.
const PORTIONS: f32 = 1000.0;

/// Whether the sheet is open and the reading it shows.
#[derive(Debug, Default)]
pub struct TunerSheet {
    open: bool,
    info: TunerInfo,
}

impl TunerSheet {
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Open with a blank reading, or close. Returns whether it is now open.
    pub fn toggle(&mut self) -> bool {
        self.open = !self.open;
        self.info = TunerInfo::default();
        self.open
    }

    /// The reading a poll returned; `None` (no running tuner) blanks it.
    pub fn show(&mut self, info: Option<TunerInfo>) {
        self.info = info.unwrap_or_default();
    }

    pub const fn info(&self) -> &TunerInfo {
        &self.info
    }

    pub fn view<'a>(&self) -> Option<Element<'a, TunerMessage>> {
        self.open.then(|| view(&self.info))
    }
}

/// Where the marker sits along the bar: 0 at −50 cents (FLAT), 1 at +50 (SHARP).
pub fn marker_fraction(cents: f32) -> f32 {
    if cents.is_finite() {
        (cents.clamp(-RANGE_CENTS, RANGE_CENTS) + RANGE_CENTS) / (2.0 * RANGE_CENTS)
    } else {
        0.5
    }
}

/// Green within 5 cents, yellow within 20, red beyond (the built thresholds).
fn cents_style(cents: f32) -> fn(&iced::Theme) -> text::Style {
    if cents.abs() < 5.0 {
        theme::text_success
    } else if cents.abs() < 20.0 {
        theme::text_warning
    } else {
        theme::text_danger
    }
}

/// A space `portion` of the bar wide; a zero portion must be zero wide, not Shrink.
fn spread<'a>(portion: f32) -> Element<'a, TunerMessage> {
    let width = if portion >= 1.0 {
        Length::FillPortion(portion as u16)
    } else {
        Length::Fixed(0.0)
    };
    Space::new().width(width).into()
}

/// Track, centre tick and (when there is a reading) the marker, FLAT and SHARP at the ends.
fn cents_bar<'a>(cents: Option<f32>) -> Element<'a, TunerMessage> {
    let track = container(
        container(Space::new().width(Length::Fill).height(TRACK)).style(|t: &iced::Theme| {
            iced::widget::container::Style::default().background(theme::Palette::of(t).track)
        }),
    )
    .center_y(SLIDER_HEIGHT);
    let tick = container(
        container(Space::new().width(TICK_WIDTH).height(SLIDER_HEIGHT)).style(|t: &iced::Theme| {
            iced::widget::container::Style::default().background(theme::Palette::of(t).meta)
        }),
    )
    .center_x(Length::Fill);
    let mut bar = stack![track, tick].width(Length::Fill);
    if let Some(cents) = cents {
        let at = (marker_fraction(cents) * PORTIONS).round();
        let color = cents_style(cents);
        let marker = container(Space::new().width(MARKER_WIDTH).height(SLIDER_HEIGHT)).style(
            move |t: &iced::Theme| {
                iced::widget::container::Style::default().background(
                    color(t)
                        .color
                        .unwrap_or_else(|| theme::Palette::of(t).title),
                )
            },
        );
        bar = bar.push(row![spread(at), marker, spread(PORTIONS - at)]);
    }
    let end = |label: &'a str| text(label).size(TYPE_META).style(theme::text_meta);
    row![
        end(tr!(flat)).width(END_LABEL),
        bar,
        end(tr!(sharp)).width(END_LABEL).align_x(Alignment::End),
    ]
    .align_y(Alignment::Center)
    .padding([0.0, ROW_INSET])
    .into()
}

/// The sheet: note, frequency, cents bar, cents and status, centred (D-8).
pub fn view<'a>(info: &TunerInfo) -> Element<'a, TunerMessage> {
    let note = match &info.note {
        Some(note) => text(note.clone()).style(if info.in_tune {
            theme::text_success
        } else {
            theme::text_title
        }),
        None => text("--").style(theme::text_disabled),
    };
    let frequency = info.frequency.map_or_else(
        || format!("--.- {}", tr!(hz)),
        |f| format!("{f:.1} {}", tr!(hz)),
    );
    let cents = match info.cents_off {
        Some(c) if c >= 0.0 => text(format!("+{c:.0}\u{00a2}")).style(cents_style(c)),
        Some(c) => text(format!("{c:.0}\u{00a2}")).style(cents_style(c)),
        None => text("--\u{00a2}").style(theme::text_disabled),
    };
    let status = if info.in_tune {
        text(format!("{} \u{2713}", tr!(in_tune))).style(theme::text_success)
    } else if info.cents_off.is_some() {
        text(tr!(adjust)).style(theme::text_warning)
    } else {
        text(tr!(play_a_note)).style(theme::text_meta)
    };

    let body = column![
        note.size(NOTE_SIZE).font(HEAD_FONT),
        text(frequency).size(TYPE_BODY).style(theme::text_meta),
        Space::new().height(SPACE_M),
        cents_bar(info.cents_off),
        Space::new().height(SPACE_M),
        cents.size(CENTS_SIZE),
        Space::new().height(SPACE_M),
        status.size(STATUS_SIZE),
        Space::new().height(SPACE_XS),
    ]
    .align_x(Alignment::Center)
    .width(Length::Fill);

    Sheet::new(TUNER_SHEET_WIDTH, tr!(tuner_title), TunerMessage::Toggle)
        .gap(SPACE_M)
        .flowing(body)
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_spans_flat_to_sharp_and_clamps_beyond() {
        // F-7: −50 cents at the FLAT end, centre at 0, +50 at the SHARP end.
        assert_eq!(marker_fraction(-50.0), 0.0);
        assert_eq!(marker_fraction(0.0), 0.5);
        assert_eq!(marker_fraction(50.0), 1.0);
        assert_eq!(marker_fraction(25.0), 0.75);
        assert_eq!(marker_fraction(-80.0), 0.0);
        assert_eq!(marker_fraction(120.0), 1.0);
        assert_eq!(marker_fraction(f32::NAN), 0.5);
    }
}
