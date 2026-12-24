//! Behavioural tests for source-neutral game details and images (T6b1).

mod common;

use common::{FakePodman, TestEnv};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(15);

fn wait_until<F: FnMut() -> bool>(what: &str, mut condition: F) {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

struct Response {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Response {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|err| panic!("invalid JSON: {err}: {}", self.text()))
    }
}

fn unix_request(socket: &Path, method: &str, target: &str, headers: &[(&str, &str)]) -> Response {
    let mut stream = UnixStream::connect(socket).expect("connect unix socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut request = format!(
        "{method} {target} HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Length: 0\r\n"
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response header end");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    let mut parsed = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            parsed.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    Response {
        status,
        headers: parsed,
        body: raw[split + 4..].to_vec(),
    }
}

fn assert_error(response: &Response, status: u16, code: &str) {
    assert_eq!(response.status, status, "body: {}", response.text());
    let value = response.json();
    assert_eq!(value["error"]["code"], code, "{}", response.text());
    assert!(
        value["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "{}",
        response.text()
    );
}

fn write_manifest(library: &Path, appid: u32, name: &str) {
    fs::write(
        library.join(format!("appmanifest_{appid}.acf")),
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\"{appid}\"\n\t\"name\"\t\"{name}\"\n\t\"installdir\"\t\"{name}\"\n\t\"buildid\"\t\"10\"\n\t\"SizeOnDisk\"\t\"1\"\n\t\"StateFlags\"\t\"4\"\n}}\n"
        ),
    )
    .unwrap();
}

fn jpeg(tag: u8) -> Vec<u8> {
    let mut bytes = vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0,
    ];
    bytes.extend_from_slice(&[tag; 16]);
    bytes.extend_from_slice(&[0xFF, 0xD9]);
    bytes
}

fn png(tag: u8) -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.extend_from_slice(&[tag; 24]);
    bytes
}

fn webp(tag: u8) -> Vec<u8> {
    let mut bytes = b"RIFF\x18\x00\x00\x00WEBP".to_vec();
    bytes.extend_from_slice(&[tag; 20]);
    bytes
}

#[derive(Clone)]
struct HttpRequest {
    target: String,
}

struct HttpResponseSpec {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    delay: Duration,
}

impl HttpResponseSpec {
    fn json(body: Value) -> Self {
        Self {
            status: 200,
            headers: vec![("Content-Type".to_string(), "application/json".to_string())],
            body: body.to_string().into_bytes(),
            delay: Duration::ZERO,
        }
    }
}

struct FakeHttp {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<HttpRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FakeHttp {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&HttpRequest) -> HttpResponseSpec + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake http");
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_thread = requests.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handler = Arc::new(handler);
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let mut raw = Vec::new();
                        let mut chunk = [0u8; 512];
                        while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                            match stream.read(&mut chunk) {
                                Ok(0) | Err(_) => break,
                                Ok(read) => raw.extend_from_slice(&chunk[..read]),
                            }
                        }
                        let head = String::from_utf8_lossy(&raw);
                        let target = head
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or("")
                            .to_string();
                        let request = HttpRequest { target };
                        requests_thread
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push(request.clone());
                        let spec = handler(&request);
                        if !spec.delay.is_zero() {
                            thread::sleep(spec.delay);
                        }
                        let mut response = format!(
                            "HTTP/1.1 {} X\r\nConnection: close\r\nContent-Length: {}\r\n",
                            spec.status,
                            spec.body.len()
                        );
                        for (name, value) in spec.headers {
                            response.push_str(&format!("{name}: {value}\r\n"));
                        }
                        response.push_str("\r\n");
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.write_all(&spec.body);
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}/api/appdetails", self.addr)
    }

    fn requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|request| request.target.clone())
            .collect()
    }
}

impl Drop for FakeHttp {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct WsClient {
    stream: UnixStream,
    buffer: Vec<u8>,
}

impl WsClient {
    fn connect(socket: &Path) -> Self {
        let mut stream = UnixStream::connect(socket).expect("connect ws");
        stream
            .write_all(
                b"GET /events HTTP/1.1\r\nHost: ocd\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
            )
            .expect("write handshake");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut chunk).expect("read handshake");
            assert!(read > 0, "closed during ws handshake");
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
        assert!(head.starts_with("HTTP/1.1 101"), "ws handshake: {head}");
        let leftover = buffer.split_off(header_end);
        Self {
            stream,
            buffer: leftover,
        }
    }

    fn read_json(&mut self) -> Value {
        loop {
            if self.buffer.len() >= 2 {
                let opcode = self.buffer[0] & 0x0f;
                let masked = self.buffer[1] & 0x80 != 0;
                let mut len = (self.buffer[1] & 0x7f) as usize;
                let mut offset = 2;
                if len == 126 {
                    if self.buffer.len() >= 4 {
                        len = u16::from_be_bytes([self.buffer[2], self.buffer[3]]) as usize;
                        offset = 4;
                    } else {
                        offset = usize::MAX;
                    }
                } else if len == 127 {
                    if self.buffer.len() >= 10 {
                        let mut bytes = [0u8; 8];
                        bytes.copy_from_slice(&self.buffer[2..10]);
                        len = u64::from_be_bytes(bytes) as usize;
                        offset = 10;
                    } else {
                        offset = usize::MAX;
                    }
                }
                let mask_len = if masked { 4 } else { 0 };
                if offset != usize::MAX && self.buffer.len() >= offset + mask_len + len {
                    let mask_start = offset;
                    let payload_start = offset + mask_len;
                    let mut payload = self.buffer[payload_start..payload_start + len].to_vec();
                    if masked {
                        let mask = self.buffer[mask_start..mask_start + 4].to_vec();
                        for (i, byte) in payload.iter_mut().enumerate() {
                            *byte ^= mask[i % 4];
                        }
                    }
                    self.buffer.drain(..payload_start + len);
                    if opcode == 0x8 {
                        panic!("ws closed");
                    }
                    if opcode == 0x1 {
                        return serde_json::from_slice(&payload).expect("event JSON");
                    }
                    continue;
                }
            }
            let mut chunk = [0u8; 4096];
            let read = self.stream.read(&mut chunk).expect("read ws frame");
            assert!(read > 0, "ws closed");
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }

    fn wait_event(&mut self, kind: &str) -> Value {
        loop {
            let event = self.read_json();
            if event["type"] == kind {
                return event;
            }
        }
    }
}

struct Harness {
    env: TestEnv,
    fake: FakePodman,
    steam_root: PathBuf,
    library: PathBuf,
    child: Option<Child>,
}

impl Harness {
    fn new(manifests: &[(u32, &str)], online: bool) -> Self {
        Self::with_consoles(manifests, online, &[1])
    }

