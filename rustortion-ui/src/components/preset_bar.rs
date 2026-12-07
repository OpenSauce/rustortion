//! The preset bar (RL-3 §TB): ‹ list › · the save words · ↩ ↪, with Save As, the overwrite
//! and the delete prompts drawn in place of the words. The shell's tail follows it.

use std::fmt;

use iced::time::{Duration, Instant};
use iced::widget::text::Wrapping;
use iced::widget::{Id, Space, button, container, operation, row, stack, text, text_input};
use iced::{Alignment, Color, Element, Length, Padding, Task, Theme};

use crate::components::status_slot::HintKey;
use crate::components::widgets::common::{
    TEXT_BUTTON_PADDING, hint, styled_pick_list, target_button,
};
use crate::font::{EMBEDDED_FONT, HEAD_FONT};
use crate::history;
use crate::i18n::fill;
use crate::messages::{Message, PresetGuiMessage, PresetMessage};
use crate::theme::{
    self, FIELD_HEIGHT, GLYPH_SIZE, Palette, RADIUS, SPACE_M, SPACE_S, SPACE_XS, SPACE_XXS,
    TARGET_CELL, TYPE_BODY, TYPE_META,
};
use crate::tr;
use rustortion_core::preset::PresetRef;

/// TB-3: 180 px.
pub const PRESET_LIST_WIDTH: f32 = 180.0;
/// TB-14 / F-4: the Save As field, fixed at every width.
const NAME_FIELD_WIDTH: f32 = 200.0;
/// The name field, focused when Save As... opens it (IX-4).
pub const NAME_FIELD_ID: &str = "preset-name";
/// TB-15: the question is one line, cut at this width.
const QUESTION_MAX: f32 = 240.0;
/// Gaps after `›` (TB-2, TB-14, TB-15): to the words' boxes, the tag, the field, the question.
const WORDS_LEAD: f32 = SPACE_XS;
const TAG_LEAD: f32 = 8.0;
const FIELD_LEAD: f32 = SPACE_M;
const PROMPT_LEAD: f32 = 16.0;
/// Between `Revert`'s box and `↩` (TB-2).
const HISTORY_LEAD: f32 = SPACE_S;
/// How far below the cell's centre `↩ ↪` sit, onto the words' baseline.
const HISTORY_GLYPH_DROP: f32 = 1.0;
/// The pick list's vertical padding, so a 13 px line makes a 22 px field.
const FIELD_PAD_Y: f32 = (FIELD_HEIGHT - TYPE_BODY * 1.3) / 2.0;
/// The chevrons the app already draws (TB-4), and the history glyphs (F-17).
const PREV_GLYPH: &str = "\u{2039}";
const NEXT_GLYPH: &str = "\u{203a}";
const UNDO_GLYPH: &str = "\u{21a9}";
const REDO_GLYPH: &str = "\u{21aa}";
/// The glyphs' hint keys; the app re-words a hint still up after an undo or redo.
pub const UNDO_HINT: &str = "undo";
pub const REDO_HINT: &str = "redo";
/// The pick list's handle (`styled_pick_list`).
const HANDLE_GLYPH: &str = "\u{2304}";
/// TB-8: the edited mark after the name; only the `*` takes a colour.
const EDITED_MARK: &str = " *";
/// F-6a: the mark is cut here, before the handle's glyph.
const MARK_CUT: f32 = PRESET_LIST_WIDTH - SPACE_M - GLYPH_SIZE;
const RECORD_MARK: &str = "\u{25cf}";
const STOP_MARK: &str = "\u{25a0}";
/// The widest elapsed time the Record button makes room for (TB-16).
const WIDEST_TIME: &str = "0:00:00";

/// A question asked in place of the words (TB-15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompt {
    /// Save over this name.
    Overwrite(String),
    /// Delete this preset.
    Delete(String),
}

/// States the shared preset folder adds (PS-SHARE).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShareLooks {
    /// A save, update or delete is on its way to disk (TB-5a).
    pub busy: bool,
    /// The selected preset's file was deleted elsewhere (TB-15a).
    pub gone: bool,
}

/// A pick-list entry: shows the name, carries the reference (m5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetItem {
    pub preset_ref: PresetRef,
}

impl PresetItem {
    pub const fn new(preset_ref: PresetRef) -> Self {
        Self { preset_ref }
    }
}

impl fmt::Display for PresetItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.preset_ref.name)
    }
}

/// The steps `↩` and `↪` would take (UN-1, UN-6); `None` disables the glyph.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepNames {
    pub undo: Option<String>,
    pub redo: Option<String>,
}

