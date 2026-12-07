//! Layout checks measured on renders (RL-2b): edges and colours read from pixels, not from
//! the constants the layout is built with.

use iced::keyboard::{self, Key};
use iced::{Color, Event, Point, Size};
use rustortion_core::preset::InputFilterConfig;

use super::by_id;
use super::render::{
    Rendered, click_at, click_then, press_at, render, render_element, render_element_hovered,
};
use crate::components::input_filter_control;
use crate::components::status_slot::{self, BarState, HintKey, StatusKind, StatusSlot};
use crate::messages::{Message, SettingsMessage, StatusMessage};
use crate::theme::{ColorTheme, GUTTER};

fn rgb(color: Color) -> [u8; 3] {
    let [r, g, b, _] = color.into_rgba8();
    [r, g, b]
}

fn pixel(r: &Rendered, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * r.width + x) * 4) as usize;
    [r.rgba[i], r.rgba[i + 1], r.rgba[i + 2]]
}

/// The right-most x holding exactly `color`, anywhere in the image.
fn right_edge(r: &Rendered, color: Color) -> Option<u32> {
    let want = rgb(color);
    (0..r.height)
        .flat_map(|y| (0..r.width).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(r, x, y) == want)
        .map(|(x, _)| x)
        .max()
}

/// Whether any pixel of column `x` holds exactly `color`.
fn column_has(r: &Rendered, x: u32, color: Color) -> bool {
    let want = rgb(color);
    (0..r.height).any(|y| pixel(r, x, y) == want)
}

#[test]
fn bands_end_on_the_hairline_whether_or_not_the_list_scrolls() {
    // RL-1b M1: iced reserves an embedded scrollbar's gap only while it shows, so bands on
    // tabs that fit ran 6 px past the hairline. Band edge = hairline edge = width − gutter.
    for (id, scrolls) in [
        ("standalone-amp-800x600", true),
        ("plugin-amp-900x700", true),
        ("standalone-input-800x600", false),
        ("standalone-cabinet-rail-800x600", false),
        ("plugin-io-900x700", false),
        ("plugin-cabinet-900x700", false),
        ("plugin-effects-900x700", false),
    ] {
        let scene = by_id(id).expect("scene");
        let p = scene.theme.palette();
        let r = render(&scene).expect("render");
        // The thumb sits in the gutter at 788–792 (800 wide): proof the list scrolls or not.
        let thumb_x = r.width - 10;
        assert_eq!(
            column_has(&r, thumb_x, p.track),
            scrolls,
            "{id}: scrollbar shown?"
        );

        let hairline = right_edge(&r, p.line).expect("hairline");
        let band = right_edge(&r, p.band).expect("band");
        let column_edge = r.width - GUTTER as u32 - 1;
        assert_eq!(hairline, column_edge, "{id}: hairline");
        assert_eq!(
            band, hairline,
            "{id}: band ends at {band}, hairline at {hairline}"
        );
    }
}

/// The Input Filters body alone, Highpass on and Lowpass off: 22 px rows, 24 px apart
/// (`input-800x600.png`).
fn filters(theme: ColorTheme) -> iced::Element<'static, Message> {
    let config = InputFilterConfig {
        hp_enabled: true,
        lp_enabled: false,
        ..InputFilterConfig::default()
    };
    input_filter_control::view(&config, theme)
}

const FILTERS: Size = Size::new(760.0, 46.0);
/// Top of the Lowpass row.
const LOWPASS: u32 = 24;

