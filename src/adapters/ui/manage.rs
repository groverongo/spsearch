mod date_range_picker;
mod item;
mod item_form;
mod tag;

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::Path,
    rc::Rc,
};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ListAlignment, ListState, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, div, list, prelude::FluentBuilder, px, rgb,
    uniform_list,
};
use jiff::tz::TimeZone;

use super::{
    controls::{
        DATE_TIME_FORMAT, Icon, LIST_OVERDRAW, Label, action_button, checkbox, counted,
        error_message, popover, primary_button, replace_rows, reveal_with_neighbors, toggle_button,
    },
    theme,
    worker::{Processor, ProcessorEvent},
};
use crate::{
    application::{Catalog, ScanQueue},
    domain::{ItemFilter, ItemRecord, Scan, ScanError, Status},
};
use date_range_picker::{DateRangePicker, RangeChanged};
use item::Item;
use item_form::{FormClosed, ItemForm};
use tag::TagOption;

const TAG_LIST_WIDTH: f32 = 260.0;
const TAG_LIST_MAX_HEIGHT: f32 = 280.0;
const REVIEW_WIDTH: f32 = 360.0;
const REVIEW_LIST_MAX_HEIGHT: f32 = 240.0;

const TAGS_ICON: &[u8] = include_bytes!("../../../assets/icons/tags.svg");
const CREATED_ICON: &[u8] = include_bytes!("../../../assets/icons/calendar-range.svg");
const ADD_ICON: &[u8] = include_bytes!("../../../assets/icons/plus.svg");
const CLEAR_ICON: &[u8] = include_bytes!("../../../assets/icons/funnel-x.svg");
const STOP_ICON: &[u8] = include_bytes!("../../../assets/icons/square.svg");

/// The Manage page: a table of items below a row of filters.
pub struct Manage {
    catalog: Entity<Catalog>,
    processor: Entity<Processor>,
    filter: ItemFilter,
    open_popover: Option<FilterPopover>,
    /// Open when the user is asked which modified documents to process again.
    /// It shares the focus of the other popovers, as only one is open at a time.
    review: Option<Review>,
    popover_focus: FocusHandle,
    /// Open while an item is being added or edited.
    form: Option<Entity<ItemForm>>,
    /// Why the last attempt to scan, open, disable or enable an item failed.
    /// Processing errors are kept by the [`Processor`], as the window may be
    /// closed while they happen.
    error: Option<SharedString>,
    /// The items that match the filter, as last drawn.
    shown: Vec<Rc<ItemRecord>>,
    list: ListState,
    /// Contains the focus while a button of the row has it, by path.
    row_focus: HashMap<String, FocusHandle>,
    /// What had the focus when the page was last drawn.
    last_focus: Option<FocusHandle>,
    /// The items in view move to the front when they're drawn.
    scans: ScanQueue,
}

enum FilterPopover {
    Tags,
    Created(Entity<DateRangePicker>),
}

/// Which of the documents whose files changed the user wants to process again.
struct Review {
    path: String,
    /// In the order of their names.
    modified: Vec<String>,
    /// Those unchecked, which keep their chunks as they are.
    kept: HashSet<String>,
}

