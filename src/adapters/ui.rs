//! The app's window and its pages.

mod ask;
mod audit;
mod controls;
mod history;
mod inbox;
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
    StatefulInteractiveElement, Styled, TitlebarOptions, Window, WindowBounds, WindowDecorations,
    WindowOptions, actions, div, px, rgb, size,
};
use gpui_platform::application;

use crate::{application::Catalog, domain::Notification};
use ask::Ask;
use audit::Audit;
use history::History;
use inbox::{Inbox, OpenAudit};
use manage::Manage;
use settings::Settings;
use sidebar::{Sidebar, SidebarItem, SidebarTrigger};
use window_frame::{DragArea, ResizeHandles, WindowButtons};
use worker::Processor;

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
    Inbox,
    Manage,
    Audit,
    Settings,
}

impl Page {
    const MAIN: [Page; 3] = [Page::Ask, Page::History, Page::Manage];
    /// At the bottom of the sidebar.
    const FOOTER: [Page; 3] = [Page::Inbox, Page::Audit, Page::Settings];

    fn label(self) -> &'static str {
        match self {
            Page::Ask => "Ask",
            Page::History => "History",
            Page::Inbox => "Inbox",
            Page::Manage => "Manage",
            Page::Audit => "Audit",
            Page::Settings => "Settings",
        }
    }

    fn icon(self) -> &'static [u8] {
        match self {
            Page::Ask => include_bytes!("../../assets/icons/message-circle.svg"),
            Page::History => include_bytes!("../../assets/icons/rotate-ccw-clock.svg"),
            Page::Inbox => include_bytes!("../../assets/icons/inbox.svg"),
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
    /// Shows the window with the Inbox, such as when a notification on the
    /// desktop is clicked.
    ShowInbox,
    InterruptProcessing,
    Quit,
}

/// What the app is doing, for the tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Idle,
    /// How much is done, in percent.
    Processing(u8),
    /// Processing stopped with errors that the window shows.
    Failed,
}

/// Bridges the UI with external adapters chosen by `main`.
pub struct Integration {
    pub events: smol::channel::Receiver<ExternalEvent>,
    pub on_activity: Box<dyn FnMut(Activity)>,
    /// Shows a notification on the desktop. It's called for each new one while
    /// the window is closed or another one is active.
    pub notify_desktop: Box<dyn FnMut(&Notification)>,
    /// Whether a tray icon is shown, from which the window can be opened again
    /// and the app quit. Without one, closing the window quits the app.
    pub tray_visible: Rc<dyn Fn() -> bool>,
    pub on_shutdown: Box<dyn FnOnce()>,
}

#[derive(Clone, Copy)]
enum WindowState {
    Closed,
    /// With the page it should open on, if one was asked for while it opens.
    Opening(Option<Page>),
    Open(AnyWindowHandle),
}

/// App-level state that outlives individual window open/close cycles.
struct AppState {
    catalog: Entity<Catalog>,
    processor: Entity<Processor>,
    window: WindowState,
    last_page: Page,
    tray_visible: Rc<dyn Fn() -> bool>,
}

impl AppState {
    /// Whether the window is open and has the focus.
    fn is_window_active(state: &Rc<RefCell<Self>>, cx: &mut App) -> bool {
        let window = state.borrow().window;
        match window {
            WindowState::Open(handle) => handle
                .update(cx, |_, window, _| window.is_window_active())
                .unwrap_or(false),
            WindowState::Opening(_) | WindowState::Closed => false,
        }
    }

    /// Opens the window on `page`, or shows `page` in it if it's open.
    fn show_page(state: &Rc<RefCell<Self>>, page: Page, cx: &mut App) {
        let window = {
            let mut state = state.borrow_mut();
            state.last_page = page;
            state.window
        };
        if let WindowState::Open(handle) = window
            && let Some(shell) = handle.downcast::<Shell>()
        {
            let _ = shell.update(cx, |shell, _, cx| {
                shell
                    .sidebar
                    .update(cx, |sidebar, cx| sidebar.select(page, cx));
            });
        }
        Self::open_or_focus_window(state, Some(page), cx);
    }