#[test]
fn an_off_filter_dims_its_slider_but_not_its_name_and_still_drags() {
    // I-3: the off filter's slider and value go through the dim theme (no accent fill), the
    // checkbox and name keep full contrast, and the slider still emits its message.
    let theme = ColorTheme::Rail;
    let p = theme.palette();
    let r = render_element(filters(theme), FILTERS, &theme.theme()).expect("render");
    let accent = rgb(p.accent);
    let row_has = |y0: u32, x0: u32, x1: u32, color: [u8; 3]| {
        (y0..y0 + 22).any(|y| (x0..x1).any(|x| pixel(&r, x, y) == color))
    };
    // Slider column starts at 144 (the label column) in this element.
    assert!(
        row_has(0, 144, 700, accent),
        "Highpass slider has an accent fill"
    );
    assert!(
        !row_has(LOWPASS, 144, 700, accent),
        "Lowpass (off) slider drew accent"
    );

    // The name of the off filter: as bright as the name of the on one.
    let brightest = |y0: u32| {
        (y0..y0 + 22)
            .flat_map(|y| (24..140).map(move |x| (x, y)))
            .map(|(x, y)| pixel(&r, x, y).iter().map(|&c| u32::from(c)).sum::<u32>())
            .max()
            .unwrap_or(0)
    };
    let dimmed_text: u32 = rgb(crate::theme::dim_color(p.text, p.window))
        .iter()
        .map(|&c| u32::from(c))
        .sum();
    assert!(
        brightest(LOWPASS) > dimmed_text + 30,
        "Lowpass name is dimmed: {} vs dimmed text {dimmed_text}",
        brightest(LOWPASS)
    );

    // A press on the off filter's slider still sets its cutoff.
    let messages = press_at(filters(theme), FILTERS, Point::new(600.0, 35.0)).expect("press");
    assert!(
        messages
            .iter()
            .any(|m| matches!(m, Message::InputFilterLowpassCutoff(_))),
        "no Lowpass cutoff message: {messages:?}"
    );
}

/// The left and right x of the sheet: the run of exact window colour through row `y`,
/// which under the scrim only the sheet has.
fn sheet_edges(r: &Rendered, y: u32, window: Color) -> (u32, u32) {
    let want = rgb(window);
    let xs: Vec<u32> = (0..r.width).filter(|&x| pixel(r, x, y) == want).collect();
    (*xs.first().expect("sheet"), *xs.last().expect("sheet"))
}

#[test]
fn dialog_sheets_are_centred_at_their_widths_with_bands_edge_to_edge() {
    // D-1: 640 for Settings, MIDI and Hotkeys, 480 for the Tuner, centred on an 800 window.
    // D-3: bands run from the sheet's padding edge to its other padding edge.
    for (id, width) in [
        ("standalone-settings-rail-800x600", 640),
        ("standalone-midi-rail-800x600", 640),
        ("standalone-hotkeys-rail-800x600", 640),
        ("standalone-tuner-rail-800x600", 480),
    ] {
        let scene = by_id(id).expect("scene");
        let p = scene.theme.palette();
        let r = render(&scene).expect("render");
        let left = (800 - width) / 2;
        // A row in the sheet's top padding, where nothing is drawn over it.
        let top = (0..r.height)
            .find(|&y| pixel(&r, 400, y) == rgb(p.window))
            .expect("sheet top");
        assert_eq!(
            sheet_edges(&r, top + 2, p.window),
            (left, left + width - 1),
            "{id}"
        );
        if width == 640 {
            let band = right_edge(&r, p.band).expect("band");
            assert_eq!(band, left + width - GUTTER as u32 - 1, "{id}: band end");
        }
    }
}

/// Every point in the window's left strip (outside any sheet) that publishes a message.
fn live_points(scene_id: &str) -> Vec<(Point, Vec<Message>)> {
    let scene = by_id(scene_id).expect("scene");
    let app = scene.app();
    (150..560)
        .step_by(6)
        .flat_map(|y| {
            (24..76)
                .step_by(6)
                .map(move |x| Point::new(x as f32, y as f32))
        })
        .filter_map(|at| {
            let messages = click_at(scene.root(&app), scene.size, at).expect("click");
            (!messages.is_empty()).then_some((at, messages))
        })
        .collect()
}

