//! RL-3m: a stage word brings that stage's header to the top of the list (SG-17, F-13).

use super::*;
use crate::app::chain::header_offset;

#[test]
fn the_header_goes_to_the_list_top_as_far_as_the_content_allows() {
    // Content from y 100, 1000 tall, in a 360 tall list: the scroll range is 0..=640.
    let at = |header_top| header_offset(header_top, 100.0, 1000.0, 360.0);
    assert_eq!(at(100.0), 0.0, "the first header is already at the top");
    assert_eq!(at(350.0), 250.0, "a header below the top comes up to it");
    assert_eq!(at(740.0), 640.0, "the header that ends the range");
    assert_eq!(at(900.0), 640.0, "a header near the end stops at the end");
    assert_eq!(at(60.0), 0.0, "never above the content");
    // A list that fits never scrolls.
    assert_eq!(header_offset(250.0, 100.0, 300.0, 360.0), 0.0);
}

/// What a click on the chain word `label` returns: the number of tasks it queued.
fn click_word(app: &mut SharedApp<MockBackend>, label: &str) -> usize {
    let press = app
        .chain_blocks()
        .into_iter()
        .find(|b| b.label == label)
        .unwrap_or_else(|| panic!("no {label} word"))
        .on_press;
    match app.update(press) {
        UpdateResult::Handled(task) => task.units(),
        UpdateResult::Unhandled(msg) => panic!("{msg:?} unhandled"),
    }
}

#[test]
fn a_stage_word_returns_the_scroll_and_a_nam_word_does_not() {
    let mut app = app(vec![
        stage(StageType::Preamp),
        nam(None),
        stage(StageType::Reverb),
    ]);
    app.active_tab = Tab::Amp;
    assert_eq!(click_word(&mut app, "Pre"), 1, "a stage word scrolls");
    assert_eq!(app.active_tab, Tab::Amp);
    assert_eq!(click_word(&mut app, "Rev"), 1, "a word of another tab too");
    assert_eq!(app.active_tab, Tab::Effects);
    // SG-17: a NAM word focuses its stage on the NAM tab, as built; its one task puts the
    // NAM list's own offset back (RL-4e LM-2), and no stage header moves.
    assert_eq!(click_word(&mut app, "NAM"), 1);
    assert_eq!(app.active_tab, Tab::Nam);
    assert_eq!(app.nam_browser.focused_stage(&app.stages), Some(1));
}

#[test]
fn a_stage_on_another_tab_opens_that_tab_and_scrolls_in_the_same_update() {
    let open = |app: &mut SharedApp<MockBackend>, idx| match app.update(Message::OpenStage(idx)) {
        UpdateResult::Handled(task) => task.units(),
        UpdateResult::Unhandled(msg) => panic!("{msg:?} unhandled"),
    };
    let mut app = app(vec![
        stage(StageType::Preamp),
        nam(None),
        stage(StageType::Reverb),
    ]);
    app.active_tab = Tab::Amp;
    // F-13: the hosts run the returned scroll after laying out the new tab.
    assert_eq!(open(&mut app, 2), 1);
    assert_eq!(app.active_tab, Tab::Effects);
    assert_eq!(open(&mut app, 0), 1);
    assert_eq!(app.active_tab, Tab::Amp);
    // A NAM stage, or one removed since the click, changes nothing.
    assert_eq!(open(&mut app, 1), 0);
    assert_eq!(open(&mut app, 3), 0);
    assert_eq!(app.active_tab, Tab::Amp);
}

#[test]
fn the_message_survives_a_reorder_by_naming_the_stage_at_its_place() {
    // The word and the card both name the stage by its chain index, taken from the same
    // `stages` on every view, so after a move or a remove each word names its stage's new place.
    let press = |app: &SharedApp<MockBackend>, label: &str| {
        app.chain_blocks()
            .into_iter()
            .find(|b| b.label == label)
            .map(|b| b.on_press)
    };
    let mut app = app(vec![
        stage(StageType::NoiseGate),
        stage(StageType::Preamp),
        stage(StageType::Reverb),
    ]);
    app.update(Message::MoveStageDown(0));
    assert!(matches!(press(&app, "Pre"), Some(Message::OpenStage(0))));
    assert!(matches!(press(&app, "NG"), Some(Message::OpenStage(1))));
    app.update(Message::RemoveStage(0));
    assert!(matches!(press(&app, "NG"), Some(Message::OpenStage(0))));
    assert!(matches!(press(&app, "Rev"), Some(Message::OpenStage(1))));
}

