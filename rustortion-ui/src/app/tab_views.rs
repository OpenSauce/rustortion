use iced::widget::{button, column, container, row, rule, space, stack, text};
use iced::{Alignment, Element, Length, Padding};

use super::chain::stage_id;
use super::layout::{list, on_list_edge, view_tab_panel};
use super::{SharedApp, tab_button_active, tab_button_inactive};
use crate::backend::ParamBackend;
use crate::components::input_filter_control;
use crate::components::nam_browser::NamViewContext;
use crate::components::status_slot::{self, BarState, HintKey};
use crate::components::widgets::common::{
    HEADER_LEAD, StageViewState, TAB_BUTTON_PADDING, TEXT_SIZE_TAB, caret, hint, locked_pick,
    styled_pick_list,
};
use crate::font::HEAD_FONT;
use crate::messages::Message;
use crate::stages::{StageCategory, StageConfig, StageType, view_stage_config};
use crate::tabs::TAB_ORDER;
use crate::theme::{
    self, GLYPH_SIZE, ICON_CELL, RAIL_GAP, RAIL_WIDTH, SPACE_M, SPACE_S, SPACE_XS, STAGE_GAP,
    TAB_GAP, TARGET_CELL,
};
use crate::tr;
use rustortion_core::amp::chain::DEFAULT_CHAIN_CAPACITY;

/// The add control's width (AM-3).
const ADD_PICK_WIDTH: f32 = 164.0;
/// Between the status slot and the readouts (SS-1, TR-4).
const READOUT_GAP: f32 = 16.0;
/// Puts the readouts' baseline on the tab words' (TR-3), measured on the renders.
const READOUT_TOP: f32 = 5.0;

impl<B: ParamBackend> SharedApp<B> {
    /// Tabs as 12 px SemiBold capitals over a 2 px underline, on a hairline (H-3, H-11, T-5).
    pub(super) fn view_tab_bar(&self) -> Element<'_, Message> {
        // Word line, gap, underline: 4 + 16 + 4 + 2 = the 26 px row (RL-2 T-5).
        const TAB_LINE_HEIGHT: f32 = 16.0;
        const TAB_ROW_HEIGHT: f32 =
            TAB_BUTTON_PADDING[0] + TAB_LINE_HEIGHT + SPACE_XS + theme::TAB_UNDERLINE;
        let mut tab_row = row![].width(Length::Fill);

