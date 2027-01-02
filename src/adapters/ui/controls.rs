//! Controls shared between views.

use std::{ops::Range, rc::Rc, time::Duration};

use gpui::{
    Anchor, Animation, AnimationExt, AnyElement, AnyView, App, AppContext, ClickEvent, Context,
    Div, ElementId, FocusHandle, InteractiveElement, IntoElement, ListOffset, ListState,
    ParentElement, Point, Render, RenderOnce, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Toggled, Transformation, Window, anchored, deferred, div,
    percentage, prelude::FluentBuilder, px, rgb, svg,
};

use jiff::{Timestamp, tz::TimeZone};

use super::theme;

/// All controls share one index, so Tab follows their visual order.
pub const TAB_INDEX: isize = 0;

pub const ICON_SIZE: f32 = 16.0;
pub const DATE_TIME_FORMAT: &str = "%-d %b %Y, %H:%M";
/// How far beyond the visible part of the list to measure rows. They aren't
/// drawn, but scrolling to the next one with Tab takes its height.
pub const LIST_OVERDRAW: f32 = 200.0;
/// How close to the last row to get before loading more, so that scrolling
/// doesn't have to stop.
pub const ROWS_LEFT_TO_LOAD_MORE: usize = 5;
/// How many characters of a text [`preview`] keeps. Queries can be much longer
/// than what fits in the window.
const PREVIEW_LENGTH: usize = 300;
/// How wide times are in rows, so that they line up. This fits
/// "30 Sep 2026, 00:00".
pub const TIME_WIDTH: f32 = 144.0;
const WINDOW_MARGIN: f32 = 8.0;
/// How long a spinning icon takes to go around once.
const SPIN_TIME: Duration = Duration::from_secs(1);
const TOOLTIP_PADDING_X: f32 = 8.0;
const TOOLTIP_PADDING_Y: f32 = 4.0;
const LOCKED_OPACITY: f32 = 0.5;

/// Popovers draw above the page, and above the backdrop that closes them.
const BACKDROP_PRIORITY: usize = 1;
const POPOVER_PRIORITY: usize = 2;

const UNCHECKED_ICON: &[u8] = include_bytes!("../../../assets/icons/square.svg");
const CHECKED_ICON: &[u8] = include_bytes!("../../../assets/icons/square-check.svg");

pub type ClickListener = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// An SVG drawn in a single color.
#[derive(Clone, Copy, IntoElement)]
pub struct Icon {
    data: &'static [u8],
    color: u32,
    spinning: bool,
}

impl Icon {
    pub fn new(data: &'static [u8], color: u32) -> Self {
        Self {
            data,
            color,
            spinning: false,
        }
    }

    /// Keeps the icon turning, to show that something is in progress.
    pub fn spinning(self) -> Self {
        Self {
            spinning: true,
            ..self
        }
    }
}

impl RenderOnce for Icon {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let icon = svg()
            .data(self.data)
            .size(px(ICON_SIZE))
            .flex_shrink_0()
            .text_color(rgb(self.color));
        if !self.spinning {
            return icon.into_any_element();
        }
        let animation = Animation::new(SPIN_TIME).repeat();
        icon.with_animation("spin", animation, |icon, delta| {
            icon.with_transformation(Transformation::rotate(percentage(delta)))
        })
        .into_any_element()
    }
}

/// The text of a button, with an optional icon to its left.
pub struct Label {
    icon: Option<Icon>,
    text: SharedString,
}

impl Label {
    pub fn with_icon(icon: Icon, text: impl Into<SharedString>) -> Self {
        Self {
            icon: Some(icon),
            text: text.into(),
        }
    }
}

impl From<SharedString> for Label {
    fn from(text: SharedString) -> Self {
        Self { icon: None, text }
    }
}

impl From<&'static str> for Label {
    fn from(text: &'static str) -> Self {
        SharedString::from(text).into()
    }
}

/// A labelled button that is highlighted while `active`.
pub fn toggle_button(
    id: impl Into<ElementId>,
    label: impl Into<Label>,
    active: bool,
) -> Stateful<Div> {
    labelled_button(id, label.into(), active).aria_toggled(if active {
        Toggled::True
    } else {
        Toggled::False
    })
}

/// A box followed by `label`, which is ticked while `checked`. Clicking it
/// should change that.
pub fn checkbox(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
) -> Stateful<Div> {
    let label = label.into();
    let icon = if checked {
        Icon::new(CHECKED_ICON, theme::ACCENT)
    } else {
        Icon::new(UNCHECKED_ICON, theme::MUTED_TEXT)
    };
    // This replaces the role of a button.
    button(id, label.clone(), theme::HOVERED)
        .role(Role::CheckBox)
        .aria_toggled(if checked {
            Toggled::True
        } else {
            Toggled::False
        })
        .gap_2()
        .px_2()
        .py_1()
        .child(icon)
        .child(label)
}

