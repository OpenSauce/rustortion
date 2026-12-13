//! RL-4e: the NAM tab's list keeps its scroll (LM-1…LM-3).

use super::*;
use crate::components::nam_browser::ListMode;

/// How many tasks `message` returns.
fn units(app: &mut SharedApp<MockBackend>, message: Message) -> usize {
    match app.update(message) {
        UpdateResult::Handled(task) => task.units(),
        UpdateResult::Unhandled(msg) => panic!("{msg:?} unhandled"),
    }
}

fn nam_tab(msg: NamTabMessage) -> Message {
    Message::Nam(msg)
}

fn mode(mode: ListMode) -> Message {
    nam_tab(NamTabMessage::ListModeChosen(mode))
}

fn filter(text: &str) -> Message {
    nam_tab(NamTabMessage::FilterChanged(text.to_owned()))
}

#[test]
fn a_scroll_report_is_stored_for_its_mode_and_is_no_step() {
    let mut app = crunch_app();
    app.history.clear();
    app.active_tab = Tab::Nam;
    let scrolled = |mode, y| nam_tab(NamTabMessage::ListScrolled(mode, y));
    assert_eq!(units(&mut app, scrolled(ListMode::Models, 240.0)), 0);
    // A late report from the list that is not open.
    assert_eq!(units(&mut app, scrolled(ListMode::Irs, 66.0)), 0);
    assert_eq!(app.nam_browser.scroll(), 240.0);
    let _ = app.update(mode(ListMode::Irs));
    assert_eq!(app.nam_browser.scroll(), 66.0);
    assert_eq!(app.history.len(), (0, 0), "no undo step");
    assert!(!edited(&app));
}

#[test]
fn the_offset_goes_back_where_iced_rebuilds_or_refills_the_list() {
    // Every task counted here is the put-back.
    let mut app = app(vec![stage(StageType::Preamp), nam(None)]);
    let tab = Message::TabSelected;
    assert_eq!(units(&mut app, tab(Tab::Nam)), 1, "the tab opens");
    assert_eq!(units(&mut app, tab(Tab::Amp)), 0, "no list on AMP");
    let open = nam_tab(NamTabMessage::OpenStage(1));
    assert_eq!(units(&mut app, open), 1, "a NAM word opens the tab");
    assert_eq!(units(&mut app, mode(ListMode::Irs)), 1);
    assert_eq!(units(&mut app, mode(ListMode::Irs)), 0, "the mode it is on");
    let add = nam_tab(NamTabMessage::AddStage);
    assert_eq!(units(&mut app, add), 1, "+ NAM switches to Models");
    assert_eq!(units(&mut app, filter("p")), 1, "results from the top");
    assert_eq!(units(&mut app, filter("pl")), 0);
    assert_eq!(units(&mut app, filter("")), 1, "the tree again");

    // The same widget keeps its own scroll.
    let toggle = nam_tab(NamTabMessage::FolderToggled("Pack".to_owned()));
    assert_eq!(units(&mut app, toggle), 0);
    assert_eq!(units(&mut app, nam_tab(NamTabMessage::Rescan)), 0);

    // A sheet rebuilds the window's widgets going up and coming down.
    let tuner = || Message::Tuner(TunerMessage::Toggle);
    assert_eq!(units(&mut app, tuner()), 1);
    assert_eq!(units(&mut app, tuner()), 1);
    assert_eq!(units(&mut app, Message::OpenSettingsSheet), 1);
    assert_eq!(units(&mut app, Message::CloseSettingsSheet), 1);
    let _ = app.update(tab(Tab::Amp));
    assert_eq!(units(&mut app, tuner()), 0, "not on the NAM tab");
}

/// On the real NAM tab (`render` only: layout needs the headless renderer).
#[cfg(feature = "render")]
mod layout {
    use iced::Point;

    use super::*;
    use crate::app::tests::scroll::layout::Window;
    use crate::components::nam_browser::LIST_SCROLL_ID;

    /// The NAM tab on its IRs list: 60 rows and a folder, more than 800 x 600 shows.
    fn irs_app() -> SharedApp<MockBackend> {
        let mut app = app(vec![nam(None)]);
        let mut irs: Vec<String> = (0..60).map(|i| format!("IR {i:02}")).collect();
        irs.push("Pack/IR 60".to_owned());
        app.ir_cabinet_control.replace_available_irs(irs, true);
        app.active_tab = Tab::Nam;
        let _ = app.update(mode(ListMode::Irs));
        app
    }

    fn scroll_of(window: &mut Window, app: &SharedApp<MockBackend>) -> f32 {
        window.range(app, LIST_SCROLL_ID).1
    }

    #[test]
    fn the_list_stays_where_the_player_left_it() {
        let mut app = irs_app();
        let mut window = Window::new();
        // The player's wheel: the list reports its own offset, with its mode (LM-1).
        let reports = window.wheel(&app, Point::new(100.0, 300.0), 240.0);
        assert!(
            matches!(
                reports[..],
                [Message::Nam(NamTabMessage::ListScrolled(ListMode::Irs, y))] if y == 240.0
            ),
            "{reports:?}"
        );
        for report in reports {
            window.send(&mut app, report);
        }
        assert_eq!(app.nam_browser.scroll(), 240.0);

        // The same widget: a row click, a folder and a rescan move nothing, with no help.
        for same in [
            Message::IrSelected("IR 03".to_owned()),
            nam_tab(NamTabMessage::FolderToggled("Pack".to_owned())),
            nam_tab(NamTabMessage::Rescan),
        ] {
            window.send(&mut app, same);
            assert_eq!(scroll_of(&mut window, &app), 240.0);
        }

        // Rebuilt or refilled: another tab, the other mode, a filter, a sheet (LM-2, LM-3).
        let tuner = || Message::Tuner(TunerMessage::Toggle);
        for (away, back) in [
            (
                Message::TabSelected(Tab::Amp),
                Message::TabSelected(Tab::Nam),
            ),
            (mode(ListMode::Models), mode(ListMode::Irs)),
            // Every row matches, so the results overflow too: only the put-back tops them.
            (filter("IR"), filter("")),
            (tuner(), tuner()),
            (Message::OpenSettingsSheet, Message::CloseSettingsSheet),
        ] {
            let leaves = matches!(away, Message::TabSelected(_));
            let sheet = matches!(away, Message::Tuner(_) | Message::OpenSettingsSheet);
            window.send(&mut app, away);
            if sheet {
                assert_eq!(scroll_of(&mut window, &app), 240.0, "under the scrim too");
            } else if !leaves {
                assert_eq!(scroll_of(&mut window, &app), 0.0, "its own offset");
            }
            window.send(&mut app, back);
            assert_eq!(scroll_of(&mut window, &app), 240.0);
        }
    }
}
