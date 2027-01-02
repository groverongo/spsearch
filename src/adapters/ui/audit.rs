//! The page with what the user did. Processing and searches open to show each of
//! their steps.

use std::{ops::Range, rc::Rc};

use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ListAlignment,
    ListState, ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled,
    Window, div, list, prelude::FluentBuilder, px, rgb,
};

use super::{
    controls::{
        ICON_SIZE, Icon, LIST_OVERDRAW, ROWS_LEFT_TO_LOAD_MORE, TAB_INDEX, TIME_WIDTH,
        action_button, alert, counted, local_time, local_time_as, preview, replace_rows,
        reveal_with_neighbors, table_row, tooltip,
    },
    theme,
};
use crate::{
    application::Catalog,
    domain::{ActionId, ActionKind, Outcome, SavedAction, TraceEvent, describe_duration},
};

/// Both are fixed, so that they line up in all rows. This fits "#99999".
const ID_WIDTH: f32 = 56.0;
/// Fits "Started processing".
const KIND_WIDTH: f32 = 136.0;
/// Lines the steps up with the kind of the action, past the chevron and the id.
const TRACE_INDENT: f32 = ICON_SIZE + ID_WIDTH;
/// Fits "23:59:59".
const STEP_TIME_WIDTH: f32 = 72.0;
const STEP_TIME_FORMAT: &str = "%H:%M:%S";
/// How many steps are shown at each end of a long trace until the user asks
/// for all of them, as the list draws each row in one piece.
const STEPS_AT_EACH_END: usize = 20;
const COLLAPSED_ICON: &[u8] = include_bytes!("../../../assets/icons/chevron-right.svg");
const EXPANDED_ICON: &[u8] = include_bytes!("../../../assets/icons/chevron-down.svg");
const RUNNING_ICON: &[u8] = include_bytes!("../../../assets/icons/loader-circle.svg");

pub struct Audit {
    catalog: Entity<Catalog>,
    /// One for each action that the catalog has loaded.
    rows: Vec<Row>,
    list: ListState,
    /// Why older actions couldn't be loaded. It isn't tried again until the user
    /// asks for that.
    load_error: Option<SharedString>,
    /// Whether loading more is about to start.
    is_loading: bool,
    /// To notice when the focus moves to another row.
    last_focus: Option<FocusHandle>,
}

struct Row {
    id: ActionId,
    kind: &'static str,
    /// The start of the name, on one line, as queries can be long.
    name: SharedString,
    path: Option<SharedString>,
    time: SharedString,
    /// Lets the keyboard scroll the list, and open the steps of the job.
    focus: FocusHandle,
    /// Whether the action started a job with steps to show.
    traced: bool,
    expanded: bool,
    /// Whether all steps are shown, rather than those at both ends.
    shows_all: bool,
    /// How many steps there were, and how it went, when the row was last
    /// measured. The list has to measure it again when they change.
    measured: Option<(usize, Outcome)>,
    /// Why its steps couldn't be loaded.
    trace_error: Option<SharedString>,
}

impl Row {
    fn new(saved: &SavedAction, cx: &mut Context<Audit>) -> Self {
        let action = &saved.action;
        Self {
            id: saved.id,
            kind: describe_kind(action.kind),
            name: preview(&action.name).into(),
            path: action.path.as_ref().map(SharedString::from),
            time: local_time(action.created_at).into(),
            focus: cx.focus_handle().tab_index(TAB_INDEX).tab_stop(true),
            traced: matches!(action.kind, ActionKind::StartProcessing | ActionKind::Ask),
            expanded: false,
            shows_all: false,
            measured: None,
            trace_error: None,
        }
    }
}

/// Has the list measure the row at `index` again, as its height changed.
fn measure_again(list: &ListState, index: usize, row: &Row) {
    replace_rows(list, index..index + 1, [Some(row.focus.clone())]);
}

fn describe_kind(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::CreateItem => "Created item",
        ActionKind::StartProcessing => "Started processing",
        ActionKind::EditItem => "Updated item",
        ActionKind::DisableItem => "Disabled item",
        ActionKind::EnableItem => "Enabled item",
        ActionKind::CreateTag => "Created tag",
        ActionKind::Ask => "Made a query",
        ActionKind::KeepDocuments => "Kept changed documents as they were",
    }
}

