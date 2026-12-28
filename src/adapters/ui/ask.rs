//! The page for finding documents by what they're about.

use std::path::{MAIN_SEPARATOR, Path};

use gpui::{
    App, AppContext, AsyncApp, Context, Div, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Task, WeakEntity, Window, div, px, rgb, svg,
};
use jiff::Zoned;

use super::{
    controls::{
        ICON_SIZE, Icon, Label, action_button, counted, error_message, icon_button, primary_button,
        row_text, table_row, tooltip,
    },
    text_input::{Confirm, TextInput},
    theme,
};
use crate::{
    application::{Catalog, QueryJob},
    domain::DocumentMatch,
};

/// How much of the window's height the query can take up while it's written.
const INPUT_MAX_HEIGHT: f32 = 0.4;
/// The same once it was sent, to leave room for the results.
const SENT_QUERY_MAX_HEIGHT: f32 = 0.1;
const SENT_QUERY_LINE_HEIGHT: f32 = 20.0;
const SENT_QUERY_PADDING_Y: f32 = 4.0;
/// Between the box around the sent query and its contents.
const SENT_BOX_PADDING_Y: f32 = 8.0;
const BOX_BORDER_WIDTH: f32 = 1.0;
const FORM_MAX_WIDTH: f32 = 656.0;
/// Space below the form, which looks too low when it's exactly in the middle.
const FORM_RAISE: f32 = 80.0;
const GREETING_ICON_SIZE: f32 = 32.0;
const NOON: i8 = 12;
const EVENING_START: i8 = 18;
/// Fixed, so that the scores of all rows line up.
const SCORE_BAR_WIDTH: f32 = 64.0;
const SCORE_BAR_HEIGHT: f32 = 4.0;
/// Fits "100%".
const SCORE_TEXT_WIDTH: f32 = 40.0;

const SEARCH_ICON: &[u8] = include_bytes!("../../../assets/icons/search.svg");
const NEW_ICON: &[u8] = include_bytes!("../../../assets/icons/plus.svg");
const DONE_ICON: &[u8] = include_bytes!("../../../assets/icons/check.svg");
const IN_PROGRESS_ICON: &[u8] = include_bytes!("../../../assets/icons/loader-circle.svg");
const DOCUMENT_ICON: &[u8] = include_bytes!("../../../assets/icons/file-text.svg");
const FOLDER_ICON: &[u8] = include_bytes!("../../../assets/icons/folder-open.svg");

pub struct Ask {
    catalog: Entity<Catalog>,
    input: Entity<TextInput>,
    state: State,
    /// Why the last search failed, or a document couldn't be opened.
    error: Option<SharedString>,
    /// Has the focus once the input is gone, so that Tab continues from here.
    focus: FocusHandle,
    /// To notice when the focus moves to another result.
    last_focus: Option<FocusHandle>,
    scroll: ScrollHandle,
}

enum State {
    /// The user is writing the query.
    Composing,
    Searching {
        query: SharedString,
        step: Step,
        /// Dropping it cancels the search.
        _task: Task<()>,
    },
    Done {
        query: SharedString,
        results: Vec<Found>,
    },
}

struct Found {
    document: DocumentMatch,
    /// Contains the focus while one of the row's buttons has it.
    focus: FocusHandle,
}

/// What a search is doing, in this order.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Step {
    Analyzing,
    Comparing,
    Selecting,
}

impl Step {
    const ALL: [Step; 3] = [Step::Analyzing, Step::Comparing, Step::Selecting];

    fn label(self) -> &'static str {
        match self {
            Step::Analyzing => "Analyzing your request",
            Step::Comparing => "Walking through your documents",
            Step::Selecting => "Selecting relevant documents",
        }
    }
}

