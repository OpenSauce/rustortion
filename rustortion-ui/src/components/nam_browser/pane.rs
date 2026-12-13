//! The NAM tab's right pane: the selected NAM stage, drawn as a stage (rail + band, N-6 to N-9),
//! and under it the rig's Cabinet IR unit (RL-4 CB).

use iced::widget::text::{LineHeight, Span, Style as TextStyle, Wrapping};
use iced::widget::{
    Row, Space, button, checkbox, column, container, rich_text, row, rule, scrollable, slider,
    span, stack, text, tooltip,
};
use iced::{Alignment, Element, Font, Length, Padding};

use rustortion_core::amp::stages::nam::{NamConfig, normalization_offset_db};
use rustortion_core::nam::{ModelInfo, registry};

use super::ListMode;
use super::cab::{cab_claim, line_words};
use super::look::{Look, text_body};
use super::selection::{PaneState, cab_stage, nam_stage_indices};
use super::status::{self, NamStatus, RateFix};
use super::tree::leaf_label;
use super::view::{LINE_HEIGHT, NamViewContext, format_khz};
use crate::backend::NamCatalog;
use crate::components::ir_cabinet_control::{IrCabinetControl, IrChoice, IrStatus, gain_spec};
use crate::components::minimap::{BlockState, block_color, block_state, shown_label};
use crate::components::status_slot::HintKey;
use crate::components::widgets::common::{
    HEADER_LEAD, SliderSpec, TEXT_BUTTON_PADDING, hint, locked_pick, nam_pane_header, power_button,
    styled_pick_list, tip,
};
use crate::font::HEAD_FONT;
use crate::i18n::{fill, translations};
use crate::messages::{Message, NamTabMessage};
use crate::stages::nam::{INPUT_GAIN, MIX, OUTPUT_GAIN};
use crate::stages::{NamMessage, StageConfig, StageMessage, stage_type_label};
use crate::theme::{
    self, BODY_INSET, HAIRLINE, HEADER_HEIGHT, PANE_LABEL_COLUMN, Palette, RAIL_GAP, RAIL_WIDTH,
    ROW_GAP, ROW_HEIGHT, SLIDER_HEIGHT, SPACE_L, SPACE_M, SPACE_S, SPACE_XS, SPACE_XXS, STAGE_GAP,
    TAB_UNDERLINE, TARGET_CELL, TYPE_BODY, TYPE_HEAD, TYPE_META, TYPE_TITLE, VALUE_COLUMN,
};
use crate::tr;

/// Band to the first body line: the same 4 px as every stage (S-2; user 2026-12-07).
const BODY_TOP: f32 = SPACE_XS;
/// Detail rows: 11 px on a 16 px pitch (N-7).
const DETAIL_LINE: f32 = 16.0;
/// Puts a title line on the header's 24 px cell: one line is 24 px, two are 42 (NU-1).
const TITLE_PAD_Y: f32 = (TARGET_CELL - TYPE_HEAD * LINE_HEIGHT) / 2.0;
/// Puts the `BYPASSED` tag on the title's first-line cell.
const TAG_PAD_Y: f32 = (TARGET_CELL - TYPE_META * LINE_HEIGHT) / 2.0;
/// The tag to ↑ (NU-1).
const TAG_GAP: f32 = 8.0;
/// The stage pane's scrollable, under the switcher (PN-2).
pub const STAGE_SCROLL_ID: &str = "nam-stage-pane";
/// Space above a switcher word's text (SW-2).
const WORD_PAD_TOP: f32 = 3.0;
/// Between two switcher words (SW-2).
const WORD_GAP: f32 = 14.0;
/// `+ NAM`'s padding, 3 × 6 (SW-7).
const ADD_PADDING: [f32; 2] = [3.0, SPACE_S];
/// The no-stage message's space above and below (NU-9).
const NO_STAGE_PAD_Y: f32 = 28.0;
/// Hint keys of the switcher words (by chain index) and of `+ NAM`.
pub const WORD_HINT: &str = "nam_switcher";
pub const ADD_HINT: &str = "nam_add_stage";
/// A word's line: whole pixels, so the bypassed strike lands on one pixel row (SW-3).
const WORD_LINE: f32 = 16.0;

/// The switcher row, always drawn, over one scrollable holding the stage and the Cabinet IR
/// unit (PN-2): the row and `+ NAM` never scroll away. `mode` is what the list beside it shows.
pub(super) fn stage_pane<'a>(
    ctx: &NamViewContext<'a>,
    pane: &PaneState,
    mode: ListMode,
) -> Element<'a, Message> {
    let selected = match pane {
        PaneState::NoStage => None,
        PaneState::Empty { idx }
        | PaneState::Loaded { idx, .. }
        | PaneState::Missing { idx, .. } => Some(*idx),
    };
    let stage = stage_unit(ctx, pane, mode).unwrap_or_else(|| no_stage_message(ctx, mode));
    // The cabinet is the rig's, not a stage's: always drawn, under either (CB-1).
    let body = column![stage, cab_unit(ctx, selected)].spacing(STAGE_GAP);
    column![
        switcher(ctx, selected),
        scrollable(body)
            .id(STAGE_SCROLL_ID)
            .direction(theme::scrollbar(SPACE_XS))
            .style(theme::scrollable)
            .height(Length::Fill),
    ]
    .spacing(SPACE_M)
    .height(Length::Fill)
    .into()
}

