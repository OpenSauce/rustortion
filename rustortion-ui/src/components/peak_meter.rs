use iced::widget::{container, row, rule, space, stack, text};
use iced::{Color, Element, Length, Theme};

use crate::components::widgets::common::{SPACING_NORMAL, TEXT_SIZE_INFO};
use crate::messages::Message;
use crate::theme::{self, HAIRLINE, HEADER_LABEL_COLUMN, METER_HEIGHT, Palette, TYPE_META};
use crate::tr;
use rustortion_core::audio::peak_meter::PeakMeterInfo;

const METER_WIDTH: f32 = 200.0;
/// The bar spans −60 … 0 dB; above −6 dB it turns hot.
const METER_FLOOR_DB: f32 = -60.0;
const HOT_DB: f32 = -6.0;
/// The −6 dB tick stands this far above and below the bar, so it shows on the window too.
const TICK_OVERHANG: f32 = 2.0;

/// Where `db` falls along the bar, from its left edge.
fn meter_x(db: f32) -> f32 {
    METER_WIDTH * ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)
}

/// A label drawn in a label column loses its trailing colon (§L).
pub fn without_colon(label: &str) -> &str {
    label.trim_end_matches([':', '\u{ff1a}'])
}

/// "Output" / "Preset" in the top bar's label column (T-1).
pub fn header_label(label: &str) -> iced::widget::Text<'_> {
    text(without_colon(label))
        .width(HEADER_LABEL_COLUMN)
        .wrapping(iced::widget::text::Wrapping::None)
        .style(theme::text_label)
}

/// Which semantic colour a reading takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Quiet,
    Normal,
    Hot,
    Over,
}

impl Level {
    fn color(self, theme: &Theme) -> Color {
        let p = Palette::of(theme);
        match self {
            Self::Quiet => p.meta,
            Self::Normal => p.success,
            Self::Hot => p.warning,
            Self::Over => p.danger,
        }
    }
}

pub struct PeakMeterDisplay {
    info: PeakMeterInfo,
    xrun_count: u64,
    cpu_load: f32,
}

impl Default for PeakMeterDisplay {
    fn default() -> Self {
        Self::new()
    }
}

impl PeakMeterDisplay {
    pub fn new() -> Self {
        Self {
            info: PeakMeterInfo::default(),
            xrun_count: 0,
            cpu_load: 0.0,
        }
    }

    pub const fn update(&mut self, info: PeakMeterInfo, xrun_count: u64, cpu_load: f32) {
        self.info = info;
        self.xrun_count = xrun_count;
        self.cpu_load = cpu_load;
    }

    pub fn view(&self) -> Element<'_, Message> {
        let level_width = meter_x(self.info.peak_db);

        let level = if self.info.is_clipping {
            Level::Over
        } else if self.info.peak_db > HOT_DB {
            Level::Hot
        } else {
            Level::Normal
        };

        let db_text = if self.info.peak_db > -100.0 {
            format!("{:+.1} {}", self.info.peak_db, tr!(db))
        } else {
            format!("-∞ {}", tr!(db))
        };

        let status_text = if self.info.is_clipping {
            text("CLIP!").size(TEXT_SIZE_INFO).style(theme::text_danger)
        } else {
            text("").size(TEXT_SIZE_INFO)
        };

        let meter = container(
            container(space().width(level_width).height(METER_HEIGHT))
                .style(move |t| container::Style::default().background(level.color(t))),
        )
        .width(Length::Fixed(METER_WIDTH))
        .height(Length::Fixed(METER_HEIGHT))
        .style(theme::track);
        // A 1 px tick at −6 dB, so the hot zone has a place and not only a colour (IX-2).
        let tick = row![
            space().width(meter_x(HOT_DB)),
            rule::vertical(HAIRLINE).style(theme::meter_tick),
        ];
        let meter = stack![
            container(meter)
                .height(2.0f32.mul_add(TICK_OVERHANG, METER_HEIGHT))
                .align_y(iced::Alignment::Center),
            tick,
        ];

        let readout = row![
            meter,
            text(db_text)
                .size(TYPE_META)
                .width(Length::Fixed(60.0))
                .style(move |t: &Theme| iced::widget::text::Style {
                    color: Some(if level == Level::Normal {
                        Palette::of(t).meta
                    } else {
                        level.color(t)
                    }),
                }),
            status_text,
        ]
        .spacing(SPACING_NORMAL)
        .align_y(iced::Alignment::Center);

        // T-1: the label column ends where the meter starts (74).
        row![header_label(tr!(output)), readout]
            .align_y(iced::Alignment::Center)
            .into()
    }

    pub fn view_status(&self) -> Element<'_, Message> {
        let xrun_level = if self.xrun_count > 0 {
            Level::Over
        } else {
            Level::Quiet
        };

        let cpu_level = if self.cpu_load > 80.0 {
            Level::Over
        } else if self.cpu_load > 50.0 {
            Level::Hot
        } else {
            Level::Quiet
        };

        let xrun_count = self.xrun_count;
        let cpu_load = self.cpu_load;

        row![
            text(format!("{} {xrun_count}", tr!(xruns)))
                .size(TYPE_META)
                .style(move |t: &Theme| iced::widget::text::Style {
                    color: Some(xrun_level.color(t)),
                }),
            text(format!("{} {cpu_load:.0}%", tr!(cpu)))
                .size(TYPE_META)
                .style(move |t: &Theme| iced::widget::text::Style {
                    color: Some(cpu_level.color(t)),
                }),
        ]
        .spacing(SPACING_NORMAL)
        .align_y(iced::Alignment::Center)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hot_tick_sits_at_minus_6_db_on_the_bar() {
        // −6 dB on a −60 … 0 dB bar 200 px wide: 54/60 of the way, 180 px.
        assert!((meter_x(HOT_DB) - 180.0).abs() < 1e-4);
        assert!((meter_x(-60.0)).abs() < 1e-4);
        assert!((meter_x(3.0) - 200.0).abs() < 1e-4);
    }

    #[test]
    fn header_labels_lose_their_trailing_colon() {
        assert_eq!(without_colon("Output:"), "Output");
        assert_eq!(without_colon("预设:"), "预设");
        assert_eq!(without_colon("输出\u{ff1a}"), "输出");
        assert_eq!(without_colon("Preset"), "Preset");
    }
}
