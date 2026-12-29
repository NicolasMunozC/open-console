//! Single-instance handling for the desktop app.
//!
//! Opening the app from the menu while it is already running must focus the
//! existing window instead of starting a second app. The mechanism uses only
//! the standard library: an advisory `flock` lock plus a private Unix socket
//! in `$XDG_RUNTIME_DIR/open-console/` (the directory `ocd` owns). The app
//! never changes that directory's permissions and never touches `ocd`'s files
//! (`ocd.sock`, `ocd.lock`, `consoles/`).

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const RUNTIME_SUBDIR: &str = "open-console";
pub const LOCK_FILE_NAME: &str = "open-console-desktop.lock";
pub const SOCKET_FILE_NAME: &str = "open-console-desktop.sock";

const SHOW_REQUEST: &[u8] = b"show\n";
const SHOW_ACK: &[u8] = b"ok\n";
const MAX_REQUEST_BYTES: usize = 64;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_RETRY: Duration = Duration::from_millis(10);
const ACCEPT_POLL: Duration = Duration::from_millis(25);
const ACCEPT_ERROR_PAUSE: Duration = Duration::from_millis(200);
const ACCEPT_LOG_EVERY: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_millis(250);
const ACK_TIMEOUT: Duration = Duration::from_millis(500);

/// What this process should do after trying to become the single instance.
pub enum SingletonOutcome {
    /// This process owns the lock and the show-request socket.
    Primary(PrimaryInstance),
    /// Another live process owns the lock; a fixed `show` request was sent.
    Secondary {
        show_sent: bool,
        error: Option<String>,
    },
    /// The runtime directory is unavailable; the app starts normally and logs
    /// the reason instead of running without a visible window.
    Disabled { reason: String },
}

/// Holds the advisory lock and the listening socket of the primary instance.
/// Dropping it closes the listener and removes the socket; an abrupt exit
/// (a crash) leaves a stale socket that the next start recovers.
pub struct PrimaryInstance {
    _lock: File,
    socket: PathBuf,
    stop: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl PrimaryInstance {
    #[cfg(test)]
    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    #[cfg(test)]
    pub fn lock_path(&self) -> PathBuf {
        self.socket
            .parent()
            .map(|parent| parent.join(LOCK_FILE_NAME))
            .unwrap_or_default()
    }
}

impl Drop for PrimaryInstance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.listener.take() {
            let _ = handle.join();
        }
        if let Ok(meta) = fs::symlink_metadata(&self.socket) {
            if meta.file_type().is_socket() {
                let _ = fs::remove_file(&self.socket);
            }
        }
    }
}

fn lock_disabled(lock_path: &Path, err: io::Error) -> SingletonOutcome {
    SingletonOutcome::Disabled {
        reason: format!(
            "cannot lock single-instance file {}: {err}",
            lock_path.display()
        ),
    }
}

/// Acquires the singleton lock or signals the running instance. `on_show` is
/// called from the listener thread for each accepted `show` request.
pub fn acquire(runtime_base: &Path, on_show: impl Fn() + Send + 'static) -> SingletonOutcome {
    acquire_impl(runtime_base, on_show, 0)
}

