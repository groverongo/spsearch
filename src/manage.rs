mod catalog;
mod date_range_picker;
mod filter;
mod item;
mod item_form;
mod tag;

use std::{rc::Rc, time::Duration};

use gpui::{
    AnyElement, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, rgb,
};
use jiff::tz::TimeZone;

use crate::{
    controls::{Icon, Label, action_button, error_message, popover, toggle_button},
    store::{ItemRecord, Status},
    theme,
};
pub use catalog::Catalog;
use date_range_picker::{DateRangePicker, RangeChanged};
use filter::ItemFilter;
use item::Item;
use item_form::{FormClosed, ItemForm};
use tag::TagOption;

const DATE_TIME_FORMAT: &str = "%-d %b %Y, %H:%M";
/// How long processing an item pretends to take, until it does something.
const PROCESSING_TIME: Duration = Duration::from_secs(3);
const TAG_LIST_WIDTH: f32 = 260.0;
const TAG_LIST_MAX_HEIGHT: f32 = 280.0;

const TAGS_ICON: &[u8] = include_bytes!("../assets/icons/tags.svg");
const CREATED_ICON: &[u8] = include_bytes!("../assets/icons/calendar-range.svg");
const ADD_ICON: &[u8] = include_bytes!("../assets/icons/plus.svg");
const CLEAR_ICON: &[u8] = include_bytes!("../assets/icons/funnel-x.svg");

/// The Manage page: a table of items below a row of filters.
pub struct Manage {
    catalog: Entity<Catalog>,
    filter: ItemFilter,
    open_popover: Option<FilterPopover>,
    popover_focus: FocusHandle,
    /// Open while an item is being added or edited.
    form: Option<Entity<ItemForm>>,
    /// Why the last attempt to process, disable or enable an item failed.
    error: Option<SharedString>,
}

enum FilterPopover {
    Tags,
    Created(Entity<DateRangePicker>),
}

impl Manage {
    pub fn new(catalog: Catalog, cx: &mut Context<Self>) -> Self {
        let catalog = cx.new(|_| catalog);
        cx.observe(&catalog, |_, _, cx| cx.notify()).detach();

        Self {
            catalog,
            filter: ItemFilter::default(),
            open_popover: None,
            popover_focus: cx.focus_handle(),
            form: None,
            error: None,
        }
    }

    /// Every filter change goes through here, so this is the place to request
    /// new items once they come from elsewhere.
    fn update_filter(&mut self, cx: &mut Context<Self>, update: impl FnOnce(&mut ItemFilter)) {
        update(&mut self.filter);
        cx.notify();
    }

    /// Locks the item at `path` while it's processed, and then enables it.
    fn process(&mut self, path: SharedString, cx: &mut Context<Self>) {
        let started = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            catalog.start_processing(&path)
        });
        self.error = started.err();
        cx.notify();
        if self.error.is_some() {
            return;
        }

        cx.spawn(async move |this, cx| {
            // Stands in for the actual processing.
            cx.background_executor().timer(PROCESSING_TIME).await;
            this.update(cx, |this, cx| {
                let finished = this.catalog.update(cx, |catalog, cx| {
                    cx.notify();
                    catalog.finish_processing(&path)
                });
                if let Err(error) = finished {
                    this.error = Some(error);
                    cx.notify();
                }
            })
            // The app may have quit in the meantime.
            .ok();
        })
        .detach();
    }

    fn toggle_disabled(&mut self, path: &str, cx: &mut Context<Self>) {
        let toggled = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            catalog.toggle_disabled(path)
        });
        self.error = toggled.err();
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

    /// Opens the form to edit `item`, or to add one if there is none. A form
    /// that is already open for the same purpose keeps what was entered; any
    /// other is replaced.
    fn open_form(
        &mut self,
        item: Option<&ItemRecord>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editing = item.map(|item| &item.path);
        let open_form = self.form.take();
        let form = open_form
            .filter(|form| form.read(cx).editing() == editing)
            .unwrap_or_else(|| {
                let catalog = self.catalog.clone();
                let form = cx.new(|cx| match item {
                    Some(item) => ItemForm::edit(catalog, item, window, cx),
                    None => ItemForm::new(catalog, cx),
                });
                cx.subscribe(&form, |this, _, _: &FormClosed, cx| {
                    this.form = None;
                    cx.notify();
                })
                .detach();
                form
            });
        form.update(cx, |form, cx| form.focus_first_field(window, cx));
        self.form = Some(form);
        cx.notify();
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

    fn render_add_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let icon = Icon::new(ADD_ICON, theme::TEXT);
        action_button("add-item", Label::with_icon(icon, "Add item"))
            .on_click(cx.listener(|this, _, window, cx| this.open_form(None, window, cx)))
    }

    fn render_clear_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let icon = Icon::new(CLEAR_ICON, theme::TEXT);
        action_button("clear-filters", Label::with_icon(icon, "Clear all")).on_click(cx.listener(
            |this, _, _, cx| this.update_filter(cx, |filter| *filter = ItemFilter::default()),
        ))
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
                    let list = self.render_tag_list(cx);
                    filter.child(self.render_popover(list, window, cx))
                },
            )
    }

    fn render_tag_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tags = self.catalog.read(cx).tags().to_vec();
        let options = tags.into_iter().map(|tag| {
            let name = tag.name.clone();
            let selected = self.filter.tags.contains(&name);
            let toggle = cx.listener(move |this, _, _, cx| {
                this.update_filter(cx, |filter| filter.toggle_tag(name.clone()))
            });
            TagOption::new(tag, selected, toggle)
        });

        div()
            .id("tag-list")
            .role(Role::ListBox)
            .aria_label("Tags")
            .flex()
            .flex_col()
            .gap_1()
            .w(px(TAG_LIST_WIDTH))
            .max_h(px(TAG_LIST_MAX_HEIGHT))
            .overflow_y_scroll()
            .children(options)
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
        let catalog = self.catalog.read(cx);
        let rows: Vec<Item> = catalog
            .items()
            .iter()
            .filter(|item| self.filter.matches(item))
            .map(|item| {
                let path = item.path.clone();
                let process = cx.listener(move |this, _, _, cx| this.process(path.clone(), cx));
                let edited = Rc::clone(item);
                let edit = cx
                    .listener(move |this, _, window, cx| this.open_form(Some(&edited), window, cx));
                let path = item.path.clone();
                let toggle = cx.listener(move |this, _, _, cx| this.toggle_disabled(&path, cx));
                Item::new(item.clone(), catalog, process, edit, toggle)
            })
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
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .ml_auto()
                            .child(self.render_clear_button(cx))
                            .child(self.render_add_button(cx)),
                    ),
            )
            .children(self.error.clone().map(|error| {
                div()
                    .id("item-error")
                    .role(Role::Alert)
                    .aria_label(error.clone())
                    .flex_shrink_0()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(theme::BORDER))
                    .child(error_message(error))
            }))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("items")
                            .role(Role::List)
                            .aria_label("Items")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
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
                    .children(self.form.clone()),
            )
    }
}
