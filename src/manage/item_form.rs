use std::path::Path;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, PathPromptOptions, Render, Rgba, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, rgb,
};
use jiff::Timestamp;

use super::{
    catalog::Catalog,
    item::MAX_TAGS,
    tag::{TagOption, tag_badge},
};
use crate::{
    controls::{Icon, Label, TAB_INDEX, action_button, error_message, primary_button},
    documents::check_directory,
    store::{ItemRecord, Status, Tag},
    text_input::{Confirm, TextInput},
    theme,
};

const FORM_WIDTH: f32 = 340.0;
const TAG_LIST_MAX_HEIGHT: f32 = 200.0;
const SWATCH_SIZE: f32 = 20.0;

const ADD_ICON: &[u8] = include_bytes!("../../assets/icons/plus.svg");

/// Emitted when the item was saved or the form was cancelled.
pub struct FormClosed;

/// The sidebar for adding an item, or for editing one.
pub struct ItemForm {
    catalog: Entity<Catalog>,
    focus_handle: FocusHandle,
    /// Path of the item being edited, or nothing when adding one.
    editing: Option<SharedString>,
    title: Entity<TextInput>,
    /// Only used when adding an item, as paths can't be changed.
    path: Entity<TextInput>,
    tags: Vec<SharedString>,
    /// Open while a tag is being created.
    new_tag: Option<NewTag>,
    error: Option<SharedString>,
}

struct NewTag {
    name: Entity<TextInput>,
    description: Entity<TextInput>,
    color: u32,
    error: Option<SharedString>,
}

impl EventEmitter<FormClosed> for ItemForm {}

impl ItemForm {
    pub fn new(catalog: Entity<Catalog>, cx: &mut Context<Self>) -> Self {
        cx.observe(&catalog, |_, _, cx| cx.notify()).detach();
        Self {
            catalog,
            focus_handle: cx.focus_handle(),
            editing: None,
            title: cx.new(|cx| TextInput::new("Title", "Quarterly reports", cx)),
            path: cx.new(|cx| TextInput::new("Directory path", "/path/to/directory", cx)),
            tags: Vec::new(),
            new_tag: None,
            error: None,
        }
    }

    /// Starts with the title and tags of `item`, to change them.
    pub fn edit(
        catalog: Entity<Catalog>,
        item: &ItemRecord,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let form = Self::new(catalog, cx);
        form.title.update(cx, |input, cx| {
            input.set_text(item.title.clone(), window, cx)
        });
        Self {
            editing: Some(item.path.clone()),
            tags: item.tags.clone(),
            ..form
        }
    }

    /// Path of the item being edited, or nothing when adding one.
    pub fn editing(&self) -> Option<&SharedString> {
        self.editing.as_ref()
    }