fn acquire_impl(
    runtime_base: &Path,
    on_show: impl Fn() + Send + 'static,
    injected_accept_errors: usize,
) -> SingletonOutcome {
    let dir = runtime_base.join(RUNTIME_SUBDIR);
    if let Err(err) = ensure_runtime_subdir(&dir) {
        return SingletonOutcome::Disabled {
            reason: format!("cannot use runtime directory {}: {err}", dir.display()),
        };
    }

    let lock_path = dir.join(LOCK_FILE_NAME);
    let lock_file = match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(err) => {
            return SingletonOutcome::Disabled {
                reason: format!(
                    "cannot open single-instance lock {}: {err}",
                    lock_path.display()
                ),
            }
        }
    };
    let _ = fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600));
    match lock_file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            let socket_path = dir.join(SOCKET_FILE_NAME);
            match signal_show(&socket_path) {
                Ok(()) => {
                    return SingletonOutcome::Secondary {
                        show_sent: true,
                        error: None,
                    }
                }
                Err(err) => match lock_file.try_lock() {
                    Ok(()) => {}
                    Err(std::fs::TryLockError::WouldBlock) => {
                        return SingletonOutcome::Secondary {
                            show_sent: false,
                            error: Some(format!("cannot signal {}: {err}", socket_path.display())),
                        }
                    }
                    Err(std::fs::TryLockError::Error(lock_err)) => {
                        return lock_disabled(&lock_path, lock_err)
                    }
                },
            }
        }
        Err(std::fs::TryLockError::Error(err)) => {
            return SingletonOutcome::Disabled {
                reason: format!(
                    "cannot lock single-instance file {}: {err}",
                    lock_path.display()
                ),
            }
        }
    }

    let socket_path = dir.join(SOCKET_FILE_NAME);
    if let Err(reason) = prepare_socket_path(&socket_path) {
        return SingletonOutcome::Disabled { reason };
    }
    let listener = match UnixListener::bind(&socket_path) {
        Ok(listener) => listener,
        Err(err) => {
            return SingletonOutcome::Disabled {
                reason: format!(
                    "cannot bind single-instance socket {}: {err}",
                    socket_path.display()
                ),
            }
        }
    };
    if let Err(err) = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(&socket_path);
        return SingletonOutcome::Disabled {
            reason: format!(
                "cannot set mode 0600 on single-instance socket {}: {err}",
                socket_path.display()
            ),
        };
    }
    if let Err(err) = listener.set_nonblocking(true) {
        let _ = fs::remove_file(&socket_path);
        return SingletonOutcome::Disabled {
            reason: format!(
                "cannot configure single-instance socket {}: {err}",
                socket_path.display()
            ),
        };
    }

    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    let callback: Box<dyn Fn() + Send> = Box::new(on_show);
    let listener_thread = match thread::Builder::new()
        .name("single-instance".to_string())
        .spawn(move || {
            let mut injected_errors = injected_accept_errors;
            let mut last_error_log: Option<Instant> = None;
            loop {
                if thread_stop.load(Ordering::Relaxed) {
                    break;
                }
                let accepted = if injected_errors > 0 {
                    injected_errors -= 1;
                    Err(io::Error::other("injected accept error"))
                } else {
                    listener.accept()
                };
                match accepted {
                    Ok((stream, _)) => handle_connection(stream, &*callback),
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(ACCEPT_POLL);
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => {
                        let now = Instant::now();
                        if last_error_log.is_none_or(|last| now - last >= ACCEPT_LOG_EVERY) {
                            eprintln!("[desktop] instance: accept error: {err}; retrying");
                            last_error_log = Some(now);
                        }
                        thread::sleep(ACCEPT_ERROR_PAUSE);
                    }
                }
            }
        }) {
        Ok(handle) => handle,
        Err(err) => {
            let _ = fs::remove_file(&socket_path);
            return SingletonOutcome::Disabled {
                reason: format!("cannot start single-instance listener: {err}"),
            };
        }
    };

    SingletonOutcome::Primary(PrimaryInstance {
        _lock: lock_file,
        socket: socket_path,
        stop,
        listener: Some(listener_thread),
    })
}

fn ensure_runtime_subdir(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} is a symlink", dir.display()),
        )),
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} is not a directory", dir.display()),
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            match builder.create(dir) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    let meta = fs::symlink_metadata(dir)?;
                    if meta.is_dir() && !meta.file_type().is_symlink() {
                        Ok(())
                    } else {
                        Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            format!("{} is not a directory", dir.display()),
                        ))
                    }
                }
                Err(err) => Err(err),
            }
        }
        Err(err) => Err(err),
    }
}

fn current_uid() -> Option<u32> {
    fs::metadata("/proc/self").ok().map(|meta| meta.uid())
}

fn prepare_socket_path(path: &Path) -> Result<(), String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(format!(
                "cannot inspect single-instance socket {}: {err}",
                path.display()
            ))
        }
    };
    if !meta.file_type().is_socket() {
        return Err(format!(
            "single-instance socket path {} exists and is not a socket; refusing to replace it",
            path.display()
        ));
    }
    if current_uid().is_some_and(|uid| meta.uid() != uid) {
        return Err(format!(
            "single-instance socket {} is not owned by the current user; refusing to replace it",
            path.display()
        ));
    }
    fs::remove_file(path).map_err(|err| {
        format!(
            "cannot remove stale single-instance socket {}: {err}",
            path.display()
        )
    })
}

