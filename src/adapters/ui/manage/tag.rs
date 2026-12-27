use gpui::{
    App, ClickEvent, InteractiveElement, IntoElement, ParentElement, RenderOnce, Rgba, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, rgb,
    rgba,
};

use crate::{
    adapters::ui::{
        controls::{ClickListener, Icon, TAB_INDEX},
        theme,
    },
    application::Catalog,
    domain::Tag,
};

const DOT_SIZE: f32 = 8.0;
const DOT_GAP: f32 = 8.0;
/// How strongly a badge is tinted with its tag's color.
const BADGE_OPACITY: f32 = 0.2;

const SELECTED_ICON: &[u8] = include_bytes!("../../../../assets/icons/check.svg");

/// The color of the tag called `name`, or a neutral one if it's unknown.
pub fn tag_color(catalog: &Catalog, name: &str) -> Rgba {
    let color = catalog.tag_color(name);
    color.map_or(rgb(theme::MUTED_TEXT), |color| rgba(color.0))
}

/// A tag's name in its color.
pub fn tag_badge(name: impl Into<SharedString>, color: Rgba) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .px_2()
        .rounded_full()
        .bg(color.opacity(BADGE_OPACITY))
        .text_xs()
        .text_color(color)
        .child(name.into())
}

/// An entry in the list of tags to filter by.
#[derive(IntoElement)]
pub struct TagOption {
    tag: Tag,
    selected: bool,
    on_click: ClickListener,
}

impl TagOption {
    pub fn new(
        tag: Tag,
        selected: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            tag,
            selected,
            on_click: Box::new(on_click),
        }
    }
}

impl RenderOnce for TagOption {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let Tag {
            name,
            description,
            color,
        } = self.tag;
        let name = SharedString::from(name);
        let dot = div()
            .flex_shrink_0()
            .size(px(DOT_SIZE))
            .rounded_full()
            .bg(rgba(color.0));

        div()
            .id(name.clone())
            .role(Role::ListBoxOption)
            .aria_label(name.clone())
            .aria_description(description.clone())
            .aria_selected(self.selected)
            .tab_index(TAB_INDEX)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .when(self.selected, |option| option.bg(rgb(theme::SELECTED)))
            .hover(|style| style.bg(rgb(theme::HOVERED)))
            .focus_visible(|style| style.bg(rgb(theme::HOVERED)))
            .on_click(self.on_click)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(DOT_GAP))
                            .child(dot)
                            .child(div().min_w_0().truncate().text_sm().child(name)),
                    )
                    .child(
                        div()
                            // Lines up with the name rather than the dot.
                            .pl(px(DOT_SIZE + DOT_GAP))
                            .truncate()
                            .text_xs()
                            .text_color(rgb(theme::MUTED_TEXT))
                            .child(description),
                    ),
            )
            .when(self.selected, |option| {
                option.child(Icon::new(SELECTED_ICON, theme::TEXT))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Color;

    #[test]
    fn tags_are_drawn_in_the_color_that_was_chosen() {
        for color in theme::TAG_COLORS {
            assert_eq!(rgba(Color::from_rgb(color).0), rgb(color));
        }
    }
}
