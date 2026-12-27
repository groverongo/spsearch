use gpui::{
    AnimationExt, AnyElement, AnyView, App, AppContext, Context, Div, ElementId, Entity,
    InteractiveElement, IntoElement, ParentElement, Render, RenderOnce, Role, SharedString,
    SpringAnimation, SpringConfig, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, rgb, svg,
};

use super::{controls::TAB_INDEX, theme};

// Plain numbers because `Pixels` arithmetic isn't available in constants.
const ICON_SIZE: f32 = 16.0;
const ICON_LABEL_GAP: f32 = 8.0;
const BUTTON_PADDING: f32 = 8.0;
const BUTTON_GAP: f32 = 4.0;
const SIDEBAR_PADDING: f32 = 8.0;
const TOOLTIP_PADDING_X: f32 = 8.0;
const TOOLTIP_PADDING_Y: f32 = 4.0;

/// A button that shows only its icon is a square of this size.
const BUTTON_SIZE: f32 = ICON_SIZE + 2.0 * BUTTON_PADDING;
const EXPANDED_WIDTH: f32 = 200.0;
/// Fits exactly one icon, so labels are clipped away completely and icons keep
/// their position in both states.
const COLLAPSED_WIDTH: f32 = BUTTON_SIZE + 2.0 * SIDEBAR_PADDING;
/// The room left for a label when expanded. Fixed so labels don't re-truncate
/// on every frame while the width animates.
const LABEL_WIDTH: f32 = EXPANDED_WIDTH - COLLAPSED_WIDTH - ICON_LABEL_GAP;

const SPRING_STIFFNESS: f32 = 400.0;
const SPRING_MASS: f32 = 1.0;

const TOGGLE_ICON: &[u8] = include_bytes!("../../../assets/icons/panel-left.svg");

pub struct SidebarItem<T> {
    id: T,
    icon: &'static [u8],
    label: SharedString,
}

impl<T> SidebarItem<T> {
    /// `id` is what [`Sidebar::selected`] returns while this item is selected.
    ///
    /// `icon` is the contents of an SVG file. Only its shape is used; the
    /// sidebar picks the color.
    pub fn new(id: T, icon: &'static [u8], label: impl Into<SharedString>) -> Self {
        Self {
            id,
            icon,
            label: label.into(),
        }
    }
}

/// A left sidebar that shows icons and labels when expanded, and only icons
/// when collapsed. Observe the entity to react to selection changes, and place
/// a [`SidebarTrigger`] anywhere outside it to toggle it.
pub struct Sidebar<T> {
    items: Vec<SidebarItem<T>>,
    /// Shown at the bottom, apart from the others.
    footer: Vec<SidebarItem<T>>,
    selected: T,
    collapsed: bool,
}

impl<T: 'static> Sidebar<T> {
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.collapsed = !self.collapsed;
        cx.notify();
    }
}

impl<T: Copy + PartialEq + 'static> Sidebar<T> {
    pub fn new(
        items: impl Into<Vec<SidebarItem<T>>>,
        footer: impl Into<Vec<SidebarItem<T>>>,
        selected: T,
    ) -> Self {
        Self {
            items: items.into(),
            footer: footer.into(),
            selected,
            collapsed: false,
        }
    }

    /// The `id` of the selected item.
    pub fn selected(&self) -> T {
        self.selected
    }

    fn select(&mut self, id: T, cx: &mut Context<Self>) {
        self.selected = id;
        cx.notify();
    }

    fn render_item(
        &self,
        index: usize,
        item: &SidebarItem<T>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = item.id;
        let selected = id == self.selected;

        sidebar_button(("sidebar-item", index), item.icon, item.label.clone())
            .aria_selected(selected)
            .w_full()
            .when(selected, |button| button.bg(rgb(theme::SELECTED)))
            .when(self.collapsed, |button| {
                button.tooltip(tooltip(item.label.clone()))
            })
            .on_click(cx.listener(move |sidebar, _, _, cx| sidebar.select(id, cx)))
            .child(
                div()
                    .w(px(LABEL_WIDTH))
                    .flex_shrink_0()
                    .truncate()
                    .child(item.label.clone()),
            )
            .into_any_element()
    }
}

impl<T: Copy + PartialEq + 'static> Render for Sidebar<T> {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = if self.collapsed {
            COLLAPSED_WIDTH
        } else {
            EXPANDED_WIDTH
        };
        // Critical damping: the fastest the spring settles without overshooting.
        let damping = 2.0 * (SPRING_STIFFNESS * SPRING_MASS).sqrt();
        let spring = SpringConfig::new(SPRING_STIFFNESS, damping, SPRING_MASS);

        let items = self.items.iter().chain(&self.footer).enumerate();
        let mut items = items.map(|(index, item)| self.render_item(index, item, cx));
        let main: Vec<_> = items.by_ref().take(self.items.len()).collect();
        let footer: Vec<_> = items.collect();

        div()
            .id("sidebar")
            .role(Role::Navigation)
            .aria_label("Sidebar")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(BUTTON_GAP))
            .h_full()
            .p(px(SIDEBAR_PADDING))
            .overflow_hidden()
            .bg(rgb(theme::SIDEBAR_BACKGROUND))
            .text_sm()
            .text_color(rgb(theme::TEXT))
            .children(main)
            // Pushes the footer to the bottom.
            .child(div().flex_1())
            .children(footer)
            .with_spring(
                "sidebar-width",
                SpringAnimation::new(spring).to(px(width)),
                |sidebar, width| sidebar.w(width),
            )
    }
}

/// A button that expands and collapses a [`Sidebar`].
#[derive(IntoElement)]
pub struct SidebarTrigger<T: 'static> {
    sidebar: Entity<Sidebar<T>>,
}

impl<T: 'static> SidebarTrigger<T> {
    pub fn new(sidebar: Entity<Sidebar<T>>) -> Self {
        Self { sidebar }
    }
}

impl<T: 'static> RenderOnce for SidebarTrigger<T> {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let label = SharedString::from("Toggle sidebar");
        let expanded = !self.sidebar.read(cx).collapsed;

        sidebar_button("sidebar-trigger", TOGGLE_ICON, label.clone())
            .aria_expanded(expanded)
            .w(px(BUTTON_SIZE))
            .tooltip(tooltip(label))
            .on_click(move |_, _, cx| self.sidebar.update(cx, |sidebar, cx| sidebar.toggle(cx)))
    }
}

fn sidebar_button(
    id: impl Into<ElementId>,
    icon: &'static [u8],
    label: SharedString,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .tab_index(TAB_INDEX)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(ICON_LABEL_GAP))
        .h(px(BUTTON_SIZE))
        .px(px(BUTTON_PADDING))
        .overflow_hidden()
        .rounded_md()
        .cursor_pointer()
        .hover(|style| style.bg(rgb(theme::HOVERED)))
        .focus_visible(|style| style.bg(rgb(theme::HOVERED)))
        .child(
            svg()
                .data(icon)
                .size(px(ICON_SIZE))
                .flex_shrink_0()
                .text_color(rgb(theme::TEXT)),
        )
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

fn tooltip(label: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |_, cx| {
        cx.new(|_| Tooltip {
            label: label.clone(),
        })
        .into()
    }
}
