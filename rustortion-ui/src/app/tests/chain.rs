//! RL-3g: the chain through `SharedApp` (the path the chain line draws), and its `IN` / `OUT`.

use super::*;
use crate::components::minimap::BlockState;
use crate::components::nam_browser::status::table::{CASES, LOADED, rate};
use crate::components::nam_browser::status::{NamStatus, nam_status};
use crate::stages::nam::row_tag;

fn nam_stage(model: Option<&str>, bypassed: bool) -> StageConfig {
    StageConfig::Nam(NamConfig {
        model_name: model.map(str::to_owned),
        bypassed,
        ..NamConfig::default()
    })
}

/// The shared status against the fixture registry: `of_config` with `rate` for the registry.
fn fixture(cfg: &NamConfig, engine_hz: u32) -> NamStatus {
    nam_status(cfg.model_name.as_deref(), engine_hz, &rate)
}

/// The NAM word of a one-stage chain, with the backend at `engine` Hz and the fixture registry.
fn nam_word(stage: StageConfig, engine: u32, tab: Tab) -> BlockState {
    let mut app = app(vec![stage]);
    app.backend.rate = engine;
    app.active_tab = tab;
    app.chain_blocks_with(&fixture)
        .into_iter()
        .find(|b| b.label == "NAM")
        .expect("a NAM word")
        .state
}

#[test]
fn the_chain_word_and_the_link_row_tag_say_the_same() {
    crate::i18n::set_language(crate::i18n::Language::English);
    for (case, model, engine, want) in CASES {
        let tag = row_tag(want);
        let on = nam_word(nam_stage(model, false), engine, Tab::Effects);
        assert_eq!(on == BlockState::Warning, tag.is_some(), "{case}: {on:?}");
        // SG-13 by the spec, not by the status: these must not warn.
        let must_not_warn = matches!(case, "loaded" | "rate unknown" | "rate unknown, loaded");
        assert_eq!(on == BlockState::Warning, !must_not_warn, "{case}");
        // A bypassed stage is struck through and its link row says only BYPASSED.
        let off = nam_word(nam_stage(model, true), engine, Tab::Effects);
        assert_eq!(off, BlockState::Bypassed, "{case}");
    }
}

#[test]
fn a_loaded_model_never_warns_while_the_rate_is_unknown() {
    // SG-13: the backend's rate 0 (plugin editor before activation) reaches the chain as unknown.
    let loaded = || nam_stage(Some(LOADED), false);
    assert_eq!(nam_word(loaded(), 0, Tab::Effects), BlockState::Other);
    assert_eq!(nam_word(loaded(), 0, Tab::Nam), BlockState::Open);
    assert_eq!(nam_word(loaded(), 48_000, Tab::Effects), BlockState::Other);
    // An empty stage that is on warns, whatever the rate.
    assert_eq!(
        nam_word(nam_stage(None, false), 0, Tab::Nam),
        BlockState::Warning
    );
}

fn states(app: &SharedApp<MockBackend>) -> Vec<(String, BlockState)> {
    app.chain_blocks()
        .into_iter()
        .map(|b| (b.label.into_owned(), b.state))
        .collect()
}

#[test]
fn on_the_nam_tab_only_the_focused_nam_stage_is_bright() {
    // SG-12: two NAM stages, focus on the second.
    use BlockState::{Open, Other, Warning};
    let mut app = app(vec![
        stage(StageType::Preamp),
        nam(Some("RL-3g/Missing")),
        nam(Some("RL-3g/Missing")),
        stage(StageType::Delay),
    ]);
    app.update(Message::TabSelected(Tab::Nam));
    app.update(Message::Nam(NamTabMessage::StageFocused(2)));
    // Every model loaded at the engine rate, so only the tab and the focus decide.
    let ready = |app: &SharedApp<MockBackend>| -> Vec<BlockState> {
        app.chain_blocks_with(&|_, _| NamStatus::Ready)[1..5]
            .iter()
            .map(|b| b.state)
            .collect()
    };
    assert_eq!(ready(&app), [Other, Other, Open, Other]);
    app.update(Message::Nam(NamTabMessage::StageFocused(1)));
    assert_eq!(ready(&app), [Other, Open, Other, Other]);
    // AMP / EFFECTS: every non-NAM stage of that tab; NAM words stay quiet.
    app.update(Message::TabSelected(Tab::Amp));
    assert_eq!(ready(&app), [Open, Other, Other, Other]);
    app.update(Message::TabSelected(Tab::Effects));
    assert_eq!(ready(&app), [Other, Other, Other, Open]);
    // Against the real (empty) registry the NAM words warn whatever the focus.
    app.update(Message::TabSelected(Tab::Nam));
    assert_eq!(states(&app)[2].1, Warning);
}

