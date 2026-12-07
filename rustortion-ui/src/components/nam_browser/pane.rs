//! The NAM tab's right pane: the selected NAM stage, drawn as a stage (rail + band, N-6 to N-9).

use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{
    Space, button, checkbox, column, container, row, rule, scrollable, slider, stack, text, tooltip,
};
use iced::{Alignment, Element, Length, Padding};

use rustortion_core::amp::stages::nam::{NamConfig, normalization_offset_db};
use rustortion_core::nam::{ModelInfo, registry};

use super::look::{Look, text_body};
use super::selection::{PaneState, nam_stage_indices};
use super::status::{self, NamStatus};
use super::tree::leaf_label;
use super::view::{LINE_HEIGHT, NamViewContext, format_khz};
use crate::components::widgets::common::{
    HEADER_LEAD, SliderSpec, TEXT_BUTTON_PADDING, icon_button, tip,
};
use crate::font::{HEAD_FONT, Icon, icon};
use crate::messages::{Message, NamTabMessage};
use crate::stages::nam::{INPUT_GAIN, MIX, OUTPUT_GAIN};
use crate::stages::{NamMessage, StageConfig, StageMessage};
use crate::theme::{
    self, BODY_INSET, HEADER_HEIGHT, ICON_CELL, ICON_FONT_SIZE, PANE_LABEL_COLUMN, RAIL_GAP,
    RAIL_WIDTH, ROW_GAP, ROW_HEIGHT, SLIDER_HEIGHT, SPACE_L, SPACE_M, SPACE_S, SPACE_XS, SPACE_XXS,
    TYPE_BODY, TYPE_META, TYPE_TITLE, VALUE_COLUMN,
};
use crate::tr;

/// Band to the first body line: the same 4 px as every stage (S-2; user 2026-12-07).
const BODY_TOP: f32 = SPACE_XS;
/// Detail rows: 11 px on a 16 px pitch (N-7).
const DETAIL_LINE: f32 = 16.0;
/// Vertical padding that puts a one-line title or cab line on the 22 px icon cell.
const LINE_PAD_Y: f32 = (ICON_CELL - TYPE_BODY * LINE_HEIGHT) / 2.0;
/// Space a switcher word leaves to its right, and between it and its underline.
const SWITCHER_PAD_RIGHT: f32 = 12.0;
const SWITCHER_PAD_BOTTOM: f32 = SPACE_S + theme::TAB_UNDERLINE;

pub(super) fn stage_pane<'a>(ctx: &NamViewContext<'a>, pane: &PaneState) -> Element<'a, Message> {
    let (idx, key) = match pane {
        PaneState::NoStage => return no_stage_message(ctx.chain_full),
        PaneState::Empty { idx } => (*idx, None),
        PaneState::Loaded { idx, key } | PaneState::Missing { idx, key } => {
            (*idx, Some(key.as_str()))
        }
    };
    // `pane_state` only ever names a NAM stage.
    let Some(stage @ StageConfig::Nam(cfg)) = ctx.stages.get(idx) else {
        return no_stage_message(ctx.chain_full);
    };
    let bypassed = stage.bypassed();
    let look = Look::new(bypassed);
    let title = pane_title(key);
    // Extracted once at load, so this is cheap per frame.
    let info = key.and_then(registry::info);
    let native_rate = match pane {
        PaneState::Loaded { key, .. } => {
            registry::get(key).map(|model| model.expected_sample_rate() as u32)
        }
        _ => None,
    };

    let mut groups: Vec<Element<'a, Message>> = Vec::new();
    if let Some((words, rate)) = notice(status::of_config(cfg, ctx.engine_sample_rate())) {
        groups.push(match rate {
            Some(native) => rate_notice(
                words,
                native,
                ctx.device_sample_rate,
                ctx.oversampling,
                look,
            ),
            None => inset(
                text(words).style(look.text(theme::text_warning)),
                BODY_INSET,
            ),
        });
    }
    groups.push(cab_line(info.as_deref(), ctx.ir_bypassed, look));
    groups.push(gain_sliders(idx, cfg, look));
    groups.push(normalize_row(
        idx,
        cfg.normalize,
        normalization_offset_db(info.as_ref().and_then(|info| info.loudness_dbfs)),
        native_rate.is_some(),
        look,
    ));
    if let Some(native) = native_rate {
        groups.push(detail_rows(info.as_deref(), native, look));
    }

    let body = container(column(groups).spacing(SPACE_L).width(Length::Fill)).padding(Padding {
        top: BODY_TOP,
        right: 0.0,
        bottom: 0.0,
        left: RAIL_GAP,
    });
    let unit = with_rail(
        bypassed,
        column![stage_header(idx, title, bypassed, look), body].width(Length::Fill),
    );

    let mut content = column![].spacing(SPACE_M).width(Length::Fill);
    if let Some(switcher) = stage_switcher(ctx.stages, idx) {
        content = content.push(switcher);
    }
    content = content.push(unit);

    scrollable(content)
        .direction(theme::scrollbar(SPACE_XS))
        .style(theme::scrollable)
        .height(Length::Fill)
        .into()
}

