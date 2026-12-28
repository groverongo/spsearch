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

/// Result of trying to become the single running instance.
pub enum Acquired {
    First(InstanceGuard),
    /// Another instance is already running and was asked to show its window.
    Existing,
}

/// Holds the single-instance lock and removes the socket when dropped.
pub struct InstanceGuard {
    _lock: File,
    socket_path: PathBuf,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket_path);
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
pub fn acquire(
    data_dir: &Path,
    mut on_show: impl FnMut() + Send + 'static,
) -> io::Result<Acquired> {
    let lock = match try_lock(data_dir)? {
        Some(lock) => lock,
        None => {
            notify_existing(&data_dir.join(SOCKET_FILE));
            return Ok(Acquired::Existing);
        }
    };

    let socket_path = data_dir.join(SOCKET_FILE);
    match fs::remove_file(&socket_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(&socket_path)?;
    fs::set_permissions(&socket_path, fs::Permissions::from_mode(ONLY_USER))?;

    thread::Builder::new()
        .name("spsearch-instance".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    continue;
                };
                if handle_client(stream) {
                    on_show();
                }
            }
        })?;

    Ok(Acquired::First(InstanceGuard {
        _lock: lock,
        socket_path,
    }))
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

fn notify_existing(socket_path: &Path) {
    let Ok(mut stream) = UnixStream::connect(socket_path) else {
        return;
    };
    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
    if stream.write_all(SHOW_MESSAGE.as_bytes()).is_err() {
        return;
    }
    let _ = stream.flush();
    let mut reply = String::new();
    let _ = BufReader::new(stream).read_line(&mut reply);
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
            Acquired::Existing => panic!("expected first instance"),
        };

        assert!(matches!(
            acquire(dir.path(), || {}).unwrap(),
            Acquired::Existing
        ));
        rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let err = acquire_for_migrate(dir.path()).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);

        drop(guard);
        assert!(!dir.path().join(SOCKET_FILE).exists());
        assert!(acquire_for_migrate(dir.path()).is_ok());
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
                Acquired::Existing => None,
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