#[test]
fn the_pitch_word_follows_the_pitch_shift_and_opens_input() {
    // SG-10.
    let mut app = app(vec![stage(StageType::Preamp)]);
    assert_eq!(states(&app)[0].0, "HP/LP");
    app.update(Message::PitchShiftChanged(2));
    assert_eq!(states(&app)[0], ("Pitch +2".to_owned(), BlockState::Other));
    app.update(Message::PitchShiftChanged(-5));
    let first = app.chain_blocks().remove(0);
    assert_eq!(first.label, "Pitch -5");
    app.update(first.on_press);
    assert_eq!(app.active_tab, Tab::Io);
    assert_eq!(states(&app)[0], ("Pitch -5".to_owned(), BlockState::Open));
    app.update(Message::PitchShiftChanged(0));
    assert_eq!(states(&app)[0].0, "HP/LP");
}

#[test]
fn a_stage_word_hints_its_card_title_and_a_warning_word_does_not() {
    // SG-17: `Preamp 2`, `Preamp 2 · bypassed`; a warning keeps its tooltip and gets no hint.
    crate::i18n::set_language(crate::i18n::Language::English);
    let mut app = app(vec![stage(StageType::NoiseGate), stage(StageType::Preamp)]);
    let hint_of = |app: &SharedApp<MockBackend>, label: &str| {
        app.chain_blocks()
            .into_iter()
            .find(|b| b.label == label)
            .and_then(|b| b.hint)
    };
    assert_eq!(hint_of(&app, "Pre").as_deref(), Some("Preamp 2"));
    app.update(Message::ToggleStageBypass(1));
    assert_eq!(hint_of(&app, "Pre").as_deref(), Some("Preamp 2 · bypassed"));
    // The cabinet starts with no IR: CAB warns.
    let cab = app.chain_blocks().pop().expect("CAB");
    assert_eq!((cab.state, cab.hint), (BlockState::Warning, None));
    assert_eq!(cab.tooltip, Some(crate::tr!(no_ir_loaded)));
}

/// NG and Pre with the pointer resting on the word at `i`, as iced sends it on entry.
fn hovering(i: usize, text: &'static str) -> SharedApp<MockBackend> {
    crate::i18n::set_language(crate::i18n::Language::English);
    let mut app = app(vec![stage(StageType::NoiseGate), stage(StageType::Preamp)]);
    app.update(Message::Status(StatusMessage::Hint {
        key: HintKey::Indexed("chain_word", i),
        text: text.into(),
    }));
    assert_eq!(status_text(&app).as_deref(), Some(text));
    app
}

#[test]
fn a_held_chain_word_hint_follows_a_bypass_toggled_under_it() {
    // M1: a key or MIDI toggle moves no pointer, so iced sends no new hint.
    let mut app = hovering(2, "Preamp 2");
    app.update(Message::ToggleStageBypass(1));
    assert_eq!(status_text(&app).as_deref(), Some("Preamp 2 · bypassed"));
    // The Pitch word arrives first: the place now holds the Noise Gate.
    app.update(Message::PitchShiftChanged(2));
    assert_eq!(status_text(&app).as_deref(), Some("Noise Gate 1"));
}

#[test]
fn a_chain_word_hint_goes_with_its_word() {
    // M1: a shorter chain drops the word at the hint's place with no exit from iced.
    let mut app = hovering(2, "Preamp 2");
    app.update(Message::SetStages(Vec::new()));
    assert_eq!(status_text(&app), None);
    // The place now holds CAB, a warning word: a tooltip, never a hint.
    let mut app = hovering(2, "Preamp 2");
    app.update(Message::SetStages(vec![stage(StageType::NoiseGate)]));
    assert_eq!(status_text(&app), None);
}

/// The chain line laid out at 800 px (`render` only: layout needs the headless renderer).
#[cfg(feature = "render")]
mod row {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::Operation;
    use iced::advanced::widget::operation::{Outcome, black_box};
    use iced::{Rectangle, Renderer, Size};
    use iced_test::runtime::UserInterface;
    use iced_test::runtime::user_interface::Cache;
    use iced_test::selector::{Candidate, Selector};
    use rustortion_core::audio::peak_meter::PeakMeterInfo;

    use super::*;
    use crate::i18n::{Language, Translations};
    use crate::scenes::render::{FontSet, install_fonts, press_at, render_element};

    /// The chain line's width at 800 px: the window less its gutters.
    const SIZE: Size = Size::new(760.0, 100.0);
    /// The whole window.
    const WINDOW: Size = Size::new(800.0, 600.0);
    const SEPARATOR: &str = "\u{203a}";

    /// `root` laid out at `size`, with `op` run over it.
    fn operate<T>(root: Element<'_, Message>, size: Size, op: &mut impl Operation<T>) {
        install_fonts(FontSet::Embedded).unwrap();
        let mut renderer = iced::futures::executor::block_on(<Renderer as Headless>::new(
            crate::font::EMBEDDED_FONT,
            iced::Pixels(crate::theme::TYPE_BODY),
            Some("tiny-skia"),
        ))
        .expect("headless tiny-skia renderer");
        let mut ui = UserInterface::build(root, size, Cache::default(), &mut renderer);
        ui.operate(&renderer, &mut black_box(op));
    }