/// The selected NAM stage as a rail unit; `None` with no NAM stage.
fn stage_unit<'a>(
    ctx: &NamViewContext<'a>,
    pane: &PaneState,
    mode: ListMode,
) -> Option<Element<'a, Message>> {
    let (idx, key) = match pane {
        PaneState::NoStage => return None,
        PaneState::Empty { idx } => (*idx, None),
        PaneState::Loaded { idx, key } | PaneState::Missing { idx, key } => {
            (*idx, Some(key.as_str()))
        }
    };
    // `pane_state` only ever names a NAM stage.
    let Some(stage @ StageConfig::Nam(cfg)) = ctx.stages.get(idx) else {
        return None;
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
    if key.is_none() {
        // NU-6: an empty stage says where its model comes from.
        groups.push(inset(
            text(empty_stage_hint(ctx.catalog, mode))
                .style(look.text(theme::text_meta))
                .wrapping(Wrapping::WordOrGlyph),
            BODY_INSET,
        ));
    }
    if let Some((words, rate)) = notice(status::of_config(cfg, ctx.engine_sample_rate())) {
        groups.push(match rate {
            Some(native) => rate_notice(words, native, ctx, look),
            None => missing_notice(words, key.unwrap_or_default(), look),
        });
    }
    let edges = ChainEdges {
        input_filters_on: ctx.input_filters_on,
        pitch_semitones: ctx.pitch_semitones,
        cab_ir_on: cab_plays(ctx.ir_bypassed, ctx.selected_ir.is_some()),
    };
    groups.push(inset(
        text(neighbours_line(ctx.stages, idx, edges))
            .size(TYPE_META)
            .style(look.text(theme::text_meta))
            .wrapping(Wrapping::WordOrGlyph),
        BODY_INSET,
    ));
    groups.push(gain_sliders(idx, cfg, look));
    groups.push(normalize_row(
        idx,
        cfg.normalize,
        normalization_offset_db(info.as_ref().and_then(|info| info.loudness_dbfs)),
        key.map(|_| native_rate.is_some()),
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
    let header = nam_pane_header(
        header_title(title, bypassed, look),
        idx,
        bypassed,
        move_bounds(ctx.stages, idx),
    );
    Some(with_rail(
        bypassed,
        column![header, body].width(Length::Fill),
    ))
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

/// The header's title slot (NU-1): the model name, wrapping, then `BYPASSED` 8 px before ↑.
/// Only the name dims when bypassed; the shared slots keep the glyphs at full contrast.
fn header_title<'a>(title: String, bypassed: bool, look: Look) -> Element<'a, Message> {
    let name = container(
        text(title)
            .size(TYPE_HEAD)
            .font(HEAD_FONT)
            .style(look.text(theme::text_title))
            .wrapping(Wrapping::WordOrGlyph),
    )
    .width(Length::Fill)
    .padding([TITLE_PAD_Y, 0.0]);
    let tag = bypassed_tag(bypassed).map(|tag| {
        container(
            text(tag)
                .size(TYPE_META)
                .style(theme::text_meta)
                .wrapping(Wrapping::None),
        )
        // Centred on the first line's cell.
        .padding(Padding {
            top: TAG_PAD_Y,
            right: TAG_GAP,
            ..Padding::ZERO
        })
    });
    row![name, tag].spacing(SPACE_M).into()
}

/// The "BYPASSED" tag after a bypassed stage's name, so bypass is not colour alone.
fn bypassed_tag(bypassed: bool) -> Option<String> {
    bypassed.then(|| tr!(bypassed).to_uppercase())
}

/// ↑ / ↓ enabled: a stage of the same section before / after this one, the cards' rule and
/// the move handler's (NU-2).
pub(super) fn move_bounds(stages: &[StageConfig], idx: usize) -> (bool, bool) {
    let Some(category) = stages.get(idx).map(StageConfig::category) else {
        return (false, false);
    };
    let same = |s: &StageConfig| s.category() == category;
    (
        stages[..idx].iter().any(same),
        stages[idx + 1..].iter().any(same),
    )
}

/// What sits around the chain beyond its stages, for the neighbours line's ends (NU-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ChainEdges {
    pub input_filters_on: bool,
    pub pitch_semitones: i32,
    /// The IR is on and one is chosen: the last stage feeds the cab.
    pub cab_ir_on: bool,
}

/// The last stage feeds the cab only while the IR is on and one is chosen (NU-4).
pub(super) const fn cab_plays(ir_bypassed: bool, ir_selected: bool) -> bool {
    !ir_bypassed && ir_selected
}

/// The stages before and after `idx` as `<stage name> <n>`, or the chain's edge (NU-4).
pub(super) fn neighbours(
    stages: &[StageConfig],
    idx: usize,
    edges: ChainEdges,
) -> (String, String) {
    let stage = |i: usize| {
        stages.get(i).map(|s| {
            let name = format!("{} {}", stage_type_label(&s.stage_type()), i + 1);
            if s.bypassed() {
                format!("{name} ({})", tr!(bypassed))
            } else {
                name
            }
        })
    };
    // Signal order: Input → Pitch Shift → Input Filters → the chain → Cab IR → Output.
    let prev = idx.checked_sub(1).and_then(stage).unwrap_or_else(|| {
        if edges.input_filters_on {
            tr!(input_filters)
        } else if edges.pitch_semitones != 0 {
            tr!(pitch_shift)
        } else {
            tr!(nam_edge_input)
        }
        .to_owned()
    });
    let next = stage(idx + 1).unwrap_or_else(|| {
        if edges.cab_ir_on {
            tr!(nam_edge_cab)
        } else {
            tr!(nam_edge_output)
        }
        .to_owned()
    });
    (prev, next)
}

/// `After: <prev> · Before: <next>` (NU-4).
fn neighbours_line(stages: &[StageConfig], idx: usize, edges: ChainEdges) -> String {
    let (prev, next) = neighbours(stages, idx, edges);
    format!("{}: {prev} · {}: {next}", tr!(nam_after), tr!(nam_before))
}

/// Where a missing model's file is expected: its stored key under the models folder (NU-7).
fn missing_line(key: &str) -> String {
    fill(tr!(nam_model_not_in_folder), &[&format!("{key}.nam")])
}

/// `Model not found`, then where the file should be (NU-7).
fn missing_notice<'a>(words: &'static str, key: &str, look: Look) -> Element<'a, Message> {
    inset(
        column![
            text(words)
                .style(look.text(theme::text_warning))
                .wrapping(Wrapping::WordOrGlyph),
            text(missing_line(key))
                .size(TYPE_META)
                .style(look.text(text_body))
                .wrapping(Wrapping::WordOrGlyph),
        ]
        .spacing(SPACE_XXS),
        BODY_INSET,
    )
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

/// `label` | slider | value on the pane's 96 px label column (N-7). Only the label carries
/// `label_tip`, if any, so the tooltip never covers a slider being dragged. Ctrl/Cmd-click
/// resets to `spec.default`.
fn pane_slider<'a>(
    (label, label_tip): (&'a str, Option<&'a str>),
    spec: SliderSpec,
    value: f32,
    on_change: impl Fn(f32) -> Message + 'a,
    shown: String,
    look: Look,
) -> Element<'a, Message> {
    let label = text(label.trim_end_matches([':', '：']))
        .width(PANE_LABEL_COLUMN)
        .wrapping(Wrapping::None)
        .style(look.text(theme::text_label));
    let label: Element<'a, Message> = match label_tip {
        Some(label_tip) => tip(label, label_tip, tooltip::Position::Top),
        None => label.into(),
    };
    row![
        label,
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
                (tr!(nam_input_gain), Some(tr!(nam_input_gain_tip))),
                INPUT_GAIN,
                cfg.input_gain_db,
                move |v| nam(NamMessage::InputGainChanged(v)),
                db(cfg.input_gain_db),
                look,
            ),
            pane_slider(
                (tr!(nam_output_gain), Some(tr!(nam_output_gain_tip))),
                OUTPUT_GAIN,
                cfg.output_gain_db,
                move |v| nam(NamMessage::OutputGainChanged(v)),
                db(cfg.output_gain_db),
                look,
            ),
            pane_slider(
                (tr!(nam_mix), Some(tr!(nam_mix_tip))),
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

/// The Normalize toggle; disabled when the model records no loudness to act on. `model` is
/// `None` with no model named, else whether the named model is loaded.
fn normalize_row<'a>(
    idx: usize,
    normalize: bool,
    offset_db: Option<f32>,
    model: Option<bool>,
    look: Look,
) -> Element<'a, Message> {
    let model_loaded = model == Some(true);
    let mut toggle = checkbox(normalize_shown(normalize, offset_db, model))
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
/// be normalized, so its inert toggle shows off (N-8), and nor can an empty stage (NU-6, N4).
/// A missing model keeps its setting.
const fn normalize_shown(normalize: bool, offset_db: Option<f32>, model: Option<bool>) -> bool {
    match model {
        None => false,
        Some(loaded) => normalize && (offset_db.is_some() || !loaded),
    }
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

/// The engine passes a mismatched model through dry (no resampling): four lines, the title
/// with `Open Settings` when Settings holds the fix (RM-1, RM-3). Text only, no tinted box.
fn rate_notice<'a>(
    title: &'static str,
    native: u32,
    ctx: &NamViewContext<'a>,
    look: Look,
) -> Element<'a, Message> {
    let fix = status::rate_fix(native, ctx.device_sample_rate, ctx.oversampling);
    let small = |s: String| text(s).size(TYPE_META).wrapping(Wrapping::WordOrGlyph);
    let line = |s: String, style: fn(&iced::Theme) -> TextStyle| {
        inset(small(s).style(look.text(style)), BODY_INSET)
    };
    let title = text(title)
        .style(look.text(theme::text_warning))
        .wrapping(Wrapping::WordOrGlyph)
        .width(Length::Fill);
    let first = if names_settings(fix, ctx.host_owns_rate) {
        // No vertical padding, so the lines stay 2 px apart; the word's box overhangs sideways.
        let open = button(text(tr!(open_settings)).wrapping(Wrapping::None))
            .padding([0.0, TEXT_BUTTON_PADDING[1]])
            .style(look.widget(theme::text_button))
            .on_press(ctx.open_settings.clone());
        inset(
            row![title, open].spacing(SPACE_M).align_y(Alignment::Start),
            BODY_INSET - TEXT_BUTTON_PADDING[1],
        )
    } else {
        inset(title, BODY_INSET)
    };
    column![
        first,
        line(
            rates_line(native, ctx.device_sample_rate, ctx.oversampling),
            text_body
        ),
        line(tr!(nam_rate_mismatch_explain).to_owned(), theme::text_meta),
        line(fix_sentence(fix, native, ctx.host_owns_rate), text_body),
    ]
    .spacing(SPACE_XXS)
    .into()
}

