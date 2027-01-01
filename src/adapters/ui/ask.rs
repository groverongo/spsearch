//! The page for finding documents by what they're about.

use gpui::{
    App, AppContext, AsyncApp, Context, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Task, WeakEntity, Window, div, px, rgb, svg,
};
use jiff::{Timestamp, Zoned};

use super::{
    controls::{ICON_SIZE, Icon, Label, action_button, error_message, primary_button},
    results::{Results, query_box, render_query},
    text_input::{Confirm, TextInput},
    theme,
};
use crate::{
    application::{Catalog, QueryJob},
    domain::{ActionId, DocumentMatch},
};

/// How much of the window's height the query can take up while it's written.
const INPUT_MAX_HEIGHT: f32 = 0.4;
const FORM_MAX_WIDTH: f32 = 656.0;
/// Space below the form, which looks too low when it's exactly in the middle.
const FORM_RAISE: f32 = 80.0;
const GREETING_ICON_SIZE: f32 = 32.0;
const NOON: i8 = 12;
const EVENING_START: i8 = 18;
const SEARCH_ICON: &[u8] = include_bytes!("../../../assets/icons/search.svg");
const NEW_ICON: &[u8] = include_bytes!("../../../assets/icons/plus.svg");
const DONE_ICON: &[u8] = include_bytes!("../../../assets/icons/check.svg");
const IN_PROGRESS_ICON: &[u8] = include_bytes!("../../../assets/icons/loader-circle.svg");

pub struct Ask {
    catalog: Entity<Catalog>,
    input: Entity<TextInput>,
    state: State,
    /// Why the last search failed, or couldn't be saved in the history or the
    /// audit.
    error: Option<SharedString>,
    /// Has the focus once the input is gone, so that Tab continues from here.
    focus: FocusHandle,
}

enum State {
    /// The user is writing the query.
    Composing,
    Searching {
        query: SharedString,
        sent_at: Timestamp,
        /// How the audit lists it, if that could be saved.
        action: Option<ActionId>,
        step: Step,
        /// Dropping it cancels the search.
        _task: Task<()>,
    },
    Done {
        query: SharedString,
        results: Entity<Results>,
    },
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
        // Closing the window drops the search, which then never ends otherwise.
        cx.on_release(|this: &mut Self, cx| this.cancel_search(cx))
            .detach();
        Self {
            catalog,
            input,
            state: State::Composing,
            error: None,
            focus: cx.focus_handle(),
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
        let sent_at = Timestamp::now();
        let recorded = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            catalog.record_search(&query, sent_at)
        });
        // Searching is still useful if this fails.
        let action = match recorded {
            Ok(action) => Some(action),
            Err(error) => {
                self.error = Some(error.into());
                None
            }
        };
        let task = cx.spawn_in(window, async move |this, cx| {
            let found = Self::find(&this, job, cx).await;
            this.update_in(cx, |this, window, cx| this.finish(found, window, cx))
                // The app may have quit in the meantime.
                .ok();
        });
        self.state = State::Searching {
            query: query.into(),
            sent_at,
            action,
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

    /// Moves on to the `next` step, after keeping in the audit that the one
    /// before it ended.
    fn start_step(&mut self, next: Step, cx: &mut Context<Self>) {
        if let State::Searching { step, action, .. } = &mut self.state {
            let action = *action;
            *step = next;
            self.catalog.update(cx, |catalog, cx| {
                cx.notify();
                match next {
                    Step::Analyzing => {}
                    Step::Comparing => catalog.search_analyzed(action),
                    Step::Selecting => catalog.search_compared(action),
                }
            });
            cx.notify();
        }
    }

    /// Keeps in the audit that the search going on, if there is one, was
    /// cancelled. Its task still has to be dropped.
    fn cancel_search(&self, cx: &mut App) {
        if let State::Searching { action, .. } = &self.state {
            let action = *action;
            self.catalog.update(cx, |catalog, cx| {
                cx.notify();
                catalog.cancel_search(action);
            });
        }
    }

    /// Shows the result of a search and saves it in the history. If it failed, the
    /// user can change the query and try again.
    fn finish(
        &mut self,
        found: Result<Vec<DocumentMatch>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let State::Searching {
            query,
            sent_at,
            action,
            ..
        } = &self.state
        else {
            return;
        };
        let (query, sent_at, action) = (query.clone(), *sent_at, *action);
        match found {
            Ok(found) => {
                let saved = self.catalog.update(cx, |catalog, cx| {
                    cx.notify();
                    catalog.record_query(&query, sent_at, &found, action)
                });
                // The results are still useful if this fails. Otherwise, there
                // may be an error from when the search started.
                if let Err(error) = saved {
                    self.error = Some(error.into());
                }
                let results = cx.new(|cx| Results::new(self.catalog.clone(), found, cx));
                self.state = State::Done { query, results };
            }
            Err(error) => {
                let notified = self.catalog.update(cx, |catalog, cx| {
                    cx.notify();
                    catalog.record_search_failure(&query, action, &error)
                });
                self.error = Some(match notified {
                    Ok(()) => error.into(),
                    Err(notify_error) => format!("{error}. {notify_error}").into(),
                });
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
        self.cancel_search(cx);
        self.state = State::Composing;
        self.error = None;
        self.input
            .update(cx, |input, cx| input.set_text("", window, cx));
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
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
            // Wraps rather than leaving the field.
            .min_w_0()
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
                    // The button moves below the hint if they don't fit side by side.
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(hint)
                    .child(search.ml_auto()),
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
            .child(div().min_w_0().child(greeting));
        div()
            .id("ask-form")
            .role(Role::Form)
            .aria_label("Ask")
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.search(window, cx)))
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .overflow_y_scroll()
            .px_4()
            .pb(px(FORM_RAISE))
            .child(
                div()
                    // Centers the form, but keeps its top in view if it's too high
                    // for the window.
                    .my_auto()
                    .flex_shrink_0()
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

impl Render for Ask {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (query, content) = match &self.state {
            State::Composing => return self.render_form(window, cx).into_any_element(),
            State::Searching { query, step, .. } => (query, render_steps(*step).into_any_element()),
            State::Done { query, results } => {
                let results = div().flex_1().min_h_0().child(results.clone());
                (query, results.into_any_element())
            }
        };
        let label = Label::with_icon(Icon::new(NEW_ICON, theme::TEXT), "New");
        let new = action_button("new-query", label)
            .on_click(cx.listener(|this, _, window, cx| this.start_over(window, cx)))
            .aria_label("New request")
            // The usual color is the same as the box's background.
            .border_color(rgb(theme::HOVERED))
            .text_sm();
        let error = self.render_error();
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .child(render_query(query, new.into_any_element(), window))
            .children(error.map(|error| div().px_4().py_2().child(error)))
            .child(content)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greetings_fit_the_time_of_day() {
        assert_eq!(greeting(0), "Good morning");
        assert_eq!(greeting(12), "Good afternoon");
        assert_eq!(greeting(18), "Good evening");
    }
}