fn signal_show(socket: &Path) -> io::Result<()> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match UnixStream::connect(socket) {
            Ok(mut stream) => {
                stream.set_write_timeout(Some(Duration::from_millis(500)))?;
                stream.write_all(SHOW_REQUEST)?;
                stream.flush()?;
                stream.shutdown(std::net::Shutdown::Write)?;
                stream.set_read_timeout(Some(ACK_TIMEOUT))?;
                let mut ack = [0u8; SHOW_ACK.len()];
                stream
                    .read_exact(&mut ack)
                    .map_err(|err| io::Error::other(format!("no acknowledge: {err}")))?;
                if ack != SHOW_ACK {
                    return Err(io::Error::other("invalid show acknowledgement"));
                }
                return Ok(());
            }
            Err(err) => {
                if Instant::now() >= deadline {
                    return Err(err);
                }
                thread::sleep(CONNECT_RETRY);
            }
        }
    }
}

fn handle_connection(mut stream: UnixStream, on_show: &dyn Fn()) {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let mut request = Vec::new();
    let mut chunk = [0u8; 32];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                if request.len() + read > MAX_REQUEST_BYTES {
                    return;
                }
                request.extend_from_slice(&chunk[..read]);
                if request.contains(&b'\n') {
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    if request == SHOW_REQUEST || request == b"show" {
        on_show();
        let _ = stream.write_all(SHOW_ACK);
    }
}

/// Same as [`acquire`], resolving `$XDG_RUNTIME_DIR` from an explicit value so
/// tests can exercise the missing/relative cases without touching the host.
pub fn acquire_from_env_value(
    runtime_dir: Option<OsString>,
    on_show: impl Fn() + Send + 'static,
) -> SingletonOutcome {
    let Some(value) = runtime_dir.filter(|value| !value.is_empty()) else {
        return SingletonOutcome::Disabled {
            reason: "XDG_RUNTIME_DIR is not set; starting without single-instance socket"
                .to_string(),
        };
    };
    let base = PathBuf::from(value);
    if !base.is_absolute() {
        return SingletonOutcome::Disabled {
            reason:
                "XDG_RUNTIME_DIR is not an absolute path; starting without single-instance socket"
                    .to_string(),
        };
    }
    acquire(&base, on_show)
}

/// Resolves `$XDG_RUNTIME_DIR` and acquires the singleton lock or signals the
/// running instance.
pub fn acquire_from_env(on_show: impl Fn() + Send + 'static) -> SingletonOutcome {
    acquire_from_env_value(std::env::var_os("XDG_RUNTIME_DIR"), on_show)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::sync::Barrier;

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct TempBase {
        path: PathBuf,
    }

    impl TempBase {
        fn new() -> Self {
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!("oc-si-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp base");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod base");
            Self { path }
        }

        fn runtime(&self) -> PathBuf {
            self.path.join(RUNTIME_SUBDIR)
        }
    }

    impl Drop for TempBase {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn primary(outcome: SingletonOutcome) -> PrimaryInstance {
        match outcome {
            SingletonOutcome::Primary(guard) => guard,
            SingletonOutcome::Secondary { show_sent, error } => {
                panic!("expected primary, got secondary show_sent={show_sent} error={error:?}")
            }
            SingletonOutcome::Disabled { reason } => {
                panic!("expected primary, got disabled: {reason}")
            }
        }
    }

    #[test]
    fn first_start_is_primary_and_second_sends_show() {
        let base = TempBase::new();
        let (tx, rx) = mpsc::channel::<()>();
        let first = acquire(&base.path, move || {
            let _ = tx.send(());
        });
        let guard = primary(first);

        let dir_meta = fs::metadata(base.runtime()).expect("runtime subdir created");
        assert_eq!(dir_meta.permissions().mode() & 0o777, 0o700);
        let socket_meta = fs::symlink_metadata(guard.socket_path()).expect("socket exists");
        assert!(socket_meta.file_type().is_socket());
        assert_eq!(socket_meta.permissions().mode() & 0o777, 0o600);
        let lock_meta = fs::metadata(guard.lock_path()).expect("lock exists");
        assert_eq!(lock_meta.permissions().mode() & 0o777, 0o600);

        let second = acquire(&base.path, || panic!("secondary must not become primary"));
        match second {
            SingletonOutcome::Secondary { show_sent, error } => {
                assert!(show_sent, "show request was sent: {error:?}");
                assert!(error.is_none(), "{error:?}");
            }
            _ => panic!("second instance must be secondary"),
        }
        rx.recv_timeout(Duration::from_secs(2))
            .expect("primary received show");

        let third = acquire(&base.path, || panic!("third must not become primary"));
        assert!(matches!(
            third,
            SingletonOutcome::Secondary {
                show_sent: true,
                error: None
            }
        ));
        rx.recv_timeout(Duration::from_secs(2))
            .expect("primary received second show");
        assert!(rx.try_recv().is_err());

        let socket = guard.socket_path().to_path_buf();
        drop(guard);
        assert!(!socket.exists(), "graceful drop removes the socket");
    }

    #[test]
    fn existing_runtime_directory_and_ocd_files_are_not_modified() {
        let base = TempBase::new();
        let dir = base.runtime();
        fs::create_dir(&dir).expect("create runtime subdir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).expect("chmod dir");
        fs::write(dir.join("ocd.sock"), b"ocd socket bytes").expect("write ocd.sock");
        fs::write(dir.join("ocd.lock"), b"ocd lock bytes").expect("write ocd.lock");
        fs::create_dir(dir.join("consoles")).expect("create consoles dir");

        let guard = primary(acquire(&base.path, || {}));

        let mode = fs::metadata(&dir)
            .expect("dir metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o750, "the app must not change the directory mode");
        assert_eq!(
            fs::read(dir.join("ocd.sock")).expect("read ocd.sock"),
            b"ocd socket bytes"
        );
        assert_eq!(
            fs::read(dir.join("ocd.lock")).expect("read ocd.lock"),
            b"ocd lock bytes"
        );
        assert!(dir.join("consoles").is_dir());
        drop(guard);
    }

    #[test]
    fn crash_helper() {
        let Ok(base) = std::env::var("OC_SINGLETON_CRASH_BASE") else {
            return;
        };
        let outcome = acquire(Path::new(&base), || {});
        assert!(matches!(outcome, SingletonOutcome::Primary(_)));
        // Exit without running drop: leaves the socket behind and lets the
        // kernel release the advisory lock, exactly like a crash.
        std::process::exit(0);
    }

    #[test]
    fn stale_socket_after_a_crash_is_recovered() {
        let base = TempBase::new();
        let status = std::process::Command::new(std::env::current_exe().expect("current exe"))
            .args([
                "--exact",
                "single_instance::tests::crash_helper",
                "--nocapture",
            ])
            .env("OC_SINGLETON_CRASH_BASE", &base.path)
            .status()
            .expect("spawn crash helper");
        assert!(status.success(), "crash helper: {status:?}");

        let stale_socket = base.runtime().join(SOCKET_FILE_NAME);
        let stale_meta = fs::symlink_metadata(&stale_socket).expect("stale socket left behind");
        assert!(stale_meta.file_type().is_socket());
        assert!(base.runtime().join(LOCK_FILE_NAME).is_file());

        let (tx, rx) = mpsc::channel::<()>();
        let guard = primary(acquire(&base.path, move || {
            let _ = tx.send(());
        }));
        assert_eq!(guard.socket_path(), stale_socket);
        let second = acquire(&base.path, || {});
        assert!(matches!(
            second,
            SingletonOutcome::Secondary {
                show_sent: true,
                error: None
            }
        ));
        rx.recv_timeout(Duration::from_secs(2))
            .expect("recovered primary receives show");
    }

    #[test]
    fn malformed_and_unknown_requests_are_ignored() {
        let base = TempBase::new();
        let (tx, rx) = mpsc::channel::<()>();
        let guard = primary(acquire(&base.path, move || {
            let _ = tx.send(());
        }));
        let socket = guard.socket_path().to_path_buf();

        let send = |bytes: &[u8]| {
            let mut stream = UnixStream::connect(&socket).expect("connect");
            stream.write_all(bytes).expect("write request");
        };
        send(b"quit\n");
        send(b"show please\n");
        send(b"SHOW\n");
        send(b"");
        send(&[b's'; MAX_REQUEST_BYTES + 16]);
        thread::sleep(Duration::from_millis(150));
        assert!(
            rx.try_recv().is_err(),
            "malformed or unknown requests must not show the window"
        );

        send(SHOW_REQUEST);
        rx.recv_timeout(Duration::from_secs(2))
            .expect("valid show request still works");
    }

    #[test]
    fn racing_starts_produce_one_primary_and_all_others_signal_it() {
        let base = TempBase::new();
        let shows = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(6));
        let mut handles = Vec::new();
        for _ in 0..6 {
            let path = base.path.clone();
            let barrier = barrier.clone();
            let shows = shows.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                acquire(&path, move || {
                    shows.fetch_add(1, Ordering::SeqCst);
                })
            }));
        }
        let outcomes: Vec<SingletonOutcome> = handles
            .into_iter()
            .map(|handle| handle.join().expect("start thread"))
            .collect();
        let mut primary_guard = None;
        let mut secondaries = 0;
        for outcome in outcomes {
            match outcome {
                SingletonOutcome::Primary(guard) => {
                    assert!(primary_guard.is_none(), "more than one primary");
                    primary_guard = Some(guard);
                }
                SingletonOutcome::Secondary { show_sent, error } => {
                    assert!(show_sent, "secondary show failed: {error:?}");
                    assert!(error.is_none(), "{error:?}");
                    secondaries += 1;
                }
                SingletonOutcome::Disabled { reason } => panic!("disabled: {reason}"),
            }
        }
        assert!(primary_guard.is_some(), "one primary");
        assert_eq!(secondaries, 5);
        let deadline = Instant::now() + Duration::from_secs(3);
        while shows.load(Ordering::SeqCst) < secondaries && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            shows.load(Ordering::SeqCst),
            secondaries,
            "primary received every secondary's show request"
        );
        drop(primary_guard);

        let (tx, rx) = mpsc::channel::<()>();
        let guard = primary(acquire(&base.path, move || {
            let _ = tx.send(());
        }));
        assert!(matches!(
            acquire(&base.path, || {}),
            SingletonOutcome::Secondary {
                show_sent: true,
                error: None
            }
        ));
        rx.recv_timeout(Duration::from_secs(2))
            .expect("new primary works after the old one drops");
        drop(guard);
    }

    #[test]
    fn accept_errors_do_not_kill_the_listener() {
        let base = TempBase::new();
        let (tx, rx) = mpsc::channel::<()>();
        let _guard = primary(acquire_impl(&base.path, move || tx.send(()).unwrap(), 3));
        thread::sleep(ACCEPT_ERROR_PAUSE * 3 + Duration::from_millis(50));
        assert!(matches!(
            acquire(&base.path, || panic!("must not become primary")),
            SingletonOutcome::Secondary {
                show_sent: true,
                error: None
            }
        ));
        rx.recv_timeout(Duration::from_secs(2))
            .expect("show after errors");
    }

    #[test]
    fn show_without_acknowledgement_is_not_reported_as_sent() {
        let base = TempBase::new();
        let dir = base.runtime();
        fs::create_dir_all(&dir).unwrap();
        let (lock_path, socket_path) = (dir.join(LOCK_FILE_NAME), dir.join(SOCKET_FILE_NAME));
        let open_locked = || {
            let lock = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
                .unwrap();
            lock.try_lock().unwrap();
            lock
        };
        let lock = open_locked();
        let _listener = UnixListener::bind(&socket_path).unwrap();
        match acquire(&base.path, || panic!("must not become primary")) {
            SingletonOutcome::Secondary {
                show_sent: false,
                error: Some(error),
            } => assert!(error.contains("acknowledge"), "clear reason: {error}"),
            _ => panic!("no acknowledgement must not report success"),
        }
        drop(lock);
        fs::remove_file(&socket_path).unwrap();
        let lock = open_locked();
        let _listener = UnixListener::bind(&socket_path).unwrap();
        let releaser = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            drop(lock);
        });
        let _guard = primary(acquire(&base.path, || {}));
        releaser.join().unwrap();
    }

    #[test]
    fn missing_or_relative_runtime_dir_starts_normally_with_a_reason() {
        for value in [
            None,
            Some(OsString::from("")),
            Some(OsString::from("relative")),
        ] {
            match acquire_from_env_value(value, || {}) {
                SingletonOutcome::Disabled { reason } => {
                    assert!(
                        reason.contains("XDG_RUNTIME_DIR"),
                        "reason must name XDG_RUNTIME_DIR: {reason}"
                    );
                }
                _ => panic!("missing or relative XDG_RUNTIME_DIR must disable single-instance"),
            }
        }
        let base = TempBase::new();
        let outcome = acquire_from_env_value(Some(base.path.as_os_str().to_os_string()), || {});
        let guard = primary(outcome);
        assert_eq!(guard.socket_path(), base.runtime().join(SOCKET_FILE_NAME));
    }

    #[test]
    fn show_does_not_depend_on_the_host_runtime_dir() {
        // Guard against tests accidentally using the real daemon directory:
        // every test above passes an explicit temporary runtime base.
        assert_eq!(RUNTIME_SUBDIR, "open-console");
        assert_ne!(LOCK_FILE_NAME, "ocd.lock");
        assert_ne!(SOCKET_FILE_NAME, "ocd.sock");
    }
}
