mod sidebar;
mod theme;

use gpui::{
    App, AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Pixels, QuitMode, Render,
    Styled, TaskExt, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};
use gpui_platform::application;
use sidebar::{Sidebar, SidebarItem, SidebarTrigger};

const WINDOW_WIDTH: Pixels = px(640.0);
const WINDOW_HEIGHT: Pixels = px(400.0);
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

struct Shell {
    sidebar: Entity<Sidebar<Page>>,
}

impl Shell {
    fn new(cx: &mut Context<Self>) -> Self {
        let sidebar = cx.new(|_| {
            let items = Page::ALL.map(|page| SidebarItem::new(page, page.icon(), page.label()));
            Sidebar::new(items, Page::Ask)
        });
        cx.observe(&sidebar, |_, _, cx| cx.notify()).detach();

        Self { sidebar }
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.sidebar.read(cx).selected();

        div()
            .flex()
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
                    .child(
                        // Placeholder until the pages have their own views.
                        div()
                            .flex()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .text_3xl()
                            .child(page.label()),
                    ),
            )
    }
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(WINDOW_WIDTH, WINDOW_HEIGHT), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| cx.new(Shell::new),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
