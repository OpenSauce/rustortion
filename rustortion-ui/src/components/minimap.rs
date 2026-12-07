//! The footer chain: one word per block with "›" between, wrapping (RL-2 T-6 … T-9).

use std::borrow::Cow;

use iced::widget::{Row, button, container, row, rule, stack, text};
use iced::{Alignment, Color, Element, Length};

use crate::messages::{Message, NamTabMessage};
use crate::stages::StageConfig;
use crate::tabs::{Tab, tab_for_stage};
use crate::theme::{self, HAIRLINE, Palette, SPACE_XXS, TYPE_TITLE};
use rustortion_core::amp::stages::nam::NamConfig;
use rustortion_core::preset::InputFilterConfig;

/// One chain line; the footer grows by this plus the line gap per wrapped line (T-8).
///
/// Words stay 18 px tall and rely on WCAG 2.5.8's spacing exception: "›" and its pads keep
/// word centres on a line ≥ 24 px apart (wrapped lines are only 20 px apart).
pub const CHAIN_LINE: f32 = 18.0;
/// Space either side of "›".
const SEPARATOR_PAD: f32 = 5.0;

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

/// What the chain shows beyond the stages themselves; all of it the GUI already knows (T-7).
pub struct ChainFacts<'a> {
    pub stages: &'a [StageConfig],
    pub input_filters: &'a InputFilterConfig,
    pub active_tab: Tab,
    /// Device rate × oversampling, the rate a NAM model must match.
    pub engine_rate: u32,
    /// A model's native rate; `None` when no model by that name is loaded.
    pub model_rate: &'a dyn Fn(&str) -> Option<u32>,
    pub ir_loaded: bool,
    pub ir_bypassed: bool,
}

/// How a block is drawn (T-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockState {
    /// IN and OUT: text, not clickable.
    Fixed,
    /// On the open tab.
    Open,
    /// On another tab.
    Other,
    /// Off, whichever tab: a bypassed stage, or CAB with the IR bypassed.
    Bypassed,
    /// Cannot run as set: a NAM model missing or at another rate, CAB with no IR.
    Warning,
}

/// Bypassed wins (a stage out of the signal path cannot be wrong), then a warning, then the tab.
pub const fn block_state(open_tab: bool, bypassed: bool, warning: bool) -> BlockState {
    match (bypassed, warning, open_tab) {
        (true, _, _) => BlockState::Bypassed,
        (false, true, _) => BlockState::Warning,
        (false, false, true) => BlockState::Open,
        (false, false, false) => BlockState::Other,
    }
}

/// A word's colour; a hovered word of another tab brightens like a tab (T-9).
pub const fn block_color(state: BlockState, hovered: bool, p: &Palette) -> Color {
    match state {
        BlockState::Open => p.title,
        BlockState::Other if hovered => p.text,
        BlockState::Other | BlockState::Fixed => p.meta,
        // Struck through as well, so "off" is not colour alone (IX-2).
        BlockState::Bypassed => p.meta,
        BlockState::Warning => p.warning,
    }
}

/// A clickable word: no box in any state, so every line starts exactly on the edge (T-9).
fn block_style(state: BlockState) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            text_color: block_color(state, hovered, &Palette::of(theme)),
            ..button::Style::default()
        }
    }
}

/// A NAM stage warns when its model is not loaded or runs at another rate than the engine.
pub fn nam_warns(
    cfg: &NamConfig,
    engine_rate: u32,
    model_rate: &dyn Fn(&str) -> Option<u32>,
) -> bool {
    // Same tolerance as the NAM tab's rate check.
    cfg.model_name
        .as_deref()
        .is_some_and(|key| model_rate(key).is_none_or(|rate| rate.abs_diff(engine_rate) > 1))
}

/// One word of the chain.
#[derive(Debug, Clone)]
pub struct Block {
    pub label: &'static str,
    pub state: BlockState,
    /// `None` for IN and OUT, which are text.
    pub on_press: Option<Message>,
}