    pub fn focus_first_field(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.title.focus_handle(cx), cx);
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let title = trimmed(&self.title, cx);
        let path = trimmed(&self.path, cx);
        let tags = self.tags.clone();
        let saved = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            match &self.editing {
                Some(path) => catalog.edit_item(path, title, tags),
                None => {
                    let item = ItemRecord {
                        title,
                        path,
                        tags,
                        created_at: Timestamp::now(),
                        // Every item starts out idle, until it's scanned.
                        status: Status::Idle,
                        document_count: 0,
                        mount_point: None,
                    };
                    // Paths can't be corrected later, so refuse wrong ones.
                    catalog
                        .check_new_item(&item)
                        .and_then(|()| {
                            check_directory(Path::new(item.path.as_str()), None)
                                .map_err(|error| error.to_string().into())
                        })
                        .and_then(|()| catalog.add_item(item))
                }
            }
        });
        match saved {
            Ok(()) => cx.emit(FormClosed),
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            // The channel only closes without an answer when the app quits.
            let Ok(result) = paths.await else { return };
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(paths) => {
                        if let Some(path) = paths.and_then(|paths| paths.into_iter().next()) {
                            let path = path.to_string_lossy().into_owned();
                            this.path
                                .update(cx, |input, cx| input.set_text(path, window, cx));
                        }
                    }
                    Err(error) => {
                        this.error = Some(format!("Couldn't open the picker: {error}").into())
                    }
                }
                cx.notify();
            })
            // The form may have been closed in the meantime.
            .ok();
        })
        .detach();
    }

    fn toggle_tag(&mut self, name: SharedString, cx: &mut Context<Self>) {
        self.error = None;
        if let Some(index) = self.tags.iter().position(|tag| *tag == name) {
            self.tags.remove(index);
        } else if self.tags.len() < MAX_TAGS {
            self.tags.push(name);
        } else {
            self.error = Some(format!("Choose up to {MAX_TAGS} tags").into());
        }
        cx.notify();
    }

    fn start_new_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tag_count = self.catalog.read(cx).tags().len();
        let name = cx.new(|cx| TextInput::new("Tag name", "Name", cx));
        window.focus(&name.focus_handle(cx), cx);
        self.new_tag = Some(NewTag {
            name,
            description: cx.new(|cx| TextInput::new("Tag description", "Short description", cx)),
            color: theme::TAG_COLORS[tag_count % theme::TAG_COLORS.len()],
            error: None,
        });
        cx.notify();
    }

    fn close_new_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_tag = None;
        // The focused field is gone, so keep the focus within the form.
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Adds the new tag to the catalog and to this item.
    fn create_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new_tag) = &mut self.new_tag else {
            return;
        };
        let name = trimmed(&new_tag.name, cx);
        let tag = Tag {
            name: name.clone(),
            description: trimmed(&new_tag.description, cx),
            color: rgb(new_tag.color),
        };
        let added = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            catalog.add_tag(tag)
        });
        match added {
            Ok(()) => {
                self.close_new_tag(window, cx);
                self.toggle_tag(name, cx);
            }
            Err(error) => {
                new_tag.error = Some(error);
                cx.notify();
            }
        }
    }

    fn render_path(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        if let Some(path) = &self.editing {
            return div().child(path.clone());
        }
        div()
            .flex()
            .gap_2()
            .child(div().flex_1().min_w_0().child(self.path.clone()))
            .child(
                action_button("browse", "Browse")
                    .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
            )
    }

    fn render_tags(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        // Takes the place of the list, so that it's visible without scrolling.
        if let Some(new_tag) = &self.new_tag {
            return self.render_new_tag(new_tag, cx).into_any_element();
        }

        let catalog = self.catalog.read(cx);
        let chosen: Vec<_> = self
            .tags
            .iter()
            .map(|name| tag_badge(name.clone(), catalog.tag_color(name)))
            .collect();
        let tags = catalog.tags().to_vec();
        let options = tags.into_iter().map(|tag| {
            let name = tag.name.clone();
            let selected = self.tags.contains(&name);
            let toggle = cx.listener(move |this, _, _, cx| this.toggle_tag(name.clone(), cx));
            TagOption::new(tag, selected, toggle)
        });
        let list = div()
            .id("form-tags")
            .role(Role::ListBox)
            .aria_label("Tags")
            .flex()
            .flex_col()
            .gap_1()
            .max_h(px(TAG_LIST_MAX_HEIGHT))
            .overflow_y_scroll()
            .children(options);
        let icon = Icon::new(ADD_ICON, theme::TEXT);
        let new_tag = action_button("new-tag", Label::with_icon(icon, "New tag"))
            .justify_center()
            .on_click(cx.listener(|this, _, window, cx| this.start_new_tag(window, cx)));

        div()
            .flex()
            .flex_col()
            .gap_2()
            // Above the list, where an error message can't push it out of view.
            .child(new_tag)
            .when(!chosen.is_empty(), |tags| {
                tags.child(div().flex().flex_wrap().gap_1().children(chosen))
            })
            .child(list)
            .into_any_element()
    }

    fn render_new_tag(&self, new_tag: &NewTag, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let swatches = theme::TAG_COLORS.into_iter().map(|color| {
            let selected = color == new_tag.color;
            let label = format!("Color #{color:06x}");
            div()
                .id(("swatch", color as usize))
                .role(Role::RadioButton)
                .aria_label(label)
                .aria_selected(selected)
                .tab_index(TAB_INDEX)
                .size(px(SWATCH_SIZE))
                .rounded_full()
                .cursor_pointer()
                .border_2()
                .border_color(if selected {
                    rgb(theme::TEXT)
                } else {
                    Rgba::default()
                })
                .focus_visible(|style| style.border_color(rgb(theme::ACCENT)))
                .bg(rgb(color))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(new_tag) = &mut this.new_tag {
                        new_tag.color = color;
                    }
                    cx.notify();
                }))
        });

        div()
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.create_tag(window, cx)))
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(theme::BORDER))
            .child(new_tag.name.clone())
            .child(new_tag.description.clone())
            .child(div().flex().flex_wrap().gap_2().children(swatches))
            .children(new_tag.error.clone().map(error_message))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(action_button("cancel-tag", "Cancel").on_click(
                        cx.listener(|this, _, window, cx| this.close_new_tag(window, cx)),
                    ))
                    .child(
                        primary_button("create-tag", "Create tag").on_click(
                            cx.listener(|this, _, window, cx| this.create_tag(window, cx)),
                        ),
                    ),
            )
    }
}

fn trimmed(input: &Entity<TextInput>, cx: &App) -> SharedString {
    input.read(cx).text().trim().to_owned().into()
}

fn field(label: impl Into<SharedString>, control: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_color(rgb(theme::MUTED_TEXT)).child(label.into()))
        .child(control)
}

impl Render for ItemForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (heading, submit_label) = match self.editing {
            Some(_) => ("Edit item", "Save"),
            None => ("Add item", "Add item"),
        };
        let tags_label = format!("Tags ({} of {MAX_TAGS})", self.tags.len());

        div()
            .id("item-form")
            .role(Role::Form)
            .aria_label(heading)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.submit(cx)))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(FORM_WIDTH))
            .h_full()
            .border_l_1()
            .border_color(rgb(theme::BORDER))
            .bg(rgb(theme::SIDEBAR_BACKGROUND))
            .text_sm()
            .child(
                div()
                    .id("fields")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    .p_4()
                    .overflow_y_scroll()
                    .child(div().text_lg().child(heading))
                    .child(field("Title", self.title.clone()))
                    .child(field("Directory path", self.render_path(cx)))
                    .child(field(tags_label, self.render_tags(cx))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .border_t_1()
                    .border_color(rgb(theme::BORDER))
                    .when_some(self.error.clone(), |footer, error| {
                        footer.child(error_message(error))
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                action_button("cancel-item", "Cancel")
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FormClosed))),
                            )
                            .child(
                                primary_button("submit-item", submit_label)
                                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                            ),
                    ),
            )
    }
}