/// A 3 px bar down the left of `content`, as tall as it: accent when on, grey when bypassed.
/// Fixed width, fill height: flex sizes it once the row's height is known.
fn with_rail<'a>(bypassed: bool, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let rail = container(Space::new())
        .width(RAIL_WIDTH)
        .height(Length::Fill)
        .style(if bypassed {
            theme::rail_off
        } else {
            theme::rail_on
        });
    row![rail, content.into()].height(Length::Shrink).into()
}

/// [⏻] model name (13 px SemiBold, wraps) [BYPASSED] … [×] on the band; no collapse and no
/// ↑ ↓ (N-6). Only the name dims when bypassed; the glyphs keep full contrast.
fn stage_header<'a>(idx: usize, title: String, bypassed: bool, look: Look) -> Element<'a, Message> {
    let power_style = if bypassed {
        theme::bypass_off_button
    } else {
        theme::bypass_on_button
    };
    let power = tip(
        button(
            icon(Icon::Power)
                .size(ICON_FONT_SIZE)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .width(ICON_CELL)
        .height(ICON_CELL)
        .padding(0)
        .style(power_style)
        .on_press(Message::ToggleStageBypass(idx)),
        tr!(stage_bypass_tooltip),
        tooltip::Position::Bottom,
    );

    let mut title_row = row![
        text(title)
            .size(theme::TYPE_HEAD)
            .font(HEAD_FONT)
            .style(look.text(theme::text_title))
            .wrapping(Wrapping::WordOrGlyph)
    ]
    .spacing(SPACE_M);
    if let Some(tag) = bypassed_tag(bypassed) {
        title_row = title_row.push(
            container(
                text(tag)
                    .size(TYPE_META)
                    .style(theme::text_meta)
                    .wrapping(Wrapping::None),
            )
            // Centred on the title's first line.
            .padding(Padding {
                top: (TYPE_BODY - TYPE_META) * LINE_HEIGHT / 2.0,
                ..Padding::ZERO
            }),
        );
    }

    let cells_y = (HEADER_HEIGHT - ICON_CELL) / 2.0;
    container(
        row![
            power,
            Space::new().width(SPACE_S),
            container(title_row)
                .width(Length::Fill)
                .padding([LINE_PAD_Y, 0.0]),
            tip(
                icon_button("×", Some(Message::RemoveStage(idx)), theme::remove_button),
                tr!(nam_remove_stage_tip),
                tooltip::Position::Bottom,
            ),
        ]
        .align_y(Alignment::Start),
    )
    // ⏻ on the stage header grid; × flush with the band's right edge.
    .padding(Padding {
        top: cells_y,
        right: 0.0,
        bottom: cells_y,
        left: HEADER_LEAD - RAIL_WIDTH,
    })
    .width(Length::Fill)
    .style(theme::band_on_rail)
    .into()
}

/// The "BYPASSED" tag after a bypassed stage's name, so bypass is not colour alone.
fn bypassed_tag(bypassed: bool) -> Option<String> {
    bypassed.then(|| tr!(bypassed).to_uppercase())
}

/// Body content ending `right` px inside the band's right edge.
fn inset<'a>(content: impl Into<Element<'a, Message>>, right: f32) -> Element<'a, Message> {
    container(content)
        .width(Length::Fill)
        .padding(Padding {
            right,
            ..Padding::ZERO
        })
        .into()
}