        for tab in TAB_ORDER {
            let label = tab.label();
            let is_active = self.active_tab == tab;
            // F-3: a 2 px bar as wide as the word, accent under the open tab only (H-3).
            let underline: Element<'_, Message> = if is_active {
                rule::horizontal(theme::TAB_UNDERLINE)
                    .style(theme::tab_underline)
                    .into()
            } else {
                space().height(theme::TAB_UNDERLINE).into()
            };
            let word = column![
                text(label)
                    .size(TEXT_SIZE_TAB)
                    .font(HEAD_FONT)
                    .line_height(text::LineHeight::Absolute(TAB_LINE_HEIGHT.into())),
                space().height(SPACE_XS),
                underline,
            ]
            .width(Length::Shrink);
            let btn = button(word)
                .on_press(Message::TabSelected(tab))
                // T-5: the gap to the next word is this word's padding, so it is in its hit area.
                .padding(Padding {
                    top: TAB_BUTTON_PADDING[0],
                    right: TAB_GAP,
                    bottom: 0.0,
                    left: 0.0,
                })
                .style(if is_active {
                    tab_button_active
                } else {
                    tab_button_inactive
                });
            tab_row = tab_row.push(btn);
        }

        // SS-1: the slot starts TAB_GAP after the last word (that word's padding) and fills
        // the row; TR-3: the readouts end on the right edge, READOUT_GAP after it.
        tab_row = tab_row.push(status_slot::view(&self.status, self.bar_state()));
        if let Some(readouts) = self.engine_readouts() {
            tab_row = tab_row.push(space().width(READOUT_GAP)).push(readouts);
        }

        // H-11: the full-width hairline under the row; the open tab's underline sits on it.
        let hairline = column![
            space().height(TAB_ROW_HEIGHT - theme::HAIRLINE),
            rule::horizontal(theme::HAIRLINE).style(theme::hairline),
        ];
        // W-6: left-aligned on the column edge, like the labels and the chain. The hairline layer
        // sizes the stack, so nothing in the row (the slot included) can change its height (SS-1).
        stack![hairline, tab_row].width(Length::Fill).into()
    }

    /// `xruns` and `CPU` on the tab words' line, for a host whose engine reports them (TR-3).
    pub(super) fn engine_readouts(&self) -> Option<Element<'_, Message>> {
        self.backend.capabilities().has_engine_status.then(|| {
            // Their 11 px lines are shorter than the slot's 16 px one; centring them in the
            // cell put their baseline 1 px above the words', so they are placed from the top.
            container(self.peak_meter_display.view_status())
                .height(TARGET_CELL)
                .padding(Padding {
                    top: READOUT_TOP,
                    ..Padding::ZERO
                })
                .into()
        })
    }

    /// What the bar and the sheets show now; a hint set under another state is stale (SS-7).
    pub(super) const fn bar_state(&self) -> BarState {
        BarState {
            tab: self.active_tab,
            sheet_open: self.show_settings || self.hotkey_handler.is_visible(),
            save_field: self.preset_handler.is_save_input_visible(),
            prompt: self.preset_handler.is_prompt_visible(),
        }
    }

    pub(super) fn view_amp_tab(&self) -> Element<'_, Message> {
        self.view_stage_tab(StageCategory::Amp)
    }

    pub(super) fn view_effects_tab(&self) -> Element<'_, Message> {
        self.view_stage_tab(StageCategory::Effect)
    }

    fn view_stage_tab(&self, category: StageCategory) -> Element<'_, Message> {
        let category_indices: Vec<usize> = self
            .stages
            .iter()
            .enumerate()
            .filter(|(_, s)| s.category() == category)
            .map(|(i, _)| i)
            .collect();

        let total_in_category = category_indices.len();

        let collapse_toggle = self.view_collapse_toggle(category);

        let mut stage_col = column![].width(Length::Fill).spacing(STAGE_GAP);
        for (pos, &abs_idx) in category_indices.iter().enumerate() {
            let is_collapsed = self.collapsed_stages.get(abs_idx).copied().unwrap_or(false);
            let can_move_up = pos > 0;
            let can_move_down = pos < total_in_category.saturating_sub(1);
            let bypassed = self.stages[abs_idx].bypassed();
            let card = view_stage_config(
                &self.stages[abs_idx],
                abs_idx,
                StageViewState {
                    is_collapsed,
                    can_move_up,
                    can_move_down,
                    bypassed,
                    theme: self.theme,
                    engine_rate: self.nam_engine_rate(),
                    gate_dot: self.gate_dot(abs_idx),
                },
            );
            // The chain word scrolls to this id; its top is the header's (F-13).
            stage_col = stage_col.push(container(card).id(stage_id(abs_idx)));
        }

        // AM-4: an empty tab says so under Collapse All, on the text edge.
        if total_in_category == 0 {
            stage_col = stage_col.push(
                container(text(tr!(stages_empty)).style(theme::text_meta)).padding(Padding {
                    top: SPACE_M,
                    left: RAIL_WIDTH + RAIL_GAP,
                    ..Padding::ZERO
                }),
            );
        }

        let content = column![
            on_list_edge(collapse_toggle),
            list(stage_col),
            on_list_edge(self.view_add_control(category)),
        ]
        .spacing(SPACE_XS);

        view_tab_panel(content.into())
    }

    fn view_collapse_toggle(&self, category: StageCategory) -> Element<'_, Message> {
        let category_has_stages = self
            .stages
            .iter()
            .any(|s| s.category() == category && !matches!(s, StageConfig::Nam(_)));
        let all_collapsed = category_has_stages
            && self
                .stages
                .iter()
                .enumerate()
                .filter(|(_, s)| s.category() == category && !matches!(s, StageConfig::Nam(_)))
                .all(|(i, _)| self.collapsed_stages.get(i).copied().unwrap_or(false));

        let (glyph, label) = if all_collapsed {
            ("\u{203a}", tr!(expand_all))
        } else {
            ("\u{2304}", tr!(collapse_all))
        };

        // On the header grid: the caret in the collapse cell, the words on the title edge.
        let content = row![
            // 14 px at iced's 1.3: the line box the caret had, which still sets the row's height.
            caret(glyph)
                .width(ICON_CELL)
                .height(GLYPH_SIZE * 1.3)
                .align_x(Alignment::Center),
            space().width(ICON_CELL + SPACE_S),
            text(label),
        ]
        .align_y(Alignment::Center);
        row![
            space().width(HEADER_LEAD),
            button(content)
                .padding(Padding {
                    top: SPACE_XS,
                    right: SPACE_S,
                    bottom: SPACE_XS,
                    left: 0.0,
                })
                .style(theme::text_button)
                // AM-4: nothing to collapse on an empty tab.
                .on_press_maybe(category_has_stages.then_some(Message::ToggleAllStagesCollapse)),
        ]
        .into()
    }

    /// What the add control offers: this tab's stage types, or nothing once the chain is full.
    pub(super) fn add_choices(&self, category: StageCategory) -> Option<Vec<StageType>> {
        (self.stages.len() < DEFAULT_CHAIN_CAPACITY).then(|| StageType::for_category(category))
    }

    /// AM-3: one pick list that adds the type picked and goes back to its placeholder; AM-4:
    /// a locked look-alike once the chain holds `DEFAULT_CHAIN_CAPACITY` stages.
    fn view_add_control(&self, category: StageCategory) -> Element<'_, Message> {
        match self.add_choices(category) {
            Some(types) => styled_pick_list(types, None, Message::AddStage)
                .placeholder(tr!(add_stage_pick))
                .width(ADD_PICK_WIDTH)
                .into(),
            None => hint(
                locked_pick(tr!(chain_full), ADD_PICK_WIDTH),
                HintKey::Named("chain_full"),
                tr!(nam_chain_full),
            ),
        }
    }

    pub(super) fn view_nam_tab(&self) -> Element<'_, Message> {
        view_tab_panel(on_list_edge(
            self.nam_browser.view(&self.nam_view_context()),
        ))
    }

    /// What the NAM tab draws from beyond the browser's own state.
    pub(crate) fn nam_view_context(&self) -> NamViewContext<'_> {
        NamViewContext {
            stages: &self.stages,
            device_sample_rate: self.backend.sample_rate(),
            oversampling: self.backend.oversampling_factor(),
            models_dir: self.backend.nam_models_dir(),
            ir_dir: self.backend.ir_dir(),
            ir_bypassed: self.ir_cabinet_control.is_bypassed(),
            chain_full: self.stages.len() >= DEFAULT_CHAIN_CAPACITY,
            input_filters_on: self.input_filter_config.hp_enabled
                || self.input_filter_config.lp_enabled,
            pitch_semitones: self.pitch_shift_control.get_semitones(),
            open_settings: self.open_settings_message(),
            host_owns_rate: !self.backend.capabilities().has_settings_dialog,
            irs: self.ir_cabinet_control.available_irs(),
            selected_ir: self.ir_cabinet_control.get_selected_ir(),
            cabinet: &self.ir_cabinet_control,
            nam_insert_at: self.nam_insert_index(),
            catalog: self.backend.nam_catalog(),
        }
    }

    pub(super) fn view_cabinet_tab(&self) -> Element<'_, Message> {
        let content = list(self.ir_cabinet_control.view(self.theme));

        view_tab_panel(content.into())
    }

    /// INPUT: Pitch Shift then Input Filters, two rail units in signal order (IN-1). Each
    /// shell sets oversampling in its own settings sheet (SE-6, PL-3; CA-3).
    pub(super) fn view_io_tab(&self) -> Element<'_, Message> {
        let units = column![
            self.pitch_shift_control
                .view(self.backend.sample_rate(), self.theme),
            input_filter_control::unit(&self.input_filter_config, self.theme),
        ]
        .spacing(STAGE_GAP);
        view_tab_panel(list(units).into())
    }
}