/// How the outcome of a job is told, and its color.
fn describe_outcome(outcome: Outcome) -> (&'static str, u32) {
    match outcome {
        Outcome::Running => ("Running", theme::STATUS_IDLE),
        Outcome::Succeeded => ("Succeeded", theme::STATUS_ENABLED),
        Outcome::Failed => ("Failed", theme::ERROR),
        Outcome::Stopped => ("Stopped", theme::MUTED_TEXT),
        Outcome::Unfinished => ("Didn't finish", theme::STATUS_IDLE),
    }
}

impl Audit {
    pub fn new(catalog: Entity<Catalog>, cx: &mut Context<Self>) -> Self {
        cx.observe(&catalog, |_, _, cx| cx.notify()).detach();
        Self {
            catalog,
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(LIST_OVERDRAW)),
            load_error: None,
            is_loading: false,
            last_focus: None,
        }
    }

    /// Opens the steps of `action`, loading older actions until it's found,
    /// and moves the focus to it.
    pub fn reveal(&mut self, action: ActionId, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            // Actions come with the last one first, so none is left to find
            // once one before it is loaded.
            while catalog.actions().last().is_none_or(|last| last.id > action)
                && catalog.has_more_actions()
            {
                catalog.load_actions()?;
            }
            Ok::<_, String>(catalog.actions().iter().any(|saved| saved.id == action))
        });
        let error = match found {
            Ok(true) => None,
            Ok(false) => Some(format!("Audit #{} isn't there anymore", action.0)),
            Err(error) => Some(error),
        };
        if let Some(error) = error {
            self.load_error = Some(error.into());
            return cx.notify();
        }
        self.update_rows(cx);
        let Some(index) = self.rows.iter().position(|row| row.id == action) else {
            return;
        };
        if !self.rows[index].expanded {
            self.toggle(index, cx);
        }
        self.list.scroll_to_reveal_item(index);
        window.focus(&self.rows[index].focus, cx);
        cx.notify();
    }

    /// Adds rows for actions that the catalog has loaded or saved since the last
    /// time. It only adds them at both ends.
    fn update_rows(&mut self, cx: &mut Context<Self>) {
        let actions = self.catalog.read(cx).actions();
        if actions.len() == self.rows.len() {
            return;
        }
        let actions = actions.to_vec();
        let first = self.rows.first().map(|row| row.id);
        let new = first
            .and_then(|first| actions.iter().position(|saved| saved.id == first))
            .unwrap_or(0);
        let (new, rest) = actions.split_at(new);
        let older = &rest[self.rows.len()..];
        let end = self.rows.len();
        self.insert_rows(end, older, cx);
        self.insert_rows(0, new, cx);
    }

    fn insert_rows(&mut self, at: usize, actions: &[Rc<SavedAction>], cx: &mut Context<Self>) {
        let rows: Vec<_> = actions.iter().map(|saved| Row::new(saved, cx)).collect();
        let focus = rows.iter().map(|row| Some(row.focus.clone()));
        replace_rows(&self.list, at..at, focus);
        self.rows.splice(at..at, rows);
    }

    /// Has the list measure open rows again whose jobs had more steps or ended
    /// since they were drawn.
    fn update_traces(&mut self, cx: &App) {
        let catalog = self.catalog.read(cx);
        let open = self.rows.iter_mut().enumerate();
        for (index, row) in open.filter(|(_, row)| row.expanded) {
            let now = catalog
                .trace(row.id)
                .zip(catalog.trace_outcome(row.id))
                .map(|(trace, outcome)| (trace.events.len(), outcome));
            if now != row.measured {
                row.measured = now;
                measure_again(&self.list, index, row);
            }
        }
    }

    /// Opens or closes the steps of the row at `index`, loading them first.
    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(index) else {
            return;
        };
        if !row.traced {
            return;
        }
        row.expanded = !row.expanded;
        row.measured = None;
        if row.expanded {
            let id = row.id;
            let loaded = self.catalog.update(cx, |catalog, _| catalog.load_trace(id));
            self.rows[index].trace_error = loaded.err().map(SharedString::from);
        }
        measure_again(&self.list, index, &self.rows[index]);
        cx.notify();
    }

    fn show_all_steps(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get_mut(index) {
            row.shows_all = true;
            measure_again(&self.list, index, row);
            cx.notify();
        }
    }

    /// Loads older actions once the current frame is drawn, if there are any.
    fn load_more(&mut self, window: &Window, cx: &mut Context<Self>) {
        let has_more = self.catalog.read(cx).has_more_actions();
        if self.is_loading || self.load_error.is_some() || !has_more {
            return;
        }
        self.is_loading = true;
        cx.defer_in(window, |this, _, cx| {
            this.is_loading = false;
            let loaded = this.catalog.update(cx, |catalog, cx| {
                cx.notify();
                catalog.load_actions()
            });
            this.load_error = loaded.err().map(SharedString::from);
            cx.notify();
        });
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
        let mut rows = self.rows.iter();
        if let Some(index) = rows.position(|row| row.focus.is_focused(window)) {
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
        let id = format!("#{}", row.id.0);
        let path = row.path.as_ref().map(|path| format!("{path}. "));
        let description = format!("{}{id}. {}", path.unwrap_or_default(), row.time);
        let detail = |width: f32| {
            div()
                .w(px(width))
                .flex_shrink_0()
                .text_sm()
                .text_color(rgb(theme::MUTED_TEXT))
        };
        let chevron = match (row.traced, row.expanded) {
            (false, _) => div().w(px(ICON_SIZE)).flex_shrink_0().into_any_element(),
            (true, false) => Icon::new(COLLAPSED_ICON, theme::MUTED_TEXT).into_any_element(),
            (true, true) => Icon::new(EXPANDED_ICON, theme::MUTED_TEXT).into_any_element(),
        };
        let header = table_row(("action", index), format!("{}: {}", row.kind, row.name))
            .aria_description(description)
            .track_focus(&row.focus)
            .focus_visible(|style| style.bg(rgb(theme::SELECTED)))
            .when_some(row.path.clone(), |element, path| {
                element.tooltip(tooltip(path))
            })
            .when(row.traced, |element| {
                element
                    .aria_expanded(row.expanded)
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::HOVERED)))
                    // Enter and Space on the focused row count as clicks too.
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(index, cx)))
            })
            .child(chevron)
            .child(detail(ID_WIDTH).child(id))
            .child(detail(KIND_WIDTH).child(row.kind))
            .child(div().flex_1().min_w_0().truncate().child(row.name.clone()))
            .child(detail(TIME_WIDTH).text_right().child(row.time.clone()));
        if !row.expanded {
            return header.into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(header)
            .child(self.render_trace(index, cx))
            .into_any_element()
    }

    /// The steps of the job of the open row at `index`.
    fn render_trace(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[index];
        let panel = div()
            .id(("trace", index))
            .role(Role::List)
            .aria_label(format!("Steps of {}", row.kind))
            .flex()
            .flex_col()
            .w_full()
            .gap_1()
            .py_2()
            .pr_4()
            .pl(px(TRACE_INDENT))
            .bg(rgb(theme::SIDEBAR_BACKGROUND))
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .text_sm();
        if let Some(error) = row.trace_error.clone() {
            return panel
                .child(div().text_color(rgb(theme::ERROR)).child(error))
                .into_any_element();
        }
        let catalog = self.catalog.read(cx);
        let (Some(trace), Some(outcome)) = (catalog.trace(row.id), catalog.trace_outcome(row.id))
        else {
            return panel.into_any_element();
        };
        if trace.events.is_empty() {
            return panel
                .child(
                    div()
                        .text_color(rgb(theme::MUTED_TEXT))
                        .child("No steps were kept for this"),
                )
                .into_any_element();
        }

        let (label, color) = describe_outcome(outcome);
        let steps = counted(trace.events.len(), "step");
        // Without how long it took, if the clock of the computer went back.
        let summary_text = match trace.elapsed() {
            Some(elapsed) => format!("{steps} in {}", describe_duration(elapsed)),
            None => steps,
        };
        let summary = div()
            .flex()
            .items_center()
            .gap_2()
            .when(outcome == Outcome::Running, |summary| {
                summary.child(Icon::new(RUNNING_ICON, color).spinning())
            })
            .child(div().text_color(rgb(color)).child(label))
            .child(div().text_color(rgb(theme::MUTED_TEXT)).child(summary_text));
        let save_error = catalog
            .trace_save_error()
            .map(|error| div().text_color(rgb(theme::ERROR)).child(error.to_owned()));

        let events = &trace.events;
        let (first, last) = shown_steps(events.len(), row.shows_all);
        let hidden = events.len() - first.len() - last.len();
        let steps = |range: Range<usize>| range.map(|at| render_step(at, &events[at]));
        let show_all = (hidden > 0).then(|| {
            let label = format!("Show {} more", counted(hidden, "step"));
            action_button(("show-all-steps", index), SharedString::from(label))
                .text_sm()
                .on_click(cx.listener(move |this, _, _, cx| this.show_all_steps(index, cx)))
        });
        panel
            .child(summary)
            .children(save_error)
            .children(steps(first))
            .children(show_all.map(|button| div().py_1().child(button)))
            .children(steps(last))
            .into_any_element()
    }
}

