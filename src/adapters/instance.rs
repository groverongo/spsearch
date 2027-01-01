//! Ensures only one instance of the app runs for a given data folder, and lets
//! a second launch ask the running one to show its window.

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, BufRead, BufReader, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const LOCK_FILE: &str = "spsearch.lock";
const SOCKET_FILE: &str = "spsearch.sock";
const SHOW_MESSAGE: &str = "SHOW\n";
const OK_REPLY: &str = "OK\n";
const ONLY_USER: u32 = 0o600;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(2);
/// The instance that holds the lock binds its socket right after taking it, so
/// a launch at the same time may find no socket yet.
const CONNECT_ATTEMPTS: u32 = 10;
const CONNECT_RETRY: Duration = Duration::from_millis(100);

/// Result of trying to become the single running instance.
pub enum Acquired {
    First(InstanceGuard),
    /// Another instance was running, and showed its window.
    Notified,
    /// Another process holds the lock but didn't answer: a migration, an
    /// instance that couldn't create its socket, or one that hangs.
    Unresponsive(io::Error),
}

/// Holds the single-instance lock and removes the socket when dropped.
pub struct InstanceGuard {
    _lock: File,
    /// `None` if the socket couldn't be created, so later launches can't reach
    /// this instance.
    socket_path: Option<PathBuf>,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if let Some(socket_path) = &self.socket_path {
            let _ = fs::remove_file(socket_path);
        }
    }
}

/// Holds only the lock file, preventing migrations and the GUI from running at
/// the same time.
pub struct MigrateLock {
    _lock: File,
}

/// Tries to acquire the single-instance lock for `data_dir`. If another instance
/// holds it, asks that instance to open its window. Otherwise starts a listener
/// thread that calls `on_show` whenever another launch connects.
///
/// Fails only if the lock can't be taken. If the socket can't be created, the
/// app still runs, but later launches can't show its window.
pub fn acquire(data_dir: &Path, on_show: impl FnMut() + Send + 'static) -> io::Result<Acquired> {
    let socket_path = data_dir.join(SOCKET_FILE);
    let Some(lock) = try_lock(data_dir)? else {
        return Ok(match notify_existing(&socket_path) {
            Ok(()) => Acquired::Notified,
            Err(error) => Acquired::Unresponsive(error),
        });
    };
    let socket_path = match listen(&socket_path, on_show) {
        Ok(()) => Some(socket_path),
        Err(error) => {
            eprintln!(
                "Couldn't create {}, so launching SPSearch again won't show this window: {error}",
                socket_path.display()
            );
            let _ = fs::remove_file(&socket_path);
            None
        }
    };
    Ok(Acquired::First(InstanceGuard {
        _lock: lock,
        socket_path,
    }))
}

/// Replaces any socket left by an instance that crashed, which is safe as the
/// caller holds the lock, and answers launches on another thread.
fn listen(socket_path: &Path, mut on_show: impl FnMut() + Send + 'static) -> io::Result<()> {
    match fs::remove_file(socket_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(socket_path)?;
    fs::set_permissions(socket_path, fs::Permissions::from_mode(ONLY_USER))?;
    thread::Builder::new()
        .name("spsearch-instance".into())
        .spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        if handle_client(stream) {
                            on_show();
                        }
                    }
                    Err(error) => eprintln!("Couldn't answer a launch of SPSearch: {error}"),
                }
            }
        })?;
    Ok(())
}

/// Acquires the lock exclusively for running database migrations. Refuses if
/// another instance (GUI or another migrate command) holds it.
pub fn acquire_for_migrate(data_dir: &Path) -> io::Result<MigrateLock> {
    match try_lock(data_dir)? {
        Some(lock) => Ok(MigrateLock { _lock: lock }),
        None => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "SPSearch is currently running. Quit it before running migrations.",
        )),
    }
}