impl Manage {
    pub fn new(
        catalog: Entity<Catalog>,
        processor: Entity<Processor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&catalog, |this, _, cx| {
            this.scan_unchecked(cx);
            cx.notify();
        })
        .detach();
        cx.observe(&processor, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&processor, |this, _, ProcessorEvent::Rescan(paths), cx| {
            this.scan_where(cx, |_, scanned| paths.iter().any(|path| path == scanned));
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
            processor,
            filter: ItemFilter::default(),
            open_popover: None,
            review: None,
            popover_focus: cx.focus_handle(),
            form: None,
            error: None,
            shown: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(LIST_OVERDRAW)),
            row_focus: HashMap::new(),
            last_focus: None,
            scans: ScanQueue::default(),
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
    fn scan_where(&mut self, cx: &mut Context<Self>, is_needed: impl Fn(&Catalog, &str) -> bool) {
        let catalog = self.catalog.read(cx);
        self.scans
            .add_where(catalog, |path| is_needed(catalog, path));
        self.run_scans(cx);
    }

    /// Starts as many of the waiting scans as allowed.
    fn run_scans(&mut self, cx: &mut Context<Self>) {
        while let Some(path) = self.scans.start_next(self.catalog.read(cx)) {
            let scan = self.scan(&path, cx);
            cx.spawn(async move |this, cx| {
                let scan = scan.await;
                this.update(cx, |this, cx| {
                    this.scans.finish(&path);
                    let applied = this.catalog.update(cx, |catalog, cx| {
                        cx.notify();
                        catalog.apply_scan(&path, scan)
                    });
                    if let Err(error) = applied {
                        this.error = Some(error.into());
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
    fn scan(&self, path: &str, cx: &mut Context<Self>) -> Task<Result<Scan, ScanError>> {
        let scan = self.catalog.update(cx, |catalog, _| catalog.scan_job(path));
        cx.background_executor().spawn(async move { scan() })
    }

    /// Every filter change goes through here, so this is the place to request
    /// new items once they come from elsewhere.
    fn update_filter(&mut self, cx: &mut Context<Self>, update: impl FnOnce(&mut ItemFilter)) {
        update(&mut self.filter);
        cx.notify();
    }

    /// Removes the errors shown, once the user does something else.
    fn clear_errors(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.processor.update(cx, Processor::dismiss_errors);
        cx.notify();
    }

    /// Processes the item at `path`, unless the files of documents changed: then
    /// the user is asked first which of them to process again.
    fn process(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let catalog = self.catalog.read(cx);
        let mut modified: Vec<_> = catalog
            .modified_documents(&path)
            .into_iter()
            .map(String::from)
            .collect();
        if modified.is_empty() {
            self.start_processing(path, cx);
            return;
        }
        modified.sort_unstable();
        self.open_popover = None;
        self.review = Some(Review {
            path,
            modified,
            kept: HashSet::new(),
        });
        window.focus(&self.popover_focus, cx);
        cx.notify();
    }

    /// Starts processing the item at `path` in the app-level [`Processor`].
    fn start_processing(&mut self, path: String, cx: &mut Context<Self>) {
        self.clear_errors(cx);
        self.processor
            .update(cx, |processor, cx| processor.process(path, cx));
    }

    /// Whether anything but modified documents is left to do for the item at
    /// `path`, as far as that's known.
    fn has_other_changes(&self, path: &str, cx: &App) -> bool {
        match self.catalog.read(cx).check(path) {
            Some(Ok(pending)) => pending.new + pending.deleted + pending.renamed > 0,
            _ => true,
        }
    }

    /// Keeps the documents the user unchecked, and processes the item if there
    /// is anything left to do.
    fn finish_review(&mut self, cx: &mut Context<Self>) {
        let Some(review) = self.review.take() else {
            return;
        };
        cx.notify();
        let processes =
            review.kept.len() < review.modified.len() || self.has_other_changes(&review.path, cx);
        let kept: Vec<_> = review.kept.into_iter().collect();
        let kept = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            catalog.keep_documents(&review.path, &kept)
        });
        if let Err(error) = kept {
            self.clear_errors(cx);
            self.error = Some(error.into());
            return;
        }
        if processes {
            self.start_processing(review.path, cx);
        }
    }

    fn toggle_kept(&mut self, name: Option<&str>, cx: &mut Context<Self>) {
        let Some(review) = &mut self.review else {
            return;
        };
        match name {
            Some(name) if !review.kept.remove(name) => {
                review.kept.insert(name.to_owned());
            }
            Some(_) => {}
            // All of them, or none if all were.
            None if review.kept.is_empty() => {
                review.kept = review.modified.iter().cloned().collect()
            }
            None => review.kept.clear(),
        }
        cx.notify();
    }

    fn stop_processing(&mut self, cx: &mut Context<Self>) {
        self.processor.update(cx, Processor::interrupt_all);
        cx.notify();
    }

    /// Opens the directory at `path` in the system's file manager.
    fn open_folder(&mut self, path: String, cx: &mut Context<Self>) {
        self.clear_errors(cx);
        let check = self.catalog.read(cx).check_job(&path);
        let checked = cx.background_executor().spawn(async move { check() });
        cx.spawn(async move |this, cx| {
            let checked = checked.await;
            this.update(cx, |this, cx| match checked {
                Ok(()) => cx.open_with_system(Path::new(&path)),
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
        self.clear_errors(cx);
        self.error = toggled.err().map(Into::into);
    }

    fn open(&mut self, popover: FilterPopover, window: &mut Window, cx: &mut Context<Self>) {
        self.open_popover = Some(popover);
        self.review = None;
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

    fn render_review(
        &self,
        review: &Review,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = review.modified.len();
        let reprocessed = count - review.kept.len();
        let all = checkbox("review-all", "Process all again", review.kept.is_empty())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_kept(None, cx)));
        // Only the rows in view are drawn, as there may be many. They must be
        // of the same height, so their names don't wrap.
        let documents = uniform_list(
            "review-documents",
            count,
            cx.processor(|this, range: Range<usize>, _, cx| {
                let Some(review) = &this.review else {
                    return Vec::new();
                };
                let rows = range.filter_map(|index| {
                    let name = review.modified.get(index)?;
                    let toggled = name.clone();
                    let checked = !review.kept.contains(name);
                    let row = checkbox(("review-document", index), name.clone(), checked);
                    let toggle = cx.listener(move |this, _, _, cx| {
                        this.toggle_kept(Some(&toggled), cx);
                    });
                    Some(row.w_full().truncate().on_click(toggle))
                });
                rows.collect()
            }),
        )
        .w_full()
        .max_h(px(REVIEW_LIST_MAX_HEIGHT));
        let label = if reprocessed == 0 && !self.has_other_changes(&review.path, cx) {
            "Keep as they are"
        } else {
            "Process"
        };
        let confirm = primary_button("review-confirm", label)
            .on_click(cx.listener(|this, _, _, cx| this.finish_review(cx)));
        let cancel =
            action_button("review-cancel", "Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.review = None;
                cx.notify();
            }));
        let content = div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(REVIEW_WIDTH))
            .text_sm()
            .child(format!(
                "{} changed since they were processed. Process them again?",
                counted(count, "document")
            ))
            .child(all)
            .child(
                div()
                    .id("review-list")
                    .role(Role::List)
                    .aria_label("Changed documents")
                    .flex()
                    .flex_col()
                    .child(documents),
            )
            .child(
                div()
                    .text_color(rgb(theme::MUTED_TEXT))
                    .child("Unchecked documents keep their chunks until they change again"),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(cancel)
                    .child(confirm),
            );
        let this = cx.entity();
        let close = move |_: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| {
                this.review = None;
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

    fn render_stop_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let icon = Icon::new(STOP_ICON, theme::TEXT);
        action_button("stop-processing", Label::with_icon(icon, "Stop processing"))
            .on_click(cx.listener(|this, _, _, cx| this.stop_processing(cx)))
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

    /// Scrolls to the row with the focus after the keyboard moved it there.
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
        reveal_with_neighbors(&self.list, index);
    }

    /// Only called for rows in view, or close to it.
    fn render_row(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.shown.get(index).cloned() else {
            return div().into_any_element();
        };
        let Some(focus) = self.row_focus.get(&item.path).cloned() else {
            return div().into_any_element();
        };
        self.scans.prioritize(&item.path);

        let path = item.path.clone();
        let process =
            cx.listener(move |this, _, window, cx| this.process(path.clone(), window, cx));
        let path = item.path.clone();
        let open = cx.listener(move |this, _, _, cx| this.open_folder(path.clone(), cx));
        let edited = Rc::clone(&item);
        let edit =
            cx.listener(move |this, _, window, cx| this.open_form(Some(&edited), window, cx));
        let path = item.path.clone();
        let toggle = cx.listener(move |this, _, _, cx| this.toggle_disabled(&path, cx));
        let review = self
            .review
            .as_ref()
            .filter(|review| review.path == item.path);
        let review = review.map(|review| self.render_review(review, window, cx));
        let catalog = self.catalog.read(cx);
        let item = Item::new(item, focus, catalog, process, open, edit, toggle);
        match review {
            Some(review) => item.with_review(review),
            None => item,
        }
        .into_any_element()
    }
}

impl Render for Manage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_shown(cx);
        self.follow_focus(window, cx);
        let rows = list(
            self.list.clone(),
            cx.processor(|this, index, window, cx| this.render_row(index, window, cx)),
        );
        let processing_errors = self.processor.read(cx).errors().iter();
        let errors: Vec<SharedString> = (self.error.iter().cloned())
            .chain(processing_errors.map(|error| error.clone().into()))
            .collect();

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
                            .when(self.catalog.read(cx).is_any_processing(), |actions| {
                                actions.child(self.render_stop_button(cx))
                            })
                            .child(self.render_clear_button(cx))
                            .child(self.render_add_button(cx)),
                    ),
            )
            .children(errors.into_iter().enumerate().map(|(index, error)| {
                div()
                    .id(("item-error", index))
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