/// `Model: 44.1 kHz · Engine: 48 kHz`; with oversampling on, `96 kHz (48 kHz × 2)` (RM-1).
fn rates_line(native: u32, device_rate: u32, oversampling: u32) -> String {
    let engine = if oversampling > 1 {
        format!(
            "{} ({} × {oversampling})",
            format_khz(device_rate * oversampling),
            format_khz(device_rate)
        )
    } else {
        format_khz(device_rate)
    };
    format!(
        "{}: {} · {}: {engine}",
        tr!(nam_rate_model),
        format_khz(native),
        tr!(nam_rate_engine)
    )
}

/// The fix in one whole sentence per case and host, never assembled (ZH word order, RM-2).
fn fix_sentence(fix: RateFix, native: u32, host_owns_rate: bool) -> String {
    let rate = format_khz(native);
    match (fix, host_owns_rate) {
        (RateFix::Oversampling(k), _) => fill(tr!(nam_rate_fix_os), &[&k.to_string()]),
        (RateFix::Rate, false) => fill(tr!(nam_rate_fix_rate), &[&rate]),
        (RateFix::Rate, true) => fill(tr!(nam_rate_fix_host_rate), &[&rate]),
        (RateFix::Both, false) => fill(tr!(nam_rate_fix_both), &[&rate]),
        (RateFix::Both, true) => fill(tr!(nam_rate_fix_host_both), &[&rate]),
    }
}

/// `Open Settings` is drawn whenever the sentence names Settings: all but the plugin's
/// rate-only case, which nothing in this window can fix (RM-3).
const fn names_settings(fix: RateFix, host_owns_rate: bool) -> bool {
    !(host_owns_rate && matches!(fix, RateFix::Rate))
}

/// With no models at all, how to get some: a line that points at a list would point at
/// nothing (NE-17, NE-18). In IRs mode the how-to block is behind the list's switch.
fn add_models_hint(catalog: NamCatalog, mode: ListMode) -> Option<&'static str> {
    (catalog == NamCatalog::Empty).then(|| match mode {
        ListMode::Models => tr!(nam_add_models_first),
        ListMode::Irs => tr!(nam_add_models_first_irs),
    })
}

