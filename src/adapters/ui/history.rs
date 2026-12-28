//! The page with past queries and what they found.

use std::rc::Rc;

use gpui::{
    AnyElement, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ListAlignment, ListState, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, list, prelude::FluentBuilder, px, rgb,
};

use super::{
    controls::{
        Icon, LIST_OVERDRAW, Label, TAB_INDEX, action_button, counted, error_message, local_time,
        replace_rows, reveal_with_neighbors, table_row,
    },
    results::{Results, render_query},
    theme,
};
use crate::{application::Catalog, domain::SavedQuery};

/// How close to the last row to get before loading more, so that scrolling
/// doesn't have to stop.
const ROWS_LEFT_TO_LOAD_MORE: usize = 5;
/// How many characters of a query its row starts with. Queries can be much longer
/// than what fits in the window.
const PREVIEW_LENGTH: usize = 300;
/// Both are fixed, so that they line up in all rows. This fits "No documents".
const COUNT_WIDTH: f32 = 104.0;
/// Fits "30 Sep 2026, 00:00".
const TIME_WIDTH: f32 = 144.0;

const QUERY_ICON: &[u8] = include_bytes!("../../../assets/icons/search.svg");
const BACK_ICON: &[u8] = include_bytes!("../../../assets/icons/chevron-left.svg");

pub struct History {
    catalog: Entity<Catalog>,
    /// One for each query that the catalog has loaded.
    rows: Vec<Row>,
    list: ListState,
    /// Takes the place of the list while the user looks at a query.
    opened: Option<Opened>,
    /// Why a query couldn't be opened.
    error: Option<SharedString>,
    /// Why older queries couldn't be loaded. It isn't tried again until the user
    /// asks for that.
    load_error: Option<SharedString>,
    /// Whether loading more is about to start.
    is_loading: bool,
    /// Has the focus while a query is open, so that Escape works.
    focus: FocusHandle,
    /// To notice when the focus moves to another row.
    last_focus: Option<FocusHandle>,
}

struct Row {
    query: Rc<SavedQuery>,
    /// The start of the query, on one line.
    preview: SharedString,
    time: SharedString,
    focus: FocusHandle,
}

struct Opened {
    query: SharedString,
    time: SharedString,
    results: Entity<Results>,
    /// The row it was opened from.
    row_focus: FocusHandle,
}

impl Row {
    fn new(query: &Rc<SavedQuery>, cx: &mut Context<History>) -> Self {
        Self {
            query: Rc::clone(query),
            preview: preview(&query.text).into(),
            time: local_time(query.created_at).into(),
            focus: cx.focus_handle().tab_index(TAB_INDEX).tab_stop(true),
        }
    }
}

