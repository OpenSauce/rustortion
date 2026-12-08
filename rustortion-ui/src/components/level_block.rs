//! The IN and OUT level blocks in row 2 (RL-3 SG-2…SG-6): the word, then the peak bar with its
//! −6 dB tick and clip mark beside the peak value, and under them the trim slider and its value.

use iced::widget::text::Wrapping;
use iced::widget::{Space, button, column, container, mouse_area, row, rule, slider, stack, text};
use iced::{Alignment, Element, Length, Theme};

use crate::backend::Trim;
use crate::components::peak_meter::{
    HOT_DB, Level, PeakMeterDisplay, meter_x, peak_text, signed_db,
};
use crate::components::status_slot::HintKey;
use crate::i18n::Translations;
use crate::messages::{LevelsMessage, Message, StatusMessage};
use crate::theme::{
    self, HAIRLINE, METER_HEIGHT, Palette, SLIDER_HEIGHT, SPACE_S, SPACE_XXS, TOP_ROW_HEIGHT,
    TYPE_META, TYPE_TITLE,
};

/// The table's first column: the bar, and the trim slider under it (SG-2).
pub const COLUMN_1: f32 = 64.0;
/// The first column once the content column reaches its 1040 px cap.
pub const COLUMN_1_WIDE: f32 = 120.0;
/// The values' column; the widest ZH value, `-48.8 分贝`, needs 57.
pub const COLUMN_2: f32 = 58.0;
/// Line 1 (bar and peak value) and line 2 (slider and trim value), with no gap: 25 px.
const LINE_1: f32 = 11.0;
const LINE_2: f32 = SLIDER_HEIGHT;
/// The clip mark: a square after the track, 2 px from it (SG-3).
const CLIP_MARK: f32 = METER_HEIGHT;
const CLIP_GAP: f32 = SPACE_XXS;
/// The −6 dB tick stands this far above and below the track.
const TICK_OVERHANG: f32 = 2.0;
/// The hover outline's line and its gap: the meter's button reaches this far past the meter.
const OUTLINE: f32 = 2.0 * HAIRLINE;

/// The trims' range, step and Ctrl/Cmd-click default (SG-6).
pub const TRIM_MIN_DB: f32 = -30.0;
pub const TRIM_MAX_DB: f32 = 12.0;
pub const TRIM_STEP_DB: f32 = 0.5;
pub const TRIM_DEFAULT_DB: f32 = 0.0;
/// The slider's Ctrl/Cmd-click value: off the 0.5 dB grid every drag and key step lands on,
/// so a reset is told from a drag that ends on 0 dB.
const RESET: f32 = 1.0e6;

/// The bar's track, the column less the clip mark and its gap: 56 px, 112 px wide.
pub fn track_width(wide: bool) -> f32 {
    column_1(wide) - CLIP_GAP - CLIP_MARK
}

const fn column_1(wide: bool) -> f32 {
    if wide { COLUMN_1_WIDE } else { COLUMN_1 }
}

/// The hint key of `trim`'s slider and of its meter.
pub const fn trim_hint(trim: Trim) -> HintKey {
    HintKey::Named(match trim {
        Trim::Input => "trim_in",
        Trim::Output => "trim_out",
    })
}

pub const fn meter_hint(trim: Trim) -> HintKey {
    HintKey::Named(match trim {
        Trim::Input => "meter_in",
        Trim::Output => "meter_out",
    })
}

/// The key the block's clip warning is reported under, so clearing the latch withdraws it.
pub const fn clip_status_key(trim: Trim) -> &'static str {
    match trim {
        Trim::Input => "clip_in",
        Trim::Output => "clip_out",
    }
}

/// The clip warning's text (SG-5).
pub const fn clip_status_text(trim: Trim, t: &Translations) -> &'static str {
    match trim {
        Trim::Input => t.status_in_clipped,
        Trim::Output => t.status_out_clipped,
    }
}

/// One block: `meter` for the peak and the latch, `trim_db` as the backend holds it now.
pub fn view(
    trim: Trim,
    meter: &PeakMeterDisplay,
    trim_db: f32,
    wide: bool,
    t: &'static Translations,
) -> Element<'static, Message> {
    let word = match trim {
        Trim::Input => t.meter_in,
        Trim::Output => t.meter_out,
    };
    let db = meter.peak(trim).peak_db;
    // Line 1's meter overhangs the table by its outline, so the table starts that much early.
    let table = column![
        row![
            peak_meter(trim, meter, wide, t),
            Space::new().width(SPACE_S - OUTLINE),
            value(peak_text(db, t), LINE_1, peak_color(db)),
        ]
        .height(LINE_1)
        .align_y(Alignment::Center),
        row![
            Space::new().width(OUTLINE),
            trim_slider(trim, trim_db, wide, t),
            Space::new().width(SPACE_S),
            value(signed_db(trim_db, t), LINE_2, |p| p.title),
        ]
        .height(LINE_2)
        .align_y(Alignment::Center),
    ];
    row![
        text(word)
            .size(TYPE_TITLE)
            .wrapping(Wrapping::None)
            .style(theme::text_meta),
        Space::new().width(SPACE_S - OUTLINE),
        table,
    ]
    .height(TOP_ROW_HEIGHT)
    .align_y(Alignment::Center)
    .into()
}