/// What the model says about its cab, set against the live IR state, and whether the
/// pairing is one of the two that need attention (two cabs, or none).
fn cab_status(info: Option<&ModelInfo>, ir_bypassed: bool) -> (String, bool) {
    // `gear_type` is never displayed — only the conclusion drawn from it and the live IR
    // state. Always shown: hiding it when the model says nothing leaves the IR state a mystery.
    match info.map(|info| (info.includes_cab, info.cab_from_name)) {
        Some((Some(true), from_name)) => {
            // A name-derived conclusion is a guess; don't present it as fact.
            let source = if from_name {
                format!(" ({})", tr!(nam_cab_from_name))
            } else {
                String::new()
            };
            let cab = format!("{}{source}", tr!(nam_cab_included));
            if ir_bypassed {
                (format!("{cab} · {}", tr!(nam_cab_ir_bypassed)), false)
            } else {
                (format!("{cab} · {}", tr!(nam_cab_ir_conflict)), true)
            }
        }
        Some((Some(false), _)) => {
            let cab = tr!(nam_cab_not_included);
            if ir_bypassed {
                (format!("{cab} · {}", tr!(nam_ir_recommended)), true)
            } else {
                (format!("{cab} · {}", tr!(nam_ir_active)), false)
            }
        }
        // Nothing known about the model: report the IR state without judging it.
        Some((None, _)) | None => (
            if ir_bypassed {
                tr!(nam_cab_ir_bypassed).to_owned()
            } else {
                tr!(nam_ir_active).to_owned()
            },
            false,
        ),
    }
}

/// The cab line, with the one button that toggles the IR at the value edge. It may wrap to
/// two lines; the button stays on the first (N-9).
fn cab_line<'a>(info: Option<&ModelInfo>, ir_bypassed: bool, look: Look) -> Element<'a, Message> {
    let (cab_text, needs_attention) = cab_status(info, ir_bypassed);
    let line = row![
        tip(
            container(
                text(cab_text)
                    .style(look.text(if needs_attention {
                        theme::text_warning
                    } else {
                        theme::text_meta
                    }))
                    .wrapping(Wrapping::WordOrGlyph)
            )
            .width(Length::Fill)
            .padding([TEXT_BUTTON_PADDING[0], 0.0]),
            tr!(nam_cab_line_tip),
            tooltip::Position::Bottom,
        ),
        // The IR bypass is never changed automatically; this button is the only NAM control
        // that touches it, so the write is always a real user gesture — which is what a
        // plugin host records as automation.
        tip(
            button(text(if ir_bypassed {
                tr!(nam_enable_ir)
            } else {
                tr!(nam_bypass_ir)
            }))
            .padding(TEXT_BUTTON_PADDING)
            .style(look.widget(theme::text_button))
            .on_press(Message::IrBypassed(!ir_bypassed)),
            tr!(nam_ir_button_tip),
            tooltip::Position::Bottom,
        ),
    ]
    .spacing(SPACE_M)
    .align_y(Alignment::Start);
    inset(line, BODY_INSET - TEXT_BUTTON_PADDING[1])
}

/// `label` | slider | value on the pane's 96 px label column (N-7). Only the label carries
/// `label_tip`, so the tooltip never covers a slider being dragged. Ctrl/Cmd-click resets
/// to `spec.default`.
fn pane_slider<'a>(
    (label, label_tip): (&'a str, &'a str),
    spec: SliderSpec,
    value: f32,
    on_change: impl Fn(f32) -> Message + 'a,
    shown: String,
    look: Look,
) -> Element<'a, Message> {
    row![
        tip(
            text(label.trim_end_matches([':', '：']))
                .width(PANE_LABEL_COLUMN)
                .wrapping(Wrapping::None)
                .style(look.text(theme::text_label)),
            label_tip,
            tooltip::Position::Top,
        ),
        slider(spec.range(), value, on_change)
            .width(Length::Fill)
            .height(SLIDER_HEIGHT)
            .step(spec.step)
            .default(spec.default)
            .style(look.widget(theme::slider)),
        text(shown)
            .width(VALUE_COLUMN)
            .align_x(Alignment::End)
            .wrapping(Wrapping::None)
            .style(look.text(theme::text_title)),
    ]
    .height(ROW_HEIGHT)
    .align_y(Alignment::Center)
    .into()
}

