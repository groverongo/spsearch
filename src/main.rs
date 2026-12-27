mod controls;
mod documents;
mod manage;
mod sidebar;
mod store;
mod text_input;
mod theme;

#[cfg(not(feature = "mock"))]
use std::ffi::OsString;
use std::{io, process::ExitCode};

use gpui::{
    App, AppContext, Bounds, Context, Entity, InteractiveElement, IntoElement, KeyBinding,
    ParentElement, Pixels, QuitMode, Render, Role, SharedString, StatefulInteractiveElement,
    Styled, TaskExt, Window, WindowBounds, WindowOptions, actions, div, px, rgb, size,
};
use gpui_platform::application;
use manage::{Catalog, Manage};
use sidebar::{Sidebar, SidebarItem, SidebarTrigger};
use store::Store;

const WINDOW_WIDTH: Pixels = px(1200.0);
const WINDOW_HEIGHT: Pixels = px(720.0);
const HEADER_PADDING: Pixels = px(8.0);

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Ask,
    History,
    Manage,
}

impl Page {
    const ALL: [Page; 3] = [Page::Ask, Page::History, Page::Manage];

    fn label(self) -> &'static str {
        match self {
            Page::Ask => "Ask",
            Page::History => "History",
            Page::Manage => "Manage",
        }
    }

    fn icon(self) -> &'static [u8] {
        match self {
            Page::Ask => include_bytes!("../assets/icons/message-circle.svg"),
            Page::History => include_bytes!("../assets/icons/rotate-ccw-clock.svg"),
            Page::Manage => include_bytes!("../assets/icons/settings-2.svg"),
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

#[cfg(feature = "mock")]
fn open_store() -> io::Result<impl Store> {
    Ok(store::MockStore::new())
}

#[cfg(not(feature = "mock"))]
fn open_store() -> io::Result<impl Store> {
    store::SqliteStore::open_default()
}

/// Handles `indexer migrate up` and `indexer migrate down`, which don't open a
/// window. Returns nothing for any other command.
#[cfg(not(feature = "mock"))]
fn run_migrate_command() -> Option<ExitCode> {
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next()? != "migrate" {
        return None;
    }
    let arguments: Vec<OsString> = arguments.collect();
    let Some(direction) = migrate_direction(&arguments) else {
        eprintln!("Usage: indexer migrate <up|down>");
        return Some(ExitCode::FAILURE);
    };
    Some(match store::migrate_default(direction) {
        Ok(version) => {
            println!("The database is now at version {version}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    })
}

/// Reads what follows `migrate`. Undoing a migration can delete data, so
/// anything unexpected is refused rather than ignored.
#[cfg(not(feature = "mock"))]
fn migrate_direction(arguments: &[OsString]) -> Option<store::Direction> {
    match arguments {
        [direction] if direction == "up" => Some(store::Direction::Up),
        [direction] if direction == "down" => Some(store::Direction::Down),
        _ => None,
    }
}

struct Shell {
    sidebar: Entity<Sidebar<Page>>,
    manage: Entity<Manage>,
}

impl Shell {
    fn new(catalog: Catalog, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sidebar = cx.new(|_| {
            let items = Page::ALL.map(|page| SidebarItem::new(page, page.icon(), page.label()));
            Sidebar::new(items, Page::Ask)
        });
        cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();

        Self {
            sidebar,
            manage: cx.new(|cx| Manage::new(catalog, window, cx)),
        }
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.sidebar.read(cx).selected();
        let content = match page {
            Page::Manage => self.manage.clone().into_any_element(),
            // Placeholders until these pages have their own views.
            Page::Ask | Page::History => div()
                .flex()
                .size_full()
                .items_center()
                .justify_center()
                .text_3xl()
                .child(page.label())
                .into_any_element(),
        };

        div()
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
                    .child(
                        div()
                            .flex()
                            .p(HEADER_PADDING)
                            .child(SidebarTrigger::new(self.sidebar.clone())),
                    )
                    .child(div().flex_1().min_h_0().child(content)),
            )
    }
}

/// Takes the place of [`Shell`] when the data can't be loaded.
struct StartupError {
    message: SharedString,
}

impl Render for StartupError {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("startup-error")
            .role(Role::Alert)
            .aria_label(self.message.clone())
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .p_8()
            .bg(rgb(theme::BACKGROUND))
            .text_color(rgb(theme::TEXT))
            .child(div().text_xl().child("Indexer couldn't start"))
            .child(
                div()
                    .max_w_full()
                    .text_color(rgb(theme::MUTED_TEXT))
                    .child(self.message.clone()),
            )
    }
}

fn main() -> ExitCode {
    #[cfg(not(feature = "mock"))]
    if let Some(exit_code) = run_migrate_command() {
        return exit_code;
    }

    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            bind_keys(cx);
            let bounds = Bounds::centered(None, size(WINDOW_WIDTH, WINDOW_HEIGHT), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            match open_store().and_then(Catalog::load) {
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
    ExitCode::SUCCESS
}

#[cfg(all(test, not(feature = "mock")))]
mod tests {
    use super::*;

    #[test]
    fn migrate_takes_exactly_one_direction() {
        let direction = |arguments: &[&str]| {
            let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
            migrate_direction(&arguments)
        };
        assert!(direction(&["up"]) == Some(store::Direction::Up));
        assert!(direction(&["down"]) == Some(store::Direction::Down));
        for refused in [&[][..], &["sideways"], &["down", "1"], &["down", "--help"]] {
            assert!(direction(refused).is_none(), "{refused:?}");
        }
    }
}
