//! Layout checks measured on renders (RL-2b): edges and colours read from pixels, not from
//! the constants the layout is built with.

use iced::{Color, Point, Size};
use rustortion_core::preset::InputFilterConfig;

use super::by_id;
use super::render::{Rendered, press_at, render, render_element};
use crate::components::input_filter_control;
use crate::messages::Message;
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
