//! The page with notifications about processing and searches, until the user
//! dismisses them.

use std::{collections::HashSet, iter, rc::Rc};

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement,
    ListAlignment, ListState, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, list, prelude::FluentBuilder, px, rgb,
};

use super::{
    controls::{
        Icon, LIST_OVERDRAW, ROWS_LEFT_TO_LOAD_MORE, TAB_INDEX, action_button, alert, icon_button,
        local_time, replace_rows, reveal_with_neighbors, row_text, table_row, tooltip,
    },
    theme,
};
use crate::{
    application::Catalog,
    domain::{ActionId, NotificationId, NotificationKind, SavedNotification},
};

const PROCESSED_ICON: &[u8] = include_bytes!("../../../assets/icons/folder-check.svg");
const PROCESSING_FAILED_ICON: &[u8] = include_bytes!("../../../assets/icons/folder-x.svg");
const SEARCH_ICON: &[u8] = include_bytes!("../../../assets/icons/search.svg");
const DISMISS_ICON: &[u8] = include_bytes!("../../../assets/icons/x.svg");

pub struct Inbox {
    catalog: Entity<Catalog>,
    /// One for each notification that the catalog has loaded, in the same order.
    rows: Vec<Row>,
    list: ListState,
    /// Why older notifications couldn't be loaded. It isn't tried again until
    /// the user asks for that.
    load_error: Option<SharedString>,
    /// Why the last notification couldn't be dismissed.
    dismiss_error: Option<SharedString>,
    /// Whether loading more is about to start.
    is_loading: bool,
    /// To notice when the focus moves to another row.
    last_focus: Option<FocusHandle>,
}

/// Asks for the Audit page to show the steps of this action.
pub struct OpenAudit(pub ActionId);

impl EventEmitter<OpenAudit> for Inbox {}

struct Row {
    id: NotificationId,
    kind: NotificationKind,
    message: SharedString,
    /// The action that led to it, if it knows, which the audit lists.
    action: Option<ActionId>,
    time: SharedString,
    /// Lets the keyboard go through the list, and reach the dismiss button.
    focus: FocusHandle,
}

impl Row {
    fn new(saved: &SavedNotification, cx: &mut Context<Inbox>) -> Self {
        let notification = &saved.notification;
        Self {
            id: saved.id,
            kind: notification.kind,
            message: notification.message.clone().into(),
            action: notification.action,
            time: local_time(notification.created_at).into(),
            focus: cx.focus_handle().tab_index(TAB_INDEX).tab_stop(true),
        }
    }
}

/// How the kind is told to screen readers, and the icon and color that show it.
fn describe_kind(kind: NotificationKind) -> (&'static str, &'static [u8], u32) {
    match kind {
        NotificationKind::Processed => ("Processed", PROCESSED_ICON, theme::STATUS_ENABLED),
        NotificationKind::ProcessingFailed(_) => {
            ("Processing failed", PROCESSING_FAILED_ICON, theme::ERROR)
        }
        NotificationKind::Searched => ("Searched", SEARCH_ICON, theme::TEXT),
        NotificationKind::SearchFailed => ("Search failed", SEARCH_ICON, theme::ERROR),
    }
}

