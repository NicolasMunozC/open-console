//! Behavioural tests for profile saves: layout, import/export copy rules,
//! reservations, CLI/API surface and interruption safety.

mod common;

use common::{install_proton, make_game_dir, FakePodman, TestEnv};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::time::{Duration, Instant};

struct Response {
    status: u16,
    body: String,
}

impl Response {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|err| panic!("invalid JSON response: {err}: {}", self.body))
    }
}

struct OwnedChild(Option<Child>);

impl OwnedChild {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn kill_wait(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        self.kill_wait();
    }
}

struct SavesDaemon {
    world: TestEnv,
    fake: FakePodman,
    child: Option<Child>,
    library: PathBuf,
    data_dir: PathBuf,
    hostdev: PathBuf,
    uhid: PathBuf,
    passwd: PathBuf,
    group: PathBuf,
    subgid: PathBuf,
}

impl SavesDaemon {
    fn new() -> Self {
        Self::new_with_env(&[])
    }

    fn new_with_env(extra: &[(&str, &str)]) -> Self {
        let world = TestEnv::new();
        let fake = FakePodman::new(world.temp.path());
        let hostdev = world.temp.path().join("hostdev");
        fs::create_dir_all(hostdev.join("input")).unwrap();
        let uhid = world.temp.path().join("uhid");
        fs::write(&uhid, "").unwrap();
        let passwd = world.temp.path().join("passwd");
        fs::write(&passwd, "tester:x:1000:1000:Test:/tmp:/bin/sh\n").unwrap();
        let group = world.temp.path().join("group");
        let mut groups = String::new();
        for index in 1..=8 {
            groups.push_str(&format!("oc-console-{index}:x:{}:\n", 103010 + index));
        }
        fs::write(&group, groups).unwrap();
        let subgid = world.temp.path().join("subgid");
        fs::write(&subgid, "tester:100000:65536\n").unwrap();
        let library = world.temp.path().join("steamapps");
        fs::create_dir_all(&library).unwrap();
        write_manifest(&library, 100, "Game One");
        write_manifest(&library, 200, "Game Two");
        write_manifest(&library, 300, "Game Three");
        let profiles_root = world.temp.path().join("profiles");
        fs::create_dir_all(&profiles_root).unwrap();
        let home_a = profiles_root.join("a");
        let home_b = profiles_root.join("b");
        fs::create_dir_all(&home_a).unwrap();
        fs::create_dir_all(&home_b).unwrap();
        fs::create_dir_all(world.config_dir()).unwrap();
        fs::write(
            world.config_path(),
            format!(
                "[[profiles]]\nid = \"a\"\nname = \"Profile A\"\nhome = \"{}\"\n\
                 [[profiles]]\nid = \"b\"\nname = \"Profile B\"\nhome = \"{}\"\n\
                 [[consoles]]\nindex = 1\nname = \"TV comedor\"\nport = 28989\n\
                 [[consoles]]\nindex = 2\nname = \"Sala\"\nport = 29089\n\
                 [library]\nsteamapps = \"{}\"\n",
                home_a.display(),
                home_b.display(),
                library.display()
            ),
        )
        .unwrap();
        let data_dir = world.xdg_data_home.join("open-console");
        let mut daemon = Self {
            world,
            fake,
            child: None,
            library,
            data_dir,
            hostdev,
            uhid,
            passwd,
            group,
            subgid,
        };
        daemon.start(extra);
        daemon
    }

    fn spawn_serve(&mut self, extra: &[(&str, &str)]) {
        let mut cmd = self.world.ocd_command(&["serve"]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env("OCD_PODMAN", &self.fake.script)
            .env("OCD_HOST_DEV", &self.hostdev)
            .env("OCD_UHID", &self.uhid)
            .env("OCD_GPU_DEVICE", "")
            .env("OCD_GROUP_FILE", &self.group)
            .env("OCD_SUBGID_FILE", &self.subgid)
            .env("OCD_PASSWD_FILE", &self.passwd)
            .env("OCD_USER", "tester")
            .env("OCD_LIB32_BINDS", "")
            .env("OCD_INSTANCE_ID", "inst-test")
            .env("OCD_PORT_PROBE", "free")
            .env("OCD_RECHECK_INTERVAL_MS", "600000")
            .env("OCD_REBUILD_BACKOFF_MS", "20")
            .env("OCD_EVENTS_BACKOFF_MS", "20");
        for (key, value) in extra {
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
        let child = cmd.spawn().expect("spawn ocd serve");
        self.child = Some(child);
        wait_for_path(&self.world.admin_socket());
        wait_until("daemon ready", || {
            match raw_http(
                &self.world.admin_socket(),
                "GET",
                "/status",
                None,
                Some(Duration::from_secs(1)),
            ) {
                Ok(response) if response.status == 200 => response
                    .json()
                    .get("ready")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                _ => false,
            }
        });
    }

    fn start(&mut self, extra: &[(&str, &str)]) {
        self.spawn_serve(extra);
    }

    fn kill_daemon(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
                libc::kill(pid as i32, libc::SIGKILL);
            }
            let _ = child.wait();
        }
    }

    fn admin(&self, method: &str, target: &str, body: Option<&str>) -> Response {
        raw_http(
            &self.world.admin_socket(),
            method,
            target,
            body,
            Some(Duration::from_secs(10)),
        )
        .expect("admin request")
    }

    fn slot(&self, console: u32, method: &str, target: &str, body: Option<&str>) -> Response {
        raw_http(
            &self.world.slot_socket(console),
            method,
            target,
            body,
            Some(Duration::from_secs(10)),
        )
        .expect("slot request")
    }

    fn cli(&self, args: &[&str]) -> Output {
        self.world.ocd(args)
    }

    fn profile_dir(&self, profile: &str) -> PathBuf {
        self.data_dir.join("profiles").join(profile)
    }

    fn source_prefix(&self, appid: &str) -> PathBuf {
        self.library.join("compatdata").join(appid)
    }

    fn dest_compatdata(&self, profile: &str) -> PathBuf {
        self.profile_dir(profile)
            .join("lib-upper")
            .join("compatdata")
    }

    fn dest_prefix(&self, profile: &str, appid: &str) -> PathBuf {
        self.dest_compatdata(profile).join(appid)
    }

    fn marker_path(&self, profile: &str) -> PathBuf {
        self.profile_dir(profile).join(".steamapps-v2")
    }

    fn write_marker(&self, profile: &str) {
        let marker = self.marker_path(profile);
        if let Some(parent) = marker.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        write_file(&marker, b"", 0o600);
    }

    fn start_console(&self, console: u32) {
        let response = self.admin("POST", &format!("/consoles/{console}/start"), None);
        assert_eq!(response.status, 200, "start console: {}", response.body);
    }

    fn pick_admin(&self, console: u32, profile: &str) -> Response {
        let body = json!({"profile": profile}).to_string();
        self.admin("POST", &format!("/consoles/{console}/profile"), Some(&body))
    }

    fn import_admin(&self, profile: &str, source: &str, id: &str, replace: bool) -> Response {
        let body = json!({"source": source, "id": id, "replace": replace}).to_string();
        self.admin(
            "POST",
            &format!("/profiles/{profile}/import-saves"),
            Some(&body),
        )
    }

    fn import_cli(&self, profile: &str, source: &str, id: &str, replace: bool) -> Output {
        let mut args = vec!["profile", "import-saves", profile, source, id];
        if replace {
            args.push("--replace");
        }
        self.cli(&args)
    }
}

impl Drop for SavesDaemon {
    fn drop(&mut self) {
        self.kill_daemon();
    }
}

fn wait_until(label: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {label}");
}

fn wait_for_path(path: &Path) {
    wait_until(&format!("path {}", path.display()), || path.exists());
}

fn raw_http(
    socket: &Path,
    method: &str,
    target: &str,
    body: Option<&str>,
    timeout: Option<Duration>,
) -> std::io::Result<Response> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    let payload = body.unwrap_or("");
    let request = format!(
        "{method} {target} HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(request.as_bytes())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let (head, rest) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed HTTP"))?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad status line"))?;
    let chunked = head.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body = if chunked {
        decode_chunked(rest)?
    } else {
        rest.to_string()
    };
    Ok(Response { status, body })
}

fn decode_chunked(mut input: &str) -> std::io::Result<String> {
    let mut out = String::new();
    loop {
        let (size_line, rest) = input.split_once("\r\n").ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed chunked body")
        })?;
        let size = usize::from_str_radix(size_line.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid chunk size")
            })?;
        if size == 0 {
            break;
        }
        let chunk = rest.get(..size).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "truncated chunk")
        })?;
        out.push_str(chunk);
        input = rest
            .get(size..)
            .and_then(|rest| rest.strip_prefix("\r\n"))
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "bad chunk terminator")
            })?;
    }
    Ok(out)
}

fn assert_error(response: &Response, status: u16, code: &str) {
    assert_eq!(response.status, status, "body: {}", response.body);
    let value = response.json();
    assert_eq!(
        value.pointer("/error/code").and_then(Value::as_str),
        Some(code),
        "{}",
        response.body
    );
}

fn write_manifest(library: &Path, appid: u32, name: &str) {
    fs::write(
        library.join(format!("appmanifest_{appid}.acf")),
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\"{appid}\"\n\t\"name\"\t\"{name}\"\n\t\"installdir\"\t\"App{appid}\"\n\t\"buildid\"\t\"1\"\n\t\"SizeOnDisk\"\t\"1\"\n\t\"StateFlags\"\t\"4\"\n}}\n"
        ),
    )
    .unwrap();
}

fn write_file(path: &Path, bytes: &[u8], mode: u32) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn c_path(path: &Path) -> CString {
    CString::new(path.as_os_str().as_bytes()).expect("path NUL")
}

fn set_mtime(path: &Path, secs: i64, nsec: i64) {
    let times = [
        libc::timespec {
            tv_sec: secs,
            tv_nsec: nsec,
        },
        libc::timespec {
            tv_sec: secs,
            tv_nsec: nsec,
        },
    ];
    let rc = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c_path(path).as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    assert_eq!(
        rc,
        0,
        "utimensat {}: {}",
        path.display(),
        std::io::Error::last_os_error()
    );
}

