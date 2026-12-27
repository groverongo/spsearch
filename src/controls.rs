//! Controls shared between views.

use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, App, ClickEvent, Div, ElementId, FocusHandle, InteractiveElement,
    IntoElement, ParentElement, Point, RenderOnce, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Toggled, Window, anchored, deferred, div,
    prelude::FluentBuilder, px, rgb, svg,
};

use crate::theme;

/// All controls share one index, so Tab follows their visual order.
pub const TAB_INDEX: isize = 0;

const ICON_SIZE: f32 = 16.0;
const WINDOW_MARGIN: f32 = 8.0;

/// Popovers draw above the page, and above the backdrop that closes them.
const BACKDROP_PRIORITY: usize = 1;
const POPOVER_PRIORITY: usize = 2;

pub type ClickListener = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// An SVG drawn in a single color.
#[derive(Clone, Copy, IntoElement)]
pub struct Icon {
    data: &'static [u8],
    color: u32,
}

impl Icon {
    pub fn new(data: &'static [u8], color: u32) -> Self {
        Self { data, color }
    }
}

impl RenderOnce for Icon {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        svg()
            .data(self.data)
            .size(px(ICON_SIZE))
            .flex_shrink_0()
            .text_color(rgb(self.color))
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

/// A labelled button that does something once per click.
pub fn action_button(id: impl Into<ElementId>, label: impl Into<Label>) -> Stateful<Div> {
    labelled_button(id, label.into(), false)
}

/// A button for the main action of a form.
pub fn primary_button(id: impl Into<ElementId>, label: impl Into<Label>) -> Stateful<Div> {
    labelled_button(id, label.into(), true)
}

fn labelled_button(id: impl Into<ElementId>, label: Label, highlighted: bool) -> Stateful<Div> {
    let hovered = if highlighted {
        theme::ACCENT
    } else {
        theme::HOVERED
    };

    button(id, label.text.clone(), hovered)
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
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .tab_index(TAB_INDEX)
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded_md()
        .cursor_pointer()
        .hover(move |style| style.bg(rgb(hovered)))
        .focus_visible(|style| style.bg(rgb(theme::HOVERED)))
}

/// Tells the user what went wrong.
pub fn error_message(error: SharedString) -> impl IntoElement {
    div().text_sm().text_color(rgb(theme::ERROR)).child(error)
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
