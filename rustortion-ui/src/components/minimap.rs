//! The chain line: one word per block, each followed by "›", wrapping (RL-2 T-6 … T-9,
//! RL-3 SG-9 … SG-17).

use std::borrow::Cow;

use iced::widget::text::Span;
use iced::widget::{Row, button, container, rich_text, row, span, text, tooltip};
use iced::{Alignment, Color, Element, Font, Length};

use crate::components::ir_cabinet_control::IrStatus;
use crate::components::nam_browser::status::NamStatus;
use crate::components::status_slot::HintKey;
use crate::components::widgets::common::{hint, tip};
use crate::messages::{Message, NamTabMessage};
use crate::stages::{StageConfig, stage_type_label};
use crate::tabs::{Tab, tab_for_stage};
use crate::theme::{Palette, SPACE_XXS, TYPE_TITLE};
use crate::tr;
use rustortion_core::amp::stages::nam::NamConfig;
use rustortion_core::preset::InputFilterConfig;

/// One chain line; the footer grows by this plus the line gap per wrapped line (SG-15).
///
/// Words stay 18 px tall and rely on WCAG 2.5.8's spacing exception: "›" and its pads keep
/// word centres on a line ≥ 24 px apart (wrapped lines are only 20 px apart).
pub const CHAIN_LINE: f32 = 18.0;
/// Space either side of "›".
const SEPARATOR_PAD: f32 = 5.0;
/// The status slot's key for the chain word at a position (SS-7).
pub const HINT_KEY: &str = "chain_word";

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
    /// The pitch shift in semitones; 0 leaves the Pitch word out (SG-10).
    pub pitch_semitones: i32,
    pub active_tab: Tab,
    /// The stage the NAM tab shows: on that tab its word and `CAB` are bright (SG-12, CH-1).
    pub focused_nam: Option<usize>,
    /// The shared NAM status (SG-13); the app asks the registry at the engine rate.
    pub nam_status: &'a dyn Fn(&NamConfig) -> NamStatus,
    /// CAB warns for no IR, or one missing from a complete list (SG-14).
    pub ir_status: IrStatus,
    pub ir_bypassed: bool,
}

/// How a word is drawn (T-6, SG-11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockState {
    /// On the open tab.
    Open,
    /// On another tab.
    Other,
    /// Off, whichever tab: a bypassed stage, or CAB with the IR bypassed.
    Bypassed,
    /// Cannot run as set: a NAM stage empty, missing its model or at another rate; CAB with
    /// no IR.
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

