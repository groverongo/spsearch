//! The page for changing how the app works.

use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Div, Entity, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px, rgb,
};

use super::{
    controls::{action_button, checkbox, error_message, field, primary_button, toggle_button},
    text_input::{Confirm, TextInput},
    theme,
};
use crate::{
    application::Catalog,
    domain::{Format, PARALLEL_EMBEDS, QUERY_BATCH_SIZES, RESULT_LIMITS},
};

const CONTENT_MAX_WIDTH: f32 = 560.0;

pub struct Settings {
    catalog: Entity<Catalog>,
    /// Only holds a key while it's being entered. The saved one is never shown.
    api_key: Entity<TextInput>,
    /// Why the key couldn't be saved or removed.
    error: Option<SharedString>,
    parallel_embeds: NumberField,
    result_limit: NumberField,
    query_batch_size: NumberField,
    /// Why the window close setting couldn't be saved.
    window_error: Option<SharedString>,
    /// Why the document formats couldn't be saved.
    formats_error: Option<SharedString>,
    /// Whether a tray icon is shown. Without one, closing the window quits.
    tray_visible: Rc<dyn Fn() -> bool>,
}

/// A setting that is a number.
#[derive(Clone, Copy)]
enum Number {
    ParallelEmbeds,
    ResultLimit,
    QueryBatchSize,
}

impl Number {
    fn label(self) -> &'static str {
        match self {
            Number::ParallelEmbeds => "Parallel embedding calls",
            Number::ResultLimit => "Documents to return",
            Number::QueryBatchSize => "Queries to load at a time",
        }
    }
}

struct NumberField {
    input: Entity<TextInput>,
    /// Why the number couldn't be saved.
    error: Option<SharedString>,
}

impl NumberField {
    fn new(number: Number, value: usize, window: &mut Window, cx: &mut App) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(number.label(), "Enter a number", cx);
            input.set_text(value.to_string(), window, cx);
            input
        });
        Self { input, error: None }
    }
}

