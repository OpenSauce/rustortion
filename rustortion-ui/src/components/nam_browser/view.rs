//! The NAM tab: every model in a list on the left, the selected NAM stage on the right.

use std::path::PathBuf;

use iced::widget::text::Wrapping;
use iced::widget::{
    button, checkbox, column, container, row, rule, scrollable, text, text_input, tooltip,
};
use iced::{Alignment, Border, Color, Element, Length, Padding};

use rustortion_core::amp::stages::nam::{NamConfig, normalization_offset_db};
use rustortion_core::nam::{ModelInfo, registry};

use super::NamBrowser;
use super::selection::{PaneState, nam_stage_indices, pane_state};
use super::tree::{ListRow, leaf_label, model_tree, visible_rows};
use crate::app::{tab_button_active, tab_button_inactive};
use crate::components::widgets::common::{
    BORDER_RADIUS_CARD, PADDING_NORMAL, PADDING_SMALL, SPACING_NORMAL, SPACING_TIGHT,
    TEXT_BUTTON_PADDING, TEXT_SIZE_LABEL, TEXT_SIZE_SECTION_TITLE, TEXT_SIZE_SMALL, icon_button,
    labeled_slider, section_container,
};
use crate::messages::{Message, NamTabMessage};
use crate::stages::{NamMessage, StageConfig, StageMessage};
use crate::theme::{self, Palette};
use crate::tr;

/// Extra left padding per folder level in the model list.
const INDENT_PER_LEVEL: f32 = 18.0;
/// Opacity of the `palette.primary` tint behind the loaded model's row.
const LOADED_ROW_ALPHA: f32 = 0.22;
/// Gap between list rows, so neighbouring hover highlights stay apart.
const ROW_SPACING: f32 = 2.0;
/// Opacity of the warning tint behind the rate-mismatch callout.
const CALLOUT_TINT_ALPHA: f32 = 0.12;

pub struct NamViewContext<'a> {
    pub stages: &'a [StageConfig],
    pub device_sample_rate: u32,
    pub oversampling: u32,
    pub models_dir: Option<PathBuf>,
    pub ir_bypassed: bool,
    /// The chain is at `DEFAULT_CHAIN_CAPACITY`.
    pub chain_full: bool,
}

impl NamViewContext<'_> {
    /// Device rate × oversampling: the rate stages are built at.
    const fn engine_sample_rate(&self) -> u32 {
        self.device_sample_rate * self.oversampling
    }
}

impl NamBrowser {
    pub fn view<'a>(&'a self, ctx: &NamViewContext<'a>) -> Element<'a, Message> {
        let pane = pane_state(ctx.stages, self.focus, |k| registry::get(k).is_some());
        row![
            pane_card(self.list_pane(ctx, &pane), 9),
            pane_card(stage_pane(ctx, &pane), 11),
        ]
        .spacing(SPACING_NORMAL)
        .height(Length::Fill)
        .into()
    }

    fn list_pane<'a>(&'a self, ctx: &NamViewContext<'a>, pane: &PaneState) -> Element<'a, Message> {
        let catalog = registry::catalog();
        let dir = ctx.models_dir.as_ref().map(|p| p.display().to_string());

        let input = text_input(tr!(nam_filter_placeholder), &self.filter)
            .on_input(|f| Message::Nam(NamTabMessage::FilterChanged(f)))
            .style(theme::text_input)
            // A no-op resend: without `on_submit` the field lets Enter through to the hotkeys.
            .on_submit(Message::Nam(NamTabMessage::FilterChanged(
                self.filter.clone(),
            )));
        // Clearing must not need the keyboard, which some plugin hosts swallow.
        let clear = (!self.filter.is_empty()).then(|| {
            icon_button(
                "×",
                Some(Message::Nam(NamTabMessage::FilterChanged(String::new()))),
                theme::remove_button,
            )
        });
        // Always a row, so the input keeps its focus when the button appears.
        let filter = row![input, clear]
            .spacing(SPACING_TIGHT)
            .align_y(Alignment::Center);

        let list = if catalog.is_empty() {
            empty_folder_hint(dir.as_deref())
        } else {
            let loaded = loaded_key(pane);
            // A click would add a NAM stage, and there is no room for one.
            let models_clickable = !(ctx.chain_full && *pane == PaneState::NoStage);
            let rows = visible_rows(
                &model_tree(&catalog),
                &self.filter,
                &self.open_folders,
                loaded,
            )
            .into_iter()
            .map(|r| list_row(r, loaded, ctx.engine_sample_rate(), models_clickable));
            scrollable(column(rows).spacing(ROW_SPACING).width(Length::Fill))
                .direction(theme::scrollbar(SPACING_TIGHT))
                .style(theme::scrollable)
                .height(Length::Fill)
                .into()
        };

        column![
            filter,
            list,
            rule::horizontal(1).style(theme::rule),
            list_footer(dir.as_deref(), catalog.len()),
        ]
        .spacing(SPACING_NORMAL)
        .height(Length::Fill)
        .into()
    }
}

