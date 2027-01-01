//! Puts the app together: chooses the adapters, and starts it.

mod adapters;
mod application;
mod domain;
#[cfg(test)]
mod integration_tests;

#[cfg(not(feature = "mock"))]
use std::ffi::OsString;
use std::{io, process::ExitCode, rc::Rc};

#[cfg(feature = "mock")]
use adapters::mock::{MockEmbedder, MockStore};
use adapters::{
    desktop::{self, DesktopNotification},
    disk::Disk,
    tray::{self, TrayEvent, TrayHandle, TrayStatus},
    ui::{self, Activity, ExternalEvent, Integration},
};
#[cfg(not(feature = "mock"))]
use adapters::{
    gemini::Gemini,
    instance::{self, Acquired, InstanceGuard},
    sqlite::{self, Direction, SqliteStore},
};
use application::{
    Catalog,
    ports::{Embedder, Store},
};
use smol::channel::{Receiver, Sender};

#[cfg(feature = "mock")]
fn open_store() -> io::Result<impl Store> {
    Ok(MockStore::new())
}

#[cfg(not(feature = "mock"))]
fn open_store() -> io::Result<impl Store> {
    SqliteStore::open_default()
}

#[cfg(feature = "mock")]
fn choose_embedder() -> impl Embedder {
    MockEmbedder
}

#[cfg(not(feature = "mock"))]
fn choose_embedder() -> impl Embedder {
    Gemini::from_environment()
}

/// Handles `spsearch migrate up` and `spsearch migrate down`, which don't open a
/// window. Returns nothing for any other command.
#[cfg(not(feature = "mock"))]
fn run_migrate_command() -> Option<ExitCode> {
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next()? != "migrate" {
        return None;
    }
    let arguments: Vec<OsString> = arguments.collect();
    let Some(direction) = migrate_direction(&arguments) else {
        eprintln!("Usage: spsearch migrate <up|down>");
        return Some(ExitCode::FAILURE);
    };
    let _migrate_lock =
        match sqlite::default_data_dir().and_then(|dir| instance::acquire_for_migrate(&dir)) {
            Ok(lock) => lock,
            Err(error) => {
                eprintln!("{error}");
                return Some(ExitCode::FAILURE);
            }
        };
    Some(match sqlite::migrate_default(direction) {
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
fn migrate_direction(arguments: &[OsString]) -> Option<Direction> {
    match arguments {
        [direction] if direction == "up" => Some(Direction::Up),
        [direction] if direction == "down" => Some(Direction::Down),
        _ => None,
    }
}

/// Makes sure this is the only instance for the data folder. Returns nothing
/// if another one was running, and showed its window.
#[cfg(not(feature = "mock"))]
fn single_instance(events: Sender<ExternalEvent>) -> io::Result<Option<InstanceGuard>> {
    let data_dir = sqlite::default_data_dir()?;
    let on_show = move || {
        let _ = events.try_send(ExternalEvent::Show);
    };
    let acquired = instance::acquire(&data_dir, on_show).map_err(|error| {
        let message = format!("Couldn't make sure that SPSearch runs only once: {error}");
        io::Error::new(error.kind(), message)
    })?;
    match acquired {
        Acquired::First(guard) => Ok(Some(guard)),
        Acquired::Notified => Ok(None),
        Acquired::Unresponsive(error) => {
            let message = format!(
                "SPSearch is already running, or its database is being migrated, \
                 but it didn't respond: {error}"
            );
            Err(io::Error::new(error.kind(), message))
        }
    }
}

/// Connects the window with the desktop: the tray, if there is one, and
/// notifications. Clicking one sends [`ExternalEvent::ShowInbox`] to `events_tx`.
fn integration(
    events: Receiver<ExternalEvent>,
    events_tx: Sender<ExternalEvent>,
    tray: Option<TrayHandle>,
) -> Integration {
    let tray = tray.map(Rc::new);
    let (for_activity, for_visible, for_shutdown) = (tray.clone(), tray.clone(), tray);
    Integration {
        events,
        notify_desktop: Box::new(move |notification| {
            let events_tx = events_tx.clone();
            let notification = DesktopNotification {
                title: notification.kind.title().into(),
                body: notification.message.clone(),
                urgent: notification.kind.is_failure(),
            };
            desktop::show(notification, move || {
                let _ = events_tx.try_send(ExternalEvent::ShowInbox);
            });
        }),
        on_activity: Box::new(move |activity| {
            if let Some(tray) = &for_activity {
                tray.set_status(match activity {
                    Activity::Idle => TrayStatus::Idle,
                    Activity::Processing(percent) => TrayStatus::Processing(percent),
                    Activity::Failed => TrayStatus::Failed,
                });
            }
        }),
        tray_visible: Rc::new(move || for_visible.as_ref().is_some_and(|tray| tray.is_visible())),
        on_shutdown: Box::new(move || {
            if let Some(tray) = for_shutdown {
                tray.shutdown();
            }
        }),
    }
}

fn main() -> ExitCode {
    #[cfg(not(feature = "mock"))]
    if let Some(exit_code) = run_migrate_command() {
        return exit_code;
    }

    let (events_tx, events_rx) = smol::channel::unbounded();

    #[cfg(not(feature = "mock"))]
    let _instance_guard = match single_instance(events_tx.clone()) {
        Ok(Some(guard)) => guard,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => {
            // Shown in a window, as the app is usually started from a desktop.
            ui::run(move || Err(error), integration(events_rx, events_tx, None));
            return ExitCode::FAILURE;
        }
    };

    let events_for_tray = events_tx.clone();
    let tray = tray::spawn(move |event| {
        let event = match event {
            TrayEvent::Show => ExternalEvent::Show,
            TrayEvent::InterruptProcessing => ExternalEvent::InterruptProcessing,
            TrayEvent::Quit => ExternalEvent::Quit,
        };
        let _ = events_for_tray.try_send(event);
    });
    ui::run(
        || Catalog::load(open_store()?, Disk, choose_embedder()),
        integration(events_rx, events_tx, tray),
    );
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
        assert!(direction(&["up"]) == Some(Direction::Up));
        assert!(direction(&["down"]) == Some(Direction::Down));
        for refused in [&[][..], &["sideways"], &["down", "1"], &["down", "--help"]] {
            assert!(direction(refused).is_none(), "{refused:?}");
        }
    }
}