fn gain_sliders<'a>(idx: usize, cfg: &NamConfig, look: Look) -> Element<'a, Message> {
    let nam = move |msg| Message::Stage(idx, StageMessage::Nam(msg));
    let db = |v: f32| format!("{v:+.1} dB");
    inset(
        column![
            pane_slider(
                (tr!(nam_input_gain), tr!(nam_input_gain_tip)),
                INPUT_GAIN,
                cfg.input_gain_db,
                move |v| nam(NamMessage::InputGainChanged(v)),
                db(cfg.input_gain_db),
                look,
            ),
            pane_slider(
                (tr!(nam_output_gain), tr!(nam_output_gain_tip)),
                OUTPUT_GAIN,
                cfg.output_gain_db,
                move |v| nam(NamMessage::OutputGainChanged(v)),
                db(cfg.output_gain_db),
                look,
            ),
            pane_slider(
                (tr!(nam_mix), tr!(nam_mix_tip)),
                MIX,
                cfg.mix,
                move |v| nam(NamMessage::MixChanged(v)),
                format!("{:.0}%", cfg.mix * 100.0),
                look,
            ),
        ]
        .spacing(ROW_GAP),
        BODY_INSET,
    )
}

/// The Normalize toggle; disabled when the model records no loudness to act on.
fn normalize_row<'a>(
    idx: usize,
    normalize: bool,
    offset_db: Option<f32>,
    model_loaded: bool,
    look: Look,
) -> Element<'a, Message> {
    let mut toggle = checkbox(normalize_shown(normalize, offset_db, model_loaded))
        .label(tr!(nam_normalize))
        .style(look.widget(theme::checkbox));
    if offset_db.is_some() {
        toggle = toggle.on_toggle(move |on| {
            Message::Stage(idx, StageMessage::Nam(NamMessage::NormalizeToggled(on)))
        });
    }
    let mut content = row![toggle]
        .spacing(SPACE_M)
        .height(ROW_HEIGHT)
        .align_y(Alignment::Center);
    if let Some(note) = normalize_note(normalize, offset_db, model_loaded) {
        content = content.push(
            text(note)
                .size(TYPE_META)
                .style(look.text(theme::text_meta)),
        );
    }
    inset(
        tip(content, tr!(nam_normalize_tip), tooltip::Position::Top),
        BODY_INSET,
    )
}

/// The tick shown: the stored setting, except that a loaded model with no loudness cannot
/// be normalized, so its inert toggle shows off (N-8). A missing model keeps its setting.
const fn normalize_shown(normalize: bool, offset_db: Option<f32>, model_loaded: bool) -> bool {
    normalize && (offset_db.is_some() || !model_loaded)
}

/// The applied offset when normalizing, or why the toggle is inert.
fn normalize_note(normalize: bool, offset_db: Option<f32>, model_loaded: bool) -> Option<String> {
    match offset_db {
        Some(offset) if normalize => Some(format!("{offset:+.1} dB")),
        Some(_) => None,
        None => model_loaded.then(|| tr!(nam_normalize_unavailable).to_owned()),
    }
}

/// What the file says about itself, on the sliders' label column. A field it lacks gets no row.
fn detail_rows<'a>(info: Option<&ModelInfo>, native_rate: u32, look: Look) -> Element<'a, Message> {
    // (label, its tooltip if any, value)
    let mut rows: Vec<(&str, Option<&str>, String)> = Vec::new();
    if let Some(info) = info {
        if let Some(gear) = &info.gear {
            rows.push((tr!(nam_gear), None, gear.clone()));
        }
        if let Some(tone) = &info.tone_type {
            rows.push((tr!(nam_tone_type), None, tone.clone()));
        }
        if let Some(by) = &info.modeled_by {
            rows.push((tr!(nam_modeled_by), None, by.clone()));
        }
        if let Some(dbfs) = info.loudness_dbfs {
            rows.push((
                tr!(nam_loudness),
                Some(tr!(nam_loudness_tip)),
                format!("{dbfs:.1} dBFS"),
            ));
        }
    }
    rows.push((
        tr!(nam_native_rate),
        Some(tr!(nam_native_rate_tip)),
        format!("{native_rate} Hz"),
    ));

    let line = |s: String| {
        text(s)
            .size(TYPE_META)
            .line_height(LineHeight::Absolute(DETAIL_LINE.into()))
    };
    inset(
        column(rows.into_iter().map(|(key, key_tip, value)| {
            let label = line(key.trim_end_matches([':', '：']).to_owned())
                .width(PANE_LABEL_COLUMN)
                .style(look.text(theme::text_label));
            let label = match key_tip {
                Some(key_tip) => tip(label, key_tip, tooltip::Position::Right),
                None => label.into(),
            };
            row![
                label,
                line(value)
                    .wrapping(Wrapping::WordOrGlyph)
                    .width(Length::Fill)
                    .style(look.text(text_body)),
            ]
            .into()
        })),
        BODY_INSET,
    )
}

