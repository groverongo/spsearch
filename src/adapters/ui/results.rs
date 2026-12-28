//! The query that was sent and the documents it found, as shown by the Ask and
//! History pages.

use std::path::{MAIN_SEPARATOR, Path};

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Pixels, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Window, div, px, rgb,
};

use super::{
    controls::{
        Icon, Label, action_button, counted, error_message, icon_button, row_text, table_row,
        tooltip,
    },
    theme,
};
use crate::{application::Catalog, domain::DocumentMatch};

/// How much of the window's height a sent query can take up, to leave room for
/// the results.
const SENT_QUERY_MAX_HEIGHT: f32 = 0.1;
const SENT_QUERY_LINE_HEIGHT: f32 = 20.0;
const SENT_QUERY_PADDING_Y: f32 = 4.0;
/// Between the box around the sent query and its contents.
const SENT_BOX_PADDING_Y: f32 = 8.0;
const BOX_BORDER_WIDTH: f32 = 1.0;
/// Fixed, so that the scores of all rows line up.
const SCORE_BAR_WIDTH: f32 = 64.0;
const SCORE_BAR_HEIGHT: f32 = 4.0;
/// Fits "100%".
const SCORE_TEXT_WIDTH: f32 = 40.0;

const DOCUMENT_ICON: &[u8] = include_bytes!("../../../assets/icons/file-text.svg");
const FOLDER_ICON: &[u8] = include_bytes!("../../../assets/icons/folder-open.svg");

/// The documents that a query found, starting with the best one.
pub struct Results {
    catalog: Entity<Catalog>,
    found: Vec<Found>,
    /// Why a document couldn't be opened.
    error: Option<SharedString>,
    /// To notice when the focus moves to another result.
    last_focus: Option<FocusHandle>,
    scroll: ScrollHandle,
}

struct Found {
    document: DocumentMatch,
    /// Contains the focus while one of the row's buttons has it.
    focus: FocusHandle,
}

impl Results {
    pub fn new(
        catalog: Entity<Catalog>,
        found: Vec<DocumentMatch>,
        cx: &mut Context<Self>,
    ) -> Self {
        let found = found.into_iter().map(|document| Found {
            document,
            focus: cx.focus_handle(),
        });
        Self {
            catalog,
            found: found.collect(),
            error: None,
            last_focus: None,
            scroll: ScrollHandle::new(),
        }
    }

    /// Passes the path of a result to `open`, if it can still be read.
    fn open(&mut self, document: &DocumentMatch, open: fn(&App, &Path), cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
        let path = document.path();
        let catalog = self.catalog.read(cx);
        let check = catalog.check_document_job(&document.directory, &document.name);
        let checked = cx.background_executor().spawn(async move { check() });
        cx.spawn(async move |this, cx| {
            let checked = checked.await;
            this.update(cx, |this, cx| match checked {
                Ok(()) => open(cx, &path),
                Err(error) => {
                    let path = path.display();
                    this.error = Some(format!("Couldn't open {path}: {error}").into());
                    cx.notify();
                }
            })
            // The app may have quit in the meantime.
            .ok();
        })
        .detach();
    }

    /// Scrolls to the result with the focus after the keyboard moved it there.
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
        if let Some(index) = self
            .found
            .iter()
            .position(|found| found.focus.contains_focused(window, cx))
        {
            self.scroll.scroll_to_item(index);
        }
    }

    fn render_result(
        &self,
        index: usize,
        found: &Found,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let document = &found.document;
        let name = SharedString::from(&document.name);
        let item = self.catalog.read(cx).item(&document.directory);
        let path = SharedString::from(document.path().display().to_string());
        // Items can't be removed, so the path is only shown if something is wrong.
        let title = item.map_or(&document.directory, |item| &item.title);
        let location = div()
            .id("location")
            .tooltip(tooltip(path.clone()))
            .child(SharedString::from(title));
        let score = describe_score(document.score);
        let chunks = describe_chunks(document);

        let opened = document.clone();
        let open_label = Label::with_icon(Icon::new(DOCUMENT_ICON, theme::TEXT), "Open");
        let open = action_button("open-document", open_label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open(&opened, App::open_with_system, cx);
            }))
            .aria_label(format!("Open {name}"))
            .text_sm();
        let revealed = document.clone();
        let reveal_label = SharedString::from("Show in folder");
        let reveal = icon_button("show-in-folder", FOLDER_ICON, reveal_label.clone())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open(&revealed, App::reveal_path, cx);
            }))
            .aria_label(format!("Show {name} in its folder"))
            .tooltip(tooltip(reveal_label))
            .px_2()
            .border_1()
            .border_color(rgb(theme::BORDER));

        table_row(("result", index), name.clone())
            .aria_description(format!("{score}. {chunks}. {title}. {path}"))
            .track_focus(&found.focus)
            .child(Icon::new(DOCUMENT_ICON, theme::MUTED_TEXT))
            .child(row_text(render_name(&document.name), location, chunks))
            .child(render_score(document.score))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    // Both buttons are as high as the one with text.
                    .items_stretch()
                    .gap_2()
                    .child(open)
                    .child(reveal),
            )
    }
}