/// What the bar draws, from the handler's state.
#[derive(Debug, Clone, Default)]
pub struct BarModel {
    /// In display order (TB-13).
    pub presets: Vec<PresetRef>,
    pub selected: Option<PresetRef>,
    /// The neighbours `‹` and `›` select; `None` disables them (TB-4).
    pub prev: Option<PresetRef>,
    pub next: Option<PresetRef>,
    /// Picks send `Pick(ref)` (shared library, m5); otherwise `Select(name)`, as before.
    pub by_ref: bool,
    /// Without storage the three save words are absent (TB-20, row A6).
    pub manages_presets: bool,
    pub looks: ShareLooks,
    /// The rig differs from the selected preset as loaded or last saved (TB-8, UN-7).
    pub edited: bool,
    /// The history's next steps, passed in by the app (RL-3d2).
    pub steps: StepNames,
}

impl BarModel {
    /// `Update` writes the selected preset while edited; a vanished one is written again
    /// whether or not (TB-5, TB-15a).
    const fn can_update(&self) -> bool {
        let l = self.looks;
        self.manages_presets && self.selected.is_some() && !l.busy && (l.gone || self.edited)
    }

    /// `Revert` acts while the selected preset is edited, in both hosts (TB-5, TB-20).
    const fn can_revert(&self) -> bool {
        self.selected.is_some() && self.edited
    }

    const fn can_delete(&self) -> bool {
        let l = self.looks;
        self.manages_presets && self.selected.is_some() && !l.busy && !l.gone
    }

    /// Why `Update` is off, for its hint (TB-5).
    fn update_hint(&self) -> Option<&'static str> {
        let l = self.looks;
        (self.selected.is_some() && !l.gone && !l.busy && !self.edited)
            .then(|| tr!(hint_nothing_to_save))
    }

    fn delete_hint(&self) -> Option<&'static str> {
        self.looks.gone.then(|| tr!(hint_gone_no_delete))
    }

    /// What `↩` sends: nothing with no step to take (UN-1).
    fn undo_message(&self) -> Option<Message> {
        self.steps.undo.as_ref().map(|_| Message::Undo)
    }

    fn redo_message(&self) -> Option<Message> {
        self.steps.redo.as_ref().map(|_| Message::Redo)
    }
}

/// A word button; when it is off it still says why in the status slot (TB-5, F-8).
fn word(
    label: &'static str,
    message: Option<Message>,
    style: fn(&Theme, button::Status) -> button::Style,
    off_hint: Option<(&'static str, &'static str)>,
) -> Element<'static, Message> {
    let enabled = message.is_some();
    let word = button(text(label).wrapping(Wrapping::None))
        .padding(TEXT_BUTTON_PADDING)
        .style(style)
        .on_press_maybe(message);
    match off_hint {
        Some((key, label)) if !enabled => hint(word, HintKey::Named(key), label),
        _ => word.into(),
    }
}

fn gap(width: f32) -> Element<'static, Message> {
    Space::new().width(width).into()
}

/// The 11 px capital `DELETED` tag after `›`, in the warning colour (TB-15a).
fn tag(label: &str) -> Element<'static, Message> {
    row![
        gap(TAG_LEAD),
        text(label.to_uppercase())
            .size(TYPE_META)
            .wrapping(Wrapping::None)
            .style(theme::text_warning),
    ]
    .align_y(Alignment::Center)
    .into()
}

/// An upper bound on `s`'s width in 13 px Inter (the bar's words): per-character widths a
/// little over Inter's, so a question fitted with it is never cut. CJK takes a full 13 px em.
pub fn estimated_width(s: &str) -> f32 {
    let sum: f32 = s
        .chars()
        .map(|c| match c {
            'i' | 'j' | 'l' | 'I' | '.' | ',' | '\'' | '!' | ':' | ';' | '|' | ' ' => 3.5,
            'f' | 't' | 'r' | '(' | ')' | '-' => 5.0,
            'm' | 'w' => 11.5,
            'M' | 'W' | '@' | '%' => 12.5,
            'A'..='Z' => 9.0,
            '0'..='9' => 8.0,
            '\u{2026}' => 10.0,
            c if c.is_ascii() => 7.5,
            _ => 13.5,
        })
        .sum();
    // A margin for kerning and side bearings the table does not model.
    sum.mul_add(1.03, 2.0)
}

/// `make(name)`, with the name cut behind `…` until the whole question fits [`QUESTION_MAX`],
/// so its closing `'?` always shows (TB-15).
pub fn fit_question(make: impl Fn(&str) -> String, name: &str) -> String {
    let whole = make(name);
    if estimated_width(&whole) <= QUESTION_MAX {
        return whole;
    }
    let ends: Vec<usize> = name.char_indices().map(|(i, _)| i).collect();
    ends.iter()
        .rev()
        .map(|&end| make(&format!("{}\u{2026}", name[..end].trim_end())))
        .find(|q| estimated_width(q) <= QUESTION_MAX)
        .unwrap_or_else(|| make("\u{2026}"))
}