fn make_fifo(path: &Path) {
    let rc = unsafe { libc::mkfifo(c_path(path).as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo: {}", std::io::Error::last_os_error());
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SnapshotKind {
    Dir,
    File(Vec<u8>),
    Symlink(PathBuf),
    Special(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SnapshotEntry {
    kind: SnapshotKind,
    mode: u32,
    mtime: (i64, i64),
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, SnapshotEntry> {
    fn walk(base: &Path, path: &Path, out: &mut BTreeMap<String, SnapshotEntry>) {
        let meta = fs::symlink_metadata(path).unwrap();
        let rel = path
            .strip_prefix(base)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let mode = meta.mode() & 0o7777;
        let mtime = (meta.mtime(), meta.mtime_nsec());
        let kind = if meta.file_type().is_symlink() {
            SnapshotKind::Symlink(fs::read_link(path).unwrap())
        } else if meta.is_dir() {
            SnapshotKind::Dir
        } else if meta.is_file() {
            SnapshotKind::File(fs::read(path).unwrap())
        } else {
            SnapshotKind::Special(meta.mode() & libc::S_IFMT)
        };
        out.insert(
            rel,
            SnapshotEntry {
                kind: kind.clone(),
                mode,
                mtime,
            },
        );
        if matches!(kind, SnapshotKind::Dir) {
            let mut names: Vec<_> = fs::read_dir(path)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            names.sort();
            for name in names {
                walk(base, &path.join(name), out);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn build_source_prefix(library: &Path, appid: &str, outside: &Path) {
    let prefix = library.join("compatdata").join(appid);
    let pfx = prefix.join("pfx");
    let save = pfx.join("drive_c/users/steamuser/Saved Games/Fake/save.dat");
    write_file(&save, b"desktop save data\n", 0o640);
    set_mtime(&save, 1_700_000_001, 123_456_789);
    let config = pfx.join("drive_c/users/steamuser/config.dat");
    write_file(&config, b"config bytes", 0o600);
    set_mtime(&config, 1_700_000_002, 987_654_321);
    let dir = pfx.join("drive_c/users/steamuser/Saved Games/Fake");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).unwrap();
    set_mtime(&dir, 1_700_000_003, 111_222_333);
    let link_dir = pfx.join("dosdevices");
    fs::create_dir_all(&link_dir).unwrap();
    std::os::unix::fs::symlink("/", link_dir.join("z:")).unwrap();
    std::os::unix::fs::symlink("../drive_c", link_dir.join("c:")).unwrap();
    std::os::unix::fs::symlink(outside, link_dir.join("outside")).unwrap();
    set_mtime(&link_dir.join("z:"), 1_700_000_004, 444_555_666);
    make_fifo(&pfx.join("pipe.fifo"));
    let _listener = UnixListener::bind(pfx.join("socket.sock")).unwrap();
    let shader = library.join("shadercache").join(appid);
    write_file(&shader.join("cache.bin"), b"pc shader cache", 0o644);
}

fn cli_stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn cli_stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn temp_siblings(dir: &Path, appid: &str) -> Vec<String> {
    match fs::read_dir(dir) {
        Ok(entries) => entries
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&format!(".oc-import-{appid}-")))
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn hidden_temp_siblings(profile_dir: &Path) -> Vec<String> {
    let root = profile_dir.join(".oc-prefix-tmp");
    match fs::read_dir(root) {
        Ok(entries) => entries
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".oc-import-"))
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn backup_siblings(dir: &Path, appid: &str) -> Vec<String> {
    match fs::read_dir(dir) {
        Ok(entries) => entries
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&format!("{appid}.old-")))
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn find_file_with_content(dir: &Path, name: &str, content: &[u8]) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let candidate = path.join(name);
        if fs::read(&candidate)
            .map(|bytes| bytes == content)
            .unwrap_or(false)
        {
            return Some(path);
        }
    }
    None
}

fn rewrite_marker_dev(marker: &Path, dev: u64) {
    let text = fs::read_to_string(marker).expect("read swap marker");
    let mut updated = String::new();
    let mut saw_dev = false;
    for line in text.lines() {
        if line.starts_with("dev=") {
            updated.push_str(&format!("dev={dev}\n"));
            saw_dev = true;
        } else {
            updated.push_str(line);
            updated.push('\n');
        }
    }
    assert!(saw_dev, "marker had no dev line: {text}");
    fs::write(marker, updated).expect("rewrite marker dev");
}

fn copy_tree_test(from: &Path, to: &Path) {
    let meta = fs::symlink_metadata(from).unwrap();
    if meta.is_dir() {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            copy_tree_test(&entry.path(), &to.join(entry.file_name()));
        }
        fs::set_permissions(to, fs::Permissions::from_mode(meta.mode() & 0o7777)).unwrap();
    } else if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from).unwrap(), to).unwrap();
    } else {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::copy(from, to).unwrap();
        fs::set_permissions(to, fs::Permissions::from_mode(meta.mode() & 0o7777)).unwrap();
    }
}

#[test]
fn prepare_host_layout_creates_private_prefix_dirs_without_symlinks() {
    let daemon = SavesDaemon::new();
    daemon.start_console(1);
    let profile_dir = daemon.profile_dir("a");
    for name in ["home", "lib-upper", "lib-work"] {
        let path = profile_dir.join(name);
        let meta = fs::symlink_metadata(&path).unwrap_or_else(|err| {
            panic!("missing {}: {err}", path.display());
        });
        assert!(meta.is_dir(), "{} not dir", path.display());
        assert!(!meta.file_type().is_symlink());
        assert_eq!(
            meta.permissions().mode() & 0o777,
            0o700,
            "{}",
            path.display()
        );
        assert_eq!(meta.uid(), unsafe { libc::geteuid() }, "{}", path.display());
        assert_eq!(meta.gid(), unsafe { libc::getegid() }, "{}", path.display());
    }
    for name in ["compatdata", "shadercache"] {
        let path = profile_dir.join(name);
        assert!(
            matches!(
                fs::symlink_metadata(&path),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound
            ),
            "unused old {} must not be created",
            path.display()
        );
    }
}

#[test]
fn import_saves_copies_prefix_preserving_files_symlinks_modes_and_mtimes() {
    let daemon = SavesDaemon::new();
    let outside = daemon.world.temp.path().join("outside-secret");
    write_file(&outside, b"never copy or follow this\n", 0o600);
    build_source_prefix(&daemon.library, "100", &outside);
    let source = daemon.source_prefix("100");
    let pc_before = snapshot_tree(&daemon.library);
    let source_before = snapshot_tree(&source);

    let out = daemon.import_cli("a", "steam", "100", false);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
    let stdout = cli_stdout(&out);
    assert!(
        stdout.contains("importing saves for profile 'a' from steam:100"),
        "{stdout}"
    );
    assert!(
        stdout.contains("imported steam:100 into profile 'a'"),
        "{stdout}"
    );
    let stderr = cli_stderr(&out);
    assert!(stderr.contains("skipped fifo 'pfx/pipe.fifo'"), "{stderr}");
    assert!(
        stderr.contains("skipped socket 'pfx/socket.sock'"),
        "{stderr}"
    );

    assert_eq!(
        snapshot_tree(&daemon.library),
        pc_before,
        "PC library changed"
    );
    assert_eq!(snapshot_tree(&source), source_before, "PC prefix changed");
    assert_eq!(fs::read(&outside).unwrap(), b"never copy or follow this\n");

    let dest = daemon.dest_prefix("a", "100");
    let dest_snapshot = snapshot_tree(&dest);
    let mut expected: BTreeMap<String, SnapshotEntry> = source_before
        .into_iter()
        .filter(|(_, entry)| !matches!(entry.kind, SnapshotKind::Special(_)))
        .collect();
    for skipped in ["pfx/pipe.fifo", "pfx/socket.sock"] {
        expected.remove(skipped);
    }
    assert_eq!(dest_snapshot, expected, "imported tree differs");
    assert!(fs::symlink_metadata(dest.join("pfx/dosdevices/z:"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read_link(dest.join("pfx/dosdevices/outside")).unwrap(),
        outside
    );
    assert!(!dest.join("pfx/pipe.fifo").exists());
    assert!(!dest.join("pfx/socket.sock").exists());
    assert!(temp_siblings(&daemon.dest_compatdata("a"), "100").is_empty());
}

#[test]
fn import_saves_refuses_bad_input_missing_pc_data_and_existing_profile_data() {
    let daemon = SavesDaemon::new();
    let body = |source: &str, id: &str| json!({"source": source, "id": id}).to_string();

    let response = daemon.admin(
        "POST",
        "/profiles/missing/import-saves",
        Some(&body("steam", "100")),
    );
    assert_error(&response, 404, "profile_not_found");
    let response = daemon.admin(
        "POST",
        "/profiles/a/import-saves",
        Some(&body("xbox", "100")),
    );
    assert_error(&response, 400, "invalid_game_source");
    let response = daemon.admin(
        "POST",
        "/profiles/a/import-saves",
        Some(&body("steam", "../100")),
    );
    assert_error(&response, 400, "invalid_game_id");
    let response = daemon.admin(
        "POST",
        "/profiles/a/import-saves",
        Some(&body("steam", "abc")),
    );
    assert_error(&response, 400, "invalid_game_id");
    let response = daemon.admin(
        "POST",
        "/profiles/a/import-saves",
        Some(&body("steam", "200")),
    );
    assert_error(&response, 404, "saves_not_found");
    assert!(!daemon.dest_prefix("a", "200").exists());

    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let first = daemon.import_admin("a", "steam", "100", false);
    assert_eq!(first.status, 200, "{}", first.body);
    let before = snapshot_tree(&daemon.dest_prefix("a", "100"));
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 409, "saves_already_present");
    assert_eq!(snapshot_tree(&daemon.dest_prefix("a", "100")), before);

    let out = daemon.import_cli("a", "steam", "100", false);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        cli_stderr(&out).contains("already has data"),
        "{}",
        cli_stderr(&out)
    );
    assert!(temp_siblings(&daemon.dest_compatdata("a"), "100").is_empty());
}

#[test]
fn import_saves_replace_moves_old_data_aside_and_never_deletes_it() {
    let daemon = SavesDaemon::new();
    let appid = "100";
    daemon.write_marker("a");
    let old_dir = daemon.dest_prefix("a", appid);
    write_file(&old_dir.join("pfx/old-save.dat"), b"old save kept\n", 0o640);
    set_mtime(&old_dir.join("pfx/old-save.dat"), 1_600_000_000, 42);
    let old_snapshot = snapshot_tree(&old_dir);
    build_source_prefix(
        &daemon.library,
        appid,
        &daemon.world.temp.path().join("outside"),
    );
    let source_before = snapshot_tree(&daemon.source_prefix(appid));

    let out = daemon.import_cli("a", "steam", appid, true);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
    let stdout = cli_stdout(&out);
    assert!(
        stdout.contains("previous data moved aside to 100.old-"),
        "{stdout}"
    );
    assert_eq!(snapshot_tree(&daemon.source_prefix(appid)), source_before);
    assert!(daemon.dest_prefix("a", appid).join("pfx/drive_c").is_dir());

    let compat = daemon.dest_compatdata("a");
    let backups: Vec<String> = fs::read_dir(&compat)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("100.old-"))
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    let backup = compat.join(&backups[0]);
    assert_eq!(snapshot_tree(&backup), old_snapshot);
    assert_eq!(
        fs::read(backup.join("pfx/old-save.dat")).unwrap(),
        b"old save kept\n"
    );

    let old_new_data = daemon.dest_prefix("a", appid).join("pfx/marker");
    write_file(&old_new_data, b"second old state\n", 0o644);
    let second_snapshot = snapshot_tree(&daemon.dest_prefix("a", appid));
    let replacement = daemon.world.temp.path().join("replacement");
    write_file(&replacement.join("pfx/new-save.dat"), b"newest\n", 0o600);
    fs::remove_dir_all(daemon.source_prefix(appid)).unwrap();
    fs::create_dir_all(daemon.source_prefix(appid).parent().unwrap()).unwrap();
    copy_tree_test(&replacement, &daemon.source_prefix(appid));
    let out = daemon.import_cli("a", "steam", appid, true);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
    let backups: Vec<String> = fs::read_dir(&compat)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("100.old-"))
        .collect();
    assert_eq!(backups.len(), 2, "{backups:?}");
    assert!(backups
        .iter()
        .any(|name| snapshot_tree(&compat.join(name)) == second_snapshot));
    assert!(backups
        .iter()
        .any(|name| snapshot_tree(&compat.join(name)) == old_snapshot));
    assert_eq!(
        fs::read(daemon.dest_prefix("a", appid).join("pfx/new-save.dat")).unwrap(),
        b"newest\n"
    );
}

#[test]
fn import_saves_refuses_while_profile_in_use_or_reserved_and_reserves_during_copy() {
    let mut daemon = SavesDaemon::new();
    daemon.start_console(1);
    daemon.start_console(2);
    let picked = daemon.pick_admin(1, "a");
    assert_eq!(picked.status, 200, "{}", picked.body);
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_eq!(response.status, 409, "{}", response.body);
    assert!(!daemon.dest_prefix("a", "100").exists());
    let released = daemon.admin("DELETE", "/consoles/1/profile", None);
    assert_eq!(released.status, 200, "{}", released.body);

    daemon.fake.set("oc-profile.pick.gate", "1");
    let socket = daemon.world.admin_socket();
    let pick_thread = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/2/profile",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(10)),
        )
    });
    wait_for_path(&daemon.fake.control.join("oc-profile.pick.started"));
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_eq!(response.status, 409, "{}", response.body);
    daemon.fake.clear("oc-profile.pick.gate");
    let pick = pick_thread.join().unwrap().expect("pick");
    assert_eq!(pick.status, 200, "{}", pick.body);
    daemon.admin("DELETE", "/consoles/2/profile", None);

    daemon.fake.set("ps.out", "1\n2\n");
    daemon.kill_daemon();
    let pause = daemon.world.temp.path().join("reserve.pause");
    let release = pause.with_extension("release");
    let pause_text = pause.to_string_lossy().into_owned();
    daemon.start(&[("OCD_TEST_IMPORT_PAUSE_MARKER", &pause_text)]);
    let admin_socket = daemon.world.admin_socket();
    let import_thread = std::thread::spawn(move || {
        raw_http(
            &admin_socket,
            "POST",
            "/profiles/a/import-saves",
            Some(r#"{"source":"steam","id":"100"}"#),
            Some(Duration::from_secs(20)),
        )
    });
    wait_for_path(&pause);

    let status = daemon.admin("GET", "/status", None);
    assert_eq!(status.status, 200, "{}", status.body);
    let profiles = daemon.admin("GET", "/profiles", None).json();
    let profile_a = profiles["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == "a")
        .unwrap();
    assert_eq!(profile_a["state"], "in_use", "{profiles}");
    assert_eq!(profile_a["message"], "importing saves", "{profiles}");
    let slot_profiles = daemon.slot(1, "GET", "/profiles", None);
    assert_eq!(slot_profiles.status, 200, "{}", slot_profiles.body);
    let slot_value = slot_profiles.json();
    let slot_a = slot_value["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == "a")
        .unwrap();
    assert_eq!(slot_a["state"], "in_use", "{slot_value}");
    assert_eq!(slot_a["message"], "importing saves", "{slot_value}");
    assert!(!slot_profiles
        .body
        .contains(&daemon.world.home.display().to_string()));
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_eq!(response.status, 409, "{}", response.body);
    let pick = daemon.pick_admin(2, "a");
    assert_eq!(pick.status, 409, "{}", pick.body);
    let original_config = fs::read_to_string(daemon.world.config_path()).unwrap();
    let changed_config = original_config.replace("Profile A", "Renamed A");
    fs::write(daemon.world.config_path(), &changed_config).unwrap();
    let reload = daemon.admin("POST", "/config/reload", None);
    assert_error(&reload, 409, "config_in_use");
    fs::write(daemon.world.config_path(), &original_config).unwrap();
    let reload = daemon.admin("POST", "/config/reload", None);
    assert_eq!(reload.status, 200, "{}", reload.body);
    assert!(!daemon.dest_prefix("a", "100").join("pfx").exists());

    fs::write(&release, b"go\n").unwrap();
    let completed = import_thread.join().unwrap().expect("import response");
    assert_eq!(completed.status, 200, "{}", completed.body);
    wait_until("import reservation released", || {
        let profiles = daemon.admin("GET", "/profiles", None).json();
        profiles["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "a" && entry["state"] == "free")
    });
    let pick = daemon.pick_admin(2, "a");
    assert_eq!(pick.status, 200, "{}", pick.body);
}

#[test]
fn disconnected_import_client_does_not_cancel_copy() {
    let mut daemon = SavesDaemon::new();
    let pause = daemon.world.temp.path().join("disconnect.pause");
    let release = pause.with_extension("release");
    let pause_text = pause.to_string_lossy().into_owned();
    daemon.kill_daemon();
    daemon.start(&[("OCD_TEST_IMPORT_PAUSE_MARKER", &pause_text)]);
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );

    let mut stream = UnixStream::connect(daemon.world.admin_socket()).unwrap();
    let body = r#"{"source":"steam","id":"100"}"#;
    let request = format!(
        "POST /profiles/a/import-saves HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(150)))
        .unwrap();
    wait_for_path(&pause);
    let mut byte = [0u8; 1];
    assert!(
        stream.read(&mut byte).is_err(),
        "request unexpectedly finished while paused"
    );
    drop(stream);

    fs::write(&release, b"go\n").unwrap();
    wait_until("copy finished after client disconnect", || {
        daemon.dest_prefix("a", "100").join("pfx").is_dir()
    });
    wait_until("reservation released after disconnect", || {
        let profiles = daemon.admin("GET", "/profiles", None).json();
        profiles["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "a" && entry["state"] == "free")
    });
    assert!(temp_siblings(&daemon.dest_compatdata("a"), "100").is_empty());
}

#[test]
fn cli_import_shows_working_before_completion() {
    let mut daemon = SavesDaemon::new();
    let pause = daemon.world.temp.path().join("cli.pause");
    let release = pause.with_extension("release");
    let pause_text = pause.to_string_lossy().into_owned();
    daemon.kill_daemon();
    daemon.start(&[("OCD_TEST_IMPORT_PAUSE_MARKER", &pause_text)]);
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );

    let mut cmd = daemon
        .world
        .ocd_command(&["profile", "import-saves", "a", "steam", "100"]);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = OwnedChild::new(cmd.spawn().expect("spawn CLI import"));
    let child_ref = child.0.as_mut().unwrap();
    let stdout = child_ref.stdout.take().unwrap();
    let mut stdout_reader = BufReader::new(stdout);
    let mut first_line = String::new();
    stdout_reader.read_line(&mut first_line).unwrap();
    assert!(
        first_line.contains("importing saves for profile 'a' from steam:100"),
        "first line: {first_line:?}"
    );
    wait_for_path(&pause);
    fs::write(&release, b"go\n").unwrap();
    let mut rest = String::new();
    stdout_reader.read_to_string(&mut rest).unwrap();
    let status = child.0.as_mut().unwrap().wait().unwrap();
    assert!(status.success(), "rest: {rest}");
    assert!(
        rest.contains("imported steam:100 into profile 'a'"),
        "{rest}"
    );
    assert!(daemon.dest_prefix("a", "100").join("pfx").is_dir());
}

#[test]
fn import_saves_refuses_while_pc_prefix_is_running() {
    let daemon = SavesDaemon::new();
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let source = daemon.source_prefix("100");
    let mut cmd = daemon.world.command("sleep");
    cmd.arg("30")
        .env("STEAM_COMPAT_DATA_PATH", &source)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut sleeper = OwnedChild::new(cmd.spawn().expect("spawn fake PC game"));
    let pid = sleeper.0.as_ref().unwrap().id();
    wait_until("fake game process visible with prefix env", || {
        fs::read(format!("/proc/{pid}/environ"))
            .map(|data| {
                data.split(|byte| *byte == 0).any(|entry| {
                    entry == format!("STEAM_COMPAT_DATA_PATH={}", source.display()).as_bytes()
                })
            })
            .unwrap_or(false)
    });
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 409, "game_running_on_pc");
    assert!(!daemon.dest_prefix("a", "100").exists());
    sleeper.kill_wait();

    let out = daemon.import_cli("a", "steam", "100", false);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
    assert!(daemon.dest_prefix("a", "100").join("pfx").is_dir());
}

#[test]
fn import_checks_space_first_and_cleans_interrupted_leftovers_on_next_import() {
    let mut daemon = SavesDaemon::new_with_env(&[("OCD_TEST_IMPORT_AVAILABLE_BYTES", "10")]);
    let appid = "100";
    build_source_prefix(
        &daemon.library,
        appid,
        &daemon.world.temp.path().join("outside"),
    );
    daemon.write_marker("a");
    let old = daemon.dest_prefix("a", appid);
    write_file(&old.join("pfx/old.dat"), b"old remains\n", 0o640);
    let old_snapshot = snapshot_tree(&old);
    let response = daemon.import_admin("a", "steam", appid, true);
    assert_error(&response, 507, "insufficient_space");
    assert_eq!(snapshot_tree(&old), old_snapshot);
    let compat = daemon.dest_compatdata("a");
    assert!(temp_siblings(&compat, appid).is_empty());
    assert!(!fs::read_dir(&compat).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("100.old-")));

    daemon.kill_daemon();
    daemon.start(&[("OCD_TEST_IMPORT_FAIL_AFTER_ENTRIES", "1")]);
    let response = daemon.import_admin("a", "steam", appid, true);
    assert_error(&response, 507, "insufficient_space");
    assert_eq!(snapshot_tree(&old), old_snapshot);
    assert!(!fs::read_dir(&compat).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("100.old-")));
    let leftover = temp_siblings(&compat, appid);
    assert!(
        leftover.is_empty(),
        "failed import must leave no partial copy: {leftover:?}"
    );
    daemon.kill_daemon();
    daemon.start(&[]);
    let response = daemon.import_admin("a", "steam", appid, true);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(temp_siblings(&compat, appid).is_empty());
    assert!(hidden_temp_siblings(&daemon.profile_dir("a")).is_empty());
    assert!(fs::read_dir(&compat).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("100.old-")));
    assert!(daemon.dest_prefix("a", appid).join("pfx").is_dir());

    let mut daemon = SavesDaemon::new();
    let appid = "200";
    build_source_prefix(
        &daemon.library,
        appid,
        &daemon.world.temp.path().join("outside"),
    );
    daemon.write_marker("a");
    let old = daemon.dest_prefix("a", appid);
    write_file(
        &old.join("pfx/old-prefix.dat"),
        b"old prefix intact\n",
        0o640,
    );
    let old_snapshot = snapshot_tree(&old);
    let pause = daemon.world.temp.path().join("after-copy.pause");
    let pause_text = pause.to_string_lossy().into_owned();
    daemon.kill_daemon();
    daemon.start(&[
        ("OCD_TEST_IMPORT_PAUSE_MARKER", &pause_text),
        ("OCD_TEST_IMPORT_PAUSE_STAGE", "after-copy"),
    ]);
    let socket = daemon.world.admin_socket();
    let import_thread = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/profiles/a/import-saves",
            Some(r#"{"source":"steam","id":"200","replace":true}"#),
            Some(Duration::from_secs(10)),
        )
    });
    wait_for_path(&pause);
    assert_eq!(snapshot_tree(&old), old_snapshot);
    let compat = daemon.dest_compatdata("a");
    assert!(
        temp_siblings(&compat, appid).is_empty(),
        "temp copy must stay hidden from the slot view"
    );
    assert_eq!(hidden_temp_siblings(&daemon.profile_dir("a")).len(), 1);
    daemon.kill_daemon();
    let _ = import_thread.join();
    fs::remove_file(&pause).unwrap();
    let _ = fs::remove_file(pause.with_extension("release"));
    daemon.start(&[]);
    assert_eq!(snapshot_tree(&old), old_snapshot);
    let response = daemon.import_admin("a", "steam", appid, true);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(temp_siblings(&compat, appid).is_empty());
    assert!(hidden_temp_siblings(&daemon.profile_dir("a")).is_empty());
    assert!(fs::symlink_metadata(&old).unwrap().is_dir());
}

