//! Layout checks measured on renders (RL-2b): edges and colours read from pixels, not from
//! the constants the layout is built with.

use iced::keyboard::{self, Key};
use iced::{Color, Event, Point, Rectangle, Size};
use rustortion_core::ir::cabinet::DEFAULT_IR_GAIN;
use rustortion_core::preset::InputFilterConfig;

use super::by_id;
use super::render::{
    Rendered, click_at, click_then, press_at, render, render_element, render_element_hovered,
    render_element_pressed,
};
use crate::components::input_filter_control;
use crate::components::preset_bar::ShareLooks;
use crate::components::status_slot::{self, BarState, HintKey, StatusKind, StatusSlot};
use crate::messages::{Message, SettingsMessage, StatusMessage};
use crate::tabs::Tab;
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
    // The run through the centre: a scrimmed pixel behind the sheet can match the window colour.
    let want = rgb(window);
    let mid = r.width / 2;
    assert_eq!(pixel(r, mid, y), want, "sheet at the centre of row {y}");
    let left = (0..mid)
        .rev()
        .find(|&x| pixel(r, x, y) != want)
        .map_or(0, |x| x + 1);
    let right = (mid..r.width)
        .find(|&x| pixel(r, x, y) != want)
        .map_or(r.width - 1, |x| x - 1);
    (left, right)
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
fn the_plugin_tuner_scrim_takes_every_click_and_closes_it() {
    // TUNER-P: the shared sheet's scrim in the plugin, as in the standalone (SE-9a).
    let window = live_points("plugin-amp-900x700");
    assert!(!window.is_empty(), "no live point on the bare window");
    let scene = by_id("plugin-tuner-900x700").expect("scene");
    let app = scene.app();
    for (at, _) in &window {
        let messages = click_at(scene.root(&app), scene.size, *at).expect("click");
        let sent: Vec<String> = messages.iter().map(|m| format!("{m:?}")).collect();
        assert_eq!(sent, ["Tuner(Toggle)"], "press at {at:?}");
    }
}

#[test]
fn the_plugin_settings_scrim_takes_every_click_and_closes_it() {
    // PL-1, SE-9a: a scrim click sends what Esc sends there, and that closes the sheet.
    let window = live_points("plugin-amp-900x700");
    assert!(!window.is_empty(), "no live point on the bare window");
    let scene = by_id("plugin-settings-900x700").expect("scene");
    let app = scene.app();
    for (at, _) in &window {
        let messages = click_at(scene.root(&app), scene.size, *at).expect("click");
        let sent: Vec<String> = messages.iter().map(|m| format!("{m:?}")).collect();
        assert_eq!(sent, ["CloseSettingsSheet"], "press at {at:?}");
    }
    let (at, _) = window[0];
    let mut app = scene.app();
    for message in click_at(scene.root(&app), scene.size, at).expect("click") {
        let _ = app.update(message);
    }
    assert!(!app.show_settings, "the scrim click closed the sheet");
}

/// PL-5, the Zoom row included.
const PLUGIN_SHEET_HEIGHT: u32 = 254;

#[test]
fn the_plugin_settings_sheet_is_480_wide_centred_with_fields_after_a_144_column() {
    // PL-1: 480 px, centred on 900×700; PL-5's height, whichever NAM note.
    // Fields start at the sheet's 20 px padding + 10 px row inset + the 144 px label column.
    for id in [
        "plugin-settings-900x700",
        "plugin-settings-mismatch-900x700",
    ] {
        let scene = by_id(id).expect("scene");
        let p = scene.theme.palette();
        let r = render(&scene).expect("render");
        let left = (900 - 480) / 2;
        let (top, bottom) = sheet_rows_at(&r, left + 5, p.window);
        assert_eq!(
            bottom - top + 1,
            PLUGIN_SHEET_HEIGHT,
            "{id}: {top}–{bottom}"
        );
        assert_eq!(top, (700 - PLUGIN_SHEET_HEIGHT) / 2, "{id}: centred");
        assert_eq!(
            sheet_edges(&r, top + 2, p.window),
            (left, left + 479),
            "{id}"
        );
        // The Language field's first column, on its row (title 25, gap 10, band 24 + 4).
        let language_y = top + 20 + 25 + 10 + 28 + 11;
        let field_left = (left..left + 480)
            .find(|&x| pixel(&r, x, language_y) == rgb(p.field))
            .expect("Language field");
        assert_eq!(field_left, left + 20 + 10 + 144, "{id}: label column");
    }
}

#[test]
fn the_plugin_input_tab_has_no_engine_section() {
    // CA-3: Pitch Shift and Input Filters, nothing under them; oversampling is in the sheet.
    let scene = by_id("plugin-io-900x700").expect("scene");
    let p = scene.theme.palette();
    let r = render(&scene).expect("render");
    // Mid-band, clear of every title.
    let x = 400;
    let bands = (1..r.height)
        .filter(|&y| pixel(&r, x, y) == rgb(p.band) && pixel(&r, x, y - 1) != rgb(p.band))
        .count();
    assert_eq!(bands, 2, "Pitch Shift and Input Filters only");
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
    sheet_rows_at(r, 90, window)
}

/// The first and last row holding the window colour in column `x`.
fn sheet_rows_at(r: &Rendered, x: u32, window: Color) -> (u32, u32) {
    let want = rgb(window);
    let ys: Vec<u32> = (0..r.height).filter(|&y| pixel(r, x, y) == want).collect();
    (*ys.first().expect("sheet"), *ys.last().expect("sheet"))
}

/// SE-11, the Zoom row included.
const SETTINGS_CONTENT: u32 = 593;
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
    // SE-11: nothing scrolls at 1280×800; the sheet is its content plus title and padding.
    let scene = by_id("standalone-settings-rail-1280x800").expect("scene");
    let p = scene.theme.palette();
    let r = render(&scene).expect("render");
    let want = rgb(p.window);
    let ys: Vec<u32> = (0..r.height)
        .filter(|&y| pixel(&r, 330, y) == want)
        .collect();
    let height = ys.last().expect("sheet") - ys.first().expect("sheet") + 1;
    assert_eq!(height, 668);
    // No thumb in the sheet's right padding (x = 710 at 800 wide, 950 here).
    assert!(!column_has(&r, 950, p.track), "nothing scrolls");
}

/// The first row holding `line` in column `x`, from the top.
fn first_row(r: &Rendered, x: u32, line: Color) -> u32 {
    (0..r.height)
        .find(|&y| pixel(r, x, y) == rgb(line))
        .expect("line")
}

#[test]
fn a_zoomed_scene_is_the_same_layout_drawn_larger() {
    // ZM-2, ZM-3: 150 % in 1200×900 is the 800×600 layout, every length × 1.5.
    let plain = by_id("standalone-amp-rail-800x600").expect("scene");
    let zoomed = by_id("standalone-zoom-150-rail-1200x900").expect("scene");
    let p = plain.theme.palette();
    let a = render(&plain).expect("render");
    let b = render(&zoomed).expect("render");
    assert_eq!((b.width, b.height), (1200, 900));
    let gutter = GUTTER as u32;
    let plain_line = first_row(&a, a.width - gutter - 1, p.line);
    let zoomed_line = first_row(&b, b.width - gutter * 3 / 2 - 1, p.line);
    let want = plain_line * 3 / 2;
    assert!(
        zoomed_line.abs_diff(want) <= 1,
        "{zoomed_line} against {want}"
    );
}