/// A word's colour; hovered, a word of another tab or a struck one brightens like a tab
/// (SG-17). Title and warning words keep theirs.
pub const fn block_color(state: BlockState, hovered: bool, p: &Palette) -> Color {
    match state {
        BlockState::Open => p.title,
        BlockState::Other | BlockState::Bypassed if hovered => p.text,
        // A bypassed word is struck through as well, so "off" is not colour alone (IX-2).
        BlockState::Other | BlockState::Bypassed => p.meta,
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

/// One word of the chain.
#[derive(Debug, Clone)]
pub struct Block {
    pub label: Cow<'static, str>,
    pub state: BlockState,
    pub on_press: Message,
    /// The status slot's text while the pointer is on the word. `None` on a warning word,
    /// which has its tooltip instead: a control has one or the other, never both.
    pub hint: Option<String>,
    /// A warning word's tooltip: why it cannot run.
    pub tooltip: Option<&'static str>,
}

impl Block {
    /// `title` names the word in the slot; `problem` is why it cannot run, if it cannot.
    fn new(
        label: impl Into<Cow<'static, str>>,
        (open_tab, bypassed): (bool, bool),
        problem: Option<&'static str>,
        title: String,
        on_press: Message,
    ) -> Self {
        let state = block_state(open_tab, bypassed, problem.is_some());
        let (hint, tooltip) = match state {
            BlockState::Warning => (None, problem),
            BlockState::Bypassed => (
                Some(format!("{title} · {}", tr!(bypassed).to_lowercase())),
                None,
            ),
            BlockState::Open | BlockState::Other => (Some(title), None),
        };
        Self {
            label: label.into(),
            state,
            on_press,
            hint,
            tooltip,
        }
    }
}

/// `Pitch +2` / `Pitch -5`: hard-coded English, like the stage abbreviations (SG-10).
pub fn pitch_label(semitones: i32) -> String {
    format!("Pitch {semitones:+}")
}

/// Every word in signal order, Pitch to CAB (SG-9); IN and OUT are the row's ends, not words.
pub fn blocks(facts: &ChainFacts<'_>) -> Vec<Block> {
    let on = |tab| facts.active_tab == tab;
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

    let mut out = Vec::with_capacity(facts.stages.len() + 3);
    if facts.pitch_semitones != 0 {
        out.push(Block::new(
            pitch_label(facts.pitch_semitones),
            (on(Tab::Io), false),
            None,
            tr!(pitch_shift).to_owned(),
            Message::TabSelected(Tab::Io),
        ));
    }
    if let Some(label) = filter_label {
        out.push(Block::new(
            label,
            (on(Tab::Io), false),
            None,
            tr!(input_filters).to_owned(),
            Message::TabSelected(Tab::Io),
        ));
    }
    for (idx, stage) in facts.stages.iter().enumerate() {
        let tab = tab_for_stage(stage);
        // The stage card's title (`stage_card`).
        let title = format!("{} {}", stage_type_label(&stage.stage_type()), idx + 1);
        // A word brings its card to the list top (SG-17); a NAM word opens its stage on the NAM
        // tab, where only the focused one is bright.
        let (open_tab, problem, on_press) = match stage {
            StageConfig::Nam(cfg) => (
                on(Tab::Nam) && facts.focused_nam == Some(idx),
                (facts.nam_status)(cfg).reason(),
                Message::Nam(NamTabMessage::OpenStage(idx)),
            ),
            _ => (on(tab), None, Message::OpenStage(idx)),
        };
        out.push(Block::new(
            stage_abbreviation(stage),
            (open_tab, stage.bypassed()),
            problem,
            title,
            on_press,
        ));
    }
    // The cabinet is edited on its own tab and on the NAM tab's Cabinet IR unit (RL-4 CH-1).
    out.push(Block::new(
        "CAB",
        (on(Tab::Cabinet) || on(Tab::Nam), facts.ir_bypassed),
        match facts.ir_status {
            IrStatus::NoneSelected => Some(tr!(no_ir_loaded)),
            IrStatus::Missing => Some(tr!(nam_ir_not_found)),
            IrStatus::Present => None,
        },
        tr!(cabinet_ir).to_owned(),
        Message::TabSelected(Tab::Cabinet),
    ));
    out
}

/// The word a block shows: a warning ends in "!", so it is not colour alone (WCAG 1.4.1).
pub fn shown_label(label: &str, state: BlockState) -> Cow<'_, str> {
    if state == BlockState::Warning {
        Cow::Owned(format!("{label}!"))
    } else {
        Cow::Borrowed(label)
    }
}

/// A 12 px word on the 18 px chain line (SG-9).
pub fn word(label: impl text::IntoFragment<'static>) -> iced::widget::Text<'static> {
    text(label)
        .size(TYPE_TITLE)
        .line_height(text::LineHeight::Absolute(CHAIN_LINE.into()))
        .wrapping(text::Wrapping::None)
}

/// A block's word; a bypassed one is struck through in its own colour, so the line brightens
/// with the word on hover (SG-17).
fn block_word(label: &str, state: BlockState) -> Element<'static, Message> {
    let shown = shown_label(label, state).into_owned();
    if state == BlockState::Bypassed {
        let spans: [Span<'static, (), Font>; 1] = [span(shown).strikethrough(true)];
        rich_text(spans)
            .size(TYPE_TITLE)
            .line_height(text::LineHeight::Absolute(CHAIN_LINE.into()))
            .wrapping(text::Wrapping::None)
            .into()
    } else {
        word(shown).into()
    }
}

/// "›" in the disabled colour, with its pads.
pub fn separator() -> Element<'static, Message> {
    container(word("\u{203a}").style(|theme: &iced::Theme| text::Style {
        color: Some(Palette::of(theme).disabled),
    }))
    .padding([0.0, SEPARATOR_PAD])
    .into()
}

/// The chain line: `lead ›`, the chain's words, then `tail`, all one row of words that wraps
/// (SG-15); it fills the width it is given.
pub fn view(
    blocks: Vec<Block>,
    lead: Element<'static, Message>,
    tail: Element<'static, Message>,
) -> Element<'static, Message> {
    let units = blocks.into_iter().enumerate().map(|(i, block)| {
        let state = block.state;
        let press = button(block_word(&block.label, state))
            .padding(0)
            .on_press(block.on_press)
            .style(block_style(state));
        let label = match (block.tooltip, block.hint) {
            (Some(why), _) => tip(press, why, tooltip::Position::Top),
            (None, Some(text)) => hint(press, HintKey::Indexed(HINT_KEY, i), text),
            (None, None) => press.into(),
        };
        // "word ›" is one unit, so a line ends with its "›" and the next starts with a word.
        row![label, separator()].align_y(Alignment::Center).into()
    });
    let lead = row![lead, separator()].align_y(Alignment::Center).into();

    Row::with_children(
        std::iter::once(lead)
            .chain(units)
            .chain(std::iter::once(tail)),
    )
    .width(Length::Fill)
    .align_y(Alignment::Center)
    .wrap()
    .vertical_spacing(SPACE_XXS)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::nam_browser::status::nam_status;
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
    fn block_colours_follow_t6_and_hover_brightens_other_tabs_and_struck_words() {
        let p = rail();
        for (state, hovered, expected) in [
            (BlockState::Open, false, TITLE),
            (BlockState::Open, true, TITLE),
            (BlockState::Other, false, META),
            (BlockState::Other, true, TEXT),
            // IX-2: meta (4.5:1), with a strike, instead of the disabled colour (2.5:1).
            (BlockState::Bypassed, false, META),
            // SG-17 / §N 24: a struck word brightens on hover too.
            (BlockState::Bypassed, true, TEXT),
            (BlockState::Warning, false, WARNING),
            (BlockState::Warning, true, WARNING),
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
        for state in [BlockState::Open, BlockState::Other, BlockState::Bypassed] {
            assert_eq!(shown_label("CAB", state), "CAB", "{state:?}");
        }
    }

    #[test]
    fn chain_words_have_no_hover_box() {
        let theme = crate::theme::ColorTheme::Rail.theme();
        for state in [BlockState::Other, BlockState::Bypassed] {
            let style = block_style(state);
            for status in [
                button::Status::Active,
                button::Status::Hovered,
                button::Status::Pressed,
            ] {
                assert_eq!(style(&theme, status).background, None, "{status:?}");
            }
            assert_eq!(style(&theme, button::Status::Hovered).text_color, TEXT);
        }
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

    fn at_48k(cfg: &NamConfig) -> NamStatus {
        nam_status(cfg.model_name.as_deref(), 48_000, &rates)
    }

    struct Rig<'a> {
        stages: &'a [StageConfig],
        tab: Tab,
        pitch: i32,
        focused_nam: Option<usize>,
        ir_status: IrStatus,
        ir_bypassed: bool,
    }

    impl<'a> Rig<'a> {
        const fn new(stages: &'a [StageConfig], tab: Tab) -> Self {
            Self {
                stages,
                tab,
                pitch: 0,
                focused_nam: None,
                ir_status: IrStatus::Present,
                ir_bypassed: false,
            }
        }

        fn blocks(&self) -> Vec<Block> {
            blocks(&ChainFacts {
                pitch_semitones: self.pitch,
                active_tab: self.tab,
                focused_nam: self.focused_nam,
                ir_status: self.ir_status,
                ir_bypassed: self.ir_bypassed,
                ..facts(self.stages)
            })
        }

        fn labels(&self) -> Vec<String> {
            self.blocks().iter().map(|b| b.label.to_string()).collect()
        }
    }

    #[test]
    fn a_nam_word_warns_when_empty_missing_or_at_another_rate() {
        // SG-13 (RL-3f review M1): an empty stage that is on warns now.
        let stages = [
            nam(Some("good")),
            nam(Some("gone")),
            nam(Some("slow")),
            nam(None),
        ];
        let b = Rig::new(&stages, Tab::Amp).blocks();
        // Words: HP/LP, then the four NAM stages, then CAB.
        let states: Vec<_> = b[1..5].iter().map(|b| b.state).collect();
        assert_eq!(
            states,
            [
                BlockState::Other,
                BlockState::Warning,
                BlockState::Warning,
                BlockState::Warning
            ]
        );
    }

    #[test]
    fn cab_warns_with_no_ir_or_a_missing_one_and_dims_when_the_ir_is_bypassed() {
        use IrStatus::{Missing, NoneSelected, Present};
        crate::i18n::set_language(crate::i18n::Language::English);
        let cab = |ir_status, ir_bypassed, tab| {
            let rig = Rig {
                ir_status,
                ir_bypassed,
                ..Rig::new(&[], tab)
            };
            let b = rig.blocks().pop().expect("CAB block");
            assert_eq!(b.label, "CAB");
            (b.state, b.tooltip)
        };
        assert_eq!(cab(Present, false, Tab::Amp), (BlockState::Other, None));
        assert_eq!(cab(Present, false, Tab::Cabinet), (BlockState::Open, None));
        assert_eq!(
            cab(NoneSelected, false, Tab::Cabinet),
            (BlockState::Warning, Some("No IR loaded"))
        );
        assert_eq!(
            cab(Missing, false, Tab::Amp),
            (BlockState::Warning, Some("IR not found"))
        );
        // C-4 warns only while the IR is on; bypassed, CAB is dim whatever the IR.
        assert_eq!(cab(Present, true, Tab::Cabinet).0, BlockState::Bypassed);
        assert_eq!(
            cab(Missing, true, Tab::Cabinet),
            (BlockState::Bypassed, None)
        );
        assert_eq!(
            cab(NoneSelected, true, Tab::Amp),
            (BlockState::Bypassed, None)
        );
    }

    #[test]
    fn cab_is_bright_on_the_nam_tab_and_still_opens_cabinet() {
        // RL-4 CH-1: bright where it is edited; SG-11 / SG-14 keep their order (bypassed,
        // then a warning, then the tab); CH-2: the click opens CABINET.
        use IrStatus::{Missing, NoneSelected, Present};
        let cab = |ir_status, ir_bypassed, tab| {
            let rig = Rig {
                ir_status,
                ir_bypassed,
                ..Rig::new(&[], tab)
            };
            let b = rig.blocks().pop().expect("CAB block");
            assert!(matches!(b.on_press, Message::TabSelected(Tab::Cabinet)));
            b.state
        };
        assert_eq!(cab(Present, false, Tab::Nam), BlockState::Open);
        assert_eq!(cab(Present, true, Tab::Nam), BlockState::Bypassed);
        assert_eq!(cab(NoneSelected, false, Tab::Nam), BlockState::Warning);
        assert_eq!(cab(Missing, false, Tab::Nam), BlockState::Warning);
        assert_eq!(cab(Missing, true, Tab::Nam), BlockState::Bypassed);
        for tab in [Tab::Amp, Tab::Effects, Tab::Io] {
            assert_eq!(cab(Present, false, tab), BlockState::Other, "{tab:?}");
        }
    }

    #[test]
    fn bypassed_stages_are_dim_on_the_open_tab_too() {
        let mut pre = StageConfig::from(StageType::Preamp);
        pre.set_bypassed(true);
        let b = Rig::new(&[pre], Tab::Amp).blocks();
        assert_eq!(b[1].label, "Pre");
        assert_eq!(b[1].state, BlockState::Bypassed);
    }

    #[test]
    fn the_filter_word_names_the_filters_on_and_is_left_out_when_both_are_off() {
        // User decision (supersedes IN-4's `-`): both off → no word, so no extra `›` either.
        let stages = [StageConfig::from(StageType::NoiseGate)];
        let labels = |hp_enabled, lp_enabled| -> Vec<String> {
            let filters = InputFilterConfig {
                hp_enabled,
                lp_enabled,
                ..InputFilterConfig::default()
            };
            blocks(&ChainFacts {
                input_filters: &filters,
                ..facts(&stages)
            })
            .iter()
            .map(|b| b.label.to_string())
            .collect()
        };
        assert_eq!(labels(true, true), ["HP/LP", "NG", "CAB"]);
        assert_eq!(labels(true, false), ["HP", "NG", "CAB"]);
        assert_eq!(labels(false, true), ["LP", "NG", "CAB"]);
        assert_eq!(labels(false, false), ["NG", "CAB"]);
    }

    /// Both filters on, no pitch shift, AMP open, the IR loaded and on.
    fn facts(stages: &[StageConfig]) -> ChainFacts<'_> {
        ChainFacts {
            stages,
            input_filters: &InputFilterConfig::DEFAULT,
            pitch_semitones: 0,
            active_tab: Tab::Amp,
            focused_nam: None,
            nam_status: &at_48k,
            ir_status: IrStatus::Present,
            ir_bypassed: false,
        }
    }

    #[test]
    fn in_and_out_are_not_chain_words() {
        // SG-9: they are the row's ends now; the chain runs from its first word to CAB.
        let stages = [StageConfig::from(StageType::Preamp)];
        let labels = Rig::new(&stages, Tab::Amp).labels();
        assert_eq!(labels, ["HP/LP", "Pre", "CAB"]);
        assert_eq!(Rig::new(&[], Tab::Amp).labels(), ["HP/LP", "CAB"]);
    }

    #[test]
    fn words_run_in_signal_order_and_clicks_send_the_same_messages() {
        let stages = [
            StageConfig::from(StageType::NoiseGate),
            nam(Some("good")),
            StageConfig::from(StageType::Delay),
        ];
        let b = Rig::new(&stages, Tab::Amp).blocks();
        let labels: Vec<_> = b.iter().map(|b| b.label.as_ref()).collect();
        // Both input filters are on by default.
        assert_eq!(labels, ["HP/LP", "NG", "NAM", "Dly", "CAB"]);

        assert!(matches!(b[0].on_press, Message::TabSelected(Tab::Io)));
        assert!(matches!(b[1].on_press, Message::OpenStage(0)));
        assert!(matches!(
            b[2].on_press,
            Message::Nam(NamTabMessage::OpenStage(1))
        ));
        assert!(matches!(b[3].on_press, Message::OpenStage(2)));
        assert!(matches!(b[4].on_press, Message::TabSelected(Tab::Cabinet)));
        // Open tab bright, others quiet.
        assert_eq!(b[1].state, BlockState::Open);
        assert_eq!(b[3].state, BlockState::Other);
    }

    #[test]
    fn the_pitch_word_leads_the_chain_while_the_pitch_is_shifted() {
        // SG-10: absent at 0; signed semitones, first word; click → INPUT; bright on INPUT.
        let stages = [StageConfig::from(StageType::Preamp)];
        let at = |pitch, tab| Rig {
            pitch,
            ..Rig::new(&stages, tab)
        };
        assert_eq!(at(0, Tab::Io).labels(), ["HP/LP", "Pre", "CAB"]);
        assert_eq!(at(2, Tab::Io).labels()[0], "Pitch +2");
        assert_eq!(at(-5, Tab::Io).labels()[0], "Pitch -5");

        let up = at(2, Tab::Io).blocks();
        assert!(matches!(up[0].on_press, Message::TabSelected(Tab::Io)));
        assert_eq!(up[0].state, BlockState::Open);
        assert_eq!(at(2, Tab::Amp).blocks()[0].state, BlockState::Other);
    }

    #[test]
    fn on_the_nam_tab_only_the_focused_nam_word_is_bright() {
        // SG-12: NAM → the focused stage; AMP / EFFECTS → their own non-NAM stages.
        let stages = [
            StageConfig::from(StageType::Preamp),
            nam(Some("good")),
            nam(Some("good")),
            StageConfig::from(StageType::Delay),
        ];
        let states = |tab, focused_nam| -> Vec<BlockState> {
            let rig = Rig {
                focused_nam,
                ..Rig::new(&stages, tab)
            };
            rig.blocks()[1..5].iter().map(|b| b.state).collect()
        };
        use BlockState::{Open, Other};
        assert_eq!(states(Tab::Nam, Some(2)), [Other, Other, Open, Other]);
        assert_eq!(states(Tab::Nam, Some(1)), [Other, Open, Other, Other]);
        assert_eq!(states(Tab::Amp, Some(2)), [Open, Other, Other, Other]);
        assert_eq!(states(Tab::Effects, Some(2)), [Other, Other, Other, Open]);
    }

    #[test]
    fn each_word_hints_its_unit_and_a_warning_word_has_a_tooltip_instead() {
        // SG-17: the stage card's title and its state; warnings keep a tooltip, no hint.
        crate::i18n::set_language(crate::i18n::Language::English);
        let mut off = StageConfig::from(StageType::Preamp);
        off.set_bypassed(true);
        let stages = [
            StageConfig::from(StageType::NoiseGate),
            off,
            nam(Some("gone")),
            StageConfig::from(StageType::Preamp),
        ];
        let rig = Rig {
            pitch: 2,
            ir_status: IrStatus::NoneSelected,
            ..Rig::new(&stages, Tab::Amp)
        };
        let b = rig.blocks();
        let hints: Vec<_> = b.iter().map(|b| b.hint.as_deref()).collect();
        assert_eq!(
            hints,
            [
                Some("Pitch Shift"),
                Some("Input Filters"),
                Some("Noise Gate 1"),
                Some("Preamp 2 · bypassed"),
                None,
                Some("Preamp 4"),
                None,
            ]
        );
        let tips: Vec<_> = b.iter().map(|b| b.tooltip).collect();
        assert_eq!(
            tips,
            [
                None,
                None,
                None,
                None,
                Some("Model not found"),
                None,
                Some("No IR loaded"),
            ]
        );
        // CAB with the IR bypassed says so, like a stage.
        let struck = Rig {
            ir_bypassed: true,
            ..Rig::new(&[], Tab::Amp)
        };
        assert_eq!(
            struck.blocks()[1].hint.as_deref(),
            Some("Cabinet IR · bypassed")
        );
    }
}
