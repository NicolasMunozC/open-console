//! Behavioural tests for Windows games installed inside a Steam prefix
//! (T13, S13): strict folder validation, detection as pending, host-side
//! per-profile prefix seeding and explicit imports.

mod common;

use common::{stderr, stdout, FakePodman, TestEnv};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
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
    fn signal(&self, signal: libc::c_int) {
        if let Some(child) = &self.0 {
            let _ = unsafe { libc::kill(child.id() as libc::pid_t, signal) };
        }
    }
    fn wait_exit_for(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            let child = self.0.as_mut()?;
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.0 = None;
                    return Some(status);
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) | Err(_) => return None,
            }
        }
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        self.kill_wait();
    }
}

struct Daemon {
    world: TestEnv,
    fake: FakePodman,
    _child: OwnedChild,
    library: PathBuf,
    data_dir: PathBuf,
    pause_marker: Option<PathBuf>,
}

fn spawn_ocd_child(world: &TestEnv, fake: &FakePodman, extra: &[(String, String)]) -> OwnedChild {
    let hostdev = world.temp.path().join("hostdev");
    let uhid = world.temp.path().join("uhid");
    let passwd = world.temp.path().join("passwd");
    let group = world.temp.path().join("group");
    let subgid = world.temp.path().join("subgid");
    let mut cmd = world.ocd_command(&["serve"]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("OCD_PODMAN", &fake.script)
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
        .env("OCD_GAMES_CACHE_TTL_MS", "10")
        .env("OCD_GAMES_CACHE_MAX_AGE_MS", "20");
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
    let child = OwnedChild::new(cmd.spawn().expect("spawn ocd serve"));
    wait_for_path(&world.admin_socket());
    wait_until("daemon ready", || {
        match raw_http(
            &world.admin_socket(),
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
    child
}

impl Daemon {
    fn new() -> Self {
        Self::from_world(TestEnv::new(), Vec::new(), None)
    }

    fn new_with_env(extra: &[(&str, &str)]) -> Self {
        let extra = extra
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        Self::from_world(TestEnv::new(), extra, None)
    }

    fn new_paused() -> Self {
        Self::new_paused_stage("copy")
    }

    fn new_paused_stage(stage: &str) -> Self {
        let world = TestEnv::new();
        let marker = world.temp.path().join("import-pause");
        let extra = vec![
            (
                "OCD_TEST_IMPORT_PAUSE_MARKER".to_string(),
                marker.to_string_lossy().into_owned(),
            ),
            ("OCD_TEST_IMPORT_PAUSE_STAGE".to_string(), stage.to_string()),
        ];
        Self::from_world(world, extra, Some(marker))
    }

    fn from_world(
        world: TestEnv,
        extra: Vec<(String, String)>,
        pause_marker: Option<PathBuf>,
    ) -> Self {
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
            groups.push_str(&format!("oc-console-{index}:x:{}:\n", 105010 + index));
        }
        fs::write(&group, groups).unwrap();
        let subgid = world.temp.path().join("subgid");
        fs::write(&subgid, "tester:100000:65536\n").unwrap();
        let library = world.home.join(".local/share/Steam/steamapps");
        fs::create_dir_all(library.join("common")).unwrap();
        for name in ["Proton - Experimental", "Proton 11.0"] {
            install_library_proton(&library, name);
        }
        fs::create_dir_all(library.join("common/SteamLinuxRuntime_4")).unwrap();
        fs::write(
            library.join("appmanifest_4183110.acf"),
            "\"AppState\"\n{\n  \"appid\" \"4183110\"\n  \"installdir\" \"SteamLinuxRuntime_4\"\n}\n",
        )
        .unwrap();
        install_compat_proton(&world.home, "GE-Proton11-14");
        let profiles_root = world.temp.path().join("profiles");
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
                 [library]\nsteamapps = \"{}\"\n",
                home_a.display(),
                home_b.display(),
                library.display()
            ),
        )
        .unwrap();
        let data_dir = world.xdg_data_home.join("open-console");
        let child = spawn_ocd_child(&world, &fake, &extra);
        Self {
            world,
            fake,
            _child: child,
            library,
            data_dir,
            pause_marker,
        }
    }

    fn respawn(&mut self) {
        self._child.kill_wait();
        self._child = spawn_ocd_child(&self.world, &self.fake, &[]);
    }

    fn admin(&self, method: &str, target: &str, body: Option<&str>) -> Response {
        raw_http(
            &self.world.admin_socket(),
            method,
            target,
            body,
            Some(Duration::from_secs(20)),
        )
        .expect("admin request")
    }

    fn slot(&self, console: u32, method: &str, target: &str, body: Option<&str>) -> Response {
        raw_http(
            &self.world.slot_socket(console),
            method,
            target,
            body,
            Some(Duration::from_secs(20)),
        )
        .expect("slot request")
    }

    fn cli(&self, args: &[&str]) -> Output {
        self.world.ocd(args)
    }

    fn start_console(&self, console: u32) {
        let response = self.admin("POST", &format!("/consoles/{console}/start"), None);
        assert_eq!(response.status, 200, "{}", response.body);
    }

    fn pick(&self, console: u32, profile: &str) {
        let response = self.admin(
            "POST",
            &format!("/consoles/{console}/profile"),
            Some(&json!({"profile": profile}).to_string()),
        );
        assert_eq!(response.status, 200, "{}", response.body);
    }

    fn session_game(&self, console: u32) -> Option<Value> {
        let response = self.admin("GET", "/consoles", None);
        assert_eq!(response.status, 200, "{}", response.body);
        let consoles = response.json()["consoles"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let console_entry = consoles
            .into_iter()
            .find(|entry| entry["index"] == console)
            .expect("console listed");
        console_entry
            .get("session")
            .and_then(|session| session.get("game"))
            .filter(|game| !game.is_null())
            .cloned()
    }

    fn has_launch_invocation(&self, id: &str) -> bool {
        let calls = self.fake.invocations();
        calls
            .iter()
            .any(|call| call.windows(3).any(|w| w == ["launch", "local", id]))
    }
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
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("invalid HTTP response: {text}"));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    Ok(Response {
        status,
        body: body.to_string(),
    })
}

fn wait_for_path(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_until(label: &str, condition: impl Fn() -> bool) {
    wait_until_for(label, Duration::from_secs(10), condition);
}

fn wait_until_for(label: &str, timeout: Duration, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + timeout;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn arg(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

fn install_library_proton(library: &Path, name: &str) {
    let dir = library.join("common").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("toolmanifest.vdf"),
        "\"manifest\"\n{\n  \"version\" \"2\"\n  \"commandline\" \"/proton %verb%\"\n  \"require_tool_appid\" \"4183110\"\n}\n",
    )
    .unwrap();
    fs::write(dir.join("proton"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(dir.join("proton"), fs::Permissions::from_mode(0o755)).unwrap();
}

fn install_compat_proton(home: &Path, name: &str) {
    let dir = home
        .join(".local/share/Steam/compatibilitytools.d")
        .join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("toolmanifest.vdf"),
        "\"manifest\"\n{\n  \"version\" \"2\"\n  \"commandline\" \"/proton %verb%\"\n  \"require_tool_appid\" \"4183110\"\n}\n",
    )
    .unwrap();
    fs::write(dir.join("proton"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(dir.join("proton"), fs::Permissions::from_mode(0o755)).unwrap();
}

fn add_steam_library(env: &TestEnv) -> PathBuf {
    let library = env.home.join(".local/share/Steam/steamapps");
    fs::create_dir_all(library.join("common")).unwrap();
    for name in ["Proton - Experimental", "Proton 11.0"] {
        install_library_proton(&library, name);
    }
    fs::create_dir_all(library.join("common/SteamLinuxRuntime_4")).unwrap();
    fs::write(
        library.join("appmanifest_4183110.acf"),
        "\"AppState\"\n{\n  \"appid\" \"4183110\"\n  \"installdir\" \"SteamLinuxRuntime_4\"\n}\n",
    )
    .unwrap();
    install_compat_proton(&env.home, "GE-Proton11-14");
    library
}

fn create_prefix_game(prefix: &Path, relative_dir: &str, exe_name: &str) -> PathBuf {
    let drive_c = prefix.join("pfx/drive_c");
    let game_dir = drive_c.join(relative_dir);
    fs::create_dir_all(&game_dir).unwrap();
    fs::write(game_dir.join(exe_name), b"game exe bytes\n").unwrap();
    fs::write(game_dir.join("game-data.bin"), b"game secret data\n").unwrap();
    game_dir
}

fn populate_pc_prefix(prefix: &Path) -> PathBuf {
    let drive_c = prefix.join("pfx/drive_c");
    let common = drive_c.join("windows/system32");
    fs::create_dir_all(&common).unwrap();
    fs::write(common.join("kernel32.dll"), b"runtime dll\n").unwrap();
    fs::write(prefix.join("pfx/system.reg"), b"registry data\n").unwrap();
    fs::write(prefix.join("pfx/user.reg"), b"user registry data\n").unwrap();
    let dosdevices = prefix.join("pfx/dosdevices");
    fs::create_dir_all(&dosdevices).unwrap();
    std::os::unix::fs::symlink("../drive_c", dosdevices.join("c:")).unwrap();
    let other = drive_c.join("Program Files/Common Files");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("readme.txt"), b"runtime component\n").unwrap();
    let steam_client = drive_c.join("Program Files (x86)/Steam");
    fs::create_dir_all(&steam_client).unwrap();
    fs::write(steam_client.join("loginusers.vdf"), b"pc steam login\n").unwrap();
    let users = drive_c.join("users/steamuser");
    for (name, content) in [
        ("Documents/save.doc", b"personal document\n".as_slice()),
        (
            "Saved Games/LEGO/save.sav",
            b"personal saved game\n".as_slice(),
        ),
        (
            "AppData/Local/game/config.ini",
            b"personal app data\n".as_slice(),
        ),
        ("other.txt", b"other personal file\n".as_slice()),
    ] {
        let path = users.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    create_prefix_game(prefix, "Program Files/LEGO Party", "LEGO Party.exe")
}

#[derive(Debug, PartialEq, Eq)]
struct TreeEntry {
    kind: u8, // 1 dir, 2 file, 3 symlink
    mode: u32,
    len: u64,
    mtime: i64,
    mtime_nsec: i64,
    ino: u64,
    content: Vec<u8>,
}

fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, TreeEntry> {
    fn walk(root: &Path, path: &Path, out: &mut BTreeMap<PathBuf, TreeEntry>) {
        let meta = fs::symlink_metadata(path).unwrap();
        let rel = path.strip_prefix(root).unwrap().to_path_buf();
        let ft = meta.file_type();
        let (kind, content) = if ft.is_symlink() {
            (
                3,
                fs::read_link(path)
                    .unwrap()
                    .to_string_lossy()
                    .as_bytes()
                    .to_vec(),
            )
        } else if meta.is_dir() {
            (1, Vec::new())
        } else {
            (2, fs::read(path).unwrap())
        };
        out.insert(
            rel,
            TreeEntry {
                kind,
                mode: meta.mode() & 0o7777,
                len: meta.len(),
                mtime: meta.mtime(),
                mtime_nsec: meta.mtime_nsec(),
                ino: meta.ino(),
                content,
            },
        );
        if kind == 1 {
            let mut entries: Vec<PathBuf> = fs::read_dir(path)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            entries.sort();
            for entry in entries {
                walk(root, &entry, out);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn read_link(path: &Path) -> PathBuf {
    fs::read_link(path).unwrap_or_else(|err| panic!("read link {}: {err}", path.display()))
}

fn find_regular_file_with_content(root: &Path, content: &[u8]) -> bool {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() && fs::read(&path).ok().as_deref() == Some(content) {
                return true;
            }
        }
    }
    false
}

// --- Steam shortcut fixtures (read-only detection) ------------------------

struct ShortcutFixture<'a> {
    name: &'a str,
    exe: PathBuf,
    start: PathBuf,
    proton: Option<&'a str>,
}

fn cstr(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(text.as_bytes());
    out.push(0);
}

fn vdf_string(out: &mut Vec<u8>, key: &str, value: &str) {
    out.push(1);
    cstr(out, key);
    cstr(out, value);
}

fn encode_shortcuts(fixtures: &[ShortcutFixture]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(0);
    cstr(&mut out, "shortcuts");
    for (index, fixture) in fixtures.iter().enumerate() {
        out.push(0);
        cstr(&mut out, &index.to_string());
        vdf_string(&mut out, "AppName", fixture.name);
        vdf_string(&mut out, "Exe", &format!("\"{}\"", fixture.exe.display()));
        vdf_string(
            &mut out,
            "StartDir",
            &format!("\"{}\"", fixture.start.display()),
        );
        vdf_string(&mut out, "LaunchOptions", "");
        out.push(8);
    }
    out.push(8);
    out
}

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

fn write_steam_shortcuts(steam_root: &Path, account: &str, fixtures: &[ShortcutFixture]) {
    let shortcuts_path = steam_root
        .join("userdata")
        .join(account)
        .join("config")
        .join("shortcuts.vdf");
    fs::create_dir_all(shortcuts_path.parent().unwrap()).unwrap();
    fs::write(&shortcuts_path, encode_shortcuts(fixtures)).unwrap();
    let config_path = steam_root.join("config/config.vdf");
    fs::create_dir_all(config_path.parent().unwrap()).unwrap();
    let mut text = String::from(
        "\"InstallConfigStore\"\n{\n  \"Software\"\n  {\n    \"Valve\"\n    {\n      \"Steam\"\n      {\n        \"CompatToolMapping\"\n        {\n",
    );
    for fixture in fixtures {
        if let Some(proton) = fixture.proton {
            let raw_exe = format!("\"{}\"", fixture.exe.display());
            let appid = crc32(format!("{raw_exe}{}", fixture.name).as_bytes()) | 0x8000_0000;
            text.push_str(&format!(
                "          \"{appid}\"\n          {{\n            \"name\" \"{proton}\"\n            \"config\" \"\"\n            \"priority\" \"250\"\n          }}\n"
            ));
        }
    }
    text.push_str("        }\n      }\n    }\n  }\n}\n");
    fs::write(config_path, text).unwrap();
}

#[test]
fn prefix_game_folder_validation_accepts_only_safe_real_dirs() {
    let env = TestEnv::new();
    let library = add_steam_library(&env);
    let prefix = library.join("compatdata/1234");
    let drive_c = prefix.join("pfx/drive_c");
    fs::create_dir_all(&drive_c).unwrap();

    for (id, rel) in [
        ("games-folder", "Games/LEGO Party"),
        ("program-files", "Program Files/LEGO Party"),
        ("program-files-x86", "Program Files (x86)/Old Game"),
    ] {
        let dir = drive_c.join(rel);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("game.exe"), b"exe\n").unwrap();
        let out = env.ocd(&[
            "game",
            "add",
            id,
            "--name",
            id,
            "--dir",
            arg(&dir),
            "--exe",
            "game.exe",
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(0), "{id}: {}", stderr(&out));
        assert_eq!(stdout(&out), format!("added game '{id}'\n"));
    }
    let before_config = fs::read(env.config_path()).unwrap();

    let refused = [
        ("drive-root", drive_c.clone()),
        ("windows", drive_c.join("windows/Game")),
        ("windows-case", drive_c.join("WiNdOwS/Game")),
        ("programdata", drive_c.join("ProgramData/Game")),
        ("users", drive_c.join("users/steamuser/Game")),
        ("users-case", drive_c.join("USERS/steamuser/Game")),
        ("program-files-itself", drive_c.join("Program Files")),
        ("pfx-itself", prefix.join("pfx")),
        ("no-drive-c", prefix.join("other")),
        ("compatdata-direct", library.join("compatdata/1234/game")),
        (
            "non-numeric",
            library.join("compatdata/notnum/pfx/drive_c/Game"),
        ),
        (
            "pf-common-files",
            drive_c.join("Program Files/Common Files/Game"),
        ),
        (
            "pf-internet-explorer",
            drive_c.join("Program Files/Internet Explorer/Game"),
        ),
        (
            "pf86-common-files",
            drive_c.join("Program Files (x86)/Common Files/Game"),
        ),
        (
            "pf86-internet-explorer",
            drive_c.join("Program Files (x86)/Internet Explorer/Game"),
        ),
        ("pf86-steam", drive_c.join("Program Files (x86)/Steam/Game")),
        (
            "pf86-steam-case",
            drive_c.join("Program Files (x86)/STEAM/Game"),
        ),
        ("pf-openxr", drive_c.join("Program Files/openxr/Game")),
        (
            "pf86-openxr",
            drive_c.join("Program Files (x86)/OpenXR/Game"),
        ),
    ];
    for (id, dir) in &refused {
        fs::create_dir_all(dir).unwrap();
        if !dir.join("game.exe").exists() {
            fs::write(dir.join("game.exe"), b"exe\n").unwrap();
        }
        let out = env.ocd(&[
            "game",
            "add",
            id,
            "--name",
            id,
            "--dir",
            arg(dir),
            "--exe",
            "game.exe",
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(1), "case {id}: {}", stderr(&out));
        assert!(stdout(&out).is_empty(), "case {id}");
        let err = stderr(&out).to_lowercase();
        assert!(
            err.contains("steam")
                || err.contains("library")
                || err.contains("prefix")
                || err.contains("system")
                || err.contains("symlink"),
            "case {id}: {err}"
        );
        assert_eq!(
            fs::read(env.config_path()).unwrap(),
            before_config,
            "case {id}"
        );
    }

    // A symlink in any component below the library is refused, even when it
    // resolves to a real game folder.
    let outside = env.home.join("Outside Game");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("game.exe"), b"exe\n").unwrap();
    std::os::unix::fs::symlink(&outside, drive_c.join("Linked Game")).unwrap();
    let real_parent = drive_c.join("Real Parent/Game");
    fs::create_dir_all(&real_parent).unwrap();
    fs::write(real_parent.join("game.exe"), b"exe\n").unwrap();
    std::os::unix::fs::symlink("Real Parent", drive_c.join("Linked Parent")).unwrap();
    let real_prefix = library.join("compatdata/5678/pfx/drive_c/Game");
    fs::create_dir_all(&real_prefix).unwrap();
    fs::write(real_prefix.join("game.exe"), b"exe\n").unwrap();
    std::os::unix::fs::symlink("5678", library.join("compatdata/9999")).unwrap();
    for (id, dir) in [
        ("linked-final", drive_c.join("Linked Game")),
        ("linked-parent", drive_c.join("Linked Parent/Game")),
        (
            "linked-compatdata",
            library.join("compatdata/9999/pfx/drive_c/Game"),
        ),
    ] {
        let out = env.ocd(&[
            "game",
            "add",
            id,
            "--name",
            id,
            "--dir",
            arg(&dir),
            "--exe",
            "game.exe",
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(1), "case {id}: {}", stderr(&out));
        assert!(stdout(&out).is_empty(), "case {id}");
        assert_eq!(
            fs::read(env.config_path()).unwrap(),
            before_config,
            "case {id}"
        );
    }
}

#[test]
fn detected_shortcut_in_prefix_game_folder_becomes_pending_and_confirms() {
    let daemon = Daemon::new();
    let prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&prefix);
    let canonical = fs::canonicalize(&game_dir).unwrap();
    let steam_root = daemon.world.home.join(".local/share/Steam");
    write_steam_shortcuts(
        &steam_root,
        "76561198000000999",
        &[ShortcutFixture {
            name: "LEGO Party",
            exe: game_dir.join("LEGO Party.exe"),
            start: game_dir.clone(),
            proton: Some("GE-Proton11-14"),
        }],
    );

    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let games = response.json()["games"].as_array().cloned().unwrap();
    let detected = games
        .iter()
        .find(|game| game["source"] == "local" && game["detected"] == true)
        .cloned()
        .expect("detected prefix game listed");
    assert_eq!(detected["state"], "pending", "{detected}");
    assert_eq!(
        detected["dir"],
        canonical.display().to_string(),
        "{detected}"
    );
    assert_eq!(detected["exe"], "LEGO Party.exe", "{detected}");
    assert_eq!(detected["prefix_installed"], true, "{detected}");
    assert!(detected["reason"].is_null(), "{detected}");
    let detected_id = detected["id"].as_str().unwrap().to_string();
    assert!(!detected_id.contains("76561198000000999"));

    let out = daemon.cli(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let listed = stdout(&out);
    assert!(
        listed.contains(&format!(
            "{detected_id}\tLEGO Party\t{}\tLEGO Party.exe\tGE-Proton11-14\tpending\tdetected\n",
            canonical.display()
        )),
        "{listed}"
    );

    let out = daemon.cli(&[
        "game",
        "confirm",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "confirmed game 'lego-party' (pending test)\n");
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(config.contains("state = \"pending\""), "{config}");
    let response = daemon.slot(1, "GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .all(|game| game["id"] != "lego-party"));
}

#[test]
fn first_launch_seeds_profile_prefix_off_request_path_without_game_or_personal_data() {
    let daemon = Daemon::new_paused();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let source_before = snapshot_tree(&pc_prefix);

    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.pick(1, "a");
    daemon.fake.clear_log();

    let started = Instant::now();
    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "launch request blocked on prefix preparation: {:?}",
        started.elapsed()
    );

    let marker = daemon.pause_marker.clone().expect("pause marker");
    wait_for_path(&marker);
    let game = daemon
        .session_game(1)
        .expect("game opening while prefix is prepared");
    assert_eq!(game["source"], "local", "{game}");
    assert_eq!(game["id"], "lego-party", "{game}");
    assert_eq!(game["state"], "opening", "{game}");
    assert_eq!(game["stage"], "preparing_prefix", "{game}");

    let dest_prefix = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego-party/compatdata");
    assert!(
        !dest_prefix.join("pfx/system.reg").exists(),
        "half prefix became visible before the copy finished"
    );
    assert!(!daemon.has_launch_invocation("lego-party"));

    fs::write(marker.with_extension("release"), b"go\n").unwrap();
    wait_until("launch after prefix seed", || {
        daemon.has_launch_invocation("lego-party")
    });
    wait_until("seeded prefix installed", || {
        dest_prefix.join("pfx/system.reg").is_file()
    });

    assert_eq!(
        fs::read(dest_prefix.join("pfx/system.reg")).unwrap(),
        b"registry data\n"
    );
    assert_eq!(
        fs::read(dest_prefix.join("pfx/user.reg")).unwrap(),
        b"user registry data\n"
    );
    assert_eq!(
        fs::read(dest_prefix.join("pfx/drive_c/windows/system32/kernel32.dll")).unwrap(),
        b"runtime dll\n"
    );
    assert_eq!(
        fs::read(dest_prefix.join("pfx/drive_c/Program Files/Common Files/readme.txt")).unwrap(),
        b"runtime component\n"
    );
    let dosdevices = dest_prefix.join("pfx/dosdevices/c:");
    assert!(fs::symlink_metadata(&dosdevices)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(read_link(&dosdevices), PathBuf::from("../drive_c"));

    let link = dest_prefix.join("pfx/drive_c/Program Files/LEGO Party");
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "game folder was not replaced by a link"
    );
    assert_eq!(read_link(&link), PathBuf::from("/games/lego-party"));
    assert!(!find_regular_file_with_content(
        &dest_prefix,
        b"game secret data\n"
    ));
    assert!(!find_regular_file_with_content(
        &dest_prefix,
        b"game exe bytes\n"
    ));

    // Personal data under drive_c/users is not copied.
    let users = dest_prefix.join("pfx/drive_c/users");
    assert!(users.is_dir());
    assert_eq!(
        fs::read_dir(&users).unwrap().count(),
        0,
        "users data copied"
    );
    for personal in [
        "Documents/save.doc",
        "Saved Games/LEGO/save.sav",
        "AppData/Local/game/config.ini",
        "other.txt",
    ] {
        assert!(
            !dest_prefix
                .join("pfx/drive_c/users/steamuser")
                .join(personal)
                .exists(),
            "personal data copied: {personal}"
        );
    }
    for content in [
        b"personal document\n".as_slice(),
        b"personal saved game\n".as_slice(),
        b"personal app data\n".as_slice(),
        b"other personal file\n".as_slice(),
        b"pc steam login\n".as_slice(),
    ] {
        assert!(
            !find_regular_file_with_content(&dest_prefix, content),
            "personal content copied: {:?}",
            String::from_utf8_lossy(content)
        );
    }
    let marker_file = daemon.data_dir.join("profiles/a/.steamapps-v2");
    assert_eq!(
        fs::symlink_metadata(&marker_file)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    // The real PC library prefix was only read: bytes and metadata unchanged.
    assert_eq!(snapshot_tree(&pc_prefix), source_before);
}

#[test]
fn existing_profile_prefix_is_never_overwritten_and_pc_prefix_in_use_is_refused() {
    let daemon = Daemon::new();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let source_before = snapshot_tree(&pc_prefix);

    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.pick(1, "a");

    let existing = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego-party/compatdata/pfx/mine.txt");
    fs::create_dir_all(existing.parent().unwrap()).unwrap();
    fs::write(&existing, b"keep me\n").unwrap();
    daemon.fake.clear_log();
    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    wait_until("launch with existing prefix", || {
        daemon.has_launch_invocation("lego-party")
    });
    assert_eq!(fs::read(&existing).unwrap(), b"keep me\n");
    assert!(
        !existing.parent().unwrap().join("system.reg").exists(),
        "existing profile prefix was overwritten"
    );
    assert!(
        !existing
            .parent()
            .unwrap()
            .join("drive_c/Program Files/LEGO Party")
            .exists(),
        "existing profile prefix was overwritten"
    );

    // Release profile A, then use profile B while a process on the PC really
    // uses the prefix.
    let response = daemon.admin("DELETE", "/consoles/1/profile", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let response = daemon.admin("POST", "/consoles/1/profile", Some(r#"{"profile":"b"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    let mut holder = daemon
        .world
        .command("sh")
        .arg("-c")
        .arg(format!(
            "WINEPREFIX='{}' exec sleep 30",
            pc_prefix.join("pfx").display()
        ))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn prefix user");
    daemon.fake.clear_log();
    let config_before = fs::read(daemon.world.config_path()).unwrap();
    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    let _ = holder.kill();
    let _ = holder.wait();
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(
        response.json()["error"]["code"],
        "game_running_on_pc",
        "{}",
        response.body
    );
    let message = response.json()["error"]["message"]
        .as_str()
        .unwrap()
        .to_lowercase();
    assert!(
        message.contains("running on the pc")
            || message.contains("using")
            || message.contains("prefix"),
        "{message}"
    );
    assert!(
        message.contains("close") || message.contains("clos") || message.contains("cierr"),
        "{message}"
    );
    let dest_b = daemon
        .data_dir
        .join("profiles/b/lib-upper/local/lego-party/compatdata");
    assert!(!dest_b.join("pfx/system.reg").exists());
    assert!(!daemon.has_launch_invocation("lego-party"));
    assert_eq!(fs::read(daemon.world.config_path()).unwrap(), config_before);
    assert!(
        daemon.session_game(1).is_none(),
        "refusal left a game state"
    );

    // Once the PC process is gone, profile B gets its own fresh seed and
    // profile A keeps its existing prefix.
    daemon.fake.clear_log();
    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    wait_until("profile B seeded and launched", || {
        daemon.has_launch_invocation("lego-party") && dest_b.join("pfx/system.reg").is_file()
    });
    assert_eq!(
        fs::read(dest_b.join("pfx/system.reg")).unwrap(),
        b"registry data\n"
    );
    assert_eq!(
        read_link(&dest_b.join("pfx/drive_c/Program Files/LEGO Party")),
        PathBuf::from("/games/lego-party")
    );
    assert!(!find_regular_file_with_content(
        &dest_b,
        b"personal saved game\n"
    ));
    assert_eq!(fs::read(&existing).unwrap(), b"keep me\n");
    assert!(
        !existing.parent().unwrap().join("system.reg").exists(),
        "profile A prefix changed while seeding profile B"
    );
    assert_eq!(snapshot_tree(&pc_prefix), source_before);
}

#[test]
fn insufficient_space_refuses_before_creating_anything() {
    let daemon = Daemon::new_with_env(&[("OCD_TEST_IMPORT_AVAILABLE_BYTES", "1")]);
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let source_before = snapshot_tree(&pc_prefix);
    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.pick(1, "a");
    daemon.fake.clear_log();
    let config_before = fs::read(daemon.world.config_path()).unwrap();

    let response = daemon.admin(
        "POST",
        "/consoles/1/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(response.status, 507, "{}", response.body);
    assert_eq!(
        response.json()["error"]["code"],
        "insufficient_space",
        "{}",
        response.body
    );
    let message = response.json()["error"]["message"]
        .as_str()
        .unwrap()
        .to_lowercase();
    assert!(message.contains("space"), "{message}");

    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(response.status, 507, "{}", response.body);
    assert_eq!(
        response.json()["error"]["code"],
        "insufficient_space",
        "{}",
        response.body
    );
    assert!(!daemon.has_launch_invocation("lego-party"));
    assert!(daemon.session_game(1).is_none());
    let dest_parent = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego-party");
    assert!(!dest_parent.join("compatdata/pfx").exists());
    assert!(!dest_parent
        .read_dir()
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false));
    assert_eq!(fs::read(daemon.world.config_path()).unwrap(), config_before);
    assert_eq!(snapshot_tree(&pc_prefix), source_before);
}

#[test]
fn disk_failure_during_seed_leaves_no_half_prefix_or_temp_sibling() {
    let daemon = Daemon::new_with_env(&[("OCD_TEST_IMPORT_FAIL_AFTER_ENTRIES", "2")]);
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let source_before = snapshot_tree(&pc_prefix);
    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.pick(1, "a");
    daemon.fake.clear_log();

    let response = daemon.admin(
        "POST",
        "/consoles/1/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    wait_until("failed preparation clears game", || {
        daemon.session_game(1).is_none()
    });
    let dest_parent = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego-party");
    assert!(!dest_parent.join("compatdata/pfx").exists());
    let leftovers: Vec<_> = fs::read_dir(&dest_parent)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".oc-import-"))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "temporary copy left behind: {leftovers:?}"
    );
    assert!(!daemon.has_launch_invocation("lego-party"));
    assert_eq!(snapshot_tree(&pc_prefix), source_before);
}

#[test]
fn explicit_import_for_prefix_game_copies_saves_skips_game_folder_and_links_it() {
    let daemon = Daemon::new();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let source_before = snapshot_tree(&pc_prefix);
    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    let body = json!({
        "source": "local",
        "id": "lego-party",
        "from": pc_prefix,
        "replace": false,
    })
    .to_string();
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(&body));
    assert_eq!(response.status, 200, "{}", response.body);
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego-party/compatdata");
    assert_eq!(
        fs::read(dest.join("pfx/system.reg")).unwrap(),
        b"registry data\n"
    );
    assert_eq!(
        fs::read(dest.join("pfx/drive_c/users/steamuser/Documents/save.doc")).unwrap(),
        b"personal document\n"
    );
    assert_eq!(
        fs::read(dest.join("pfx/drive_c/users/steamuser/Saved Games/LEGO/save.sav")).unwrap(),
        b"personal saved game\n"
    );
    assert_eq!(
        fs::read(dest.join("pfx/drive_c/users/steamuser/AppData/Local/game/config.ini")).unwrap(),
        b"personal app data\n"
    );
    let link = dest.join("pfx/drive_c/Program Files/LEGO Party");
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(read_link(&link), PathBuf::from("/games/lego-party"));
    assert!(!find_regular_file_with_content(
        &dest,
        b"game secret data\n"
    ));
    assert!(!find_regular_file_with_content(&dest, b"game exe bytes\n"));
    assert!(!find_regular_file_with_content(&dest, b"pc steam login\n"));
    assert_eq!(snapshot_tree(&pc_prefix), source_before);
}

#[test]
fn first_test_launch_also_seeds_the_profile_prefix_and_can_be_approved() {
    let daemon = Daemon::new();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let source_before = snapshot_tree(&pc_prefix);
    let out = daemon.cli(&[
        "game",
        "confirm",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.fake.clear_log();
    let response = daemon.admin(
        "POST",
        "/consoles/1/games/lego-party/test",
        Some(r#"{"profile":"a"}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(
        response.json()["test_launch"]["id"],
        "lego-party",
        "{}",
        response.body
    );
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego-party/compatdata");
    assert_eq!(
        fs::read(dest.join("pfx/system.reg")).unwrap(),
        b"registry data\n"
    );
    assert_eq!(
        read_link(&dest.join("pfx/drive_c/Program Files/LEGO Party")),
        PathBuf::from("/games/lego-party")
    );
    assert!(!find_regular_file_with_content(
        &dest,
        b"game secret data\n"
    ));
    assert!(!find_regular_file_with_content(
        &dest,
        b"personal saved game\n"
    ));
    assert!(daemon.has_launch_invocation("lego-party"));
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(config.contains("test_launched = true"), "{config}");
    let out = daemon.cli(&["game", "test-ok", "lego-party"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "game 'lego-party' is ready\n");
    assert_eq!(snapshot_tree(&pc_prefix), source_before);
}

#[test]
fn cancel_and_relaunch_during_prefix_seed_installs_complete_prefix_and_launches() {
    for delay_ms in [20u64, 60, 120, 250] {
        let daemon = Daemon::new();
        let pc_prefix = daemon.library.join("compatdata/4321");
        let game_dir = populate_pc_prefix(&pc_prefix);
        let drive_c = pc_prefix.join("pfx/drive_c");
        for dir_index in 0..60 {
            let dir = drive_c.join(format!("windows/bulk{dir_index}"));
            fs::create_dir_all(&dir).unwrap();
            for file_index in 0..100 {
                fs::write(dir.join(format!("f{file_index}.dll")), b"data\n").unwrap();
            }
        }
        let out = daemon.cli(&[
            "game",
            "add",
            "lego-party",
            "--name",
            "LEGO Party",
            "--dir",
            arg(&game_dir),
            "--exe",
            "LEGO Party.exe",
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        daemon.start_console(1);
        daemon.pick(1, "a");

        let first = daemon.slot(
            1,
            "POST",
            "/session/launch",
            Some(r#"{"source":"local","id":"lego-party"}"#),
        );
        assert_eq!(first.status, 200, "delay {delay_ms}: {}", first.body);
        std::thread::sleep(Duration::from_millis(delay_ms));
        let closed = daemon.slot(1, "POST", "/session/close-game", None);
        assert_eq!(closed.status, 200, "delay {delay_ms}: {}", closed.body);

        daemon.fake.clear_log();
        let second = daemon.slot(
            1,
            "POST",
            "/session/launch",
            Some(r#"{"source":"local","id":"lego-party"}"#),
        );
        assert_eq!(second.status, 200, "delay {delay_ms}: {}", second.body);

        let dest_prefix = daemon
            .data_dir
            .join("profiles/a/lib-upper/local/lego-party/compatdata");
        wait_until(&format!("seeded prefix installed delay {delay_ms}"), || {
            dest_prefix.join("pfx/system.reg").is_file()
        });
        wait_until(&format!("launch after relaunch delay {delay_ms}"), || {
            daemon.has_launch_invocation("lego-party")
        });
        let mut installed_files = 0usize;
        for dir_index in 0..60 {
            let dir = dest_prefix.join(format!("pfx/drive_c/windows/bulk{dir_index}"));
            for file_index in 0..100 {
                assert!(
                    dir.join(format!("f{file_index}.dll")).is_file(),
                    "delay {delay_ms}: missing {dir_index}/{file_index}"
                );
                installed_files += 1;
            }
        }
        assert_eq!(installed_files, 6000, "delay {delay_ms}");
        assert_eq!(
            read_link(&dest_prefix.join("pfx/drive_c/Program Files/LEGO Party")),
            PathBuf::from("/games/lego-party"),
            "delay {delay_ms}"
        );
        let temp_root = daemon.data_dir.join("profiles/a/.oc-prefix-tmp");
        let leftovers: Vec<_> = fs::read_dir(&temp_root)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            leftovers.is_empty(),
            "delay {delay_ms}: temporary copy left behind: {leftovers:?}"
        );
    }
}

#[test]
fn paused_prefix_copy_is_hidden_from_the_slot_and_symlink_swaps_never_write_outside() {
    for component in ["local-id", "compatdata"] {
        let daemon = Daemon::new_paused();
        let pc_prefix = daemon.library.join("compatdata/4321");
        let game_dir = populate_pc_prefix(&pc_prefix);
        let outside = daemon
            .world
            .temp
            .path()
            .join(format!("outside-{component}"));
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("sentinel"), b"keep me\n").unwrap();
        let outside_before = snapshot_tree(&outside);

        let out = daemon.cli(&[
            "game",
            "add",
            "lego-party",
            "--name",
            "LEGO Party",
            "--dir",
            arg(&game_dir),
            "--exe",
            "LEGO Party.exe",
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        daemon.start_console(1);
        daemon.pick(1, "a");
        let launched = daemon.slot(
            1,
            "POST",
            "/session/launch",
            Some(r#"{"source":"local","id":"lego-party"}"#),
        );
        assert_eq!(launched.status, 200, "{}", launched.body);
        let marker = daemon.pause_marker.clone().expect("pause marker");
        wait_for_path(&marker);

        let dest_parent = daemon
            .data_dir
            .join("profiles/a/lib-upper/local/lego-party");
        let visible: Vec<String> = fs::read_dir(&dest_parent)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            visible.is_empty(),
            "{component}: partial prefix visible in the slot view: {visible:?}"
        );
        match component {
            "local-id" => {
                fs::remove_dir(&dest_parent).unwrap();
                std::os::unix::fs::symlink(&outside, &dest_parent).unwrap();
            }
            "compatdata" => {
                std::os::unix::fs::symlink(&outside, dest_parent.join("compatdata")).unwrap();
            }
            _ => unreachable!(),
        }
        fs::write(marker.with_extension("release"), b"go\n").unwrap();
        wait_until(&format!("failed seed clears game ({component})"), || {
            daemon.session_game(1).is_none()
        });
        assert_eq!(
            snapshot_tree(&outside),
            outside_before,
            "{component}: outside directory changed"
        );
        let temp_root = daemon.data_dir.join("profiles/a/.oc-prefix-tmp");
        let leftovers: Vec<_> = fs::read_dir(&temp_root)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            leftovers.is_empty(),
            "{component}: temporary copy left behind: {leftovers:?}"
        );
    }
}

#[test]
fn container_contract_version_is_five() {
    assert_eq!(ocd::CONTAINER_CONTRACT_VERSION, "5");
    let containerfile =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../images/console/Containerfile");
    let text = fs::read_to_string(&containerfile).expect("read Containerfile");
    assert!(
        text.contains("ENV OC_IMAGE_CONTRACT=5"),
        "Containerfile ENV contract is not 5"
    );
    assert!(
        text.contains("LABEL open-console.contract=\"5\""),
        "Containerfile LABEL contract is not 5"
    );
}

#[test]
fn prefix_import_saves_fails_when_game_folder_validation_errors_instead_of_copying_it() {
    let daemon = Daemon::new();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    fs::remove_dir_all(&game_dir).unwrap();
    let body = json!({
        "source": "local",
        "id": "lego-party",
        "from": pc_prefix,
        "replace": false,
    })
    .to_string();
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(&body));
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(
        response.json()["error"]["code"],
        "invalid_saves_path",
        "{}",
        response.body
    );
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego-party/compatdata");
    assert!(
        !dest.exists(),
        "invalid prefix game folder must not fall back to copying the whole prefix"
    );
}

#[test]
fn free_space_check_cleans_stale_hidden_seed_temps_first() {
    let daemon = Daemon::new_with_env(&[("OCD_TEST_IMPORT_AVAILABLE_BYTES", "1")]);
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.pick(1, "a");
    let temp_root = daemon.data_dir.join("profiles/a/.oc-prefix-tmp");
    let stale = temp_root.join(".oc-import-local-lego-party-new-4242-123456-0");
    fs::create_dir_all(&stale).unwrap();
    fs::write(stale.join("partial"), vec![0u8; 4096]).unwrap();
    let other_game = temp_root.join(".oc-import-local-lego-party-extra-new-4242-123457-0");
    fs::create_dir_all(&other_game).unwrap();
    fs::write(other_game.join("live"), b"another game's temp\n").unwrap();
    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(response.status, 507, "{}", response.body);
    assert_eq!(
        response.json()["error"]["code"],
        "insufficient_space",
        "{}",
        response.body
    );
    assert!(
        fs::symlink_metadata(&stale).is_err(),
        "stale hidden temp was not cleaned before the free-space check"
    );
    assert!(
        fs::symlink_metadata(&other_game).is_ok(),
        "cleanup for lego-party deleted another local game's live temp"
    );
    assert_eq!(
        fs::read(other_game.join("live")).unwrap(),
        b"another game's temp\n"
    );
}

#[test]
fn failed_release_switch_or_stop_during_preparing_keeps_a_job_behind_opening_game() {
    for operation in ["release", "switch", "stop"] {
        let daemon = Daemon::new_paused();
        let pc_prefix = daemon.library.join("compatdata/4321");
        let game_dir = populate_pc_prefix(&pc_prefix);
        let out = daemon.cli(&[
            "game",
            "add",
            "lego-party",
            "--name",
            "LEGO Party",
            "--dir",
            arg(&game_dir),
            "--exe",
            "LEGO Party.exe",
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        daemon.start_console(1);
        daemon.pick(1, "a");
        let launched = daemon.slot(
            1,
            "POST",
            "/session/launch",
            Some(r#"{"source":"local","id":"lego-party"}"#),
        );
        assert_eq!(launched.status, 200, "{}", launched.body);
        let marker = daemon.pause_marker.clone().expect("pause marker");
        wait_for_path(&marker);
        match operation {
            "release" => daemon.fake.set("oc-profile.stop.rc", "1"),
            "switch" => daemon.fake.set("oc-profile.stop.rc", "1"),
            "stop" => {
                daemon.fake.set("stop.rc", "1");
                daemon.fake.set("rm.rc", "1");
                daemon.fake.set("container-exists.rc", "2");
            }
            _ => unreachable!(),
        }
        let failed = match operation {
            "release" => daemon.admin("DELETE", "/consoles/1/profile", None),
            "switch" => daemon.admin("POST", "/consoles/1/profile", Some(r#"{"profile":"b"}"#)),
            "stop" => daemon.admin("POST", "/consoles/1/stop", None),
            _ => unreachable!(),
        };
        assert_ne!(failed.status, 200, "{operation}: {}", failed.body);
        let game = daemon
            .session_game(1)
            .unwrap_or_else(|| panic!("{operation} left no game behind"));
        assert_eq!(game["state"], "opening", "{operation}: {game}");
        assert_eq!(game["stage"], "preparing_prefix", "{operation}: {game}");
        daemon.fake.clear("oc-profile.stop.rc");
        daemon.fake.clear("stop.rc");
        daemon.fake.clear("rm.rc");
        daemon.fake.clear("container-exists.rc");
        fs::write(marker.with_extension("release"), b"go\n").unwrap();
        wait_until(&format!("launch after failed {operation}"), || {
            daemon.has_launch_invocation("lego-party")
        });
        let dest_prefix = daemon
            .data_dir
            .join("profiles/a/lib-upper/local/lego-party/compatdata");
        wait_until(
            &format!("prefix installed after failed {operation}"),
            || dest_prefix.join("pfx/system.reg").is_file(),
        );
    }
}

#[test]
fn daemon_restart_mid_seed_leaves_no_half_prefix_and_next_launch_seeds_again() {
    let mut daemon = Daemon::new_paused();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.pick(1, "a");
    let launched = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let marker = daemon.pause_marker.clone().expect("pause marker");
    wait_for_path(&marker);
    let dest_prefix = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego-party/compatdata");
    assert!(!dest_prefix.exists());

    daemon.fake.set("ps.out", "1\n");
    daemon.respawn();
    assert!(
        !dest_prefix.exists(),
        "restart during seed left a half-installed prefix"
    );
    let pick = daemon.admin("POST", "/consoles/1/profile", Some(r#"{"profile":"a"}"#));
    assert!(pick.status == 200 || pick.status == 409, "{}", pick.body);
    daemon.fake.clear_log();
    let relaunched = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(relaunched.status, 200, "{}", relaunched.body);
    wait_until("reseeded prefix after daemon restart", || {
        dest_prefix.join("pfx/system.reg").is_file() && daemon.has_launch_invocation("lego-party")
    });
    assert_eq!(
        fs::read(dest_prefix.join("pfx/system.reg")).unwrap(),
        b"registry data\n"
    );
    let temp_root = daemon.data_dir.join("profiles/a/.oc-prefix-tmp");
    let leftovers: Vec<_> = fs::read_dir(&temp_root)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "stale hidden temp left after restart: {leftovers:?}"
    );
}

fn retry_fd(mut call: impl FnMut() -> libc::c_int) -> std::io::Result<libc::c_int> {
    loop {
        let fd = call();
        if fd >= 0 {
            return Ok(fd);
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

fn retry_rc(mut call: impl FnMut() -> libc::c_int) -> std::io::Result<()> {
    loop {
        let rc = call();
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

fn create_deep_chain(parent: &Path, root_name: &str, depth: usize) -> std::io::Result<()> {
    fs::create_dir_all(parent)?;
    let parent_c = CString::new(parent.to_str().unwrap()).unwrap();
    let parent_fd = retry_fd(|| unsafe {
        libc::open(
            parent_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    })?;
    let root_c = CString::new(root_name).unwrap();
    let mk = |dir: libc::c_int, name: &str| -> std::io::Result<()> {
        let c = CString::new(name).unwrap();
        retry_rc(|| unsafe { libc::mkdirat(dir, c.as_ptr(), 0o700) })
    };
    if let Err(err) = mk(parent_fd, root_name) {
        unsafe { libc::close(parent_fd) };
        return Err(err);
    }
    let mut cur = match retry_fd(|| unsafe {
        libc::openat(
            parent_fd,
            root_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    }) {
        Ok(fd) => fd,
        Err(err) => {
            unsafe { libc::close(parent_fd) };
            return Err(err);
        }
    };
    unsafe { libc::close(parent_fd) };
    for _ in 0..depth {
        if let Err(err) = mk(cur, "d") {
            unsafe { libc::close(cur) };
            return Err(err);
        }
        let next = match retry_fd(|| unsafe {
            libc::openat(
                cur,
                CString::new("d").unwrap().as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        }) {
            Ok(fd) => fd,
            Err(err) => {
                unsafe { libc::close(cur) };
                return Err(err);
            }
        };
        unsafe { libc::close(cur) };
        cur = next;
    }
    unsafe { libc::close(cur) };
    Ok(())
}

fn remove_deep_chain(parent: &Path, root_name: &str) -> std::io::Result<()> {
    let parent_c = match CString::new(parent.to_str().unwrap()) {
        Ok(value) => value,
        Err(_) => return Ok(()),
    };
    let parent_fd = match retry_fd(|| unsafe {
        libc::open(
            parent_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    }) {
        Ok(fd) => fd,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let root_c = CString::new(root_name).unwrap();
    let mut cur = match retry_fd(|| unsafe {
        libc::openat(
            parent_fd,
            root_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    }) {
        Ok(fd) => fd,
        Err(err)
            if matches!(
                err.raw_os_error(),
                Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP)
            ) =>
        {
            let _ = retry_rc(|| unsafe { libc::unlinkat(parent_fd, root_c.as_ptr(), 0) });
            unsafe { libc::close(parent_fd) };
            return Ok(());
        }
        Err(err) => {
            unsafe { libc::close(parent_fd) };
            return Err(err);
        }
    };
    let mut root_stat: libc::stat = unsafe { std::mem::zeroed() };
    retry_rc(|| unsafe { libc::fstat(cur, &mut root_stat) })?;
    let d_c = CString::new("d").unwrap();
    loop {
        match retry_fd(|| unsafe {
            libc::openat(
                cur,
                d_c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        }) {
            Ok(next) => {
                unsafe { libc::close(cur) };
                cur = next;
            }
            Err(err)
                if matches!(
                    err.raw_os_error(),
                    Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP)
                ) =>
            {
                break;
            }
            Err(err) => {
                unsafe { libc::close(cur) };
                unsafe { libc::close(parent_fd) };
                return Err(err);
            }
        }
    }
    loop {
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        retry_rc(|| unsafe { libc::fstat(cur, &mut stat) })?;
        if stat.st_dev == root_stat.st_dev && stat.st_ino == root_stat.st_ino {
            unsafe { libc::close(cur) };
            let rc = unsafe { libc::unlinkat(parent_fd, root_c.as_ptr(), libc::AT_REMOVEDIR) };
            let err = if rc != 0 {
                Some(std::io::Error::last_os_error())
            } else {
                None
            };
            unsafe { libc::close(parent_fd) };
            if let Some(err) = err {
                if !matches!(
                    err.raw_os_error(),
                    Some(libc::ENOENT | libc::ENOTEMPTY | libc::EEXIST)
                ) {
                    return Err(err);
                }
            }
            return Ok(());
        }
        let dotdot = CString::new("..").unwrap();
        let parent_of_cur = retry_fd(|| unsafe {
            libc::openat(
                cur,
                dotdot.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        })?;
        unsafe { libc::close(cur) };
        let rc = unsafe { libc::unlinkat(parent_of_cur, d_c.as_ptr(), libc::AT_REMOVEDIR) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::NotFound {
                unsafe { libc::close(parent_of_cur) };
                unsafe { libc::close(parent_fd) };
                return Err(err);
            }
        }
        cur = parent_of_cur;
    }
}

fn cleanup_deep_candidates(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    let names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .filter(|name| {
            name == "compatdata"
                || name.starts_with("compatdata.old-")
                || name.starts_with(".oc-import-")
        })
        .collect();
    for name in names {
        let _ = remove_deep_chain(parent, &name);
    }
}

struct DeepTreeGuard {
    parent: PathBuf,
}

impl Drop for DeepTreeGuard {
    fn drop(&mut self) {
        cleanup_deep_candidates(&self.parent);
    }
}

fn drop_http_request(socket: &Path, request: &str, delay: Duration) {
    let mut stream = UnixStream::connect(socket).expect("connect slot socket");
    stream.write_all(request.as_bytes()).expect("write request");
    stream.flush().expect("flush request");
    std::thread::sleep(delay);
    drop(stream);
}

#[test]
fn disconnected_launch_client_never_wedges_the_console_or_prefix_seed() {
    let daemon = Daemon::new();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let drive_c = pc_prefix.join("pfx/drive_c");
    for dir_index in 0..300 {
        let dir = drive_c.join(format!("windows/many{dir_index}"));
        fs::create_dir_all(&dir).unwrap();
        for file_index in 0..100 {
            fs::write(dir.join(format!("f{file_index}.dll")), b"x\n").unwrap();
        }
    }
    let game_ids: Vec<String> = (0..5).map(|index| format!("lego-{index}")).collect();
    for id in &game_ids {
        let out = daemon.cli(&[
            "game",
            "add",
            id,
            "--name",
            id,
            "--dir",
            arg(&game_dir),
            "--exe",
            "LEGO Party.exe",
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(0), "{id}: {}", stderr(&out));
    }
    daemon.start_console(1);
    daemon.pick(1, "a");
    for (index, delay_ms) in [0u64, 5, 30, 100].into_iter().enumerate() {
        if index > 0 {
            daemon.start_console(1);
            daemon.pick(1, "a");
        }
        let id = &game_ids[index];
        let body = format!(r#"{{"source":"local","id":"{id}"}}"#);
        let request = format!(
            "POST /session/launch HTTP/1.1\r\nHost: ocd\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        drop_http_request(
            &daemon.world.slot_socket(1),
            &request,
            Duration::from_millis(delay_ms),
        );
        let started = Instant::now();
        let stop = raw_http(
            &daemon.world.admin_socket(),
            "POST",
            "/consoles/1/stop",
            None,
            Some(Duration::from_secs(10)),
        )
        .unwrap_or_else(|err| panic!("stop after {delay_ms} ms did not answer in 10 s: {err}"));
        assert_eq!(stop.status, 200, "delay {delay_ms}: {}", stop.body);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "delay {delay_ms}: stop took {:?}",
            started.elapsed()
        );
    }
    daemon.start_console(1);
    daemon.pick(1, "a");
    daemon.fake.clear_log();
    let final_id = &game_ids[4];
    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(&format!(r#"{{"source":"local","id":"{final_id}"}}"#)),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let dest_prefix = daemon
        .data_dir
        .join(format!("profiles/a/lib-upper/local/{final_id}/compatdata"));
    wait_until_for(
        "new launch after disconnected clients",
        Duration::from_secs(60),
        || dest_prefix.join("pfx/system.reg").is_file() && daemon.has_launch_invocation(final_id),
    );
    assert_eq!(
        daemon.admin("GET", "/consoles", None).status,
        200,
        "daemon must stay alive"
    );
}

#[test]
fn deep_stale_temp_does_not_crash_daemon_on_launch() {
    let daemon = Daemon::new();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.pick(1, "a");
    let profile_dir = daemon.data_dir.join("profiles/a");
    fs::create_dir_all(&profile_dir).unwrap();
    let marker = profile_dir.join(".steamapps-v2");
    fs::write(&marker, b"").unwrap();
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
    let dest_parent = profile_dir.join("lib-upper/local/lego-party");
    fs::create_dir_all(&dest_parent).unwrap();
    let guard = DeepTreeGuard {
        parent: dest_parent.clone(),
    };
    let stale = ".oc-import-compatdata-new-9-9-0";
    create_deep_chain(&dest_parent, stale, 60_000).unwrap();
    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let start = Instant::now();
    wait_until_for(
        "deep stale temp removed and prefix installed",
        Duration::from_secs(60),
        || {
            fs::symlink_metadata(dest_parent.join(stale)).is_err()
                && dest_parent.join("compatdata/pfx/system.reg").is_file()
        },
    );
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(30),
        "removing 60,000 nested directories took {elapsed:?}"
    );
    let consoles = daemon.admin("GET", "/consoles", None);
    assert_eq!(consoles.status, 200, "{}", consoles.body);
    drop(guard);
}

#[test]
fn deep_existing_compatdata_replaced_by_import_saves_does_not_crash_daemon() {
    let daemon = Daemon::new();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let profile_dir = daemon.data_dir.join("profiles/a");
    fs::create_dir_all(&profile_dir).unwrap();
    let marker = profile_dir.join(".steamapps-v2");
    fs::write(&marker, b"").unwrap();
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
    let dest_parent = profile_dir.join("lib-upper/local/lego-party");
    fs::create_dir_all(&dest_parent).unwrap();
    let guard = DeepTreeGuard {
        parent: dest_parent.clone(),
    };
    create_deep_chain(&dest_parent, "compatdata", 20_000).unwrap();
    let body = json!({
        "source": "local",
        "id": "lego-party",
        "from": pc_prefix,
        "replace": true,
    })
    .to_string();
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(&body));
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(
        fs::read(dest_parent.join("compatdata/pfx/system.reg")).unwrap(),
        b"registry data\n"
    );
    let entries: Vec<String> = fs::read_dir(&dest_parent)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        entries
            .iter()
            .any(|name| name.starts_with("compatdata.old-")),
        "{entries:?}"
    );
    let consoles = daemon.admin("GET", "/consoles", None);
    assert_eq!(consoles.status, 200, "{}", consoles.body);
    drop(guard);
}

#[test]
fn contract_four_running_console_refuses_prefix_seed_and_reports_image_outdated() {
    let daemon = Daemon::new();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    let label = daemon
        .fake
        .control
        .join("containers/open-console-1/labels/open-console.contract");
    fs::write(&label, b"4").unwrap();
    daemon.fake.set("ps.out", "1\n");
    daemon.fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false}"#,
    );
    let mut daemon = daemon;
    daemon.respawn();
    let consoles = daemon.admin("GET", "/consoles", None);
    assert_eq!(consoles.status, 200, "{}", consoles.body);
    let entry = consoles.json()["consoles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["index"] == 1)
        .cloned()
        .expect("console 1 listed");
    assert_eq!(entry["running"], true, "{entry}");
    assert_eq!(entry["image_outdated"], true, "{entry}");
    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(
        response.json()["error"]["code"],
        "contract_mismatch",
        "{}",
        response.body
    );
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego-party");
    assert!(
        !dest.join("compatdata").exists() && !dest.join("compatdata/pfx").exists(),
        "contract refusal must happen before seeding"
    );
    assert!(!daemon.has_launch_invocation("lego-party"));
}

#[test]
fn launching_a_different_mounted_game_while_one_is_seeding_is_refused() {
    let daemon = Daemon::new_paused();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    for id in ["lego-a", "lego-b"] {
        let out = daemon.cli(&[
            "game",
            "add",
            id,
            "--name",
            id,
            "--dir",
            arg(&game_dir),
            "--exe",
            "LEGO Party.exe",
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(0), "{id}: {}", stderr(&out));
    }
    daemon.start_console(1);
    daemon.pick(1, "a");
    let first = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-a"}"#),
    );
    assert_eq!(first.status, 200, "{}", first.body);
    let marker = daemon.pause_marker.clone().expect("pause marker");
    wait_for_path(&marker);
    let second = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-b"}"#),
    );
    assert_eq!(second.status, 409, "{}", second.body);
    assert_eq!(
        second.json()["error"]["code"],
        "game_running",
        "{}",
        second.body
    );
    let second_prefix = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego-b/compatdata");
    assert!(!second_prefix.exists());
    fs::write(marker.with_extension("release"), b"go\n").unwrap();
    wait_until("first game launches after refusal", || {
        daemon.has_launch_invocation("lego-a")
    });
    assert!(!second_prefix.exists());
}

fn add_ext_game(daemon: &Daemon) {
    let dir = daemon.world.temp.path().join("ext-game");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("ext.exe"), b"exe").unwrap();
    let out = daemon.cli(&[
        "game",
        "add",
        "ext",
        "--name",
        "ext",
        "--dir",
        arg(&dir),
        "--exe",
        "ext.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn hung_launch_exec_on_one_console_does_not_block_another_console() {
    let daemon = Daemon::new();
    add_ext_game(&daemon);
    let added = daemon.admin(
        "POST",
        "/config/consoles",
        Some(r#"{"index":2,"name":"two","port":29089}"#),
    );
    assert_eq!(added.status, 200, "{}", added.body);
    assert_eq!(added.json()["console"]["index"], 2, "{}", added.body);
    wait_for_path(&daemon.world.slot_socket(2));
    daemon.start_console(1);
    daemon.start_console(2);
    daemon.pick(1, "a");
    daemon.pick(2, "b");
    daemon.fake.set("exec.sleep", "20");
    let socket_1 = daemon.world.slot_socket(1);
    let launch_1 = std::thread::spawn(move || {
        raw_http(
            &socket_1,
            "POST",
            "/session/launch",
            Some(r#"{"source":"local","id":"ext"}"#),
            Some(Duration::from_secs(60)),
        )
        .expect("console 1 launch")
    });
    wait_until("console 1 launch exec started", || {
        daemon.has_launch_invocation("ext")
    });
    std::thread::sleep(Duration::from_millis(500));
    daemon.fake.clear("exec.sleep");
    let launch_2 = raw_http(
        &daemon.world.slot_socket(2),
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"ext"}"#),
        Some(Duration::from_secs(8)),
    )
    .expect("console 2 launch must answer while console 1 exec hangs");
    assert_eq!(launch_2.status, 200, "{}", launch_2.body);
    let stop = raw_http(
        &daemon.world.admin_socket(),
        "POST",
        "/consoles/2/stop",
        None,
        Some(Duration::from_secs(10)),
    )
    .expect("console 2 stop must answer while console 1 exec hangs");
    assert_eq!(stop.status, 200, "{}", stop.body);
    let launch_1 = launch_1.join().expect("console 1 launch thread");
    assert_eq!(launch_1.status, 200, "{}", launch_1.body);
}

#[test]
fn sigterm_while_launch_exec_hangs_exits_within_bound() {
    let mut daemon = Daemon::new();
    add_ext_game(&daemon);
    daemon.start_console(1);
    daemon.pick(1, "a");
    daemon.fake.set("exec.sleep", "8");
    let socket = daemon.world.slot_socket(1);
    let launch = std::thread::spawn(move || {
        // The daemon exits mid-request, so an empty reply is expected here.
        let _ = std::panic::catch_unwind(|| {
            raw_http(
                &socket,
                "POST",
                "/session/launch",
                Some(r#"{"source":"local","id":"ext"}"#),
                Some(Duration::from_secs(60)),
            )
        });
    });
    wait_until("launch exec started", || {
        daemon.has_launch_invocation("ext")
    });
    let started = Instant::now();
    daemon._child.signal(libc::SIGTERM);
    let status = daemon
        ._child
        .wait_exit_for(Duration::from_secs(8))
        .expect("daemon did not exit after SIGTERM while a launch exec hung");
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "shutdown took {:?}",
        started.elapsed()
    );
    assert!(
        status.code() == Some(0) || status.code().is_none(),
        "unexpected exit status {status:?}"
    );
    launch.join().expect("launch thread");
    let remaining = Duration::from_secs(9).saturating_sub(started.elapsed());
    std::thread::sleep(remaining);
}

#[test]
fn sigterm_with_prefix_copy_paused_never_launches_and_leaves_no_half_prefix() {
    for stage in ["copy", "after-copy"] {
        let mut daemon = Daemon::new_paused_stage(stage);
        let pc_prefix = daemon.library.join("compatdata/4321");
        let game_dir = populate_pc_prefix(&pc_prefix);
        let out = daemon.cli(&[
            "game",
            "add",
            "lego-party",
            "--name",
            "LEGO Party",
            "--dir",
            arg(&game_dir),
            "--exe",
            "LEGO Party.exe",
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(0), "{stage}: {}", stderr(&out));
        daemon.start_console(1);
        daemon.pick(1, "a");
        let launched = daemon.slot(
            1,
            "POST",
            "/session/launch",
            Some(r#"{"source":"local","id":"lego-party"}"#),
        );
        assert_eq!(launched.status, 200, "{stage}: {}", launched.body);
        let marker = daemon.pause_marker.clone().expect("pause marker");
        wait_for_path(&marker);

        let started = Instant::now();
        daemon._child.signal(libc::SIGTERM);
        std::thread::sleep(Duration::from_millis(50));
        fs::write(marker.with_extension("release"), b"go\n").unwrap();
        let status = daemon
            ._child
            .wait_exit_for(Duration::from_secs(8))
            .unwrap_or_else(|| panic!("{stage}: daemon did not exit after SIGTERM"));
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "{stage}: shutdown took {:?}",
            started.elapsed()
        );
        assert!(
            status.code() == Some(0) || status.code().is_none(),
            "{stage}: unexpected exit status {status:?}"
        );
        assert!(
            !daemon.has_launch_invocation("lego-party"),
            "{stage}: launch invoked after shutdown"
        );
        let dest_prefix = daemon
            .data_dir
            .join("profiles/a/lib-upper/local/lego-party/compatdata");
        assert!(
            !dest_prefix.exists(),
            "{stage}: half prefix installed after shutdown"
        );
        let temp_root = daemon.data_dir.join("profiles/a/.oc-prefix-tmp");
        let leftovers: Vec<_> = fs::read_dir(&temp_root)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            leftovers.is_empty(),
            "{stage}: temporary copy left behind after shutdown: {leftovers:?}"
        );
    }
}

#[test]
fn readoption_after_paused_copy_relaunch_and_import_leave_one_complete_prefix() {
    let mut daemon = Daemon::new_paused();
    let pc_prefix = daemon.library.join("compatdata/4321");
    let game_dir = populate_pc_prefix(&pc_prefix);
    let out = daemon.cli(&[
        "game",
        "add",
        "lego-party",
        "--name",
        "LEGO Party",
        "--dir",
        arg(&game_dir),
        "--exe",
        "LEGO Party.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.pick(1, "a");
    let launched = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(launched.status, 200, "{}", launched.body);
    let marker = daemon.pause_marker.clone().expect("pause marker");
    wait_for_path(&marker);
    let dest_prefix = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/lego-party/compatdata");
    assert!(!dest_prefix.exists());

    daemon.fake.set("ps.out", "1\n");
    daemon.respawn();
    assert!(
        !dest_prefix.exists(),
        "readoption during a paused copy left a half-installed prefix"
    );
    let pick = daemon.admin("POST", "/consoles/1/profile", Some(r#"{"profile":"a"}"#));
    assert!(pick.status == 200 || pick.status == 409, "{}", pick.body);
    daemon.fake.clear_log();
    let relaunched = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"lego-party"}"#),
    );
    assert_eq!(relaunched.status, 200, "{}", relaunched.body);
    wait_until("reseeded prefix after readoption", || {
        dest_prefix.join("pfx/system.reg").is_file() && daemon.has_launch_invocation("lego-party")
    });
    assert_eq!(
        fs::read(dest_prefix.join("pfx/system.reg")).unwrap(),
        b"registry data\n"
    );
    assert_eq!(
        read_link(&dest_prefix.join("pfx/drive_c/Program Files/LEGO Party")),
        PathBuf::from("/games/lego-party")
    );

    let stopped = daemon.admin("POST", "/consoles/1/stop", None);
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    let body = json!({
        "source": "local",
        "id": "lego-party",
        "from": pc_prefix,
        "replace": true,
    })
    .to_string();
    let imported = daemon.admin("POST", "/profiles/a/import-saves", Some(&body));
    assert_eq!(imported.status, 200, "{}", imported.body);
    assert_eq!(
        fs::read(dest_prefix.join("pfx/system.reg")).unwrap(),
        b"registry data\n"
    );
    assert_eq!(
        read_link(&dest_prefix.join("pfx/drive_c/Program Files/LEGO Party")),
        PathBuf::from("/games/lego-party")
    );
    let temp_root = daemon.data_dir.join("profiles/a/.oc-prefix-tmp");
    let leftovers: Vec<_> = fs::read_dir(&temp_root)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "temporary copy left behind after readoption/import: {leftovers:?}"
    );
}