#[test]
fn the_scrim_takes_every_click_and_sends_what_esc_sends() {
    // D-2: the window under a sheet is drawn but takes no clicks. SE-9a: a click on the
    // scrim sends the sheet's Esc message, and only that.
    let window = live_points("standalone-amp-rail-800x600");
    assert!(!window.is_empty(), "no live point on the bare window");
    for (id, esc) in [
        ("standalone-settings-rail-800x600", "Settings(Close)"),
        ("standalone-tuner-rail-800x600", "Tuner(Toggle)"),
        ("standalone-midi-rail-800x600", "Midi(Close)"),
        (
            "standalone-midi-learning-rail-800x600",
            "Midi(CancelLearning)",
        ),
    ] {
        let scene = by_id(id).expect("scene");
        let app = scene.app();
        for (at, _) in &window {
            let messages = click_at(scene.root(&app), scene.size, *at).expect("click");
            let sent: Vec<String> = messages.iter().map(|m| format!("{m:?}")).collect();
            assert_eq!(sent, [esc], "{id}: press at {at:?}");
        }
    }
}

#[test]
fn a_click_inside_a_sheet_never_reaches_the_scrim() {
    // SE-9a: the sheet's own padding, left of every row, takes the click and sends nothing.
    for id in [
        "standalone-settings-rail-800x600",
        "standalone-midi-rail-800x600",
        "standalone-hotkeys-rail-800x600",
    ] {
        let scene = by_id(id).expect("scene");
        let (top, bottom) = sheet_rows(
            &render(&scene).expect("render"),
            scene.theme.palette().window,
        );
        let app = scene.app();
        for y in (top + 2..bottom - 1).step_by(10) {
            let at = Point::new(90.0, y as f32);
            let messages = click_at(scene.root(&app), scene.size, at).expect("click");
            assert!(
                messages.is_empty(),
                "{id}: press at {at:?} sent {messages:?}"
            );
        }
    }
}

/// The y of every section band's top edge in the Settings sheet (x = 105, left of the titles).
fn band_tops(r: &Rendered, band: Color) -> Vec<u32> {
    let want = rgb(band);
    (1..r.height)
        .filter(|&y| pixel(r, 105, y) == want && pixel(r, 105, y - 1) != want)
        .collect()
}

/// The sheet's first and last row: the window colour in its left padding (x = 90).
fn sheet_rows(r: &Rendered, window: Color) -> (u32, u32) {
    let want = rgb(window);
    let ys: Vec<u32> = (0..r.height).filter(|&y| pixel(r, 90, y) == want).collect();
    (*ys.first().expect("sheet"), *ys.last().expect("sheet"))
}

/// SE-11 without the Zoom row (RL-3k adds its 22 px row and 2 px gap): content 593 − 24.
const SETTINGS_CONTENT: u32 = 593 - 24;
/// SE-11 at 800×600: the body runs 75–560.
const SETTINGS_BODY: (u32, u32) = (75, 560);

#[test]
fn the_settings_body_scrolls_under_a_pinned_title() {
    // SE-2, SE-11: the sheet fills 20–580, the body starts at 75, and opened it shows the
    // five bands from JACK down to General.
    let opened = by_id("standalone-settings-rail-800x600").expect("scene");
    let p = opened.theme.palette();
    let r = render(&opened).expect("render");
    assert_eq!(sheet_rows(&r, p.window), (20, 579));
    let tops = band_tops(&r, p.band);
    assert_eq!(tops.len(), 5, "{tops:?}");
    assert_eq!(tops[0], SETTINGS_BODY.0, "JACK band at the body's top");
    // JACK 70 + 14, Audio 194 + 14, Engine 67 + 14, Controls 50 + 14 (`settings-800x600`).
    assert_eq!(tops, [75, 159, 367, 448, 512]);
    // SE-12: the 4 px thumb sits in the sheet's right padding, 708–712.
    assert!(column_has(&r, 710, p.track), "the body scrolls");

    // At the end the body has moved by content − body height, and the title has not.
    let end = by_id("standalone-settings-end-rail-800x600").expect("scene");
    let r_end = render(&end).expect("render");
    let scroll = SETTINGS_CONTENT - (SETTINGS_BODY.1 - SETTINGS_BODY.0);
    let shifted: Vec<u32> = tops
        .iter()
        .filter_map(|&y| y.checked_sub(scroll))
        .filter(|&y| y >= SETTINGS_BODY.0)
        .collect();
    assert_eq!(band_tops(&r_end, p.band), shifted);
    assert_eq!(sheet_rows(&r_end, p.window), (20, 579));
}