#[test]
fn the_zoom_note_is_one_line_right_of_the_pick_inside_the_row() {
    // ZM-4: the note at the Zoom row's right, in the warning colour, never cut by the sheet.
    let small = by_id("standalone-settings-zoom-small-rail-1200x900").expect("scene");
    // The same sheet with the window holding the pick: 150 % chosen and shown.
    let mut fits = small.clone();
    fits.prepare = Some(|app| app.zoom = crate::zoom::ZoomState::new(crate::zoom::UiZoom::P150));
    let p = small.theme.palette();
    let r = render(&small).expect("render");
    let twin = render(&fits).expect("render");
    let warn = rgb(p.warning);
    let note: Vec<(u32, u32)> = (0..r.height)
        .flat_map(|y| (0..r.width).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(&r, x, y) == warn && pixel(&twin, x, y) != warn)
        .collect();
    assert!(!note.is_empty(), "the note shows only while too small");
    let (x0, x1) = note
        .iter()
        .fold((u32::MAX, 0), |(lo, hi), &(x, _)| (lo.min(x), hi.max(x)));
    let (y0, y1) = note
        .iter()
        .fold((u32::MAX, 0), |(lo, hi), &(_, y)| (lo.min(y), hi.max(y)));
    // One line of body text at 150 %: less than the 22 px field × 1.5.
    assert!(y1 - y0 < 33, "one line: {y0}..{y1}");
    // The pick's field box ends left of the note, 10 px (× 1.5) and a glyph's bearing away.
    let mid = u32::midpoint(y0, y1);
    let field = rgb(p.field);
    let pick_end = (0..x0)
        .rev()
        .find(|&x| pixel(&r, x, mid) == field)
        .expect("the pick left of the note");
    assert!(
        (15..=19).contains(&(x0 - pick_end - 1)),
        "gap {}",
        x0 - pick_end - 1
    );
    // Inside the row: at least the 10 px row inset (× 1.5) short of the band's right end.
    let band_end = right_edge(&r, p.band).expect("band");
    assert!(x1 + 15 <= band_end, "note ends {x1}, band {band_end}");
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

const STATUS_SCENES: [&str; 8] = [
    "standalone-status-hint-rail-800x600",
    "standalone-status-info-rail-800x600",
    "standalone-status-saved-rail-800x600",
    "standalone-status-recorded-rail-800x600",
    "standalone-status-clip-rail-800x600",
    "standalone-status-error-rail-800x600",
    "plugin-status-error-rail-900x700",
    "standalone-status-imported-rail-800x600",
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
    // SS-5: the line is cut at the slot's edge; resting the pointer on the text shows all of it.
    let full = "Could not save 'Dual Rectifier': Permission denied (os error 13)";
    let theme = ColorTheme::Rail;
    let p = theme.palette();
    let size = Size::new(240.0, 120.0);
    // Rows of the tooltip panel (the field colour) below the 24 px slot.
    let panel_rows = |text: &str| {
        let mut slot = StatusSlot::default();
        slot.report(StatusKind::Error, text, None);
        let root = status_slot::view(&slot, BarState::default());
        let r = render_element_hovered(root, size, &theme.theme(), Point::new(30.0, 12.0))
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
    // INPUT (second tab since TR-1, from 70; its U has the round overshoot the slot's and the
    // readouts' words have), the slot's "Saved" and the readouts' "xruns"/"CPU" (from 682).
    let tab = ink_bottom(&r, words.clone(), 66, 112, window);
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

// -- Preset bar (RL-3 §TB) -------------------------------------------------------

/// The bar's rows at 800×600: row 1 is 20–45 (FR-2).
const BAR_ROWS: std::ops::Range<u32> = 18..47;
/// The bar's middle line, where a click lands on a word or a glyph.
const BAR_Y: f32 = 32.0;

fn colour_distance(a: [u8; 3], b: [u8; 3]) -> u32 {
    a.iter()
        .zip(b)
        .map(|(&x, y)| u32::from(x.abs_diff(y)))
        .sum()
}

/// The pixel in `xs` × `ys` farthest from `window`: the core of the strongest ink there.
fn strongest_ink(
    r: &Rendered,
    xs: std::ops::Range<u32>,
    ys: std::ops::Range<u32>,
    window: [u8; 3],
) -> Option<[u8; 3]> {
    ys.flat_map(|y| xs.clone().map(move |x| (x, y)))
        .map(|(x, y)| pixel(r, x, y))
        .filter(|&c| colour_distance(c, window) > 30)
        .max_by_key(|&c| colour_distance(c, window))
}

/// Which of `candidates` is nearest to `c`.
fn nearest<'a>(c: [u8; 3], candidates: &[(&'a str, Color)]) -> &'a str {
    candidates
        .iter()
        .min_by_key(|(_, k)| colour_distance(c, rgb(*k)))
        .map(|(name, _)| *name)
        .expect("candidates")
}

/// The first inked x at or after `from` on the bar's rows.
fn first_ink(r: &Rendered, from: u32, window: [u8; 3]) -> u32 {
    (from..r.width)
        .find(|&x| BAR_ROWS.clone().any(|y| pixel(r, x, y) != window))
        .expect("ink")
}

#[test]
fn the_share_looks_show_only_when_their_flag_is_set() {
    // TB-5a, TB-15a are drawn behind flags; with them false nothing of them shows:
    // `Save As...` starts 4 px after `›` (text at 262) in the text colour.
    let p = ColorTheme::Rail.palette();
    let colours = [
        ("text", p.text),
        ("meta", p.meta),
        ("warning", p.warning),
        ("disabled", p.disabled),
        ("title", p.title),
    ];
    let window = rgb(p.window);
    // Past `›`'s cell (228–252).
    let after_next = 253;
    for (id, x, colour) in [
        ("standalone-bar-rest-rail-800x600", 262, "text"),
        ("standalone-bar-busy-rail-800x600", 262, "disabled"),
        ("standalone-bar-gone-rail-800x600", 260, "warning"),
    ] {
        let r = render(&by_id(id).expect("scene")).expect("render");
        let first = first_ink(&r, after_next, window);
        assert!(
            first.abs_diff(x) <= 1,
            "{id}: first ink after › at {first}, want {x}"
        );
        let ink = strongest_ink(&r, first..first + 30, BAR_ROWS, window).expect("ink");
        assert_eq!(nearest(ink, &colours), colour, "{id}: {ink:?}");
    }
    for s in super::all() {
        let looked = ["-busy", "-gone"].iter().any(|k| s.id.contains(k));
        if !looked {
            assert_eq!(
                s.app().preset_handler.share_looks(),
                ShareLooks::default(),
                "{}",
                s.id
            );
        }
    }
}

type Bounds = (u32, u32, u32, u32);

/// In the bar's list area: the bounds of the pixels exactly `field`, and of the ink inside
/// them (pixels neither the field nor the window colour).
fn list_boxes(r: &Rendered, field: Color, window: [u8; 3]) -> (Bounds, Bounds) {
    let field = rgb(field);
    let bounds = |hit: &dyn Fn([u8; 3]) -> bool| -> Bounds {
        let pts: Vec<(u32, u32)> = BAR_ROWS
            .flat_map(|y| (40..234).map(move |x| (x, y)))
            .filter(|&(x, y)| hit(pixel(r, x, y)))
            .collect();
        let xs = || pts.iter().map(|p| p.0);
        let ys = || pts.iter().map(|p| p.1);
        (
            xs().min().expect("pts"),
            xs().max().expect("pts"),
            ys().min().expect("pts"),
            ys().max().expect("pts"),
        )
    };
    (
        bounds(&|c| c == field),
        bounds(&|c| c != field && c != window),
    )
}

#[test]
fn the_locked_list_is_the_live_list_s_box() {
    // TB-17 / F-5: the look-alike swaps in without a pixel jump: the same field box, its name
    // and handle on the same pixels, only in the disabled colour.
    let p = ColorTheme::Rail.palette();
    let window = rgb(p.window);
    let live = render(&by_id("standalone-bar-rest-rail-800x600").expect("scene")).expect("render");
    let locked =
        render(&by_id("standalone-bar-delete-rail-800x600").expect("scene")).expect("render");
    let (live_box, live_ink) = list_boxes(&live, p.field, window);
    let (locked_box, locked_ink) = list_boxes(&locked, p.field, window);
    // TB-7: 46–226 across; 22 tall, its last row anti-aliased (not exactly the field colour).
    let (x0, x1, y0, y1) = live_box;
    assert_eq!((x0, x1 + 1), (46, 226), "the live list is 180 wide at 46");
    assert!((21..=22).contains(&(y1 + 1 - y0)), "height {}", y1 + 1 - y0);
    assert_eq!(locked_box, live_box, "field box");
    assert_eq!(locked_ink, live_ink, "name and handle");
    let ink = strongest_ink(&locked, 56..120, BAR_ROWS, rgb(p.field)).expect("name");
    let colours = [("disabled", p.disabled), ("title", p.title)];
    assert_eq!(nearest(ink, &colours), "disabled");
}