    /// Opens the window on `page`, or where it's most needed if there's none.
    fn open_or_focus_window(state: &Rc<RefCell<Self>>, page: Option<Page>, cx: &mut App) {
        let window = state.borrow().window;
        match window {
            WindowState::Open(handle)
                if handle
                    .update(cx, |_, window, _| window.activate_window())
                    .is_ok() =>
            {
                return;
            }
            WindowState::Opening(requested) => {
                // The window takes the page when it's built.
                state.borrow_mut().window = WindowState::Opening(page.or(requested));
                return;
            }
            WindowState::Open(_) | WindowState::Closed => {}
        }
        state.borrow_mut().window = WindowState::Opening(page);
        let (catalog, processor, tray_visible, last_page) = {
            let state = state.borrow();
            let processor = state.processor.clone();
            let tray_visible = Rc::clone(&state.tray_visible);
            (
                state.catalog.clone(),
                processor,
                tray_visible,
                state.last_page,
            )
        };
        // Errors that happened while the window was closed are shown there.
        let default_page = if processor.read(cx).errors().is_empty() {
            last_page
        } else {
            Page::Manage
        };
        let state_for_shell = Rc::clone(state);
        let state_for_task = Rc::clone(state);
        let task = cx.open_window(window_options(cx), move |window, cx| {
            let initial_page = {
                let mut state = state_for_shell.borrow_mut();
                let requested = match state.window {
                    WindowState::Opening(requested) => requested,
                    WindowState::Open(_) | WindowState::Closed => None,
                };
                state.window = WindowState::Open(window.window_handle());
                requested.unwrap_or(default_page)
            };
            cx.new(|cx| {
                let pages = Pages {
                    catalog,
                    processor,
                    tray_visible,
                };
                Shell::new(pages, initial_page, state_for_shell, window, cx)
            })
        });
        cx.spawn(async move |cx| {
            if let Err(error) = task.await {
                eprintln!("Couldn't open the window: {error}");
                state_for_task.borrow_mut().window = WindowState::Closed;
                // Nothing would be left to quit from.
                cx.update(quit_without_windows);
            }
        })
        .detach();
    }
}

/// Quits if no window is open.
fn quit_without_windows(cx: &mut App) {
    if cx.windows().is_empty() {
        cx.quit();
    }
}

/// What the pages share.
struct Pages {
    catalog: Entity<Catalog>,
    processor: Entity<Processor>,
    tray_visible: Rc<dyn Fn() -> bool>,
}

struct Shell {
    sidebar: Entity<Sidebar<Page>>,
    ask: Entity<Ask>,
    history: Entity<History>,
    inbox: Entity<Inbox>,
    manage: Entity<Manage>,
    audit: Entity<Audit>,
    settings: Entity<Settings>,
}

