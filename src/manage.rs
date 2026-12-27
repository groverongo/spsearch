mod date_range_picker;
mod filter;
mod item;
mod sample;

use std::{collections::BTreeSet, rc::Rc};

use gpui::{
    AnyElement, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, rgb,
};
use jiff::tz::TimeZone;

use crate::{
    controls::{Icon, Label, action_button, popover, toggle_button},
    theme,
};
use date_range_picker::{DateRangePicker, RangeChanged};
use filter::ItemFilter;
use item::{Item, ItemRecord, Status};

const DATE_TIME_FORMAT: &str = "%-d %b %Y, %H:%M";
const TAG_POPOVER_WIDTH: f32 = 240.0;

const TAGS_ICON: &[u8] = include_bytes!("../assets/icons/tags.svg");
const CREATED_ICON: &[u8] = include_bytes!("../assets/icons/calendar-range.svg");
const CLEAR_ICON: &[u8] = include_bytes!("../assets/icons/funnel-x.svg");

/// The Manage page: a table of items below a row of filters.
pub struct Manage {
    items: Vec<Rc<ItemRecord>>,
    filter: ItemFilter,
    open_popover: Option<FilterPopover>,
    popover_focus: FocusHandle,
}

enum FilterPopover {
    Tags,
    Created(Entity<DateRangePicker>),
}

impl Manage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            items: sample::items().into_iter().map(Rc::new).collect(),
            filter: ItemFilter::default(),
            open_popover: None,
            popover_focus: cx.focus_handle(),
        }
    }

    /// Every filter change goes through here, so this is the place to request
    /// new items once they come from elsewhere.
    fn update_filter(&mut self, cx: &mut Context<Self>, update: impl FnOnce(&mut ItemFilter)) {
        update(&mut self.filter);
        cx.notify();
    }

    fn open(&mut self, popover: FilterPopover, window: &mut Window, cx: &mut Context<Self>) {
        self.open_popover = Some(popover);
        window.focus(&self.popover_focus, cx);
        cx.notify();
    }

    fn open_created(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|_| DateRangePicker::new(self.filter.created));
        cx.subscribe(&picker, |this, _, RangeChanged(created), cx| {
            let created = *created;
            this.update_filter(cx, |filter| filter.created = created);
        })
        .detach();
        self.open(FilterPopover::Created(picker), window, cx);
    }

    fn render_popover(
        &self,
        content: impl IntoElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let this = cx.entity();
        let close = move |_: &mut Window, cx: &mut gpui::App| {
            this.update(cx, |this, cx| {
                this.open_popover = None;
                cx.notify();
            })
        };
        popover(&self.popover_focus, window, close, content)
    }

    fn render_status_filter(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let filter = self.filter.status;
        let button = |id: &'static str, status: Status, active| {
            toggle_button(id, Label::with_icon(status.icon(), status.label()), active)
        };
        let enabled = button("enabled-filter", Status::Enabled, filter.is_enabled()).on_click(
            cx.listener(|this, _, _, cx| this.update_filter(cx, ItemFilter::show_enabled)),
        );
        let idle = button("idle-filter", Status::Idle, filter.is_only_idle()).on_click(
            cx.listener(|this, _, _, cx| this.update_filter(cx, ItemFilter::toggle_only_idle)),
        );
        let disabled = button("disabled-filter", Status::Disabled, !filter.is_enabled()).on_click(
            cx.listener(|this, _, _, cx| this.update_filter(cx, ItemFilter::show_disabled)),
        );

        // Idle refines Enabled, so it's attached to it and only there while
        // Enabled is on.
        let enabled_group = if filter.is_enabled() {
            div()
                .flex()
                .child(enabled.rounded_r_none())
                .child(idle.rounded_l_none().border_l_0())
        } else {
            div().child(enabled)
        };

        div().flex().gap_2().child(enabled_group).child(disabled)
    }

    fn render_clear_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let icon = Icon::new(CLEAR_ICON, theme::TEXT);
        action_button("clear-filters", Label::with_icon(icon, "Clear all"))
            .ml_auto()
            .on_click(cx.listener(|this, _, _, cx| {
                this.update_filter(cx, |filter| *filter = ItemFilter::default())
            }))
    }

    fn render_tags_filter(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = Icon::new(TAGS_ICON, theme::TEXT);
        let count = self.filter.tags.len();
        let active = count > 0;
        let label = if active {
            format!("Tags ({count})")
        } else {
            "Tags".into()
        };

        div()
            .relative()
            .child(
                toggle_button("tags-filter", Label::with_icon(icon, label), active).on_click(
                    cx.listener(|this, _, window, cx| this.open(FilterPopover::Tags, window, cx)),
                ),
            )
            .when(
                matches!(self.open_popover, Some(FilterPopover::Tags)),
                |filter| {
                    let choices = self.render_tag_choices(cx);
                    filter.child(self.render_popover(choices, window, cx))
                },
            )
    }

    fn render_tag_choices(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tags: BTreeSet<&SharedString> = self.items.iter().flat_map(|item| &item.tags).collect();

        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .w(px(TAG_POPOVER_WIDTH))
            .text_sm()
            .children(tags.into_iter().map(|tag| {
                let selected = self.filter.tags.contains(tag);
                let tag = tag.clone();
                toggle_button(tag.clone(), tag.clone(), selected).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.update_filter(cx, |filter| filter.toggle_tag(tag.clone()))
                    },
                ))
            }))
    }

    fn render_created_filter(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let icon = Icon::new(CREATED_ICON, theme::TEXT);
        let label = self.filter.created.map_or("Created".into(), |range| {
            let (first, last) = range.to_local(&TimeZone::system());
            format!(
                "{} – {}",
                first.strftime(DATE_TIME_FORMAT),
                last.strftime(DATE_TIME_FORMAT)
            )
        });
        let active = self.filter.created.is_some();

        div()
            .relative()
            .child(
                toggle_button("created-filter", Label::with_icon(icon, label), active)
                    .on_click(cx.listener(|this, _, window, cx| this.open_created(window, cx))),
            )
            .when_some(self.open_popover.as_ref(), |filter, open| match open {
                FilterPopover::Created(picker) => {
                    filter.child(self.render_popover(picker.clone(), window, cx))
                }
                FilterPopover::Tags => filter,
            })
    }
}

impl Render for Manage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<Item> = self
            .items
            .iter()
            .filter(|item| self.filter.matches(item))
            .map(|item| Item::new(item.clone()))
            .collect();
        let is_empty = rows.is_empty();

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(theme::BORDER))
                    .text_sm()
                    .child(self.render_status_filter(cx))
                    .child(self.render_tags_filter(window, cx))
                    .child(self.render_created_filter(window, cx))
                    .child(self.render_clear_button(cx)),
            )
            .child(
                div()
                    .id("items")
                    .role(Role::List)
                    .aria_label("Items")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows)
                    .when(is_empty, |list| {
                        list.child(
                            div()
                                .p_4()
                                .text_color(rgb(theme::MUTED_TEXT))
                                .child("No items match these filters"),
                        )
                    }),
            )
    }
}