#[test]
fn the_jack_warning_box_is_34_px() {
    // SE-3: a mismatch adds exactly the fixed warning box under the JACK rows.
    let plain = by_id("standalone-settings-rail-800x600").expect("scene");
    let mismatch = by_id("standalone-settings-mismatch-rail-800x600").expect("scene");
    let p = plain.theme.palette();
    let plain = band_tops(&render(&plain).expect("render"), p.band);
    let mismatch = band_tops(&render(&mismatch).expect("render"), p.band);
    assert_eq!(mismatch[0], plain[0]);
    for (m, p) in mismatch.iter().zip(&plain).skip(1) {
        assert_eq!(m - p, 34, "{mismatch:?} against {plain:?}");
    }
}

#[test]
fn pending_audio_rows_do_not_raise_the_jack_warning() {
    // `settings-unapplied`: buffer 128 picked, 256 applied and running. JACK is compared with
    // the applied request, so no warning box and no band moves; the sheet still says the row
    // is not applied.
    let plain = by_id("standalone-settings-rail-800x600").expect("scene");
    let unapplied = by_id("standalone-settings-unapplied-rail-800x600").expect("scene");
    let p = plain.theme.palette();
    let r = render(&unapplied).expect("render");
    assert_eq!(
        band_tops(&r, p.band),
        band_tops(&render(&plain).expect("render"), p.band)
    );
    // The JACK rows (103–145) hold success green and no warning colour.
    let row_has =
        |color: Color| (103..146).any(|y| (280..640).any(|x| pixel(&r, x, y) == rgb(color)));
    assert!(row_has(p.success), "JACK values match the applied request");
    assert!(!row_has(p.warning), "no mismatch shown for a pending row");
}

#[test]
fn a_tall_window_shows_the_whole_settings_sheet() {
    // SE-11: nothing scrolls at 1280×800; the sheet is its content plus title and padding
    // (668 there with the Zoom row).
    let scene = by_id("standalone-settings-rail-1280x800").expect("scene");
    let p = scene.theme.palette();
    let r = render(&scene).expect("render");
    let want = rgb(p.window);
    let ys: Vec<u32> = (0..r.height)
        .filter(|&y| pixel(&r, 330, y) == want)
        .collect();
    let height = ys.last().expect("sheet") - ys.first().expect("sheet") + 1;
    assert_eq!(height, 668 - 24);
    // No thumb in the sheet's right padding (x = 710 at 800 wide, 950 here).
    assert!(!column_has(&r, 950, p.track), "nothing scrolls");
}

/// A key press as the window delivers it.
fn key(key: Key, text: Option<&str>) -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed {
        modified_key: key.clone(),
        key,
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: text.map(Into::into),
        repeat: false,
    })
}

#[test]
fn enter_in_the_models_field_commits_and_typing_does_not() {
    // SE-10: Enter in the field and Rescan Models both send the commit; a keystroke only
    // edits the typed path.
    let scene = by_id("standalone-settings-rail-1280x800").expect("scene");
    let app = scene.app();
    let enter = [key(Key::Named(keyboard::key::Named::Enter), None)];
    let commits = |m: &Message| matches!(m, Message::Settings(SettingsMessage::RescanNamModels));
    // x = 600: inside every field, left of the action words.
    let rows: Vec<u32> = (100..760)
        .filter(|&y| {
            let at = Point::new(600.0, y as f32);
            click_then(scene.root(&app), scene.size, at, &enter)
                .expect("click")
                .iter()
                .any(commits)
        })
        .collect();
    assert!(!rows.is_empty(), "Enter in the models field commits");
    let (first, last) = (rows[0], rows[rows.len() - 1]);
    assert!(last - first < 22, "only the one field commits: {rows:?}");
    assert_eq!(rows.len() as u32, last - first + 1, "{rows:?}");

    let typed = [key(Key::Character("x".into()), Some("x"))];
    let at = Point::new(600.0, f32::midpoint(first as f32, last as f32));
    let messages = click_then(scene.root(&app), scene.size, at, &typed).expect("click");
    assert!(
        matches!(
            messages.as_slice(),
            [Message::Settings(SettingsMessage::NamDirChanged(_))]
        ),
        "{messages:?}"
    );
}

