//! What a desktop usually draws around a window: the buttons to minimize, maximize
//! and close it, and the areas to move and resize it with.
//!
//! All of this is empty where the system draws them, such as on macOS.

use gpui::{
    App, CursorStyle, Decorations, Div, InteractiveElement, IntoElement, MouseButton,
    ParentElement, RenderOnce, ResizeEdge, StatefulInteractiveElement, Styled, Tiling, Window, div,
    prelude::FluentBuilder, px,
};

use super::controls::{icon_button, tooltip};

const BUTTON_PADDING: f32 = 8.0;
const BUTTON_GAP: f32 = 4.0;
/// How close to the edge of the window it can be resized. Must be less than the
/// space around the buttons, so that it doesn't cover them.
const RESIZE_MARGIN: f32 = 6.0;
const DOUBLE_CLICK: usize = 2;

const MINIMIZE_ICON: &[u8] = include_bytes!("../../../assets/icons/minus.svg");
const MAXIMIZE_ICON: &[u8] = include_bytes!("../../../assets/icons/square.svg");
const RESTORE_ICON: &[u8] = include_bytes!("../../../assets/icons/copy.svg");
const CLOSE_ICON: &[u8] = include_bytes!("../../../assets/icons/x.svg");

/// Which edges touch the screen's or another window's, if the app draws the frame.
fn drawn_frame(window: &Window) -> Option<Tiling> {
    match window.window_decorations() {
        Decorations::Server => None,
        Decorations::Client { tiling } => Some(tiling),
    }
}

/// Fills the space left in the header. Dragging it moves the window, a double
/// click maximizes it, and a right click opens the system's window menu.
#[derive(IntoElement)]
pub struct DragArea;

impl RenderOnce for DragArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let area = div().id("window-drag-area").flex_1().self_stretch();
        if drawn_frame(window).is_none() {
            return area;
        }
        // The system takes over the mouse once the window moves, so moving it on
        // the first press would get in the way of double clicks.
        let is_pressed = window.use_keyed_state("window-drag", cx, |_, _| false);
        let [pressed, released, released_outside] = [(); 3].map(|()| is_pressed.clone());
        area.on_mouse_down(MouseButton::Left, move |_, _, cx| pressed.write(cx, true))
            .on_mouse_up(MouseButton::Left, move |_, _, cx| released.write(cx, false))
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                released_outside.write(cx, false);
            })
            .on_mouse_move(move |event, window, cx| {
                if *is_pressed.read(cx) {
                    is_pressed.write(cx, false);
                    if event.dragging() {
                        window.start_window_move();
                    }
                }
            })
            .on_click(|event, window, _| {
                if event.click_count() == DOUBLE_CLICK {
                    window.zoom_window();
                }
            })
            .on_mouse_down(MouseButton::Right, |event, window, _| {
                if window.window_controls().window_menu {
                    window.show_window_menu(event.position);
                }
            })
    }
}

/// The buttons to minimize, maximize and close the window.
#[derive(IntoElement)]
pub struct WindowButtons;

impl RenderOnce for WindowButtons {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let buttons = div().flex().flex_shrink_0().gap(px(BUTTON_GAP));
        if drawn_frame(window).is_none() {
            return buttons;
        }
        let supported = window.window_controls();
        let (maximize_icon, maximize_label) = if window.is_maximized() {
            (RESTORE_ICON, "Restore")
        } else {
            (MAXIMIZE_ICON, "Maximize")
        };
        let button = |id, icon, label: &'static str| {
            icon_button(id, icon, label)
                .p(px(BUTTON_PADDING))
                .tooltip(tooltip(label.into()))
        };
        buttons
            .when(supported.minimize, |buttons| {
                buttons.child(
                    button("minimize-window", MINIMIZE_ICON, "Minimize")
                        .on_click(|_, window, _| window.minimize_window()),
                )
            })
            .when(supported.maximize, |buttons| {
                buttons.child(
                    button("maximize-window", maximize_icon, maximize_label)
                        .on_click(|_, window, _| window.zoom_window()),
                )
            })
            .child(
                button("close-window", CLOSE_ICON, "Close")
                    .on_click(|_, window, _| window.remove_window()),
            )
    }
}

/// Thin areas along the window's edges to resize it with. Has to be the last child
/// of the window's root element, which must be `relative()`.
#[derive(IntoElement)]
pub struct ResizeHandles;

impl RenderOnce for ResizeHandles {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let edges = drawn_frame(window)
            .filter(|_| window.is_resizable())
            .map(resizable_edges)
            .unwrap_or_default();
        // Has no size of its own, so it doesn't cover anything.
        div().children(edges.into_iter().map(resize_handle))
    }
}

/// The edges and corners that the window can be resized with. The corners come
/// last, as they're drawn on top of the edges.
fn resizable_edges(tiling: Tiling) -> Vec<ResizeEdge> {
    let Tiling {
        top,
        left,
        right,
        bottom,
    } = tiling;
    [
        (ResizeEdge::Top, top),
        (ResizeEdge::Left, left),
        (ResizeEdge::Right, right),
        (ResizeEdge::Bottom, bottom),
        (ResizeEdge::TopLeft, top || left),
        (ResizeEdge::TopRight, top || right),
        (ResizeEdge::BottomLeft, bottom || left),
        (ResizeEdge::BottomRight, bottom || right),
    ]
    .into_iter()
    .filter_map(|(edge, is_tiled)| (!is_tiled).then_some(edge))
    .collect()
}

fn resize_handle(edge: ResizeEdge) -> Div {
    let margin = px(RESIZE_MARGIN);
    let handle = div().absolute();
    let handle = match edge {
        ResizeEdge::Top => handle.top_0().left_0().w_full().h(margin),
        ResizeEdge::Bottom => handle.bottom_0().left_0().w_full().h(margin),
        ResizeEdge::Left => handle.top_0().left_0().h_full().w(margin),
        ResizeEdge::Right => handle.top_0().right_0().h_full().w(margin),
        ResizeEdge::TopLeft => handle.top_0().left_0().size(margin),
        ResizeEdge::TopRight => handle.top_0().right_0().size(margin),
        ResizeEdge::BottomLeft => handle.bottom_0().left_0().size(margin),
        ResizeEdge::BottomRight => handle.bottom_0().right_0().size(margin),
    };
    let cursor = match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    };
    handle
        .occlude()
        .cursor(cursor)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            // Resizing shouldn't take the focus from a field.
            window.prevent_default();
            cx.stop_propagation();
            window.start_window_resize(edge);
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_that_touch_something_cannot_be_resized() {
        assert_eq!(resizable_edges(Tiling::default()).len(), 8);
        assert_eq!(resizable_edges(Tiling::tiled()), []);
        let left_half = Tiling {
            right: false,
            ..Tiling::tiled()
        };
        assert_eq!(resizable_edges(left_half), [ResizeEdge::Right]);
    }
}
