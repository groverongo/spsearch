mod catalog;
mod date_range_picker;
mod filter;
mod item;
mod item_form;
mod tag;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    ops::Range,
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ListAlignment, ListOffset, ListState, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, div, list, prelude::FluentBuilder, px, rgb,
};
use jiff::tz::TimeZone;

use crate::{
    controls::{Icon, Label, action_button, error_message, popover, toggle_button},
    documents::{self, Scan, ScanError},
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
/// Saving documents blocks the window, so this is how long to do that at once,
/// and how long to leave for everything else in between.
const PROCESSING_SLICE: Duration = Duration::from_millis(8);
const PROCESSING_PAUSE: Duration = Duration::from_millis(4);
/// How many directories to scan at the same time.
const MAX_SCANS: usize = 4;
/// How far beyond the visible part of the list to measure rows. They aren't
/// drawn, but scrolling to the next one with Tab takes its height.
const LIST_OVERDRAW: f32 = 200.0;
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
    /// Why the last attempt to scan, process, open, disable or enable an item
    /// failed.
    error: Option<SharedString>,
    /// The items that match the filter, as last drawn.
    shown: Vec<Rc<ItemRecord>>,
    list: ListState,
    /// Contains the focus while a button of the row has it, by path.
    row_focus: HashMap<SharedString, FocusHandle>,
    /// What had the focus when the page was last drawn.
    last_focus: Option<FocusHandle>,
    /// Paths of the items to scan, starting with the most urgent. Those in view
    /// move to the front when they're drawn.
    scan_queue: VecDeque<SharedString>,
    scanning: HashSet<SharedString>,
}

enum FilterPopover {
    Tags,
    Created(Entity<DateRangePicker>),
}

