//! The app's window and its pages.

mod ask;
mod audit;
mod controls;
mod history;
mod manage;
mod results;
mod settings;
mod sidebar;
mod text_input;
mod theme;
mod window_frame;

use std::io;

use gpui::{
    App, AppContext, Bounds, Context, Entity, InteractiveElement, IntoElement, KeyBinding,
    ParentElement, Pixels, QuitMode, Render, Role, SharedString, StatefulInteractiveElement,
    Styled, TaskExt, TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowOptions,
    actions, div, px, rgb, size,
};
use gpui_platform::application;

use crate::application::Catalog;
use ask::Ask;
use audit::Audit;
use history::History;
use manage::Manage;
use settings::Settings;
use sidebar::{Sidebar, SidebarItem, SidebarTrigger};
use window_frame::{DragArea, ResizeHandles, WindowButtons};

const APP_NAME: &str = "SPSearch";
/// Has to match the name of the `.desktop` file, which is how Linux desktops find
/// the app's icon.
const APP_ID: &str = "spsearch";

const WINDOW_WIDTH: Pixels = px(1200.0);
const WINDOW_HEIGHT: Pixels = px(720.0);
/// Leaves room for the header's buttons next to the expanded sidebar.
const WINDOW_MIN_WIDTH: Pixels = px(400.0);
const WINDOW_MIN_HEIGHT: Pixels = px(300.0);
const HEADER_PADDING: Pixels = px(8.0);

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Ask,
    History,
    Manage,
    Audit,
    Settings,
}

impl Page {
    const MAIN: [Page; 3] = [Page::Ask, Page::History, Page::Manage];
    /// At the bottom of the sidebar.
    const FOOTER: [Page; 2] = [Page::Audit, Page::Settings];

    fn label(self) -> &'static str {
        match self {
            Page::Ask => "Ask",
            Page::History => "History",
            Page::Manage => "Manage",
            Page::Audit => "Audit",
            Page::Settings => "Settings",
        }
    }

    fn icon(self) -> &'static [u8] {
        match self {
            Page::Ask => include_bytes!("../../assets/icons/message-circle.svg"),
            Page::History => include_bytes!("../../assets/icons/rotate-ccw-clock.svg"),
            Page::Manage => include_bytes!("../../assets/icons/settings-2.svg"),
            Page::Audit => include_bytes!("../../assets/icons/scroll-text.svg"),
            Page::Settings => include_bytes!("../../assets/icons/settings.svg"),
        }
    }
}

actions!(app, [FocusNext, FocusPrevious]);

fn bind_keys(cx: &mut App) {
    text_input::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrevious, None),
    ]);
}

struct Shell {
    sidebar: Entity<Sidebar<Page>>,
    ask: Entity<Ask>,
    history: Entity<History>,
    manage: Entity<Manage>,
    audit: Entity<Audit>,
    settings: Entity<Settings>,
}

impl Shell {
    fn new(catalog: Catalog, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sidebar = cx.new(|_| {
            let item = |page: Page| SidebarItem::new(page, page.icon(), page.label());
            Sidebar::new(Page::MAIN.map(item), Page::FOOTER.map(item), Page::Ask)
        });
        cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();

        let catalog = cx.new(|_| catalog);
        Self {
            sidebar,
            ask: cx.new(|cx| Ask::new(catalog.clone(), cx)),
            history: cx.new(|cx| History::new(catalog.clone(), cx)),
            manage: cx.new(|cx| Manage::new(catalog.clone(), window, cx)),
            audit: cx.new(|cx| Audit::new(catalog.clone(), cx)),
            settings: cx.new(|cx| Settings::new(catalog, window, cx)),
        }
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.sidebar.read(cx).selected();
        let content = match page {
            Page::Ask => self.ask.clone().into_any_element(),
            Page::History => self.history.clone().into_any_element(),
            Page::Manage => self.manage.clone().into_any_element(),
            Page::Audit => self.audit.clone().into_any_element(),
            Page::Settings => self.settings.clone().into_any_element(),
        };

        div()
            .relative()
            .flex()
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .size_full()
            .bg(rgb(theme::BACKGROUND))
            .text_color(rgb(theme::TEXT))
            .child(self.sidebar.clone())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(header(Some(SidebarTrigger::new(self.sidebar.clone()))))
                    .child(div().flex_1().min_h_0().child(content)),
            )
            .child(ResizeHandles)
    }
}

/// The top of the window, with `start` on the left and the window's buttons on the
/// right. The space between them moves the window.
fn header(start: Option<SidebarTrigger<Page>>) -> impl IntoElement {
    div()
        .flex()
        .flex_shrink_0()
        .child(div().p(HEADER_PADDING).children(start))
        .child(DragArea)
        .child(div().p(HEADER_PADDING).child(WindowButtons))
}

/// Takes the place of [`Shell`] when the data can't be loaded.
struct StartupError {
    message: SharedString,
}

impl Render for StartupError {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let message = div()
            .id("startup-error")
            .role(Role::Alert)
            .aria_label(self.message.clone())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap_2()
            .p_8()
            .child(div().text_xl().child(format!("{APP_NAME} couldn't start")))
            .child(
                div()
                    .max_w_full()
                    .text_color(rgb(theme::MUTED_TEXT))
                    .child(self.message.clone()),
            );
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme::BACKGROUND))
            .text_color(rgb(theme::TEXT))
            .child(header(None))
            .child(message)
            .child(ResizeHandles)
    }
}

/// Opens the window, and returns once it's closed. Shows the error instead of the
/// pages if `load` fails.
pub fn run(load: impl FnOnce() -> io::Result<Catalog> + 'static) {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            cx.set_app_identity(APP_ID, APP_NAME);
            bind_keys(cx);
            let bounds = Bounds::centered(None, size(WINDOW_WIDTH, WINDOW_HEIGHT), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(APP_NAME.into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(WINDOW_MIN_WIDTH, WINDOW_MIN_HEIGHT)),
                app_id: Some(APP_ID.to_owned()),
                // Leaves the title bar to `header`, on Linux.
                window_decorations: Some(WindowDecorations::Client),
                ..Default::default()
            };
            match load() {
                Ok(catalog) => cx
                    .open_window(options, |window, cx| {
                        cx.new(|cx| Shell::new(catalog, window, cx))
                    })
                    .detach_and_log_err(cx),
                Err(error) => {
                    eprintln!("{error}");
                    let message = error.to_string().into();
                    cx.open_window(options, |_, cx| cx.new(|_| StartupError { message }))
                        .detach_and_log_err(cx);
                }
            }
            cx.activate(true);
        });
}