impl Inbox {
    pub fn new(catalog: Entity<Catalog>, cx: &mut Context<Self>) -> Self {
        cx.observe(&catalog, |_, _, cx| cx.notify()).detach();
        Self {
            catalog,
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(LIST_OVERDRAW)),
            load_error: None,
            dismiss_error: None,
            is_loading: false,
            last_focus: None,
        }
    }

    /// Makes the rows match the notifications that the catalog has loaded. Those
    /// dismissed since the last time are removed, and others are only added at
    /// both ends.
    fn update_rows(&mut self, cx: &mut Context<Self>) {
        let notifications = self.catalog.read(cx).notifications();
        let ids = notifications.iter().map(|saved| saved.id);
        if ids.eq(self.rows.iter().map(|row| row.id)) {
            return;
        }
        let notifications = notifications.to_vec();

        let kept: HashSet<_> = notifications.iter().map(|saved| saved.id).collect();
        let mut index = 0;
        while index < self.rows.len() {
            if kept.contains(&self.rows[index].id) {
                index += 1;
            } else {
                replace_rows(&self.list, index..index + 1, iter::empty());
                self.rows.remove(index);
            }
        }

        let first = self.rows.first().map(|row| row.id);
        let new = first
            .and_then(|first| notifications.iter().position(|saved| saved.id == first))
            .unwrap_or(0);
        let (new, rest) = notifications.split_at(new);
        let older = &rest[self.rows.len()..];
        let end = self.rows.len();
        self.insert_rows(end, older, cx);
        self.insert_rows(0, new, cx);
    }

    fn insert_rows(
        &mut self,
        at: usize,
        notifications: &[Rc<SavedNotification>],
        cx: &mut Context<Self>,
    ) {
        let rows: Vec<_> = notifications
            .iter()
            .map(|saved| Row::new(saved, cx))
            .collect();
        let focus = rows.iter().map(|row| Some(row.focus.clone()));
        replace_rows(&self.list, at..at, focus);
        self.rows.splice(at..at, rows);
    }

    /// Loads older notifications once the current frame is drawn, if there are
    /// any.
    fn load_more(&mut self, window: &Window, cx: &mut Context<Self>) {
        let has_more = self.catalog.read(cx).has_more_notifications();
        if self.is_loading || self.load_error.is_some() || !has_more {
            return;
        }
        self.is_loading = true;
        cx.defer_in(window, |this, _, cx| {
            this.is_loading = false;
            let loaded = this.catalog.update(cx, |catalog, cx| {
                cx.notify();
                catalog.load_notifications()
            });
            this.load_error = loaded.err().map(SharedString::from);
            cx.notify();
        });
    }

    fn dismiss(&mut self, id: NotificationId, cx: &mut Context<Self>) {
        let dismissed = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            catalog.dismiss_notification(id)
        });
        self.dismiss_error = dismissed.err().map(SharedString::from);
        cx.notify();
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
        let (kind, icon, color) = describe_kind(row.kind);
        let audit = row.action.map(|action| format!("Audit #{}", action.0));
        let description = match &audit {
            Some(audit) => format!("{audit}. {}", row.time),
            None => row.time.to_string(),
        };
        let audit_link = row.action.zip(audit).map(|(action, audit)| {
            div()
                .id(("open-audit", index))
                .role(Role::Link)
                .aria_label(format!("Open {audit} with its steps"))
                .tab_index(TAB_INDEX)
                .cursor_pointer()
                .text_color(rgb(theme::ACCENT))
                .hover(|style| style.underline())
                .focus_visible(|style| style.underline())
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenAudit(action))))
                .child(audit)
        });
        let id = row.id;
        let dismiss_label = SharedString::from("Dismiss");
        let dismiss = icon_button(("dismiss", index), DISMISS_ICON, dismiss_label.clone())
            .p_1()
            .tooltip(tooltip(dismiss_label))
            .on_click(cx.listener(move |this, _, _, cx| this.dismiss(id, cx)));
        table_row(("notification", index), format!("{kind}: {}", row.message))
            .aria_description(description)
            .track_focus(&row.focus)
            .focus_visible(|style| style.bg(rgb(theme::SELECTED)))
            .child(Icon::new(icon, color))
            .child(row_text(
                div().child(row.message.clone()),
                div().children(audit_link),
                row.time.clone(),
            ))
            .child(dismiss)
            .into_any_element()
    }
}

impl Render for Inbox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_rows(cx);
        self.follow_focus(window, cx);
        let is_empty = self.rows.is_empty();
        if is_empty {
            self.load_more(window, cx);
        }
        let has_more = self.catalog.read(cx).has_more_notifications();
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
        let dismiss_error = self
            .dismiss_error
            .clone()
            .map(|error| alert("dismiss-error", error));
        div()
            .flex()
            .flex_col()
            .size_full()
            .children(load_error)
            .children(dismiss_error)
            .when(is_empty && !has_more, |page| {
                page.child(
                    div().p_4().text_color(rgb(theme::MUTED_TEXT)).child(
                        "Nothing here. You'll find out here how processing and searches end",
                    ),
                )
            })
            .when(!is_empty, |page| {
                page.child(
                    div()
                        .id("inbox")
                        .role(Role::List)
                        .aria_label("Notifications")
                        .flex_1()
                        .min_h_0()
                        .child(rows.size_full()),
                )
            })
    }
}
