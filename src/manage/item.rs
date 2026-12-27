use std::rc::Rc;

use gpui::{
    App, ClickEvent, InteractiveElement, IntoElement, ParentElement, RenderOnce, Rgba, Role,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, rgb,
};
use jiff::tz::TimeZone;

use super::{
    DATE_TIME_FORMAT,
    catalog::{Catalog, Check, Progress},
    tag::tag_badge,
};
use crate::{
    controls::{ClickListener, Icon, Label, action_button, locked_button},
    documents::ScanError,
    store::{ItemRecord, Status},
    theme,
};

pub const MAX_TAGS: usize = 5;

const ENABLED_ICON: &[u8] = include_bytes!("../../assets/icons/folder-check.svg");
const DISABLED_ICON: &[u8] = include_bytes!("../../assets/icons/folder-x.svg");
const NOT_MOUNTED_ICON: &[u8] = include_bytes!("../../assets/icons/unplug.svg");
const OPEN_ICON: &[u8] = include_bytes!("../../assets/icons/folder-open.svg");
const EDIT_ICON: &[u8] = include_bytes!("../../assets/icons/pencil.svg");
const PROCESSING_ICON: &[u8] = include_bytes!("../../assets/icons/loader-circle.svg");

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Enabled => "Enabled",
            Status::Idle => "Idle",
            Status::Disabled => "Disabled",
        }
    }

    /// The status after pressing the button on a directory's row.
    pub fn toggled(self) -> Self {
        match self {
            Status::Enabled | Status::Idle => Status::Disabled,
            // Like new items, it starts out idle.
            Status::Disabled => Status::Idle,
        }
    }

    /// What the button that leads to [`Self::toggled`] says.
    fn toggle_label(self) -> &'static str {
        match self {
            Status::Enabled | Status::Idle => "Disable",
            Status::Disabled => "Re-enable",
        }
    }

    fn color(self) -> u32 {
        match self {
            Status::Enabled => theme::STATUS_ENABLED,
            Status::Idle => theme::STATUS_IDLE,
            Status::Disabled => theme::STATUS_DISABLED,
        }
    }

    /// The icon for a directory with this status.
    pub fn icon(self) -> Icon {
        let data = match self {
            Status::Enabled | Status::Idle => ENABLED_ICON,
            Status::Disabled => DISABLED_ICON,
        };
        Icon::new(data, self.color())
    }
}

/// A row of the table.
#[derive(IntoElement)]
pub struct Item {
    record: Rc<ItemRecord>,
    tag_colors: Vec<Rgba>,
    check: Option<Check>,
    /// Only while the item is processed, which locks the buttons that change it.
    progress: Option<Progress>,
    on_process: ClickListener,
    on_open: ClickListener,
    on_edit: ClickListener,
    on_toggle: ClickListener,
}

impl Item {
    /// `on_process` is called to process the item, `on_open` to open its folder,
    /// `on_edit` to edit it, and `on_toggle` to disable it or to enable it again.
    pub fn new(
        record: Rc<ItemRecord>,
        catalog: &Catalog,
        on_process: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_edit: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        let tag_colors = record.tags.iter().map(|tag| catalog.tag_color(tag));
        Self {
            tag_colors: tag_colors.collect(),
            check: catalog.check(&record.path).cloned(),
            progress: catalog.progress(&record.path),
            record,
            on_process: Box::new(on_process),
            on_open: Box::new(on_open),
            on_edit: Box::new(on_edit),
            on_toggle: Box::new(on_toggle),
        }
    }
}

/// Describes the documents of an item in a line, and tells whether something is
/// wrong.
fn describe_documents(
    record: &ItemRecord,
    check: Option<&Check>,
    progress: Option<Progress>,
) -> (String, bool) {
    match progress {
        Some(Progress { total: 0, .. }) => return ("Looking for documents…".into(), false),
        Some(Progress { done, total }) => {
            return (format!("Processing {done} of {total} documents"), false);
        }
        None => {}
    }
    if record.status == Status::Disabled {
        return ("No documents registered while disabled".into(), false);
    }

    let count = counted(record.document_count, "document");
    if let Some(Err(error)) = check {
        let problem = match error {
            ScanError::NotMounted(mount_point) => {
                format!("Drive not mounted: mount {mount_point} to process")
            }
            error => error.to_string(),
        };
        return (format!("{count} · {problem}"), true);
    }

    let mut parts = vec![format!("{count} registered")];
    let mut failed = false;
    match check {
        Some(Ok(pending)) => {
            if pending.new > 0 {
                parts.push(format!("{} not registered", pending.new));
            }
            if pending.deleted > 0 {
                parts.push(format!("{} deleted", pending.deleted));
            }
            if pending.unreadable > 0 {
                let folders = counted(pending.unreadable, "subfolder");
                parts.push(format!("{folders} couldn't be read"));
                failed = true;
            }
        }
        _ => parts.push("Checking…".into()),
    }
    (parts.join(" · "), failed)
}