    fn with_consoles(manifests: &[(u32, &str)], online: bool, consoles: &[u32]) -> Self {
        let env = TestEnv::new();
        let fake = FakePodman::new(env.temp.path());
        let hostdev = env.temp.path().join("hostdev");
        fs::create_dir_all(hostdev.join("input")).unwrap();
        let uhid = env.temp.path().join("uhid");
        fs::write(&uhid, "").unwrap();
        let passwd = env.temp.path().join("passwd");
        fs::write(&passwd, "tester:x:1000:1000:Test:/tmp:/bin/sh\n").unwrap();
        let group = env.temp.path().join("group");
        let mut groups = String::new();
        for index in 1..=8 {
            groups.push_str(&format!("oc-console-{index}:x:{}:\n", 202010 + index));
        }
        fs::write(&group, groups).unwrap();
        let subgid = env.temp.path().join("subgid");
        fs::write(&subgid, "tester:100000:65536\n").unwrap();
        let steam_root = env.temp.path().join("steam");
        let library = steam_root.join("steamapps");
        fs::create_dir_all(&library).unwrap();
        for (appid, name) in manifests {
            write_manifest(&library, *appid, name);
        }
        let home_a = env.profile_home("a");
        fs::create_dir_all(env.config_dir()).unwrap();
        let details = if online {
            String::new()
        } else {
            "\n[details]\nonline = false\n".to_string()
        };
        let mut console_config = String::new();
        for index in consoles {
            let name = if *index == 1 {
                "TV comedor".to_string()
            } else {
                format!("Console {index}")
            };
            let port = 28989 + index.saturating_sub(1) * 100;
            console_config.push_str(&format!(
                "[[consoles]]\nindex = {index}\nname = \"{name}\"\nport = {port}\n"
            ));
        }
        fs::write(
            env.config_path(),
            format!(
                "[[profiles]]\nid = \"a\"\nname = \"Profile A\"\nhome = \"{}\"\n{}\
                 [library]\nsteamapps = \"{}\"\n{}",
                home_a.display(),
                console_config,
                library.display(),
                details
            ),
        )
        .unwrap();
        Self {
            env,
            fake,
            steam_root,
            library,
            child: None,
        }
    }

    fn data_dir(&self) -> PathBuf {
        self.env.xdg_data_home.join("open-console")
    }

    fn cache_root(&self) -> PathBuf {
        self.steam_root.join("appcache").join("librarycache")
    }

