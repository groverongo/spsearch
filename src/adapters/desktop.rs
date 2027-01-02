//! Notifications on the desktop, over the XDG notifications D-Bus interface.

use std::sync::OnceLock;

use notify_rust::{Hint, Notification, Urgency};

const APP_NAME: &str = "SPSearch";
/// The installed icon, and the name of the `.desktop` file, which desktops use
/// to group notifications by app.
const APP_ID: &str = "spsearch";
/// What the XDG interface calls clicking the notification itself.
const DEFAULT_ACTION: &str = "default";
const DEFAULT_ACTION_LABEL: &str = "Open";
/// Sent by `notify-rust` when a notification closes without being clicked.
const CLOSED: &str = "__closed";
/// What servers that read bodies as markup advertise.
const BODY_MARKUP: &str = "body-markup";

/// What to show on the desktop.
pub struct DesktopNotification {
    pub title: String,
    pub body: String,
}

/// Shows `notification` on the desktop, and calls `on_open` if the user clicks
/// it. Talking to the desktop and waiting for the click happen on another
/// thread. Failures are only printed, as there's nothing else to tell.
pub fn show(notification: DesktopNotification, on_open: impl FnOnce() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("desktop-notification".into())
        .spawn(move || match build(&notification, reads_markup()).show() {
            Ok(handle) => {
                let mut on_open = Some(on_open);
                // Returns once the notification is closed or clicked.
                handle.wait_for_action(|action| {
                    if action == DEFAULT_ACTION
                        && let Some(on_open) = on_open.take()
                    {
                        on_open();
                    } else if action != CLOSED {
                        eprintln!("Unknown action on a desktop notification: {action}");
                    }
                });
            }
            Err(error) => eprintln!("Couldn't show a notification on the desktop: {error}"),
        });
    if let Err(error) = spawned {
        eprintln!("Couldn't show a notification on the desktop: {error}");
    }
}

/// Whether the notification server reads bodies as markup, which is asked once.
/// If it can't be asked, it's assumed not to, and asked again next time.
fn reads_markup() -> bool {
    static READS_MARKUP: OnceLock<bool> = OnceLock::new();
    if let Some(reads) = READS_MARKUP.get() {
        return *reads;
    }
    match notify_rust::get_capabilities() {
        Ok(capabilities) => *READS_MARKUP.get_or_init(|| {
            let mut capabilities = capabilities.iter();
            capabilities.any(|capability| capability == BODY_MARKUP)
        }),
        Err(_) => false,
    }
}

/// Keeps text such as queries and titles from being read as markup.
fn escape_markup(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            character => escaped.push(character),
        }
    }
    escaped
}

/// `markup` tells whether the server reads the body as markup.
fn build(notification: &DesktopNotification, markup: bool) -> Notification {
    let body = if markup {
        escape_markup(&notification.body)
    } else {
        notification.body.clone()
    };
    // Servers may keep critical notifications until they're closed, and each
    // keeps a thread waiting for that.
    Notification::new()
        .appname(APP_NAME)
        .icon(APP_ID)
        .hint(Hint::DesktopEntry(APP_ID.into()))
        .urgency(Urgency::Normal)
        .summary(&notification.title)
        .body(&body)
        .action(DEFAULT_ACTION, DEFAULT_ACTION_LABEL)
        .finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> DesktopNotification {
        DesktopNotification {
            title: "Processing finished".into(),
            body: "Finished processing Notes. It has 3 documents".into(),
        }
    }

    #[test]
    fn notifications_name_the_app_and_can_be_clicked() {
        let built = build(&example(), true);
        assert_eq!(built.appname, APP_NAME);
        assert_eq!(built.icon, APP_ID);
        assert_eq!(built.summary, "Processing finished");
        assert_eq!(built.body, "Finished processing Notes. It has 3 documents");
        assert_eq!(built.actions, [DEFAULT_ACTION, DEFAULT_ACTION_LABEL]);
        assert!(built.hints.contains(&Hint::DesktopEntry(APP_ID.into())));
        assert!(built.hints.contains(&Hint::Urgency(Urgency::Normal)));
    }

    #[test]
    fn bodies_are_escaped_only_for_servers_that_read_markup() {
        let notification = DesktopNotification {
            body: "Found 2 documents for “R&D <draft>”".into(),
            ..example()
        };
        let escaped = build(&notification, true);
        assert_eq!(
            escaped.body,
            "Found 2 documents for “R&amp;D &lt;draft&gt;”"
        );
        assert_eq!(build(&notification, false).body, notification.body);
    }

    /// Shows a real notification. Run with `cargo test live_desktop -- --ignored`
    /// in a desktop session, and look for it.
    #[test]
    #[ignore = "shows a notification on the desktop"]
    fn live_desktop_notification_is_shown() {
        let notification = DesktopNotification {
            title: "SPSearch test".into(),
            body: "If you can read this & <this>, desktop notifications work".into(),
        };
        let handle = build(&notification, reads_markup()).show();
        assert!(handle.is_ok(), "{:?}", handle.err());
    }
}