/// One of the two side-by-side cards: `portion` of the row wide, full height.
fn pane_card(content: Element<'_, Message>, portion: u16) -> Element<'_, Message> {
    container(section_container(content))
        .width(Length::FillPortion(portion))
        .height(Length::Fill)
        .into()
}

/// The model the selected NAM stage names, whether or not it is registered.
fn loaded_key(pane: &PaneState) -> Option<&str> {
    match pane {
        PaneState::Loaded { key, .. } | PaneState::Missing { key, .. } => Some(key),
        PaneState::NoStage | PaneState::Empty { .. } => None,
    }
}

// --- Left pane ---

fn empty_folder_hint<'a>(dir: Option<&str>) -> Element<'a, Message> {
    container(
        column![
            text(tr!(nam_empty_folder_hint)),
            text(dir.unwrap_or("—").to_owned()).wrapping(Wrapping::WordOrGlyph),
        ]
        .spacing(SPACING_TIGHT),
    )
    .height(Length::Fill)
    .into()
}

fn list_footer<'a>(dir: Option<&str>, count: usize) -> Element<'a, Message> {
    let summary = format!("{} · {count} {}", dir.unwrap_or("—"), tr!(nam_models_count));
    // With no directory there is nothing to open, so the button renders disabled.
    let open_folder = button(text(tr!(nam_open_folder)))
        .padding(TEXT_BUTTON_PADDING)
        .style(theme::text_button)
        .on_press_maybe(
            dir.is_some()
                .then_some(Message::Nam(NamTabMessage::OpenFolder)),
        );
    // The summary gets its own line: beside the buttons a long path wraps glyph by glyph.
    column![
        text(summary)
            .size(TEXT_SIZE_SMALL)
            .style(theme::text_meta)
            .wrapping(Wrapping::WordOrGlyph)
            .width(Length::Fill),
        row![
            open_folder,
            button(text(tr!(nam_rescan_models)))
                .padding(TEXT_BUTTON_PADDING)
                .style(theme::text_button)
                .on_press(Message::Nam(NamTabMessage::Rescan)),
        ]
        .spacing(SPACING_TIGHT),
    ]
    .spacing(SPACING_TIGHT)
    .into()
}

fn list_row<'a>(
    row_data: ListRow,
    loaded: Option<&str>,
    engine_rate: u32,
    models_clickable: bool,
) -> Element<'a, Message> {
    match row_data {
        ListRow::Folder {
            depth,
            label,
            path,
            open,
        } => folder_row(depth, label, path, open),
        ListRow::Model {
            depth,
            label,
            key,
            folder,
            rate_hz,
        } => {
            let is_loaded = loaded == Some(key.as_str());
            let on_press =
                models_clickable.then_some(Message::Nam(NamTabMessage::ModelClicked(key)));
            model_row(
                depth,
                label,
                folder,
                rate_hz,
                engine_rate,
                is_loaded,
                on_press,
            )
        }
    }
}

fn folder_row<'a>(depth: usize, label: String, path: String, open: bool) -> Element<'a, Message> {
    let caret = if open { "\u{25BE}" } else { "\u{25B8}" };
    list_button(
        row![
            text(caret),
            text(label)
                .wrapping(Wrapping::WordOrGlyph)
                .width(Length::Fill),
        ]
        .spacing(SPACING_TIGHT),
        depth,
        false,
    )
    .on_press(Message::Nam(NamTabMessage::FolderToggled(path)))
    .into()
}

fn model_row<'a>(
    depth: usize,
    label: String,
    folder: Option<String>,
    rate_hz: u32,
    engine_rate: u32,
    is_loaded: bool,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    // The engine passes a model at another rate through dry, so say so before the click.
    let rate_mismatch = rate_hz.abs_diff(engine_rate) > 1;

    let mut name = column![];
    if let Some(folder) = folder {
        name = name.push(
            text(folder)
                .size(TEXT_SIZE_SMALL)
                .style(theme::text_meta)
                .wrapping(Wrapping::WordOrGlyph),
        );
    }
    name = name.push(
        text(label)
            .wrapping(Wrapping::WordOrGlyph)
            .style(move |t| text::Style {
                color: rate_mismatch.then(|| Palette::of(t).meta),
            }),
    );

    let mut content = row![name.width(Length::Fill)]
        .spacing(SPACING_NORMAL)
        .align_y(Alignment::Center);
    if rate_mismatch {
        content = content.push(tooltip(
            text(format_khz(rate_hz)).style(theme::text_warning),
            container(text(tr!(nam_rate_mismatch_tooltip)).size(TEXT_SIZE_SMALL))
                .padding(PADDING_SMALL)
                .style(theme::panel),
            tooltip::Position::Left,
        ));
    }

    list_button(content, depth, is_loaded)
        .on_press_maybe(on_press)
        .into()
}

