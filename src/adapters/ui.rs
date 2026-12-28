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
mod worker;

use std::{cell::RefCell, io, rc::Rc};

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Entity, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, Pixels, QuitMode, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, TaskExt, TitlebarOptions, Window, WindowBounds,
    WindowDecorations, WindowOptions, actions, div, px, rgb, size,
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
use worker::{Processor, interrupt_all};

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

/// Actions sent into the UI from outside the window (single-instance socket or
/// the system tray).
#[derive(Clone, Copy, Debug)]
pub enum ExternalEvent {
    Show,
    InterruptProcessing,
    Quit,
}

/// Bridges the UI with external adapters chosen by `main`.
pub struct Integration {
    pub events: smol::channel::Receiver<ExternalEvent>,
    pub on_progress: Box<dyn FnMut(Option<u8>)>,
    pub on_shutdown: Box<dyn FnOnce()>,
}

/// App-level state that outlives individual window open/close cycles.
struct AppState {
    catalog: Entity<Catalog>,
    processor: Entity<Processor>,
    window: Option<AnyWindowHandle>,
    opening: bool,
    last_page: Page,
    last_progress: Option<u8>,
}

impl AppState {
    fn open_or_focus_window(state: &Rc<RefCell<Self>>, cx: &mut App) {
        let (existing, opening) = {
            let borrowed = state.borrow();
            (borrowed.window, borrowed.opening)
        };
        if let Some(handle) = existing
            && handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        if opening {
            return;
        }
        state.borrow_mut().opening = true;
        let (catalog, processor, initial_page) = {
            let borrowed = state.borrow();
            (
                borrowed.catalog.clone(),
                borrowed.processor.clone(),
                borrowed.last_page,
            )
        };
        let state_for_shell = Rc::clone(state);
        let state_for_task = Rc::clone(state);
        let options = window_options(cx);
        let task = cx.open_window(options, move |window, cx| {
            state_for_shell.borrow_mut().window = Some(window.window_handle());
            cx.new(|cx| {
                Shell::new(
                    catalog,
                    processor,
                    initial_page,
                    state_for_shell,
                    window,
                    cx,
                )
            })
        });
        cx.spawn(async move |_| {
            let result = task.await;
            let mut state = state_for_task.borrow_mut();
            state.opening = false;
            match result {
                Ok(handle) => state.window = Some(handle.into()),
                Err(error) => eprintln!("Couldn't open window: {error}"),
            }
        })
        .detach();
    }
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
    fn new(
        catalog: Entity<Catalog>,
        processor: Entity<Processor>,
        initial_page: Page,
        app_state: Rc<RefCell<AppState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sidebar = cx.new(|_| {
            let item = |page: Page| SidebarItem::new(page, page.icon(), page.label());
            Sidebar::new(Page::MAIN.map(item), Page::FOOTER.map(item), initial_page)
        });
        cx.observe(&sidebar, move |_, sidebar, cx| {
            app_state.borrow_mut().last_page = sidebar.read(cx).selected();
            cx.notify();
        })
        .detach();

        Self {
            sidebar,
            ask: cx.new(|cx| Ask::new(catalog.clone(), cx)),
            history: cx.new(|cx| History::new(catalog.clone(), cx)),
            manage: cx.new(|cx| Manage::new(catalog.clone(), processor, window, cx)),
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

fn window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(WINDOW_WIDTH, WINDOW_HEIGHT), cx);
    WindowOptions {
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
    }
}

/// Starts the app, opens the main window, and stays running until the user
/// quits (or closes the window when `quit_on_close` is enabled). Shows the
/// error instead of the pages if `load` fails.
pub fn run(load: impl FnOnce() -> io::Result<Catalog> + 'static, integration: Integration) {
    let Integration {
        events,
        on_progress,
        on_shutdown,
    } = integration;
    application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            cx.set_app_identity(APP_ID, APP_NAME);
            bind_keys(cx);

            let on_shutdown = RefCell::new(Some(on_shutdown));
            cx.on_app_quit(move |_| {
                if let Some(shutdown) = on_shutdown.borrow_mut().take() {
                    shutdown();
                }
                async {}
            })
            .detach();

            match load() {
                Ok(catalog) => {
                    let catalog = cx.new(|_| catalog);
                    let processor = cx.new(|_| Processor::new(catalog.clone()));
                    let state = Rc::new(RefCell::new(AppState {
                        catalog: catalog.clone(),
                        processor: processor.clone(),
                        window: None,
                        opening: false,
                        last_page: Page::Ask,
                        last_progress: None,
                    }));

                    let on_progress = Rc::new(RefCell::new(on_progress));
                    let state_for_progress = Rc::clone(&state);
                    cx.observe(&catalog, move |catalog, cx| {
                        let progress = catalog.read(cx).processing_progress();
                        let changed = {
                            let mut state = state_for_progress.borrow_mut();
                            if state.last_progress != progress {
                                state.last_progress = progress;
                                true
                            } else {
                                false
                            }
                        };
                        if changed {
                            (on_progress.borrow_mut())(progress);
                        }
                    })
                    .detach();

                    let state_for_close = Rc::clone(&state);
                    cx.on_window_closed(move |cx, closed_id| {
                        let quit_on_close = {
                            let mut state = state_for_close.borrow_mut();
                            if state.window.is_some_and(|w| w.window_id() == closed_id) {
                                state.window = None;
                            }
                            state.catalog.read(cx).quit_on_close()
                        };
                        if quit_on_close && cx.windows().is_empty() {
                            cx.quit();
                        }
                    })
                    .detach();

                    let state_for_events = Rc::clone(&state);
                    cx.spawn(async move |cx| {
                        while let Ok(event) = events.recv().await {
                            cx.update(|cx| match event {
                                ExternalEvent::Show => {
                                    AppState::open_or_focus_window(&state_for_events, cx);
                                }
                                ExternalEvent::InterruptProcessing => {
                                    interrupt_all(&processor, cx);
                                }
                                ExternalEvent::Quit => cx.quit(),
                            });
                        }
                    })
                    .detach();

                    AppState::open_or_focus_window(&state, cx);
                }
                Err(error) => {
                    eprintln!("{error}");
                    let message = error.to_string().into();
                    let options = window_options(cx);
                    cx.on_window_closed(|cx, _| {
                        if cx.windows().is_empty() {
                            cx.quit();
                        }
                    })
                    .detach();
                    cx.open_window(options, |_, cx| cx.new(|_| StartupError { message }))
                        .detach_and_log_err(cx);
                }
            }
            cx.activate(true);
        });
}