impl Settings {
    pub fn new(
        catalog: Entity<Catalog>,
        tray_visible: Rc<dyn Fn() -> bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&catalog, |_, _, cx| cx.notify()).detach();
        let parallel = catalog.read(cx).parallel_embeds();
        let limit = catalog.read(cx).result_limit();
        let size = catalog.read(cx).query_batch_size();
        Self {
            catalog,
            api_key: cx.new(|cx| TextInput::new("Gemini API key", "Enter a key", cx).hidden()),
            error: None,
            parallel_embeds: NumberField::new(Number::ParallelEmbeds, parallel, window, cx),
            result_limit: NumberField::new(Number::ResultLimit, limit, window, cx),
            query_batch_size: NumberField::new(Number::QueryBatchSize, size, window, cx),
            window_error: None,
            formats_error: None,
            tray_visible,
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

    fn save_number(&mut self, number: Number, cx: &mut Context<Self>) {
        let entered = self.number(number).input.read(cx).text().to_owned();
        let saved = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            match number {
                Number::ParallelEmbeds => catalog.set_parallel_embeds(&entered),
                Number::ResultLimit => catalog.set_result_limit(&entered),
                Number::QueryBatchSize => catalog.set_query_batch_size(&entered),
            }
        });
        let error = saved.err().map(SharedString::from);
        match number {
            Number::ParallelEmbeds => self.parallel_embeds.error = error,
            Number::ResultLimit => self.result_limit.error = error,
            Number::QueryBatchSize => self.query_batch_size.error = error,
        }
        cx.notify();
    }

    fn number(&self, number: Number) -> &NumberField {
        match number {
            Number::ParallelEmbeds => &self.parallel_embeds,
            Number::ResultLimit => &self.result_limit,
            Number::QueryBatchSize => &self.query_batch_size,
        }
    }

    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let limit = self.catalog.read(cx).result_limit();
        let (first, last) = (RESULT_LIMITS.start(), RESULT_LIMITS.end());
        let status = format!(
            "Ask shows up to {limit} of the documents that fit best. You can enter a number \
             from {first} to {last}."
        );
        let group = group("search", "Search");
        self.render_number(group, Number::ResultLimit, "save-result-limit", status, cx)
    }

    fn render_history(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let size = self.catalog.read(cx).query_batch_size();
        let (first, last) = (QUERY_BATCH_SIZES.start(), QUERY_BATCH_SIZES.end());
        let status = format!(
            "History loads {size} queries at first, and {size} more whenever you scroll to the \
             end. You can enter a number from {first} to {last}."
        );
        let group = group("history", "History");
        let save_id = "save-query-batch-size";
        self.render_number(group, Number::QueryBatchSize, save_id, status, cx)
    }

    fn set_format(&mut self, format: Format, allowed: bool, cx: &mut Context<Self>) {
        let saved = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            catalog.set_format(format, allowed)
        });
        self.formats_error = saved.err().map(SharedString::from);
        cx.notify();
    }

    fn render_formats(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let formats = self.catalog.read(cx).formats();
        let checkboxes = Format::OPTIONAL.map(|format| {
            let allowed = formats.allows(format);
            let (id, label) = match format {
                Format::Pdf => ("format-pdf", "PDF (.pdf)"),
                Format::Xlsx => ("format-xlsx", "Excel workbooks (.xlsx)"),
                Format::Docx => ("format-docx", "Word documents (.docx)"),
                Format::Text => ("format-text", "Text (.txt, .md, .json)"),
            };
            checkbox(id, label, allowed)
                .on_click(cx.listener(move |this, _, _, cx| this.set_format(format, !allowed, cx)))
        });
        let status = "Text, Markdown and JSON files are always read. The formats ticked here \
                      are read too, from the next time a directory is processed. Documents \
                      processed before are kept, whichever formats are ticked.";

        group("document-formats", "Document formats")
            .child(div().flex().flex_col().items_start().children(checkboxes))
            .child(div().text_color(rgb(theme::MUTED_TEXT)).child(status))
            .children(self.formats_error.clone().map(error_message))
    }

    fn set_quit_on_close(&mut self, quit: bool, cx: &mut Context<Self>) {
        let saved = self.catalog.update(cx, |catalog, cx| {
            cx.notify();
            catalog.set_quit_on_close(quit)
        });
        self.window_error = saved.err().map(SharedString::from);
        cx.notify();
    }

    fn render_window(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let quit_on_close = self.catalog.read(cx).quit_on_close();
        let keep_running = toggle_button("keep-running-on-close", "Keep running", !quit_on_close)
            .rounded_r_none()
            .on_click(cx.listener(|this, _, _, cx| this.set_quit_on_close(false, cx)));
        let quit = toggle_button("quit-on-close", "Quit", quit_on_close)
            .rounded_l_none()
            .border_l_0()
            .on_click(cx.listener(|this, _, _, cx| this.set_quit_on_close(true, cx)));
        let status = if quit_on_close {
            "Closing the window quits SPSearch and stops any processing in progress."
        } else if !(self.tray_visible)() {
            "This desktop shows no tray icon, from which SPSearch could be opened again or \
             quit, so closing the window quits it and stops any processing in progress."
        } else {
            "Closing the window keeps SPSearch running in the background and processing active \
             jobs. To quit, use Quit in its tray icon."
        };

        group("window", "Close window")
            .child(div().flex().child(keep_running).child(quit))
            .child(div().text_color(rgb(theme::MUTED_TEXT)).child(status))
            .children(self.window_error.clone().map(error_message))
    }

    /// Fills `group` with the field for a number.
    fn render_number(
        &self,
        group: Stateful<Div>,
        number: Number,
        save_id: &'static str,
        status: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let NumberField { input, error } = self.number(number);
        let save = primary_button(save_id, "Save")
            .on_click(cx.listener(move |this, _, _, cx| this.save_number(number, cx)));
        let input = div()
            .flex()
            .gap_2()
            .child(div().flex_1().min_w_0().child(input.clone()))
            .child(save);

        group
            .on_action(cx.listener(move |this, _: &Confirm, _, cx| this.save_number(number, cx)))
            .child(field(number.label(), input))
            .child(div().text_color(rgb(theme::MUTED_TEXT)).child(status))
            .children(error.clone().map(error_message))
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
        let api_key = div()
            .id("gemini-api-key")
            .flex()
            .flex_col()
            .gap_3()
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.save_api_key(window, cx)))
            .child(field("API key", input))
            .child(div().text_color(rgb(theme::MUTED_TEXT)).child(status))
            .when_some(self.error.clone(), |section, error| {
                section.child(error_message(error))
            });

        let limit = self.catalog.read(cx).parallel_embeds();
        let (first, last) = (PARALLEL_EMBEDS.start(), PARALLEL_EMBEDS.end());
        let noun = if limit == 1 { "call" } else { "calls" };
        let status = format!(
            "Up to {limit} embedding {noun} can be sent to Gemini at the same time. You can \
             enter a number from {first} to {last}."
        );
        let parallel = self.render_number(
            div().id("gemini-parallel-embeds").flex().flex_col().gap_3(),
            Number::ParallelEmbeds,
            "save-parallel-embeds",
            status,
            cx,
        );

        group("gemini", "Gemini").child(api_key).child(parallel)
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
                div()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .max_w(px(CONTENT_MAX_WIDTH))
                    .child(section("Documents").child(self.render_formats(cx)))
                    .child(
                        section("Semantic")
                            .child(self.render_gemini(cx))
                            .child(self.render_search(cx))
                            .child(self.render_history(cx)),
                    )
                    .child(section("Application").child(self.render_window(cx))),
            )
    }
}
