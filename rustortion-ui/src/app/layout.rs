use iced::widget::{container, scrollable};
use iced::{Element, Length, Padding};

use crate::components::widgets::common::TEXT_BUTTON_PADDING;
use crate::messages::Message;
use crate::theme::{self, COLUMN_MAX, GUTTER, SCROLLBAR_INSET, SCROLLBAR_WIDTH};

/// Rows stop this far short of the window's right padding, so they end on the column's edge
/// (780 at 800) with a list's scrollbar in the gutter beyond it.
const RIGHT_OF_LIST: f32 = GUTTER - SCROLLBAR_INSET;

/// The id of the open tab's list; one tab shows at a time, so they share it (F-13).
pub(super) const LIST_ID: &str = "tab-list";

/// `content` ending on the list's right edge (see [`RIGHT_OF_LIST`]).
pub(super) fn on_list_edge<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .width(Length::Fill)
        .padding(Padding {
            right: RIGHT_OF_LIST,
            ..Padding::ZERO
        })
        .into()
}

/// `content` whose last word button ends on the list edge, its padding past it (T-2).
pub(super) fn on_word_edge<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .width(Length::Fill)
        .padding(Padding {
            right: RIGHT_OF_LIST - TEXT_BUTTON_PADDING[1],
            ..Padding::ZERO
        })
        .into()
}

/// The one content column: the window less its gutters, at most [`COLUMN_MAX`], centred
/// (W-1, F-4). The right padding is the scrollbar's inset, so the cap adds the rest.
pub(super) fn content_column<'a>(main: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(
        container(main)
            .width(Length::Fill)
            .max_width(COLUMN_MAX + RIGHT_OF_LIST)
            .height(Length::Fill),
    )
    .center_x(Length::Fill)
    .height(Length::Fill)
    .padding(Padding {
        top: GUTTER,
        right: SCROLLBAR_INSET,
        bottom: GUTTER,
        left: GUTTER,
    })
    .into()
}

/// A tab's scrolling list: 4 px thumb in the gutter, no track. The scrollbar floats over the
/// content's right padding: an embedded one takes its width only while shown, which moved
/// the right edge by 6 px between lists that scroll and lists that fit (RL-1b M1).
pub(super) fn list<'a>(
    content: impl Into<Element<'a, Message>>,
) -> scrollable::Scrollable<'a, Message> {
    scrollable(on_list_edge(content))
        .id(LIST_ID)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::new()
                .width(SCROLLBAR_WIDTH)
                .scroller_width(SCROLLBAR_WIDTH),
        ))
        .style(theme::scrollable)
        .height(Length::Fill)
}

// -- Shared view helpers -----------------------------------------------------

/// Shared container for all tab content panels — consistent sizing and structure.
pub fn view_tab_panel(content: Element<'_, Message>) -> Element<'_, Message> {
    container(content)
        .width(Length::Fill)
        .height(Length::FillPortion(9))
        .into()
}