/// A flat, full-width list row, indented by folder depth.
fn list_button<'a>(
    content: impl Into<Element<'a, Message>>,
    depth: usize,
    is_loaded: bool,
) -> button::Button<'a, Message> {
    let indent = depth as f32 * INDENT_PER_LEVEL;
    button(content)
        .width(Length::Fill)
        .padding(Padding::from([PADDING_SMALL, PADDING_NORMAL]).left(PADDING_NORMAL + indent))
        .style(move |theme: &iced::Theme, status| {
            let style = menu_row_style(theme, status);
            if is_loaded {
                style.with_background(Color {
                    a: LOADED_ROW_ALPHA,
                    ..theme.palette().primary
                })
            } else {
                style
            }
        })
}

/// Flat and transparent at rest, so a column of rows reads as one list rather than
/// a stack of buttons. Disabled is a model row that cannot load because the chain is full.
fn menu_row_style(theme: &iced::Theme, status: button::Status) -> button::Style {
    let palette = theme.extended_palette();
    let base = button::Style {
        text_color: palette.background.base.text,
        border: Border::default().rounded(BORDER_RADIUS_CARD),
        ..button::Style::default()
    };
    match status {
        button::Status::Active | button::Status::Disabled => {
            base.with_background(Color::TRANSPARENT)
        }
        button::Status::Hovered => base.with_background(palette.background.strong.color),
        button::Status::Pressed => base.with_background(palette.primary.weak.color),
    }
}

/// `44100` → "44.1 kHz", `48000` → "48 kHz". Integer maths, so nothing rounds.
fn format_khz(rate_hz: u32) -> String {
    let (whole, frac) = (rate_hz / 1000, rate_hz % 1000);
    if frac == 0 {
        format!("{whole} kHz")
    } else {
        let frac = format!("{frac:03}");
        format!("{whole}.{} kHz", frac.trim_end_matches('0'))
    }
}

// --- Right pane ---

fn stage_pane<'a>(ctx: &NamViewContext<'a>, pane: &PaneState) -> Element<'a, Message> {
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
    let title = key.map_or_else(
        || tr!(nam_no_model_loaded).to_owned(),
        |k| leaf_label(k).to_owned(),
    );
    // Extracted once at load, so this is cheap per frame.
    let info = key.and_then(registry::info);
    let native_rate = match pane {
        PaneState::Loaded { key, .. } => {
            registry::get(key).map(|model| model.expected_sample_rate() as u32)
        }
        _ => None,
    };

    let mut content = column![].spacing(SPACING_NORMAL).width(Length::Fill);
    if let Some(switcher) = stage_switcher(ctx.stages, idx) {
        content = content.push(switcher);
    }
    content = content.push(stage_header(idx, title, stage.bypassed()));
    if matches!(pane, PaneState::Missing { .. }) {
        content = content.push(text(tr!(nam_model_not_found)).style(theme::text_warning));
    }
    if let Some(native) = native_rate
        && native.abs_diff(ctx.engine_sample_rate()) > 1
    {
        content = content.push(rate_mismatch_callout(
            native,
            ctx.device_sample_rate,
            ctx.oversampling,
        ));
    }
    content = content
        .push(rule::horizontal(1).style(theme::rule))
        .push(cab_line(info.as_deref(), ctx.ir_bypassed))
        .push(rule::horizontal(1).style(theme::rule))
        .push(gain_sliders(idx, cfg))
        .push(normalize_row(
            idx,
            cfg.normalize,
            normalization_offset_db(info.as_ref().and_then(|info| info.loudness_dbfs)),
            native_rate.is_some(),
        ));
    if let Some(native) = native_rate {
        content = content
            .push(rule::horizontal(1).style(theme::rule))
            .push(detail_rows(info.as_deref(), native));
    }

    scrollable(content)
        .direction(theme::scrollbar(SPACING_TIGHT))
        .style(theme::scrollable)
        .height(Length::Fill)
        .into()
}