/// An empty stage's first line: where its model comes from (NU-6).
fn empty_stage_hint(catalog: NamCatalog, mode: ListMode) -> &'static str {
    add_models_hint(catalog, mode).unwrap_or_else(|| tr!(nam_click_to_load))
}

/// The hint under "No model loaded": where to click, or why a click would do nothing. With
/// no models that comes first, also on a full chain (`+ NAM` keeps the chain-full hint).
fn no_stage_hint(chain_full: bool, catalog: NamCatalog, mode: ListMode) -> &'static str {
    add_models_hint(catalog, mode).unwrap_or_else(|| {
        if chain_full {
            tr!(nam_chain_full)
        } else {
            tr!(nam_click_to_load)
        }
    })
}

/// `It will go after: <stage name> <n>` (NU-9): the stage before `insert_at`, where a clicked
/// model's stage lands. `None` when the chain is full, nothing comes before it, or there is
/// no model to click (NE-18).
fn goes_after(
    stages: &[StageConfig],
    insert_at: usize,
    chain_full: bool,
    catalog: NamCatalog,
) -> Option<String> {
    if chain_full || catalog == NamCatalog::Empty {
        return None;
    }
    let before = insert_at.checked_sub(1)?;
    let stage = stages.get(before)?;
    let lead = tr!(nam_goes_after);
    // ZH ends in a full-width colon, which carries its own space.
    let gap = if lead.ends_with('：') { "" } else { " " };
    Some(format!(
        "{lead}{gap}{} {}",
        stage_type_label(&stage.stage_type()),
        before + 1
    ))
}

fn no_stage_message<'a>(ctx: &NamViewContext<'a>, mode: ListMode) -> Element<'a, Message> {
    let after =
        goes_after(ctx.stages, ctx.nam_insert_at, ctx.chain_full, ctx.catalog).map(|line| {
            text(line)
                .size(TYPE_META)
                .style(theme::text_meta)
                .align_x(Alignment::Center)
        });
    let mut lines = column![
        text(tr!(nam_no_model_loaded))
            .size(theme::TYPE_HEAD)
            .font(HEAD_FONT)
            .style(theme::text_title),
        text(no_stage_hint(ctx.chain_full, ctx.catalog, mode))
            .style(theme::text_meta)
            .align_x(Alignment::Center),
    ]
    .spacing(SPACE_XXS)
    .align_x(Alignment::Center);
    if let Some(after) = after {
        lines = lines.push(after);
    }
    container(lines)
        // In the scrollable: a fixed band, not centred on a height the scrollable cannot give.
        .center_x(Length::Fill)
        .padding([NO_STAGE_PAD_Y, 0.0])
        .into()
}

/// The unit's first line and whether it warns; `None` with no cab's stage, a model the
/// registry lacks, or a file that says nothing.
fn cab_line(ctx: &NamViewContext<'_>, selected: Option<usize>) -> Option<(String, bool)> {
    let at = cab_stage(ctx.stages)?;
    let StageConfig::Nam(cfg) = ctx.stages.get(at)? else {
        return None;
    };
    let info = registry::info(cfg.model_name.as_deref()?)?;
    let claim = cab_claim(
        info.includes_cab,
        info.cab_from_name,
        ctx.cabinet.is_bypassed(),
        ctx.cabinet.ir_status(),
    )?;
    Some((
        line_words(translations(), claim, at, selected),
        claim.warns(),
    ))
}

/// `[⏻] Cabinet IR [BYPASSED]` on the NAM unit's header columns, with no ↑ ↓ × (CB-2).
fn cab_header<'a>(cab: &IrCabinetControl, look: Look) -> Element<'a, Message> {
    let bypassed = cab.is_bypassed();
    let title = text(tr!(cabinet_ir))
        .size(TYPE_HEAD)
        .font(HEAD_FONT)
        .style(look.text(theme::text_title))
        .wrapping(Wrapping::None);
    let tag = bypassed_tag(bypassed).map(|tag| {
        text(tag)
            .size(TYPE_META)
            .style(theme::text_meta)
            .wrapping(Wrapping::None)
    });
    let cells = row![
        power_button(bypassed, cab.power_message(), cab.power_tip()),
        Space::new().width(SPACE_S),
        row![title, tag].spacing(SPACE_M).align_y(Alignment::Center),
    ]
    .align_y(Alignment::Center);
    container(cells)
        .padding(Padding {
            left: HEADER_LEAD - RAIL_WIDTH,
            ..Padding::ZERO
        })
        .width(Length::Fill)
        .height(HEADER_HEIGHT)
        .align_y(Alignment::Center)
        .style(theme::band_on_rail)
        .into()
}

/// The IR pick list across the body (CB-5, CB-6): a missing IR's name in the warning colour,
/// the locked look-alike with no IR files at all.
fn ir_pick<'a>(cab: &IrCabinetControl, look: Look) -> Element<'a, Message> {
    if cab.available_irs().is_empty() {
        return locked_pick(tr!(ir_empty_hint), Length::Fill);
    }
    let missing = cab.ir_status() == IrStatus::Missing;
    styled_pick_list(cab.ir_choices(), cab.selected_choice(), IrChoice::message)
        .placeholder(tr!(ir_choose))
        .width(Length::Fill)
        .style(move |theme: &iced::Theme, status| {
            let theme = look.of(theme);
            let mut style = theme::pick_list(theme, status);
            if missing {
                style.text_color = Palette::of(theme).warning;
            }
            style
        })
        .into()
}