/// The band's title: the model's leaf name, or that no model is loaded.
pub(super) fn pane_title(key: Option<&str>) -> String {
    key.map_or_else(
        || tr!(nam_no_model_loaded).to_owned(),
        |k| leaf_label(k).to_owned(),
    )
}

/// The pane's notice (SG-13): the status's words, and the model's rate when that is the
/// problem. An empty stage has none: its title already says it.
pub(super) fn notice(status: NamStatus) -> Option<(&'static str, Option<u32>)> {
    match status {
        NamStatus::Ready | NamStatus::Empty => None,
        NamStatus::Missing | NamStatus::RateMismatch { .. } => {
            status.reason().map(|words| (words, status.mismatch_rate()))
        }
    }
}

/// The engine passes a mismatched model through dry (no resampling): say so, with both
/// rates and the setting that would make it run. Text only, no tinted box (N-8).
fn rate_notice<'a>(
    title: &'static str,
    native: u32,
    device_rate: u32,
    oversampling: u32,
    look: Look,
) -> Element<'a, Message> {
    let engine = if oversampling > 1 {
        format!(
            "{} ({} × {oversampling})",
            format_khz(device_rate * oversampling),
            format_khz(device_rate)
        )
    } else {
        format_khz(device_rate)
    };
    let small = |s: String| text(s).size(TYPE_META).wrapping(Wrapping::WordOrGlyph);
    inset(
        column![
            text(title)
                .style(look.text(theme::text_warning))
                .wrapping(Wrapping::WordOrGlyph),
            small(format!("{}: {}", tr!(nam_rate_model), format_khz(native)))
                .style(look.text(text_body)),
            small(format!("{}: {engine}", tr!(nam_rate_engine))).style(look.text(text_body)),
            small(tr!(nam_rate_mismatch_explain).to_owned()).style(look.text(theme::text_meta)),
            small(rate_fix(native, device_rate, oversampling)).style(look.text(text_body)),
        ]
        .spacing(SPACE_XXS),
        BODY_INSET,
    )
}

/// The settings change that makes `native` the engine rate.
fn rate_fix(native: u32, device_rate: u32, oversampling: u32) -> String {
    let device = format!("{} {}", tr!(nam_rate_fix_device), format_khz(native));
    let fix = match (oversampling > 1, native.abs_diff(device_rate) <= 1) {
        (true, true) => tr!(nam_rate_fix_oversampling).to_owned(),
        (true, false) => format!(
            "{device}{}{}",
            tr!(nam_rate_fix_and),
            tr!(nam_rate_fix_oversampling)
        ),
        (false, _) => device,
    };
    format!("{}{fix}", tr!(nam_rate_fix_prefix))
}

/// The hint under "No model loaded": where to click, or why a click would do nothing.
fn no_stage_hint(chain_full: bool) -> &'static str {
    if chain_full {
        tr!(nam_chain_full)
    } else {
        tr!(nam_click_to_load)
    }
}

fn no_stage_message<'a>(chain_full: bool) -> Element<'a, Message> {
    container(
        column![
            text(tr!(nam_no_model_loaded))
                .size(theme::TYPE_HEAD)
                .font(HEAD_FONT)
                .style(theme::text_title),
            text(no_stage_hint(chain_full))
                .style(theme::text_meta)
                .align_x(Alignment::Center),
        ]
        .spacing(SPACE_XXS)
        .align_x(Alignment::Center),
    )
    .center(Length::Fill)
    .into()
}

/// "NAM 3 · <model>": the stage's chain position and what it holds.
fn switcher_label(idx: usize, model: Option<&str>) -> String {
    let model = model.map_or_else(|| tr!(nam_no_model_loaded), leaf_label);
    format!("{} {} · {model}", tr!(stage_nam), idx + 1)
}