/// Which of the `len` steps of a trace are shown, at its start and at its end.
/// All of them are, if `shows_all` or there aren't many more than are shown at
/// each end.
fn shown_steps(len: usize, shows_all: bool) -> (Range<usize>, Range<usize>) {
    if shows_all || len <= 2 * STEPS_AT_EACH_END {
        (0..len, len..len)
    } else {
        (0..STEPS_AT_EACH_END, len - STEPS_AT_EACH_END..len)
    }
}

/// The step at `index` in its trace.
fn render_step(index: usize, event: &TraceEvent) -> impl IntoElement + use<> {
    let color = if event.kind.is_problem() {
        theme::ERROR
    } else {
        theme::TEXT
    };
    let time = local_time_as(event.created_at, STEP_TIME_FORMAT);
    div()
        .id(("step", index))
        .role(Role::ListItem)
        .aria_label(format!("{time}: {}", event.message))
        .flex()
        .gap_2()
        .child(
            div()
                .w(px(STEP_TIME_WIDTH))
                .flex_shrink_0()
                .text_color(rgb(theme::MUTED_TEXT))
                .child(time),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(rgb(color))
                .child(event.message.clone()),
        )
}

impl Render for Audit {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_rows(cx);
        self.update_traces(cx);
        self.follow_focus(window, cx);
        let is_empty = self.rows.is_empty();
        if is_empty {
            self.load_more(window, cx);
        }
        let has_more = self.catalog.read(cx).has_more_actions();
        let rows = list(
            self.list.clone(),
            cx.processor(|this, index, window, cx| this.render_row(index, window, cx)),
        );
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
            .children(load_error)
            .when(is_empty && !has_more, |page| {
                page.child(
                    div()
                        .p_4()
                        .text_color(rgb(theme::MUTED_TEXT))
                        .child("Nothing yet. What you do in Ask and Manage will be listed here"),
                )
            })
            .when(!is_empty, |page| {
                page.child(
                    div()
                        .id("audit")
                        .role(Role::List)
                        .aria_label("What you did")
                        .flex_1()
                        .min_h_0()
                        .child(rows.size_full()),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_traces_show_both_ends_until_all_are_asked_for() {
        const ENDS: usize = 2 * STEPS_AT_EACH_END;
        // Nothing is hidden when there is no more than fits at both ends.
        assert_eq!(shown_steps(0, false), (0..0, 0..0));
        assert_eq!(shown_steps(ENDS, false), (0..ENDS, ENDS..ENDS));
        // One more, and the middle is left out.
        let (first, last) = shown_steps(ENDS + 1, false);
        assert_eq!(first, 0..STEPS_AT_EACH_END);
        assert_eq!(last, STEPS_AT_EACH_END + 1..ENDS + 1);
        assert_eq!(ENDS + 1 - first.len() - last.len(), 1);
        // Asking for all of them shows all.
        assert_eq!(shown_steps(500, true), (0..500, 500..500));
    }
}
