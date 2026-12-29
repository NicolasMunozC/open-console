//! Moonlight pairing and device management through a running console's
//! Sunshine web API. Secrets (password, PIN, certificates and Sunshine state)
//! never appear in errors, API answers or debug output.

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, Error as RustlsError, SignatureScheme,
    StreamOwned,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::ffi::CString;
use std::fmt;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_RESPONSE_BYTES: u64 = 256 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_PASSWORD_BYTES: u64 = 256;
const MAX_CERT_BYTES: u64 = 64 * 1024;
const MAX_STATE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CLIENT_NAME_BYTES: usize = 128;
const POLL_INTERVAL: Duration = Duration::from_millis(25);

fn env_ms(name: &str, default_ms: u64, minimum_ms: u64) -> Duration {
    crate::test_overrides::var(name)
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value >= minimum_ms)
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_millis(default_ms))
}

fn request_timeout() -> Duration {
    env_ms("OCD_PAIRING_REQUEST_TIMEOUT_MS", 5_000, 20)
}

fn pairing_timeout() -> Duration {
    env_ms("OCD_PAIRING_TIMEOUT_MS", 30_000, 20)
}

fn confirm_timeout() -> Duration {
    env_ms("OCD_PAIRING_CONFIRM_TIMEOUT_MS", 2_000, 20)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequest {
    pub id: String,
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedDevice {
    pub name: String,
    pub uuid: String,
    pub enabled: bool,
}

struct DeviceListing {
    devices: Vec<PairedDevice>,
    unreadable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingFailure {
    pub error: PairingError,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairOutcome {
    pub device: Option<PairedDevice>,
    pub confirmed: bool,
    pub previously_paired: bool,
    pub replaced: Vec<PairedDevice>,
    pub remaining: Vec<PairedDevice>,
    pub unverified: Vec<PairedDevice>,
    pub failure: Option<PairingFailure>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemovalProvisional {
    Pending,
    ReportedRemoved,
    ReportedNotRemoved,
    Unverified,
}

enum RemovalInterrupt {
    Deadline,
    Stopped,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingError {
    UnknownConsole {
        console: u32,
    },
    ConsoleNotRunning {
        console: u32,
    },
    CredentialsUnavailable {
        console: u32,
    },
    CertificateUnavailable {
        console: u32,
    },
    CertificateMismatch {
        console: u32,
    },
    SunshineUnavailable {
        console: u32,
    },
    SunshineAuthFailed {
        console: u32,
    },
    SunshineUnexpected {
        console: u32,
        status: u16,
    },
    SunshineBadResponse {
        console: u32,
    },
    NoPendingRequest {
        console: u32,
    },
    MultiplePendingRequests {
        console: u32,
        requests: Vec<PairingRequest>,
    },
    RequestNotFound {
        console: u32,
        id: String,
    },
    PinRejected {
        console: u32,
    },
    PairingTimeout {
        console: u32,
    },
    PairingNotConfirmed {
        console: u32,
    },
    DuplicateCleanupFailed {
        console: u32,
    },
    StateUnavailable {
        console: u32,
    },
    DeviceNotFound {
        console: u32,
        device: String,
    },
    ConsoleHasDevice {
        console: u32,
        devices: Vec<PairedDevice>,
    },
    MalformedDeviceList {
        console: u32,
    },
    Busy {
        console: u32,
    },
}

#[derive(Default)]
pub struct PairingGate {
    busy: Mutex<BTreeSet<u32>>,
}

pub struct PairingSlot {
    gate: Arc<PairingGate>,
    console: u32,
}

impl PairingGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn try_acquire(self: &Arc<Self>, console: u32) -> Option<PairingSlot> {
        let mut busy = self
            .busy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if busy.insert(console) {
            Some(PairingSlot {
                gate: Arc::clone(self),
                console,
            })
        } else {
            None
        }
    }
}

impl Drop for PairingSlot {
    fn drop(&mut self) {
        let mut busy = self
            .gate
            .busy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        busy.remove(&self.console);
    }
}

pub fn maybe_panic_for_test() {
    #[cfg(debug_assertions)]
    {
        if let Some(marker) = crate::test_overrides::path("OCD_TEST_PAIRING_PANIC_MARKER") {
            if std::fs::remove_file(&marker).is_ok() {
                panic!("test pairing panic");
            }
        }
    }
}

impl fmt::Display for PairingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownConsole { console } => write!(f, "console {console} does not exist"),
            Self::ConsoleNotRunning { console } => {
                write!(f, "console {console} is not running")
            }
            Self::CredentialsUnavailable { console } => write!(
                f,
                "console {console} Sunshine password is not available; is the console running?"
            ),
            Self::CertificateUnavailable { console } => write!(
                f,
                "console {console} Sunshine certificate is not available"
            ),
            Self::CertificateMismatch { console } => write!(
                f,
                "console {console} Sunshine presented a different certificate"
            ),
            Self::SunshineUnavailable { console } => {
                write!(f, "console {console} Sunshine is not answering")
            }
            Self::SunshineAuthFailed { console } => write!(
                f,
                "console {console} Sunshine rejected the daemon credentials"
            ),
            Self::SunshineUnexpected { console, status } => write!(
                f,
                "console {console} Sunshine returned an unexpected response (HTTP {status})"
            ),
            Self::SunshineBadResponse { console } => write!(
                f,
                "console {console} Sunshine returned an unexpected response"
            ),
            Self::NoPendingRequest { console } => write!(
                f,
                "no pairing request is waiting for console {console}; ask Moonlight for a PIN first"
            ),
            Self::MultiplePendingRequests { console, requests } => {
                write!(
                    f,
                    "{} pairing requests are waiting for console {console}: ",
                    requests.len()
                )?;
                for (index, request) in requests.iter().enumerate() {
                    if index > 0 {
                        write!(f, ", ")?;
                    }
                    let name = if request.name.is_empty() {
                        "?"
                    } else {
                        &request.name
                    };
                    let address = if request.address.is_empty() {
                        "?"
                    } else {
                        &request.address
                    };
                    write!(f, "{name} ({address}) [{}]", request.id)?;
                }
                write!(f, "; choose one with --request <id>")
            }
            Self::RequestNotFound { console, id } => write!(
                f,
                "pairing request '{id}' is no longer waiting for console {console}; ask Moonlight for a new PIN"
            ),
            Self::PinRejected { console } => write!(
                f,
                "the PIN was rejected or the pairing request expired for console {console}; ask Moonlight for a new PIN"
            ),
            Self::PairingTimeout { console } => write!(
                f,
                "pairing for console {console} timed out waiting for Sunshine to answer the PIN"
            ),
            Self::PairingNotConfirmed { console } => write!(
                f,
                "console {console} did not record a new paired device before the confirmation wait ended; pairing was not confirmed"
            ),
            Self::DuplicateCleanupFailed { console } => write!(
                f,
                "the paired device for console {console} could not be verified afterwards; check paired devices with ocd console devices {console}"
            ),
            Self::StateUnavailable { console } => write!(
                f,
                "the device was paired to console {console}, but Sunshine's state could not be checked; check paired devices with ocd console devices {console}"
            ),
            Self::DeviceNotFound { console, device } => {
                write!(f, "console {console} has no paired device '{device}'")
            }
            Self::ConsoleHasDevice { console, devices } => {
                let labels = devices
                    .iter()
                    .map(device_label)
                    .collect::<Vec<_>>()
                    .join(", ");
                if devices.len() == 1 {
                    write!(
                        f,
                        "console {console} already has a paired device {labels}; use replace to pair a new device and remove it (CLI: --replace, API: \"replace\": true)"
                    )
                } else {
                    write!(
                        f,
                        "console {console} already has {} paired devices: {labels}; use replace to pair a new device and remove them (CLI: --replace, API: \"replace\": true)",
                        devices.len()
                    )
                }
            }
            Self::MalformedDeviceList { console } => write!(
                f,
                "console {console} has a device record ocd can't read (missing a readable uuid); clear all devices with ocd console unpair {console} --all"
            ),
            Self::Busy { console } => write!(
                f,
                "console {console} already has a pairing or unpairing in progress"
            ),
        }
    }
}

impl std::error::Error for PairingError {}

pub fn valid_pin(pin: &str) -> bool {
    pin.len() == 4 && pin.bytes().all(|byte| byte.is_ascii_digit())
}

pub fn valid_pairing_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn valid_client_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_CLIENT_NAME_BYTES
}

pub fn valid_device_id(device: &str) -> bool {
    !device.is_empty()
        && device.len() <= 64
        && device
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn device_label(device: &PairedDevice) -> String {
    if device.name.is_empty() {
        format!("'<unnamed>' ({})", device.uuid)
    } else {
        format!("'{}' ({})", device.name, device.uuid)
    }
}

fn device_list(devices: &[PairedDevice]) -> String {
    if devices.is_empty() {
        "none".to_string()
    } else {
        devices
            .iter()
            .map(device_label)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn old_device_summary(devices: &[PairedDevice]) -> String {
    if devices.is_empty() {
        "none".to_string()
    } else {
        let noun = if devices.len() == 1 {
            "old device"
        } else {
            "old devices"
        };
        format!("{} {noun}: {}", devices.len(), device_list(devices))
    }
}

fn sanitize_text(value: &str, max_chars: usize) -> String {
    crate::text::bounded_echo(value, max_chars)
}

fn truncate_utf8_bytes(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

fn json_truthy(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::String(value) => value.eq_ignore_ascii_case("true"),
        Value::Number(value) => value.as_i64().is_some_and(|number| number != 0),
        _ => false,
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = chunk[0] as u32;
        let second = chunk.get(1).copied().unwrap_or(0) as u32;
        let third = chunk.get(2).copied().unwrap_or(0) as u32;
        let combined = (first << 16) | (second << 8) | third;
        out.push(TABLE[((combined >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((combined >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((combined >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(combined & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn operation_timeout() -> Duration {
    env_ms("OCD_PAIRING_OPERATION_TIMEOUT_MS", 60_000, 20)
}

#[derive(Clone, Copy)]
struct Deadline {
    at: Instant,
}

impl Deadline {
    fn new(timeout: Duration) -> Self {
        Self {
            at: Instant::now() + timeout,
        }
    }

    fn remaining(&self) -> Option<Duration> {
        let now = Instant::now();
        if now >= self.at {
            None
        } else {
            Some(self.at - now)
        }
    }

    fn expired_or_imminent(&self) -> bool {
        Instant::now() + Duration::from_millis(50) >= self.at
    }

    fn limit(&self, other: Instant) -> Instant {
        if other < self.at {
            other
        } else {
            self.at
        }
    }
}

fn open_dir_nofollow(parent: RawFd, name: &str) -> Option<OwnedFd> {
    let name = CString::new(name).ok()?;
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return None;
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    if !fd_owned_by_me(owned.as_raw_fd()) {
        return None;
    }
    Some(owned)
}

fn fd_owned_by_me(fd: RawFd) -> bool {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut stat) } != 0 {
        return false;
    }
    stat.st_uid == unsafe { libc::geteuid() }
}

fn open_session_dir(data_dir: &Path, console: u32) -> Option<OwnedFd> {
    let path = CString::new(data_dir.as_os_str().as_bytes()).ok()?;
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return None;
    }
    let root = unsafe { OwnedFd::from_raw_fd(fd) };
    if !fd_owned_by_me(root.as_raw_fd()) {
        return None;
    }
    let consoles = open_dir_nofollow(root.as_raw_fd(), "consoles")?;
    let console_dir = open_dir_nofollow(consoles.as_raw_fd(), &console.to_string())?;
    open_dir_nofollow(console_dir.as_raw_fd(), "session")
}

fn read_session_file(
    data_dir: &Path,
    console: u32,
    parts: &[&str],
    max_bytes: u64,
) -> Result<Vec<u8>, ()> {
    if parts.is_empty() {
        return Err(());
    }
    let mut dir = open_session_dir(data_dir, console).ok_or(())?;
    for part in &parts[..parts.len() - 1] {
        dir = open_dir_nofollow(dir.as_raw_fd(), part).ok_or(())?;
    }
    let name = CString::new(*parts.last().ok_or(())?).map_err(|_| ())?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(());
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let file = File::from(owned);
    let metadata = file.metadata().map_err(|_| ())?;
    if !metadata.file_type().is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.len() > max_bytes
    {
        return Err(());
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() as u64 > max_bytes {
        return Err(());
    }
    Ok(bytes)
}

fn read_password(data_dir: &Path, console: u32) -> Option<String> {
    let bytes = read_session_file(
        data_dir,
        console,
        &["sunshine-web-password"],
        MAX_PASSWORD_BYTES,
    )
    .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let password = text.trim_matches(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n'));
    if password.is_empty() || password.contains('\0') {
        return None;
    }
    Some(password.to_string())
}

fn read_certificate_der(data_dir: &Path, console: u32) -> Result<Vec<u8>, ()> {
    let bytes = read_session_file(
        data_dir,
        console,
        &[".config", "sunshine", "credentials", "cacert.pem"],
        MAX_CERT_BYTES,
    )?;
    let mut certificates = Vec::new();
    for item in ureq::tls::parse_pem(&bytes) {
        match item.map_err(|_| ())? {
            ureq::tls::PemItem::Certificate(certificate) => {
                certificates.push(certificate.der().to_vec());
            }
            ureq::tls::PemItem::PrivateKey(_) => return Err(()),
            _ => return Err(()),
        }
    }
    if certificates.len() != 1 {
        return Err(());
    }
    Ok(certificates.remove(0))
}

enum HttpError {
    Timeout,
    Unavailable,
    BadResponse,
    Mismatch,
}

impl fmt::Debug for PinnedCertVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PinnedCertVerifier")
    }
}

struct PinnedCertVerifier {
    expected_der: Vec<u8>,
    algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
    mismatch: Arc<AtomicBool>,
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        if end_entity.as_ref() == self.expected_der.as_slice() {
            Ok(ServerCertVerified::assertion())
        } else {
            self.mismatch.store(true, Ordering::SeqCst);
            Err(RustlsError::General("pinned certificate mismatch".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

struct DeadlineTcp {
    inner: TcpStream,
    deadline: Instant,
    timed_out: Arc<AtomicBool>,
}

impl DeadlineTcp {
    fn remaining(&self) -> std::io::Result<Duration> {
        let now = Instant::now();
        if now >= self.deadline {
            self.timed_out.store(true, Ordering::SeqCst);
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "deadline exceeded",
            ));
        }
        let remaining = self.deadline - now;
        Ok(if remaining < Duration::from_millis(1) {
            Duration::from_millis(1)
        } else {
            remaining
        })
    }
}

impl Read for DeadlineTcp {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let remaining = self.remaining()?;
        self.inner.set_read_timeout(Some(remaining))?;
        match self.inner.read(buf) {
            Ok(read) => Ok(read),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                self.timed_out.store(true, Ordering::SeqCst);
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "read timeout",
                ))
            }
            Err(error) => Err(error),
        }
    }
}

impl Write for DeadlineTcp {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let remaining = self.remaining()?;
        self.inner.set_write_timeout(Some(remaining))?;
        match self.inner.write(buf) {
            Ok(written) => Ok(written),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                self.timed_out.store(true, Ordering::SeqCst);
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "write timeout",
                ))
            }
            Err(error) => Err(error),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

struct PinnedTls {
    stream: StreamOwned<ClientConnection, DeadlineTcp>,
    timed_out: Arc<AtomicBool>,
    mismatch: Arc<AtomicBool>,
}

impl PinnedTls {
    fn classify_io(&self, error: &std::io::Error) -> HttpError {
        if self.mismatch.load(Ordering::SeqCst) {
            HttpError::Mismatch
        } else if self.timed_out.load(Ordering::SeqCst)
            || matches!(
                error.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            )
        {
            HttpError::Timeout
        } else {
            HttpError::Unavailable
        }
    }
}

fn classify_io_parts(
    timed_out: &Arc<AtomicBool>,
    mismatch: &Arc<AtomicBool>,
    error: &std::io::Error,
) -> HttpError {
    if mismatch.load(Ordering::SeqCst) {
        HttpError::Mismatch
    } else if timed_out.load(Ordering::SeqCst)
        || matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        )
    {
        HttpError::Timeout
    } else {
        HttpError::Unavailable
    }
}

struct ResponseBody<'a> {
    leftover: Vec<u8>,
    pos: usize,
    stream: &'a mut StreamOwned<ClientConnection, DeadlineTcp>,
    timed_out: &'a Arc<AtomicBool>,
    mismatch: &'a Arc<AtomicBool>,
}

impl ResponseBody<'_> {
    fn read_some(&mut self, buf: &mut [u8]) -> Result<usize, HttpError> {
        if self.pos < self.leftover.len() {
            let count = (self.leftover.len() - self.pos).min(buf.len());
            buf[..count].copy_from_slice(&self.leftover[self.pos..self.pos + count]);
            self.pos += count;
            return Ok(count);
        }
        match self.stream.read(buf) {
            Ok(read) => Ok(read),
            Err(error) => Err(classify_io_parts(self.timed_out, self.mismatch, &error)),
        }
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), HttpError> {
        let mut offset = 0;
        while offset < buf.len() {
            match self.read_some(&mut buf[offset..]) {
                Ok(0) => return Err(HttpError::BadResponse),
                Ok(read) => offset += read,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn read_line(&mut self, max: usize) -> Result<Vec<u8>, HttpError> {
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            match self.read_some(&mut byte) {
                Ok(0) => return Err(HttpError::BadResponse),
                Ok(_) => {
                    line.push(byte[0]);
                    if line.len() > max {
                        return Err(HttpError::BadResponse);
                    }
                    if byte[0] == b'\n' {
                        return Ok(line);
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }
}

struct SunshineClient<'a> {
    data_dir: &'a Path,
    console: u32,
    port: u16,
    check: &'a dyn Fn() -> bool,
    deadline: Deadline,
}

impl<'a> SunshineClient<'a> {
    fn new(
        data_dir: &'a Path,
        console: u32,
        port: u16,
        check: &'a dyn Fn() -> bool,
        deadline: Deadline,
    ) -> Self {
        Self {
            data_dir,
            console,
            port: port.saturating_add(1),
            check,
            deadline,
        }
    }

    fn ensure_live(&self) -> Result<(), PairingError> {
        if (self.check)() {
            Ok(())
        } else {
            Err(PairingError::ConsoleNotRunning {
                console: self.console,
            })
        }
    }

    fn map_http_error(&self, error: HttpError, pairing: bool) -> PairingError {
        if !(self.check)() {
            return PairingError::ConsoleNotRunning {
                console: self.console,
            };
        }
        match error {
            HttpError::Mismatch => PairingError::CertificateMismatch {
                console: self.console,
            },
            HttpError::Timeout => {
                if pairing {
                    PairingError::PairingTimeout {
                        console: self.console,
                    }
                } else {
                    PairingError::SunshineUnavailable {
                        console: self.console,
                    }
                }
            }
            HttpError::Unavailable => PairingError::SunshineUnavailable {
                console: self.console,
            },
            HttpError::BadResponse => PairingError::SunshineBadResponse {
                console: self.console,
            },
        }
    }

    fn connect_tls(
        &self,
        expected_der: &[u8],
        timeout: Duration,
        pairing: bool,
    ) -> Result<PinnedTls, PairingError> {
        let request_deadline = Instant::now() + timeout;
        let remaining = request_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(self.map_http_error(HttpError::Timeout, pairing));
        }
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let stream = match TcpStream::connect_timeout(&addr, remaining) {
            Ok(stream) => stream,
            Err(error) => {
                let kind = error.kind();
                if matches!(
                    kind,
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) {
                    return Err(self.map_http_error(HttpError::Timeout, pairing));
                }
                return Err(self.map_http_error(HttpError::Unavailable, pairing));
            }
        };
        let _ = stream.set_nodelay(true);
        let timed_out = Arc::new(AtomicBool::new(false));
        let mismatch = Arc::new(AtomicBool::new(false));
        let tcp = DeadlineTcp {
            inner: stream,
            deadline: request_deadline,
            timed_out: Arc::clone(&timed_out),
        };
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = PinnedCertVerifier {
            expected_der: expected_der.to_vec(),
            algorithms: provider.signature_verification_algorithms,
            mismatch: Arc::clone(&mismatch),
        };
        let config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(rustls::ALL_VERSIONS)
            .map_err(|_| self.map_http_error(HttpError::Unavailable, pairing))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        let server_name = ServerName::try_from("127.0.0.1")
            .map_err(|_| self.map_http_error(HttpError::Unavailable, pairing))?
            .to_owned();
        let mut connection = ClientConnection::new(Arc::new(config), server_name)
            .map_err(|_| self.map_http_error(HttpError::Unavailable, pairing))?;
        let mut tcp = tcp;
        while connection.is_handshaking() {
            if connection.complete_io(&mut tcp).is_err() {
                let error = if mismatch.load(Ordering::SeqCst) {
                    HttpError::Mismatch
                } else if timed_out.load(Ordering::SeqCst) {
                    HttpError::Timeout
                } else {
                    HttpError::Unavailable
                };
                return Err(self.map_http_error(error, pairing));
            }
        }
        if mismatch.load(Ordering::SeqCst) {
            return Err(self.map_http_error(HttpError::Mismatch, pairing));
        }
        Ok(PinnedTls {
            stream: StreamOwned::new(connection, tcp),
            timed_out,
            mismatch,
        })
    }

    fn perform_request(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        timeout: Duration,
        pairing: bool,
    ) -> Result<(u16, Vec<u8>), PairingError> {
        self.ensure_live()?;
        let certificate = read_certificate_der(self.data_dir, self.console).map_err(|_| {
            PairingError::CertificateUnavailable {
                console: self.console,
            }
        })?;
        let password = read_password(self.data_dir, self.console).ok_or(
            PairingError::CredentialsUnavailable {
                console: self.console,
            },
        )?;
        self.ensure_live()?;
        let remaining = self
            .deadline
            .remaining()
            .ok_or_else(|| self.map_http_error(HttpError::Timeout, pairing))?;
        let timeout = timeout.min(remaining);
        if timeout.is_zero() {
            return Err(self.map_http_error(HttpError::Timeout, pairing));
        }
        let mut tls = self.connect_tls(&certificate, timeout, pairing)?;
        // Verify the console identity once more before any credential is sent.
        self.ensure_live()?;
        let payload = body.unwrap_or("");
        let credentials = format!("slot:{}", password);
        let authorization = format!("Basic {}", base64_encode(credentials.as_bytes()));
        let content_type = if method == "POST" {
            "Content-Type: application/json\r\n"
        } else {
            ""
        };
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n{content_type}Content-Length: {}\r\nAuthorization: {authorization}\r\n\r\n{payload}",
            self.port,
            payload.len()
        );
        if let Err(error) = tls.stream.write_all(request.as_bytes()) {
            return Err(self.map_http_error(tls.classify_io(&error), pairing));
        }
        if let Err(error) = tls.stream.flush() {
            return Err(self.map_http_error(tls.classify_io(&error), pairing));
        }
        let timed_out = Arc::clone(&tls.timed_out);
        let mismatch = Arc::clone(&tls.mismatch);
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            if let Some(position) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
            if raw.len() > MAX_HEADER_BYTES {
                return Err(self.map_http_error(HttpError::BadResponse, pairing));
            }
            match tls.stream.read(&mut chunk) {
                Ok(0) => return Err(self.map_http_error(HttpError::Unavailable, pairing)),
                Ok(read) => raw.extend_from_slice(&chunk[..read]),
                Err(error) => {
                    return Err(self
                        .map_http_error(classify_io_parts(&timed_out, &mismatch, &error), pairing))
                }
            }
        };
        let head = std::str::from_utf8(&raw[..header_end - 4])
            .map_err(|_| self.map_http_error(HttpError::BadResponse, pairing))?;
        let mut lines = head.split("\r\n");
        let status_line = lines
            .next()
            .ok_or_else(|| self.map_http_error(HttpError::BadResponse, pairing))?;
        let mut parts = status_line.split_whitespace();
        let version = parts.next().unwrap_or("");
        if !version.starts_with("HTTP/") {
            return Err(self.map_http_error(HttpError::BadResponse, pairing));
        }
        let status: u16 = parts
            .next()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| self.map_http_error(HttpError::BadResponse, pairing))?;
        let mut content_length: Option<usize> = None;
        let mut chunked = false;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => {
                    let length = value
                        .trim()
                        .parse::<u64>()
                        .map_err(|_| self.map_http_error(HttpError::BadResponse, pairing))?;
                    if length > MAX_RESPONSE_BYTES {
                        return Err(self.map_http_error(HttpError::BadResponse, pairing));
                    }
                    let length = length as usize;
                    if let Some(previous) = content_length {
                        if previous != length {
                            return Err(self.map_http_error(HttpError::BadResponse, pairing));
                        }
                    } else {
                        content_length = Some(length);
                    }
                }
                "transfer-encoding"
                    if value
                        .to_ascii_lowercase()
                        .split(',')
                        .any(|part| part.trim() == "chunked") =>
                {
                    chunked = true;
                }
                _ => {}
            }
        }
        if !(200..300).contains(&status) {
            return Ok((status, Vec::new()));
        }
        let mut source = ResponseBody {
            leftover: raw[header_end..].to_vec(),
            pos: 0,
            stream: &mut tls.stream,
            timed_out: &timed_out,
            mismatch: &mismatch,
        };
        let mut body_bytes = Vec::new();
        if chunked {
            loop {
                let line = source
                    .read_line(MAX_HEADER_BYTES)
                    .map_err(|error| self.map_http_error(error, pairing))?;
                let line_text = std::str::from_utf8(&line)
                    .map_err(|_| self.map_http_error(HttpError::BadResponse, pairing))?;
                let size_text = line_text.trim().split(';').next().unwrap_or("").trim();
                let size = usize::from_str_radix(size_text, 16)
                    .map_err(|_| self.map_http_error(HttpError::BadResponse, pairing))?;
                if size == 0 {
                    break;
                }
                if body_bytes.len().saturating_add(size) > MAX_RESPONSE_BYTES as usize {
                    return Err(self.map_http_error(HttpError::BadResponse, pairing));
                }
                let start = body_bytes.len();
                body_bytes.resize(start + size, 0);
                source
                    .read_exact(&mut body_bytes[start..])
                    .map_err(|error| self.map_http_error(error, pairing))?;
                let mut crlf = [0u8; 2];
                source
                    .read_exact(&mut crlf)
                    .map_err(|error| self.map_http_error(error, pairing))?;
                if crlf != *b"\r\n" {
                    return Err(self.map_http_error(HttpError::BadResponse, pairing));
                }
            }
        } else if let Some(length) = content_length {
            body_bytes.resize(length, 0);
            source
                .read_exact(&mut body_bytes)
                .map_err(|error| self.map_http_error(error, pairing))?;
        } else {
            let mut chunk = [0u8; 4096];
            loop {
                match source.read_some(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        if body_bytes.len().saturating_add(read) > MAX_RESPONSE_BYTES as usize {
                            return Err(self.map_http_error(HttpError::BadResponse, pairing));
                        }
                        body_bytes.extend_from_slice(&chunk[..read]);
                    }
                    Err(error) => return Err(self.map_http_error(error, pairing)),
                }
            }
        }
        Ok((status, body_bytes))
    }

    fn request_json(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        timeout: Duration,
        pairing: bool,
    ) -> Result<Value, PairingError> {
        let (status, bytes) = self.perform_request(method, path, body, timeout, pairing)?;
        if status == 401 {
            return Err(PairingError::SunshineAuthFailed {
                console: self.console,
            });
        }
        if !(200..300).contains(&status) {
            return Err(PairingError::SunshineUnexpected {
                console: self.console,
                status,
            });
        }
        serde_json::from_slice(&bytes).map_err(|_| PairingError::SunshineBadResponse {
            console: self.console,
        })
    }

    fn pending_requests(&self) -> Result<Vec<PairingRequest>, PairingError> {
        let value = self.request_json("GET", "/api/pin", None, request_timeout(), false)?;
        let pairings = value.get("pairings").and_then(Value::as_array).ok_or(
            PairingError::SunshineBadResponse {
                console: self.console,
            },
        )?;
        let mut requests = Vec::new();
        for entry in pairings {
            let Some(object) = entry.as_object() else {
                continue;
            };
            let Some(id) = object.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !valid_pairing_id(id) {
                continue;
            }
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .map(|value| sanitize_text(value, MAX_CLIENT_NAME_BYTES))
                .unwrap_or_default();
            let address = object
                .get("address")
                .and_then(Value::as_str)
                .map(|value| sanitize_text(value, 64))
                .unwrap_or_default();
            requests.push(PairingRequest {
                id: id.to_string(),
                name,
                address,
            });
        }
        Ok(requests)
    }

    fn device_listing(&self) -> Result<DeviceListing, PairingError> {
        let bad_response = || PairingError::SunshineBadResponse {
            console: self.console,
        };
        let value =
            self.request_json("GET", "/api/clients/list", None, request_timeout(), false)?;
        let certs = value
            .get("named_certs")
            .and_then(Value::as_array)
            .ok_or_else(bad_response)?;
        let mut devices = Vec::new();
        let mut unreadable = false;
        for entry in certs {
            let Some(object) = entry.as_object() else {
                unreadable = true;
                continue;
            };
            let Some(uuid) = object.get("uuid").and_then(Value::as_str) else {
                unreadable = true;
                continue;
            };
            if uuid.is_empty()
                || uuid.len() > MAX_CLIENT_NAME_BYTES
                || uuid.chars().any(char::is_control)
            {
                unreadable = true;
                continue;
            }
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .map(|value| sanitize_text(value, MAX_CLIENT_NAME_BYTES))
                .unwrap_or_default();
            let enabled = object.get("enabled").map(json_truthy).unwrap_or(true);
            devices.push(PairedDevice {
                name,
                uuid: uuid.to_string(),
                enabled,
            });
        }
        Ok(DeviceListing {
            devices,
            unreadable,
        })
    }

    fn unpair(&self, uuid: &str) -> Result<(), PairingError> {
        let payload = json!({"uuid": uuid}).to_string();
        let value = self.request_json(
            "POST",
            "/api/clients/unpair",
            Some(&payload),
            request_timeout(),
            false,
        )?;
        if value.get("status").is_some_and(json_truthy) {
            Ok(())
        } else {
            Err(PairingError::DeviceNotFound {
                console: self.console,
                device: uuid.to_string(),
            })
        }
    }

    fn unpair_all(&self) -> Result<(), PairingError> {
        let value = self.request_json(
            "POST",
            "/api/clients/unpair-all",
            Some("{}"),
            request_timeout(),
            false,
        )?;
        if value.get("status").is_some_and(json_truthy) {
            Ok(())
        } else {
            Err(PairingError::SunshineBadResponse {
                console: self.console,
            })
        }
    }

    fn submit_pin(&self, pairing_id: &str, pin: &str, name: &str) -> Result<bool, PairingError> {
        let payload = json!({
            "pin": pin,
            "name": name,
            "pairing_id": pairing_id,
        })
        .to_string();
        let value =
            self.request_json("POST", "/api/pin", Some(&payload), pairing_timeout(), true)?;
        Ok(value.get("status").is_some_and(json_truthy))
    }
}

#[derive(Clone)]
struct StateDevice {
    name: String,
    cert: String,
    uuid: String,
    enabled: bool,
}

fn normalize_cert(cert: &str) -> String {
    cert.chars().filter(|ch| !ch.is_whitespace()).collect()
}

fn read_state_devices(data_dir: &Path, console: u32) -> Result<Vec<StateDevice>, ()> {
    let bytes = read_session_file(
        data_dir,
        console,
        &[".config", "sunshine", "sunshine_state.json"],
        MAX_STATE_BYTES,
    )?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
    let Some(devices) = value
        .get("root")
        .and_then(|root| root.get("named_devices"))
        .and_then(Value::as_array)
    else {
        return Ok(Vec::new());
    };
    let mut result = Vec::new();
    for entry in devices {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let Some(uuid) = object.get("uuid").and_then(Value::as_str) else {
            continue;
        };
        if uuid.is_empty()
            || uuid.len() > MAX_CLIENT_NAME_BYTES
            || uuid.chars().any(char::is_control)
        {
            continue;
        }
        let Some(cert) = object.get("cert").and_then(Value::as_str) else {
            continue;
        };
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let enabled = object.get("enabled").map(json_truthy).unwrap_or(true);
        result.push(StateDevice {
            name,
            cert: cert.to_string(),
            uuid: uuid.to_string(),
            enabled,
        });
    }
    Ok(result)
}

fn sleep_until_poll(deadline: Instant) -> bool {
    let now = Instant::now();
    if now >= deadline {
        return false;
    }
    let remaining = deadline - now;
    std::thread::sleep(remaining.min(POLL_INTERVAL));
    true
}

pub fn list_requests(
    data_dir: &Path,
    console: u32,
    port: u16,
    check: &dyn Fn() -> bool,
) -> Result<Vec<PairingRequest>, PairingError> {
    let deadline = Deadline::new(operation_timeout());
    let client = SunshineClient::new(data_dir, console, port, check, deadline);
    client.pending_requests()
}

pub fn list_devices(
    data_dir: &Path,
    console: u32,
    port: u16,
    check: &dyn Fn() -> bool,
) -> Result<Vec<PairedDevice>, PairingError> {
    let deadline = Deadline::new(operation_timeout());
    let client = SunshineClient::new(data_dir, console, port, check, deadline);
    let listing = client.device_listing()?;
    if listing.unreadable {
        return Err(PairingError::MalformedDeviceList { console });
    }
    Ok(listing.devices)
}

pub fn unpair_device(
    data_dir: &Path,
    console: u32,
    port: u16,
    device: &str,
    check: &dyn Fn() -> bool,
) -> Result<(), PairingError> {
    let deadline = Deadline::new(operation_timeout());
    let client = SunshineClient::new(data_dir, console, port, check, deadline);
    let before = client.device_listing()?.devices;
    if !before.iter().any(|entry| entry.uuid == device) {
        return Err(PairingError::DeviceNotFound {
            console,
            device: device.to_string(),
        });
    }
    client.unpair(device)?;
    Ok(())
}

pub fn unpair_all(
    data_dir: &Path,
    console: u32,
    port: u16,
    check: &dyn Fn() -> bool,
) -> Result<(), PairingError> {
    let deadline = Deadline::new(operation_timeout());
    let client = SunshineClient::new(data_dir, console, port, check, deadline);
    client.unpair_all()
}

#[allow(clippy::too_many_arguments)]
pub fn pair_device(
    data_dir: &Path,
    console: u32,
    port: u16,
    pin: &str,
    requested_name: Option<&str>,
    requested_id: Option<&str>,
    replace: bool,
    check: &dyn Fn() -> bool,
) -> Result<PairOutcome, PairingError> {
    let deadline = Deadline::new(operation_timeout());
    let client = SunshineClient::new(data_dir, console, port, check, deadline);
    client.ensure_live()?;
    let before_listing = client.device_listing()?;
    if before_listing.unreadable {
        return Err(PairingError::MalformedDeviceList { console });
    }
    let before = before_listing.devices;
    if !replace && !before.is_empty() {
        return Err(PairingError::ConsoleHasDevice {
            console,
            devices: before,
        });
    }
    let pending = client.pending_requests()?;
    if pending.is_empty() {
        return Err(PairingError::NoPendingRequest { console });
    }
    let target = if let Some(id) = requested_id {
        pending
            .iter()
            .find(|request| request.id.eq_ignore_ascii_case(id))
            .cloned()
            .ok_or_else(|| PairingError::RequestNotFound {
                console,
                id: id.to_string(),
            })?
    } else if pending.len() > 1 {
        return Err(PairingError::MultiplePendingRequests {
            console,
            requests: pending,
        });
    } else {
        pending[0].clone()
    };

    let fallback_name = if !target.name.is_empty() {
        truncate_utf8_bytes(&target.name, MAX_CLIENT_NAME_BYTES)
    } else {
        "Moonlight".to_string()
    };
    let device_name = requested_name.map(str::to_string).unwrap_or(fallback_name);
    if !valid_client_name(&device_name) {
        return Err(PairingError::SunshineBadResponse { console });
    }
    let display_name = sanitize_text(&device_name, MAX_CLIENT_NAME_BYTES);
    let before_clause = if before.is_empty() {
        "no previous devices were paired".to_string()
    } else {
        format!(
            "the previous devices remain paired: {}",
            device_list(&before)
        )
    };

    client.ensure_live()?;
    let pin_result = client.submit_pin(&target.id, pin, &device_name);
    match pin_result {
        Err(error) => {
            let message = match &error {
                PairingError::PairingTimeout { .. } => format!(
                    "pairing for console {console} timed out waiting for Sunshine to answer the PIN; the new device '{display_name}' may have been recorded late; {before_clause}; check paired devices with ocd console devices {console}"
                ),
                PairingError::ConsoleNotRunning { .. } => format!(
                    "console {console} stopped while the PIN was being submitted; the new device '{display_name}' may have been recorded; {before_clause}; check paired devices with ocd console devices {console}"
                ),
                _ => format!(
                    "Sunshine did not confirm the PIN answer for console {console} ({error}); the new device '{display_name}' may have been recorded; {before_clause}; check paired devices with ocd console devices {console}"
                ),
            };
            return Ok(PairOutcome {
                device: None,
                confirmed: false,
                previously_paired: false,
                replaced: Vec::new(),
                remaining: before,
                unverified: Vec::new(),
                failure: Some(PairingFailure { error, message }),
            });
        }
        Ok(false) => return Err(PairingError::PinRejected { console }),
        Ok(true) => {}
    }

    let before_uuids: BTreeSet<&str> = before.iter().map(|device| device.uuid.as_str()).collect();
    let confirm_deadline = deadline.limit(Instant::now() + confirm_timeout());
    let new_device = loop {
        if let Err(error) = client.ensure_live() {
            let message = format!(
                "the PIN for console {console} was accepted, but the console stopped before the new device '{display_name}' could be confirmed; it may have been recorded; {before_clause}; check paired devices with ocd console devices {console}"
            );
            return Ok(PairOutcome {
                device: None,
                confirmed: false,
                previously_paired: false,
                replaced: Vec::new(),
                remaining: before.clone(),
                unverified: Vec::new(),
                failure: Some(PairingFailure { error, message }),
            });
        }
        let after = match client.device_listing() {
            Ok(listing) => listing.devices,
            Err(error) => {
                let deadline_expired = deadline.expired_or_imminent();
                let error = if deadline_expired {
                    PairingError::PairingTimeout { console }
                } else {
                    error
                };
                let message = if deadline_expired {
                    format!(
                        "the PIN for console {console} was accepted, but the operation deadline expired before the new device '{display_name}' could be confirmed; it may have been recorded late; {before_clause}; check paired devices with ocd console devices {console}"
                    )
                } else {
                    format!(
                        "the PIN for console {console} was accepted, but the device list could not be read to confirm the new device '{display_name}' ({error}); it may have been recorded late; {before_clause}; check paired devices with ocd console devices {console}"
                    )
                };
                return Ok(PairOutcome {
                    device: None,
                    confirmed: false,
                    previously_paired: false,
                    replaced: Vec::new(),
                    remaining: before.clone(),
                    unverified: Vec::new(),
                    failure: Some(PairingFailure { error, message }),
                });
            }
        };
        if let Some(device) = after
            .iter()
            .rev()
            .find(|device| !before_uuids.contains(device.uuid.as_str()))
        {
            break device.clone();
        }
        if !sleep_until_poll(confirm_deadline) {
            let deadline_expired = deadline.expired_or_imminent();
            let (error, message) = if deadline_expired {
                (
                    PairingError::PairingTimeout { console },
                    format!(
                        "the PIN for console {console} was accepted, but the operation deadline expired before the new device '{display_name}' could be confirmed; it may have been recorded late; {before_clause}; check paired devices with ocd console devices {console}"
                    ),
                )
            } else {
                (
                    PairingError::PairingNotConfirmed { console },
                    format!(
                        "the PIN for console {console} was accepted, but it did not record a new paired device before the confirmation wait ended; pairing was not confirmed; the new device '{display_name}' may still appear late; {before_clause}; check paired devices with ocd console devices {console}"
                    ),
                )
            };
            return Ok(PairOutcome {
                device: None,
                confirmed: false,
                previously_paired: false,
                replaced: Vec::new(),
                remaining: before.clone(),
                unverified: Vec::new(),
                failure: Some(PairingFailure { error, message }),
            });
        }
    };

    let state_deadline = deadline.limit(Instant::now() + confirm_timeout());
    let state_devices = loop {
        if let Err(error) = client.ensure_live() {
            let message = format!(
                "the new device '{display_name}' was paired to console {console}, but the console stopped while checking Sunshine's state; no old devices were removed; {before_clause}; check paired devices with ocd console devices {console}"
            );
            return Ok(PairOutcome {
                device: Some(new_device.clone()),
                confirmed: true,
                previously_paired: false,
                replaced: Vec::new(),
                remaining: before.clone(),
                unverified: Vec::new(),
                failure: Some(PairingFailure { error, message }),
            });
        }
        if let Ok(devices) = read_state_devices(data_dir, console) {
            if let Some(current) = devices.iter().find(|entry| entry.uuid == new_device.uuid) {
                if !normalize_cert(&current.cert).is_empty() {
                    break devices;
                }
            }
        }
        if !sleep_until_poll(state_deadline) {
            let error = PairingError::StateUnavailable { console };
            let message = format!(
                "the new device '{display_name}' was paired to console {console}, but Sunshine's state could not be read to check for earlier same-certificate records; no old devices were removed; {before_clause}; check paired devices with ocd console devices {console}"
            );
            return Ok(PairOutcome {
                device: Some(new_device.clone()),
                confirmed: true,
                previously_paired: false,
                replaced: Vec::new(),
                remaining: before.clone(),
                unverified: Vec::new(),
                failure: Some(PairingFailure { error, message }),
            });
        }
    };
    let Some(new_state) = state_devices
        .iter()
        .find(|entry| entry.uuid == new_device.uuid)
        .cloned()
    else {
        let error = PairingError::StateUnavailable { console };
        let message = format!(
            "the new device '{display_name}' was paired to console {console}, but Sunshine's state could not be read to check for earlier same-certificate records; no old devices were removed; {before_clause}; check paired devices with ocd console devices {console}"
        );
        return Ok(PairOutcome {
            device: Some(new_device.clone()),
            confirmed: true,
            previously_paired: false,
            replaced: Vec::new(),
            remaining: before.clone(),
            unverified: Vec::new(),
            failure: Some(PairingFailure { error, message }),
        });
    };
    let normalized_new = normalize_cert(&new_state.cert);
    let duplicate_old: Vec<StateDevice> = state_devices
        .iter()
        .filter(|entry| {
            entry.uuid != new_device.uuid
                && !normalized_new.is_empty()
                && normalize_cert(&entry.cert) == normalized_new
        })
        .cloned()
        .collect();
    let previously_paired = !duplicate_old.is_empty();

    // The new device is confirmed first. Only now remove the previous devices
    // (every old record when replacing, plus same-certificate duplicates).
    let mut to_remove: Vec<PairedDevice> = Vec::new();
    for old in &before {
        if old.uuid == new_device.uuid {
            continue;
        }
        to_remove.push(old.clone());
    }
    for old in &duplicate_old {
        if old.uuid == new_device.uuid || to_remove.iter().any(|device| device.uuid == old.uuid) {
            continue;
        }
        to_remove.push(PairedDevice {
            name: sanitize_text(&old.name, MAX_CLIENT_NAME_BYTES),
            uuid: old.uuid.clone(),
            enabled: old.enabled,
        });
    }

    let mut statuses: Vec<(PairedDevice, RemovalProvisional)> = to_remove
        .into_iter()
        .map(|device| (device, RemovalProvisional::Pending))
        .collect();
    let mut interrupt: Option<RemovalInterrupt> = None;
    let mut index = 0usize;
    while index < statuses.len() {
        if deadline.remaining().is_none() {
            interrupt = Some(RemovalInterrupt::Deadline);
            break;
        }
        if let Err(error) = client.ensure_live() {
            interrupt = Some(if matches!(error, PairingError::ConsoleNotRunning { .. }) {
                RemovalInterrupt::Stopped
            } else {
                RemovalInterrupt::Error
            });
            break;
        }
        let old = statuses[index].0.clone();
        let payload = json!({"uuid": old.uuid}).to_string();
        match client.request_json(
            "POST",
            "/api/clients/unpair",
            Some(&payload),
            request_timeout(),
            false,
        ) {
            Ok(value) => {
                let removed = value.get("status").map(json_truthy).unwrap_or(false);
                statuses[index].1 = if removed {
                    RemovalProvisional::ReportedRemoved
                } else {
                    RemovalProvisional::ReportedNotRemoved
                };
                index += 1;
            }
            Err(error) => {
                statuses[index].1 = RemovalProvisional::Unverified;
                if deadline.expired_or_imminent() {
                    interrupt = Some(RemovalInterrupt::Deadline);
                    break;
                }
                let fatal = matches!(
                    error,
                    PairingError::ConsoleNotRunning { .. }
                        | PairingError::SunshineUnavailable { .. }
                        | PairingError::CertificateUnavailable { .. }
                        | PairingError::CredentialsUnavailable { .. }
                        | PairingError::CertificateMismatch { .. }
                );
                if fatal {
                    interrupt = Some(if matches!(error, PairingError::ConsoleNotRunning { .. }) {
                        RemovalInterrupt::Stopped
                    } else {
                        RemovalInterrupt::Error
                    });
                    break;
                }
                // An HTTP error on one removal does not stop trying the
                // remaining old devices within the same deadline.
                index += 1;
            }
        }
    }

    let mut replaced = Vec::new();
    let mut remaining = Vec::new();
    let mut unverified = Vec::new();
    let mut failure: Option<PairingFailure> = None;
    let mut confirmed = true;
    let mut device = Some(new_device.clone());

    let classify_provisional = |statuses: &[(PairedDevice, RemovalProvisional)],
                                remaining: &mut Vec<PairedDevice>,
                                unverified: &mut Vec<PairedDevice>| {
        for (old, status) in statuses {
            match status {
                RemovalProvisional::ReportedRemoved | RemovalProvisional::Unverified => {
                    unverified.push(old.clone());
                }
                RemovalProvisional::ReportedNotRemoved | RemovalProvisional::Pending => {
                    remaining.push(old.clone());
                }
            }
        }
    };

    if !statuses.is_empty() {
        if deadline.expired_or_imminent() {
            classify_provisional(&statuses, &mut remaining, &mut unverified);
            let message = if unverified.is_empty() {
                format!(
                    "the new device '{display_name}' was paired to console {console}, but the operation deadline expired while removing old devices; removed: {}; still paired: {}; unverified: {}; check paired devices with ocd console devices {console}",
                    old_device_summary(&replaced),
                    old_device_summary(&remaining),
                    old_device_summary(&unverified)
                )
            } else {
                format!(
                    "the new device '{display_name}' was paired to console {console}, but the operation deadline expired while removing old devices; an old device whose removal was requested may still be removed shortly after; removed: {}; still paired: {}; unverified: {}; check paired devices with ocd console devices {console}",
                    old_device_summary(&replaced),
                    old_device_summary(&remaining),
                    old_device_summary(&unverified)
                )
            };
            failure = Some(PairingFailure {
                error: PairingError::PairingTimeout { console },
                message,
            });
        } else if matches!(interrupt, Some(RemovalInterrupt::Stopped)) {
            classify_provisional(&statuses, &mut remaining, &mut unverified);
            let message = format!(
                "the new device '{display_name}' was paired to console {console}, but the console stopped while removing old devices; removed: {}; still paired: {}; unverified: {}; check paired devices with ocd console devices {console}",
                old_device_summary(&replaced),
                old_device_summary(&remaining),
                old_device_summary(&unverified)
            );
            failure = Some(PairingFailure {
                error: PairingError::ConsoleNotRunning { console },
                message,
            });
        } else {
            let final_listing = client.ensure_live().and_then(|()| client.device_listing());
            let cleanup = match final_listing {
                Ok(listing) if !listing.unreadable => Ok(listing.devices),
                Ok(_) => Err(PairingError::MalformedDeviceList { console }),
                Err(error) => Err(error),
            };
            match cleanup {
                Ok(after_cleanup) => {
                    for (old, _) in &statuses {
                        let still_present =
                            after_cleanup.iter().any(|device| device.uuid == old.uuid);
                        if still_present {
                            remaining.push(old.clone());
                        } else {
                            replaced.push(old.clone());
                        }
                    }
                    if !after_cleanup
                        .iter()
                        .any(|device| device.uuid == new_device.uuid)
                    {
                        confirmed = false;
                        device = None;
                        failure = Some(PairingFailure {
                            error: PairingError::DuplicateCleanupFailed { console },
                            message: format!(
                                "the new device '{display_name}' was confirmed paired to console {console}, but is no longer in Sunshine's paired-device list after removing old devices; removed: {}; still paired: {}; unverified: {}; check paired devices with ocd console devices {console}",
                                old_device_summary(&replaced),
                                old_device_summary(&remaining),
                                old_device_summary(&unverified)
                            ),
                        });
                    }
                }
                Err(error) => {
                    classify_provisional(&statuses, &mut remaining, &mut unverified);
                    if deadline.expired_or_imminent() {
                        let message = if unverified.is_empty() {
                            format!(
                                "the new device '{display_name}' was paired to console {console}, but the operation deadline expired while removing old devices; removed: {}; still paired: {}; unverified: {}; check paired devices with ocd console devices {console}",
                                old_device_summary(&replaced),
                                old_device_summary(&remaining),
                                old_device_summary(&unverified)
                            )
                        } else {
                            format!(
                                "the new device '{display_name}' was paired to console {console}, but the operation deadline expired while removing old devices; an old device whose removal was requested may still be removed shortly after; removed: {}; still paired: {}; unverified: {}; check paired devices with ocd console devices {console}",
                                old_device_summary(&replaced),
                                old_device_summary(&remaining),
                                old_device_summary(&unverified)
                            )
                        };
                        failure = Some(PairingFailure {
                            error: PairingError::PairingTimeout { console },
                            message,
                        });
                    } else if matches!(error, PairingError::ConsoleNotRunning { .. }) {
                        let message = format!(
                            "the new device '{display_name}' was paired to console {console}, but the console stopped while removing old devices; removed: {}; still paired: {}; unverified: {}; check paired devices with ocd console devices {console}",
                            old_device_summary(&replaced),
                            old_device_summary(&remaining),
                            old_device_summary(&unverified)
                        );
                        failure = Some(PairingFailure {
                            error: PairingError::ConsoleNotRunning { console },
                            message,
                        });
                    } else if statuses
                        .iter()
                        .all(|(_, status)| *status == RemovalProvisional::ReportedRemoved)
                    {
                        let message = format!(
                            "the new device '{display_name}' was paired to console {console}, but the device list could not be read after removing old devices ({error}); removed: {}; still paired: {}; unverified: {}; check paired devices with ocd console devices {console}",
                            old_device_summary(&replaced),
                            old_device_summary(&remaining),
                            old_device_summary(&unverified)
                        );
                        failure = Some(PairingFailure {
                            error: PairingError::DuplicateCleanupFailed { console },
                            message,
                        });
                    }
                }
            }
        }
    }
    Ok(PairOutcome {
        device,
        confirmed,
        previously_paired,
        replaced,
        remaining,
        unverified,
        failure,
    })
}
