use iced::widget::{button, container, row, text};
use iced::{Alignment, Element, Length};

use crate::messages::{Message, NamTabMessage};
use crate::stages::StageConfig;
use crate::tabs::{Tab, tab_for_stage};
use crate::theme::{self, Palette};
use rustortion_core::preset::InputFilterConfig;

const fn stage_abbreviation(cfg: &StageConfig) -> &'static str {
    match cfg {
        StageConfig::Preamp(_) => "Pre",
        StageConfig::Compressor(_) => "Cmp",
        StageConfig::ToneStack(_) => "TS",
        StageConfig::PowerAmp(_) => "PA",
        StageConfig::Level(_) => "Lvl",
        StageConfig::NoiseGate(_) => "NG",
        StageConfig::MultibandSaturator(_) => "MBS",
        StageConfig::Nam(_) => "NAM",
        StageConfig::Delay(_) => "Dly",
        StageConfig::Reverb(_) => "Rev",
        StageConfig::Eq(_) => "EQ",
        StageConfig::Tremolo(_) => "Trm",
    }
}

/// Text blocks with no box, even on hover (T-9): the open tab's stages bright, bypassed ones
/// dim; a hovered word brightens instead, like a tab.
fn block_style(
    is_active_tab: bool,
    bypassed: bool,
) -> impl Fn(&iced::Theme, iced::widget::button::Status) -> iced::widget::button::Style {
    move |theme: &iced::Theme, status| {
        let p = Palette::of(theme);
        let hovered = matches!(
            status,
            iced::widget::button::Status::Hovered | iced::widget::button::Status::Pressed
        );
        let text_color = match (bypassed, is_active_tab || hovered) {
            (true, _) => p.disabled,
            (false, true) => p.title,
            (false, false) => p.text,
        };
        iced::widget::button::Style {
            text_color,
            background: None,
            border: iced::Border::default().rounded(theme::RADIUS),
            ..iced::widget::button::Style::default()
        }
    }
}

fn fixed_block_style(
    theme: &iced::Theme,
    _status: iced::widget::button::Status,
) -> iced::widget::button::Style {
    iced::widget::button::Style {
        text_color: Palette::of(theme).meta,
        ..iced::widget::button::Style::default()
    }
}

pub fn view<'a>(
    stages: &'a [StageConfig],
    input_filters: &InputFilterConfig,
    active_tab: Tab,
) -> Element<'a, Message> {
    let mut chain = row![].spacing(2).align_y(Alignment::Center);

    // IN block
    chain = chain.push(
        button(text("IN").size(11))
            .style(fixed_block_style)
            .padding([2, 6]),
    );

    chain = chain.push(text("\u{2192}").size(11));

    // HP/LP block
    let filter_label = match (input_filters.hp_enabled, input_filters.lp_enabled) {
        (true, true) => "HP/LP",
        (true, false) => "HP",
        (false, true) => "LP",
        (false, false) => "-",
    };
    let io_active = active_tab == Tab::Io;
    chain = chain.push(
        button(text(filter_label).size(11))
            .on_press(Message::TabSelected(Tab::Io))
            .style(block_style(io_active, false))
            .padding([2, 6]),
    );

    // Stage blocks
    for (idx, stage) in stages.iter().enumerate() {
        chain = chain.push(text("\u{2192}").size(11));
        let abbr = stage_abbreviation(stage);
        let tab = tab_for_stage(stage);
        let is_active = active_tab == tab;
        let bypassed = stage.bypassed();
        // A NAM block opens its own stage; the rest just switch tabs.
        let on_press = if matches!(stage, StageConfig::Nam(_)) {
            Message::Nam(NamTabMessage::OpenStage(idx))
        } else {
            Message::TabSelected(tab)
        };
        chain = chain.push(
            button(text(abbr).size(11))
                .on_press(on_press)
                .style(block_style(is_active, bypassed))
                .padding([2, 6]),
        );
    }

    chain = chain.push(text("\u{2192}").size(11));

    // CAB block
    let cab_active = active_tab == Tab::Cabinet;
    chain = chain.push(
        button(text("CAB").size(11))
            .on_press(Message::TabSelected(Tab::Cabinet))
            .style(block_style(cab_active, false))
            .padding([2, 6]),
    );

    chain = chain.push(text("\u{2192}").size(11));

    // OUT block
    chain = chain.push(
        button(text("OUT").size(11))
            .style(fixed_block_style)
            .padding([2, 6]),
    );

    container(chain)
        .width(Length::Fill)
        .center_x(Length::Fill)
        .padding([5, 10])
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::widget::button::Status;

    #[test]
    fn chain_blocks_have_no_hover_box_and_brighten_instead() {
        // RL-2 T-9 / H-15, Rail: no background in any state; a hovered word takes #ecebe8.
        let theme = crate::theme::ColorTheme::Rail.theme();
        let style = block_style(false, false);
        for status in [Status::Active, Status::Hovered, Status::Pressed] {
            assert_eq!(style(&theme, status).background, None, "{status:?}");
        }
        assert_eq!(
            style(&theme, Status::Active).text_color,
            iced::Color::from_rgb8(0xb9, 0xb7, 0xb1)
        );
        assert_eq!(
            style(&theme, Status::Hovered).text_color,
            iced::Color::from_rgb8(0xec, 0xeb, 0xe8)
        );
    }
}