#[test]
fn symlink_tricks_in_source_and_destination_are_not_followed() {
    let daemon = SavesDaemon::new();
    let outside = daemon.world.temp.path().join("outside-dir");
    write_file(&outside.join("secret.dat"), b"secret\n", 0o600);
    fs::create_dir_all(daemon.library.join("compatdata")).unwrap();
    std::os::unix::fs::symlink(&outside, daemon.source_prefix("200")).unwrap();
    let response = daemon.import_admin("a", "steam", "200", false);
    assert!(response.status >= 400, "{}", response.body);
    assert!(!daemon.dest_prefix("a", "200").exists());
    assert_eq!(fs::read(outside.join("secret.dat")).unwrap(), b"secret\n");

    let outside_compat = daemon.world.temp.path().join("outside-compatdata");
    fs::create_dir_all(&outside_compat).unwrap();
    let profile_dir = daemon.profile_dir("a");
    daemon.write_marker("a");
    fs::create_dir_all(profile_dir.join("lib-upper")).unwrap();
    std::os::unix::fs::symlink(&outside_compat, profile_dir.join("lib-upper/compatdata")).unwrap();
    build_source_prefix(
        &daemon.library,
        "300",
        &daemon.world.temp.path().join("outside-other"),
    );
    let response = daemon.import_admin("a", "steam", "300", false);
    assert_error(&response, 409, "invalid_saves_path");
    assert!(fs::read_dir(&outside_compat).unwrap().next().is_none());
    fs::remove_file(profile_dir.join("lib-upper/compatdata")).unwrap();

    let compat = daemon.dest_compatdata("a");
    fs::create_dir_all(&compat).unwrap();
    let outside_prefix = daemon.world.temp.path().join("outside-prefix");
    write_file(&outside_prefix.join("keep.dat"), b"keep outside\n", 0o600);
    std::os::unix::fs::symlink(&outside_prefix, compat.join("300")).unwrap();
    let response = daemon.import_admin("a", "steam", "300", false);
    assert_error(&response, 409, "saves_already_present");
    assert_eq!(
        fs::read(outside_prefix.join("keep.dat")).unwrap(),
        b"keep outside\n"
    );
    let response = daemon.import_admin("a", "steam", "300", true);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(fs::symlink_metadata(compat.join("300")).unwrap().is_dir());
    let backups: Vec<String> = fs::read_dir(&compat)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("300.old-"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert!(fs::symlink_metadata(compat.join(&backups[0]))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read(outside_prefix.join("keep.dat")).unwrap(),
        b"keep outside\n"
    );

    let outside_temp = daemon.world.temp.path().join("outside-temp");
    fs::create_dir_all(&outside_temp).unwrap();
    write_file(
        &outside_temp.join("keep.dat"),
        b"keep temp outside\n",
        0o600,
    );
    let stale = compat.join(".oc-import-200-dead");
    std::os::unix::fs::symlink(&outside_temp, &stale).unwrap();
    fs::remove_file(daemon.source_prefix("200")).unwrap();
    build_source_prefix(
        &daemon.library,
        "200",
        &daemon.world.temp.path().join("outside-other"),
    );
    let out = daemon.import_cli("a", "steam", "200", false);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
    assert!(fs::symlink_metadata(&stale).is_err());
    assert_eq!(
        fs::read(outside_temp.join("keep.dat")).unwrap(),
        b"keep temp outside\n"
    );
}

#[test]
fn profile_saves_lists_profile_data_and_pc_availability_and_is_admin_only() {
    let daemon = SavesDaemon::new();
    daemon.start_console(1);
    daemon.write_marker("a");
    let compat = daemon.dest_compatdata("a");
    write_file(&compat.join("100/pfx/save.dat"), b"1234567890", 0o640);
    write_file(&compat.join("999/pfx/other.dat"), b"abc", 0o600);
    let outside = daemon.world.temp.path().join("outside-large");
    write_file(&outside, &vec![b'x'; 4096], 0o600);
    std::os::unix::fs::symlink(&outside, compat.join("100/pfx/link")).unwrap();
    write_file(
        &daemon.source_prefix("100").join("pfx/pc-save.dat"),
        b"pc data",
        0o640,
    );
    write_file(
        &daemon.source_prefix("200").join("pfx/pc2.dat"),
        b"pc two",
        0o640,
    );
    let pc_snapshot = snapshot_tree(&daemon.library);

    let response = daemon.admin("GET", "/profiles/a/saves", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let value = response.json();
    assert_eq!(value["profile"], "a");
    let games = value["games"].as_array().unwrap();
    let find = |id: &str| games.iter().find(|game| game["id"] == id).unwrap();
    assert_eq!(find("100")["name"], "Game One");
    assert_eq!(find("100")["source"], "steam");
    assert_eq!(find("100")["in_profile"], true);
    assert_eq!(find("100")["size"], 10);
    assert_eq!(find("100")["pc_has_data"], true);
    assert_eq!(find("200")["name"], "Game Two");
    assert_eq!(find("200")["in_profile"], false);
    assert_eq!(find("200")["size"], 0);
    assert_eq!(find("200")["pc_has_data"], true);
    assert_eq!(find("300")["in_profile"], false);
    assert_eq!(find("300")["pc_has_data"], false);
    assert_eq!(find("999")["in_profile"], true);
    assert_eq!(find("999")["size"], 3);
    assert_eq!(find("999")["pc_has_data"], false);

    let out = daemon.cli(&["profile", "saves", "a"]);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
    let stdout = cli_stdout(&out);
    assert!(
        stdout.contains("Game One\tsteam\t100\t10\tyes"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Game Two\tsteam\t200\t0\tyes"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Game Three\tsteam\t300\t0\tno"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("\tsteam\t999\t3\tno"), "stdout: {stdout}");
    assert_eq!(snapshot_tree(&daemon.library), pc_snapshot);

    let body = r#"{"source":"steam","id":"100","replace":true}"#;
    assert_error(
        &daemon.slot(1, "POST", "/profiles/a/import-saves", Some(body)),
        404,
        "not_found",
    );
    assert_error(
        &daemon.slot(1, "GET", "/profiles/a/saves", None),
        404,
        "not_found",
    );

    let mut daemon = daemon;
    daemon.kill_daemon();
    let out = daemon.cli(&["profile", "saves", "a"]);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
    assert!(cli_stdout(&out).contains("Game One\tsteam\t100\t10\tyes"));
    let out = daemon.cli(&["profile", "import-saves", "a", "steam", "100"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        cli_stderr(&out).contains("no daemon"),
        "{}",
        cli_stderr(&out)
    );
}

#[test]
fn interrupted_copy_midway_and_after_exchange_preserve_old_data_and_clean_up() {
    // Kill during the copy: partial temp remains, old prefix untouched; the
    // next import cleans the leftover and succeeds.
    let mut daemon = SavesDaemon::new();
    let appid = "100";
    build_source_prefix(
        &daemon.library,
        appid,
        &daemon.world.temp.path().join("outside"),
    );
    daemon.write_marker("a");
    let old = daemon.dest_prefix("a", appid);
    write_file(&old.join("pfx/old.dat"), b"old midcopy\n", 0o640);
    let old_snapshot = snapshot_tree(&old);
    let pause = daemon.world.temp.path().join("midcopy.pause");
    let pause_text = pause.to_string_lossy().into_owned();
    daemon.kill_daemon();
    daemon.start(&[("OCD_TEST_IMPORT_PAUSE_MARKER", &pause_text)]);
    let socket = daemon.world.admin_socket();
    let import_thread = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/profiles/a/import-saves",
            Some(r#"{"source":"steam","id":"100","replace":true}"#),
            Some(Duration::from_secs(10)),
        )
    });
    wait_for_path(&pause);
    assert_eq!(snapshot_tree(&old), old_snapshot);
    let compat = daemon.dest_compatdata("a");
    assert!(
        temp_siblings(&compat, appid).is_empty(),
        "temp copy must stay hidden from the slot view"
    );
    assert_eq!(hidden_temp_siblings(&daemon.profile_dir("a")).len(), 1);
    daemon.kill_daemon();
    let _ = import_thread.join();
    fs::remove_file(&pause).unwrap();
    let _ = fs::remove_file(pause.with_extension("release"));
    daemon.start(&[]);
    let response = daemon.import_admin("a", "steam", appid, true);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(temp_siblings(&compat, appid).is_empty());
    assert!(hidden_temp_siblings(&daemon.profile_dir("a")).is_empty());
    assert!(fs::read_dir(&compat).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("100.old-")));

    // Kill after RENAME_EXCHANGE but before the old prefix is moved to its
    // backup name: final already has the complete new prefix, the old prefix
    // is at the temp name, and the marker lets the next import move it aside.
    let mut daemon = SavesDaemon::new();
    let appid = "200";
    build_source_prefix(
        &daemon.library,
        appid,
        &daemon.world.temp.path().join("outside"),
    );
    daemon.write_marker("a");
    let old = daemon.dest_prefix("a", appid);
    write_file(&old.join("pfx/old-exchange.dat"), b"old exchange\n", 0o640);
    let old_snapshot = snapshot_tree(&old);
    let pause = daemon.world.temp.path().join("exchange.pause");
    let pause_text = pause.to_string_lossy().into_owned();
    daemon.kill_daemon();
    daemon.start(&[
        ("OCD_TEST_IMPORT_PAUSE_MARKER", &pause_text),
        ("OCD_TEST_IMPORT_PAUSE_STAGE", "after-exchange"),
    ]);
    let socket = daemon.world.admin_socket();
    let import_thread = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/profiles/a/import-saves",
            Some(r#"{"source":"steam","id":"200","replace":true}"#),
            Some(Duration::from_secs(10)),
        )
    });
    wait_for_path(&pause);
    let compat = daemon.dest_compatdata("a");
    assert!(daemon.dest_prefix("a", appid).join("pfx/drive_c").is_dir());
    assert_eq!(temp_siblings(&compat, appid).len(), 1);
    assert!(compat.join(".oc-import-200.swap").is_file());
    daemon.kill_daemon();
    let _ = import_thread.join();
    fs::remove_file(&pause).unwrap();
    let _ = fs::remove_file(pause.with_extension("release"));
    daemon.start(&[]);
    // Next import runs recovery even when it then refuses because final exists.
    let response = daemon.import_admin("a", "steam", appid, false);
    assert_error(&response, 409, "saves_already_present");
    assert!(temp_siblings(&compat, appid).is_empty());
    assert!(!compat.join(".oc-import-200.swap").exists());
    let backups: Vec<String> = fs::read_dir(&compat)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("200.old-"))
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(snapshot_tree(&compat.join(&backups[0])), old_snapshot);
    assert!(daemon.dest_prefix("a", appid).join("pfx/drive_c").is_dir());
}

