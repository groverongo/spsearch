//! The page for changing how the app works.

use gpui::{
    AppContext, Context, Div, Entity, Focusable, InteractiveElement, IntoElement, ParentElement,
    Render, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, rgb,
};

use super::{
    controls::{action_button, error_message, field, primary_button},
    text_input::{Confirm, TextInput},
    theme,
};
use crate::{application::Catalog, domain::RESULT_LIMITS};

const CONTENT_MAX_WIDTH: f32 = 560.0;

pub struct Settings {
    catalog: Entity<Catalog>,
    /// Only holds a key while it's being entered. The saved one is never shown.
    api_key: Entity<TextInput>,
    /// Why the key couldn't be saved or removed.
    error: Option<SharedString>,
    result_limit: Entity<TextInput>,
    /// Why the number of documents couldn't be saved.
    result_limit_error: Option<SharedString>,
}

impl Settings {
    pub fn new(catalog: Entity<Catalog>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&catalog, |_, _, cx| cx.notify()).detach();
        let limit = catalog.read(cx).result_limit().to_string();
        let result_limit = cx.new(|cx| {
            let mut input = TextInput::new("Documents to return", "Enter a number", cx);
            input.set_text(limit, window, cx);
            input
        });
        Self {
            catalog,
            api_key: cx.new(|cx| TextInput::new("Gemini API key", "Enter a key", cx).hidden()),
            error: None,
            result_limit,
            result_limit_error: None,
        }
    }

    fn save_api_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.api_key.read(cx).text().to_owned();
        self.change_api_key(|catalog| catalog.set_api_key(&key), window, cx);
    }

    fn remove_api_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_api_key(Catalog::remove_api_key, window, cx);
    }

    fn change_api_key(
        &mut self,
        change: impl FnOnce(&mut Catalog) -> Result<(), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            change(catalog)
        });
        self.error = changed.err().map(SharedString::from);
        if self.error.is_none() {
            self.api_key
                .update(cx, |input, cx| input.set_text("", window, cx));
        }
        // The button that was clicked may disappear.
        window.focus(&self.api_key.focus_handle(cx), cx);
        cx.notify();
    }

    fn save_result_limit(&mut self, cx: &mut Context<Self>) {
        let limit = self.result_limit.read(cx).text().to_owned();
        let saved = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            catalog.set_result_limit(&limit)
        });
        self.result_limit_error = saved.err().map(SharedString::from);
        cx.notify();
    }

    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let limit = self.catalog.read(cx).result_limit();
        let (first, last) = (RESULT_LIMITS.start(), RESULT_LIMITS.end());
        let status = format!(
            "Ask shows up to {limit} of the documents that fit best. You can enter a number \
             from {first} to {last}."
        );
        let save = primary_button("save-result-limit", "Save")
            .on_click(cx.listener(|this, _, _, cx| this.save_result_limit(cx)));
        let input = div()
            .flex()
            .gap_2()
            .child(div().flex_1().min_w_0().child(self.result_limit.clone()))
            .child(save);

        group("search", "Search")
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.save_result_limit(cx)))
            .child(field("Documents to return", input))
            .child(div().text_color(rgb(theme::MUTED_TEXT)).child(status))
            .when_some(self.result_limit_error.clone(), |group, error| {
                group.child(error_message(error))
            })
    }

    fn render_gemini(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let has_key = self.catalog.read(cx).has_api_key();
        let status = if has_key {
            "A key is saved. Enter another one to replace it."
        } else {
            "No key is saved. The app uses GEMINI_API_KEY from the environment or .env, if it's set."
        };
        let save = primary_button("save-api-key", "Save")
            .on_click(cx.listener(|this, _, window, cx| this.save_api_key(window, cx)));
        let remove = has_key.then(|| {
            action_button("remove-api-key", "Remove")
                .on_click(cx.listener(|this, _, window, cx| this.remove_api_key(window, cx)))
        });
        let input = div()
            .flex()
            .gap_2()
            .child(div().flex_1().min_w_0().child(self.api_key.clone()))
            .child(save)
            .children(remove);

        group("gemini", "Gemini")
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.save_api_key(window, cx)))
            .child(field("API key", input))
            .child(div().text_color(rgb(theme::MUTED_TEXT)).child(status))
            .when_some(self.error.clone(), |section, error| {
                section.child(error_message(error))
            })
    }
}

/// Settings that belong together, in a box.
fn group(id: &'static str, heading: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Form)
        .aria_label(heading)
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded_md()
        .border_1()
        .border_color(rgb(theme::BORDER))
        .child(div().text_base().child(heading))
}

/// A part of the page with a heading.
fn section(heading: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(div().text_lg().child(heading))
}

impl Render for Settings {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("settings")
            .size_full()
            .overflow_y_scroll()
            .p_4()
            .text_sm()
            .child(
                div().max_w(px(CONTENT_MAX_WIDTH)).child(
                    section("Semantic")
                        .child(self.render_gemini(cx))
                        .child(self.render_search(cx)),
                ),
            )
    }
}