fn counted(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

impl RenderOnce for Item {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let record = self.record;
        let processing = self.progress.is_some();
        let (documents, failed) = describe_documents(&record, self.check.as_ref(), self.progress);
        let icon = match self.check {
            Some(Err(ScanError::NotMounted(_))) => Icon::new(NOT_MOUNTED_ICON, theme::ERROR),
            _ => record.status.icon(),
        };
        let created_at = record
            .created_at
            .to_zoned(TimeZone::system())
            .strftime(DATE_TIME_FORMAT)
            .to_string();
        let tags = record
            .tags
            .iter()
            .zip(self.tag_colors)
            .take(MAX_TAGS)
            .map(|(tag, color)| tag_badge(tag.clone(), color));
        let title = &record.title;
        let button = |id: &'static str, label: Label, action: &str, on_click: ClickListener| {
            let button = if processing {
                locked_button(id, label)
            } else {
                action_button(id, label).on_click(on_click)
            };
            button.aria_label(format!("{action} {title}")).text_sm()
        };
        let process_button = (record.status == Status::Idle).then(|| {
            let (icon, label) = if processing {
                (
                    Icon::new(PROCESSING_ICON, theme::TEXT).spinning(),
                    "Processing",
                )
            } else {
                (Status::Enabled.icon(), "Process")
            };
            button(
                "process",
                Label::with_icon(icon, label),
                label,
                self.on_process,
            )
        });
        // This changes nothing, so it's never locked.
        let open_label = Label::with_icon(Icon::new(OPEN_ICON, theme::TEXT), "Open");
        let open_button = action_button("open-folder", open_label)
            .on_click(self.on_open)
            .aria_label(format!("Open folder of {title}"))
            .text_sm();
        let edit_label = Label::with_icon(Icon::new(EDIT_ICON, theme::TEXT), "Edit");
        let edit_button = button("edit", edit_label, "Edit", self.on_edit);
        let toggle_action = record.status.toggle_label();
        let toggle_label = Label::with_icon(record.status.toggled().icon(), toggle_action);
        let toggle_button = button(
            "toggle-disabled",
            toggle_label,
            toggle_action,
            self.on_toggle,
        );
        let status = if processing {
            "Processing"
        } else {
            record.status.label()
        };

        div()
            .id(record.path.clone())
            .role(Role::ListItem)
            .aria_label(record.title.clone())
            .aria_description(format!("{status}. {documents}"))
            .flex()
            // Lists don't stretch their rows.
            .w_full()
            .flex_shrink_0()
            .items_center()
            .gap_4()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(icon)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            // Tags go below the title rather than squeeze it.
                            .flex_wrap()
                            .items_center()
                            .gap_x_2()
                            .gap_y_1()
                            .child(div().max_w_full().truncate().child(record.title.clone()))
                            .children(tags),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(theme::MUTED_TEXT))
                            .child(record.path.clone()),
                    )
                    .child(
                        div()
                            // Problems have to be readable in full.
                            .when(!failed, |documents| documents.truncate())
                            .text_sm()
                            .text_color(rgb(if failed {
                                theme::ERROR
                            } else {
                                theme::MUTED_TEXT
                            }))
                            .child(documents),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_sm()
                    .text_color(rgb(theme::MUTED_TEXT))
                    .child(created_at),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .children(process_button)
                    .child(open_button)
                    .child(edit_button)
                    .child(toggle_button),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manage::catalog::Pending;

    #[test]
    fn documents_are_described_in_every_state() {
        let mut record = ItemRecord {
            title: "Title".into(),
            path: "/mnt/a".into(),
            tags: Vec::new(),
            created_at: "2026-12-01T00:00:00Z".parse().unwrap(),
            status: Status::Idle,
            document_count: 1,
            mount_point: None,
        };
        let describe =
            |check: Option<Check>, progress| describe_documents(&record, check.as_ref(), progress);
        let not_mounted = Some(Err(ScanError::NotMounted("/mnt".into())));
        let pending = Pending {
            new: 2,
            deleted: 3,
            unreadable: 0,
        };
        let unreadable = Pending {
            unreadable: 1,
            ..Pending::default()
        };
        let progress = |done, total| Some(Progress { done, total });
        let registered = "1 document registered";
        for (check, progress, expected, failed) in [
            (None, None, format!("{registered} · Checking…"), false),
            (Some(Ok(Pending::default())), None, registered.into(), false),
            (
                Some(Ok(pending)),
                None,
                format!("{registered} · 2 not registered · 3 deleted"),
                false,
            ),
            (
                Some(Ok(unreadable)),
                None,
                format!("{registered} · 1 subfolder couldn't be read"),
                true,
            ),
            (
                not_mounted.clone(),
                None,
                "1 document · Drive not mounted: mount /mnt to process".into(),
                true,
            ),
            (None, progress(0, 0), "Looking for documents…".into(), false),
            (
                not_mounted,
                progress(4, 9),
                "Processing 4 of 9 documents".into(),
                false,
            ),
        ] {
            assert_eq!(describe(check, progress), (expected, failed));
        }

        record.status = Status::Disabled;
        assert!(!describe_documents(&record, None, None).1);
    }
}
