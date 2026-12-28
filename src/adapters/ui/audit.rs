//! The page with what the user did.

use std::rc::Rc;

use gpui::{
    AnyElement, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ListAlignment,
    ListState, ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled,
    Window, div, list, prelude::FluentBuilder, px, rgb,
};

use super::{
    controls::{
        LIST_OVERDRAW, ROWS_LEFT_TO_LOAD_MORE, TAB_INDEX, TIME_WIDTH, action_button, alert,
        local_time, preview, replace_rows, reveal_with_neighbors, table_row, tooltip,
    },
    theme,
};
use crate::{
    application::Catalog,
    domain::{ActionId, ActionKind, SavedAction},
};

/// Both are fixed, so that they line up in all rows. This fits "#99999".
const ID_WIDTH: f32 = 56.0;
/// Fits "Started processing".
const KIND_WIDTH: f32 = 136.0;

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
    /// Lets the keyboard scroll the list. There is nothing to open.
    focus: FocusHandle,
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
        }
    }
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
        table_row(("action", index), format!("{}: {}", row.kind, row.name))
            .aria_description(description)
            .track_focus(&row.focus)
            .focus_visible(|style| style.bg(rgb(theme::SELECTED)))
            .when_some(row.path.clone(), |element, path| {
                element.tooltip(tooltip(path))
            })
            .child(detail(ID_WIDTH).child(id))
            .child(detail(KIND_WIDTH).child(row.kind))
            .child(div().flex_1().min_w_0().truncate().child(row.name.clone()))
            .child(detail(TIME_WIDTH).text_right().child(row.time.clone()))
            .into_any_element()
    }
}

impl Render for Audit {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_rows(cx);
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