/// The pick list while a prompt is up: the same box, disabled colours, no hover, no menu
/// (TB-17, F-5: `pick_list` has no disabled state). The edited ` *` is disabled too (TB-8).
pub fn locked_list(value: Option<&str>, edited: bool) -> Element<'static, Message> {
    let shown = value.map_or_else(|| tr!(select_preset).to_owned(), str::to_owned);
    let font = if value.is_some() {
        HEAD_FONT
    } else {
        EMBEDDED_FONT
    };
    let mark = (edited && value.is_some()).then(|| {
        text(EDITED_MARK)
            .size(TYPE_BODY)
            .font(HEAD_FONT)
            .wrapping(Wrapping::None)
            .style(theme::text_disabled)
    });
    container(
        row![
            text(shown)
                .size(TYPE_BODY)
                .font(font)
                .wrapping(Wrapping::None)
                .style(theme::text_disabled),
        ]
        .push(mark)
        .push(Space::new().width(Length::Fill))
        .push(
            text(HANDLE_GLYPH)
                .size(GLYPH_SIZE)
                .font(EMBEDDED_FONT)
                .style(theme::text_disabled),
        )
        .align_y(Alignment::Center),
    )
    .width(PRESET_LIST_WIDTH)
    .height(FIELD_HEIGHT)
    .padding([FIELD_PAD_Y, SPACE_M])
    .align_y(Alignment::Center)
    .clip(true)
    .style(|t: &Theme| {
        container::Style::default()
            .background(Palette::of(t).field)
            .border(iced::Border::default().rounded(RADIUS))
    })
    .into()
}

/// The accent ` *` laid over the stock list (F-6a). The list still draws the name; a transparent
/// copy laid out with the list's font, size and padding puts the mark right after it. Text takes
/// no pointer events, so hover, clicks and the menu stay the list's.
fn edited_mark(name: String) -> Element<'static, Message> {
    let hidden = text(name)
        .size(TYPE_BODY)
        .font(HEAD_FONT)
        .wrapping(Wrapping::None)
        .color(Color::TRANSPARENT);
    let mark = text(EDITED_MARK)
        .size(TYPE_BODY)
        .font(HEAD_FONT)
        .wrapping(Wrapping::None)
        .style(|t: &Theme| text::Style {
            color: Some(Palette::of(t).accent),
        });
    container(row![hidden, mark])
        .width(MARK_CUT)
        .height(FIELD_HEIGHT)
        .padding(Padding {
            top: FIELD_PAD_Y,
            right: 0.0,
            bottom: FIELD_PAD_Y,
            left: SPACE_M,
        })
        .align_y(Alignment::Center)
        .clip(true)
        .into()
}

#[derive(Debug, Default)]
pub struct PresetBar {
    preset_name_input: String,
    show_save_input: bool,
    prompt: Option<Prompt>,
}

impl PresetBar {
    pub const fn new() -> Self {
        Self {
            preset_name_input: String::new(),
            show_save_input: false,
            prompt: None,
        }
    }

    pub fn handle(&mut self, message: PresetGuiMessage) -> Task<Message> {
        match message {
            PresetGuiMessage::ShowSave => {
                self.show_save_input(true);
                return operation::focus(Id::new(NAME_FIELD_ID));
            }
            PresetGuiMessage::CancelSave => {
                self.show_save_input(false);
            }
            PresetGuiMessage::NameChanged(name) => {
                self.set_new_preset_name(name);
            }
            PresetGuiMessage::AskDelete(name) => {
                if self.prompt.is_none() && !self.show_save_input {
                    self.prompt = Some(Prompt::Delete(name));
                }
            }
            PresetGuiMessage::ConfirmOverwrite => {
                return match self.prompt.take() {
                    Some(Prompt::Overwrite(name)) => {
                        Task::done(PresetMessage::SaveConfirmed(name).into())
                    }
                    Some(Prompt::Delete(name)) => Task::done(PresetMessage::Delete(name).into()),
                    None => Task::none(),
                };
            }
            // TB-15: after Overwrite's No the name field is back, focused, with the typed name.
            PresetGuiMessage::PromptNo => {
                let overwrite = matches!(self.prompt.take(), Some(Prompt::Overwrite(_)));
                if overwrite && self.show_save_input {
                    return operation::focus(Id::new(NAME_FIELD_ID));
                }
            }
        }

        Task::none()
    }

    pub fn set_new_preset_name(&mut self, name: String) {
        self.preset_name_input = name;
    }

