use std::rc::Rc;

use gpui::{
    App, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, rgb,
};
use jiff::{Timestamp, tz::TimeZone};

use super::DATE_TIME_FORMAT;
use crate::{controls::Icon, theme};

const MAX_VISIBLE_TAGS: usize = 5;

const ENABLED_ICON: &[u8] = include_bytes!("../../assets/icons/circle-check.svg");
const DISABLED_ICON: &[u8] = include_bytes!("../../assets/icons/circle-x.svg");
const ENABLED_ROW_ICON: &[u8] = include_bytes!("../../assets/icons/folder-check.svg");
const DISABLED_ROW_ICON: &[u8] = include_bytes!("../../assets/icons/folder-x.svg");

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Enabled,
    /// Enabled, but idle.
    Idle,
    Disabled,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Enabled => "Enabled",
            Status::Idle => "Idle",
            Status::Disabled => "Disabled",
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

pub struct ItemRecord {
    pub title: SharedString,
    /// Path of the item's directory, which identifies the item.
    pub path: SharedString,
    pub tags: Vec<SharedString>,
    pub created_at: Timestamp,
    pub status: Status,
}

/// A row of the table.
#[derive(IntoElement)]
pub struct Item {
    record: Rc<ItemRecord>,
}

impl Item {
    pub fn new(record: Rc<ItemRecord>) -> Self {
        Self { record }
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
        let tags = record.tags.iter().take(MAX_VISIBLE_TAGS).map(|tag| {
            div()
                .flex_shrink_0()
                .px_2()
                .rounded_full()
                .bg(rgb(theme::BADGE_BACKGROUND))
                .text_xs()
                .child(tag.clone())
        });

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
                            .items_center()
                            .gap_2()
                            .child(div().min_w_0().truncate().child(record.title.clone()))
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
    }
}