/// The engine passes a mismatched model through dry (no resampling): say so loudly,
/// with both rates and the setting that would make it run.
fn rate_mismatch_callout<'a>(
    native: u32,
    device_rate: u32,
    oversampling: u32,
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
    let line = |label: &str, value: String| text(format!("{label}: {value}")).size(TEXT_SIZE_SMALL);
    container(
        column![
            text(tr!(nam_rate_mismatch_title))
                .size(TEXT_SIZE_LABEL)
                .style(theme::text_warning),
            line(tr!(nam_rate_model), format_khz(native)),
            line(tr!(nam_rate_engine), engine),
            text(tr!(nam_rate_mismatch_explain))
                .size(TEXT_SIZE_SMALL)
                .style(theme::text_meta),
            text(rate_fix(native, device_rate, oversampling)).size(TEXT_SIZE_SMALL),
        ]
        .spacing(SPACING_TIGHT),
    )
    .width(Length::Fill)
    .padding(PADDING_NORMAL)
    .style(|t| {
        let warning = Palette::of(t).warning;
        container::Style::default()
            .background(Color {
                a: CALLOUT_TINT_ALPHA,
                ..warning
            })
            .border(Border::default().rounded(BORDER_RADIUS_CARD))
    })
    .into()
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

fn no_stage_message<'a>(chain_full: bool) -> Element<'a, Message> {
    let hint = if chain_full {
        tr!(nam_chain_full)
    } else {
        tr!(nam_click_to_load)
    };
    container(
        column![
            text(tr!(nam_no_model_loaded)).size(TEXT_SIZE_SECTION_TITLE),
            text(hint)
                .style(theme::text_meta)
                .align_x(Alignment::Center),
        ]
        .spacing(SPACING_TIGHT)
        .align_x(Alignment::Center),
    )
    .center(Length::Fill)
    .into()
}

/// One button per NAM stage, or nothing when there is only one to pick.
fn stage_switcher<'a>(stages: &[StageConfig], selected: usize) -> Option<Element<'a, Message>> {
    let indices = nam_stage_indices(stages);
    if indices.len() <= 1 {
        return None;
    }
    let buttons = indices.into_iter().map(|idx| {
        let model = match stages.get(idx) {
            Some(StageConfig::Nam(cfg)) => cfg.model_name.as_deref().map(leaf_label),
            _ => None,
        }
        .unwrap_or_else(|| tr!(nam_no_model_loaded));
        button(
            text(format!("{} {} · {model}", tr!(stage_nam), idx + 1))
                .wrapping(Wrapping::WordOrGlyph),
        )
        .width(Length::Fill)
        .padding([PADDING_SMALL, PADDING_NORMAL])
        .style(if idx == selected {
            tab_button_active
        } else {
            tab_button_inactive
        })
        .on_press(Message::Nam(NamTabMessage::StageFocused(idx)))
        .into()
    });
    Some(row(buttons).spacing(SPACING_TIGHT).into())
}

