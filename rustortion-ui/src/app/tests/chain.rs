//! RL-3g: the chain through `SharedApp` (the path the signal row draws), and the row's ends.

use super::*;
use crate::components::minimap::BlockState;
use crate::components::nam_browser::status::table::{CASES, LOADED, rate};
use crate::stages::nam::row_tag;

fn nam_stage(model: Option<&str>, bypassed: bool) -> StageConfig {
    StageConfig::Nam(NamConfig {
        model_name: model.map(str::to_owned),
        bypassed,
        ..NamConfig::default()
    })
}

/// The NAM word of a one-stage chain, with the backend at `engine` Hz and the fixture registry.
fn nam_word(stage: StageConfig, engine: u32, tab: Tab) -> BlockState {
    let mut app = app(vec![stage]);
    app.backend.rate = engine;
    app.active_tab = tab;
    app.chain_blocks_with(&rate)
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
        app.chain_blocks_with(&|_| Some(48_000))[1..5]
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

/// What the signal row's text widgets say, left to right, laid out at 800 px (`render` only:
/// the layout needs the headless renderer).
#[cfg(feature = "render")]
mod ends {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::Operation;
    use iced::advanced::widget::operation::{Outcome, black_box};
    use iced::{Renderer, Size};
    use iced_test::runtime::UserInterface;
    use iced_test::runtime::user_interface::Cache;
    use iced_test::selector::Selector;

    use super::*;
    use crate::i18n::{Language, Translations};
    use crate::scenes::render::{FontSet, install_fonts};

    /// The left edge of the first text widget saying `content`, if one does.
    fn x_of(root: Element<'_, Message>, content: &str) -> Option<f32> {
        install_fonts(FontSet::Embedded).unwrap();
        let mut renderer = iced::futures::executor::block_on(<Renderer as Headless>::new(
            crate::font::EMBEDDED_FONT,
            iced::Pixels(crate::theme::TYPE_BODY),
            Some("tiny-skia"),
        ))
        .expect("headless tiny-skia renderer");
        let mut ui = UserInterface::build(
            root,
            Size::new(760.0, 100.0),
            Cache::default(),
            &mut renderer,
        );
        let mut find = Selector::find(content);
        ui.operate(&renderer, &mut black_box(&mut find));
        match find.finish() {
            Outcome::Some(Some(text)) => Some(iced_test::selector::Bounded::bounds(&text).x),
            _ => None,
        }
    }

    #[test]
    fn the_row_s_ends_say_in_and_out_in_both_languages() {
        // SG-2, SG-9: `meter_in` / `meter_out` at the ends; the chain's words between them.
        for lang in [Language::English, Language::ZhCn] {
            let t = Translations::for_language(lang);
            let app = standalone_app();
            let row = || app.signal_row_in(t);
            let at_in = x_of(row(), t.meter_in).unwrap_or_else(|| panic!("{lang:?}: no IN"));
            let at_out = x_of(row(), t.meter_out).unwrap_or_else(|| panic!("{lang:?}: no OUT"));
            let at_word = x_of(row(), "HP/LP").expect("the filter word");
            assert!(
                at_in < at_word && at_word < at_out,
                "{lang:?}: {at_in} {at_word} {at_out}"
            );
        }
    }
}
