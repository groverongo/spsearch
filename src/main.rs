//! Puts the app together: chooses the adapters, and starts it.

mod adapters;
mod application;
mod domain;
#[cfg(test)]
mod integration_tests;

#[cfg(not(feature = "mock"))]
use std::ffi::OsString;
use std::{io, process::ExitCode};

#[cfg(feature = "mock")]
use adapters::mock::{MockEmbedder, MockStore};
use adapters::{
    disk::Disk,
    tray::{self, TrayEvent},
    ui::{self, ExternalEvent, Integration},
};
#[cfg(not(feature = "mock"))]
use adapters::{
    gemini::Gemini,
    instance::{self, Acquired},
    sqlite::{self, Direction, SqliteStore},
};
use application::{
    Catalog,
    ports::{Embedder, Store},
};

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

fn main() -> ExitCode {
    #[cfg(not(feature = "mock"))]
    if let Some(exit_code) = run_migrate_command() {
        return exit_code;
    }

    let (events_tx, events_rx) = smol::channel::unbounded();

    #[cfg(not(feature = "mock"))]
    let _instance_guard = {
        let data_dir = match sqlite::default_data_dir() {
            Ok(dir) => dir,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        };
        let show_tx = events_tx.clone();
        match instance::acquire(&data_dir, move || {
            let _ = show_tx.try_send(ExternalEvent::Show);
        }) {
            Ok(Acquired::First(guard)) => guard,
            Ok(Acquired::Existing) => return ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Couldn't acquire single-instance lock: {error}");
                return ExitCode::FAILURE;
            }
        }
    };

    let tray_tx = events_tx;
    let tray = tray::spawn(move |event| {
        let event = match event {
            TrayEvent::Show => ExternalEvent::Show,
            TrayEvent::InterruptProcessing => ExternalEvent::InterruptProcessing,
            TrayEvent::Quit => ExternalEvent::Quit,
        };
        let _ = tray_tx.try_send(event);
    });
    let integration = match tray {
        Some(tray) => {
            let tray = std::rc::Rc::new(tray);
            let progress = std::rc::Rc::clone(&tray);
            let shutdown = std::rc::Rc::clone(&tray);
            Integration {
                events: events_rx,
                on_progress: Box::new(move |percent| progress.set_progress(percent)),
                on_shutdown: Box::new(move || shutdown.shutdown()),
            }
        }
        None => Integration {
            events: events_rx,
            on_progress: Box::new(|_| {}),
            on_shutdown: Box::new(|| {}),
        },
    };

    ui::run(
        || Catalog::load(open_store()?, Disk, choose_embedder()),
        integration,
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
