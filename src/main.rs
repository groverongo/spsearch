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
use adapters::{disk::Disk, ui};
#[cfg(not(feature = "mock"))]
use adapters::{
    gemini::Gemini,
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

    ui::run(|| Catalog::load(open_store()?, Disk, choose_embedder()));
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