/// The Cabinet IR unit (CB-1…CB-7): its rail, title and dim follow the IR switch only, and
/// the claim line is never dimmed (CM-6). `selected` is the pane's NAM stage, if any.
fn cab_unit<'a>(ctx: &NamViewContext<'a>, selected: Option<usize>) -> Element<'a, Message> {
    let cab = ctx.cabinet;
    let look = Look::new(cab.is_bypassed());
    let line = cab_line(ctx, selected).map(|(words, warns)| {
        tip(
            text(words)
                .size(TYPE_BODY)
                .style(if warns {
                    theme::text_warning
                } else {
                    theme::text_meta
                })
                .wrapping(Wrapping::WordOrGlyph),
            tr!(hint_cab_claim),
            tooltip::Position::Bottom,
        )
    });
    let gain_db = cab.gain_db();
    let level = pane_slider(
        (tr!(level), None),
        gain_spec(),
        gain_db,
        IrCabinetControl::gain_message,
        format!("{gain_db:+.1} dB"),
        look,
    );
    // Pushed one by one: an absent line must not leave its 6 px gap behind.
    let mut rows = column![].spacing(SPACE_S);
    if let Some(line) = line {
        rows = rows.push(line);
    }
    rows = rows.push(ir_pick(cab, look)).push(level);
    if let Some(note) = cab.missing_note() {
        rows = rows.push(
            text(note)
                .size(TYPE_META)
                .style(look.text(theme::text_warning))
                .wrapping(Wrapping::WordOrGlyph),
        );
    }
    let body = container(inset(rows, BODY_INSET)).padding(Padding {
        top: BODY_TOP,
        left: RAIL_GAP,
        ..Padding::ZERO
    });
    with_rail(
        cab.is_bypassed(),
        column![cab_header(cab, look), body].width(Length::Fill),
    )
}

/// A switcher word, `NAM <n>` with `!` when the stage cannot run, and how it is drawn: the
/// chain's rule (SW-2, SW-3), so the switcher and the chain line never disagree.
pub(super) fn switcher_word(
    idx: usize,
    selected: bool,
    bypassed: bool,
    status: NamStatus,
) -> (String, BlockState) {
    let state = block_state(selected, bypassed, status.warns());
    let label = format!("{} {}", tr!(stage_nam), idx + 1);
    (shown_label(&label, state).into_owned(), state)
}

/// The slot's line while the pointer is on a word (SW-5): `NAM 3 · <model leaf>`, then the
/// stage's state in the words the chain and the AMP link row use.
pub(super) fn switcher_hint(
    idx: usize,
    model: Option<&str>,
    bypassed: bool,
    status: NamStatus,
) -> String {
    let model = model.map_or_else(|| tr!(nam_no_model_loaded), leaf_label);
    let state = if bypassed {
        Some(tr!(bypassed))
    } else {
        match status {
            // An empty stage's model words already say it.
            NamStatus::Ready | NamStatus::Empty => None,
            NamStatus::Missing => status.reason(),
            NamStatus::RateMismatch { .. } => Some(tr!(nam_rate_mismatch_short)),
        }
    };
    let head = format!("{} {} · {model}", tr!(stage_nam), idx + 1);
    match state {
        Some(state) => format!("{head} · {state}"),
        None => head,
    }
}

/// The hint of the word for the NAM stage `cfg` at chain index `idx`.
pub fn word_hint(idx: usize, cfg: &NamConfig, engine_hz: u32) -> String {
    let status = status::of_config(cfg, engine_hz);
    switcher_hint(idx, cfg.model_name.as_deref(), cfg.bypassed, status)
}

/// `+ NAM`'s hint (SW-8).
pub fn add_hint(chain_full: bool, has_selection: bool) -> &'static str {
    match (chain_full, has_selection) {
        (true, _) => tr!(nam_chain_full),
        (false, true) => tr!(nam_hint_add),
        (false, false) => tr!(nam_hint_add_first),
    }
}

/// A word's colour in every state: the chain's (`block_color`), hover included.
fn word_style(state: BlockState) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            text_color: block_color(state, hovered, &Palette::of(theme)),
            ..button::Style::default()
        }
    }
}

/// One word: its text, then the 2 px accent underline when selected, drawn over the row's
/// hairline like the tab underline. The cell is the row's 24 px, so it all takes the click (SW-2).
fn switcher_button<'a>(
    idx: usize,
    cfg: &NamConfig,
    engine_hz: u32,
    selected: bool,
) -> Element<'a, Message> {
    let status = status::of_config(cfg, engine_hz);
    let (word, state) = switcher_word(idx, selected, cfg.bypassed, status);
    let label: Element<'a, Message> = if state == BlockState::Bypassed {
        // Struck in its own colour, as in the chain line (IX-2).
        let spans: [Span<'static, (), Font>; 1] = [span(word).strikethrough(true)];
        rich_text(spans)
            .size(TYPE_TITLE)
            .line_height(LineHeight::Absolute(WORD_LINE.into()))
            .font(HEAD_FONT)
            .wrapping(Wrapping::None)
            .into()
    } else {
        text(word)
            .size(TYPE_TITLE)
            .line_height(LineHeight::Absolute(WORD_LINE.into()))
            .font(HEAD_FONT)
            .wrapping(Wrapping::None)
            .into()
    };
    let bar: Element<'a, Message> = if selected {
        rule::horizontal(TAB_UNDERLINE)
            .style(theme::tab_underline)
            .into()
    } else {
        Space::new().height(TAB_UNDERLINE).into()
    };
    let cell = column![label, Space::new().height(Length::Fill), bar].width(Length::Shrink);
    let press = button(cell)
        .height(HEADER_HEIGHT)
        .padding(Padding {
            top: WORD_PAD_TOP,
            ..Padding::ZERO
        })
        .style(word_style(state))
        // SW-4: the selected word does nothing.
        .on_press_maybe((!selected).then_some(Message::Nam(NamTabMessage::StageFocused(idx))));
    hint(
        press,
        HintKey::Indexed(WORD_HINT, idx),
        word_hint(idx, cfg, engine_hz),
    )
}