/// The peak value's colour: meta while green, else the bar's colour (as built).
fn peak_color(db: f32) -> impl Fn(&Palette) -> iced::Color {
    let level = Level::of_peak(db);
    move |p| match level {
        Level::Normal | Level::Quiet => p.meta,
        Level::Hot => p.warning,
        Level::Over => p.danger,
    }
}

/// A value right-aligned in [`COLUMN_2`], 11 px, so the block ends on its last ink.
fn value(
    content: String,
    height: f32,
    color: impl Fn(&Palette) -> iced::Color + 'static,
) -> Element<'static, Message> {
    text(content)
        .size(TYPE_META)
        .width(COLUMN_2)
        .height(height)
        .align_x(Alignment::End)
        .align_y(Alignment::Center)
        .wrapping(Wrapping::None)
        .style(move |t: &Theme| text::Style {
            color: Some(color(&Palette::of(t))),
        })
        .into()
}

/// Track, tick and clip mark; once latched, a click clears the mark and hovering outlines it.
fn peak_meter(
    trim: Trim,
    meter: &PeakMeterDisplay,
    wide: bool,
    t: &Translations,
) -> Element<'static, Message> {
    let track = track_width(wide);
    let db = meter.peak(trim).peak_db;
    let level = Level::of_peak(db);
    let fill = container(Space::new().width(meter_x(db, track)).height(METER_HEIGHT))
        .style(move |t| container::Style::default().background(level.color(t)));
    let bar = container(fill)
        .width(track)
        .height(METER_HEIGHT)
        .style(theme::track);
    // The tick on a whole pixel, so it draws as one crisp line.
    let tick = row![
        Space::new().width(meter_x(HOT_DB, track).round()),
        rule::vertical(HAIRLINE).style(theme::meter_tick),
    ];
    let bar = stack![
        container(bar)
            .height(2.0f32.mul_add(TICK_OVERHANG, METER_HEIGHT))
            .align_y(Alignment::Center),
        tick,
    ];
    let latched = meter.is_clipped(trim);
    let body = row![
        bar,
        Space::new().width(CLIP_GAP),
        container(Space::new())
            .width(CLIP_MARK)
            .height(CLIP_MARK)
            .style(theme::clip_mark(latched)),
    ]
    .height(LINE_1)
    .align_y(Alignment::Center);
    let target = button(container(body).padding([0.0, OUTLINE]))
        .padding(0)
        .on_press_maybe(latched.then_some(LevelsMessage::ClearClip(trim).into()))
        .style(theme::meter_outline);
    if latched {
        mouse_area(target)
            .on_enter(
                StatusMessage::Hint {
                    key: meter_hint(trim),
                    text: t.hint_clip_clear.into(),
                }
                .into(),
            )
            .on_exit(StatusMessage::HintEnd(meter_hint(trim)).into())
            .into()
    } else {
        target.into()
    }
}

/// The trim: no fill (bipolar), −30…+12 dB in 0.5 dB steps; Ctrl/Cmd-click resets to 0.
fn trim_slider(
    trim: Trim,
    trim_db: f32,
    wide: bool,
    t: &Translations,
) -> Element<'static, Message> {
    let hint = match trim {
        Trim::Input => t.hint_trim_in,
        Trim::Output => t.hint_trim_out,
    };
    let on_change = move |db: f32| {
        if db == RESET {
            LevelsMessage::TrimReset(trim).into()
        } else {
            LevelsMessage::TrimDragged(trim, db).into()
        }
    };
    let slider = slider(
        TRIM_MIN_DB..=TRIM_MAX_DB,
        trim_db.clamp(TRIM_MIN_DB, TRIM_MAX_DB),
        on_change,
    )
    .step(TRIM_STEP_DB)
    .default(RESET)
    .on_release(LevelsMessage::TrimReleased(trim).into())
    .width(Length::Fixed(column_1(wide)))
    .height(SLIDER_HEIGHT)
    .style(theme::slider_bipolar);
    // The exit also ends a drag whose release never came (iced sends it only once the
    // slider lets the pointer go).
    mouse_area(slider)
        .on_enter(
            StatusMessage::Hint {
                key: trim_hint(trim),
                text: hint.into(),
            }
            .into(),
        )
        .on_exit(LevelsMessage::TrimLeft(trim).into())
        .into()
}