#[test]
fn confirm_mapping_waits_for_a_preset() {
    // D-7: Confirm Mapping is disabled until a preset is chosen.
    let confirm = |m: &Message| {
        matches!(
            m,
            Message::Hotkey(crate::messages::HotkeyMessage::ConfirmMapping)
        )
    };
    let chosen = by_id("standalone-hotkeys-rail-800x600").expect("scene");
    let app = chosen.app();
    let at = (200..450)
        .step_by(2)
        .flat_map(|y| {
            (600..690)
                .step_by(10)
                .map(move |x| Point::new(x as f32, y as f32))
        })
        .find(|&at| {
            click_at(chosen.root(&app), chosen.size, at)
                .expect("press")
                .iter()
                .any(confirm)
        })
        .expect("Confirm Mapping takes a press once a preset is chosen");

    let unchosen = by_id("standalone-hotkeys-unchosen-rail-800x600").expect("scene");
    let app = unchosen.app();
    let messages = click_at(unchosen.root(&app), unchosen.size, at).expect("click");
    assert!(!messages.iter().any(confirm), "{messages:?}");
}

// -- Status slot (RL-3 §SS) -----------------------------------------------------

const STATUS_SCENES: [&str; 7] = [
    "standalone-status-hint-rail-800x600",
    "standalone-status-info-rail-800x600",
    "standalone-status-saved-rail-800x600",
    "standalone-status-recorded-rail-800x600",
    "standalone-status-clip-rail-800x600",
    "standalone-status-error-rail-800x600",
    "plugin-status-error-rail-900x700",
];

/// The tab row's height: words, gap and underline (RL-2 T-5).
const TAB_ROW: u32 = 26;

#[test]
fn the_status_slot_never_moves_the_layout() {
    // SS-1, SS-5: every line, however long, draws only inside the tab row between the tabs
    // and the readouts; nothing above, below or beside it moves. Compared with the same
    // scene and an empty slot.
    for id in STATUS_SCENES {
        let scene = by_id(id).expect("scene");
        let p = scene.theme.palette();
        let shown = render(&scene).expect("render");
        let empty = render(&super::Scene {
            prepare: None,
            ..scene.clone()
        })
        .expect("render");

        let edge = shown.width - GUTTER as u32 - 1;
        let hairline = (0..empty.height)
            .find(|&y| pixel(&empty, edge, y) == rgb(p.line))
            .expect("tab hairline");
        let band = hairline + 1 - TAB_ROW..hairline;
        // The readouts' left end (standalone), else past the column's right edge.
        let window = rgb(p.window);
        let slot_end = (shown.width / 2..=edge)
            .find(|&x| band.clone().any(|y| pixel(&empty, x, y) != window))
            .unwrap_or(edge + 1);

        let mut drawn = 0;
        for y in 0..shown.height {
            for x in 0..shown.width {
                if pixel(&shown, x, y) != pixel(&empty, x, y) {
                    assert!(
                        band.contains(&y) && x < slot_end,
                        "{id}: ({x}, {y}) changed outside the slot (rows {band:?}, x < {slot_end})"
                    );
                    drawn += 1;
                }
            }
        }
        assert!(drawn > 0, "{id}: the slot drew nothing");
    }
}