/// The scroll worked out on the real AMP tab (`render` only: layout needs the headless renderer).
#[cfg(feature = "render")]
pub(super) mod layout {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::operation::{Outcome, black_box, scrollable::Scrollable};
    use iced::advanced::widget::{Id, Operation};
    use iced::futures::{StreamExt, executor::block_on};
    use iced::{Point, Rectangle, Renderer, Size, Vector, mouse};
    use iced_test::runtime::user_interface::Cache;
    use iced_test::runtime::{Action, UserInterface, task::into_stream};
    use iced_test::selector::Selector;

    use super::*;
    use crate::app::chain::ScrollToStage;
    use crate::app::layout::LIST_ID;
    use crate::scenes::render::{FontSet, install_fonts};

    const WINDOW: Size = Size::new(800.0, 600.0);

    type Ui<'a> = UserInterface<'a, Message, iced::Theme, Renderer>;

    fn renderer() -> Renderer {
        install_fonts(FontSet::Embedded).unwrap();
        block_on(<Renderer as Headless>::new(
            crate::font::EMBEDDED_FONT,
            iced::Pixels(crate::theme::TYPE_BODY),
            Some("tiny-skia"),
        ))
        .expect("headless tiny-skia renderer")
    }

    /// `root` laid out at 800 x 600, handed to `f` with its renderer.
    fn with_ui(root: Element<'_, Message>, f: impl FnOnce(&mut Ui<'_>, &Renderer)) {
        let mut renderer = renderer();
        let mut ui = UserInterface::build(root, WINDOW, Cache::default(), &mut renderer);
        f(&mut ui, &renderer);
    }

    /// An 800 x 600 window whose widget state lives across updates, as in both hosts (RL-4e).
    pub(in crate::app::tests) struct Window {
        renderer: Renderer,
        cache: Cache,
    }

    impl Window {
        pub(in crate::app::tests) fn new() -> Self {
            Self {
                renderer: renderer(),
                cache: Cache::default(),
            }
        }

        /// `app`'s view over the kept widget state.
        fn ui<T>(
            &mut self,
            app: &SharedApp<MockBackend>,
            f: impl FnOnce(&mut Ui<'_>, &mut Renderer) -> T,
        ) -> T {
            let cache = std::mem::take(&mut self.cache);
            let mut ui = UserInterface::build(app.view(), WINDOW, cache, &mut self.renderer);
            let out = f(&mut ui, &mut self.renderer);
            self.cache = ui.into_cache();
            out
        }

        /// `message` through `update`, its task run on the rebuilt view as the hosts run one
        /// (`Outcome::Chain` too), and what the task sends delivered the same way.
        pub(in crate::app::tests) fn send(
            &mut self,
            app: &mut SharedApp<MockBackend>,
            message: Message,
        ) {
            let mut queue = vec![message];
            // Bounded: a task that keeps sending would otherwise never end.
            for _ in 0..8 {
                let Some(message) = queue.pop() else { return };
                let UpdateResult::Handled(task) = app.update(message) else {
                    panic!("unhandled");
                };
                let actions = into_stream(task);
                // Every update rebuilds the view, task or not: that is what drops widget state.
                self.ui(app, |ui, renderer| {
                    let Some(mut actions) = actions else { return };
                    while let Some(action) = block_on(actions.next()) {
                        match action {
                            Action::Widget(op) => {
                                let mut next = Some(op);
                                while let Some(mut op) = next.take() {
                                    ui.operate(renderer, op.as_mut());
                                    if let Outcome::Chain(chained) = op.finish() {
                                        next = Some(chained);
                                    }
                                }
                            }
                            Action::Output(message) => queue.push(message),
                            _ => {}
                        }
                    }
                });
            }
            panic!("the task never settled");
        }

        /// A wheel turn of `down` px at `at`: what the widgets send for it.
        pub(in crate::app::tests) fn wheel(
            &mut self,
            app: &SharedApp<MockBackend>,
            at: Point,
            down: f32,
        ) -> Vec<Message> {
            let delta = mouse::ScrollDelta::Pixels { x: 0.0, y: -down };
            let event = iced::Event::Mouse(mouse::Event::WheelScrolled { delta });
            let mut sent = Vec::new();
            self.ui(app, |ui, renderer| {
                let mut clipboard = iced::advanced::clipboard::Null;
                let cursor = mouse::Cursor::Available(at);
                ui.update(&[event], cursor, renderer, &mut clipboard, &mut sent);
            });
            sent
        }

        /// The scroll range and the scroll of the scrollable `id`.
        pub(in crate::app::tests) fn range(
            &mut self,
            app: &SharedApp<MockBackend>,
            id: &'static str,
        ) -> Range {
            let mut range = Range::of(id);
            self.ui(app, |ui, renderer| ui.operate(renderer, &mut range));
            range
        }
    }

    fn operate<T>(root: Element<'_, Message>, op: &mut impl Operation<T>) {
        with_ui(root, |ui, renderer| {
            ui.operate(renderer, &mut black_box(op));
        });
    }

    /// The top of the first text saying `content`.
    fn top_of(root: Element<'_, Message>, content: &str) -> f32 {
        let mut find = Selector::find(content);
        operate(root, &mut find);
        match find.finish() {
            Outcome::Some(Some(text)) => text.bounds().y,
            _ => panic!("no {content}"),
        }
    }

    /// The scroll range and the scroll of the scrollable with the id, read from iced.
    pub(in crate::app::tests) struct Range(pub Option<f32>, pub f32, Id);

    impl Range {
        fn of(id: &'static str) -> Self {
            Self(None, 0.0, Id::new(id))
        }
    }

    impl Operation for Range {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }
        fn scrollable(
            &mut self,
            id: Option<&Id>,
            bounds: Rectangle,
            content: Rectangle,
            translation: Vector,
            _: &mut dyn Scrollable,
        ) {
            if id == Some(&self.2) {
                self.0 = Some(content.height - bounds.height);
                self.1 = translation.y;
            }
        }
    }

    #[test]
    fn the_scroll_puts_the_stage_header_at_the_top_of_the_list() {
        crate::i18n::set_language(crate::i18n::Language::English);
        // Eight open Preamp cards overflow the 800 x 600 list.
        let mut app = app(vec![stage(StageType::Preamp); 8]);
        app.active_tab = Tab::Amp;
        // Same cards, so header distance = title distance; the first card starts the list.
        let first = top_of(app.view(), "Preamp 1");
        let mut op = ScrollToStage::new(3);
        operate(app.view(), &mut op);
        assert_eq!(op.offset(), Some(top_of(app.view(), "Preamp 4") - first));

        // The last header cannot reach the top: the list stops at its end.
        let mut range = Range::of(LIST_ID);
        operate(app.view(), &mut range);
        let end = range.0.expect("the list");
        assert!(end > 0.0, "the list must scroll for this test");
        let mut last = ScrollToStage::new(7);
        operate(app.view(), &mut last);
        assert_eq!(last.offset(), Some(end));
        assert!(end < top_of(app.view(), "Preamp 8") - first);
    }

    #[test]
    fn the_chained_scroll_moves_the_list_to_the_offset() {
        // The operation's follow-up, run as both hosts' runtimes run an `Outcome::Chain`.
        let mut app = app(vec![stage(StageType::Preamp); 8]);
        app.active_tab = Tab::Amp;
        let mut op = ScrollToStage::new(2);
        let (mut before, mut after) = (Range::of(LIST_ID), Range::of(LIST_ID));
        with_ui(app.view(), |ui, renderer| {
            ui.operate(renderer, &mut before);
            ui.operate(renderer, &mut op);
            let Outcome::Chain(mut scroll) = op.finish() else {
                panic!("no scroll chained");
            };
            ui.operate(renderer, scroll.as_mut());
            ui.operate(renderer, &mut after);
        });
        let want = op.offset().expect("an offset");
        assert!(want > 0.0, "stage 3 is below the list top");
        assert_eq!(before.1, 0.0, "the list starts at the top");
        assert_eq!(after.1, want.round(), "the list scrolled to the header");
    }

    #[test]
    fn on_a_mixed_chain_each_word_scrolls_to_its_own_card() {
        crate::i18n::set_language(crate::i18n::Language::English);
        // Chain index != place on the tab: Preamp 3 is the AMP list's second card.
        let mut chain = vec![stage(StageType::Preamp), stage(StageType::Reverb)];
        chain.extend(std::iter::repeat_n(stage(StageType::Preamp), 7));
        let mut amp = app(chain);
        amp.active_tab = Tab::Amp;
        let mut op = ScrollToStage::new(2);
        operate(amp.view(), &mut op);
        let want = top_of(amp.view(), "Preamp 3") - top_of(amp.view(), "Preamp 1");
        assert!(want > 0.0);
        assert_eq!(op.offset(), Some(want));

        // The Reverb word (chain index 1) finds the EFFECTS list's only card.
        let mut effects = app(vec![stage(StageType::Preamp), stage(StageType::Reverb)]);
        effects.active_tab = Tab::Effects;
        let mut op = ScrollToStage::new(1);
        operate(effects.view(), &mut op);
        assert_eq!(op.offset(), Some(0.0));
    }

    #[test]
    fn a_stage_not_on_the_tab_shown_gives_no_scroll() {
        let mut app = app(vec![stage(StageType::Preamp), stage(StageType::Reverb)]);
        app.active_tab = Tab::Amp;
        let mut op = ScrollToStage::new(1);
        operate(app.view(), &mut op);
        assert_eq!(op.offset(), None);
    }
}