impl History {
    pub fn new(catalog: Entity<Catalog>, cx: &mut Context<Self>) -> Self {
        cx.observe(&catalog, |_, _, cx| cx.notify()).detach();
        Self {
            catalog,
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(LIST_OVERDRAW)),
            opened: None,
            error: None,
            load_error: None,
            is_loading: false,
            focus: cx.focus_handle(),
            last_focus: None,
        }
    }

    /// Adds rows for queries that the catalog has loaded or saved since the last
    /// time. It only adds them at both ends.
    fn update_rows(&mut self, cx: &mut Context<Self>) {
        let history = self.catalog.read(cx).history();
        if history.len() == self.rows.len() {
            return;
        }
        let history = history.to_vec();
        let first = self.rows.first().map(|row| row.query.id);
        let new = first
            .and_then(|first| history.iter().position(|query| query.id == first))
            .unwrap_or(0);
        let (new, rest) = history.split_at(new);
        let older = &rest[self.rows.len()..];

        let rows: Vec<_> = older.iter().map(|query| Row::new(query, cx)).collect();
        let end = self.rows.len();
        let focus = rows.iter().map(|row| Some(row.focus.clone()));
        replace_rows(&self.list, end..end, focus);
        self.rows.extend(rows);

        let rows: Vec<_> = new.iter().map(|query| Row::new(query, cx)).collect();
        let focus = rows.iter().map(|row| Some(row.focus.clone()));
        replace_rows(&self.list, 0..0, focus);
        self.rows.splice(0..0, rows);
    }

    /// Loads older queries once the current frame is drawn, if there are any.
    fn load_more(&mut self, window: &Window, cx: &mut Context<Self>) {
        let has_more = self.catalog.read(cx).has_more_history();
        if self.is_loading || self.load_error.is_some() || !has_more {
            return;
        }
        self.is_loading = true;
        cx.defer_in(window, |this, _, cx| {
            this.is_loading = false;
            let loaded = this.catalog.update(cx, |catalog, cx| {
                cx.notify();
                catalog.load_history()
            });
            this.load_error = loaded.err().map(SharedString::from);
            cx.notify();
        });
    }

    /// Shows what the query at `index` found.
    fn open(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        cx.notify();
        let id = row.query.id;
        let found = self
            .catalog
            .update(cx, |catalog, _| catalog.query_documents(id));
        match found {
            Ok(found) => {
                self.error = None;
                self.opened = Some(Opened {
                    query: SharedString::from(&row.query.text),
                    time: row.time.clone(),
                    results: cx.new(|cx| Results::new(self.catalog.clone(), found, cx)),
                    row_focus: row.focus.clone(),
                });
                window.focus(&self.focus, cx);
            }
            Err(error) => self.error = Some(error.into()),
        }
    }

    /// Returns to the list, which is still scrolled to the same place.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(opened) = self.opened.take() {
            window.focus(&opened.row_focus, cx);
            cx.notify();
        }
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
        let index = self
            .rows
            .iter()
            .position(|row| row.focus.is_focused(window));
        if let Some(index) = index {
            reveal_with_neighbors(&self.list, index);
        }
    }

    /// Only called for rows in view, or close to it.
    fn render_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if index + ROWS_LEFT_TO_LOAD_MORE >= self.rows.len() {
            self.load_more(window, cx);
        }
        let Some(row) = self.rows.get(index) else {
            return div().into_any_element();
        };
        let count = describe_count(row.query.document_count);
        let detail = |width: f32, text: SharedString| {
            div()
                .w(px(width))
                .flex_shrink_0()
                .text_sm()
                .text_right()
                .text_color(rgb(theme::MUTED_TEXT))
                .child(text)
        };
        table_row(("query", index), row.preview.clone())
            .aria_description(format!("{count}. {}", row.time))
            .track_focus(&row.focus)
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::SELECTED)))
            .focus_visible(|style| style.bg(rgb(theme::SELECTED)))
            .on_click(cx.listener(move |this, _, window, cx| this.open(index, window, cx)))
            .child(Icon::new(QUERY_ICON, theme::MUTED_TEXT))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(row.preview.clone()),
            )
            .child(detail(COUNT_WIDTH, count.into()))
            .child(detail(TIME_WIDTH, row.time.clone()))
            .into_any_element()
    }

    fn render_opened(
        &self,
        opened: &Opened,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = Label::with_icon(Icon::new(BACK_ICON, theme::TEXT), "History");
        let back = action_button("back", label)
            .aria_label("Back to the history")
            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)))
            // The usual color is the same as the box's background.
            .border_color(rgb(theme::HOVERED));
        let time_and_back = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_4()
            .text_sm()
            .child(
                div()
                    .text_color(rgb(theme::MUTED_TEXT))
                    .child(opened.time.clone()),
            )
            .child(back);
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close(window, cx);
                }
            }))
            .flex()
            .flex_col()
            .size_full()
            .child(render_query(
                &opened.query,
                time_and_back.into_any_element(),
                window,
            ))
            .child(div().flex_1().min_h_0().child(opened.results.clone()))
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows = list(
            self.list.clone(),
            cx.processor(|this, index, window, cx| this.render_row(index, window, cx)),
        );
        let is_empty = self.rows.is_empty();
        let has_more = self.catalog.read(cx).has_more_history();
        let load_error = self.load_error.clone().map(|error| {
            let retry = action_button("load-again", "Try again")
                .text_sm()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.load_error = None;
                    this.load_more(window, cx);
                    cx.notify();
                }));
            alert("load-error", error).child(retry)
        });
        div()
            .flex()
            .flex_col()
            .size_full()
            .children(self.error.clone().map(|error| alert("open-error", error)))
            .children(load_error)
            .when(is_empty && !has_more, |page| {
                page.child(
                    div()
                        .p_4()
                        .text_color(rgb(theme::MUTED_TEXT))
                        .child("Nothing yet. What you search for in Ask will be listed here"),
                )
            })
            .when(!is_empty, |page| {
                page.child(
                    div()
                        .id("history")
                        .role(Role::List)
                        .aria_label("Past queries")
                        .flex_1()
                        .min_h_0()
                        .child(rows.size_full()),
                )
            })
    }
}

/// Says what went wrong, above the list.
fn alert(id: &'static str, error: SharedString) -> gpui::Stateful<gpui::Div> {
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

/// The start of a query on a single line.
fn preview(query: &str) -> String {
    let start: String = query.chars().take(PREVIEW_LENGTH).collect();
    start.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn describe_count(count: usize) -> String {
    if count == 0 {
        "No documents".into()
    } else {
        counted(count, "document")
    }
}

impl Render for History {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_rows(cx);
        if let Some(opened) = &self.opened {
            return self.render_opened(opened, window, cx).into_any_element();
        }
        self.follow_focus(window, cx);
        if self.rows.is_empty() {
            self.load_more(window, cx);
        }
        self.render_list(cx).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_are_short_and_on_one_line() {
        assert_eq!(preview("cats\n\n  and dogs"), "cats and dogs");
        assert_eq!(preview(&"ñ".repeat(1000)), "ñ".repeat(PREVIEW_LENGTH));
    }

    #[test]
    fn counts_say_when_nothing_was_found() {
        assert_eq!(describe_count(0), "No documents");
        assert_eq!(describe_count(1), "1 document");
        assert_eq!(describe_count(7), "7 documents");
    }
}