    /// The name typed in the Save As field.
    pub fn new_preset_name(&self) -> &str {
        &self.preset_name_input
    }

    /// Open Save As on `name`, focused and selected so typing replaces it (TB-12).
    pub fn open_save_with(&mut self, name: String) -> Task<Message> {
        self.show_save_input(true);
        self.preset_name_input = name;
        let id = Id::new(NAME_FIELD_ID);
        operation::focus(id.clone()).chain(operation::select_all(id))
    }

    pub fn show_save_input(&mut self, show: bool) {
        self.show_save_input = show;
        if !show {
            self.preset_name_input.clear();
            self.prompt = None;
        }
    }

    pub fn show_overwrite_confirmation(&mut self, preset_name: String) {
        self.prompt = Some(Prompt::Overwrite(preset_name));
    }

    /// The question up now, if any.
    pub const fn prompt(&self) -> Option<&Prompt> {
        self.prompt.as_ref()
    }

    /// Is a prompt (overwrite or delete) up? Selection is locked while it is (TB-17).
    pub const fn has_prompt(&self) -> bool {
        self.prompt.is_some()
    }

    /// Is the Save As name field open (a prompt may be over it)?
    pub const fn is_save_input_visible(&self) -> bool {
        self.show_save_input
    }

    /// What Save, and Enter in the name field, send.
    fn save_message(&self) -> Message {
        PresetMessage::Save(self.preset_name_input.clone()).into()
    }

    pub fn hide_overwrite_confirmation(&mut self) {
        self.prompt = None;
    }

    /// The bar's left group: ‹ list ›, then the words, the name field or a prompt (TB-2).
    pub fn view(&self, model: BarModel) -> Element<'static, Message> {
        let locked = self.prompt.is_some();
        let by_ref = model.by_ref;
        let pick = move |preset_ref: PresetRef| -> Message {
            if by_ref {
                PresetMessage::Pick(preset_ref).into()
            } else {
                PresetMessage::Select(preset_ref.name).into()
            }
        };
        let select = |target: Option<PresetRef>| target.filter(|_| !locked).map(pick);
        let prev = hint(
            target_button(PREV_GLYPH, select(model.prev.clone()), theme::icon_button),
            HintKey::Named("prev_preset"),
            tr!(prev_preset),
        );
        let next = hint(
            target_button(NEXT_GLYPH, select(model.next.clone()), theme::icon_button),
            HintKey::Named("next_preset"),
            tr!(next_preset),
        );