fn stage_header<'a>(idx: usize, title: String, bypassed: bool) -> Element<'a, Message> {
    let bypass = tooltip(
        icon_button(
            "⏻",
            Some(Message::ToggleStageBypass(idx)),
            if bypassed {
                theme::bypass_off_button
            } else {
                theme::bypass_on_button
            },
        ),
        tr!(stage_bypass_tooltip),
        tooltip::Position::Bottom,
    );
    // The pane title on a band, as a stage header is (H-1, H-10).
    container(
        row![
            bypass,
            text(title)
                .size(theme::TYPE_HEAD)
                .font(crate::font::HEAD_FONT)
                .style(theme::text_title)
                .wrapping(Wrapping::WordOrGlyph)
                .width(Length::Fill),
            icon_button("×", Some(Message::RemoveStage(idx)), theme::remove_button),
        ]
        .spacing(SPACING_NORMAL)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(theme::HEADER_HEIGHT)
    .align_y(Alignment::Center)
    .style(theme::band)
    .into()
}

/// The model's cab set against the live IR state, with the one button that toggles the IR.
fn cab_line<'a>(info: Option<&ModelInfo>, ir_bypassed: bool) -> Element<'a, Message> {
    // `gear_type` is never displayed — only the conclusion drawn from it, the
    // live IR state, and a toggle. Always shown: the pairing is what matters, so
    // hiding it when the model says nothing just leaves the IR state a mystery.
    // Warning colour marks the two mismatched combinations; the rest stay quiet.
    let (cab_text, needs_attention) = match info.map(|info| (info.includes_cab, info.cab_from_name))
    {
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
    };

    row![
        text(cab_text)
            .style(if needs_attention {
                theme::text_warning
            } else {
                theme::text_meta
            })
            .width(Length::Fill),
        // The IR bypass is never changed automatically; this button is the only
        // NAM control that touches it, so the write is always a real user
        // gesture — which is what a plugin host records as automation.
        button(text(if ir_bypassed {
            tr!(nam_enable_ir)
        } else {
            tr!(nam_bypass_ir)
        }))
        .padding(TEXT_BUTTON_PADDING)
        .style(theme::text_button)
        .on_press(Message::IrBypassed(!ir_bypassed)),
    ]
    .spacing(SPACING_NORMAL)
    .align_y(Alignment::Center)
    .into()
}

fn gain_sliders<'a>(idx: usize, cfg: &NamConfig) -> Element<'a, Message> {
    let nam = move |msg| Message::Stage(idx, StageMessage::Nam(msg));
    column![
        labeled_slider(
            tr!(nam_input_gain),
            -24.0..=24.0,
            cfg.input_gain_db,
            move |v| nam(NamMessage::InputGainChanged(v)),
            |v| format!("{v:+.1} dB"),
            0.1,
        ),
        labeled_slider(
            tr!(nam_output_gain),
            -24.0..=24.0,
            cfg.output_gain_db,
            move |v| nam(NamMessage::OutputGainChanged(v)),
            |v| format!("{v:+.1} dB"),
            0.1,
        ),
        labeled_slider(
            tr!(nam_mix),
            0.0..=1.0,
            cfg.mix,
            move |v| nam(NamMessage::MixChanged(v)),
            |v| format!("{:.0}%", v * 100.0),
            0.01,
        ),
    ]
    .spacing(SPACING_TIGHT)
    .into()
}

/// The Normalize toggle; disabled when the model records no loudness to act on.
fn normalize_row<'a>(
    idx: usize,
    normalize: bool,
    offset_db: Option<f32>,
    model_loaded: bool,
) -> Element<'a, Message> {
    let mut toggle = checkbox(normalize)
        .label(tr!(nam_normalize))
        .style(theme::checkbox);
    if offset_db.is_some() {
        toggle = toggle.on_toggle(move |on| {
            Message::Stage(idx, StageMessage::Nam(NamMessage::NormalizeToggled(on)))
        });
    }
    let mut content = row![toggle]
        .spacing(SPACING_NORMAL)
        .align_y(Alignment::Center);
    if let Some(note) = normalize_note(normalize, offset_db, model_loaded) {
        content = content.push(text(note).size(TEXT_SIZE_SMALL).style(theme::text_meta));
    }
    content.into()
}

/// The applied offset when normalizing, or why the toggle is inert.
fn normalize_note(normalize: bool, offset_db: Option<f32>, model_loaded: bool) -> Option<String> {
    match offset_db {
        Some(offset) if normalize => Some(format!("{offset:+.1} dB")),
        Some(_) => None,
        None => model_loaded.then(|| tr!(nam_normalize_unavailable).to_owned()),
    }
}

/// What the file says about itself. A field it lacks gets no row.
fn detail_rows<'a>(info: Option<&ModelInfo>, native_rate: u32) -> Element<'a, Message> {
    let mut rows: Vec<(&str, String)> = Vec::new();
    if let Some(info) = info {
        if let Some(gear) = &info.gear {
            rows.push((tr!(nam_gear), gear.clone()));
        }
        if let Some(tone) = &info.tone_type {
            rows.push((tr!(nam_tone_type), tone.clone()));
        }
        if let Some(by) = &info.modeled_by {
            rows.push((tr!(nam_modeled_by), by.clone()));
        }
        if let Some(dbfs) = info.loudness_dbfs {
            rows.push((tr!(nam_loudness), format!("{dbfs:.1} dBFS")));
        }
    }
    rows.push((tr!(nam_native_rate), format!("{native_rate} Hz")));

    column(rows.into_iter().map(|(label, value)| {
        row![
            text(label)
                .size(TEXT_SIZE_SMALL)
                .style(theme::text_label)
                .width(Length::FillPortion(3)),
            text(value)
                .size(TEXT_SIZE_SMALL)
                .wrapping(Wrapping::WordOrGlyph)
                .width(Length::FillPortion(7)),
        ]
        .spacing(SPACING_NORMAL)
        .into()
    }))
    .spacing(ROW_SPACING)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn rates_are_shown_in_khz_without_trailing_zeros() {
        assert_eq!(format_khz(44_100), "44.1 kHz");
        assert_eq!(format_khz(48_000), "48 kHz");
        assert_eq!(format_khz(96_000), "96 kHz");
        assert_eq!(format_khz(88_200), "88.2 kHz");
    }
}