/// Every block, IN to OUT, in signal order.
pub fn blocks(facts: &ChainFacts<'_>) -> Vec<Block> {
    let tab_block = |label, tab, bypassed, warning, on_press| Block {
        label,
        state: block_state(facts.active_tab == tab, bypassed, warning),
        on_press: Some(on_press),
    };
    // With both filters off the word is left out (user decision, replacing IN-4's `-`).
    let filter_label = match (
        facts.input_filters.hp_enabled,
        facts.input_filters.lp_enabled,
    ) {
        (true, true) => Some("HP/LP"),
        (true, false) => Some("HP"),
        (false, true) => Some("LP"),
        (false, false) => None,
    };

    let mut out = Vec::with_capacity(facts.stages.len() + 4);
    out.push(Block {
        label: "IN",
        state: BlockState::Fixed,
        on_press: None,
    });
    if let Some(label) = filter_label {
        out.push(tab_block(
            label,
            Tab::Io,
            false,
            false,
            Message::TabSelected(Tab::Io),
        ));
    }
    for (idx, stage) in facts.stages.iter().enumerate() {
        let tab = tab_for_stage(stage);
        // A NAM block opens its own stage; the rest just switch tabs.
        let (warning, on_press) = match stage {
            StageConfig::Nam(cfg) => (
                nam_warns(cfg, facts.engine_rate, facts.model_rate),
                Message::Nam(NamTabMessage::OpenStage(idx)),
            ),
            _ => (false, Message::TabSelected(tab)),
        };
        out.push(tab_block(
            stage_abbreviation(stage),
            tab,
            stage.bypassed(),
            warning,
            on_press,
        ));
    }
    out.push(tab_block(
        "CAB",
        Tab::Cabinet,
        facts.ir_bypassed,
        !facts.ir_loaded,
        Message::TabSelected(Tab::Cabinet),
    ));
    out.push(Block {
        label: "OUT",
        state: BlockState::Fixed,
        on_press: None,
    });
    out
}