#[test]
fn nothing_in_the_bar_moves_when_recording_starts_or_passes_an_hour() {
    // TB-16: the Record box is as wide as its widest label; only its own pixels change.
    let idle = render(&by_id("standalone-bar-rest-rail-800x600").expect("scene")).expect("render");
    let window = rgb(ColorTheme::Rail.palette().window);
    // The Record box: from the dot, less the box's padding, to 4 px before the ⚙ cell.
    let dot = first_ink(&idle, 682, window);
    let (x0, x1) = (dot - 6, 760);
    for id in [
        "standalone-bar-recording-rail-800x600",
        "standalone-bar-recording-hour-rail-800x600",
    ] {
        let rec = render(&by_id(id).expect("scene")).expect("render");
        for y in BAR_ROWS {
            for x in (0..x0).chain(x1..idle.width) {
                assert_eq!(
                    pixel(&rec, x, y),
                    pixel(&idle, x, y),
                    "{id}: ({x}, {y}) moved"
                );
            }
        }
        let changed = (x0..x1).any(|x| {
            BAR_ROWS
                .clone()
                .any(|y| pixel(&rec, x, y) != pixel(&idle, x, y))
        });
        assert!(changed, "{id}: the Record box did not change");
    }
}

fn preset_messages(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .filter(|m| matches!(m, Message::Preset(_)))
        .map(|m| format!("{m:?}"))
        .collect()
}

fn bar_click(id: &str, x: f32) -> Vec<Message> {
    let scene = by_id(id).expect("scene");
    let app = scene.app();
    click_at(scene.root(&app), scene.size, Point::new(x, BAR_Y)).expect("click")
}