impl Manage {
    pub fn new(catalog: Catalog, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let catalog = cx.new(|_| catalog);
        cx.observe(&catalog, |this, _, cx| {
            this.scan_unchecked(cx);
            cx.notify();
        })
        .detach();
        // Files may have changed, or a drive may have been mounted, while the
        // user was in another window.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.scan_where(cx, |_, _| true);
            }
        })
        .detach();

        let mut this = Self {
            catalog,
            filter: ItemFilter::default(),
            open_popover: None,
            popover_focus: cx.focus_handle(),
            form: None,
            error: None,
            shown: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(LIST_OVERDRAW)),
            row_focus: HashMap::new(),
            last_focus: None,
            scan_queue: VecDeque::new(),
            scanning: HashSet::new(),
        };
        this.scan_unchecked(cx);
        this
    }

    /// Scans the items that are new or were just enabled again.
    fn scan_unchecked(&mut self, cx: &mut Context<Self>) {
        self.scan_where(cx, |catalog, path| catalog.check(path).is_none());
    }

    /// Scans the items for which `is_needed`, apart from those that can't be
    /// scanned now or are about to be.
    fn scan_where(
        &mut self,
        cx: &mut Context<Self>,
        is_needed: impl Fn(&Catalog, &SharedString) -> bool,
    ) {
        let catalog = self.catalog.read(cx);
        let waiting: HashSet<&SharedString> = self.scan_queue.iter().collect();
        let needed: Vec<_> = catalog
            .items()
            .iter()
            .map(|item| &item.path)
            .filter(|path| {
                !self.scanning.contains(*path)
                    && !waiting.contains(path)
                    && is_needed(catalog, path)
                    && catalog.can_be_scanned(path)
            })
            .cloned()
            .collect();
        self.scan_queue.extend(needed);
        self.run_scans(cx);
    }

    /// Starts as many of the waiting scans as allowed.
    fn run_scans(&mut self, cx: &mut Context<Self>) {
        while self.scanning.len() < MAX_SCANS
            && let Some(path) = self.scan_queue.pop_front()
        {
            if !self.catalog.read(cx).can_be_scanned(&path) {
                continue;
            }
            self.scanning.insert(path.clone());
            let scan = self.scan(&path, cx);
            cx.spawn(async move |this, cx| {
                let scan = scan.await;
                this.update(cx, |this, cx| {
                    this.scanning.remove(&path);
                    let applied = this.catalog.update(cx, |catalog, cx| {
                        cx.notify();
                        catalog.apply_scan(&path, scan)
                    });
                    if let Err(error) = applied {
                        this.error = Some(error);
                    }
                    this.run_scans(cx);
                })
                // The app may have quit in the meantime.
                .ok();
            })
            .detach();
        }
    }

    /// Looks for the documents of the item at `path`, without blocking.
    fn scan(&self, path: &SharedString, cx: &Context<Self>) -> Task<Result<Scan, ScanError>> {
        let scan = self.catalog.read(cx).scan_job(path);
        cx.background_executor().spawn(async move { scan() })
    }

    /// Every filter change goes through here, so this is the place to request
    /// new items once they come from elsewhere.
    fn update_filter(&mut self, cx: &mut Context<Self>, update: impl FnOnce(&mut ItemFilter)) {
        update(&mut self.filter);
        cx.notify();
    }

    /// Registers the documents of the item at `path` one by one, and then enables
    /// it. It's locked meanwhile.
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

        // What the row shows may be outdated.
        let scan = self.scan(&path, cx);
        cx.spawn(async move |this, cx| {
            let scan = scan.await;
            let planned = this.update(cx, |this, cx| {
                let planned = this.catalog.update(cx, |catalog, cx| {
                    cx.notify();
                    catalog.plan_processing(&path, scan)
                });
                this.keep_going(planned.map(|()| true), cx)
            });
            // Fails once the app has quit, which may be at any time.
            let mut going = planned.unwrap_or(false);
            while going {
                going = this
                    .update(cx, |this, cx| this.process_slice(&path, cx))
                    .unwrap_or(false);
                cx.background_executor().timer(PROCESSING_PAUSE).await;
            }
        })
        .detach();
    }

    /// Processes documents of the item at `path` for a moment. Returns whether
    /// there are more.
    fn process_slice(&mut self, path: &str, cx: &mut Context<Self>) -> bool {
        let start = Instant::now();
        let result = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            loop {
                match catalog.process_next(path) {
                    Ok(true) if start.elapsed() < PROCESSING_SLICE => {}
                    result => return result,
                }
            }
        });
        if result == Ok(false) {
            // Files may have been added since the scan at the start.
            self.scan_where(cx, |_, scanned| scanned == path);
        }
        self.keep_going(result, cx)
    }

    /// Shows the error if processing stopped because of one.
    fn keep_going(&mut self, result: Result<bool, SharedString>, cx: &mut Context<Self>) -> bool {
        result.unwrap_or_else(|error| {
            self.error = Some(error);
            cx.notify();
            false
        })
    }

    /// Opens the directory at `path` in the system's file manager.
    fn open_folder(&mut self, path: SharedString, cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
        let item = self.catalog.read(cx).item(&path);
        let mount_point = item.and_then(|item| item.mount_point.clone());
        let checked =
            cx.background_executor().spawn({
                let path = path.clone();
                async move {
                    documents::check_directory(Path::new(path.as_str()), mount_point.as_deref())
                }
            });
        cx.spawn(async move |this, cx| {
            let checked = checked.await;
            this.update(cx, |this, cx| match checked {
                Ok(()) => cx.open_with_system(Path::new(path.as_str())),
                Err(error) => {
                    this.error = Some(format!("Couldn't open {path}: {error}").into());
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

impl Manage {
    /// Updates which items are shown, keeping the scroll position.
    fn update_shown(&mut self, cx: &mut Context<Self>) {
        let items = self.catalog.read(cx).items().iter();
        let shown: Vec<_> = items
            .filter(|item| self.filter.matches(item))
            .cloned()
            .collect();
        let same_path = |(old, new): &(&Rc<ItemRecord>, &Rc<ItemRecord>)| old.path == new.path;
        let before = self.shown.iter().zip(&shown).take_while(same_path).count();
        let (old, new) = (&self.shown[before..], &shown[before..]);
        let after = old.iter().rev().zip(new.iter().rev());
        let after = after.take_while(same_path).count();
        if old.len() > after || new.len() > after {
            let focus = new[..new.len() - after].iter().map(|item| {
                let focus = self.row_focus.entry(item.path.clone());
                Some(focus.or_insert_with(|| cx.focus_handle()).clone())
            });
            replace_rows(&self.list, before..self.shown.len() - after, focus);
        } else {
            // These change a row's height. So does a problem with its directory,
            // but rows in view are measured whenever they're drawn, and others
            // can wait until then.
            for (index, (old, new)) in self.shown.iter().zip(&shown).enumerate() {
                if old.title != new.title || old.tags != new.tags {
                    self.list.remeasure_items(index..index + 1);
                }
            }
        }
        self.shown = shown;
    }

    /// Scrolls to the row with the focus after the keyboard moved it there. The
    /// rows next to it are shown too, as Tab only reaches what is drawn.
    fn follow_focus(&mut self, window: &Window, cx: &Context<Self>) {
        let focused = window.focused(cx);
        if focused == self.last_focus {
            return;
        }
        self.last_focus = focused;
        // Rows mustn't move while they're being clicked.
        if !window.last_input_was_keyboard() {
            return;
        }
        let has_focus = |item: &Rc<ItemRecord>| {
            let focus = self.row_focus.get(&item.path);
            focus.is_some_and(|focus| focus.contains_focused(window, cx))
        };
        let Some(index) = self.shown.iter().position(has_focus) else {
            return;
        };
        let previous = index.saturating_sub(1);
        if previous <= self.list.logical_scroll_top().item_ix {
            self.list.scroll_to_reveal_item(previous);
        }
        let next = (index + 1).min(self.shown.len() - 1);
        self.list.scroll_to_reveal_item(next);
    }

    /// Only called for rows in view, or close to it.
    fn render_row(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.shown.get(index).cloned() else {
            return div().into_any_element();
        };
        let Some(focus) = self.row_focus.get(&item.path).cloned() else {
            return div().into_any_element();
        };
        if let Some(position) = self.scan_queue.iter().position(|path| *path == item.path)
            && let Some(path) = self.scan_queue.remove(position)
        {
            self.scan_queue.push_front(path);
        }

        let path = item.path.clone();
        let process = cx.listener(move |this, _, _, cx| this.process(path.clone(), cx));
        let path = item.path.clone();
        let open = cx.listener(move |this, _, _, cx| this.open_folder(path.clone(), cx));
        let edited = Rc::clone(&item);
        let edit =
            cx.listener(move |this, _, window, cx| this.open_form(Some(&edited), window, cx));
        let path = item.path.clone();
        let toggle = cx.listener(move |this, _, _, cx| this.toggle_disabled(&path, cx));
        let catalog = self.catalog.read(cx);
        Item::new(item, focus, catalog, process, open, edit, toggle).into_any_element()
    }
}

/// Replaces the `old` rows of the list by one for each `focus`. The list keeps
/// its first visible row in place, so at the top, new rows would end up above it.
fn replace_rows(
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

impl Render for Manage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_shown(cx);
        self.follow_focus(window, cx);
        let rows = list(
            self.list.clone(),
            cx.processor(|this, index, _, cx| this.render_row(index, cx)),
        );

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
                            .child(if self.shown.is_empty() {
                                div()
                                    .p_4()
                                    .text_color(rgb(theme::MUTED_TEXT))
                                    .child("No items match these filters")
                                    .into_any_element()
                            } else {
                                rows.size_full().into_any_element()
                            }),
                    )
                    .children(self.form.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
