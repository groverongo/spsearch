use std::rc::Rc;

use gpui::{
    App, ClickEvent, InteractiveElement, IntoElement, ParentElement, RenderOnce, Rgba, Role,
    StatefulInteractiveElement, Styled, Window, div, rgb,
};
use jiff::tz::TimeZone;

use super::{DATE_TIME_FORMAT, catalog::Catalog, tag::tag_badge};
use crate::{
    controls::{ClickListener, Icon, Label, action_button, locked_button},
    store::{ItemRecord, Status},
    theme,
};

pub const MAX_TAGS: usize = 5;

const ENABLED_ICON: &[u8] = include_bytes!("../../assets/icons/folder-check.svg");
const DISABLED_ICON: &[u8] = include_bytes!("../../assets/icons/folder-x.svg");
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
    /// Locks the buttons.
    processing: bool,
    on_process: ClickListener,
    on_edit: ClickListener,
    on_toggle: ClickListener,
}

impl Item {
    /// `on_process` is called to process the item, `on_edit` to edit it, and
    /// `on_toggle` to disable it or to enable it again.
    pub fn new(
        record: Rc<ItemRecord>,
        catalog: &Catalog,
        on_process: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_edit: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        let tag_colors = record.tags.iter().map(|tag| catalog.tag_color(tag));
        Self {
            tag_colors: tag_colors.collect(),
            processing: catalog.is_processing(&record.path),
            record,
            on_process: Box::new(on_process),
            on_edit: Box::new(on_edit),
            on_toggle: Box::new(on_toggle),
        }
    }
}

impl RenderOnce for Item {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let record = self.record;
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
            let button = if self.processing {
                locked_button(id, label)
            } else {
                action_button(id, label).on_click(on_click)
            };
            button.aria_label(format!("{action} {title}")).text_sm()
        };
        let process_button = (record.status == Status::Idle).then(|| {
            let (icon, label) = if self.processing {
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
        let status = if self.processing {
            "Processing"
        } else {
            record.status.label()
        };

        div()
            .id(record.path.clone())
            .role(Role::ListItem)
            .aria_label(record.title.clone())
            .aria_description(status)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_4()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(record.status.icon())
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
                    .child(edit_button)
                    .child(toggle_button),
            )
    }
}