/// A labelled button that does something once per click.
pub fn action_button(id: impl Into<ElementId>, label: impl Into<Label>) -> Stateful<Div> {
    labelled_button(id, label.into(), false)
}

/// A button for the main action of a form.
pub fn primary_button(id: impl Into<ElementId>, label: impl Into<Label>) -> Stateful<Div> {
    labelled_button(id, label.into(), true)
}

/// Takes the place of an [`action_button`] that can't be used for now.
pub fn locked_button(id: impl Into<ElementId>, label: impl Into<Label>) -> Stateful<Div> {
    let label = label.into();
    let button = button_base(id, label.text.clone());
    with_label(button, label, false)
        .opacity(LOCKED_OPACITY)
        .cursor_not_allowed()
}

fn labelled_button(id: impl Into<ElementId>, label: Label, highlighted: bool) -> Stateful<Div> {
    let hovered = if highlighted {
        theme::ACCENT
    } else {
        theme::HOVERED
    };

    let button = button(id, label.text.clone(), hovered);
    with_label(button, label, highlighted)
}

fn with_label(button: Stateful<Div>, label: Label, highlighted: bool) -> Stateful<Div> {
    button
        .gap_2()
        .px_2()
        .py_1()
        .border_1()
        .border_color(rgb(theme::BORDER))
        .when(highlighted, |button| {
            button
                .bg(rgb(theme::ACCENT))
                .text_color(rgb(theme::ACCENT_TEXT))
        })
        .children(label.icon.map(|icon| Icon {
            // The icon's own color might not stand out against the highlight.
            color: if highlighted {
                theme::ACCENT_TEXT
            } else {
                icon.color
            },
            ..icon
        }))
        .child(label.text)
}

/// A button that shows only an icon; `label` describes it to screen readers.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon_data: &'static [u8],
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    button(id, label.into(), theme::HOVERED).child(Icon::new(icon_data, theme::TEXT))
}

fn button(id: impl Into<ElementId>, label: SharedString, hovered: u32) -> Stateful<Div> {
    button_base(id, label)
        .tab_index(TAB_INDEX)
        .cursor_pointer()
        .hover(move |style| style.bg(rgb(hovered)))
        .focus_visible(|style| style.bg(rgb(theme::HOVERED)))
}

/// What buttons have in common whether or not they can be used.
fn button_base(id: impl Into<ElementId>, label: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded_md()
}

/// A row of a table, without its contents. `label` describes it to screen readers.
pub fn table_row(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::ListItem)
        .aria_label(label)
        // Clicking the row itself doesn't take the focus from elsewhere.
        .on_any_mouse_down(|_, window, _| window.prevent_default())
        .flex()
        // Lists don't stretch their rows.
        .w_full()
        .flex_shrink_0()
        .items_center()
        .gap_4()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(rgb(theme::BORDER))
}

/// The part of a [`table_row`] that takes up the space left by the others.
/// `location` is cut off if it's too long, but `count` isn't.
pub fn row_text(
    title: impl IntoElement,
    location: impl IntoElement,
    count: impl Into<SharedString>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(title)
        .child(
            div()
                .flex()
                .gap_2()
                .text_sm()
                .text_color(rgb(theme::MUTED_TEXT))
                .child(div().min_w_0().truncate().child(location))
                .child(div().flex_shrink_0().child(count.into())),
        )
}

/// Such as "1 file" or "2 files".
pub fn counted(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

struct Tooltip {
    label: SharedString,
}

impl Render for Tooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(TOOLTIP_PADDING_X))
            .py(px(TOOLTIP_PADDING_Y))
            .rounded_md()
            .bg(rgb(theme::TOOLTIP_BACKGROUND))
            .text_sm()
            .text_color(rgb(theme::TEXT))
            .child(self.label.clone())
    }
}

/// Shows `label` while the mouse is over an element. It can't be reached with the
/// keyboard, so the element's description should say the same.
pub fn tooltip(label: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |_, cx| {
        cx.new(|_| Tooltip {
            label: label.clone(),
        })
        .into()
    }
}

/// A control of a form with its label above it.
pub fn field(label: impl Into<SharedString>, control: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_color(rgb(theme::MUTED_TEXT)).child(label.into()))
        .child(control)
}