/// The switcher row (SW-1…SW-9): one word per NAM stage, wrapping to further 24 px lines,
/// `+ NAM` at the right end of the first line, a hairline under the last line.
fn switcher<'a>(ctx: &NamViewContext<'a>, selected: Option<usize>) -> Element<'a, Message> {
    let engine_hz = ctx.engine_sample_rate();
    let words =
        nam_stage_indices(ctx.stages)
            .into_iter()
            .filter_map(|idx| match ctx.stages.get(idx) {
                Some(StageConfig::Nam(cfg)) => {
                    Some(switcher_button(idx, cfg, engine_hz, selected == Some(idx)))
                }
                _ => None,
            });
    let words = Row::with_children(words)
        .spacing(WORD_GAP)
        .width(Length::Fill)
        .wrap()
        // Lines touch: each is a 24 px word cell (SW-6); unset, iced reuses the 14 px gap.
        .vertical_spacing(0.0);

    let add = button(
        text(tr!(nam_add_stage))
            .size(TYPE_BODY)
            .wrapping(Wrapping::None),
    )
    .padding(ADD_PADDING)
    .style(theme::text_button)
    .on_press_maybe((!ctx.chain_full).then_some(Message::Nam(NamTabMessage::AddStage)));
    // A line's height, so the row is 24 px with no word to hold it (SW-9).
    let add = container(hint(
        add,
        HintKey::Named(ADD_HINT),
        add_hint(ctx.chain_full, selected.is_some()),
    ))
    .height(HEADER_HEIGHT);

    let hairline = container(rule::horizontal(HAIRLINE).style(theme::hairline))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::End);
    stack![row![words, add].align_y(Alignment::Start)]
        .push_under(hairline)
        .width(Length::Fill)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stages::StageType;
    use crate::theme::{ICON_CELL, REMOVE_GAP};

    fn english() {
        crate::i18n::set_language(crate::i18n::Language::English);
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
        // NU-1: ↑ ↓ 8 px × in 24 px cells, flush with the band edge: ↑ from 700, × from 756.
        let remove_start = 780.0 - TARGET_CELL;
        let up_start = remove_start - REMOVE_GAP - TARGET_CELL - TARGET_CELL;
        assert!((up_start - 700.0).abs() < f32::EPSILON);
        assert!((remove_start - 756.0).abs() < f32::EPSILON);
    }

    #[test]
    fn open_settings_ends_on_the_value_edge() {
        // RM-1: `Open Settings` ends on 773 at 800; its padding overhangs into the inset.
        let word_end = 780.0 - (BODY_INSET - TEXT_BUTTON_PADDING[1]) - TEXT_BUTTON_PADDING[1];
        assert!((word_end - 773.0).abs() < f32::EPSILON);
    }

    #[test]
    fn the_header_band_is_24_px_on_one_title_line_and_42_on_two() {
        // NU-1: the band grows from 24 to 42 px with a wrapped title.
        let band = |lines: f32| (TYPE_HEAD * LINE_HEIGHT).mul_add(lines, 2.0 * TITLE_PAD_Y);
        assert!((band(1.0) - 24.0).abs() < 1e-4);
        assert!((band(2.0).round() - 42.0).abs() < f32::EPSILON);
        assert!((2.0f32.mul_add(TAG_PAD_Y, TYPE_META * LINE_HEIGHT) - 24.0).abs() < 1e-4);
        assert!((TAG_GAP - 8.0).abs() < f32::EPSILON);
    }

    fn nam_at(model: &str, bypassed: bool) -> StageConfig {
        StageConfig::Nam(NamConfig {
            model_name: Some(model.to_owned()),
            bypassed,
            ..NamConfig::default()
        })
    }

    fn of(kind: StageType, bypassed: bool) -> StageConfig {
        let mut stage = StageConfig::from(kind);
        if bypassed {
            stage.set_bypassed(true);
        }
        stage
    }

    const EDGES_OFF: ChainEdges = ChainEdges {
        input_filters_on: false,
        pitch_semitones: 0,
        cab_ir_on: false,
    };

    #[test]
    fn the_first_stage_comes_after_filters_then_pitch_then_input() {
        // NU-4: Input → Pitch Shift → Input Filters → the chain.
        english();
        let chain = [nam_at("A/B", false), of(StageType::Eq, false)];
        let prev = |edges| neighbours(&chain, 0, edges).0;
        let pitch = ChainEdges {
            pitch_semitones: -2,
            ..EDGES_OFF
        };
        let filters = ChainEdges {
            input_filters_on: true,
            ..pitch
        };
        assert_eq!(prev(filters), "Input Filters");
        assert_eq!(prev(pitch), "Pitch Shift");
        assert_eq!(prev(EDGES_OFF), "Input");
    }

    #[test]
    fn the_last_stage_comes_before_the_cab_only_when_it_plays() {
        // NU-4: `Cab IR` when the IR is on and one is chosen, else `Output`.
        english();
        let chain = [of(StageType::NoiseGate, false), nam_at("A/B", false)];
        let on = ChainEdges {
            cab_ir_on: true,
            ..EDGES_OFF
        };
        assert_eq!(neighbours(&chain, 1, on).1, "Cab IR");
        assert_eq!(neighbours(&chain, 1, EDGES_OFF).1, "Output");
    }

    #[test]
    fn the_cab_plays_only_when_the_ir_is_on_and_one_is_chosen() {
        // NU-4, through the fn `stage_unit` uses: all four (ir_bypassed, ir_selected) cases.
        english();
        let chain = [of(StageType::NoiseGate, false), nam_at("A/B", false)];
        let after = |ir_bypassed, ir_selected| {
            let edges = ChainEdges {
                cab_ir_on: cab_plays(ir_bypassed, ir_selected),
                ..EDGES_OFF
            };
            neighbours(&chain, 1, edges).1
        };
        assert_eq!(after(false, true), "Cab IR");
        assert_eq!(after(false, false), "Output");
        assert_eq!(after(true, true), "Output");
        assert_eq!(after(true, false), "Output");
    }

    #[test]
    fn the_neighbours_line_names_stages_by_chain_place() {
        // NU-4 (nam-800x600.png): `After: Noise Gate 1 · Before: Graphic EQ 3`; a bypassed
        // neighbour is followed by ` (Bypassed)`; a NAM neighbour reads `NAM n`.
        english();
        let chain = [
            of(StageType::NoiseGate, false),
            nam_at("A/B", false),
            of(StageType::Eq, false),
        ];
        assert_eq!(
            neighbours_line(&chain, 1, EDGES_OFF),
            "After: Noise Gate 1 · Before: Graphic EQ 3"
        );
        let chain = [
            nam_at("A/B", false),
            nam_at("A/C", false),
            of(StageType::Delay, true),
        ];
        assert_eq!(
            neighbours(&chain, 1, EDGES_OFF),
            ("NAM 1".to_owned(), "Delay 3 (Bypassed)".to_owned())
        );
        let chain = [nam_at("A/B", true), nam_at("A/C", false)];
        assert_eq!(neighbours(&chain, 1, EDGES_OFF).0, "NAM 1 (Bypassed)");
    }

    #[test]
    fn up_and_down_follow_the_cards_rule_in_the_amp_section() {
        // NU-2: off at the Amp section's first / last place; effects do not count.
        let amp = || of(StageType::Preamp, false);
        let fx = || of(StageType::Delay, false);
        let nam = || nam_at("A/B", false);
        assert_eq!(
            move_bounds(&[nam(), amp(), fx()], 0),
            (false, true),
            "first"
        );
        assert_eq!(move_bounds(&[amp(), nam(), fx()], 1), (true, false), "last");
        assert_eq!(move_bounds(&[fx(), nam(), fx()], 1), (false, false), "only");
        assert_eq!(
            move_bounds(&[amp(), nam(), amp()], 1),
            (true, true),
            "middle"
        );
        assert_eq!(move_bounds(&[nam()], 3), (false, false), "out of range");
    }

    #[test]
    fn a_missing_model_says_where_its_file_is_expected() {
        // NU-7: the stored key under the models folder, with `.nam`.
        english();
        assert_eq!(
            missing_line("EVH 5150III Stealth/Red Mesa OS"),
            "EVH 5150III Stealth/Red Mesa OS.nam is not in the models folder."
        );
    }

    #[test]
    fn the_no_stage_block_names_the_stage_a_click_goes_after() {
        // NU-9 (nam-none-800x600.png: `It will go after: Level 7`): the stage before the
        // insert place, counted as the chain counts it; no line on a full or empty chain.
        english();
        let chain = [
            of(StageType::NoiseGate, false),
            of(StageType::Level, false),
            of(StageType::Delay, false),
        ];
        let listed = NamCatalog::Listed;
        assert_eq!(
            goes_after(&chain, 2, false, listed).as_deref(),
            Some("It will go after: Level 2")
        );
        assert_eq!(
            goes_after(&chain, 3, false, listed).as_deref(),
            Some("It will go after: Delay 3")
        );
        assert_eq!(
            goes_after(&chain, 0, false, listed),
            None,
            "nothing before it"
        );
        assert_eq!(goes_after(&[], 0, false, listed), None, "an empty chain");
        assert_eq!(goes_after(&chain, 2, true, listed), None, "chain full");
        // NE-18: with no models there is nothing to click, so no place to name.
        assert_eq!(goes_after(&chain, 2, false, NamCatalog::Empty), None);
        assert_eq!(
            goes_after(&chain, 2, false, NamCatalog::NotScanned).as_deref(),
            Some("It will go after: Level 2"),
            "a folder not read yet is as built"
        );
    }

    #[test]
    fn no_stage_hint_says_why_a_click_would_not_add_one() {
        use ListMode::{Irs, Models};
        english();
        const CLICK: &str = "Click a model on the left to load it.";
        // With models, or a folder not read yet: as built, whatever the list shows.
        for catalog in [NamCatalog::Listed, NamCatalog::NotScanned] {
            for mode in [Models, Irs] {
                assert_eq!(no_stage_hint(false, catalog, mode), CLICK);
                assert_eq!(
                    no_stage_hint(true, catalog, mode),
                    "The chain is full. Remove a stage to add NAM."
                );
                assert_eq!(empty_stage_hint(catalog, mode), CLICK);
            }
        }
    }

    #[test]
    fn with_no_models_the_stage_line_says_to_add_some() {
        use ListMode::{Irs, Models};
        english();
        const SEE_LIST: &str = "Add models to get started: see the list on the left.";
        // The list on the left shows IRs, so the line names the switch instead.
        const SWITCH: &str = "Add models to get started: switch the list to Models.";
        let empty = NamCatalog::Empty;
        // NE-17: the empty stage's first line.
        assert_eq!(empty_stage_hint(empty, Models), SEE_LIST);
        assert_eq!(empty_stage_hint(empty, Irs), SWITCH);
        // NE-18: the no-stage block's second line, winning over the chain-full one.
        for chain_full in [false, true] {
            assert_eq!(no_stage_hint(chain_full, empty, Models), SEE_LIST);
            assert_eq!(no_stage_hint(chain_full, empty, Irs), SWITCH);
        }
    }

    // Rail roles (DS-1 §3), written out so a changed palette or rule fails here.
    const TITLE: iced::Color = iced::Color::from_rgb8(0xec, 0xeb, 0xe8);
    const TEXT: iced::Color = iced::Color::from_rgb8(0xb9, 0xb7, 0xb1);
    const META: iced::Color = iced::Color::from_rgb8(0x8a, 0x88, 0x82);
    const WARNING: iced::Color = iced::Color::from_rgb8(0xe3, 0xc0, 0x4a);

    #[test]
    fn a_switcher_word_is_nam_and_the_chain_position_with_the_chain_s_rule() {
        // SW-2 (Q2: `NAM 3`), SW-3: bypassed wins, then cannot run, then selected.
        english();
        let rate = NamStatus::RateMismatch { model_hz: 44_100 };
        let rail = theme::RAIL;
        for (case, selected, bypassed, status, word, colour, hovered) in [
            (
                "selected",
                true,
                false,
                NamStatus::Ready,
                "NAM 3",
                TITLE,
                TITLE,
            ),
            ("other", false, false, NamStatus::Ready, "NAM 3", META, TEXT),
            (
                "empty",
                false,
                false,
                NamStatus::Empty,
                "NAM 3!",
                WARNING,
                WARNING,
            ),
            (
                "missing, selected",
                true,
                false,
                NamStatus::Missing,
                "NAM 3!",
                WARNING,
                WARNING,
            ),
            ("rate", false, false, rate, "NAM 3!", WARNING, WARNING),
            (
                "bypassed",
                false,
                true,
                NamStatus::Ready,
                "NAM 3",
                META,
                TEXT,
            ),
            (
                "bypassed and empty",
                true,
                true,
                NamStatus::Empty,
                "NAM 3",
                META,
                TEXT,
            ),
        ] {
            let (shown, state) = switcher_word(2, selected, bypassed, status);
            assert_eq!(shown, word, "{case}");
            assert_eq!(state == BlockState::Bypassed, bypassed, "{case}: struck");
            assert_eq!(block_color(state, false, &rail), colour, "{case}");
            assert_eq!(block_color(state, true, &rail), hovered, "{case}: hovered");
        }
    }

    #[test]
    fn a_word_s_hint_names_the_stage_its_model_and_what_is_wrong() {
        // SW-5.
        english();
        let hint = |model, bypassed, status| switcher_hint(2, model, bypassed, status);
        let plexi = Some("Scene Amps/Crunch Plexi");
        assert_eq!(hint(plexi, false, NamStatus::Ready), "NAM 3 · Crunch Plexi");
        assert_eq!(
            hint(None, false, NamStatus::Empty),
            "NAM 3 · No model loaded"
        );
        assert_eq!(
            hint(plexi, true, NamStatus::Ready),
            "NAM 3 · Crunch Plexi · Bypassed"
        );
        assert_eq!(
            hint(None, true, NamStatus::Empty),
            "NAM 3 · No model loaded · Bypassed"
        );
        assert_eq!(
            hint(Some("Pack/Gone"), false, NamStatus::Missing),
            "NAM 3 · Gone · Model not found"
        );
        assert_eq!(
            hint(plexi, false, NamStatus::RateMismatch { model_hz: 44_100 }),
            "NAM 3 · Crunch Plexi · Sample rate mismatch"
        );
    }

    #[test]
    fn plus_nam_s_hint_says_where_the_stage_goes_or_why_it_cannot() {
        // SW-8, §L.
        english();
        assert_eq!(
            add_hint(false, true),
            "Add an empty NAM stage after this one"
        );
        assert_eq!(add_hint(false, false), "Add an empty NAM stage");
        assert_eq!(
            add_hint(true, true),
            "The chain is full. Remove a stage to add NAM."
        );
        assert_eq!(add_hint(true, false), add_hint(true, true));
    }

    #[test]
    fn a_word_fits_its_24_px_line_on_whole_pixels() {
        // SW-2: 3 px above the text, a whole-pixel line (a crisp strike), the bar at the foot.
        assert!((WORD_PAD_TOP - 3.0).abs() < f32::EPSILON);
        assert!((WORD_LINE - WORD_LINE.round()).abs() < f32::EPSILON);
        const { assert!(WORD_PAD_TOP + WORD_LINE + TAB_UNDERLINE <= HEADER_HEIGHT) };
        assert!((WORD_GAP - 14.0).abs() < f32::EPSILON);
        // SW-7: `+ NAM` (padding 3 × 6) fits the first line and its text ends 6 px in: 774 at 800.
        assert!(2.0f32.mul_add(ADD_PADDING[0], TYPE_BODY * LINE_HEIGHT) <= HEADER_HEIGHT);
        assert!((780.0 - ADD_PADDING[1] - 774.0).abs() < f32::EPSILON);
    }

    #[test]
    fn only_bypassed_stages_get_the_tag() {
        english();
        assert_eq!(bypassed_tag(true).as_deref(), Some("BYPASSED"));
        assert_eq!(bypassed_tag(false), None);
    }

    #[test]
    fn the_fix_sentence_fits_the_host_and_open_settings_only_when_it_names_settings() {
        // RM-2's table, word for word; RM-3: no `Open Settings` only for plugin + rate.
        english();
        for (fix, host_owns_rate, sentence, open) in [
            (
                RateFix::Oversampling(2),
                false,
                "To use it: set Oversampling to 2× in Settings.",
                true,
            ),
            (
                RateFix::Oversampling(1),
                true,
                "To use it: set Oversampling to 1× in Settings.",
                true,
            ),
            (
                RateFix::Rate,
                false,
                "To use it: set Sample Rate to 44.1 kHz in Settings (needs a restart).",
                true,
            ),
            (
                RateFix::Rate,
                true,
                "To use it: set your host's sample rate to 44.1 kHz.",
                false,
            ),
            (
                RateFix::Both,
                false,
                "To use it: set Sample Rate to 44.1 kHz (needs a restart) and Oversampling to 1× in Settings.",
                true,
            ),
            (
                RateFix::Both,
                true,
                "To use it: set your host's sample rate to 44.1 kHz, and Oversampling to 1× in Settings.",
                true,
            ),
        ] {
            let case = format!("{fix:?}, plugin {host_owns_rate}");
            assert_eq!(
                fix_sentence(fix, 44_100, host_owns_rate),
                sentence,
                "{case}"
            );
            assert_eq!(names_settings(fix, host_owns_rate), open, "{case}");
        }
    }

    #[test]
    fn the_rates_line_is_one_line_with_the_oversampled_engine_spelt_out() {
        // RM-1 line 2.
        english();
        assert_eq!(
            rates_line(44_100, 48_000, 1),
            "Model: 44.1 kHz · Engine: 48 kHz"
        );
        assert_eq!(
            rates_line(44_100, 48_000, 2),
            "Model: 44.1 kHz · Engine: 96 kHz (48 kHz × 2)"
        );
    }

    #[test]
    fn normalize_shows_off_for_a_model_without_loudness_and_an_empty_stage() {
        assert!(normalize_shown(true, Some(-2.8), Some(true)));
        assert!(!normalize_shown(false, Some(-2.8), Some(true)));
        // nam-states.png: no loudness → unticked; model missing → the stored tick.
        assert!(!normalize_shown(true, None, Some(true)));
        assert!(normalize_shown(true, None, Some(false)));
        // NU-6 / N4: an empty stage draws Normalize off, whatever it stores.
        assert!(!normalize_shown(true, None, None));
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