        let selected_name = model.selected.as_ref().map(|r| r.name.as_str());
        let list: Element<'static, Message> = if locked {
            locked_list(selected_name, model.edited)
        } else {
            let items: Vec<PresetItem> =
                model.presets.iter().cloned().map(PresetItem::new).collect();
            let selected = model.selected.clone().map(PresetItem::new);
            let list = styled_pick_list(items, selected, move |item: PresetItem| {
                pick(item.preset_ref)
            })
            .placeholder(tr!(select_preset))
            .font(HEAD_FONT)
            .width(PRESET_LIST_WIDTH);
            match selected_name.filter(|_| model.edited) {
                Some(name) => stack![list, edited_mark(name.to_owned())].into(),
                None => list.into(),
            }
        };

        let mid = match &self.prompt {
            Some(prompt) => Self::view_prompt(prompt),
            None if self.show_save_input => self.view_save_field(),
            None => Self::view_words(&model),
        };

        row![prev, gap(SPACE_XXS), list, gap(SPACE_XXS), next, mid]
            .align_y(Alignment::Center)
            .into()
    }

    /// At rest: [tag] · Save As... Update Delete Revert · ↩ ↪ (TB-2, TB-5; A6 without storage).
    fn view_words(model: &BarModel) -> Element<'static, Message> {
        let looks = model.looks;
        let mut out = row![].align_y(Alignment::Center);
        if looks.gone {
            out = out.push(tag(tr!(preset_gone)));
        }

        let mut words = row![].spacing(SPACE_XS).align_y(Alignment::Center);
        if model.manages_presets {
            let save_as =
                (!looks.busy).then(|| PresetMessage::Gui(PresetGuiMessage::ShowSave).into());
            let update = model.can_update().then(|| PresetMessage::Update.into());
            let delete = model
                .selected
                .clone()
                .filter(|_| model.can_delete())
                .map(|r| PresetMessage::Gui(PresetGuiMessage::AskDelete(r.name)).into());
            words = words
                .push(word(tr!(save_as), save_as, theme::text_button, None))
                .push(word(
                    tr!(update),
                    update,
                    theme::confirm_button,
                    model.update_hint().map(|h| ("update", h)),
                ))
                .push(word(
                    tr!(delete),
                    delete,
                    theme::danger_button,
                    model.delete_hint().map(|h| ("delete", h)),
                ));
        }
        // Revert works without storage too (TB-20).
        let revert = model.can_revert().then(|| PresetMessage::Revert.into());
        words = words.push(word(
            tr!(revert),
            revert,
            theme::text_button,
            Some(("revert", tr!(hint_nothing_to_revert))),
        ));
        // UN-1, UN-6: the hint names the step each glyph would take.
        let steps = &model.steps;
        let history = row![
            hint(
                history_glyph(UNDO_GLYPH, model.undo_message()),
                HintKey::Named(UNDO_HINT),
                history::hint_text(true, steps.undo.as_deref()),
            ),
            hint(
                history_glyph(REDO_GLYPH, model.redo_message()),
                HintKey::Named(REDO_HINT),
                history::hint_text(false, steps.redo.as_deref()),
            ),
        ];

        out.push(gap(WORDS_LEAD))
            .push(words)
            .push(gap(HISTORY_LEAD))
            .push(history)
            .into()
    }

    /// Save As: the name field, `Save`, `Cancel` (TB-14).
    fn view_save_field(&self) -> Element<'static, Message> {
        let field = text_input(tr!(preset_name_placeholder), &self.preset_name_input)
            .id(NAME_FIELD_ID)
            .on_input(|p| PresetMessage::Gui(PresetGuiMessage::NameChanged(p)).into())
            .on_submit(self.save_message())
            .size(TYPE_BODY)
            .padding([FIELD_PAD_Y, SPACE_M])
            .style(theme::text_input)
            .width(NAME_FIELD_WIDTH);
        let words = row![
            word(
                tr!(save),
                Some(self.save_message()),
                theme::confirm_button,
                None
            ),
            word(
                tr!(cancel),
                Some(PresetMessage::Gui(PresetGuiMessage::CancelSave).into()),
                theme::text_button,
                None,
            ),
        ]
        .spacing(SPACE_XS);
        row![gap(FIELD_LEAD), field, gap(SPACE_XS), words]
            .align_y(Alignment::Center)
            .into()
    }

    /// `Overwrite '<name>'?` or `Delete '<name>'?`, cut at 240 px, then `Yes` `No` (TB-15).
    fn view_prompt(prompt: &Prompt) -> Element<'static, Message> {
        let question = match prompt {
            Prompt::Overwrite(name) => {
                fit_question(|n| format!("{} '{n}'?", tr!(overwrite_preset)), name)
            }
            Prompt::Delete(name) => fit_question(|n| fill(tr!(delete_prompt), &[n]), name),
        };
        // The clip stays as a backstop; `fit_question` already keeps it inside.
        let question = container(text(question).wrapping(Wrapping::None))
            .max_width(QUESTION_MAX)
            .clip(true);
        let answer = |message: PresetGuiMessage| Some(PresetMessage::Gui(message).into());
        let words = row![
            word(
                tr!(yes),
                answer(PresetGuiMessage::ConfirmOverwrite),
                theme::danger_button,
                None
            ),
            word(
                tr!(no),
                answer(PresetGuiMessage::PromptNo),
                theme::text_button,
                None
            ),
        ]
        .spacing(SPACE_XS);
        row![gap(PROMPT_LEAD), question, gap(SPACE_XS), words]
            .align_y(Alignment::Center)
            .into()
    }
}