    fn start(&mut self, extra_env: &[(&str, &str)]) {
        let mut cmd = self.env.ocd_command(&["serve"]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let hostdev = self.env.temp.path().join("hostdev");
        let uhid = self.env.temp.path().join("uhid");
        let passwd = self.env.temp.path().join("passwd");
        let group = self.env.temp.path().join("group");
        let subgid = self.env.temp.path().join("subgid");
        cmd.env("OCD_PODMAN", &self.fake.script)
            .env("OCD_HOST_DEV", &hostdev)
            .env("OCD_UHID", &uhid)
            .env("OCD_GPU_DEVICE", "")
            .env("OCD_GROUP_FILE", &group)
            .env("OCD_SUBGID_FILE", &subgid)
            .env("OCD_PASSWD_FILE", &passwd)
            .env("OCD_USER", "tester")
            .env("OCD_LIB32_BINDS", "")
            .env("OCD_INSTANCE_ID", "inst-test")
            .env("OCD_PORT_PROBE", "free")
            .env("OCD_RECHECK_INTERVAL_MS", "600000")
            .env("OCD_REBUILD_BACKOFF_MS", "20")
            .env("OCD_EVENTS_BACKOFF_MS", "20")
            .env("OCD_GAMES_CACHE_TTL_MS", "20")
            .env("OCD_GAMES_CACHE_MAX_AGE_MS", "100");
        for (key, value) in extra_env {
            cmd.env(key, value);
        }
        #[cfg(target_os = "linux")]
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().expect("spawn ocd");
        self.child = Some(child);
        let socket = self.env.admin_socket();
        let deadline = Instant::now() + WAIT;
        loop {
            if socket.exists() {
                break;
            }
            if let Some(child) = self.child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    panic!("daemon exited before creating socket: {status}");
                }
            }
            if Instant::now() >= deadline {
                panic!("timed out waiting for {}", socket.display());
            }
            thread::sleep(Duration::from_millis(10));
        }
        let deadline = Instant::now() + WAIT;
        loop {
            let response = unix_request(&socket, "GET", "/status", &[]);
            if response.status == 200 && response.json()["ready"] == true {
                break;
            }
            if let Some(child) = self.child.as_mut() {
                if let Ok(Some(status)) = child.try_wait() {
                    panic!("daemon exited before ready: {status}");
                }
            }
            if Instant::now() >= deadline {
                panic!("daemon not ready");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn admin(&self, method: &str, target: &str) -> Response {
        unix_request(&self.env.admin_socket(), method, target, &[])
    }

    fn admin_with(&self, method: &str, target: &str, headers: &[(&str, &str)]) -> Response {
        unix_request(&self.env.admin_socket(), method, target, headers)
    }

    fn slot(&self, console: u32, method: &str, target: &str) -> Response {
        unix_request(&self.env.slot_socket(console), method, target, &[])
    }

    fn reload(&self) {
        let response = self.admin("POST", "/config/reload");
        assert_eq!(response.status, 200, "{}", response.text());
    }

    fn write_config_with_details(&self, extra: &str) {
        let home_a = self.env.profile_home("a");
        fs::write(
            self.env.config_path(),
            format!(
                "[[profiles]]\nid = \"a\"\nname = \"Profile A\"\nhome = \"{}\"\n\
                 [[consoles]]\nindex = 1\nname = \"TV comedor\"\nport = 28989\n\
                 [library]\nsteamapps = \"{}\"\n{}",
                home_a.display(),
                self.library.display(),
                extra
            ),
        )
        .unwrap();
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
            let _ = child.wait();
        }
    }
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

#[test]
fn images_use_user_precedence_provider_layouts_and_etags() {
    let mut h = Harness::new(
        &[
            (100, "Game 100"),
            (200, "Game 200"),
            (300, "Only Name"),
            (400, "Partial"),
        ],
        false,
    );
    let direct = h.cache_root().join("100");
    write_file(&direct.join("library_600x900.jpg"), &jpeg(1));
    write_file(&direct.join("library_hero.jpg"), &jpeg(2));
    write_file(&direct.join("logo.png"), &png(3));
    write_file(&direct.join("header.jpg"), &jpeg(9));

    let hashed = h.cache_root().join("200").join("abc123hash");
    write_file(&hashed.join("library_600x900.jpg"), &jpeg(4));
    write_file(&hashed.join("library_hero.jpg"), &jpeg(5));
    write_file(&hashed.join("logo.png"), &png(6));

    // header.jpg alone is not used as a portrait cover (460x215 is landscape).
    write_file(&h.cache_root().join("300").join("header.jpg"), &jpeg(7));
    write_file(&h.cache_root().join("400").join("logo.png"), &png(8));

    h.start(&[]);

    let detail = h.admin("GET", "/games/steam/100");
    assert_eq!(detail.status, 200, "{}", detail.text());
    let body = detail.json();
    assert_eq!(body["source"], "steam");
    assert_eq!(body["id"], "100");
    assert_eq!(body["name"], "Game 100");
    assert_eq!(body["fully_installed"], true);
    assert_eq!(body["images"]["cover"], "/games/steam/100/images/cover");
    assert_eq!(body["images"]["wide"], "/games/steam/100/images/wide");
    assert_eq!(body["images"]["logo"], "/games/steam/100/images/logo");
    assert!(body.get("description").is_none(), "{}", detail.text());
    assert!(body.get("genres").is_none(), "{}", detail.text());
    assert!(body.get("developer").is_none(), "{}", detail.text());
    assert!(!detail
        .text()
        .contains(&h.env.temp.path().display().to_string()));

    for (kind, bytes, content_type) in [
        ("cover", jpeg(1), "image/jpeg"),
        ("wide", jpeg(2), "image/jpeg"),
        ("logo", png(3), "image/png"),
    ] {
        let image = h.admin("GET", &format!("/games/steam/100/images/{kind}"));
        assert_eq!(image.status, 200, "{kind}: {}", image.text());
        assert_eq!(image.body, bytes, "{kind}");
        assert_eq!(
            image.headers.get("content-type").map(String::as_str),
            Some(content_type),
            "{kind}"
        );
        let etag = image.headers.get("etag").expect("etag");
        assert!(!etag.is_empty(), "{kind}");
        let not_modified = h.admin_with(
            "GET",
            &format!("/games/steam/100/images/{kind}"),
            &[("If-None-Match", etag)],
        );
        assert_eq!(not_modified.status, 304, "{kind}: {}", not_modified.text());
        assert_eq!(not_modified.headers.get("etag"), Some(etag));
        let slot_image = h.slot(1, "GET", &format!("/games/steam/100/images/{kind}"));
        assert_eq!(slot_image.status, 200, "{kind}");
        assert_eq!(slot_image.body, bytes, "{kind}");
    }

    // User images win over provider images for every kind.
    let user = h.data_dir().join("games/steam/100");
    write_file(&user.join("cover.png"), &png(11));
    write_file(&user.join("wide.webp"), &webp(12));
    write_file(&user.join("logo.jpg"), &jpeg(13));
    for (kind, bytes, content_type) in [
        ("cover", png(11), "image/png"),
        ("wide", webp(12), "image/webp"),
        ("logo", jpeg(13), "image/jpeg"),
    ] {
        let image = h.admin("GET", &format!("/games/steam/100/images/{kind}"));
        assert_eq!(image.status, 200, "{kind}: {}", image.text());
        assert_eq!(image.body, bytes, "{kind}");
        assert_eq!(
            image.headers.get("content-type").map(String::as_str),
            Some(content_type),
            "{kind}"
        );
    }
    let cover = h.admin("GET", "/games/steam/100/images/cover");
    let etag_before = cover.headers.get("etag").cloned().expect("etag");
    write_file(&user.join("cover.png"), &png(14));
    let changed = h.admin("GET", "/games/steam/100/images/cover");
    assert_eq!(changed.body, png(14));
    assert_ne!(changed.headers.get("etag").cloned(), Some(etag_before));

    // Hash-named subdirectory layout.
    let hash_detail = h.slot(1, "GET", "/games/steam/200");
    assert_eq!(hash_detail.status, 200, "{}", hash_detail.text());
    assert_eq!(
        hash_detail.json()["images"]["cover"],
        "/games/steam/200/images/cover"
    );
    for (kind, bytes, content_type) in [
        ("cover", jpeg(4), "image/jpeg"),
        ("wide", jpeg(5), "image/jpeg"),
        ("logo", png(6), "image/png"),
    ] {
        let image = h.slot(1, "GET", &format!("/games/steam/200/images/{kind}"));
        assert_eq!(image.status, 200, "{kind}: {}", image.text());
        assert_eq!(image.body, bytes, "{kind}");
        assert_eq!(
            image.headers.get("content-type").map(String::as_str),
            Some(content_type),
            "{kind}"
        );
    }

    // A game with only a name is a normal answer with an empty images object.
    let bare = h.admin("GET", "/games/steam/300");
    assert_eq!(bare.status, 200, "{}", bare.text());
    let bare_json = bare.json();
    assert_eq!(bare_json["name"], "Only Name");
    assert_eq!(bare_json["images"], json!({}));
    assert_error(
        &h.admin("GET", "/games/steam/300/images/cover"),
        404,
        "image_not_found",
    );
    // Missing pieces are simply absent from the object and return 404.
    let partial = h.admin("GET", "/games/steam/400").json();
    assert_eq!(
        partial["images"],
        json!({"logo": "/games/steam/400/images/logo"})
    );
    assert_error(
        &h.admin("GET", "/games/steam/400/images/cover"),
        404,
        "image_not_found",
    );
    assert_error(
        &h.admin("GET", "/games/steam/400/images/wide"),
        404,
        "image_not_found",
    );
}

#[test]
fn detail_unknown_invalid_and_unlisted_games_are_safe_and_rejected() {
    let mut h = Harness::new(&[(100, "Game 100")], false);
    write_file(&h.data_dir().join("games/steam/999/cover.jpg"), &jpeg(21));
    h.start(&[]);

    let admin_unknown = h.admin("GET", "/games/steam/999");
    assert_error(&admin_unknown, 404, "game_not_found");
    assert!(!admin_unknown
        .text()
        .contains(&h.env.temp.path().display().to_string()));
    let slot_unknown = h.slot(1, "GET", "/games/steam/999");
    assert_error(&slot_unknown, 404, "game_not_found");
    assert!(!slot_unknown
        .text()
        .contains(&h.env.temp.path().display().to_string()));
    let slot_image = h.slot(1, "GET", "/games/steam/999/images/cover");
    assert_error(&slot_image, 404, "game_not_found");
    assert!(!slot_image
        .text()
        .contains(&h.env.temp.path().display().to_string()));

    for (target, code) in [
        ("/games/other/100", "invalid_game_source"),
        ("/games/steam/abc", "invalid_game_id"),
        ("/games/steam/0", "invalid_game_id"),
        ("/games/steam/-1", "invalid_game_id"),
        ("/games/steam/100abc", "invalid_game_id"),
    ] {
        let detail = h.slot(1, "GET", target);
        assert_error(&detail, 400, code);
        assert!(!detail
            .text()
            .contains(&h.env.temp.path().display().to_string()));
    }
    let bad_kind = h.slot(1, "GET", "/games/steam/100/images/banner");
    assert_error(&bad_kind, 404, "image_not_found");
}

#[test]
fn image_filesystem_attacks_and_limits_never_serve_outside_files() {
    let mut h = Harness::new(
        &[(100, "Game 100"), (200, "Game 200"), (300, "Game 300")],
        false,
    );
    let secret = h.env.temp.path().join("secret.jpg");
    write_file(&secret, &jpeg(99));
    let secret_dir = h.env.temp.path().join("secret-dir");
    write_file(&secret_dir.join("cover.jpg"), &jpeg(98));
    write_file(&secret_dir.join("library_wide.jpg"), &jpeg(97));

    let user_100 = h.data_dir().join("games/steam/100");
    fs::create_dir_all(&user_100).unwrap();
    std::os::unix::fs::symlink(&secret, user_100.join("cover.jpg")).unwrap();

    let user_root = h.data_dir().join("games/steam/200");
    fs::create_dir_all(user_root.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&secret_dir, &user_root).unwrap();

    let provider_100 = h.cache_root().join("100");
    fs::create_dir_all(&provider_100).unwrap();
    std::os::unix::fs::symlink(&secret, provider_100.join("library_600x900.jpg")).unwrap();
    let hash_link = provider_100.join("hash");
    std::os::unix::fs::symlink(&secret_dir, &hash_link).unwrap();
    let oversized = provider_100.join("library_hero.jpg");
    {
        let mut file = fs::File::create(&oversized).unwrap();
        file.write_all(&jpeg(96)).unwrap();
        file.set_len(10 * 1024 * 1024 + 1).unwrap();
    }
    write_file(
        &provider_100.join("logo.png"),
        b"plain text pretending to be png",
    );

    // Wrong type and oversized user files fall back to valid provider files.
    let user_300 = h.data_dir().join("games/steam/300");
    write_file(&user_300.join("cover.jpg"), b"not an image");
    write_file(&user_300.join("logo.webp"), b"also not an image");
    let provider_300 = h.cache_root().join("300");
    write_file(&provider_300.join("library_600x900.jpg"), &jpeg(31));
    write_file(&provider_300.join("logo.png"), &png(32));
    {
        let wide = user_300.join("wide.jpg");
        let mut file = fs::File::create(&wide).unwrap();
        file.write_all(&jpeg(33)).unwrap();
        file.set_len(10 * 1024 * 1024 + 1).unwrap();
    }
    write_file(&provider_300.join("library_hero.jpg"), &jpeg(34));

    h.start(&[]);

    for (target, code) in [
        ("/games/steam/100/images/cover", "image_not_found"),
        ("/games/steam/100/images/wide", "image_not_found"),
        ("/games/steam/100/images/logo", "image_not_found"),
        ("/games/steam/200/images/cover", "image_not_found"),
        ("/games/steam/200/images/wide", "image_not_found"),
    ] {
        let response = h.slot(1, "GET", target);
        assert_error(&response, 404, code);
        assert!(
            !response.body.windows(2).any(|w| w == [0xFF, 0xD8]),
            "{target}"
        );
        assert!(!response.text().contains("secret"), "{target}");
    }
    // Wrong-type user files are skipped and the provider's valid image wins.
    let cover = h.slot(1, "GET", "/games/steam/300/images/cover");
    assert_eq!(cover.status, 200, "{}", cover.text());
    assert_eq!(cover.body, jpeg(31));
    assert_eq!(
        cover.headers.get("content-type").map(String::as_str),
        Some("image/jpeg")
    );
    let wide = h.slot(1, "GET", "/games/steam/300/images/wide");
    assert_eq!(wide.status, 200, "{}", wide.text());
    assert_eq!(wide.body, jpeg(34));
    let logo = h.slot(1, "GET", "/games/steam/300/images/logo");
    assert_eq!(logo.status, 200, "{}", logo.text());
    assert_eq!(logo.body, png(32));
    assert_eq!(
        logo.headers.get("content-type").map(String::as_str),
        Some("image/png")
    );

    // Traversal-shaped ids never reach the filesystem and never return 200.
    for target in [
        "/games/steam/..%2F..%2Fsecret/images/cover",
        "/games/steam/100%2F..%2F..%2Fsecret/images/cover",
        "/games/steam/../100/images/cover",
    ] {
        let response = h.slot(1, "GET", target);
        assert_ne!(response.status, 200, "{target}: {}", response.text());
        assert!(
            !response.body.windows(2).any(|w| w == [0xFF, 0xD8]),
            "{target}"
        );
    }
}

#[test]
fn text_details_are_background_stripped_bounded_stored_and_announced() {
    let description = format!(
        "<b>Hello</b> &amp; <script>evil()</script> world &lt;3 &#39;ok&#39; {}",
        "x".repeat(5000)
    );
    let server = FakeHttp::start(move |_request| {
        let body = json!({
            "100": {
                "success": true,
                "data": {
                    "short_description": description.clone(),
                    "genres": [
                        {"id": "1", "description": "Action &amp; <i>Fun</i>"},
                        {"id": "2", "description": "<script>x</script>Adventure"}
                    ],
                    "developers": ["<b>Dev</b> &amp; Co"]
                }
            }
        });
        let mut spec = HttpResponseSpec::json(body);
        spec.delay = Duration::from_millis(300);
        spec
    });
    let mut h = Harness::new(&[(100, "Game 100")], true);
    h.start(&[
        ("OCD_DETAILS_URL", &server.base_url()),
        ("OCD_DETAILS_BACKOFF_MS", "120"),
        ("OCD_DETAILS_TIMEOUT_MS", "2000"),
    ]);
    let mut admin_ws = WsClient::connect(&h.env.admin_socket());
    assert_eq!(admin_ws.read_json()["type"], "snapshot");
    let mut slot_ws = WsClient::connect(&h.env.slot_socket(1));
    assert_eq!(slot_ws.read_json()["type"], "snapshot");

    let started = Instant::now();
    let immediate = h.admin("GET", "/games/steam/100");
    let elapsed = started.elapsed();
    assert_eq!(immediate.status, 200, "{}", immediate.text());
    assert!(
        elapsed < Duration::from_millis(200),
        "detail answer was delayed by background fetch: {elapsed:?}"
    );
    let immediate_json = immediate.json();
    assert_eq!(immediate_json["name"], "Game 100");
    assert!(
        immediate_json.get("description").is_none(),
        "{}",
        immediate.text()
    );

    let admin_event = admin_ws.wait_event("game_details");
    assert_eq!(admin_event["source"], "steam");
    assert_eq!(admin_event["id"], "100");
    let slot_event = slot_ws.wait_event("game_details");
    assert_eq!(slot_event["source"], "steam");
    assert_eq!(slot_event["id"], "100");

    let response = h.slot(1, "GET", "/games/steam/100");
    assert_eq!(response.status, 200, "{}", response.text());
    let body = response.json();
    let description = body["description"].as_str().expect("description");
    assert!(
        description.contains("Hello & world <3 'ok'"),
        "{description}"
    );
    assert!(!description.contains("<script"), "{description}");
    assert!(!description.contains("<b>"), "{description}");
    assert!(!description.contains("&amp;"), "{description}");
    assert!(!description.contains("evil"), "{description}");
    assert!(
        description.chars().count() <= 2000,
        "{}",
        description.chars().count()
    );
    assert_eq!(body["genres"], json!(["Action & Fun", "Adventure"]));
    assert_eq!(body["developer"], "Dev & Co");
    assert!(!response
        .text()
        .contains(&h.env.temp.path().display().to_string()));

    let requests = server.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(requests[0].contains("appids=100"), "{requests:?}");
    assert!(requests[0].contains("l=english"), "{requests:?}");

    let stored_path = h.data_dir().join("details/steam/100.json");
    let stored: Value =
        serde_json::from_slice(&fs::read(&stored_path).expect("stored details file")).unwrap();
    assert_eq!(stored["language"], "en");
    assert!(
        stored["fetched_at"]
            .as_str()
            .is_some_and(|value| value.len() >= 10 && value.contains('-')),
        "{stored}"
    );
    assert_eq!(stored["description"], body["description"]);
}

#[test]
fn details_disabled_failures_no_data_redirects_and_backoff() {
    let mode = Arc::new(Mutex::new("fail".to_string()));
    let mode_server = mode.clone();
    let server = FakeHttp::start(move |_request| {
        match mode_server
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_str()
        {
            "fail" => HttpResponseSpec {
                status: 500,
                headers: vec![],
                body: b"broken".to_vec(),
                delay: Duration::ZERO,
            },
            "nodata" => HttpResponseSpec::json(json!({"100": {"success": false}})),
            "huge" => HttpResponseSpec {
                status: 200,
                headers: vec![("Content-Type".to_string(), "application/json".to_string())],
                body: vec![b'{'; 512 * 1024],
                delay: Duration::ZERO,
            },
            _ => HttpResponseSpec::json(json!({"100": {"success": true, "data": {}}})),
        }
    });
    let redirect_target = FakeHttp::start(|_request| {
        HttpResponseSpec::json(json!({
            "100": {"success": true, "data": {"short_description": "SHOULD NOT BE FETCHED"}}
        }))
    });
    let redirect_url = redirect_target.base_url();
    let server_a_url = format!("{}?appids=100&l=english", server.base_url());
    let _ = server_a_url;
    let redirect_server = FakeHttp::start(move |_request| HttpResponseSpec {
        status: 302,
        headers: vec![("Location".to_string(), redirect_url.clone())],
        body: vec![],
        delay: Duration::ZERO,
    });

    let mut h = Harness::new(&[(100, "Game 100")], true);
    h.start(&[
        ("OCD_DETAILS_URL", &server.base_url()),
        ("OCD_DETAILS_BACKOFF_MS", "120"),
        ("OCD_DETAILS_TIMEOUT_MS", "1000"),
    ]);
    let response = h.admin("GET", "/games/steam/100");
    assert_eq!(response.status, 200);
    wait_until("first failed fetch", || server.requests().len() == 1);
    let immediate = h.admin("GET", "/games/steam/100");
    assert_eq!(immediate.status, 200);
    thread::sleep(Duration::from_millis(40));
    assert_eq!(
        server.requests().len(),
        1,
        "backoff must suppress immediate retry"
    );
    thread::sleep(Duration::from_millis(160));
    *mode.lock().unwrap() = "nodata".to_string();
    h.admin("GET", "/games/steam/100");
    wait_until("retry after backoff (no data)", || {
        server.requests().len() == 2
    });
    let nodata = h.admin("GET", "/games/steam/100").json();
    assert!(nodata.get("description").is_none(), "{nodata}");
    thread::sleep(Duration::from_millis(40));
    assert_eq!(
        server.requests().len(),
        2,
        "no-data also waits before retry"
    );
    thread::sleep(Duration::from_millis(300));
    *mode.lock().unwrap() = "huge".to_string();
    h.admin("GET", "/games/steam/100");
    wait_until("oversized response attempted", || {
        server.requests().len() == 3
    });
    thread::sleep(Duration::from_millis(40));
    assert!(h
        .admin("GET", "/games/steam/100")
        .json()
        .get("description")
        .is_none());
    assert!(!h.data_dir().join("details/steam/100.json").exists());

    // Disabling online details prevents any request.
    h.write_config_with_details("\n[details]\nonline = false\n");
    h.reload();
    thread::sleep(Duration::from_millis(160));
    let before = server.requests().len();
    let offline = h.admin("GET", "/games/steam/100");
    assert_eq!(offline.status, 200, "{}", offline.text());
    assert!(offline.json().get("description").is_none());
    thread::sleep(Duration::from_millis(80));
    assert_eq!(server.requests().len(), before);

    // A separate daemon with online=false from the start never contacts the
    // network at all.
    let never = FakeHttp::start(|_request| {
        HttpResponseSpec::json(json!({
            "100": {"success": true, "data": {"short_description": "nope"}}
        }))
    });
    let mut disabled = Harness::new(&[(100, "Game 100")], false);
    disabled.start(&[("OCD_DETAILS_URL", &never.base_url())]);
    let response = disabled.admin("GET", "/games/steam/100");
    assert_eq!(response.status, 200);
    assert!(response.json().get("description").is_none());
    thread::sleep(Duration::from_millis(80));
    assert!(never.requests().is_empty(), "{:?}", never.requests());

    // Redirects are never followed to another host.
    let mut redirected = Harness::new(&[(100, "Game 100")], true);
    redirected.start(&[
        ("OCD_DETAILS_URL", &redirect_server.base_url()),
        ("OCD_DETAILS_BACKOFF_MS", "120"),
        ("OCD_DETAILS_TIMEOUT_MS", "1000"),
    ]);
    assert_eq!(redirected.admin("GET", "/games/steam/100").status, 200);
    wait_until("redirect request received", || {
        redirect_server.requests().len() == 1
    });
    thread::sleep(Duration::from_millis(100));
    assert!(
        redirect_target.requests().is_empty(),
        "redirect target was contacted: {:?}",
        redirect_target.requests()
    );
    assert!(!redirected
        .admin("GET", "/games/steam/100")
        .text()
        .contains("SHOULD NOT BE FETCHED"));
}

#[test]
fn language_defaults_from_locale_and_changes_after_config_reload() {
    let server = FakeHttp::start(|request| {
        let description = if request.target.contains("l=spanish") {
            "Descripcion espanola"
        } else if request.target.contains("l=french") {
            "Description francaise"
        } else {
            "English description"
        };
        HttpResponseSpec::json(json!({
            "100": {"success": true, "data": {"short_description": description}}
        }))
    });
    let mut h = Harness::new(&[(100, "Game 100")], true);
    h.start(&[
        ("OCD_DETAILS_URL", &server.base_url()),
        ("LANG", "es_ES.UTF-8"),
        ("LC_ALL", ""),
        ("LC_MESSAGES", ""),
        ("OCD_DETAILS_BACKOFF_MS", "120"),
    ]);
    assert_eq!(h.admin("GET", "/games/steam/100").status, 200);
    wait_until("spanish request", || {
        server
            .requests()
            .iter()
            .any(|path| path.contains("l=spanish"))
    });
    wait_until("spanish details available", || {
        h.admin("GET", "/games/steam/100").json()["description"] == "Descripcion espanola"
    });
    let requests = server.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(requests[0].contains("appids=100"), "{requests:?}");

    h.write_config_with_details("\n[details]\nlanguage = \"fr\"\n");
    h.reload();
    let before_change = server.requests().len();
    let changed = h.admin("GET", "/games/steam/100");
    assert_eq!(changed.status, 200, "{}", changed.text());
    assert_ne!(
        changed.json()["description"],
        "Descripcion espanola",
        "old language must not be served after language change"
    );
    wait_until("french request", || {
        server.requests()[before_change..]
            .iter()
            .any(|path| path.contains("l=french"))
    });
    wait_until("french details available", || {
        h.admin("GET", "/games/steam/100").json()["description"] == "Description francaise"
    });
    let stored: Value = serde_json::from_slice(
        &fs::read(h.data_dir().join("details/steam/100.json")).expect("stored details"),
    )
    .unwrap();
    assert_eq!(stored["language"], "fr");
}

#[test]
fn entities_decode_to_real_characters_through_the_socket() {
    let server = FakeHttp::start(|_request| {
        HttpResponseSpec::json(json!({
            "100": {
                "success": true,
                "data": {
                    "short_description": "LEGO&reg; Worlds &hellip; &copy; &trade; &ldquo;hi&rdquo; &lsquo;x&rsquo; &ndash; &mdash;",
                    "genres": [{"description": "Action&trade; &amp; Fun"}],
                    "developers": ["Dev&copy;"]
                }
            }
        }))
    });
    let mut h = Harness::new(&[(100, "Game 100")], true);
    h.start(&[
        ("OCD_DETAILS_URL", &server.base_url()),
        ("OCD_DETAILS_BACKOFF_MS", "120"),
    ]);
    let mut ws = WsClient::connect(&h.env.slot_socket(1));
    assert_eq!(ws.read_json()["type"], "snapshot");
    assert_eq!(h.admin("GET", "/games/steam/100").status, 200);
    ws.wait_event("game_details");
    let detail = h.slot(1, "GET", "/games/steam/100").json();
    assert_eq!(detail["description"], "LEGO® Worlds … © ™ “hi” ‘x’ – —");
    assert_eq!(detail["genres"], json!(["Action™ & Fun"]));
    assert_eq!(detail["developer"], "Dev©");
}

#[test]
fn library_errors_keep_admin_detail_and_safe_slot_text_on_both_endpoints() {
    let mut h = Harness::new(&[(100, "Game 100")], false);
    let missing_library = h.library.clone();
    fs::remove_dir_all(&missing_library).unwrap();
    let expected = oc_steam::scan(&missing_library)
        .expect_err("missing library must fail")
        .to_string();
    h.start(&[]);
    for target in ["/games", "/games/steam/100"] {
        let admin = h.admin("GET", target);
        assert_error(&admin, 503, "library_unavailable");
        assert_eq!(admin.json()["error"]["message"], expected, "{target}");
        let slot = h.slot(1, "GET", target);
        assert_error(&slot, 503, "library_unavailable");
        assert_eq!(
            slot.json()["error"]["message"],
            "game library is not available",
            "{target}"
        );
        assert!(!slot
            .text()
            .contains(&h.env.temp.path().display().to_string()));
    }
}

fn large_jpeg(len: usize) -> Vec<u8> {
    let mut bytes = jpeg(1);
    bytes.resize(len, 0x20);
    let end = bytes.len();
    bytes[end - 2] = 0xFF;
    bytes[end - 1] = 0xD9;
    bytes
}

fn process_rss_kb(pid: u32) -> Option<u64> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

fn daemon_rss_kb(h: &Harness) -> u64 {
    let pid = h.child.as_ref().expect("daemon running").id();
    process_rss_kb(pid).expect("VmRSS in daemon status")
}

fn raw_request(socket: &Path, raw: &[u8]) -> Response {
    let mut stream = UnixStream::connect(socket).expect("connect raw unix socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream.write_all(raw).unwrap();
    let mut data = Vec::new();
    stream.read_to_end(&mut data).unwrap();
    let split = data
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response header end");
    let head = String::from_utf8_lossy(&data[..split]).into_owned();
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    Response {
        status,
        headers,
        body: data[split + 4..].to_vec(),
    }
}

#[test]
fn turning_online_off_drops_queued_fetches() {
    let server = FakeHttp::start(|_request| {
        let mut spec = HttpResponseSpec::json(json!({
            "100": {"success": true, "data": {"short_description": "Fetched"}}
        }));
        spec.delay = Duration::from_millis(300);
        spec
    });
    let mut h = Harness::new(
        &[
            (100, "Game 100"),
            (101, "Game 101"),
            (102, "Game 102"),
            (103, "Game 103"),
        ],
        true,
    );
    h.start(&[
        ("OCD_DETAILS_URL", &server.base_url()),
        ("OCD_DETAILS_BACKOFF_MS", "100"),
        ("OCD_DETAILS_TIMEOUT_MS", "2000"),
        ("LANG", "en_US.UTF-8"),
        ("LC_ALL", ""),
        ("LC_MESSAGES", ""),
    ]);
    for appid in 100..104 {
        let response = h.admin("GET", &format!("/games/steam/{appid}"));
        assert_eq!(response.status, 200, "{}", response.text());
    }
    wait_until("first details request", || server.requests().len() == 1);
    h.write_config_with_details("\n[details]\nonline = false\n");
    h.reload();
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        server.requests().len(),
        1,
        "queued fetches ran after online=false: {:?}",
        server.requests()
    );
}

#[test]
fn language_change_drops_queued_fetches() {
    let server = FakeHttp::start(|_request| {
        let mut spec = HttpResponseSpec::json(json!({
            "100": {"success": true, "data": {"short_description": "Fetched"}}
        }));
        spec.delay = Duration::from_millis(300);
        spec
    });
    let mut h = Harness::new(
        &[
            (100, "Game 100"),
            (101, "Game 101"),
            (102, "Game 102"),
            (103, "Game 103"),
        ],
        true,
    );
    h.start(&[
        ("OCD_DETAILS_URL", &server.base_url()),
        ("OCD_DETAILS_BACKOFF_MS", "100"),
        ("OCD_DETAILS_TIMEOUT_MS", "2000"),
        ("LANG", "en_US.UTF-8"),
        ("LC_ALL", ""),
        ("LC_MESSAGES", ""),
    ]);
    for appid in 100..104 {
        let response = h.admin("GET", &format!("/games/steam/{appid}"));
        assert_eq!(response.status, 200, "{}", response.text());
    }
    wait_until("first details request", || server.requests().len() == 1);
    h.write_config_with_details("\n[details]\nlanguage = \"fr\"\n");
    h.reload();
    thread::sleep(Duration::from_millis(1500));
    let requests = server.requests();
    assert_eq!(
        requests.len(),
        1,
        "queued old-language fetches ran after reload: {requests:?}"
    );
    assert!(requests[0].contains("l=english"), "{requests:?}");
    let response = h.admin("GET", "/games/steam/100");
    assert_eq!(response.status, 200, "{}", response.text());
    wait_until("french request", || {
        server
            .requests()
            .iter()
            .skip(1)
            .any(|target| target.contains("l=french"))
    });
    assert!(
        server
            .requests()
            .iter()
            .skip(1)
            .all(|target| !target.contains("l=english")),
        "{:?}",
        server.requests()
    );
}

#[test]
fn unread_image_answers_do_not_pile_up_in_memory() {
    const BIG: usize = 10 * 1024 * 1024;
    let mut h = Harness::new(&[(100, "Game 100")], false);
    write_file(
        &h.cache_root().join("100").join("library_600x900.jpg"),
        &large_jpeg(BIG),
    );
    h.start(&[("OCD_WRITE_TIMEOUT_MS", "250")]);
    let socket = h.env.slot_socket(1);
    let mut streams = Vec::new();
    for _ in 0..40 {
        let mut stream = UnixStream::connect(&socket).expect("connect unread client");
        stream
            .write_all(
                b"GET /games/steam/100/images/cover HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            )
            .unwrap();
        streams.push(stream);
    }
    thread::sleep(Duration::from_secs(3));
    let rss = daemon_rss_kb(&h);
    assert!(
        rss < 200 * 1024,
        "daemon RSS grew to {rss} kB while clients did not read"
    );
    drop(streams);
}

#[test]
fn trickle_reading_slots_do_not_starve_other_slots_or_admin_images() {
    const BIG: usize = 10 * 1024 * 1024;
    let mut h = Harness::with_consoles(&[(100, "Game 100")], false, &[1, 2, 3]);
    write_file(
        &h.cache_root().join("100").join("library_600x900.jpg"),
        &large_jpeg(BIG),
    );
    h.start(&[
        ("OCD_WRITE_TIMEOUT_MS", "10000"),
        ("OCD_RESPONSE_DEADLINE_MS", "30000"),
    ]);
    let warm = h.slot(3, "GET", "/games/steam/100");
    assert_eq!(warm.status, 200, "{}", warm.text());

    let stop = Arc::new(AtomicBool::new(false));
    let ready = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for console in [1u32, 1, 2, 2] {
        let socket = h.env.slot_socket(console);
        let stop = stop.clone();
        let ready = ready.clone();
        handles.push(thread::spawn(move || {
            let Ok(mut stream) = UnixStream::connect(&socket) else {
                ready.fetch_add(1, Ordering::SeqCst);
                return;
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let _ = stream.write_all(
                b"GET /games/steam/100/images/cover HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            );
            let mut head = Vec::new();
            let mut buf = [0u8; 4096];
            while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        ready.fetch_add(1, Ordering::SeqCst);
                        return;
                    }
                    Ok(read) => head.extend_from_slice(&buf[..read]),
                }
            }
            ready.fetch_add(1, Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_secs(3);
            while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
                match stream.read(&mut buf[..1024]) {
                    Ok(0) => break,
                    Ok(_) => thread::sleep(Duration::from_millis(50)),
                    Err(err)
                        if matches!(
                            err.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => break,
                }
            }
        }));
    }
    wait_until("four trickle readers received headers", || {
        ready.load(Ordering::SeqCst) == 4
    });

    let started = Instant::now();
    let third = h.slot(3, "GET", "/games/steam/100/images/cover");
    let third_waited = started.elapsed();
    assert_eq!(third.status, 200, "{}", third.text());
    assert_eq!(third.body.len(), BIG);
    assert!(
        third_waited < Duration::from_secs(1),
        "third slot image delayed by trickle readers: {third_waited:?}"
    );

    let started = Instant::now();
    let admin = h.admin("GET", "/games/steam/100/images/cover");
    let admin_waited = started.elapsed();
    assert_eq!(admin.status, 200, "{}", admin.text());
    assert_eq!(admin.body.len(), BIG);
    assert!(
        admin_waited < Duration::from_secs(1),
        "admin image delayed by trickle readers: {admin_waited:?}"
    );

    stop.store(true, Ordering::Relaxed);
    for handle in handles {
        let _ = handle.join();
    }
}

#[test]
fn trickle_reading_image_is_dropped_at_total_deadline() {
    const BIG: usize = 10 * 1024 * 1024;
    let mut h = Harness::new(&[(100, "Game 100")], false);
    write_file(
        &h.cache_root().join("100").join("library_600x900.jpg"),
        &large_jpeg(BIG),
    );
    h.start(&[
        ("OCD_WRITE_TIMEOUT_MS", "5000"),
        ("OCD_RESPONSE_DEADLINE_MS", "300"),
    ]);
    let socket = h.env.slot_socket(1);
    let mut stream = UnixStream::connect(&socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    stream
        .write_all(
            b"GET /games/steam/100/images/cover HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        )
        .unwrap();
    let mut head = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) => panic!("closed before response headers"),
            Ok(read) => head.extend_from_slice(&buf[..read]),
            Err(err) => panic!("read response headers: {err}"),
        }
    }
    let started = Instant::now();
    let mut body_read = 0usize;
    let mut closed = false;
    while started.elapsed() < Duration::from_secs(3) {
        match stream.read(&mut buf) {
            Ok(0) => {
                closed = true;
                break;
            }
            Ok(read) => {
                body_read += read;
                thread::sleep(Duration::from_millis(50));
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                closed = true;
                break;
            }
        }
    }
    assert!(
        closed,
        "trickle reader was not dropped at total deadline after {:?}",
        started.elapsed()
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "trickle reader dropped too late: {:?}",
        started.elapsed()
    );
    assert!(body_read < BIG, "unexpectedly read full image: {body_read}");
}

#[test]
fn connect_close_storm_does_not_block_status_or_images() {
    const BIG: usize = 10 * 1024 * 1024;
    let mut h = Harness::new(&[(100, "Game 100")], false);
    let cache = h.cache_root().join("100");
    write_file(&cache.join("library_600x900.jpg"), &large_jpeg(BIG));
    write_file(&cache.join("library_hero.jpg"), &large_jpeg(BIG));
    write_file(&cache.join("logo.png"), &large_jpeg(BIG));
    h.start(&[]);
    let warm = h.slot(1, "GET", "/games/steam/100");
    assert_eq!(warm.status, 200, "{}", warm.text());

    let socket = h.env.slot_socket(1);
    let stop_monitor = Arc::new(AtomicBool::new(false));
    let monitor_stop = stop_monitor.clone();
    let daemon_pid = h.child.as_ref().expect("daemon running").id();
    let monitor = thread::spawn(move || {
        let mut peak = 0u64;
        while !monitor_stop.load(Ordering::Relaxed) {
            if let Some(rss) = process_rss_kb(daemon_pid) {
                peak = peak.max(rss);
            }
            thread::sleep(Duration::from_millis(10));
        }
        peak
    });
    let mut handles = Vec::new();
    for _ in 0..60 {
        let socket = socket.clone();
        handles.push(thread::spawn(move || {
            for _ in 0..120 {
                let Ok(mut stream) = UnixStream::connect(&socket) else {
                    continue;
                };
                let _ = stream.write_all(
                    b"GET /games/steam/100 HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                );
                thread::sleep(Duration::from_millis(5));
            }
        }));
    }
    for handle in handles {
        handle.join().expect("storm client");
    }
    stop_monitor.store(true, Ordering::Relaxed);
    let peak = monitor.join().expect("monitor");
    assert!(
        peak < 200 * 1024,
        "daemon peak RSS during connect-close storm was {peak} kB"
    );

    let started = Instant::now();
    let status = h.admin("GET", "/status");
    let status_waited = started.elapsed();
    assert_eq!(status.status, 200);
    assert!(
        status_waited < Duration::from_millis(500),
        "/status delayed after storm: {status_waited:?}"
    );

    let started = Instant::now();
    let image = h.slot(1, "GET", "/games/steam/100/images/cover");
    let image_waited = started.elapsed();
    assert_eq!(image.status, 200, "{}", image.text());
    assert_eq!(image.body.len(), BIG);
    assert!(
        image_waited < Duration::from_secs(2),
        "normal image delayed after storm: {image_waited:?}"
    );
}

#[test]
fn normal_launcher_loads_three_images_for_a_dozen_games() {
    let manifests = [
        (100, "Game 100"),
        (101, "Game 101"),
        (102, "Game 102"),
        (103, "Game 103"),
        (104, "Game 104"),
        (105, "Game 105"),
        (106, "Game 106"),
        (107, "Game 107"),
        (108, "Game 108"),
        (109, "Game 109"),
        (110, "Game 110"),
        (111, "Game 111"),
    ];
    let mut h = Harness::new(&manifests, false);
    for (appid, _) in manifests {
        let dir = h.cache_root().join(appid.to_string());
        write_file(&dir.join("library_600x900.jpg"), &jpeg(appid as u8));
        write_file(&dir.join("library_hero.jpg"), &jpeg(appid as u8 + 1));
        write_file(&dir.join("logo.png"), &png(appid as u8 + 2));
    }
    h.start(&[]);
    let socket = h.env.slot_socket(1);
    let mut handles = Vec::new();
    for (appid, _) in manifests {
        for (kind, expected) in [
            ("cover", jpeg(appid as u8)),
            ("wide", jpeg(appid as u8 + 1)),
            ("logo", png(appid as u8 + 2)),
        ] {
            let socket = socket.clone();
            let target = format!("/games/steam/{appid}/images/{kind}");
            handles.push(thread::spawn(move || {
                let response = unix_request(&socket, "GET", &target, &[]);
                assert_eq!(response.status, 200, "{target}: {}", response.text());
                assert_eq!(response.body, expected, "{target}");
            }));
        }
    }
    for handle in handles {
        handle.join().expect("image client thread");
    }
}

#[test]
fn invisible_direction_characters_are_removed_from_fetched_text() {
    let invisible = "\u{200B}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2061}\u{2062}\u{2063}\u{2064}\u{2065}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let joined = "\u{200C}\u{200D}";
    let description = format!("A{invisible}B{joined}C");
    let genre = format!("G{invisible}enre");
    let developer = format!("D{invisible}ev");
    let server = FakeHttp::start(move |_request| {
        HttpResponseSpec::json(json!({
            "100": {
                "success": true,
                "data": {
                    "short_description": description,
                    "genres": [{"description": genre}],
                    "developers": [developer]
                }
            }
        }))
    });
    let mut h = Harness::new(&[(100, "Game 100")], true);
    h.start(&[
        ("OCD_DETAILS_URL", &server.base_url()),
        ("OCD_DETAILS_BACKOFF_MS", "100"),
    ]);
    assert_eq!(h.admin("GET", "/games/steam/100").status, 200);
    wait_until("fetched details stored", || {
        h.admin("GET", "/games/steam/100")
            .json()
            .get("description")
            .is_some()
    });
    let detail = h.slot(1, "GET", "/games/steam/100").json();
    assert_eq!(detail["description"], format!("AB{joined}C"));
    assert_eq!(detail["genres"], json!(["Genre"]));
    assert_eq!(detail["developer"], "Dev");
}

#[test]
fn stored_details_are_cleaned_and_bounded_when_read() {
    let invisible = "\u{200B}\u{202E}\u{2066}\u{FEFF}";
    let mut h = Harness::new(&[(100, "Game 100")], false);
    h.write_config_with_details("\n[details]\nonline = false\nlanguage = \"en\"\n");
    let mixed_genres: Vec<String> = (0..20)
        .map(|index| format!("<i>Genre{index}</i>{invisible}"))
        .collect();
    let record = json!({
        "source": "steam",
        "id": "100",
        "language": "en",
        "fetched_at": "2026-01-01T00:00:00Z",
        "fetched_unix": 1,
        "fetched_ms": 1,
        "description": format!("<b>Hi</b> &amp; {invisible}{}", "x".repeat(5000)),
        "genres": mixed_genres,
        "developer": format!("<script>bad</script><b>Dev</b>{invisible}{}", "z".repeat(1000))
    });
    write_file(
        &h.data_dir().join("details/steam/100.json"),
        record.to_string().as_bytes(),
    );
    h.start(&[]);
    let detail = h.slot(1, "GET", "/games/steam/100");
    assert_eq!(detail.status, 200, "{}", detail.text());
    let body = detail.json();
    let description = body["description"].as_str().expect("description");
    assert!(description.starts_with("Hi & "), "{description}");
    assert!(!description.contains('<'), "{description}");
    assert!(!description.contains("&amp;"), "{description}");
    assert!(
        !description.chars().any(|ch| invisible.contains(ch)),
        "{description}"
    );
    assert!(
        description.chars().count() <= 2000,
        "{}",
        description.chars().count()
    );
    let genres = body["genres"].as_array().expect("genres");
    assert!(genres.len() <= 16, "{}", genres.len());
    for genre in genres {
        let genre = genre.as_str().unwrap();
        assert!(!genre.contains('<'), "{genre}");
        assert!(!genre.chars().any(|ch| invisible.contains(ch)), "{genre}");
        assert!(genre.chars().count() <= 64, "{genre}");
    }
    let developer = body["developer"].as_str().expect("developer");
    assert!(!developer.contains('<'), "{developer}");
    assert!(
        !developer.chars().any(|ch| invisible.contains(ch)),
        "{developer}"
    );
    assert!(
        developer.chars().count() <= 256,
        "{}",
        developer.chars().count()
    );
}

#[test]
fn parse_details_accepts_only_answer_keyed_by_requested_id() {
    let requests = Arc::new(Mutex::new(0usize));
    let counter = requests.clone();
    let server = FakeHttp::start(move |_request| {
        *counter.lock().unwrap() += 1;
        HttpResponseSpec::json(json!({
            "200": {"success": true, "data": {"short_description": "WRONG GAME"}}
        }))
    });
    let mut h = Harness::new(&[(100, "Game 100"), (200, "Game 200")], true);
    h.start(&[
        ("OCD_DETAILS_URL", &server.base_url()),
        ("OCD_DETAILS_BACKOFF_MS", "2000"),
    ]);
    assert_eq!(h.admin("GET", "/games/steam/100").status, 200);
    wait_until("details request", || *requests.lock().unwrap() == 1);
    thread::sleep(Duration::from_millis(150));
    let detail = h.admin("GET", "/games/steam/100").json();
    assert!(detail.get("description").is_none(), "{detail}");
}

#[test]
fn invalid_source_and_id_errors_are_bounded_and_non_utf8_is_json() {
    let mut h = Harness::new(&[(100, "Game 100")], false);
    h.start(&[]);
    let long_id = "9".repeat(2000);
    let long_source = "s".repeat(2000);
    for (target, code) in [
        (format!("/games/steam/{long_id}"), "invalid_game_id"),
        (format!("/games/{long_source}/100"), "invalid_game_source"),
    ] {
        let response = h.slot(1, "GET", &target);
        assert_error(&response, 400, code);
        let message = response.json()["error"]["message"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            message.chars().count() < 128,
            "error echoed too much input: {message}"
        );
        assert!(!message.contains(&long_id), "{message}");
        assert!(!message.contains(&long_source), "{message}");
    }
    for raw in [
        b"GET /games/steam/%FF HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".as_slice(),
        b"GET /games/%FF/100 HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".as_slice(),
        b"GET /games/steam/100/images/%FF HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".as_slice(),
    ] {
        let response = raw_request(&h.env.slot_socket(1), raw);
        assert_eq!(response.status, 400, "{}", response.text());
        let value = response.json();
        assert!(
            value["error"]["code"].as_str().is_some_and(|code| !code.is_empty()),
            "{}",
            response.text()
        );
        assert!(
            value["error"]["message"].as_str().is_some_and(|message| !message.is_empty()),
            "{}",
            response.text()
        );
    }
}