fn try_lock(data_dir: &Path) -> io::Result<Option<File>> {
    fs::create_dir_all(data_dir)?;
    let lock_path = data_dir.join(LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)?;
    fs::set_permissions(&lock_path, fs::Permissions::from_mode(ONLY_USER))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// Asks the instance listening at `socket_path` to show its window, and
/// succeeds only once it confirms.
fn notify_existing(socket_path: &Path) -> io::Result<()> {
    let mut stream = connect(socket_path)?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    stream.write_all(SHOW_MESSAGE.as_bytes())?;
    stream.flush()?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    if reply != OK_REPLY {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the running instance didn't confirm",
        ));
    }
    Ok(())
}

fn connect(socket_path: &Path) -> io::Result<UnixStream> {
    let mut attempt = 1;
    loop {
        match UnixStream::connect(socket_path) {
            Ok(stream) => return Ok(stream),
            Err(error)
                if attempt < CONNECT_ATTEMPTS
                    && matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
            {
                attempt += 1;
                thread::sleep(CONNECT_RETRY);
            }
            Err(error) => return Err(error),
        }
    }
}

fn handle_client(stream: UnixStream) -> bool {
    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    if reader.read_line(&mut line).is_err() || line != SHOW_MESSAGE {
        return false;
    }
    let mut stream = reader.into_inner();
    let _ = stream.write_all(OK_REPLY.as_bytes());
    let _ = stream.flush();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn second_launch_notifies_the_first_and_exits() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let guard = match acquire(dir.path(), move || {
            let _ = tx.send(());
        })
        .unwrap()
        {
            Acquired::First(guard) => guard,
            _ => panic!("expected first instance"),
        };

        assert!(matches!(
            acquire(dir.path(), || {}).unwrap(),
            Acquired::Notified
        ));
        rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let err = acquire_for_migrate(dir.path()).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);

        drop(guard);
        assert!(!dir.path().join(SOCKET_FILE).exists());
        assert!(acquire_for_migrate(dir.path()).is_ok());
    }

    #[test]
    fn launches_during_a_migration_report_that_nobody_answered() {
        let dir = tempfile::tempdir().unwrap();
        let _migrating = acquire_for_migrate(dir.path()).unwrap();
        let acquired = acquire(dir.path(), || panic!("nothing should be shown")).unwrap();
        let Acquired::Unresponsive(error) = acquired else {
            panic!("expected nobody to answer");
        };
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn stale_socket_is_replaced_when_no_instance_holds_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join(SOCKET_FILE);
        let listener = UnixListener::bind(&stale).unwrap();
        drop(listener);
        assert!(stale.exists());

        let Acquired::First(guard) = acquire(dir.path(), || {}).unwrap() else {
            panic!("expected to acquire despite stale socket");
        };
        assert!(stale.exists());
        drop(guard);
        assert!(!stale.exists());
    }

    #[test]
    fn concurrent_launches_pick_exactly_one_first_instance() {
        let dir = tempfile::tempdir().unwrap();
        let first_count = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(2));

        let attempt = |path: PathBuf, count: Arc<AtomicUsize>, barrier: Arc<Barrier>| {
            barrier.wait();
            match acquire(&path, || {}).unwrap() {
                Acquired::First(guard) => {
                    count.fetch_add(1, Ordering::SeqCst);
                    Some(guard)
                }
                Acquired::Notified => None,
                Acquired::Unresponsive(error) => {
                    panic!("the first instance didn't answer: {error}")
                }
            }
        };

        let p = dir.path().to_owned();
        let c = Arc::clone(&first_count);
        let b = Arc::clone(&barrier);
        let other = thread::spawn(move || attempt(p, c, b));
        let mine = attempt(dir.path().to_owned(), Arc::clone(&first_count), barrier);
        let theirs = other.join().unwrap();

        assert_eq!(first_count.load(Ordering::SeqCst), 1);
        assert_eq!(
            usize::from(mine.is_some()) + usize::from(theirs.is_some()),
            1
        );
    }
}