/// One word per NAM stage in the tab style, sharing the width and wrapping, the accent
/// underline under the selected one on a hairline (N-8). Nothing when there is one stage.
fn stage_switcher<'a>(stages: &[StageConfig], selected: usize) -> Option<Element<'a, Message>> {
    let indices = nam_stage_indices(stages);
    if indices.len() <= 1 {
        return None;
    }
    let words = indices.iter().map(|&idx| {
        let model = match stages.get(idx) {
            Some(StageConfig::Nam(cfg)) => cfg.model_name.as_deref(),
            _ => None,
        };
        button(
            text(switcher_label(idx, model))
                .size(TYPE_TITLE)
                .font(HEAD_FONT)
                .wrapping(Wrapping::WordOrGlyph)
                .width(Length::Fill),
        )
        .width(Length::FillPortion(1))
        .padding(Padding {
            top: SPACE_XS,
            right: SWITCHER_PAD_RIGHT,
            bottom: SWITCHER_PAD_BOTTOM,
            left: 0.0,
        })
        .style(if idx == selected {
            theme::tab_active
        } else {
            theme::tab_inactive
        })
        .on_press(Message::Nam(NamTabMessage::StageFocused(idx)))
        .into()
    });
    // Drawn under the words, on cells as wide as theirs, so it sits at the bottom of the
    // tallest word whichever one wraps.
    let underlines = indices.iter().map(|&idx| {
        let bar: Element<'a, Message> = if idx == selected {
            rule::horizontal(theme::TAB_UNDERLINE)
                .style(theme::tab_underline)
                .into()
        } else {
            Space::new().into()
        };
        container(bar)
            .width(Length::FillPortion(1))
            .height(Length::Fill)
            .padding(Padding {
                right: SWITCHER_PAD_RIGHT,
                ..Padding::ZERO
            })
            .align_y(Alignment::End)
            .into()
    });
    let hairline = container(rule::horizontal(theme::HAIRLINE).style(theme::hairline))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::End);
    Some(
        stack![row(words).width(Length::Fill)]
            .push_under(row(underlines).width(Length::Fill).height(Length::Fill))
            .push_under(hairline)
            .width(Length::Fill)
            .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn english() {
        crate::i18n::set_language(crate::i18n::Language::English);
    }

    fn info(includes_cab: Option<bool>, cab_from_name: bool) -> ModelInfo {
        ModelInfo {
            includes_cab,
            cab_from_name,
            ..ModelInfo::default()
        }
    }

    #[test]
    fn pane_columns_land_where_the_mockups_draw_them() {
        // N-7: text edge 383, sliders 479–697 at 800 (stage pane 373–780); 428, 524–797 at 900.
        for (pane_left, band_edge, text_edge, slider_start, slider_end) in [
            (373.0, 780.0, 383.0, 479.0, 697.0),
            (418.0, 880.0, 428.0, 524.0, 797.0),
        ] {
            let edge = pane_left + RAIL_WIDTH + RAIL_GAP;
            assert!((edge - text_edge).abs() < f32::EPSILON);
            assert!((edge + PANE_LABEL_COLUMN - slider_start).abs() < f32::EPSILON);
            assert!((band_edge - BODY_INSET - VALUE_COLUMN - slider_end).abs() < f32::EPSILON);
        }
        // nam-800x600.png: ⏻ cell from 377, the model name at 405.
        let power_start = 373.0 + HEADER_LEAD;
        assert!((power_start - 377.0).abs() < f32::EPSILON);
        assert!((power_start + ICON_CELL + SPACE_S - 405.0).abs() < f32::EPSILON);
    }

    #[test]
    fn the_cab_word_ends_on_the_value_edge() {
        // N-7: `Bypass IR` ends on 773 at 800; its padding overhangs into the inset.
        let word_end = 780.0 - (BODY_INSET - TEXT_BUTTON_PADDING[1]) - TEXT_BUTTON_PADDING[1];
        assert!((word_end - 773.0).abs() < f32::EPSILON);
    }

    #[test]
    fn one_line_titles_and_cab_lines_fill_the_icon_cell() {
        assert!((2.0f32.mul_add(LINE_PAD_Y, TYPE_BODY * LINE_HEIGHT) - ICON_CELL).abs() < 1e-4);
        const { assert!(HEADER_HEIGHT >= ICON_CELL) };
    }

    #[test]
    fn cab_status_flags_two_cabs_and_no_cab() {
        english();
        assert_eq!(
            cab_status(Some(&info(Some(true), true)), false),
            (
                "Cab included (from name) · IR also active: two cabs in series".to_owned(),
                true
            )
        );
        assert_eq!(
            cab_status(Some(&info(Some(true), false)), true),
            ("Cab included · IR bypassed".to_owned(), false)
        );
        assert_eq!(
            cab_status(Some(&info(Some(false), false)), false),
            ("No cab · IR active".to_owned(), false)
        );
        assert_eq!(
            cab_status(Some(&info(Some(false), false)), true),
            ("No cab · IR recommended".to_owned(), true)
        );
        // A missing model, or one that says nothing: the IR state, unjudged.
        assert_eq!(cab_status(None, false), ("IR active".to_owned(), false));
        assert_eq!(
            cab_status(Some(&info(None, false)), true),
            ("IR bypassed".to_owned(), false)
        );
    }

    #[test]
    fn no_stage_hint_says_why_a_click_would_not_add_one() {
        english();
        assert_eq!(
            no_stage_hint(false),
            "Click a model on the left to load it."
        );
        assert_eq!(
            no_stage_hint(true),
            "The chain is full. Remove a stage to add NAM."
        );
    }

    #[test]
    fn switcher_words_name_the_chain_position_and_model() {
        english();
        assert_eq!(
            switcher_label(2, Some("Pack/5150 Stealth")),
            "NAM 3 · 5150 Stealth"
        );
        assert_eq!(switcher_label(4, None), "NAM 5 · No model loaded");
    }

    #[test]
    fn only_bypassed_stages_get_the_tag() {
        english();
        assert_eq!(bypassed_tag(true).as_deref(), Some("BYPASSED"));
        assert_eq!(bypassed_tag(false), None);
    }

    #[test]
    fn rate_fix_names_the_setting_that_is_off() {
        let fix = |n, d, o| rate_fix(n, d, o);
        // Oversampling alone pushed a matching device past the model's rate.
        assert!(fix(48_000, 48_000, 2).contains(tr!(nam_rate_fix_oversampling)));
        assert!(!fix(48_000, 48_000, 2).contains(tr!(nam_rate_fix_device)));
        // No oversampling: only the device rate is wrong.
        let device_only = fix(44_100, 48_000, 1);
        assert!(device_only.contains("44.1 kHz"));
        assert!(!device_only.contains(tr!(nam_rate_fix_oversampling)));
        // Both are wrong.
        let both = fix(44_100, 48_000, 2);
        assert!(both.contains("44.1 kHz") && both.contains(tr!(nam_rate_fix_oversampling)));
    }

    #[test]
    fn normalize_shows_off_only_for_a_loaded_model_without_loudness() {
        assert!(normalize_shown(true, Some(-2.8), true));
        assert!(!normalize_shown(false, Some(-2.8), true));
        // nam-states.png: no loudness → unticked; model missing → the stored tick.
        assert!(!normalize_shown(true, None, true));
        assert!(normalize_shown(true, None, false));
    }

    #[test]
    fn normalize_note_shows_the_offset_or_why_it_is_inert() {
        let note = |normalize, loudness, loaded| {
            normalize_note(normalize, normalization_offset_db(loudness), loaded)
        };
        assert_eq!(note(true, Some(-10.0), true).as_deref(), Some("-8.0 dB"));
        assert_eq!(note(true, Some(-30.0), true).as_deref(), Some("+12.0 dB"));
        // Shows the clamped offset the engine actually applies.
        assert_eq!(note(true, Some(-80.0), true).as_deref(), Some("+24.0 dB"));
        assert_eq!(note(false, Some(-10.0), true), None);
        assert_eq!(
            note(true, None, true).as_deref(),
            Some(tr!(nam_normalize_unavailable))
        );
        assert_eq!(
            note(true, Some(f32::INFINITY), true).as_deref(),
            Some(tr!(nam_normalize_unavailable))
        );
        assert_eq!(note(true, None, false), None);
    }
}