impl Render for Results {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_focus(window, cx);
        let rows: Vec<_> = self
            .found
            .iter()
            .enumerate()
            .map(|(index, found)| self.render_result(index, found, cx).into_any_element())
            .collect();
        let count = if rows.is_empty() {
            "No documents found".into()
        } else {
            counted(rows.len(), "document")
        };
        let error = self.error.clone().map(|error| {
            div()
                .id("results-error")
                .role(Role::Alert)
                .aria_label(error.clone())
                .flex_shrink_0()
                .px_4()
                .py_2()
                .child(error_message(error))
        });
        div()
            .flex()
            .flex_col()
            .size_full()
            .children(error)
            .child(
                div()
                    .flex_shrink_0()
                    .px_4()
                    .py_2()
                    .text_sm()
                    .text_color(rgb(theme::MUTED_TEXT))
                    .child(count),
            )
            .child(
                div()
                    .id("results")
                    .role(Role::List)
                    .aria_label("Documents")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows),
            )
    }
}

/// The query that was sent, with `controls` to its right in the same box.
pub fn render_query(
    query: &SharedString,
    controls: AnyElement,
    window: &Window,
) -> impl IntoElement + use<> {
    let sent = query_box()
        .flex()
        .items_start()
        .gap_4()
        .px_4()
        .py(px(SENT_BOX_PADDING_Y))
        .child(
            div()
                .id("query")
                .role(Role::Label)
                .aria_label(query.clone())
                .flex_1()
                .min_w_0()
                .max_h(sent_query_max_height(window.viewport_size().height))
                .overflow_y_scroll()
                .text_sm()
                .py(px(SENT_QUERY_PADDING_Y))
                .line_height(px(SENT_QUERY_LINE_HEIGHT))
                .child(query.clone()),
        )
        .child(controls);
    div().flex_shrink_0().px_4().pt_4().pb_2().child(sent)
}

/// The file name stands out from its subfolder, which is cut off first.
fn render_name(name: &str) -> impl IntoElement + use<> {
    let (folder, file) = split_name(name);
    let folder = (!folder.is_empty()).then(|| {
        div()
            .min_w_0()
            .truncate()
            .text_color(rgb(theme::MUTED_TEXT))
            .child(SharedString::from(folder))
    });
    let file = div()
        .flex_shrink_0()
        .max_w_full()
        .truncate()
        .child(SharedString::from(file));
    div().flex().min_w_0().children(folder).child(file)
}

/// Splits a document's name into its subfolder, with the separator, and its file name.
fn split_name(name: &str) -> (&str, &str) {
    let file_start = name
        .rfind(MAIN_SEPARATOR)
        .map_or(0, |index| index + MAIN_SEPARATOR.len_utf8());
    name.split_at(file_start)
}

/// A bar makes it visible how much better some results are than others. It has one
/// color, as scores don't say whether a result is right.
fn render_score(score: f32) -> impl IntoElement {
    let bar = div()
        .w(px(SCORE_BAR_WIDTH))
        .h(px(SCORE_BAR_HEIGHT))
        .rounded_full()
        .bg(rgb(theme::SELECTED))
        .child(
            div()
                .w(px(SCORE_BAR_WIDTH * score))
                .h_full()
                .rounded_full()
                .bg(rgb(theme::ACCENT)),
        );
    let text = div()
        .w(px(SCORE_TEXT_WIDTH))
        .text_sm()
        .text_right()
        .child(describe_score(score));
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .child(bar)
        .child(text)
}

/// The box around the query, which looks the same before and after it's sent.
pub fn query_box() -> Div {
    div()
        .rounded_xl()
        .border(px(BOX_BORDER_WIDTH))
        .border_color(rgb(theme::HOVERED))
        .bg(rgb(theme::SELECTED))
}

/// How high the sent query can be within its box. Leaves room for at least one line.
fn sent_query_max_height(window_height: Pixels) -> Pixels {
    let one_line = px(SENT_QUERY_LINE_HEIGHT + 2.0 * SENT_QUERY_PADDING_Y);
    let around_text = px(2.0 * (SENT_BOX_PADDING_Y + BOX_BORDER_WIDTH));
    (window_height * SENT_QUERY_MAX_HEIGHT - around_text).max(one_line)
}

fn describe_score(score: f32) -> String {
    const PERCENT: f32 = 100.0;
    format!("{:.0}%", score * PERCENT)
}

fn describe_chunks(document: &DocumentMatch) -> String {
    let (matching, count) = (document.matching_chunks, document.chunk_count);
    let chunks = counted(count, "chunk");
    let verb = if matching == 1 { "matches" } else { "match" };
    format!("{matching} of {chunks} {verb}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sent_queries_take_up_a_tenth_of_the_window_with_their_box_but_at_least_one_line() {
        assert_eq!(sent_query_max_height(px(720.0)), px(54.0));
        assert_eq!(sent_query_max_height(px(100.0)), px(28.0));
    }

    #[test]
    fn names_are_split_after_the_last_folder() {
        let name = ["reports", "2026", "summary.md"].join(std::path::MAIN_SEPARATOR_STR);
        let (folder, file) = split_name(&name);
        assert_eq!(file, "summary.md");
        assert_eq!(format!("{folder}{file}"), name);
        assert_eq!(split_name("summary.md"), ("", "summary.md"));
    }

    #[test]
    fn results_say_how_well_they_match() {
        let describe = |matching_chunks, chunk_count| {
            describe_chunks(&DocumentMatch {
                directory: String::new(),
                name: String::new(),
                score: 0.0,
                matching_chunks,
                chunk_count,
            })
        };
        assert_eq!(describe(4, 12), "4 of 12 chunks match");
        assert_eq!(describe(1, 1), "1 of 1 chunk matches");
        assert_eq!(describe(0, 2), "0 of 2 chunks match");
        assert_eq!(describe_score(0.816), "82%");
    }
}