#[test]
fn hovering_a_slider_puts_its_hint_in_the_slot() {
    // SS-7: sliders say what Ctrl-click does.
    let messages =
        press_at(filters(ColorTheme::Rail), FILTERS, Point::new(600.0, 11.0)).expect("press");
    assert!(
        messages.iter().any(|m| matches!(
            m,
            Message::Status(StatusMessage::Hint {
                key: HintKey::Slider { stage: None, field: "/hp_cutoff" },
                text,
            }) if text == crate::tr!(hint_slider)
        )),
        "no slider hint keyed to its field: {messages:?}"
    );
}

#[test]
fn the_slot_tooltip_holds_the_whole_cut_text() {
    // SS-5: the line is cut at the slot's edge; resting the pointer on it shows all of it.
    let full = "Could not save 'Dual Rectifier': Permission denied (os error 13)";
    let theme = ColorTheme::Rail;
    let p = theme.palette();
    let size = Size::new(240.0, 120.0);
    // Rows of the tooltip panel (the field colour) below the 24 px slot.
    let panel_rows = |text: &str| {
        let mut slot = StatusSlot::default();
        slot.report(StatusKind::Error, text, None);
        let root = status_slot::view(&slot, BarState::default());
        let r = render_element_hovered(root, size, &theme.theme(), Point::new(60.0, 12.0))
            .expect("render");
        (24..r.height)
            .filter(|&y| (0..r.width).any(|x| pixel(&r, x, y) == rgb(p.field)))
            .count()
    };
    let short = panel_rows("Saved");
    let long = panel_rows(full);
    assert!(short > 0, "no tooltip on the slot");
    // The slot shows one cut line; the panel wraps the whole text onto more lines.
    assert!(
        long >= short + 12,
        "tooltip {long} rows for the long text, {short} for one line"
    );
}

/// The lowest inked row in `rows` between `x0` and `x1`: the text's baseline (no descenders).
fn ink_bottom(r: &Rendered, rows: std::ops::Range<u32>, x0: u32, x1: u32, window: [u8; 3]) -> u32 {
    rows.filter(|&y| (x0..x1).any(|x| pixel(r, x, y) != window))
        .max()
        .expect("ink")
}

#[test]
fn readouts_slot_and_tabs_share_one_baseline() {
    // TR-3: `xruns` and `CPU` on the tab words' line, as is the slot's text.
    let scene = by_id("standalone-status-saved-rail-800x600").expect("scene");
    let p = scene.theme.palette();
    let r = render(&scene).expect("render");
    let edge = r.width - GUTTER as u32 - 1;
    let hairline = (0..r.height)
        .find(|&y| pixel(&r, edge, y) == rgb(p.line))
        .expect("tab hairline");
    // The words' rows: above the 4 px gap and the 2 px underline.
    let words = hairline + 1 - TAB_ROW..hairline - 6;
    let window = rgb(p.window);
    // INPUT (first tab), the slot's "Saved" and the readouts' "xruns"/"CPU" (from 682).
    let tab = ink_bottom(&r, words.clone(), GUTTER as u32, 60, window);
    let slot = ink_bottom(&r, words.clone(), 340, 380, window);
    let readouts = ink_bottom(&r, words, 682, edge, window);
    assert_eq!(
        (slot, readouts),
        (tab, tab),
        "tab {tab}, slot {slot}, readouts {readouts}"
    );
}

#[test]
fn the_x_dismisses_a_warning_and_a_timed_line_has_none() {
    // SS-4: × at the right end of a warning or error; none on a timed line.
    let size = Size::new(400.0, 24.0);
    let at = Point::new(size.width - 12.0, 12.0);
    let dismiss = |m: &Message| matches!(m, Message::Status(StatusMessage::Dismiss));
    for (kind, has_x) in [
        (StatusKind::Error, true),
        (StatusKind::Warning, true),
        (StatusKind::Success, false),
        (StatusKind::Info, false),
    ] {
        let mut slot = StatusSlot::default();
        slot.report(kind, "Could not save 'Lead': Permission denied", None);
        let root = status_slot::view(&slot, BarState::default());
        let messages = click_at(root, size, at).expect("click");
        assert_eq!(
            messages.iter().any(dismiss),
            has_x,
            "{kind:?}: {messages:?}"
        );
    }
}