    /// Where the first text widget saying `content` is, if one does.
    fn bounds_of(root: Element<'_, Message>, content: &str) -> Option<Rectangle> {
        let mut find = Selector::find(content);
        operate(root, SIZE, &mut find);
        match find.finish() {
            Outcome::Some(Some(text)) => Some(iced_test::selector::Bounded::bounds(&text)),
            _ => None,
        }
    }

    /// Every text `root` draws at `size`, in reading order, `›` included.
    fn texts(root: Element<'_, Message>, size: Size) -> Vec<String> {
        let mut all = Selector::find_all(|c: Candidate<'_>| match c {
            Candidate::Text { content, .. } => Some(content.to_owned()),
            _ => None,
        });
        operate(root, size, &mut all);
        match all.finish() {
            Outcome::Some(found) => found,
            _ => Vec::new(),
        }
    }

    fn reading(peak_db: f32, is_clipping: bool) -> PeakMeterInfo {
        PeakMeterInfo {
            peak_db,
            peak_linear: 10f32.powf(peak_db / 20.0),
            is_clipping,
        }
    }

    #[test]
    fn the_chain_line_reads_in_the_chain_cab_then_out_in_both_languages() {
        // Layout C: `IN` and `OUT` are plain words in the flow, `OUT` straight after `CAB ›`.
        // No IR loaded, so CAB warns (`CAB!`); the chain's words are not translated.
        for (lang, ends) in [
            (Language::English, ["IN", "OUT"]),
            (Language::ZhCn, ["输入", "输出"]),
        ] {
            let t = Translations::for_language(lang);
            let mut app = app(vec![stage(StageType::NoiseGate), stage(StageType::Preamp)]);
            app.backend.capabilities = Capabilities::standalone();
            app.peak_meter_display.update(reading(-12.5, false), 0, 0.0);
            let all = texts(app.chain_line_in(t), SIZE);
            let words: Vec<&str> = all
                .iter()
                .map(String::as_str)
                .filter(|w| *w != SEPARATOR)
                .collect();
            assert_eq!(
                words,
                [ends[0], "HP/LP", "NG", "Pre", "CAB!", ends[1]],
                "{lang:?}"
            );
            // A `›` after each word but `OUT`, and nothing (no meter value) after `OUT`.
            assert_eq!(all.len(), 2 * words.len() - 1, "{lang:?}: {all:?}");
            assert_eq!(all.last().map(String::as_str), Some(ends[1]), "{lang:?}");
        }
    }

    #[test]
    fn the_chain_line_draws_no_meter() {
        // The OUT meter is row 2's: with a green reading the chain line holds no green pixel.
        let theme = crate::theme::ColorTheme::DEFAULT.theme();
        let [r, g, b, _] = crate::theme::Palette::of(&theme).success.into_rgba8();
        let is_green = |px: &[u8]| px[..3] == [r, g, b];
        let mut app = standalone_app();
        app.peak_meter_display.update(reading(-12.5, false), 0, 0.0);
        let line = render_element(app.chain_line_in(tr!()), SIZE, &theme).expect("render");
        assert!(
            !line.rgba.chunks_exact(4).any(is_green),
            "a meter's green in the chain line"
        );
        // The same reading draws green in the window: row 2 carries the bar.
        let window = render_element(app.view(), WINDOW, &theme).expect("render");
        assert!(
            window.rgba.chunks_exact(4).any(is_green),
            "no bar in the window"
        );
    }

    #[test]
    fn no_clip_text_anywhere_while_the_output_clips() {
        // SG-4, pulled forward: clipping shows only as the bar and value in the danger colour.
        crate::i18n::set_language(Language::English);
        let mut app = standalone_app();
        app.peak_meter_display.update(reading(0.4, true), 0, 0.0);
        let all = texts(app.view(), WINDOW);
        assert!(all.iter().any(|t| t == "+0.4 dB"), "the value: {all:?}");
        assert!(!all.iter().any(|t| t.contains("CLIP")), "{all:?}");
    }

    #[test]
    fn the_pointer_on_a_word_hints_it_and_on_a_warning_or_an_end_does_not() {
        // SG-17: the words are HP/LP, NG, Pre and CAB! (no IR, so a tooltip instead).
        crate::i18n::set_language(Language::English);
        let t = Translations::for_language(Language::English);
        let app = app(vec![stage(StageType::NoiseGate), stage(StageType::Preamp)]);
        let hints_at = |content: &str| -> Vec<(HintKey, String)> {
            let at = bounds_of(app.chain_line_in(t), content)
                .unwrap_or_else(|| panic!("no {content}"))
                .center();
            press_at(app.chain_line_in(t), SIZE, at)
                .expect("press")
                .into_iter()
                .filter_map(|m| match m {
                    Message::Status(StatusMessage::Hint { key, text }) => {
                        Some((key, text.into_owned()))
                    }
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            hints_at("Pre"),
            [(HintKey::Indexed("chain_word", 2), "Preamp 2".to_owned())]
        );
        for silent in ["CAB!", t.meter_in, t.meter_out] {
            assert!(hints_at(silent).is_empty(), "{silent}");
        }
    }
}