impl Shell {
    fn new(
        pages: Pages,
        initial_page: Page,
        app_state: Rc<RefCell<AppState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Pages {
            catalog,
            processor,
            tray_visible,
        } = pages;
        let sidebar = cx.new(|cx| {
            let item = |page: Page| SidebarItem::new(page, page.icon(), page.label());
            let mut sidebar =
                Sidebar::new(Page::MAIN.map(item), Page::FOOTER.map(item), initial_page);
            sidebar.set_badge(Page::Inbox, inbox_badge(catalog.read(cx)), cx);
            sidebar
        });
        cx.observe(&catalog, |this: &mut Self, catalog, cx| {
            let count = inbox_badge(catalog.read(cx));
            this.sidebar
                .update(cx, |sidebar, cx| sidebar.set_badge(Page::Inbox, count, cx));
        })
        .detach();
        cx.observe(&sidebar, move |_, sidebar, cx| {
            app_state.borrow_mut().last_page = sidebar.read(cx).selected();
            cx.notify();
        })
        .detach();

        let inbox = cx.new(|cx| Inbox::new(catalog.clone(), cx));
        // A notification leads to the steps of the action it's about.
        cx.subscribe_in(
            &inbox,
            window,
            |this: &mut Self, _, event: &OpenAudit, window, cx| {
                this.sidebar
                    .update(cx, |sidebar, cx| sidebar.select(Page::Audit, cx));
                this.audit
                    .update(cx, |audit, cx| audit.reveal(event.0, window, cx));
            },
        )
        .detach();

        Self {
            sidebar,
            ask: cx.new(|cx| Ask::new(catalog.clone(), cx)),
            history: cx.new(|cx| History::new(catalog.clone(), cx)),
            inbox,
            manage: cx.new(|cx| Manage::new(catalog.clone(), processor, window, cx)),
            audit: cx.new(|cx| Audit::new(catalog.clone(), cx)),
            settings: cx.new(|cx| Settings::new(catalog, tray_visible, window, cx)),
        }
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.sidebar.read(cx).selected();
        let content = match page {
            Page::Ask => self.ask.clone().into_any_element(),
            Page::History => self.history.clone().into_any_element(),
            Page::Inbox => self.inbox.clone().into_any_element(),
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

/// How many notifications are waiting in the Inbox to be dismissed.
fn inbox_badge(catalog: &Catalog) -> usize {
    catalog
        .notification_count()
        .unwrap_or(catalog.notifications().len())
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

/// Passes each event from outside the window to `handle`.
fn listen(
    events: smol::channel::Receiver<ExternalEvent>,
    cx: &mut App,
    mut handle: impl FnMut(ExternalEvent, &mut App) + 'static,
) {
    cx.spawn(async move |cx| {
        while let Ok(event) = events.recv().await {
            cx.update(|cx| handle(event, cx));
        }
    })
    .detach();
}

/// Tells `on_activity` what the app is doing whenever that changes.
fn report_activity(
    catalog: &Entity<Catalog>,
    processor: &Entity<Processor>,
    mut on_activity: Box<dyn FnMut(Activity)>,
    cx: &mut App,
) {
    let mut last = Activity::Idle;
    let (catalog_for_report, processor_for_report) = (catalog.clone(), processor.clone());
    let report = Rc::new(RefCell::new(move |cx: &mut App| {
        let activity = match catalog_for_report.read(cx).processing_progress() {
            Some(percent) => Activity::Processing(percent),
            None if processor_for_report.read(cx).errors().is_empty() => Activity::Idle,
            None => Activity::Failed,
        };
        if activity != last {
            last = activity;
            on_activity(activity);
        }
    }));
    let report_for_processor = Rc::clone(&report);
    cx.observe(catalog, move |_, cx| (report.borrow_mut())(cx))
        .detach();
    cx.observe(processor, move |_, cx| {
        (report_for_processor.borrow_mut())(cx)
    })
    .detach();
}

/// Passes each new notification to `notify_desktop`, unless the window is
/// active, as the Inbox is then at hand.
fn notify_desktop(
    catalog: &Entity<Catalog>,
    state: &Rc<RefCell<AppState>>,
    mut notify_desktop: Box<dyn FnMut(&Notification)>,
    cx: &mut App,
) {
    let state = Rc::clone(state);
    cx.observe(catalog, move |catalog, cx| {
        let new = catalog.update(cx, |catalog, _| catalog.take_new_notifications());
        if new.is_empty() || AppState::is_window_active(&state, cx) {
            return;
        }
        for saved in new {
            notify_desktop(&saved.notification);
        }
    })
    .detach();
}

/// Starts the app, opens the main window, and stays running until the user
/// quits, or closes the window while `quit_on_close` is enabled or no tray
/// icon is shown. Shows the error instead of the pages if `load` fails.
pub fn run(load: impl FnOnce() -> io::Result<Catalog> + 'static, integration: Integration) {
    let Integration {
        events,
        on_activity,
        notify_desktop: on_notification,
        tray_visible,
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
                    report_activity(&catalog, &processor, on_activity, cx);
                    let state = Rc::new(RefCell::new(AppState {
                        catalog: catalog.clone(),
                        processor: processor.clone(),
                        window: WindowState::Closed,
                        last_page: Page::Ask,
                        tray_visible,
                    }));
                    notify_desktop(&catalog, &state, on_notification, cx);

                    let state_for_close = Rc::clone(&state);
                    cx.on_window_closed(move |cx, closed_id| {
                        let keep_running = {
                            let mut state = state_for_close.borrow_mut();
                            if let WindowState::Open(handle) = state.window
                                && handle.window_id() == closed_id
                            {
                                state.window = WindowState::Closed;
                            }
                            !state.catalog.read(cx).quit_on_close() && (state.tray_visible)()
                        };
                        if !keep_running {
                            quit_without_windows(cx);
                        }
                    })
                    .detach();

                    let state_for_events = Rc::clone(&state);
                    listen(events, cx, move |event, cx| match event {
                        ExternalEvent::Show => {
                            AppState::open_or_focus_window(&state_for_events, None, cx);
                        }
                        ExternalEvent::ShowInbox => {
                            AppState::show_page(&state_for_events, Page::Inbox, cx);
                        }
                        ExternalEvent::InterruptProcessing => {
                            processor.update(cx, Processor::interrupt_all);
                        }
                        ExternalEvent::Quit => cx.quit(),
                    });

                    AppState::open_or_focus_window(&state, None, cx);
                }
                Err(error) => {
                    eprintln!("{error}");
                    let message = error.to_string().into();
                    cx.on_window_closed(|cx, _| quit_without_windows(cx))
                        .detach();
                    let task = cx.open_window(window_options(cx), |_, cx| {
                        cx.new(|_| StartupError { message })
                    });
                    let window = Rc::new(RefCell::new(None));
                    let window_for_events = Rc::clone(&window);
                    cx.spawn(async move |cx| match task.await {
                        Ok(handle) => *window.borrow_mut() = Some(AnyWindowHandle::from(handle)),
                        Err(error) => {
                            eprintln!("Couldn't open the window: {error}");
                            cx.update(quit_without_windows);
                        }
                    })
                    .detach();
                    // The tray and later launches can still show the error, or quit.
                    listen(events, cx, move |event, cx| match event {
                        ExternalEvent::Show | ExternalEvent::ShowInbox => {
                            if let Some(handle) = *window_for_events.borrow() {
                                let _ = handle.update(cx, |_, window, _| window.activate_window());
                            }
                        }
                        ExternalEvent::InterruptProcessing => {}
                        ExternalEvent::Quit => cx.quit(),
                    });
                }
            }
            cx.activate(true);
        });
}