#[test]
fn import_creates_image_marker_and_writes_lib_upper_compatdata_not_old_dirs() {
    let daemon = SavesDaemon::new();
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let out = daemon.import_cli("a", "steam", "100", false);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
    let profile = daemon.profile_dir("a");
    let marker = daemon.marker_path("a");
    let meta = fs::symlink_metadata(&marker).expect("marker");
    assert!(meta.is_file() && !meta.file_type().is_symlink());
    assert_eq!(meta.len(), 0);
    assert_eq!(meta.permissions().mode() & 0o7777, 0o600);
    assert_eq!(meta.uid(), unsafe { libc::geteuid() });
    assert_eq!(meta.gid(), unsafe { libc::getegid() });
    let compat = daemon.dest_compatdata("a");
    let cmeta = fs::symlink_metadata(&compat).expect("compatdata");
    assert!(cmeta.is_dir() && !cmeta.file_type().is_symlink());
    assert_eq!(cmeta.permissions().mode() & 0o777, 0o700);
    assert_eq!(cmeta.uid(), unsafe { libc::geteuid() });
    assert_eq!(cmeta.gid(), unsafe { libc::getegid() });
    assert!(daemon.dest_prefix("a", "100").join("pfx/drive_c").is_dir());
    for name in ["compatdata", "shadercache"] {
        assert!(
            matches!(
                fs::symlink_metadata(profile.join(name)),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound
            ),
            "unused old {} must not be created",
            name
        );
    }

    let listing_b = daemon.admin("GET", "/profiles/b/saves", None);
    assert_eq!(listing_b.status, 200, "{}", listing_b.body);
    let value = listing_b.json();
    let game_100 = value["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == "100")
        .unwrap();
    assert_eq!(game_100["in_profile"], false);
    assert_eq!(game_100["size"], 0);
    assert!(!daemon.dest_prefix("b", "100").exists());
    assert!(!daemon.marker_path("b").exists());
}

#[test]
fn import_accepts_empty_lib_upper_and_regular_marker_and_saves_is_read_only() {
    let daemon = SavesDaemon::new();
    daemon.start_console(1);
    let upper_a = daemon.profile_dir("a").join("lib-upper");
    assert!(upper_a.is_dir());
    assert!(fs::read_dir(&upper_a).unwrap().next().is_none());
    assert!(!daemon.marker_path("a").exists());
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_eq!(response.status, 200, "{}", response.body);
    let marker = daemon.marker_path("a");
    let meta = fs::symlink_metadata(&marker).unwrap();
    assert!(meta.is_file() && !meta.file_type().is_symlink());
    assert_eq!(meta.len(), 0);
    assert_eq!(meta.permissions().mode() & 0o7777, 0o600);

    let upper_b = daemon.profile_dir("b").join("lib-upper");
    let response = daemon.admin("GET", "/profiles/b/saves", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(!daemon.marker_path("b").exists());
    assert!(fs::read_dir(&upper_b).unwrap().next().is_none());
    let out = daemon.cli(&["profile", "saves", "b"]);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
    assert!(!daemon.marker_path("b").exists());
    assert!(fs::read_dir(&upper_b).unwrap().next().is_none());

    daemon.write_marker("b");
    let keep = upper_b.join("marker-keep");
    write_file(&keep, b"keep\n", 0o600);
    let response = daemon.import_admin("b", "steam", "100", false);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(daemon.marker_path("b").is_file());
    assert_eq!(fs::read(&keep).unwrap(), b"keep\n");
}

#[test]
fn legacy_layer_without_marker_is_refused_by_import_and_saves() {
    let daemon = SavesDaemon::new();
    let profile = daemon.profile_dir("a");
    write_file(
        &profile.join("lib-upper/compatdata/100/pfx/legacy.dat"),
        b"legacy data\n",
        0o600,
    );
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let before = snapshot_tree(&profile);
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 409, "legacy_profile_layer");
    let body = response.body.to_lowercase();
    assert!(
        body.contains("legacy") && body.contains(".steamapps-v2"),
        "{}",
        response.body
    );
    assert!(!daemon.marker_path("a").exists());
    assert_eq!(snapshot_tree(&profile), before);

    let out = daemon.import_cli("a", "steam", "100", false);
    assert_eq!(out.status.code(), Some(1));
    let err = cli_stderr(&out).to_lowercase();
    assert!(
        err.contains("legacy") && err.contains(".steamapps-v2"),
        "{err}"
    );
    assert!(!daemon.marker_path("a").exists());
    assert_eq!(snapshot_tree(&profile), before);

    let response = daemon.admin("GET", "/profiles/a/saves", None);
    assert_error(&response, 409, "legacy_profile_layer");
    assert!(!daemon.marker_path("a").exists());
    let out = daemon.cli(&["profile", "saves", "a"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        cli_stderr(&out).to_lowercase().contains("legacy"),
        "{}",
        cli_stderr(&out)
    );
    assert!(!daemon.marker_path("a").exists());
    assert_eq!(snapshot_tree(&profile), before);

    let daemon = SavesDaemon::new();
    let profile = daemon.profile_dir("a");
    write_file(&profile.join("lib-upper/some-old-file"), b"old\n", 0o600);
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let before = snapshot_tree(&profile);
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 409, "legacy_profile_layer");
    assert!(!daemon.marker_path("a").exists());
    assert_eq!(snapshot_tree(&profile), before);
}

#[test]
fn marker_symlink_or_non_regular_is_refused_without_following() {
    let daemon = SavesDaemon::new();
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let profile = daemon.profile_dir("a");
    fs::create_dir_all(&profile).unwrap();
    let target = daemon.world.temp.path().join("outside-marker-target");
    write_file(&target, b"untouched", 0o600);
    let marker = daemon.marker_path("a");
    std::os::unix::fs::symlink(&target, &marker).unwrap();
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 409, "invalid_saves_path");
    let body = response.body.to_lowercase();
    assert!(
        body.contains("marker") || body.contains(".steamapps-v2"),
        "{}",
        response.body
    );
    assert!(!daemon.dest_compatdata("a").exists());
    assert_eq!(fs::read(&target).unwrap(), b"untouched");
    assert!(fs::symlink_metadata(&marker)
        .unwrap()
        .file_type()
        .is_symlink());
    let response = daemon.admin("GET", "/profiles/a/saves", None);
    assert_error(&response, 409, "invalid_saves_path");
    assert!(!daemon.dest_compatdata("a").exists());

    fs::remove_file(&marker).unwrap();
    fs::create_dir(&marker).unwrap();
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 409, "invalid_saves_path");
    assert!(!daemon.dest_compatdata("a").exists());
    assert!(fs::symlink_metadata(&marker).unwrap().is_dir());
    let response = daemon.admin("GET", "/profiles/a/saves", None);
    assert_error(&response, 409, "invalid_saves_path");
    assert!(fs::symlink_metadata(&marker).unwrap().is_dir());

    fs::remove_dir(&marker).unwrap();
    let rc = unsafe { libc::mkfifo(c_path(&marker).as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo marker");
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 409, "invalid_saves_path");
    assert!(!daemon.dest_compatdata("a").exists());
    assert!(fs::symlink_metadata(&marker).unwrap().file_type().is_fifo());
}

