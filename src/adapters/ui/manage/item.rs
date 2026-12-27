use std::rc::Rc;

use gpui::{
    App, ClickEvent, FocusHandle, InteractiveElement, IntoElement, ParentElement, RenderOnce, Rgba,
    Role, StatefulInteractiveElement, Styled, Window, div, rgb,
};
use jiff::tz::TimeZone;

use super::{
    DATE_TIME_FORMAT,
    tag::{tag_badge, tag_color},
};
use crate::{
    adapters::ui::{
        controls::{ClickListener, Icon, Label, action_button, error_message, locked_button},
        theme,
    },
    application::{Catalog, Check, CheckError},
    domain::{ItemRecord, MAX_TAGS, ScanError, Status},
};

const ENABLED_ICON: &[u8] = include_bytes!("../../../../assets/icons/folder-check.svg");
const DISABLED_ICON: &[u8] = include_bytes!("../../../../assets/icons/folder-x.svg");
const NOT_MOUNTED_ICON: &[u8] = include_bytes!("../../../../assets/icons/unplug.svg");
const OPEN_ICON: &[u8] = include_bytes!("../../../../assets/icons/folder-open.svg");
const EDIT_ICON: &[u8] = include_bytes!("../../../../assets/icons/pencil.svg");
const PROCESSING_ICON: &[u8] = include_bytes!("../../../../assets/icons/loader-circle.svg");

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Enabled => "Enabled",
            Status::Idle => "Idle",
            Status::Disabled => "Disabled",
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
    /// Contains the focus while one of the buttons has it.
    focus: FocusHandle,
    tag_colors: Vec<Rgba>,
    check: Option<Check>,
    /// Locks the buttons that change the item.
    processing: bool,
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
        focus: FocusHandle,
        catalog: &Catalog,
        on_process: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_edit: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        let tag_colors = record.tags.iter().map(|tag| tag_color(catalog, tag));
        Self {
            tag_colors: tag_colors.collect(),
            check: catalog.check(&record.path).cloned(),
            processing: catalog.is_processing(&record.path),
            record,
            focus,
            on_process: Box::new(on_process),
            on_open: Box::new(on_open),
            on_edit: Box::new(on_edit),
            on_toggle: Box::new(on_toggle),
        }
    }
}

/// How many of the documents on disk are registered, as far as that's known.
fn count_documents(registered: usize, check: Option<&Check>) -> String {
    let Some(Ok(pending)) = check else {
        return format!("{registered} registered");
    };
    // Deleted documents are still registered, but no longer on disk.
    let registered = registered.saturating_sub(pending.deleted);
    let total = registered + pending.new;
    let count = format!("{registered} / {total} registered");
    if pending.deleted > 0 {
        format!("{count} · {} deleted", pending.deleted)
    } else {
        count
    }
}

/// Why documents of an item can't be found, if that's the case.
fn describe_problem(check: &Check) -> Option<String> {
    match check {
        Ok(pending) if pending.unreadable == 0 => None,
        Ok(pending) => {
            let files = counted(pending.unreadable, "file");
            let plural = if pending.unreadable == 1 { "" } else { "s" };
            Some(format!("{files} or subfolder{plural} couldn't be read"))
        }
        Err(CheckError::Scan(ScanError::NotMounted(mount_point))) => {
            Some(format!("Drive not mounted: mount {mount_point} to process"))
        }
        Err(CheckError::Scan(error)) => Some(error.to_string()),
        Err(CheckError::Store(message)) => Some(message.to_string()),
    }
}

/// Whether processing would fail right away, as far as that's known. If only the
/// store failed, trying again makes sense.
fn is_unreachable(check: Option<&Check>) -> bool {
    matches!(check, Some(Err(CheckError::Scan(_))))
}

fn status_label(record: &ItemRecord, processing: bool) -> &'static str {
    if processing {
        "Processing"
    } else {
        record.status.label()
    }
}