#[test]
fn prev_and_next_select_the_neighbours_and_stop_at_the_ends() {
    // TB-4: the scene list is Clean, Crunch (selected), Lead, Bass, in that order.
    let rest = "standalone-bar-rest-rail-800x600";
    assert_eq!(
        preset_messages(&bar_click(rest, 32.0)),
        [r#"Preset(Select("Scene Clean"))"#]
    );
    assert_eq!(
        preset_messages(&bar_click(rest, 240.0)),
        [r#"Preset(Select("Scene Lead"))"#]
    );
    assert!(preset_messages(&bar_click("standalone-bar-first-rail-800x600", 32.0)).is_empty());
    assert!(preset_messages(&bar_click("standalone-bar-empty-rail-800x600", 240.0)).is_empty());
    // A prompt locks ‹, the list and ›.
    for x in [32.0, 136.0, 240.0] {
        let sent = bar_click("standalone-bar-delete-rail-800x600", x);
        assert!(preset_messages(&sent).is_empty(), "x {x}: {sent:?}");
    }
}

/// UN-1: ↩ (519) and ↪ (543) send nothing while off and Undo / Redo while on.
#[test]
fn the_history_glyphs_act_only_when_on() {
    let history = |messages: &[Message]| -> Vec<String> {
        messages
            .iter()
            .filter(|m| matches!(m, Message::Undo | Message::Redo))
            .map(|m| format!("{m:?}"))
            .collect()
    };
    for x in [519.0, 543.0] {
        let sent = bar_click("standalone-bar-rest-rail-800x600", x);
        assert!(history(&sent).is_empty(), "x {x}: {sent:?}");
    }
    let both = "standalone-bar-undo-redo-rail-800x600";
    assert_eq!(history(&bar_click(both, 519.0)), ["Undo"]);
    assert_eq!(history(&bar_click(both, 543.0)), ["Redo"]);
    let redo_only = "standalone-bar-redo-rail-800x600";
    assert!(history(&bar_click(redo_only, 519.0)).is_empty());
    assert_eq!(history(&bar_click(redo_only, 543.0)), ["Redo"]);
}

#[test]
fn disabled_words_never_act_but_give_their_hint() {
    // TB-5: Revert, ↩ and ↪ are off; Delete on a file deleted elsewhere, and Save As...
    // while a save is on its way.
    for (id, x) in [
        ("standalone-bar-rest-rail-800x600", 475.0),
        ("standalone-bar-rest-rail-800x600", 519.0),
        ("standalone-bar-rest-rail-800x600", 543.0),
        ("standalone-bar-gone-rail-800x600", 476.0),
        ("standalone-bar-busy-rail-800x600", 290.0),
    ] {
        let sent = bar_click(id, x);
        assert!(preset_messages(&sent).is_empty(), "{id} x {x}: {sent:?}");
    }
    let hinted = |id: &str, x: f32, want: &str| {
        let sent = bar_click(id, x);
        assert!(
            sent.iter().any(|m| matches!(
                m,
                Message::Status(StatusMessage::Hint { text, .. }) if text == want
            )),
            "{id} x {x}: {sent:?}"
        );
    };
    hinted(
        "standalone-bar-rest-rail-800x600",
        475.0,
        crate::tr!(hint_nothing_to_revert),
    );
    hinted(
        "standalone-bar-gone-rail-800x600",
        476.0,
        crate::tr!(hint_gone_no_delete),
    );
}

#[test]
fn delete_asks_in_place_and_only_yes_answers_it() {
    // TB-15: the word asks; across the prompt's row only Yes leads to the delete.
    assert_eq!(
        preset_messages(&bar_click("standalone-bar-rest-rail-800x600", 420.0)),
        [r#"Preset(Gui(AskDelete("Scene Crunch")))"#]
    );
    let mut sent = Vec::new();
    for x in (0..800).step_by(4) {
        sent.extend(preset_messages(&bar_click(
            "standalone-bar-delete-rail-800x600",
            x as f32,
        )));
    }
    let has = |want: &str| sent.iter().any(|m| m == want);
    assert!(has("Preset(Gui(ConfirmOverwrite))"), "no Yes: {sent:?}");
    assert!(has("Preset(Gui(PromptNo))"), "no No: {sent:?}");
    assert!(!sent.iter().any(|m| m.contains("Delete(")), "{sent:?}");
}

#[test]
fn the_gear_opens_each_host_s_settings() {
    // TB-6: Settings in the standalone, the sheet in the plugin.
    let sent = bar_click("standalone-bar-rest-rail-800x600", 775.0);
    assert!(
        sent.iter()
            .any(|m| matches!(m, Message::Settings(SettingsMessage::Open))),
        "{sent:?}"
    );
    let scene = by_id("plugin-amp-900x700").expect("scene");
    let app = scene.app();
    let sent = click_at(scene.root(&app), scene.size, Point::new(875.0, BAR_Y)).expect("click");
    assert!(
        sent.iter().any(|m| matches!(m, Message::OpenSettingsSheet)),
        "{sent:?}"
    );
}

#[test]
fn the_width_estimate_never_falls_short_of_the_drawn_text() {
    // `fit_question` trusts `estimated_width`; it must cover what Inter actually draws.
    use crate::components::preset_bar::estimated_width;
    let theme = ColorTheme::Rail;
    let window = rgb(theme.palette().window);
    for s in [
        "Overwrite 'Dual Rectifier Lead Scooped Mids Drop C Rhythm Left'?",
        "Delete 'Scene Crunch'?",
        "WWWWMMMM@@%%",
        "mmmmwwwwmmmm",
        "iiiilllljjjj''''",
        "0123456789 ?!",
        "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
        "abcdefghijklmnopqrstuvwxyz",
        "Overwrite 'Dual Rectifier Lead Sc\u{2026}'?",
    ] {
        let root = iced::widget::text(s)
            .wrapping(iced::widget::text::Wrapping::None)
            .into();
        let r = render_element(root, Size::new(900.0, 24.0), &theme.theme()).expect("render");
        let drawn = (0..r.width)
            .rev()
            .find(|&x| (0..r.height).any(|y| pixel(&r, x, y) != window))
            .map_or(0, |x| x + 1);
        let estimate = estimated_width(s);
        assert!(
            drawn as f32 <= estimate,
            "{s:?}: drawn {drawn}, estimated {estimate}"
        );
    }
}

#[test]
fn a_long_name_shortens_inside_the_prompt_and_the_question_mark_shows() {
    // TB-15: the question stays within 240 px from its start (16 px after `›`), so the
    // container's clip never bites and the closing `'?` is drawn.
    let r = render(&by_id("standalone-bar-overwrite-long-rail-800x600").expect("scene"))
        .expect("render");
    let window = rgb(ColorTheme::Rail.palette().window);
    let start = first_ink(&r, 253, window);
    // The question ends where the first gap wider than a space opens (before `Yes`).
    let mut end = start;
    let mut gap = 0;
    for x in start..r.width {
        if BAR_ROWS.clone().any(|y| pixel(&r, x, y) != window) {
            end = x;
            gap = 0;
        } else {
            gap += 1;
            if gap > 8 {
                break;
            }
        }
    }
    assert!(start.abs_diff(268) <= 2, "question starts at {start}");
    assert!(
        end + 1 - start < 240,
        "question is {} px, cut at 240",
        end + 1 - start
    );
}

// -- Edited mark (RL-3 TB-8, F-6a) ------------------------------------------------

/// The list's middle, where the pointer rests or presses.
const LIST_AT: Point = Point::new(136.0, BAR_Y);
/// TB-7: the list's box across.
const LIST_X: std::ops::Range<u32> = 46..226;
/// Past `›`: from here on the words, whose enabled states change with the mark.
const WORDS_X: u32 = 253;

/// The edited scene's app, and the same app with the edit taken back: nothing but the mark,
/// `Update` and `Revert` may differ between them.
fn edited_twins(id: &str) -> (super::Scene, SceneApp, SceneApp) {
    let scene = by_id(id).expect("scene");
    let edited = scene.app();
    let mut plain = scene.app();
    let _ = plain.update(Message::IrGainChanged(DEFAULT_IR_GAIN));
    assert!(
        edited.is_edited() && edited.preset_handler.shows_edited(),
        "{id}"
    );
    assert!(
        !plain.is_edited() && !plain.preset_handler.shows_edited(),
        "{id}"
    );
    (scene, edited, plain)
}

type SceneApp = crate::app::SharedApp<super::backend::SceneBackend>;

#[derive(Debug, Clone, Copy)]
enum ListState {
    Active,
    Hovered,
    Opened,
}

fn render_list(scene: &super::Scene, app: &SceneApp, state: ListState) -> Rendered {
    let theme = app.iced_theme();
    let root = scene.root(app);
    match state {
        ListState::Active => render_element(root, scene.size, &theme),
        ListState::Hovered => render_element_hovered(root, scene.size, &theme, LIST_AT),
        ListState::Opened => render_element_pressed(root, scene.size, &theme, LIST_AT),
    }
    .expect("render")
}

/// Pixels that differ between `a` and `b`, the words aside.
fn diffs_outside_words(a: &Rendered, b: &Rendered) -> Vec<(u32, u32)> {
    (0..a.height)
        .flat_map(|y| (0..a.width).map(move |x| (x, y)))
        .filter(|&(x, y)| !(BAR_ROWS.contains(&y) && x >= WORDS_X))
        .filter(|&(x, y)| pixel(a, x, y) != pixel(b, x, y))
        .collect()
}

#[test]
fn the_edited_mark_lies_over_the_plain_list_to_the_pixel() {
    // F-6a: the ` *` overlay leaves the stock list's field, name and handle on the plain list's
    // pixels, closed, hovered and open, in Rail and Tokyo Night. Only the mark's pixels change:
    // just after the name, before the handle, in the accent (TB-8).
    for id in [
        "standalone-bar-edited-rail-800x600",
        "standalone-bar-edited-800x600",
    ] {
        let (scene, edited, plain) = edited_twins(id);
        let p = scene.theme.palette();
        let closed = render_list(&scene, &plain, ListState::Active);
        let ((x0, x1, y0, y1), _) = list_boxes(&closed, p.field, rgb(p.window));
        assert_eq!((x0, x1 + 1), (LIST_X.start, LIST_X.end), "{id}: list box");
        // The name's last inked column, inside the box and short of the handle's cell.
        let name_end = (x0 + 1..x1 - 24)
            .filter(|&x| (y0 + 1..y1).any(|y| pixel(&closed, x, y) != rgb(p.field)))
            .max()
            .expect("name ink");

        for state in [ListState::Active, ListState::Hovered, ListState::Opened] {
            let a = render_list(&scene, &plain, state);
            let b = render_list(&scene, &edited, state);
            let diffs = diffs_outside_words(&a, &b);
            assert!(!diffs.is_empty(), "{id} {state:?}: no mark drawn");
            for &(x, y) in &diffs {
                assert!(
                    (y0..=y1).contains(&y) && x > name_end && x < x1 - 12,
                    "{id} {state:?}: ({x}, {y}) differs outside the mark"
                );
            }
            let first = diffs.iter().map(|d| d.0).min().expect("diffs");
            assert!(
                (1..=8).contains(&(first - name_end)),
                "{id} {state:?}: the mark starts {} px after the name",
                first - name_end
            );
            let background = pixel(&a, x0 + 2, y0.midpoint(y1));
            let ink = diffs
                .iter()
                .map(|&(x, y)| pixel(&b, x, y))
                .max_by_key(|&c| colour_distance(c, background))
                .expect("ink");
            let colours = [
                ("accent", p.accent),
                ("title", p.title),
                ("disabled", p.disabled),
            ];
            assert_eq!(nearest(ink, &colours), "accent", "{id} {state:?}: {ink:?}");
        }

        // Proof the open state is open: its menu draws below the bar.
        let open = render_list(&scene, &plain, ListState::Opened);
        let menu = (BAR_ROWS.end..BAR_ROWS.end + 60).any(|y| {
            LIST_X
                .clone()
                .any(|x| pixel(&open, x, y) != pixel(&closed, x, y))
        });
        assert!(menu, "{id}: the pressed list did not open");
    }
}

#[test]
fn the_locked_list_shows_the_mark_in_the_disabled_colour() {
    // TB-8 with TB-17: while a prompt is up the look-alike carries the ` *` in the disabled
    // colour, after the same name on the same pixels; the prompt is the same in both.
    let p = ColorTheme::Rail.palette();
    let plain =
        render(&by_id("standalone-bar-delete-rail-800x600").expect("scene")).expect("render");
    let edited = render(&by_id("standalone-bar-edited-locked-rail-800x600").expect("scene"))
        .expect("render");
    let diffs: Vec<(u32, u32)> = (0..plain.height)
        .flat_map(|y| (0..plain.width).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(&plain, x, y) != pixel(&edited, x, y))
        .collect();
    assert!(!diffs.is_empty(), "no mark drawn");
    for &(x, y) in &diffs {
        assert!(
            BAR_ROWS.contains(&y) && LIST_X.contains(&x),
            "({x}, {y}) differs outside the list"
        );
    }
    let ink = diffs
        .iter()
        .map(|&(x, y)| pixel(&edited, x, y))
        .max_by_key(|&c| colour_distance(c, rgb(p.field)))
        .expect("ink");
    let colours = [
        ("accent", p.accent),
        ("disabled", p.disabled),
        ("title", p.title),
    ];
    assert_eq!(nearest(ink, &colours), "disabled", "{ink:?}");
}

#[test]
fn update_and_revert_act_once_edited() {
    // TB-5 / TB-8: at rest both are off (the rest scene's checks above); edited, `Update`
    // (about 340–385 at 800) sends Update and `Revert` sends Revert.
    let id = "standalone-bar-edited-rail-800x600";
    assert_eq!(
        preset_messages(&bar_click(id, 475.0)),
        ["Preset(Revert)"],
        "Revert"
    );
    assert_eq!(
        preset_messages(&bar_click(id, 360.0)),
        ["Preset(Update)"],
        "Update"
    );
    for x in [360.0, 475.0] {
        assert!(
            preset_messages(&bar_click("standalone-bar-rest-rail-800x600", x)).is_empty(),
            "x {x}: acts at rest"
        );
    }
}

// -- RL-3d2 review fix round -------------------------------------------------------

/// Inked column runs of `r`, split where more than 8 blank columns lie between them.
fn ink_runs(r: &Rendered, window: [u8; 3]) -> Vec<(u32, u32)> {
    let inked = |x: u32| (0..r.height).any(|y| pixel(r, x, y) != window);
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for x in (0..r.width).filter(|&x| inked(x)) {
        match runs.last_mut() {
            Some((_, end)) if x - *end <= 9 => *end = x,
            _ => runs.push((x, x)),
        }
    }
    runs
}

#[test]
fn the_action_is_8_px_after_the_text_and_a_long_line_cuts_only_the_text() {
    // SS-6: the action's box 8 px after the text's, its label 6 px into the box. SS-5: a line
    // too long for the slot is cut and the action stays whole and live.
    let theme = ColorTheme::Rail;
    let window = rgb(theme.palette().window);
    let size = Size::new(300.0, 24.0);
    let line = |text: &str| {
        let mut slot = StatusSlot::default();
        let undo = status_slot::StatusAction::new("Undo", Message::Undo);
        slot.report(StatusKind::Info, text, Some(undo));
        slot
    };
    let runs_of = |slot: &StatusSlot| {
        let root = status_slot::view(slot, BarState::default());
        ink_runs(
            &render_element(root, size, &theme.theme()).expect("render"),
            window,
        )
    };

    let short = line("Removed Tone Stack 2");
    let runs = runs_of(&short);
    assert_eq!(runs.len(), 2, "the text, then the action: {runs:?}");
    let (text, undo) = (runs[0], runs[1]);
    let gap = undo.0 - text.1 - 1;
    // 8 + 6, give or take the glyphs' side bearings.
    assert!(
        (12..=16).contains(&gap),
        "{gap} px from the text's ink to Undo's"
    );

    let long = line("Edits to 'A preset with a name far too long for this slot' are kept in Undo");
    let runs = runs_of(&long);
    let label = *runs.last().expect("ink");
    assert_eq!(label.1 - label.0, undo.1 - undo.0, "Undo drawn whole");
    assert!(label.1 < 299, "Undo inside the slot");
    assert!(
        runs.len() >= 2 && runs[runs.len() - 2].1 + 12 <= label.0,
        "the cut text stops short of Undo: {runs:?}"
    );
    let at = Point::new((label.0 + label.1) as f32 / 2.0, 12.0);
    let messages =
        click_at(status_slot::view(&long, BarState::default()), size, at).expect("click");
    assert!(
        messages.iter().any(|m| matches!(m, Message::Undo)),
        "{messages:?}"
    );
}

/// The messages `task` ends in, its widget operations run against `root` with the field
/// `focused` focused first.
fn run_task(
    root: iced::Element<'_, Message>,
    size: Size,
    focused: Option<&'static str>,
    task: iced::Task<Message>,
) -> Vec<Message> {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::operation::{Outcome, focusable};
    use iced::widget::Id;
    use iced_test::runtime::user_interface::Cache;
    use iced_test::runtime::{Action, UserInterface, task};

    super::render::install_fonts(super::render::FontSet::Embedded).expect("fonts");
    let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        crate::font::EMBEDDED_FONT,
        iced::Pixels(crate::theme::TYPE_BODY),
        Some("tiny-skia"),
    ))
    .expect("headless renderer");
    let mut ui = UserInterface::build(root, size, Cache::default(), &mut renderer);
    if let Some(id) = focused {
        ui.operate(&renderer, &mut focusable::focus(Id::new(id)));
    }
    let mut out = Vec::new();
    let Some(stream) = task::into_stream(task) else {
        return out;
    };
    for action in iced::futures::executor::block_on_stream(stream) {
        match action {
            Action::Output(message) => out.push(message),
            Action::Widget(operation) => {
                let mut next = Some(operation);
                while let Some(mut current) = next.take() {
                    ui.operate(&renderer, &mut current);
                    if let Outcome::Chain(chained) = current.finish() {
                        next = Some(chained);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[test]
fn the_undo_keys_do_nothing_while_a_text_field_has_focus() {
    // UN-1: iced's fields let Ctrl+Z through; while the NAM filter has focus the key is its.
    super::install_nam_models().expect("models");
    let undoes = |id: &str, focused: Option<&'static str>| {
        let scene = by_id(id).expect("scene");
        let app = scene.app();
        let out = run_task(
            scene.root(&app),
            scene.size,
            focused,
            crate::app::unless_typing(Message::Undo),
        );
        out.iter().any(|m| matches!(m, Message::Undo))
    };
    let filter = crate::components::nam_browser::FILTER_ID;
    assert!(
        !undoes("standalone-nam-800x600", Some(filter)),
        "typing in the filter"
    );
    assert!(undoes("standalone-nam-800x600", None), "no field focused");
    assert!(
        undoes("standalone-amp-800x600", None),
        "no field in the window"
    );
}

// -- Layout C: levels row and chain line (RL-3g rev2) ---------------------------------------

/// Row 1 is 20–45 and row 2 55–80 at 10 px apart, so the 26 px tab row is 90–116: its
/// hairline is its last line.
const TAB_HAIRLINE: u32 = 115;

fn tab_hairline(r: &Rendered, line: Color) -> u32 {
    let edge = r.width - GUTTER as u32 - 1;
    (0..r.height)
        .find(|&y| pixel(r, edge, y) == rgb(line))
        .expect("tab hairline")
}

/// The rows holding exactly `color` below the preset bar and above the tab row.
fn bar_rows(r: &Rendered, color: Color) -> Vec<u32> {
    (46..90)
        .filter(|&y| (0..r.width).any(|x| pixel(r, x, y) == rgb(color)))
        .collect()
}

/// Baselines of the chain line's lines, top first: the bottom row of each ink run in the
/// first letter's columns (every line starts with a capital), the last `lines` runs.
fn line_baselines(r: &Rendered, window: [u8; 3], lines: usize) -> Vec<u32> {
    let x0 = GUTTER as u32;
    let inked = |y: u32| (x0..x0 + 7).any(|x| pixel(r, x, y) != window);
    let mut runs: Vec<u32> = Vec::new();
    let mut y = r.height - 1;
    while runs.len() < lines && y > r.height / 2 {
        if inked(y) {
            runs.push(y);
            while inked(y) {
                y -= 1;
            }
        }
        y -= 1;
    }
    runs.reverse();
    runs
}

#[test]
fn row_2_holds_the_meter_and_the_chain_line_grows_upward_from_the_bottom() {
    // Layout C at 800×600 standalone. Row 2 (55–80) is the level blocks' two lines, 11 + 14
    // px; line 1 (55–66) centres the 6 px bars, 57.5–63.5, so rows 58–62 are wholly green.
    let one = by_id("standalone-signal-row-rail-800x600").expect("scene");
    let three = by_id("standalone-chain-wrap-800x600").expect("scene");
    let mut baselines = Vec::new();
    for (scene, lines) in [(&one, 1), (&three, 3)] {
        let p = scene.theme.palette();
        let r = render(scene).expect("render");
        assert_eq!(tab_hairline(&r, p.line), TAB_HAIRLINE, "{}", scene.id);
        let bar = bar_rows(&r, p.success);
        assert_eq!(
            (bar.first().copied(), bar.last().copied(), bar.len()),
            (Some(58), Some(62), 5),
            "{}: bar rows {bar:?}",
            scene.id
        );
        let window = rgb(p.window);
        let bottom = r.height - GUTTER as u32;
        assert!(
            (bottom..r.height).all(|y| (0..r.width).all(|x| pixel(&r, x, y) == window)),
            "{}: ink below the column's bottom edge",
            scene.id
        );
        baselines.push(line_baselines(&r, window, lines));
    }

    // One line: `IN` sits in the 18 px line box 562–580, where a lone `IN` word in an 18 px
    // box puts it.
    let theme = one.theme.theme();
    let word = iced::widget::container(
        crate::components::minimap::word("IN").style(crate::theme::text_meta),
    )
    .height(crate::components::minimap::CHAIN_LINE);
    let lone = render_element(word.into(), Size::new(40.0, 18.0), &theme).expect("render");
    let lone_window = rgb(one.theme.palette().window);
    let in_baseline = (0..lone.height)
        .filter(|&y| (0..lone.width).any(|x| pixel(&lone, x, y) != lone_window))
        .max()
        .expect("IN ink");
    assert_eq!(baselines[0], [562 + in_baseline], "one line");
    // Three lines 20 px apart (18 + 2), the last where the one line was: the line grows upward.
    let b = baselines[0][0];
    assert_eq!(baselines[1], [b - 40, b - 20, b], "three lines");

    // Nothing above the content moves: rows 1–3 are as drawn once the chain is emptied again
    // (one line), the history and the edited mark being the same.
    let a = render(&three).expect("render");
    let emptied = super::Scene {
        messages: || {
            let mut messages = super::chain_wrap();
            messages.push(Message::SetStages(Vec::new()));
            messages
        },
        ..three
    };
    let z = render(&emptied).expect("render");
    assert_eq!(
        line_baselines(&z, rgb(emptied.theme.palette().window), 1),
        [b]
    );
    let changed = (0..=TAB_HAIRLINE)
        .flat_map(|y| (0..a.width).map(move |x| (x, y)))
        .find(|&(x, y)| pixel(&a, x, y) != pixel(&z, x, y));
    assert_eq!(
        changed, None,
        "rows 1–3 differ between one and three chain lines"
    );
}

/// The right-most inked x in rows `ys`, from the column's middle.
fn last_ink(r: &Rendered, ys: std::ops::Range<u32>, window: [u8; 3]) -> u32 {
    (r.width / 2..r.width)
        .filter(|&x| ys.clone().any(|y| pixel(r, x, y) != window))
        .max()
        .expect("ink")
}

#[test]
fn row_2_ends_on_the_column_s_right_edge_with_the_readouts_and_the_gear() {
    // Layout C rule 3: the value's last ink, `CPU 18%`'s and the ⚙'s share one x (±1 px).
    // No ZH scene: CJK needs system fonts, and the language is process-wide.
    let ends: Vec<_> = [
        "standalone-signal-row-rail-800x600",
        "standalone-amp-800x600",
    ]
    .into_iter()
    .map(|id| {
        let scene = by_id(id).expect("scene");
        let r = render(&scene).expect("render");
        let window = rgb(scene.theme.palette().window);
        let gear = last_ink(&r, 20..45, window);
        let levels = last_ink(&r, 55..80, window);
        let readouts = last_ink(&r, TAB_HAIRLINE + 1 - TAB_ROW..TAB_HAIRLINE - 6, window);
        (id, levels, readouts, gear)
    })
    .collect();
    for &(id, levels, readouts, gear) in &ends {
        assert!(
            levels.abs_diff(readouts) <= 1 && levels.abs_diff(gear) <= 1,
            "{id}: row 2 ends at {levels}, readouts at {readouts}, ⚙ at {gear} ({ends:?})"
        );
    }
}

// -- Level blocks (RL-3i) -----------------------------------------------------------------

/// The left-most inked x in rows `ys`.
fn first_ink_in(r: &Rendered, ys: std::ops::Range<u32>, window: [u8; 3]) -> u32 {
    (0..r.width)
        .find(|&x| ys.clone().any(|y| pixel(r, x, y) != window))
        .expect("ink")
}

/// The run of non-window pixels on row `y` starting at the first one at or after `from`.
fn ink_run(r: &Rendered, y: u32, from: u32, window: [u8; 3]) -> (u32, u32) {
    let start = (from..r.width)
        .find(|&x| pixel(r, x, y) != window)
        .expect("ink");
    let end = (start..r.width)
        .find(|&x| pixel(r, x, y) == window)
        .unwrap_or(r.width);
    (start, end)
}

#[test]
fn the_in_block_starts_with_the_tabs_and_the_out_block_ends_with_the_gear() {
    // Layout C: IN's first ink is the tab row's (the column's left edge); OUT's last ink is
    // the ⚙'s, in both hosts and in the 1040 column (±1 px).
    for id in [
        "standalone-amp-800x600",
        "plugin-amp-900x700",
        "standalone-amp-1700x800",
        "standalone-levels-trim-800x600",
    ] {
        let scene = by_id(id).expect("scene");
        let r = render(&scene).expect("render");
        let window = rgb(scene.theme.palette().window);
        let tabs = TAB_HAIRLINE + 1 - TAB_ROW..TAB_HAIRLINE - 6;
        let (row_2, tab) = (
            first_ink_in(&r, 55..80, window),
            first_ink_in(&r, tabs, window),
        );
        assert!(
            row_2.abs_diff(tab) <= 1,
            "{id}: row 2 starts at {row_2}, tabs at {tab}"
        );
        let (out, gear) = (last_ink(&r, 55..80, window), last_ink(&r, 20..45, window));
        assert!(
            out.abs_diff(gear) <= 1,
            "{id}: row 2 ends at {out}, ⚙ at {gear}"
        );
    }
}

#[test]
fn the_bars_are_56_px_and_112_in_the_1040_column() {
    // SG-3: the track, then 2 px, then the 6 px clip mark; on row 60, inside the 6 px bar.
    for (id, track) in [
        ("standalone-amp-800x600", 56),
        ("standalone-amp-1700x800", 112),
    ] {
        let scene = by_id(id).expect("scene");
        let r = render(&scene).expect("render");
        let window = rgb(scene.theme.palette().window);
        // Row 60 is above the word's glyphs, so the IN track is its first run.
        let (start, end) = ink_run(&r, 60, 0, window);
        assert!(
            (end - start).abs_diff(track) <= 1,
            "{id}: track {start}–{end}"
        );
        let mark = ink_run(&r, 60, end, window);
        assert!(
            (mark.0 - end).abs_diff(2) <= 1 && (mark.1 - mark.0).abs_diff(6) <= 1,
            "{id}: mark {mark:?} after a track ending {end}"
        );
    }
}

#[test]
fn a_latched_meter_is_outlined_under_the_pointer_and_a_clear_one_is_not() {
    // SG-5: hovering the meter draws a 1 px raised outline only while its mark is latched.
    let at = Point::new(70.0, 60.0);
    for (id, outlined) in [
        ("standalone-levels-clip-800x600", true),
        ("standalone-amp-800x600", false),
    ] {
        let scene = by_id(id).expect("scene");
        let app = scene.app();
        let theme = app.iced_theme();
        let rest = render_element(scene.root(&app), scene.size, &theme).expect("render");
        let hovered =
            render_element_hovered(scene.root(&app), scene.size, &theme, at).expect("render");
        // Row 2 and its neighbours only: the list below draws a time-dependent row.
        let diffs: Vec<_> = (46..90)
            .flat_map(|y| (0..rest.width).map(move |x| (x, y)))
            .filter(|&(x, y)| pixel(&rest, x, y) != pixel(&hovered, x, y))
            .collect();
        if outlined {
            assert!(!diffs.is_empty(), "{id}: no outline");
            assert!(
                diffs
                    .iter()
                    .all(|&(x, y)| (20..140).contains(&x) && (55..66).contains(&y)),
                "{id}: drawn outside the IN meter's line: {diffs:?}"
            );
        } else {
            assert_eq!(diffs, [], "{id}");
        }
    }
}

/// What a click at `at` on scene `id` sends.
fn nam_click(id: &str, at: Point) -> Vec<Message> {
    let scene = by_id(id).expect("scene");
    let app = scene.app();
    click_at(scene.root(&app), scene.size, at).expect("click")
}

/// The NAM tab's messages among `sent`.
fn nam_tab_sent(sent: &[Message]) -> Vec<String> {
    sent.iter()
        .filter_map(|m| match m {
            Message::Nam(msg) => Some(format!("{msg:?}")),
            _ => None,
        })
        .collect()
}

/// CB-2, CB-3: the NAM tab's Cabinet IR unit sends what the CABINET tab's does. The no-stage
/// scenes need no NAM fixtures, so the unit sits where the PNG shows it in any test order.
#[test]
fn the_nam_tabs_cabinet_unit_sends_the_cabinets_messages() {
    let bypass = |sent: &[Message]| {
        sent.iter().find_map(|m| match m {
            Message::IrBypassed(b) => Some(*b),
            _ => None,
        })
    };
    let gain = |sent: &[Message]| {
        sent.iter().find_map(|m| match m {
            Message::IrGainChanged(g) => Some(*g),
            _ => None,
        })
    };
    let none = "standalone-nam-none-rail-800x600";
    // The power glyph: the IR is on, so a click bypasses it.
    assert_eq!(
        bypass(&nam_click(none, Point::new(388.0, 297.0))),
        Some(true)
    );
    assert_eq!(
        bypass(&nam_click(
            "plugin-nam-none-900x700",
            Point::new(433.0, 297.0)
        )),
        Some(true)
    );
    // Level: a click on the track sends the gain there, lower to the left, never a fixed value.
    let low = gain(&nam_click(none, Point::new(500.0, 351.0))).expect("level click");
    let high = gain(&nam_click(none, Point::new(650.0, 351.0))).expect("level click");
    assert!((low - 0.0473).abs() < 0.005, "-26.5 dB, got {low}");
    assert!((high - 0.794).abs() < 0.02, "-2 dB, got {high}");

    // Bypassed: the glyph turns the IR back on. A loaded scene, so the fixtures go in first.
    crate::scenes::install_nam_models().expect("fixtures");
    let bypassed = "standalone-nam-cab-bypassed-800x600";
    assert_eq!(
        bypass(&nam_click(bypassed, Point::new(388.0, 436.0))),
        Some(false)
    );
}

#[test]
fn the_switcher_and_plus_nam_stay_put_while_the_stage_scrolls() {
    // PN-2: the switcher row (126–150) is outside the scrollable; a short window makes the
    // rate notice's unit scroll under it. 460 high: scrolled to the end, Normalize's tick is
    // inside the viewport (tiny-skia draws it unclipped, so just above it would land on the row).
    let mut scene = by_id("standalone-nam-rate-800x600").expect("scene");
    scene.size = Size::new(800.0, 460.0);
    let top = render(&scene).expect("render");
    scene.scrolled_to_end = Some(crate::components::nam_browser::STAGE_SCROLL_ID);
    let end = render(&scene).expect("render");
    let differs = |ys: std::ops::Range<u32>| {
        ys.flat_map(|y| (373..780).map(move |x| (x, y)))
            .any(|(x, y)| pixel(&top, x, y) != pixel(&end, x, y))
    };
    assert!(!differs(126..150), "the switcher scrolled with the stage");
    assert!(differs(160..300), "the stage did not scroll");
}

#[test]
fn a_word_selects_its_stage_and_plus_nam_adds_until_the_chain_is_full() {
    // SW-4, SW-6: nine stages, NAM 2 selected; NAM 3 on the first line (126–150), NAM 8 first
    // on the second (150–174). The word's cell is the line's full height.
    let nine = "standalone-nam-nine-rail-800x600";
    for y in [127.0, 138.0, 148.0] {
        assert_eq!(
            nam_tab_sent(&nam_click(nine, Point::new(440.0, y))),
            ["StageFocused(2)"],
            "NAM 3 at y {y}"
        );
    }
    assert_eq!(
        nam_tab_sent(&nam_click(nine, Point::new(390.0, 162.0))),
        ["StageFocused(7)"]
    );
    assert!(
        nam_tab_sent(&nam_click(nine, Point::new(390.0, 138.0))).is_empty(),
        "the selected word does nothing"
    );
    // SW-7, SW-8: `+ NAM` (732–774) on the first line; off on a full chain, with its hint.
    assert_eq!(
        nam_tab_sent(&nam_click(nine, Point::new(752.0, 138.0))),
        ["AddStage"]
    );
    let full = nam_click("standalone-nam-full-rail-800x600", Point::new(752.0, 138.0));
    assert!(nam_tab_sent(&full).is_empty(), "{full:?}");
    assert!(
        full.iter().any(|m| matches!(
            m,
            Message::Status(StatusMessage::Hint { text, .. }) if text == crate::tr!(nam_chain_full)
        )),
        "{full:?}"
    );
}

#[test]
fn the_switcher_line_lands_where_the_mockups_draw_it() {
    // SW-1, SW-2, SW-6 at 800 (`states.png` S11): NAM 2's underline from 373 on 148–149, where
    // a one-line row's hairline is; the hairline under the second line at 173; no ink past 774.
    let scene = by_id("standalone-nam-nine-rail-800x600").expect("scene");
    let p = scene.theme.palette();
    let r = render(&scene).expect("render");
    let accent = rgb(p.accent);
    let under: Vec<u32> = (140..175)
        .filter(|&y| pixel(&r, 373, y) == accent)
        .collect();
    assert_eq!(under, [148, 149]);
    assert_ne!(
        pixel(&r, 372, 148),
        accent,
        "the underline starts at the pane edge"
    );
    let line = rgb(p.line);
    let hairline = |r: &Rendered, xs: std::ops::Range<u32>| -> Vec<u32> {
        (140..190)
            .filter(|&y| xs.clone().all(|x| pixel(r, x, y) == line))
            .collect()
    };
    assert_eq!(hairline(&r, 373..780), [173]);
    let window = rgb(p.window);
    let ink_end = (373..800)
        .filter(|&x| (129..145).any(|y| pixel(&r, x, y) != window))
        .max();
    assert!(ink_end.is_some_and(|x| x <= 774), "{ink_end:?}");
    // SW-3: NAM 4's strike is one crisp row in its meta colour (x 488 is between glyphs).
    let column: Vec<[u8; 3]> = (136..139).map(|y| pixel(&r, 488, y)).collect();
    assert_eq!(column, [window, rgb(p.meta), window]);

    // SW-9 (RL-4a M1): with no word the row is still 24 px; one word's underline covers the
    // hairline at 148–149, as the tab underline does.
    for (id, xs) in [
        ("standalone-nam-none-rail-800x600", 373..780),
        ("standalone-nam-empty-rail-800x600", 480..780),
    ] {
        let scene = by_id(id).expect("scene");
        let r = render(&scene).expect("render");
        assert_eq!(hairline(&r, xs), [149], "{id}");
    }
    let one = by_id("standalone-nam-empty-rail-800x600").expect("scene");
    let r = render(&one).expect("render");
    let under: Vec<u32> = (140..160)
        .filter(|&y| pixel(&r, 430, y) == accent)
        .collect();
    assert_eq!(under, [148, 149], "NAM 4! underlined over the hairline");
}

#[test]
fn the_key_tip_scene_is_the_rest_scene_plus_a_panel_above_the_box() {
    // TT-2a: the tooltip is layout-neutral. Without the pointer the scene draws exactly as the
    // closed gate at rest; with it, a panel opens above the Key from input box (y 216).
    let tip = by_id("standalone-gate-key-tip-rail-800x600").expect("scene");
    let rest = by_id("standalone-gate-rest-rail-800x600").expect("scene");
    let unhovered = super::Scene { hover: None, ..tip };
    let plain = render(&unhovered).expect("render");
    assert!(
        plain.rgba == render(&rest).expect("render").rgba,
        "layout moved"
    );
    let shown = render(&tip).expect("render");
    let field = rgb(tip.theme.palette().field);
    let panel = (120..208)
        .flat_map(|y| (0..shown.width).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(&shown, x, y) == field && pixel(&plain, x, y) != field)
        .count();
    assert!(panel > 2000, "no tooltip panel above the box: {panel} px");
}

// GLYPH-1: an icon's ink sits on the centre of its cell, or of the cap height on its line.

/// A text (`Some`) or a container such as a button (`None`), and where it shows on screen.
type Laid = (Option<String>, Rectangle);

/// Every text and container `scene` lays out wholly on screen, in drawing order.
fn laid_out(scene: &super::Scene) -> Vec<Laid> {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::Operation;
    use iced::advanced::widget::operation::{Outcome, black_box};
    use iced_test::runtime::UserInterface;
    use iced_test::runtime::user_interface::Cache;
    use iced_test::selector::{Candidate, Selector};

    assert!(scene.scrolled_to_end.is_none(), "{}: scrolled", scene.id);
    let app = scene.app();
    let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        scene.default_font(),
        iced::Pixels(crate::theme::TYPE_BODY),
        Some("tiny-skia"),
    ))
    .expect("headless renderer");
    let (root, cache) = (scene.root(&app), Cache::default());
    let mut ui = UserInterface::build(root, scene.size, cache, &mut renderer);
    let mut find = (|candidate: Candidate<'_>| {
        let text = match candidate {
            Candidate::Text { content, .. } => Some(content.to_owned()),
            Candidate::Container { .. } => None,
            _ => return None,
        };
        let (at, seen) = (candidate.bounds(), candidate.visible_bounds()?);
        let whole = (seen.width - at.width).abs() < 0.01 && (seen.height - at.height).abs() < 0.01;
        whole.then_some((text, seen))
    })
    .find_all();
    ui.operate(&renderer, &mut black_box(&mut find));
    match find.finish() {
        Outcome::Some(all) => all,
        _ => Vec::new(),
    }
}

/// The box of the ink in `area`: the pixels at least a quarter as far from the surface (the
/// area's commonest colour) as the farthest one there.
fn ink_box(r: &Rendered, area: Rectangle) -> Option<Rectangle> {
    let xs = area.x.floor() as u32..((area.x + area.width).ceil() as u32).min(r.width);
    let ys = area.y.floor() as u32..((area.y + area.height).ceil() as u32).min(r.height);
    let points = || ys.clone().flat_map(|y| xs.clone().map(move |x| (x, y)));
    let mut counts = std::collections::HashMap::<[u8; 3], u32>::new();
    for (x, y) in points() {
        *counts.entry(pixel(r, x, y)).or_default() += 1;
    }
    let surface = counts.into_iter().max_by_key(|&(c, n)| (n, c))?.0;
    let far = |(x, y): (u32, u32)| colour_distance(pixel(r, x, y), surface);
    let peak = points().map(far).max().filter(|&peak| peak > 30)?;
    let ink = || points().filter(|&p| far(p) * 4 >= peak);
    let (x0, y0) = (ink().map(|p| p.0).min()?, ink().map(|p| p.1).min()?);
    let (x1, y1) = (ink().map(|p| p.0).max()?, ink().map(|p| p.1).max()?);
    let size = Size::new((x1 + 1 - x0) as f32, (y1 + 1 - y0) as f32);
    Some(Rectangle::new(Point::new(x0 as f32, y0 as f32), size))
}

/// How far below (+) or above (−) its reference the ink centre of each `glyph` in `scene`
/// sits, with the place named. A `cell` side: against the centre of the glyph's square button.
/// `cell` 0: against the centre of the capital that starts the text after the glyph.
fn glyph_offsets(scene: &super::Scene, glyph: &str, cell: f32) -> Vec<(f32, String)> {
    let r = render(scene).expect("render");
    let laid = laid_out(scene);
    let ink = |area: Rectangle| match ink_box(&r, area) {
        Some(ink) => ink,
        None => panic!("{}: {glyph}: no ink in {area:?}", scene.id),
    };
    let mut found = Vec::new();
    for (i, (text, at)) in laid.iter().enumerate() {
        let square = |b: &Rectangle| (b.width - b.height).abs() < 0.01 && b.width <= 24.0;
        let mut before = laid[..i].iter().rev();
        let button = before.find(|(t, b)| t.is_none() && square(b) && b.contains(at.center()));
        let label = laid[i + 1..].iter().find(|l| l.0.is_some());
        let (centre, reference, what) = match (button, label) {
            _ if text.as_deref() != Some(glyph) => continue,
            (Some((_, b)), _) if (b.width - cell).abs() < 0.01 => {
                let aside = ink(*b).center_x() - b.center_x();
                assert!(
                    aside.abs() <= 1.0,
                    "{}: {glyph} is {aside} px aside",
                    scene.id
                );
                (ink(*b).center_y(), b.center_y(), "cell")
            }
            // A caret has a column of its own; `›` set in the chain's sentence has only its ink's.
            (None, Some((_, label))) if cell == 0.0 && at.width > 10.0 => {
                // The label's first line, then the rows of its first letter: a capital or a digit.
                let line = Rectangle {
                    height: 17.0,
                    ..*label
                };
                let cap = ink(Rectangle {
                    x: ink(line).x,
                    width: 6.0,
                    ..line
                });
                assert!(
                    (9.0..=10.0).contains(&cap.height),
                    "{}: {label:?}: {cap:?}",
                    scene.id
                );
                let caret = ink(Rectangle {
                    x: at.x,
                    width: at.width,
                    ..line
                });
                (caret.center_y(), cap.center_y(), "cap")
            }
            _ => continue,
        };
        let place = format!("{}: {glyph} at ({:.0}, {:.0})", scene.id, at.x, at.y);
        let centres = format!("ink centre {centre}, {what} centre {reference}");
        found.push((centre - reference, format!("{place}: {centres}")));
    }
    found
}

/// Stage cards on, bypassed and collapsed, Collapse All, the bar's ‹ › ⚙.
const AMP_GLYPHS: &str = "⏻22x5 ⌄22x3 ›22x1 ↑24x5 ↓24x5 ×24x5 ⌄0x1 ‹24x1 ›24x1 ⚙22x1";
/// Per scene: each glyph, the side of its cell (0: a caret beside a word) and how many of it
/// the scene shows whole. Rail and Sauce Dark for each place that has both.
#[rustfmt::skip]
const GLYPHS: &[(&str, &str)] = &[
    ("standalone-amp-rail-800x600", AMP_GLYPHS),
    ("standalone-amp-sauce-dark-800x600", AMP_GLYPHS),
    // Cards that start on another fraction of a pixel than the AMP tab's.
    ("standalone-effects-rail-800x600", "⏻22x3 ⌄22x2 ›22x1 ↑24x3 ↓24x3 ×24x3 ⌄0x1"),
    // The NAM unit and the Cabinet IR unit under it, each on and off; a model folder.
    ("standalone-nam-800x600", "⏻22x2 ↑24x1 ↓24x1 ×24x1 ⌄0x1 ›0x1"),
    ("standalone-nam-bypassed-800x600", "⏻22x2 ↑24x1 ↓24x1 ×24x1 ⌄0x1"),
    ("standalone-nam-cab-bypassed-800x600", "⏻22x2 ↑24x1 ↓24x1 ×24x1"),
    // IR folders open and closed, at depths 0 and 1.
    ("standalone-nam-irs-rail-800x600", "⌄0x2 ›0x3"),
    ("standalone-nam-irs-800x600", "⌄0x2 ›0x3"),
    // The filter's ×; the CABINET tab's ⏻ on and off; the slot's ×; ↩ ↪.
    ("standalone-nam-irs-filtered-800x600", "×22x1"),
    ("plugin-nam-none-900x700", "×22x1 ⚙22x1"),
    ("standalone-cabinet-rail-800x600", "⏻22x1"),
    ("standalone-cabinet-bypassed-rail-800x600", "⏻22x1"),
    ("plugin-cabinet-900x700", "⏻22x1"),
    ("standalone-status-clip-rail-800x600", "×24x5"),
    ("standalone-bar-undo-redo-rail-800x600", "↩24x1 ↪24x1"),
];

#[test]
fn every_glyph_sits_on_the_centre_of_its_cell_or_of_the_capitals_on_its_line() {
    let scene = |id| by_id(id).expect("scene");
    // Every stage collapsed: Expand All's ›, which no committed scene shows.
    let expand_all = super::Scene {
        id: "standalone-amp-rail-800x600, all collapsed",
        messages: || {
            vec![
                Message::TabSelected(Tab::Amp),
                Message::ToggleAllStagesCollapse,
            ]
        },
        ..scene("standalone-amp-rail-800x600")
    };
    // 420 px wide: `Science Amplification` wraps, and its › stays on line one.
    let wrapped = super::Scene {
        id: "standalone-nam-irs-rail-800x600 at 420 px",
        size: Size::new(420.0, 600.0),
        ..scene("standalone-nam-irs-rail-800x600")
    };
    let scenes = GLYPHS.iter().map(|&(id, glyphs)| (scene(id), glyphs));
    let mut off = Vec::new();
    for (scene, glyphs) in scenes.chain([(expand_all, "›0x1 ›22x4"), (wrapped, "⌄0x2 ›0x3")])
    {
        for case in glyphs.split(' ') {
            let glyph = &case[..case.chars().next().map_or(0, char::len_utf8)];
            let (cell, count) = case[glyph.len()..].split_once('x').expect("cell x count");
            let found = glyph_offsets(&scene, glyph, cell.parse().expect("cell"));
            assert_eq!(
                Ok(found.len()),
                count.parse(),
                "{}: {case}: {found:#?}",
                scene.id
            );
            off.extend(found.into_iter().filter(|(by, _)| by.abs() > 1.0));
        }
    }
    assert!(off.is_empty(), "off centre by more than 1 px: {off:#?}");
}