#[test]
fn old_compatdata_and_shadercache_dirs_are_legacy_without_marker_and_ignored_with_marker() {
    // V4: the image refuses a fresh profile whose old <id>/compatdata or
    // <id>/shadercache has data while .steamapps-v2 is absent; ocd must not
    // create the marker and hide that data. With the marker present the old
    // directories are ignored and left untouched, as before.
    let daemon = SavesDaemon::new();
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let profile = daemon.profile_dir("a");
    write_file(
        &profile.join("compatdata/100/pfx/old.dat"),
        b"old layout\n",
        0o600,
    );
    let outside = daemon.world.temp.path().join("outside-old-shadercache");
    write_file(&outside.join("secret.dat"), b"outside\n", 0o600);
    std::os::unix::fs::symlink(&outside, profile.join("shadercache")).unwrap();
    let before = snapshot_tree(&profile);
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 409, "legacy_profile_layer");
    assert!(!daemon.marker_path("a").exists());
    assert_eq!(snapshot_tree(&profile), before);
    let response = daemon.admin("GET", "/profiles/a/saves", None);
    assert_error(&response, 409, "legacy_profile_layer");
    assert!(!daemon.marker_path("a").exists());
    assert_eq!(snapshot_tree(&profile), before);

    daemon.write_marker("a");
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(
        fs::read(profile.join("compatdata/100/pfx/old.dat")).unwrap(),
        b"old layout\n"
    );
    assert_eq!(fs::read(outside.join("secret.dat")).unwrap(), b"outside\n");
    assert!(fs::symlink_metadata(profile.join("shadercache"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert!(daemon.marker_path("a").is_file());

    let response = daemon.admin("POST", "/consoles/1/start", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(
        fs::read(profile.join("compatdata/100/pfx/old.dat")).unwrap(),
        b"old layout\n"
    );
    assert_eq!(fs::read(outside.join("secret.dat")).unwrap(), b"outside\n");
    assert!(fs::symlink_metadata(profile.join("shadercache"))
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn dangling_old_compatdata_symlink_is_not_legacy() {
    let daemon = SavesDaemon::new();
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let profile = daemon.profile_dir("a");
    fs::create_dir_all(&profile).unwrap();
    let dangling = profile.join("compatdata");
    std::os::unix::fs::symlink(daemon.world.temp.path().join("missing-target"), &dangling).unwrap();
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(daemon.marker_path("a").is_file());
    assert!(fs::symlink_metadata(&dangling)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read_link(&dangling).unwrap(),
        daemon.world.temp.path().join("missing-target")
    );
}

#[test]
fn marker_is_created_before_any_data_is_copied_into_lib_upper() {
    let mut daemon = SavesDaemon::new();
    let pause = daemon.world.temp.path().join("marker-before-copy.pause");
    let release = pause.with_extension("release");
    let pause_text = pause.to_string_lossy().into_owned();
    daemon.kill_daemon();
    daemon.start(&[("OCD_TEST_IMPORT_PAUSE_MARKER", &pause_text)]);
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let socket = daemon.world.admin_socket();
    let import_thread = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/profiles/a/import-saves",
            Some(r#"{"source":"steam","id":"100"}"#),
            Some(Duration::from_secs(10)),
        )
    });
    wait_for_path(&pause);
    let marker = daemon.marker_path("a");
    let meta = fs::symlink_metadata(&marker).expect("marker before copy");
    assert!(meta.is_file() && !meta.file_type().is_symlink());
    assert_eq!(meta.len(), 0);
    assert_eq!(meta.permissions().mode() & 0o7777, 0o600);
    assert!(daemon.profile_dir("a").join("lib-upper").is_dir());
    fs::write(&release, b"go\n").unwrap();
    let response = import_thread.join().unwrap().expect("import");
    assert_eq!(response.status, 200, "{}", response.body);
}

#[test]
fn failed_import_into_fresh_profile_creates_no_marker_or_layer() {
    let daemon = SavesDaemon::new_with_env(&[("OCD_TEST_IMPORT_AVAILABLE_BYTES", "10")]);
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 507, "insufficient_space");
    assert!(!daemon.marker_path("a").exists());
    assert!(!daemon.profile_dir("a").exists());
}

#[test]
fn empty_old_dirs_are_not_legacy_but_data_in_either_is() {
    // Empty old directories match the image's `ls -A` rule: not legacy.
    let daemon = SavesDaemon::new();
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let profile_b = daemon.profile_dir("b");
    fs::create_dir_all(profile_b.join("compatdata")).unwrap();
    fs::create_dir_all(profile_b.join("shadercache")).unwrap();
    let response = daemon.import_admin("b", "steam", "100", false);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(daemon.marker_path("b").is_file());
    assert!(fs::read_dir(profile_b.join("compatdata"))
        .unwrap()
        .next()
        .is_none());
    assert!(fs::read_dir(profile_b.join("shadercache"))
        .unwrap()
        .next()
        .is_none());

    // Data in the old shadercache alone (no old compatdata) is legacy too.
    let daemon = SavesDaemon::new();
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let profile_a = daemon.profile_dir("a");
    write_file(
        &profile_a.join("shadercache/100/cache.bin"),
        b"old shader\n",
        0o600,
    );
    let before = snapshot_tree(&profile_a);
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 409, "legacy_profile_layer");
    assert!(!daemon.marker_path("a").exists());
    assert_eq!(snapshot_tree(&profile_a), before);
}

#[test]
fn torn_swap_marker_never_deletes_the_old_prefix() {
    let daemon = SavesDaemon::new();
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    daemon.write_marker("a");
    let compat = daemon.dest_compatdata("a");
    write_file(
        &compat.join(".oc-import-100-1-1-0/only-copy"),
        b"old save only copy\n",
        0o600,
    );
    write_file(&compat.join(".oc-import-100.swap"), b"", 0o600);
    let response = daemon.import_admin("a", "steam", "100", true);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(daemon.dest_prefix("a", "100").join("pfx").is_dir());
    assert!(!compat.join(".oc-import-100.swap").exists());
    assert!(temp_siblings(&compat, "100").is_empty());
    assert!(
        find_file_with_content(&compat, "only-copy", b"old save only copy\n").is_some(),
        "ambiguous sibling was deleted instead of preserved"
    );
}

#[test]
fn import_saves_detects_a_pc_game_using_an_alias_of_the_prefix() {
    let daemon = SavesDaemon::new();
    build_source_prefix(
        &daemon.library,
        "100",
        &daemon.world.temp.path().join("outside"),
    );
    let alias = daemon.world.temp.path().join("library-alias");
    std::os::unix::fs::symlink(&daemon.library, &alias).unwrap();
    let alias_prefix = alias.join("compatdata/100");
    let mut cmd = daemon.world.command("sleep");
    cmd.arg("30")
        .env("STEAM_COMPAT_DATA_PATH", &alias_prefix)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut sleeper = OwnedChild::new(cmd.spawn().expect("spawn alias sleeper"));
    let pid = sleeper.0.as_ref().unwrap().id();
    wait_until("alias sleeper visible", || {
        fs::read(format!("/proc/{pid}/environ"))
            .map(|data| {
                data.split(|byte| *byte == 0).any(|entry| {
                    entry == format!("STEAM_COMPAT_DATA_PATH={}", alias_prefix.display()).as_bytes()
                })
            })
            .unwrap_or(false)
    });
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 409, "game_running_on_pc");
    assert!(!daemon.dest_prefix("a", "100").exists());
    sleeper.kill_wait();

    let double_prefix = PathBuf::from(format!("{}//compatdata//100", daemon.library.display()));
    let mut cmd = daemon.world.command("sleep");
    cmd.arg("30")
        .env("STEAM_COMPAT_DATA_PATH", &double_prefix)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut sleeper = OwnedChild::new(cmd.spawn().expect("spawn double-slash sleeper"));
    let pid = sleeper.0.as_ref().unwrap().id();
    wait_until("double-slash sleeper visible", || {
        fs::read(format!("/proc/{pid}/environ"))
            .map(|data| {
                data.split(|byte| *byte == 0).any(|entry| {
                    entry
                        == format!("STEAM_COMPAT_DATA_PATH={}", double_prefix.display()).as_bytes()
                })
            })
            .unwrap_or(false)
    });
    let response = daemon.import_admin("a", "steam", "100", false);
    assert_error(&response, 409, "game_running_on_pc");
    assert!(!daemon.dest_prefix("a", "100").exists());
    sleeper.kill_wait();

    let out = daemon.import_cli("a", "steam", "100", false);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
    assert!(daemon.dest_prefix("a", "100").join("pfx").is_dir());
}

#[test]
fn import_rechecks_pc_prefix_use_before_swap() {
    let mut daemon = SavesDaemon::new();
    let appid = "100";
    build_source_prefix(
        &daemon.library,
        appid,
        &daemon.world.temp.path().join("outside"),
    );
    daemon.write_marker("a");
    let old = daemon.dest_prefix("a", appid);
    write_file(&old.join("pfx/old.dat"), b"old stays\n", 0o640);
    let old_snapshot = snapshot_tree(&old);
    let pause = daemon.world.temp.path().join("recheck.pause");
    let release = pause.with_extension("release");
    let pause_text = pause.to_string_lossy().into_owned();
    daemon.kill_daemon();
    daemon.start(&[
        ("OCD_TEST_IMPORT_PAUSE_MARKER", &pause_text),
        ("OCD_TEST_IMPORT_PAUSE_STAGE", "after-copy"),
    ]);
    let socket = daemon.world.admin_socket();
    let import_thread = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/profiles/a/import-saves",
            Some(r#"{"source":"steam","id":"100","replace":true}"#),
            Some(Duration::from_secs(10)),
        )
    });
    wait_for_path(&pause);
    let source = daemon.source_prefix(appid);
    let mut cmd = daemon.world.command("sleep");
    cmd.arg("30")
        .env("STEAM_COMPAT_DATA_PATH", &source)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut sleeper = OwnedChild::new(cmd.spawn().expect("spawn late sleeper"));
    let pid = sleeper.0.as_ref().unwrap().id();
    wait_until("late sleeper visible", || {
        fs::read(format!("/proc/{pid}/environ"))
            .map(|data| {
                data.split(|byte| *byte == 0).any(|entry| {
                    entry == format!("STEAM_COMPAT_DATA_PATH={}", source.display()).as_bytes()
                })
            })
            .unwrap_or(false)
    });
    fs::write(&release, b"go\n").unwrap();
    let response = import_thread.join().unwrap().expect("import response");
    assert_error(&response, 409, "game_running_on_pc");
    assert_eq!(snapshot_tree(&old), old_snapshot);
    let compat = daemon.dest_compatdata("a");
    assert!(!compat.join(".oc-import-100.swap").exists());
    assert!(temp_siblings(&compat, appid).is_empty());
    assert!(backup_siblings(&compat, appid).is_empty());
    sleeper.kill_wait();
}

#[test]
fn torn_markers_preserve_ambiguous_siblings_and_clean_proven_new_temps() {
    let daemon = SavesDaemon::new();
    daemon.write_marker("a");
    let mut next_appid = 500u32;
    for variant in ["missing", "empty", "truncated", "invalid", "symlink"] {
        for after_exchange in [false, true] {
            let appid = next_appid.to_string();
            next_appid += 1;
            build_source_prefix(
                &daemon.library,
                &appid,
                &daemon.world.temp.path().join("outside"),
            );
            let compat = daemon.dest_compatdata("a");
            fs::create_dir_all(&compat).unwrap();
            let final_prefix = daemon.dest_prefix("a", &appid);
            if after_exchange {
                write_file(&final_prefix.join("pfx/new.dat"), b"new state\n", 0o600);
            } else {
                write_file(&final_prefix.join("pfx/old.dat"), b"old state\n", 0o600);
            }
            let final_snapshot = snapshot_tree(&final_prefix);
            let sentinel = format!("sentinel-{variant}-{after_exchange}\n");
            write_file(
                &compat.join(format!(".oc-import-{appid}-ready-stale/only-copy")),
                sentinel.as_bytes(),
                0o600,
            );
            write_file(
                &compat.join(format!(".oc-import-{appid}-new-stale/partial")),
                b"partial\n",
                0o600,
            );
            let marker = compat.join(format!(".oc-import-{appid}.swap"));
            match variant {
                "missing" => {}
                "empty" => write_file(&marker, b"", 0o600),
                "truncated" => write_file(
                    &marker,
                    format!("temp=.oc-import-{appid}-ready-stale\nbackup={appid}.old-x\n")
                        .as_bytes(),
                    0o600,
                ),
                "invalid" => write_file(
                    &marker,
                    format!("temp=../escape\nbackup=../{appid}.old-x\ndev=1\nino=2\n").as_bytes(),
                    0o600,
                ),
                "symlink" => {
                    let target = daemon
                        .world
                        .temp
                        .path()
                        .join(format!("marker-target-{appid}"));
                    write_file(
                        &target,
                        format!(
                            "temp=.oc-import-{appid}-ready-stale\nbackup={appid}.old-x\ndev=1\nino=2\n"
                        )
                        .as_bytes(),
                        0o600,
                    );
                    std::os::unix::fs::symlink(&target, &marker).unwrap();
                }
                _ => unreachable!(),
            }
            let response = daemon.import_admin("a", "steam", &appid, false);
            assert_error(&response, 409, "saves_already_present");
            let label = format!("{variant} after_exchange={after_exchange}");
            assert_eq!(snapshot_tree(&final_prefix), final_snapshot, "{label}");
            assert!(!marker.exists(), "{label}");
            assert!(
                !compat
                    .join(format!(".oc-import-{appid}-new-stale"))
                    .exists(),
                "{label}"
            );
            assert!(temp_siblings(&compat, &appid).is_empty(), "{label}");
            assert!(
                find_file_with_content(&compat, "only-copy", sentinel.as_bytes()).is_some(),
                "{label}"
            );
            assert!(!backup_siblings(&compat, &appid).is_empty(), "{label}");
        }
    }

    // Ambiguous leftovers are also preserved when --replace rewrites the prefix.
    let appid = next_appid.to_string();
    build_source_prefix(
        &daemon.library,
        &appid,
        &daemon.world.temp.path().join("outside"),
    );
    let compat = daemon.dest_compatdata("a");
    let old = daemon.dest_prefix("a", &appid);
    write_file(&old.join("pfx/old.dat"), b"old final\n", 0o600);
    write_file(
        &compat.join(format!(".oc-import-{appid}-1-1-0/only-copy")),
        b"legacy old\n",
        0o600,
    );
    let marker = compat.join(format!(".oc-import-{appid}.swap"));
    write_file(&marker, b"garbage\n", 0o600);
    let response = daemon.import_admin("a", "steam", &appid, true);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(find_file_with_content(&compat, "only-copy", b"legacy old\n").is_some());
    assert!(backup_siblings(&compat, &appid)
        .iter()
        .any(|name| snapshot_tree(&compat.join(name)).contains_key("pfx/old.dat")));
}

