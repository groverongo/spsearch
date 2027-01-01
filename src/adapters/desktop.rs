//! Notifications on the desktop, over the XDG notifications D-Bus interface.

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

/// What to show on the desktop.
pub struct DesktopNotification {
    pub title: String,
    pub body: String,
    /// Whether it tells about something that went wrong.
    pub urgent: bool,
}

/// Shows `notification` on the desktop, and calls `on_open` if the user clicks
/// it. Talking to the desktop and waiting for the click happen on another
/// thread. Failures are only printed, as there's nothing else to tell.
pub fn show(notification: DesktopNotification, on_open: impl FnOnce() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("desktop-notification".into())
        .spawn(move || match build(&notification).show() {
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

fn build(notification: &DesktopNotification) -> Notification {
    let urgency = if notification.urgent {
        Urgency::Critical
    } else {
        Urgency::Normal
    };
    Notification::new()
        .appname(APP_NAME)
        .icon(APP_ID)
        .hint(Hint::DesktopEntry(APP_ID.into()))
        .urgency(urgency)
        .summary(&notification.title)
        .body(&notification.body)
        .action(DEFAULT_ACTION, DEFAULT_ACTION_LABEL)
        .finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example(urgent: bool) -> DesktopNotification {
        DesktopNotification {
            title: "Processing finished".into(),
            body: "Finished processing Notes. It has 3 documents".into(),
            urgent,
        }
    }

    #[test]
    fn notifications_name_the_app_and_can_be_clicked() {
        let built = build(&example(false));
        assert_eq!(built.appname, APP_NAME);
        assert_eq!(built.icon, APP_ID);
        assert_eq!(built.summary, "Processing finished");
        assert_eq!(built.body, "Finished processing Notes. It has 3 documents");
        assert_eq!(built.actions, [DEFAULT_ACTION, DEFAULT_ACTION_LABEL]);
        assert!(built.hints.contains(&Hint::DesktopEntry(APP_ID.into())));
        assert!(built.hints.contains(&Hint::Urgency(Urgency::Normal)));
    }

    #[test]
    fn failures_are_urgent() {
        let built = build(&example(true));
        assert!(built.hints.contains(&Hint::Urgency(Urgency::Critical)));
    }

    /// Shows a real notification. Run with `cargo test live_desktop -- --ignored`
    /// in a desktop session, and look for it.
    #[test]
    #[ignore = "shows a notification on the desktop"]
    fn live_desktop_notification_is_shown() {
        let notification = DesktopNotification {
            title: "SPSearch test".into(),
            body: "If you can read this, desktop notifications work".into(),
            urgent: false,
        };
        let handle = build(&notification).show();
        assert!(handle.is_ok(), "{:?}", handle.err());
    }
}