/// `↩` / `↪`: a 24 px glyph cell (`target_button`) whose glyph sits 1 px lower, on the bar
/// text's baseline (user, RL-3d2 review).
fn history_glyph(glyph: &'static str, message: Option<Message>) -> Element<'static, Message> {
    button(
        text(glyph)
            .size(GLYPH_SIZE)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(TARGET_CELL)
    .height(TARGET_CELL)
    // The centred glyph moves by half the top padding.
    .padding(Padding {
        top: 2.0 * HISTORY_GLYPH_DROP,
        ..Padding::ZERO
    })
    .style(theme::icon_button)
    .on_press_maybe(message)
    .into()
}

/// A recording in progress: when it started and how long it has run as of the last tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recording {
    since: Instant,
    elapsed: Duration,
}

impl Recording {
    pub const fn started(at: Instant) -> Self {
        Self {
            since: at,
            elapsed: Duration::ZERO,
        }
    }

    /// Bring the shown time up to `now` (the 1 s tick, F-12).
    pub fn tick(&mut self, now: Instant) {
        self.elapsed = now.saturating_duration_since(self.since);
    }

    pub const fn since(&self) -> Instant {
        self.since
    }

    pub const fn elapsed(&self) -> Duration {
        self.elapsed
    }
}

/// `0:42`, `12:07`, `1:02:03`: whole seconds, hours only past the hour (TB-16).
pub fn elapsed_label(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// `● Record`, or `■ 0:42` in red while recording; as wide as `■ 0:00:00`, so nothing moves
/// (TB-16, F-7).
pub fn record_button(recording: Option<Recording>) -> Element<'static, Message> {
    fn label(
        mark: &'static str,
        word: String,
        red_word: bool,
        hidden: bool,
    ) -> Element<'static, Message> {
        let colour = move |t: &Theme, red: bool| text::Style {
            color: if hidden {
                Some(Color::TRANSPARENT)
            } else if red {
                Some(Palette::of(t).danger)
            } else {
                None
            },
        };
        row![
            text(mark).style(move |t| colour(t, true)),
            text(word)
                .wrapping(Wrapping::None)
                .style(move |t| colour(t, red_word)),
        ]
        .spacing(SPACE_S)
        .align_y(Alignment::Center)
        .into()
    }

    let shown = recording.map_or_else(
        || label(RECORD_MARK, tr!(record_button).to_owned(), false, false),
        |r| label(STOP_MARK, elapsed_label(r.elapsed()), true, false),
    );
    // An iced stack takes its first layer's size, so the hidden `■ 0:00:00` goes first: it is
    // wider than `● Record` in EN and ZH (the bar checks hold the box still).
    let content = stack![label(STOP_MARK, WIDEST_TIME.to_owned(), true, true), shown];
    let message = if recording.is_some() {
        Message::StopRecording
    } else {
        Message::StartRecording
    };
    let button = button(content)
        .padding(TEXT_BUTTON_PADDING)
        .style(theme::text_button)
        .on_press(message);
    if recording.is_some() {
        hint(button, HintKey::Named("record"), tr!(stop_recording))
    } else {
        button.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_as_opens_the_field_and_focuses_it() {
        let mut bar = PresetBar::new();
        let task = bar.handle(PresetGuiMessage::ShowSave);
        assert!(bar.show_save_input);
        assert_eq!(task.units(), 1, "the focus operation");
        assert_eq!(bar.handle(PresetGuiMessage::CancelSave).units(), 0);
    }

    #[test]
    fn save_sends_the_typed_name() {
        let mut bar = PresetBar::new();
        let _ = bar.handle(PresetGuiMessage::ShowSave);
        let _ = bar.handle(PresetGuiMessage::NameChanged("Lead".into()));
        assert!(matches!(
            bar.save_message(),
            Message::Preset(PresetMessage::Save(name)) if name == "Lead"
        ));
    }

    #[test]
    fn cancel_closes_the_field_and_clears_the_name() {
        let mut bar = PresetBar::new();
        let _ = bar.handle(PresetGuiMessage::ShowSave);
        let _ = bar.handle(PresetGuiMessage::NameChanged("Lead".into()));
        assert!(bar.is_save_input_visible());
        let _ = bar.handle(PresetGuiMessage::CancelSave);
        assert!(!bar.is_save_input_visible());
        assert!(bar.preset_name_input.is_empty());
    }

    /// TB-15: Overwrite's No hides only the prompt; the field and the typed name stay, focused.
    #[test]
    fn overwrite_no_brings_the_name_field_back() {
        let mut bar = PresetBar::new();
        let _ = bar.handle(PresetGuiMessage::ShowSave);
        let _ = bar.handle(PresetGuiMessage::NameChanged("Lead".into()));
        bar.show_overwrite_confirmation("Lead".into());
        let task = bar.handle(PresetGuiMessage::PromptNo);
        assert!(!bar.has_prompt());
        assert!(bar.is_save_input_visible());
        assert_eq!(bar.preset_name_input, "Lead");
        assert_eq!(task.units(), 1, "the field is focused again");
    }

    /// TB-15: the Delete word only asks; Yes is what sends the delete, No sends nothing.
    #[test]
    fn delete_asks_and_only_yes_deletes() {
        let mut bar = PresetBar::new();
        let asked = bar.handle(PresetGuiMessage::AskDelete("Lead".into()));
        assert_eq!(asked.units(), 0, "asking deletes nothing");
        assert_eq!(bar.prompt(), Some(&Prompt::Delete("Lead".into())));

        assert_eq!(bar.handle(PresetGuiMessage::PromptNo).units(), 0);
        assert!(!bar.has_prompt());
        assert!(!bar.is_save_input_visible(), "No returns the bar to rest");

        let _ = bar.handle(PresetGuiMessage::AskDelete("Lead".into()));
        assert_eq!(bar.handle(PresetGuiMessage::ConfirmOverwrite).units(), 1);
        assert!(!bar.has_prompt());
    }

    /// TB-15: however long the name, the question keeps its quote and `?`; the name is the
    /// part that gives way, behind `…`. Short names are left whole.
    #[test]
    fn a_long_name_is_shortened_inside_the_question() {
        let overwrite = |n: &str| format!("Overwrite '{n}'?");
        let delete = |n: &str| format!("Delete '{n}'?");
        let zh_delete = |n: &str| format!("删除 '{n}'?");
        let long = "Dual Rectifier Lead Scooped Mids Drop C Rhythm Left";
        for make in [&overwrite as &dyn Fn(&str) -> String, &delete, &zh_delete] {
            for name in [
                long,
                "清音过载清音过载清音过载清音过载清音过载清音过载",
                &"W".repeat(80),
            ] {
                let q = fit_question(make, name);
                assert!(q.ends_with("\u{2026}'?"), "{q}");
                assert!(estimated_width(&q) <= QUESTION_MAX, "{q}");
                let kept = q.split('\'').nth(1).unwrap().trim_end_matches('\u{2026}');
                assert!(name.starts_with(kept) && !kept.is_empty(), "{q}");
            }
            assert_eq!(fit_question(make, "Clean"), make("Clean"));
        }
    }

    #[test]
    fn elapsed_time_counts_whole_seconds_and_hours_past_the_hour() {
        let label = |s| elapsed_label(Duration::from_secs(s));
        assert_eq!(label(0), "0:00");
        assert_eq!(label(42), "0:42");
        assert_eq!(label(727), "12:07");
        assert_eq!(label(3723), "1:02:03");
        assert_eq!(elapsed_label(Duration::from_millis(42_999)), "0:42");
    }

    /// TB-16: the shown time comes from the start instant, as of the last tick.
    #[test]
    fn a_recording_shows_the_time_since_its_start() {
        let t0 = Instant::now();
        let mut recording = Recording::started(t0);
        assert_eq!(elapsed_label(recording.elapsed()), "0:00");
        recording.tick(t0 + Duration::from_secs(42));
        assert_eq!(elapsed_label(recording.elapsed()), "0:42");
        assert_eq!(recording.since(), t0);
    }

    /// The list shows names alone (no marks); an item is its reference, so a user and a
    /// shipped preset of one name stay apart (m5).
    #[test]
    fn an_item_shows_its_name_and_compares_by_reference() {
        let item = PresetItem::new(PresetRef::factory("Clean"));
        assert_eq!(item.to_string(), "Clean");
        assert_eq!(PresetItem::new(PresetRef::factory("Clean")), item);
        assert_ne!(PresetItem::new(PresetRef::user("Clean")), item);
        assert_eq!(PresetItem::new(PresetRef::user("Lead")).to_string(), "Lead");
    }

    /// TB-12: Save As opened on a name shows it in the field; the focus comes first, then the
    /// select-all, so typing replaces it.
    #[test]
    fn save_as_can_open_on_a_prefilled_name() {
        let mut bar = PresetBar::new();
        let task = bar.open_save_with("Crunch copy".into());
        assert!(bar.is_save_input_visible());
        assert_eq!(bar.new_preset_name(), "Crunch copy");
        assert_eq!(task.units(), 2, "focus, then select all");
    }

    /// An edited user preset, `Clean`, under `looks`.
    fn model(looks: ShareLooks) -> BarModel {
        BarModel {
            presets: vec![PresetRef::user("Clean"), PresetRef::user("Lead")],
            selected: Some(PresetRef::user("Clean")),
            prev: None,
            next: Some(PresetRef::user("Lead")),
            by_ref: false,
            manages_presets: true,
            looks,
            edited: true,
            steps: StepNames::default(),
        }
    }

    /// TB-5, TB-8: unedited, `Update` and `Revert` are off and `Update` says why; edited, both
    /// act. `Revert` acts without storage too (TB-20).
    #[test]
    fn update_and_revert_act_only_while_edited() {
        crate::i18n::set_language(crate::i18n::Language::English);
        let edited = model(ShareLooks::default());
        assert!(edited.can_update() && edited.can_revert());
        assert_eq!(edited.update_hint(), None);

        let unedited = BarModel {
            edited: false,
            ..edited.clone()
        };
        assert!(!unedited.can_update() && !unedited.can_revert());
        assert_eq!(unedited.update_hint(), Some("No changes to save."));
        assert!(unedited.can_delete(), "Delete does not care");

        let plugin = BarModel {
            manages_presets: false,
            ..edited.clone()
        };
        assert!(plugin.can_revert() && !plugin.can_update());

        let none = BarModel {
            selected: None,
            ..edited
        };
        assert!(!none.can_revert() && !none.can_update());
    }

    /// UN-1: a glyph with no step to take sends nothing.
    #[test]
    fn the_history_glyphs_act_only_with_a_step() {
        let none = model(ShareLooks::default());
        assert!(none.undo_message().is_none() && none.redo_message().is_none());
        let undo_only = BarModel {
            steps: StepNames {
                undo: Some("Cabinet IR".into()),
                redo: None,
            },
            ..none.clone()
        };
        assert!(matches!(undo_only.undo_message(), Some(Message::Undo)));
        assert!(undo_only.redo_message().is_none());
        let redo_only = BarModel {
            steps: StepNames {
                undo: None,
                redo: Some("Cabinet IR".into()),
            },
            ..none
        };
        assert!(redo_only.undo_message().is_none());
        assert!(matches!(redo_only.redo_message(), Some(Message::Redo)));
    }

    /// TB-5, TB-5a, TB-15a: which words act under each PS-SHARE state.
    #[test]
    fn the_share_states_turn_the_save_words_off() {
        let plain = model(ShareLooks::default());
        assert!(plain.can_update() && plain.can_delete());
        assert_eq!((plain.update_hint(), plain.delete_hint()), (None, None));

        let busy = model(ShareLooks {
            busy: true,
            ..ShareLooks::default()
        });
        assert!(!busy.can_update() && !busy.can_delete());

        let gone = model(ShareLooks {
            gone: true,
            ..ShareLooks::default()
        });
        assert!(gone.can_update() && !gone.can_delete());
        let gone_unedited = BarModel {
            edited: false,
            ..gone
        };
        assert!(
            gone_unedited.can_update(),
            "TB-15a: written again, edited or not"
        );
        assert_eq!(gone_unedited.update_hint(), None);

        let none = BarModel {
            selected: None,
            ..plain.clone()
        };
        assert!(!none.can_update() && !none.can_delete());
        let plugin = BarModel {
            manages_presets: false,
            ..plain
        };
        assert!(!plugin.can_update() && !plugin.can_delete());
    }

    /// Drives the real widget tree: Enter in the focused name field, and Esc's capture.
    #[cfg(feature = "render")]
    mod keys {
        use iced::advanced::clipboard;
        use iced::advanced::renderer::Headless;
        use iced::advanced::widget::operation::focusable;
        use iced::event::Status;
        use iced::keyboard::{Key, key::Named};
        use iced::{Renderer, Size, mouse};
        use iced_test::runtime::UserInterface;
        use iced_test::runtime::user_interface::Cache;
        use iced_test::simulator::press_key;

        use super::*;
        use crate::scenes::render::{FontSet, install_fonts};

        /// The messages and event status of `key` pressed in the focused name field.
        fn press_in_focused_field(bar: &PresetBar, key: Key) -> (Vec<Message>, Status) {
            install_fonts(FontSet::Embedded).unwrap();
            let mut renderer = iced::futures::executor::block_on(<Renderer as Headless>::new(
                crate::font::EMBEDDED_FONT,
                iced::Pixels(crate::theme::TYPE_BODY),
                Some("tiny-skia"),
            ))
            .expect("headless tiny-skia renderer");
            let root = bar.view(BarModel {
                presets: vec![PresetRef::user("Clean")],
                selected: Some(PresetRef::user("Clean")),
                manages_presets: true,
                ..BarModel::default()
            });
            let mut ui = UserInterface::build(
                root,
                Size::new(900.0, 40.0),
                Cache::default(),
                &mut renderer,
            );
            ui.operate(&renderer, &mut focusable::focus(Id::new(NAME_FIELD_ID)));
            let mut messages = Vec::new();
            let (_, statuses) = ui.update(
                &[press_key(key, None)],
                mouse::Cursor::Unavailable,
                &mut renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            (messages, statuses[0])
        }

        fn open_with(name: &str) -> PresetBar {
            let mut bar = PresetBar::new();
            let _ = bar.handle(PresetGuiMessage::ShowSave);
            let _ = bar.handle(PresetGuiMessage::NameChanged(name.into()));
            bar
        }

        #[test]
        fn enter_in_the_name_field_saves() {
            let (messages, _) =
                press_in_focused_field(&open_with("Lead"), Key::Named(Named::Enter));
            assert!(
                matches!(
                    messages.as_slice(),
                    [Message::Preset(PresetMessage::Save(name))] if name == "Lead"
                ),
                "{messages:?}"
            );
        }

        /// The field takes Esc to blur itself, so the key subscription must pass a captured Esc.
        #[test]
        fn the_focused_field_captures_esc() {
            let (messages, status) =
                press_in_focused_field(&open_with("Lead"), Key::Named(Named::Escape));
            assert!(messages.is_empty(), "{messages:?}");
            assert_eq!(status, Status::Captured);
        }
    }
}