#[test]
fn reboot_device_change_after_exchange_never_deletes_old_prefix() {
    for (idx, replace_after) in [false, true].into_iter().enumerate() {
        let mut daemon = SavesDaemon::new();
        let appid = (700 + idx as u32).to_string();
        build_source_prefix(
            &daemon.library,
            &appid,
            &daemon.world.temp.path().join("outside"),
        );
        daemon.write_marker("a");
        let old = daemon.dest_prefix("a", &appid);
        write_file(
            &old.join("pfx/old-save.dat"),
            b"old survives reboot\n",
            0o640,
        );
        let old_snapshot = snapshot_tree(&old);
        let pause = daemon
            .world
            .temp
            .path()
            .join(format!("reboot-{appid}.pause"));
        let release = pause.with_extension("release");
        let pause_text = pause.to_string_lossy().into_owned();
        daemon.kill_daemon();
        daemon.start(&[
            ("OCD_TEST_IMPORT_PAUSE_MARKER", &pause_text),
            ("OCD_TEST_IMPORT_PAUSE_STAGE", "after-exchange"),
        ]);
        let socket = daemon.world.admin_socket();
        let id = appid.clone();
        let import_thread = std::thread::spawn(move || {
            let body = format!(r#"{{"source":"steam","id":"{id}","replace":true}}"#);
            raw_http(
                &socket,
                "POST",
                "/profiles/a/import-saves",
                Some(&body),
                Some(Duration::from_secs(10)),
            )
        });
        wait_for_path(&pause);
        let compat = daemon.dest_compatdata("a");
        let marker = compat.join(format!(".oc-import-{appid}.swap"));
        assert!(marker.is_file());
        daemon.kill_daemon();
        let _ = import_thread.join();
        fs::remove_file(&pause).unwrap();
        let _ = fs::remove_file(&release);
        rewrite_marker_dev(&marker, 0xdead_beef);
        daemon.start(&[]);
        let response = daemon.import_admin("a", "steam", &appid, replace_after);
        if replace_after {
            assert_eq!(response.status, 200, "{}", response.body);
        } else {
            assert_error(&response, 409, "saves_already_present");
        }
        let backups = backup_siblings(&compat, &appid);
        assert!(
            backups
                .iter()
                .any(|name| snapshot_tree(&compat.join(name)) == old_snapshot),
            "old prefix lost after simulated reboot (replace_after={replace_after}): backups={backups:?}"
        );
        assert!(temp_siblings(&compat, &appid).is_empty());
        assert!(!marker.exists());
    }
}

#[test]
fn reboot_device_change_before_exchange_keeps_old_at_final() {
    let daemon = SavesDaemon::new();
    daemon.write_marker("a");
    let appid = "800";
    build_source_prefix(
        &daemon.library,
        appid,
        &daemon.world.temp.path().join("outside"),
    );
    let compat = daemon.dest_compatdata("a");
    fs::create_dir_all(&compat).unwrap();
    let old = daemon.dest_prefix("a", appid);
    write_file(&old.join("pfx/old.dat"), b"old stays final\n", 0o640);
    let old_snapshot = snapshot_tree(&old);
    let staged = compat.join(".oc-import-800-ready-stale");
    write_file(&staged.join("pfx/new.dat"), b"staged new\n", 0o600);
    let old_meta = fs::symlink_metadata(&old).unwrap();
    let staged_meta = fs::symlink_metadata(&staged).unwrap();
    let marker = compat.join(".oc-import-800.swap");
    write_file(
        &marker,
        format!(
            "temp=.oc-import-800-ready-stale\nbackup=800.old-x\ndev={}\nino={}\nnew_ino={}\n",
            old_meta.dev().wrapping_add(12345),
            old_meta.ino(),
            staged_meta.ino()
        )
        .as_bytes(),
        0o600,
    );
    let response = daemon.import_admin("a", "steam", appid, false);
    assert_error(&response, 409, "saves_already_present");
    assert_eq!(snapshot_tree(&old), old_snapshot);
    assert!(!marker.exists());
    assert!(!staged.exists(), "proven staged new copy should be cleaned");
    assert!(temp_siblings(&compat, appid).is_empty());
    assert!(backup_siblings(&compat, appid).is_empty());

    // A previous-format marker (no new_ino) before the exchange cannot prove
    // temp is disposable: preserve it as a backup and keep old at its final name.
    let appid = "801";
    build_source_prefix(
        &daemon.library,
        appid,
        &daemon.world.temp.path().join("outside"),
    );
    let old = daemon.dest_prefix("a", appid);
    write_file(&old.join("pfx/old.dat"), b"old stays final 2\n", 0o640);
    let old_snapshot = snapshot_tree(&old);
    let staged = compat.join(".oc-import-801-123-1-1");
    write_file(&staged.join("only-copy"), b"staged new 2\n", 0o600);
    let old_meta = fs::symlink_metadata(&old).unwrap();
    let marker = compat.join(".oc-import-801.swap");
    write_file(
        &marker,
        format!(
            "temp=.oc-import-801-123-1-1\nbackup=801.old-x\ndev={}\nino={}\n",
            old_meta.dev().wrapping_add(12345),
            old_meta.ino()
        )
        .as_bytes(),
        0o600,
    );
    let response = daemon.import_admin("a", "steam", appid, false);
    assert_error(&response, 409, "saves_already_present");
    assert_eq!(snapshot_tree(&old), old_snapshot);
    assert!(!marker.exists());
    assert!(temp_siblings(&compat, appid).is_empty());
    assert!(
        find_file_with_content(&compat, "only-copy", b"staged new 2\n").is_some(),
        "unproven temp was deleted instead of preserved"
    );
}

#[test]
fn previous_format_marker_and_backup_restore_never_delete_unproven_temp() {
    let daemon = SavesDaemon::new();
    daemon.write_marker("a");
    let compat = daemon.dest_compatdata("a");

    // After exchange, previous-format marker with changed dev: temp is old
    // (inode matches) and must be moved to backup, not deleted.
    let appid = "810";
    build_source_prefix(
        &daemon.library,
        appid,
        &daemon.world.temp.path().join("outside"),
    );
    let final_prefix = daemon.dest_prefix("a", appid);
    write_file(
        &final_prefix.join("pfx/new.dat"),
        b"new after exchange\n",
        0o600,
    );
    let temp = compat.join(".oc-import-810-1-1-0");
    write_file(&temp.join("pfx/old.dat"), b"old after exchange\n", 0o640);
    let old_snapshot = snapshot_tree(&temp);
    let old_meta = fs::symlink_metadata(&temp).unwrap();
    let marker = compat.join(".oc-import-810.swap");
    write_file(
        &marker,
        format!(
            "temp=.oc-import-810-1-1-0\nbackup=810.old-old\ndev={}\nino={}\n",
            old_meta.dev().wrapping_add(99),
            old_meta.ino()
        )
        .as_bytes(),
        0o600,
    );
    let response = daemon.import_admin("a", "steam", appid, false);
    assert_error(&response, 409, "saves_already_present");
    assert!(backup_siblings(&compat, appid)
        .iter()
        .any(|name| snapshot_tree(&compat.join(name)) == old_snapshot));
    assert!(!marker.exists());
    assert!(temp_siblings(&compat, appid).is_empty());

    // Fallback restore: final missing, backup is old, temp not proven new
    // (previous-format marker). Restore old to final and preserve temp.
    let appid = "811";
    build_source_prefix(
        &daemon.library,
        appid,
        &daemon.world.temp.path().join("outside"),
    );
    let backup = compat.join("811.old-old");
    write_file(&backup.join("pfx/old.dat"), b"backup old\n", 0o640);
    let backup_snapshot = snapshot_tree(&backup);
    let temp = compat.join(".oc-import-811-1-1-0");
    write_file(&temp.join("only-copy"), b"unproven temp\n", 0o600);
    let backup_meta = fs::symlink_metadata(&backup).unwrap();
    let marker = compat.join(".oc-import-811.swap");
    write_file(
        &marker,
        format!(
            "temp=.oc-import-811-1-1-0\nbackup=811.old-old\ndev={}\nino={}\n",
            backup_meta.dev().wrapping_add(99),
            backup_meta.ino()
        )
        .as_bytes(),
        0o600,
    );
    let response = daemon.import_admin("a", "steam", appid, false);
    assert_error(&response, 409, "saves_already_present");
    assert_eq!(
        snapshot_tree(&daemon.dest_prefix("a", appid)),
        backup_snapshot
    );
    assert!(find_file_with_content(&compat, "only-copy", b"unproven temp\n").is_some());
    assert!(temp_siblings(&compat, appid).is_empty());
    assert!(!marker.exists());
}

// --- S15: automatic PC prefix resolution for local games ------------------

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn shortcut_appid(exe: &Path, name: &str) -> u32 {
    crc32(format!("\"{}\"{}", exe.display(), name).as_bytes()) | 0x8000_0000
}

struct TestShortcut<'a> {
    name: &'a str,
    exe: &'a Path,
    start: &'a Path,
    stored_appid: Option<u32>,
}

fn write_shortcuts(library: &Path, shortcuts: &[TestShortcut<'_>]) {
    let mut out = Vec::new();
    fn cstr(text: &str, out: &mut Vec<u8>) {
        out.extend_from_slice(text.as_bytes());
        out.push(0);
    }
    out.push(0);
    cstr("shortcuts", &mut out);
    for (index, shortcut) in shortcuts.iter().enumerate() {
        out.push(0);
        cstr(&index.to_string(), &mut out);
        out.push(1);
        cstr("AppName", &mut out);
        cstr(shortcut.name, &mut out);
        out.push(1);
        cstr("Exe", &mut out);
        cstr(&format!("\"{}\"", shortcut.exe.display()), &mut out);
        out.push(1);
        cstr("StartDir", &mut out);
        cstr(&format!("\"{}\"", shortcut.start.display()), &mut out);
        out.push(1);
        cstr("LaunchOptions", &mut out);
        cstr("", &mut out);
        if let Some(appid) = shortcut.stored_appid {
            out.push(2);
            cstr("AppId", &mut out);
            out.extend_from_slice(&appid.to_le_bytes());
        }
        out.push(8);
    }
    out.push(8);
    let steam_root = library.parent().unwrap();
    let path = steam_root.join("userdata/test-account/config/shortcuts.vdf");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, out).unwrap();
}

fn write_shortcut(library: &Path, name: &str, exe: &Path, start: &Path) {
    write_shortcuts(
        library,
        &[TestShortcut {
            name,
            exe,
            start,
            stored_appid: None,
        }],
    );
}

fn setup_proton(daemon: &SavesDaemon) {
    install_proton(&daemon.library.join("common"), "GE-Proton11-14");
}

fn add_local_game(daemon: &SavesDaemon, id: &str, name: &str, dir: &Path, exe: &str) {
    let out = daemon.cli(&[
        "game",
        "add",
        id,
        "--name",
        name,
        "--dir",
        &dir.display().to_string(),
        "--exe",
        exe,
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
}

fn listing_local(daemon: &SavesDaemon, profile: &str, id: &str) -> Value {
    let response = daemon.admin("GET", &format!("/profiles/{profile}/saves"), None);
    assert_eq!(response.status, 200, "{}", response.body);
    response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["source"] == "local" && game["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("local game {id} not listed: {}", response.body))
}

fn candidate_for<'a>(game: &'a Value, origin: &str) -> &'a Value {
    game["pc_candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["origin"] == origin)
        .unwrap_or_else(|| panic!("no {origin} candidate in {game}"))
}

fn create_layout_game(daemon: &SavesDaemon, prefix_id: &str, relative: &str, exe: &str) -> PathBuf {
    let prefix = daemon.library.join("compatdata").join(prefix_id);
    let game_dir = prefix.join("pfx/drive_c").join(relative);
    fs::create_dir_all(&game_dir).unwrap();
    write_file(&game_dir.join(exe), b"layout game exe\n", 0o600);
    set_mtime(&game_dir.join(exe), 1_768_000_000, 0);
    game_dir
}

#[test]
fn local_saves_found_by_layout_resolves_prefix_and_imports_without_from() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let game_dir = create_layout_game(
        &daemon,
        "4321",
        "Program Files/LEGO Party",
        "LEGO Party.exe",
    );
    let prefix = daemon.library.join("compatdata/4321");
    let save = prefix.join("pfx/drive_c/users/steamuser/Saved Games/LEGO/save.sav");
    write_file(&save, b"layout save\n", 0o640);
    set_mtime(&save, 1_767_000_000, 0);
    add_local_game(&daemon, "lego", "LEGO Party", &game_dir, "LEGO Party.exe");
    daemon.start_console(1);
    let before = snapshot_tree(&daemon.library);

    let local = listing_local(&daemon, "a", "lego");
    assert_eq!(local["name"], "LEGO Party");
    assert_eq!(local["in_profile"], false);
    assert_eq!(local["pc_has_data"], true, "{local}");
    assert_eq!(local["pc_status"], "found", "{local}");
    let candidates = local["pc_candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1, "{local}");
    let candidate = candidate_for(&local, "layout");
    assert_eq!(
        PathBuf::from(candidate["from"].as_str().unwrap()),
        fs::canonicalize(&prefix).unwrap()
    );
    assert_eq!(candidate["last_used"], 1_767_000_000u64, "{local}");
    assert_eq!(candidate["size"], 12, "{local}");
    assert_eq!(snapshot_tree(&daemon.library), before);

    assert_error(
        &daemon.slot(1, "GET", "/profiles/a/saves", None),
        404,
        "not_found",
    );
    assert_error(
        &daemon.slot(
            1,
            "POST",
            "/profiles/a/import-saves",
            Some(r#"{"source":"local","id":"lego"}"#),
        ),
        404,
        "not_found",
    );

    let body = r#"{"source":"local","id":"lego","replace":false}"#;
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(body));
    assert_eq!(response.status, 200, "{}", response.body);
    let imported = response.json();
    assert_eq!(imported["imported"]["source"], "local");
    assert_eq!(imported["imported"]["id"], "lego");
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego/compatdata");
    assert_eq!(
        fs::read(dest.join("pfx/drive_c/users/steamuser/Saved Games/LEGO/save.sav")).unwrap(),
        b"layout save\n"
    );
    let link = dest.join("pfx/drive_c/Program Files/LEGO Party");
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_link(&link).unwrap(), PathBuf::from("/games/lego"));
    assert!(!dest
        .join("pfx/drive_c/Program Files/LEGO Party/LEGO Party.exe")
        .exists());
    assert_eq!(snapshot_tree(&daemon.library), before);

    let out = daemon.cli(&["profile", "import-saves", "b", "local", "lego"]);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));
    let dest_b = daemon
        .data_dir
        .join("profiles/b/lib-upper/local/lego/compatdata");
    assert_eq!(
        fs::read(dest_b.join("pfx/drive_c/users/steamuser/Saved Games/LEGO/save.sav")).unwrap(),
        b"layout save\n"
    );
    assert_eq!(snapshot_tree(&daemon.library), before);
}