/// Tells the user what went wrong.
pub fn error_message(error: SharedString) -> impl IntoElement {
    div().text_sm().text_color(rgb(theme::ERROR)).child(error)
}

/// Says what went wrong, above the list.
pub fn alert(id: &'static str, error: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Alert)
        .aria_label(error.clone())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_4()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(rgb(theme::BORDER))
        .child(error_message(error))
}

/// The start of a text on a single line.
pub fn preview(text: &str) -> String {
    let start: String = text.chars().take(PREVIEW_LENGTH).collect();
    start.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A floating panel below its parent, which must be `relative()`.
///
/// Clicking outside or pressing Escape calls `on_close`. The outside click goes
/// no further, so clicking the button that opened the popover closes it instead
/// of reopening it. Escape only works while `focus` is focused.
pub fn popover(
    focus: &FocusHandle,
    window: &Window,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    content: impl IntoElement,
) -> AnyElement {
    let on_close = Rc::new(on_close);
    let on_escape = on_close.clone();
    let viewport = window.viewport_size();

    let backdrop = div()
        .w(viewport.width)
        .h(viewport.height)
        .occlude()
        .on_any_mouse_down(move |_, window, cx| on_close(window, cx));
    let panel = div()
        .track_focus(focus)
        // Keep the focus here when a control inside is clicked. Otherwise Escape
        // would stop working if that control then disappears.
        .capture_any_mouse_down(|_, window, _| window.prevent_default())
        .on_key_down(move |event, window, cx| {
            if event.keystroke.key == "escape" {
                on_escape(window, cx);
            }
        })
        .occlude()
        .mt_1()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(rgb(theme::BORDER))
        .bg(rgb(theme::POPOVER_BACKGROUND))
        .shadow_lg()
        .child(content);

    div()
        .absolute()
        .top_full()
        .left_0()
        .child(
            deferred(anchored().position(Point::default()).child(backdrop))
                .priority(BACKDROP_PRIORITY),
        )
        .child(
            deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(WINDOW_MARGIN))
                    .child(panel),
            )
            .priority(POPOVER_PRIORITY),
        )
        .into_any_element()
}

/// Replaces the `old` rows of the list by one for each `focus`. The list keeps
/// its first visible row in place, so at the top, new rows would end up above it.
pub fn replace_rows(
    list: &ListState,
    old: Range<usize>,
    focus: impl IntoIterator<Item = Option<FocusHandle>>,
) {
    let top = ListOffset::default();
    let was_at_top = list.logical_scroll_top() == top;
    list.splice_focusable(old, focus);
    if was_at_top {
        list.scroll_to(top);
    }
}

/// Scrolls to the row at `index`, which has the focus. The rows next to it are
/// shown too, as Tab only reaches what is drawn.
pub fn reveal_with_neighbors(list: &ListState, index: usize) {
    let previous = index.saturating_sub(1);
    if previous <= list.logical_scroll_top().item_ix {
        list.scroll_to_reveal_item(previous);
    }
    let last = list.item_count().saturating_sub(1);
    list.scroll_to_reveal_item((index + 1).min(last));
}

/// The date and time in the user's time zone.
pub fn local_time(time: Timestamp) -> String {
    local_time_as(time, DATE_TIME_FORMAT)
}

/// The time in the user's time zone, written as `format`.
pub fn local_time_as(time: Timestamp, format: &str) -> String {
    let time = time.to_zoned(TimeZone::system());
    time.strftime(format).to_string()
}

#[cfg(test)]
mod tests {
    use gpui::ListAlignment;

    use super::*;

    #[test]
    fn previews_are_short_and_on_one_line() {
        assert_eq!(preview("cats\n\n  and dogs"), "cats and dogs");
        assert_eq!(preview(&"ñ".repeat(1000)), "ñ".repeat(PREVIEW_LENGTH));
    }

    #[test]
    fn new_rows_are_visible_at_the_top_of_the_list() {
        let list = ListState::new(3, ListAlignment::Top, px(LIST_OVERDRAW));
        let scroll_to = |item_ix| {
            list.scroll_to(ListOffset {
                item_ix,
                ..ListOffset::default()
            });
        };
        // As after scrolling down and back up.
        scroll_to(0);
        replace_rows(&list, 0..0, [None]);
        assert_eq!(list.item_count(), 4);
        assert_eq!(list.logical_scroll_top().item_ix, 0);

        // Further down, the same rows stay in view.
        scroll_to(2);
        replace_rows(&list, 0..0, [None]);
        assert_eq!(list.logical_scroll_top().item_ix, 3);
    }
}
