use std::rc::Rc;

use gpui::{
    App, ClickEvent, InteractiveElement, IntoElement, ParentElement, RenderOnce, Rgba, Role,
    StatefulInteractiveElement, Styled, Window, div, rgb,
};
use jiff::tz::TimeZone;

use super::{DATE_TIME_FORMAT, catalog::Catalog, tag::tag_badge};
use crate::{
    controls::{ClickListener, Icon, Label, action_button},
    store::{ItemRecord, Status},
    theme,
};

pub const MAX_TAGS: usize = 5;

const ENABLED_ICON: &[u8] = include_bytes!("../../assets/icons/circle-check.svg");
const DISABLED_ICON: &[u8] = include_bytes!("../../assets/icons/circle-x.svg");
const ENABLED_ROW_ICON: &[u8] = include_bytes!("../../assets/icons/folder-check.svg");
const DISABLED_ROW_ICON: &[u8] = include_bytes!("../../assets/icons/folder-x.svg");
const EDIT_ICON: &[u8] = include_bytes!("../../assets/icons/pencil.svg");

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

    /// The icon for the status itself, as shown on the filters.
    pub fn icon(self) -> Icon {
        let data = match self {
            Status::Enabled | Status::Idle => ENABLED_ICON,
            Status::Disabled => DISABLED_ICON,
        };
        Icon::new(data, self.color())
    }

    /// The icon for a directory with this status.
    fn row_icon(self) -> Icon {
        let data = match self {
            Status::Enabled | Status::Idle => ENABLED_ROW_ICON,
            Status::Disabled => DISABLED_ROW_ICON,
        };
        Icon::new(data, self.color())
    }
}

/// A row of the table.
#[derive(IntoElement)]
pub struct Item {
    record: Rc<ItemRecord>,
    tag_colors: Vec<Rgba>,
    on_edit: ClickListener,
    on_toggle: ClickListener,
}

impl Item {
    /// `on_edit` is called to edit the item, and `on_toggle` to disable it or
    /// to enable it again.
    pub fn new(
        record: Rc<ItemRecord>,
        catalog: &Catalog,
        on_edit: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        let tag_colors = record.tags.iter().map(|tag| catalog.tag_color(tag));
        Self {
            tag_colors: tag_colors.collect(),
            record,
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
        let edit_button = action_button(
            "edit",
            Label::with_icon(Icon::new(EDIT_ICON, theme::TEXT), "Edit"),
        )
        .aria_label(format!("Edit {}", record.title))
        .text_sm()
        .on_click(self.on_edit);
        let toggle_label = record.status.toggle_label();
        let toggle_button = action_button(
            "toggle-disabled",
            Label::with_icon(record.status.toggled().icon(), toggle_label),
        )
        .aria_label(format!("{toggle_label} {}", record.title))
        .text_sm()
        .on_click(self.on_toggle);

        div()
            .id(record.path.clone())
            .role(Role::ListItem)
            .aria_label(record.title.clone())
            .aria_description(record.status.label())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_4()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(rgb(theme::BORDER))
            .child(record.status.row_icon())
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
                    .child(edit_button)
                    .child(toggle_button),
            )
    }
}