#[test]
fn local_saves_found_by_shortcut_exact_exe_and_dir() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let game_dir = make_game_dir(
        &daemon.world.temp.path().join("juegos"),
        "Graveyard Keeper",
        "Graveyard Keeper.exe",
    );
    add_local_game(
        &daemon,
        "graveyard-keeper",
        "Graveyard Keeper",
        &game_dir,
        "Graveyard Keeper.exe",
    );
    let exe = game_dir.join("Graveyard Keeper.exe");
    let appid = shortcut_appid(&exe, "Graveyard Keeper");
    write_shortcut(&daemon.library, "Graveyard Keeper", &exe, &game_dir);
    let prefix = daemon.library.join("compatdata").join(appid.to_string());
    let save = prefix.join("pfx/drive_c/users/steamuser/Saved Games/GK/save.dat");
    write_file(&save, b"shortcut save\n", 0o640);
    set_mtime(&save, 1_767_100_000, 0);
    let before = snapshot_tree(&daemon.library);

    let local = listing_local(&daemon, "a", "graveyard-keeper");
    assert_eq!(local["pc_has_data"], true, "{local}");
    assert_eq!(local["pc_status"], "found", "{local}");
    let candidates = local["pc_candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1, "{local}");
    let candidate = candidate_for(&local, "shortcut");
    assert_eq!(
        PathBuf::from(candidate["from"].as_str().unwrap()),
        fs::canonicalize(&prefix).unwrap()
    );
    assert_eq!(candidate["last_used"], 1_767_100_000u64, "{local}");
    assert_eq!(candidate["size"], 14, "{local}");
    assert_eq!(snapshot_tree(&daemon.library), before);

    let body = r#"{"source":"local","id":"graveyard-keeper","replace":false}"#;
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(body));
    assert_eq!(response.status, 200, "{}", response.body);
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/graveyard-keeper/compatdata");
    assert_eq!(
        fs::read(dest.join("pfx/drive_c/users/steamuser/Saved Games/GK/save.dat")).unwrap(),
        b"shortcut save\n"
    );
    assert_eq!(snapshot_tree(&daemon.library), before);
}

#[test]
fn local_saves_found_by_shortcut_explicit_link_after_edit() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let game_dir = make_game_dir(
        &daemon.world.temp.path().join("juegos"),
        "Linked Game",
        "real.exe",
    );
    fs::write(game_dir.join("wrapper.exe"), b"wrapper\n").unwrap();
    let exe = game_dir.join("real.exe");
    let name = "Linked Game";
    let appid = shortcut_appid(&exe, name);
    write_shortcut(&daemon.library, name, &exe, &game_dir);
    let prefix = daemon.library.join("compatdata").join(appid.to_string());
    let save = prefix.join("pfx/drive_c/users/steamuser/Saved Games/LG/save.dat");
    write_file(&save, b"linked save\n", 0o640);
    set_mtime(&save, 1_767_150_000, 0);

    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let games = response.json()["games"].as_array().cloned().unwrap();
    let detected = games
        .iter()
        .find(|game| game["source"] == "local" && game["detected"] == true && game["name"] == name)
        .cloned()
        .expect("detected shortcut listed");
    let detected_id = detected["id"].as_str().unwrap().to_string();
    let out = daemon.cli(&[
        "game",
        "confirm",
        "linked",
        "--name",
        name,
        "--dir",
        &game_dir.display().to_string(),
        "--exe",
        "real.exe",
        "--proton",
        "GE-Proton11-14",
        "--from",
        &detected_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));

    // Editing keeps the explicit shortcut identity; the configured exe no
    // longer matches the shortcut exe, so only the stored link can resolve it.
    let out = daemon.cli(&[
        "game",
        "confirm",
        "linked",
        "--edit",
        "--name",
        name,
        "--dir",
        &game_dir.display().to_string(),
        "--exe",
        "wrapper.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", cli_stderr(&out));

    let local = listing_local(&daemon, "a", "linked");
    assert_eq!(local["pc_status"], "found", "{local}");
    let candidate = candidate_for(&local, "shortcut");
    assert_eq!(
        PathBuf::from(candidate["from"].as_str().unwrap()),
        fs::canonicalize(&prefix).unwrap()
    );
    assert_eq!(candidate["last_used"], 1_767_150_000u64, "{local}");
    assert_eq!(candidate["size"], 12, "{local}");
}

#[test]
fn local_saves_ambiguous_reports_choices_and_refuses_silent_pick() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let game_dir = create_layout_game(
        &daemon,
        "4321",
        "Program Files/LEGO Party",
        "LEGO Party.exe",
    );
    let layout_prefix = daemon.library.join("compatdata/4321");
    let layout_save = layout_prefix.join("pfx/drive_c/users/steamuser/Saved Games/LEGO/save.sav");
    write_file(&layout_save, b"old l\n", 0o640);
    set_mtime(&layout_save, 1_767_200_000, 0);
    let exe = game_dir.join("LEGO Party.exe");
    let appid = shortcut_appid(&exe, "LEGO Party");
    write_shortcut(&daemon.library, "LEGO Party", &exe, &game_dir);
    let shortcut_prefix = daemon.library.join("compatdata").join(appid.to_string());
    let shortcut_save =
        shortcut_prefix.join("pfx/drive_c/users/steamuser/Saved Games/LEGO/save.sav");
    write_file(&shortcut_save, b"newer save\n", 0o640);
    set_mtime(&shortcut_save, 1_767_300_000, 0);
    add_local_game(&daemon, "lego", "LEGO Party", &game_dir, "LEGO Party.exe");
    let before = snapshot_tree(&daemon.library);

    let local = listing_local(&daemon, "a", "lego");
    assert_eq!(local["pc_has_data"], true, "{local}");
    assert_eq!(local["pc_status"], "ambiguous", "{local}");
    let candidates = local["pc_candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2, "{local}");
    let layout = candidate_for(&local, "layout");
    assert_eq!(
        PathBuf::from(layout["from"].as_str().unwrap()),
        fs::canonicalize(&layout_prefix).unwrap()
    );
    assert_eq!(layout["last_used"], 1_767_200_000u64, "{local}");
    assert_eq!(layout["size"], 6, "{local}");
    let shortcut = candidate_for(&local, "shortcut");
    assert_eq!(
        PathBuf::from(shortcut["from"].as_str().unwrap()),
        fs::canonicalize(&shortcut_prefix).unwrap()
    );
    assert_eq!(shortcut["last_used"], 1_767_300_000u64, "{local}");
    assert_eq!(shortcut["size"], 11, "{local}");

    let body = r#"{"source":"local","id":"lego","replace":false}"#;
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(body));
    assert_error(&response, 409, "saves_source_ambiguous");
    let error = response.json();
    assert_eq!(
        error["candidates"].as_array().unwrap().len(),
        2,
        "{}",
        response.body
    );
    assert!(!daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego/compatdata")
        .exists());
    let out = daemon.cli(&["profile", "import-saves", "a", "local", "lego"]);
    assert_eq!(out.status.code(), Some(1), "{}", cli_stderr(&out));
    assert!(
        cli_stderr(&out).contains("more than one"),
        "{}",
        cli_stderr(&out)
    );
    assert!(!daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego/compatdata")
        .exists());
    assert_eq!(snapshot_tree(&daemon.library), before);

    let explicit = json!({
        "source": "local",
        "id": "lego",
        "from": shortcut_prefix,
        "replace": false,
    })
    .to_string();
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(&explicit));
    assert_eq!(response.status, 200, "{}", response.body);
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego/compatdata");
    assert_eq!(
        fs::read(dest.join("pfx/drive_c/users/steamuser/Saved Games/LEGO/save.sav")).unwrap(),
        b"newer save\n"
    );
    assert_eq!(snapshot_tree(&daemon.library), before);
}

#[test]
fn local_saves_none_and_prefix_without_pfx_report_no_data() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let game_dir = make_game_dir(
        &daemon.world.temp.path().join("juegos"),
        "No Pfx",
        "game.exe",
    );
    add_local_game(&daemon, "no-pfx", "No Pfx", &game_dir, "game.exe");
    let exe = game_dir.join("game.exe");
    let appid = shortcut_appid(&exe, "No Pfx");
    write_shortcut(&daemon.library, "No Pfx", &exe, &game_dir);
    let without_pfx = daemon.library.join("compatdata").join(appid.to_string());
    write_file(&without_pfx.join("drive_c/save.dat"), b"no pfx\n", 0o640);

    let plain_dir = make_game_dir(
        &daemon.world.temp.path().join("juegos"),
        "Plain",
        "plain.exe",
    );
    add_local_game(&daemon, "plain", "Plain", &plain_dir, "plain.exe");

    for id in ["no-pfx", "plain"] {
        let local = listing_local(&daemon, "a", id);
        assert_eq!(local["pc_has_data"], false, "{id}: {local}");
        assert_eq!(local["pc_status"], "none", "{id}: {local}");
        assert_eq!(
            local["pc_candidates"].as_array().unwrap().len(),
            0,
            "{id}: {local}"
        );
        let body = json!({"source": "local", "id": id, "replace": false}).to_string();
        let response = daemon.admin("POST", "/profiles/a/import-saves", Some(&body));
        assert_error(&response, 404, "saves_not_found");
        assert!(!daemon
            .data_dir
            .join(format!("profiles/a/lib-upper/local/{id}/compatdata"))
            .exists());
        let out = daemon.cli(&["profile", "import-saves", "a", "local", id]);
        assert_eq!(out.status.code(), Some(1), "{id}: {}", cli_stderr(&out));
        assert!(
            cli_stderr(&out).contains("the PC has no Proton saves"),
            "{id}: {}",
            cli_stderr(&out)
        );
    }
}

#[test]
fn local_saves_symlinked_prefix_or_pfx_is_never_resolved() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let outside = daemon.world.temp.path().join("outside-prefix");
    write_file(
        &outside.join("pfx/drive_c/users/steamuser/save.dat"),
        b"secret\n",
        0o640,
    );
    let before = snapshot_tree(&outside);

    for (id, name, exe_name, link_pfx) in [
        ("linked-prefix", "Linked Prefix", "lp.exe", false),
        ("linked-pfx", "Linked Pfx", "lf.exe", true),
    ] {
        let game_dir = make_game_dir(&daemon.world.temp.path().join("juegos"), name, exe_name);
        add_local_game(&daemon, id, name, &game_dir, exe_name);
        let exe = game_dir.join(exe_name);
        let appid = shortcut_appid(&exe, name);
        write_shortcut(&daemon.library, name, &exe, &game_dir);
        let candidate = daemon.library.join("compatdata").join(appid.to_string());
        fs::create_dir_all(daemon.library.join("compatdata")).unwrap();
        if link_pfx {
            fs::create_dir_all(&candidate).unwrap();
            std::os::unix::fs::symlink(outside.join("pfx"), candidate.join("pfx")).unwrap();
        } else {
            std::os::unix::fs::symlink(&outside, &candidate).unwrap();
        }
        let local = listing_local(&daemon, "a", id);
        assert_eq!(local["pc_status"], "none", "{id}: {local}");
        assert_eq!(local["pc_has_data"], false, "{id}: {local}");
        assert_eq!(
            local["pc_candidates"].as_array().unwrap().len(),
            0,
            "{id}: {local}"
        );
        let body = json!({"source": "local", "id": id, "replace": false}).to_string();
        let response = daemon.admin("POST", "/profiles/a/import-saves", Some(&body));
        assert_error(&response, 404, "saves_not_found");
        assert!(!daemon
            .data_dir
            .join(format!("profiles/a/lib-upper/local/{id}/compatdata"))
            .exists());
    }
    assert_eq!(snapshot_tree(&outside), before);
}