fn counted(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

impl RenderOnce for Item {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let record = self.record;
        let processing = self.processing;
        let documents = count_documents(record.document_count, self.check.as_ref());
        let problem = self.check.as_ref().and_then(describe_problem);
        let description = [
            Some(status_label(&record, processing)),
            Some(&documents),
            problem.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(". ");
        let icon = match self.check {
            Some(Err(CheckError::Scan(ScanError::NotMounted(_)))) => {
                Icon::new(NOT_MOUNTED_ICON, theme::ERROR)
            }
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
        let button = |id: &'static str,
                      label: Label,
                      action: &str,
                      locked: bool,
                      on_click: ClickListener| {
            let button = if locked {
                locked_button(id, label)
            } else {
                action_button(id, label).on_click(on_click)
            };
            button.aria_label(format!("{action} {title}")).text_sm()
        };
        // Unlocked by the next scan that works, such as when the user returns to
        // the window.
        let process_locked = processing || is_unreachable(self.check.as_ref());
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
                process_locked,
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
        let edit_button = button("edit", edit_label, "Edit", processing, self.on_edit);
        let toggle_action = record.status.toggle_label();
        let toggle_label = Label::with_icon(record.status.toggled().icon(), toggle_action);
        let toggle_button = button(
            "toggle-disabled",
            toggle_label,
            toggle_action,
            processing,
            self.on_toggle,
        );
        div()
            .id(record.path.clone())
            .role(Role::ListItem)
            .aria_label(record.title.clone())
            .aria_description(description)
            .track_focus(&self.focus)
            // Clicking the row itself doesn't take the focus from elsewhere.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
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
                            .flex()
                            .gap_2()
                            .text_sm()
                            .text_color(rgb(theme::MUTED_TEXT))
                            .child(div().min_w_0().truncate().child(record.path.clone()))
                            // Long paths are cut off rather than the count.
                            .child(div().flex_shrink_0().child(documents)),
                    )
                    .children(problem.map(|problem| error_message(problem.into()))),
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
    use crate::application::Pending;

    #[test]
    fn registered_documents_are_counted_out_of_those_on_disk() {
        let pending = |new, deleted| {
            Some(Ok(Pending {
                new,
                deleted,
                unreadable: 0,
            }))
        };
        for (registered, check, expected) in [
            (3, None, "3 registered"),
            (
                3,
                Some(Err(CheckError::Scan(ScanError::NotFound))),
                "3 registered",
            ),
            (0, pending(0, 0), "0 / 0 registered"),
            (3, pending(0, 0), "3 / 3 registered"),
            (3, pending(2, 0), "3 / 5 registered"),
            (3, pending(2, 1), "2 / 4 registered · 1 deleted"),
        ] {
            assert_eq!(count_documents(registered, check.as_ref()), expected);
        }
    }

    #[test]
    fn only_failed_scans_make_a_directory_unreachable() {
        for error in [
            ScanError::NotMounted("/mnt".into()),
            ScanError::NotFound,
            ScanError::Unreadable("Permission denied".into()),
        ] {
            assert!(is_unreachable(Some(&Err(CheckError::Scan(error)))));
        }
        let store_failed = Err(CheckError::Store("Database is locked".into()));
        for check in [None, Some(&Ok(Pending::default())), Some(&store_failed)] {
            assert!(!is_unreachable(check), "{check:?}");
        }
    }

    #[test]
    fn problems_are_described() {
        let unreadable = |unreadable| {
            Ok(Pending {
                unreadable,
                ..Pending::default()
            })
        };
        let failed_scan = |error| Err(CheckError::Scan(error));
        for (check, expected) in [
            (unreadable(0), None),
            (unreadable(1), Some("1 file or subfolder couldn't be read")),
            (
                unreadable(2),
                Some("2 files or subfolders couldn't be read"),
            ),
            (
                failed_scan(ScanError::NotMounted("/mnt".into())),
                Some("Drive not mounted: mount /mnt to process"),
            ),
            (failed_scan(ScanError::NotFound), Some("Folder not found")),
            (
                Err(CheckError::Store("Database is locked".into())),
                Some("Database is locked"),
            ),
        ] {
            assert_eq!(describe_problem(&check).as_deref(), expected);
        }
    }
}