impl Ask {
    pub fn new(catalog: Entity<Catalog>, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextInput::new("Your request", "What are you looking for?", cx)
                .multiline(INPUT_MAX_HEIGHT)
                .frameless()
        });
        Self {
            catalog,
            input,
            state: State::Composing,
            error: None,
            focus: cx.focus_handle(),
            last_focus: None,
            scroll: ScrollHandle::new(),
        }
    }

    /// Looks for the documents that fit the query best, without blocking.
    fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.input.read(cx).text().trim().to_owned();
        cx.notify();
        let job = match self.catalog.read(cx).query_job(&query) {
            Ok(job) => job,
            Err(error) => {
                self.error = Some(error.into());
                return;
            }
        };
        self.error = None;
        let task = cx.spawn_in(window, async move |this, cx| {
            let found = Self::find(&this, job, cx).await;
            this.update_in(cx, |this, window, cx| this.finish(found, window, cx))
                // The app may have quit in the meantime.
                .ok();
        });
        self.state = State::Searching {
            query: query.into(),
            step: Step::Analyzing,
            _task: task,
        };
        window.focus(&self.focus, cx);
    }

    /// Takes all steps of a search. Errors are messages for the user.
    async fn find(
        this: &WeakEntity<Self>,
        analyze: QueryJob,
        cx: &mut AsyncApp,
    ) -> Result<Vec<DocumentMatch>, String> {
        // Updating only fails once the app has quit, so nobody reads this.
        let has_quit = |_| "The app has quit".to_owned();
        // This mostly waits for the network, and the next one for the disk, so
        // they shouldn't take up the threads that others need.
        let embedding = smol::unblock(analyze).await?;
        let compare = this
            .update(cx, |this, cx| {
                this.start_step(Step::Comparing, cx);
                this.catalog.read(cx).ranking_job(embedding)
            })
            .map_err(has_quit)?;
        let ranking = smol::unblock(compare).await?;
        let limit = this
            .update(cx, |this, cx| {
                this.start_step(Step::Selecting, cx);
                this.catalog.read(cx).result_limit()
            })
            .map_err(has_quit)?;
        let select = cx.background_executor();
        Ok(select.spawn(async move { ranking.select(limit) }).await)
    }

    fn start_step(&mut self, next: Step, cx: &mut Context<Self>) {
        if let State::Searching { step, .. } = &mut self.state {
            *step = next;
            cx.notify();
        }
    }

    /// Shows the result of a search. If it failed, the user can change the query
    /// and try again.
    fn finish(
        &mut self,
        found: Result<Vec<DocumentMatch>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let State::Searching { query, .. } = &self.state else {
            return;
        };
        match found {
            Ok(found) => {
                let results = found.into_iter().map(|document| Found {
                    document,
                    focus: cx.focus_handle(),
                });
                self.scroll = ScrollHandle::new();
                self.state = State::Done {
                    query: query.clone(),
                    results: results.collect(),
                };
            }
            Err(error) => {
                self.error = Some(error.into());
                self.state = State::Composing;
                // Unless the user is doing something else by now.
                if self.focus.contains_focused(window, cx) {
                    window.focus(&self.input.focus_handle(cx), cx);
                }
            }
        }
        cx.notify();
    }

    /// Makes room for another query. Cancels the search if there is one.
    fn start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state = State::Composing;
        self.error = None;
        self.input
            .update(cx, |input, cx| input.set_text("", window, cx));
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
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
        if let State::Done { results, .. } = &self.state
            && let Some(index) = results
                .iter()
                .position(|found| found.focus.contains_focused(window, cx))
        {
            self.scroll.scroll_to_item(index);
        }
    }

    fn render_error(&self) -> Option<impl IntoElement + use<>> {
        self.error.clone().map(|error| {
            div()
                .id("ask-error")
                .role(Role::Alert)
                .aria_label(error.clone())
                .flex_shrink_0()
                .child(error_message(error))
        })
    }

    fn render_form(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let label = Label::with_icon(Icon::new(SEARCH_ICON, theme::TEXT), "Search");
        let search = primary_button("search", label)
            .on_click(cx.listener(|this, _, window, cx| this.search(window, cx)))
            .text_sm();
        let hint = div()
            .text_xs()
            .text_color(rgb(theme::MUTED_TEXT))
            .child("Enter to search · Shift+Enter for a new line");
        let input_focus = self.input.focus_handle(cx);
        let border = if input_focus.is_focused(window) {
            theme::ACCENT
        } else {
            theme::HOVERED
        };
        // Looks like one large field, so clicking anywhere in it has to work.
        let field = query_box()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                // The text and the button take care of their own clicks.
                if !window.default_prevented() {
                    window.focus(&input_focus, cx);
                    window.prevent_default();
                }
            })
            .cursor_text()
            .flex()
            .flex_col()
            .gap_6()
            .p_4()
            .border_color(rgb(border))
            .child(self.input.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(hint)
                    .child(search),
            );
        let greeting = greeting(Zoned::now().hour());
        let heading = div()
            .id("greeting")
            .role(Role::Heading)
            .aria_label(greeting)
            .flex()
            .items_center()
            .justify_center()
            .gap_3()
            .text_3xl()
            .child(
                svg()
                    .data(SEARCH_ICON)
                    .size(px(GREETING_ICON_SIZE))
                    .flex_shrink_0()
                    .text_color(rgb(theme::ACCENT)),
            )
            .child(greeting);
        div()
            .id("ask-form")
            .role(Role::Form)
            .aria_label("Ask")
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.search(window, cx)))
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .px_4()
            .pb(px(FORM_RAISE))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_8()
                    .w_full()
                    .max_w(px(FORM_MAX_WIDTH))
                    .child(heading)
                    .child(field)
                    .children(self.render_error()),
            )
    }

    /// The query that was sent, with a button to write another one.
    fn render_query(
        &self,
        query: &SharedString,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = Label::with_icon(Icon::new(NEW_ICON, theme::TEXT), "New");
        let new = action_button("new-query", label)
            .on_click(cx.listener(|this, _, window, cx| this.start_over(window, cx)))
            .aria_label("New request")
            // The usual color is the same as the box's background.
            .border_color(rgb(theme::HOVERED))
            .text_sm();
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
            .child(new);
        div().flex_shrink_0().px_4().pt_4().pb_2().child(sent)
    }

    fn render_results(
        &self,
        results: &[Found],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let rows: Vec<_> = results
            .iter()
            .enumerate()
            .map(|(index, found)| self.render_result(index, found, cx).into_any_element())
            .collect();
        let count = if rows.is_empty() {
            "No documents found".into()
        } else {
            counted(rows.len(), "document")
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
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
        // The item may have been removed since the search.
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

/// Fits the hour of the day, in local time.
fn greeting(hour: i8) -> &'static str {
    if hour < NOON {
        "Good morning"
    } else if hour < EVENING_START {
        "Good afternoon"
    } else {
        "Good evening"
    }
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

/// Shows which steps are done and which one is in progress.
fn render_steps(current: Step) -> impl IntoElement {
    let steps = Step::ALL.map(|step| {
        let (icon, color) = if step < current {
            let icon = Icon::new(DONE_ICON, theme::STATUS_ENABLED);
            (Some(icon), theme::MUTED_TEXT)
        } else if step == current {
            let icon = Icon::new(IN_PROGRESS_ICON, theme::ACCENT).spinning();
            (Some(icon), theme::TEXT)
        } else {
            (None, theme::MUTED_TEXT)
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_color(rgb(color))
            .child(div().size(px(ICON_SIZE)).flex_shrink_0().children(icon))
            .child(step.label())
    });
    div()
        .id("steps")
        .role(Role::Status)
        .aria_label(current.label())
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .children(steps)
}

/// The box around the query, which looks the same before and after it's sent.
fn query_box() -> Div {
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

impl Render for Ask {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_focus(window, cx);
        let (query, content) = match &self.state {
            State::Composing => return self.render_form(window, cx).into_any_element(),
            State::Searching { query, step, .. } => (query, render_steps(*step).into_any_element()),
            State::Done { query, results } => {
                (query, self.render_results(results, cx).into_any_element())
            }
        };
        let error = self.render_error();
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .child(self.render_query(query, window, cx))
            .children(error.map(|error| div().px_4().py_2().child(error)))
            .child(content)
            .into_any_element()
    }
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
    fn greetings_fit_the_time_of_day() {
        assert_eq!(greeting(0), "Good morning");
        assert_eq!(greeting(12), "Good afternoon");
        assert_eq!(greeting(18), "Good evening");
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