#[test]
fn local_saves_shortcut_refuses_while_pc_uses_prefix_and_replace_keeps_backup() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let game_dir = make_game_dir(
        &daemon.world.temp.path().join("juegos"),
        "Busy Game",
        "busy.exe",
    );
    add_local_game(&daemon, "busy", "Busy Game", &game_dir, "busy.exe");
    let exe = game_dir.join("busy.exe");
    let appid = shortcut_appid(&exe, "Busy Game");
    write_shortcut(&daemon.library, "Busy Game", &exe, &game_dir);
    let prefix = daemon.library.join("compatdata").join(appid.to_string());
    let save = prefix.join("pfx/drive_c/users/steamuser/save.dat");
    write_file(&save, b"first save\n", 0o640);
    set_mtime(&save, 1_767_400_000, 0);
    let before = snapshot_tree(&daemon.library);

    let mut cmd = daemon.world.command("sleep");
    cmd.arg("30")
        .env("STEAM_COMPAT_DATA_PATH", &prefix)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut sleeper = OwnedChild::new(cmd.spawn().expect("spawn fake PC game"));
    let pid = sleeper.0.as_ref().unwrap().id();
    wait_until("fake game process visible with local prefix env", || {
        fs::read(format!("/proc/{pid}/environ"))
            .map(|data| {
                data.split(|byte| *byte == 0).any(|entry| {
                    entry == format!("STEAM_COMPAT_DATA_PATH={}", prefix.display()).as_bytes()
                })
            })
            .unwrap_or(false)
    });
    let body = r#"{"source":"local","id":"busy","replace":false}"#;
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(body));
    assert_error(&response, 409, "game_running_on_pc");
    assert!(!daemon
        .data_dir
        .join("profiles/a/lib-upper/local/busy/compatdata")
        .exists());
    sleeper.kill_wait();

    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(body));
    assert_eq!(response.status, 200, "{}", response.body);
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/busy/compatdata");
    assert_eq!(
        fs::read(dest.join("pfx/drive_c/users/steamuser/save.dat")).unwrap(),
        b"first save\n"
    );
    assert_eq!(snapshot_tree(&daemon.library), before);

    write_file(&save, b"second save\n", 0o640);
    set_mtime(&save, 1_767_500_000, 0);
    let before_replace = snapshot_tree(&daemon.library);
    let replace_body = r#"{"source":"local","id":"busy","replace":true}"#;
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(replace_body));
    assert_eq!(response.status, 200, "{}", response.body);
    let imported = response.json();
    assert_eq!(imported["imported"]["replaced"], true, "{}", response.body);
    let backup = imported["imported"]["backup"].as_str().unwrap().to_string();
    assert!(backup.starts_with("compatdata.old-"), "{}", response.body);
    let parent = dest.parent().unwrap();
    assert_eq!(
        fs::read(
            parent
                .join(&backup)
                .join("pfx/drive_c/users/steamuser/save.dat")
        )
        .unwrap(),
        b"first save\n"
    );
    assert_eq!(
        fs::read(dest.join("pfx/drive_c/users/steamuser/save.dat")).unwrap(),
        b"second save\n"
    );
    assert_eq!(snapshot_tree(&daemon.library), before_replace);
}

struct RestoreDirMode(PathBuf);

impl Drop for RestoreDirMode {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

fn write_user_save(prefix: &Path, name: &str, bytes: &[u8], mtime: i64) -> PathBuf {
    let save = prefix
        .join("pfx/drive_c/users/steamuser/Saved Games")
        .join(name);
    write_file(&save, bytes, 0o640);
    set_mtime(&save, mtime, 0);
    save
}

#[test]
fn local_saves_stored_shortcut_appid_selects_its_prefix_over_stale_crc() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let game_dir = make_game_dir(
        &daemon.world.temp.path().join("juegos"),
        "Stored Game",
        "stored.exe",
    );
    add_local_game(&daemon, "stored", "Stored Game", &game_dir, "stored.exe");
    let exe = game_dir.join("stored.exe");
    let stored = 3_000_000_001u32;
    let stale_crc = shortcut_appid(&exe, "Stored Game");
    assert_ne!(stored, stale_crc);
    write_shortcuts(
        &daemon.library,
        &[TestShortcut {
            name: "Stored Game",
            exe: &exe,
            start: &game_dir,
            stored_appid: Some(stored),
        }],
    );
    let stored_prefix = daemon.library.join("compatdata").join(stored.to_string());
    let save = write_user_save(
        &stored_prefix,
        "stored.dat",
        b"stored save\n",
        1_767_500_000,
    );
    // Files Proton rewrites on update, and temporary files under users, are
    // newer but must not replace the person's newest data time.
    let proton_file = stored_prefix.join("pfx/system.reg");
    write_file(&proton_file, b"proton registry\n", 0o600);
    set_mtime(&proton_file, 1_770_000_000, 0);
    let temp_file =
        stored_prefix.join("pfx/drive_c/users/steamuser/AppData/Local/Temp/proton-update.tmp");
    write_file(&temp_file, b"proton temp\n", 0o600);
    set_mtime(&temp_file, 1_770_000_001, 0);
    let stale_prefix = daemon
        .library
        .join("compatdata")
        .join(stale_crc.to_string());
    write_user_save(&stale_prefix, "stale.dat", b"stale save\n", 1_769_000_000);
    let before = snapshot_tree(&daemon.library);

    let local = listing_local(&daemon, "a", "stored");
    assert_eq!(local["pc_has_data"], true, "{local}");
    assert_eq!(local["pc_status"], "found", "{local}");
    let candidates = local["pc_candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1, "{local}");
    let candidate = candidate_for(&local, "shortcut");
    assert_eq!(
        PathBuf::from(candidate["from"].as_str().unwrap()),
        fs::canonicalize(&stored_prefix).unwrap()
    );
    assert_eq!(candidate["last_used"], 1_767_500_000u64, "{local}");
    assert_eq!(candidate["size"], 40, "{local}");
    assert_eq!(snapshot_tree(&daemon.library), before);

    let body = r#"{"source":"local","id":"stored","replace":false}"#;
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(body));
    assert_eq!(response.status, 200, "{}", response.body);
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/stored/compatdata");
    assert_eq!(
        fs::read(dest.join(save.strip_prefix(&stored_prefix).unwrap())).unwrap(),
        b"stored save\n"
    );
    assert!(!dest
        .join("pfx/drive_c/users/steamuser/Saved Games/stale.dat")
        .exists());
    assert_eq!(snapshot_tree(&daemon.library), before);
}

#[test]
fn local_saves_layout_and_stored_shortcut_appid_with_data_is_ambiguous() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let game_dir = create_layout_game(
        &daemon,
        "4321",
        "Program Files/LEGO Party",
        "LEGO Party.exe",
    );
    let layout_prefix = daemon.library.join("compatdata/4321");
    write_user_save(
        &layout_prefix,
        "LEGO/layout.sav",
        b"layout\n",
        1_767_200_000,
    );
    let exe = game_dir.join("LEGO Party.exe");
    let stored = 3_000_000_002u32;
    write_shortcuts(
        &daemon.library,
        &[TestShortcut {
            name: "LEGO Party",
            exe: &exe,
            start: &game_dir,
            stored_appid: Some(stored),
        }],
    );
    let shortcut_prefix = daemon.library.join("compatdata").join(stored.to_string());
    write_user_save(
        &shortcut_prefix,
        "LEGO/shortcut.sav",
        b"shortcut data\n",
        1_767_300_000,
    );
    add_local_game(&daemon, "lego", "LEGO Party", &game_dir, "LEGO Party.exe");

    let local = listing_local(&daemon, "a", "lego");
    assert_eq!(local["pc_has_data"], true, "{local}");
    assert_eq!(local["pc_status"], "ambiguous", "{local}");
    let candidates = local["pc_candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2, "{local}");
    let layout = candidate_for(&local, "layout");
    assert_eq!(
        PathBuf::from(layout["from"].as_str().unwrap()),
        fs::canonicalize(&layout_prefix).unwrap()
    );
    let shortcut = candidate_for(&local, "shortcut");
    assert_eq!(
        PathBuf::from(shortcut["from"].as_str().unwrap()),
        fs::canonicalize(&shortcut_prefix).unwrap()
    );

    let body = r#"{"source":"local","id":"lego","replace":false}"#;
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(body));
    assert_error(&response, 409, "saves_source_ambiguous");
}

#[test]
fn local_saves_two_shortcuts_sharing_identity_with_different_appids_are_ambiguous() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let game_dir = make_game_dir(
        &daemon.world.temp.path().join("juegos"),
        "Shared Game",
        "game.exe",
    );
    add_local_game(&daemon, "shared", "Shared Game", &game_dir, "game.exe");
    let exe = game_dir.join("game.exe");
    let old_appid = 3_000_000_003u32;
    let new_appid = 3_000_000_004u32;
    write_shortcuts(
        &daemon.library,
        &[
            TestShortcut {
                name: "Game old",
                exe: &exe,
                start: &game_dir,
                stored_appid: Some(old_appid),
            },
            TestShortcut {
                name: "Game new",
                exe: &exe,
                start: &game_dir,
                stored_appid: Some(new_appid),
            },
        ],
    );
    let old_prefix = daemon
        .library
        .join("compatdata")
        .join(old_appid.to_string());
    let new_prefix = daemon
        .library
        .join("compatdata")
        .join(new_appid.to_string());
    write_user_save(&old_prefix, "old.sav", b"old split\n", 1_767_100_000);
    write_user_save(&new_prefix, "new.sav", b"new split\n", 1_767_400_000);

    let local = listing_local(&daemon, "a", "shared");
    assert_eq!(local["pc_has_data"], true, "{local}");
    assert_eq!(local["pc_status"], "ambiguous", "{local}");
    let candidates = local["pc_candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2, "{local}");
    let froms: BTreeMap<String, String> = candidates
        .iter()
        .map(|candidate| {
            (
                candidate["from"].as_str().unwrap().to_string(),
                candidate["origin"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        froms.get(&fs::canonicalize(&old_prefix).unwrap().display().to_string()),
        Some(&"shortcut".to_string()),
        "{local}"
    );
    assert_eq!(
        froms.get(&fs::canonicalize(&new_prefix).unwrap().display().to_string()),
        Some(&"shortcut".to_string()),
        "{local}"
    );

    let body = r#"{"source":"local","id":"shared","replace":false}"#;
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(body));
    assert_error(&response, 409, "saves_source_ambiguous");
}

#[test]
fn local_saves_uninspectable_candidate_stays_and_import_without_from_is_not_accepted() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let game_dir = create_layout_game(&daemon, "4321", "Program Files/Locked Game", "locked.exe");
    let layout_prefix = daemon.library.join("compatdata/4321");
    write_user_save(
        &layout_prefix,
        "locked/layout.sav",
        b"layout\n",
        1_767_200_000,
    );
    let exe = game_dir.join("locked.exe");
    let stored = 3_000_000_005u32;
    write_shortcuts(
        &daemon.library,
        &[TestShortcut {
            name: "Locked Game",
            exe: &exe,
            start: &game_dir,
            stored_appid: Some(stored),
        }],
    );
    let shortcut_prefix = daemon.library.join("compatdata").join(stored.to_string());
    let locked_dir = shortcut_prefix.join("pfx/drive_c/users/steamuser/Locked");
    write_file(&locked_dir.join("secret.dat"), b"secret\n", 0o600);
    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o000)).unwrap();
    let _restore = RestoreDirMode(locked_dir);
    add_local_game(&daemon, "locked", "Locked Game", &game_dir, "locked.exe");

    let local = listing_local(&daemon, "a", "locked");
    assert_eq!(local["pc_has_data"], true, "{local}");
    assert_eq!(local["pc_status"], "ambiguous", "{local}");
    assert_eq!(
        local["pc_candidates"].as_array().unwrap().len(),
        2,
        "{local}"
    );
    let shortcut = candidate_for(&local, "shortcut");
    assert!(shortcut["size"].is_null(), "{local}");
    assert!(shortcut["last_used"].is_null(), "{local}");

    let body = r#"{"source":"local","id":"locked","replace":false}"#;
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(body));
    assert_ne!(response.status, 200, "{}", response.body);
    assert!(!daemon
        .data_dir
        .join("profiles/a/lib-upper/local/locked/compatdata")
        .exists());
}

#[test]
fn local_saves_stored_shortcut_appid_equal_to_layout_id_is_found() {
    let daemon = SavesDaemon::new();
    setup_proton(&daemon);
    let game_dir = create_layout_game(
        &daemon,
        "4321",
        "Program Files/LEGO Party",
        "LEGO Party.exe",
    );
    let prefix = daemon.library.join("compatdata/4321");
    write_user_save(&prefix, "LEGO/same.sav", b"same prefix\n", 1_767_600_000);
    let exe = game_dir.join("LEGO Party.exe");
    write_shortcuts(
        &daemon.library,
        &[TestShortcut {
            name: "LEGO Party",
            exe: &exe,
            start: &game_dir,
            stored_appid: Some(4321),
        }],
    );
    add_local_game(&daemon, "lego", "LEGO Party", &game_dir, "LEGO Party.exe");

    let local = listing_local(&daemon, "a", "lego");
    assert_eq!(local["pc_has_data"], true, "{local}");
    assert_eq!(local["pc_status"], "found", "{local}");
    let candidates = local["pc_candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1, "{local}");
    let candidate = candidate_for(&local, "layout");
    assert_eq!(
        PathBuf::from(candidate["from"].as_str().unwrap()),
        fs::canonicalize(&prefix).unwrap()
    );
    assert_eq!(candidate["last_used"], 1_767_600_000u64, "{local}");
    assert_eq!(candidate["size"], 12, "{local}");

    let body = r#"{"source":"local","id":"lego","replace":false}"#;
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(body));
    assert_eq!(response.status, 200, "{}", response.body);
}