/// The word a block shows: a warning ends in "!", so it is not colour alone (WCAG 1.4.1).
pub fn shown_label(label: &'static str, state: BlockState) -> Cow<'static, str> {
    if state == BlockState::Warning {
        Cow::Owned(format!("{label}!"))
    } else {
        Cow::Borrowed(label)
    }
}

fn word(label: impl text::IntoFragment<'static>) -> iced::widget::Text<'static> {
    text(label)
        .size(TYPE_TITLE)
        .line_height(text::LineHeight::Absolute(CHAIN_LINE.into()))
        .wrapping(text::Wrapping::None)
}

/// A block's word; a bypassed one with a 1 px line through it, as wide as the word.
fn block_word(label: &'static str, state: BlockState) -> Element<'static, Message> {
    let word = word(shown_label(label, state));
    if state == BlockState::Bypassed {
        stack![
            word,
            container(rule::horizontal(HAIRLINE).style(theme::strike)).center_y(Length::Fill)
        ]
        .into()
    } else {
        word.into()
    }
}

/// The chain as plain words that wrap (T-8); it fills the width it is given.
pub fn view(blocks: Vec<Block>) -> Element<'static, Message> {
    let last = blocks.len().saturating_sub(1);
    let units = blocks.into_iter().enumerate().map(|(i, block)| {
        let state = block.state;
        let label: Element<'static, Message> = match block.on_press {
            Some(on_press) => button(block_word(block.label, state))
                .padding(0)
                .on_press(on_press)
                .style(block_style(state))
                .into(),
            None => word(block.label)
                .style(move |theme: &iced::Theme| text::Style {
                    color: Some(block_color(state, false, &Palette::of(theme))),
                })
                .into(),
        };
        // "word ›" is one unit, so a line ends with its "›" and the next starts with a word.
        let mut unit = row![label].align_y(Alignment::Center);
        if i < last {
            unit = unit.push(
                container(word("\u{203a}").style(|theme: &iced::Theme| text::Style {
                    color: Some(Palette::of(theme).disabled),
                }))
                .padding([0.0, SEPARATOR_PAD]),
            );
        }
        unit.into()
    });

    Row::with_children(units)
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .wrap()
        .vertical_spacing(SPACE_XXS)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stages::StageType;

    // Rail roles from DS-1 §3 / RL-2 H-4.
    const TITLE: Color = Color::from_rgb8(0xec, 0xeb, 0xe8);
    const TEXT: Color = Color::from_rgb8(0xb9, 0xb7, 0xb1);
    const META: Color = Color::from_rgb8(0x8a, 0x88, 0x82);
    const WARNING: Color = Color::from_rgb8(0xe3, 0xc0, 0x4a);

    fn rail() -> Palette {
        Palette::of(&crate::theme::ColorTheme::Rail.theme())
    }

    #[test]
    fn block_state_table() {
        use BlockState::{Bypassed, Open, Other, Warning};
        // (open tab, bypassed, warning) → state (T-6, T-7).
        for (open, bypassed, warning, expected) in [
            (true, false, false, Open),
            (false, false, false, Other),
            (true, true, false, Bypassed),
            (false, true, false, Bypassed),
            (true, false, true, Warning),
            (false, false, true, Warning),
            (true, true, true, Bypassed),
            (false, true, true, Bypassed),
        ] {
            assert_eq!(
                block_state(open, bypassed, warning),
                expected,
                "open {open} bypassed {bypassed} warning {warning}"
            );
        }
    }

    #[test]
    fn block_colours_follow_t6_and_hover_brightens_only_other_tabs() {
        let p = rail();
        for (state, hovered, expected) in [
            (BlockState::Open, false, TITLE),
            (BlockState::Open, true, TITLE),
            (BlockState::Other, false, META),
            (BlockState::Other, true, TEXT),
            // IX-2: meta (4.5:1), with a strike, instead of the disabled colour (2.5:1).
            (BlockState::Bypassed, false, META),
            (BlockState::Bypassed, true, META),
            (BlockState::Warning, false, WARNING),
            (BlockState::Fixed, false, META),
        ] {
            assert_eq!(
                block_color(state, hovered, &p),
                expected,
                "{state:?} {hovered}"
            );
        }
    }

    #[test]
    fn only_a_warning_word_gets_an_exclamation_mark() {
        // IX-2, WCAG 1.4.1: warning is not colour alone.
        assert_eq!(shown_label("CAB", BlockState::Warning), "CAB!");
        for state in [
            BlockState::Open,
            BlockState::Other,
            BlockState::Fixed,
            BlockState::Bypassed,
        ] {
            assert_eq!(shown_label("CAB", state), "CAB", "{state:?}");
        }
    }

    #[test]
    fn chain_words_have_no_hover_box() {
        let theme = crate::theme::ColorTheme::Rail.theme();
        let style = block_style(BlockState::Other);
        for status in [
            button::Status::Active,
            button::Status::Hovered,
            button::Status::Pressed,
        ] {
            assert_eq!(style(&theme, status).background, None, "{status:?}");
        }
        assert_eq!(style(&theme, button::Status::Hovered).text_color, TEXT);
    }

    fn nam(model: Option<&str>) -> StageConfig {
        StageConfig::Nam(NamConfig {
            model_name: model.map(str::to_owned),
            ..NamConfig::default()
        })
    }

    /// "good" is loaded at 48 kHz, "slow" at 44.1 kHz; nothing else is loaded.
    fn rates(key: &str) -> Option<u32> {
        match key {
            "good" => Some(48_000),
            "slow" => Some(44_100),
            _ => None,
        }
    }

    fn chain_blocks(
        stages: &[StageConfig],
        active_tab: Tab,
        ir_loaded: bool,
        ir_bypassed: bool,
    ) -> Vec<Block> {
        blocks(&ChainFacts {
            stages,
            input_filters: &InputFilterConfig::default(),
            active_tab,
            engine_rate: 48_000,
            model_rate: &rates,
            ir_loaded,
            ir_bypassed,
        })
    }

    #[test]
    fn a_nam_block_warns_when_its_model_is_missing_or_at_another_rate() {
        let stages = [
            nam(Some("good")),
            nam(Some("gone")),
            nam(Some("slow")),
            nam(None),
        ];
        let b = chain_blocks(&stages, Tab::Amp, true, false);
        let states: Vec<_> = b[2..6].iter().map(|b| b.state).collect();
        assert_eq!(
            states,
            [
                BlockState::Other,
                BlockState::Warning,
                BlockState::Warning,
                BlockState::Other
            ]
        );
        // A 1 Hz rounding difference is not a mismatch.
        assert!(!nam_warns(
            &NamConfig {
                model_name: Some("good".into()),
                ..NamConfig::default()
            },
            48_001,
            &rates
        ));
    }

    #[test]
    fn cab_warns_with_no_ir_and_dims_when_the_ir_is_bypassed() {
        let cab = |loaded, bypassed, tab| {
            chain_blocks(&[], tab, loaded, bypassed)
                .into_iter()
                .find(|b| b.label == "CAB")
                .expect("CAB block")
                .state
        };
        assert_eq!(cab(true, false, Tab::Amp), BlockState::Other);
        assert_eq!(cab(true, false, Tab::Cabinet), BlockState::Open);
        assert_eq!(cab(false, false, Tab::Cabinet), BlockState::Warning);
        assert_eq!(cab(true, true, Tab::Cabinet), BlockState::Bypassed);
    }

    #[test]
    fn bypassed_stages_are_dim_on_the_open_tab_too() {
        let mut pre = StageConfig::from(StageType::Preamp);
        pre.set_bypassed(true);
        let b = chain_blocks(&[pre], Tab::Amp, true, false);
        assert_eq!(b[2].label, "Pre");
        assert_eq!(b[2].state, BlockState::Bypassed);
    }

    #[test]
    fn the_filter_word_names_the_filters_on_and_is_left_out_when_both_are_off() {
        // User decision (supersedes IN-4's `-`): both off → no word, so no extra `›` either.
        let stages = [StageConfig::from(StageType::NoiseGate)];
        let labels = |hp_enabled, lp_enabled| -> Vec<&str> {
            let filters = InputFilterConfig {
                hp_enabled,
                lp_enabled,
                ..InputFilterConfig::default()
            };
            blocks(&ChainFacts {
                stages: &stages,
                input_filters: &filters,
                active_tab: Tab::Amp,
                engine_rate: 48_000,
                model_rate: &rates,
                ir_loaded: true,
                ir_bypassed: false,
            })
            .iter()
            .map(|b| b.label)
            .collect()
        };
        assert_eq!(labels(true, true), ["IN", "HP/LP", "NG", "CAB", "OUT"]);
        assert_eq!(labels(true, false), ["IN", "HP", "NG", "CAB", "OUT"]);
        assert_eq!(labels(false, true), ["IN", "LP", "NG", "CAB", "OUT"]);
        assert_eq!(labels(false, false), ["IN", "NG", "CAB", "OUT"]);
    }

    #[test]
    fn blocks_run_in_to_out_and_clicks_send_the_same_messages() {
        let stages = [
            StageConfig::from(StageType::NoiseGate),
            nam(Some("good")),
            StageConfig::from(StageType::Delay),
        ];
        let b = chain_blocks(&stages, Tab::Amp, true, false);
        let labels: Vec<_> = b.iter().map(|b| b.label).collect();
        // Both input filters are on by default.
        assert_eq!(labels, ["IN", "HP/LP", "NG", "NAM", "Dly", "CAB", "OUT"]);

        assert!(b[0].on_press.is_none() && b[6].on_press.is_none());
        assert_eq!(b[0].state, BlockState::Fixed);
        assert!(matches!(b[1].on_press, Some(Message::TabSelected(Tab::Io))));
        assert!(matches!(
            b[2].on_press,
            Some(Message::TabSelected(Tab::Amp))
        ));
        assert!(matches!(
            b[3].on_press,
            Some(Message::Nam(NamTabMessage::OpenStage(1)))
        ));
        assert!(matches!(
            b[4].on_press,
            Some(Message::TabSelected(Tab::Effects))
        ));
        assert!(matches!(
            b[5].on_press,
            Some(Message::TabSelected(Tab::Cabinet))
        ));
        // Open tab bright, others quiet.
        assert_eq!(b[2].state, BlockState::Open);
        assert_eq!(b[4].state, BlockState::Other);
    }
}
