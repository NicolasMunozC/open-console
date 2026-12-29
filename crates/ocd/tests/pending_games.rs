//! Behavioural tests for pending manual games (T6, S9): detection of Steam
//! non-Steam shortcuts, confirmation as pending, explicit test result and the
//! ready-only slot boundary.

mod common;

use common::{stderr, stdout, FakePodman, TestEnv};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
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
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        self.kill_wait();
    }
}

struct Daemon {
    world: TestEnv,
    fake: FakePodman,
    child: OwnedChild,
    hostdev: PathBuf,
    uhid: PathBuf,
    passwd: PathBuf,
    group: PathBuf,
    subgid: PathBuf,
}

impl Daemon {
    fn new() -> Self {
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
            groups.push_str(&format!("oc-console-{index}:x:{}:\n", 104010 + index));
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
                 [[consoles]]\nindex = 2\nname = \"Sala\"\nport = 29089\n\
                 [library]\nsteamapps = \"{}\"\n",
                home_a.display(),
                home_b.display(),
                library.display()
            ),
        )
        .unwrap();
        let mut daemon = Self {
            world,
            fake,
            child: OwnedChild(None),
            hostdev,
            uhid,
            passwd,
            group,
            subgid,
        };
        daemon.start();
        daemon
    }

    fn spawn_serve(&self) -> OwnedChild {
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
            .env("OCD_EVENTS_BACKOFF_MS", "20")
            .env("OCD_GAMES_CACHE_TTL_MS", "10")
            .env("OCD_GAMES_CACHE_MAX_AGE_MS", "20");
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
        child
    }

    fn start(&mut self) {
        self.child = self.spawn_serve();
    }

    fn restart(&mut self) {
        self.child.kill_wait();
        wait_until("old daemon gone", || {
            raw_http(
                &self.world.admin_socket(),
                "GET",
                "/status",
                None,
                Some(Duration::from_millis(200)),
            )
            .is_err()
        });
        self.start();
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

    fn steam_root(&self) -> PathBuf {
        self.world.home.join(".local/share/Steam")
    }

    fn game_shortcut(
        &self,
        account: &str,
        name: &str,
        dir: &Path,
        exe: &str,
        proton: Option<&str>,
    ) {
        write_steam_shortcuts(
            &self.steam_root(),
            account,
            &[ShortcutFixture {
                name,
                exe: dir.join(exe),
                start: dir.to_path_buf(),
                proton,
                app_id: None,
                launch_options: "",
            }],
        );
    }

    fn start_console(&self, console: u32) {
        let response = self.admin("POST", &format!("/consoles/{console}/start"), None);
        assert_eq!(response.status, 200, "{}", response.body);
    }

    fn admin_local_game(&self, id: &str) -> Option<Value> {
        let response = self.admin("GET", "/games", None);
        assert_eq!(response.status, 200, "{}", response.body);
        response.json()["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|game| game["source"] == "local" && game["id"] == id)
            .cloned()
    }

    fn slot_has_local_game(&self, console: u32, id: &str) -> bool {
        let response = self.slot(console, "GET", "/games", None);
        assert_eq!(response.status, 200, "{}", response.body);
        response.json()["games"]
            .as_array()
            .unwrap()
            .iter()
            .any(|game| game["source"] == "local" && game["id"] == id)
    }
}

struct ShortcutFixture<'a> {
    name: &'a str,
    exe: PathBuf,
    start: PathBuf,
    proton: Option<&'a str>,
    app_id: Option<i32>,
    launch_options: &'a str,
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

fn shortcut_app_id(raw_exe_field: &str, name: &str) -> u32 {
    crc32(format!("{raw_exe_field}{name}").as_bytes()) | 0x8000_0000
}

fn encode_shortcuts(fixtures: &[ShortcutFixture]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(0);
    cstr(&mut out, "shortcuts");
    for (index, fixture) in fixtures.iter().enumerate() {
        out.push(0);
        cstr(&mut out, &index.to_string());
        let raw_exe = format!("\"{}\"", fixture.exe.display());
        let raw_start = format!("\"{}\"", fixture.start.display());
        vdf_string(&mut out, "AppName", fixture.name);
        vdf_string(&mut out, "Exe", &raw_exe);
        vdf_string(&mut out, "StartDir", &raw_start);
        vdf_string(&mut out, "LaunchOptions", fixture.launch_options);
        if let Some(app_id) = fixture.app_id {
            out.push(2);
            cstr(&mut out, "AppId");
            out.extend_from_slice(&app_id.to_le_bytes());
        }
        out.push(8);
    }
    out.push(8);
    out
}

fn config_vdf(fixtures: &[ShortcutFixture]) -> String {
    let mut text = String::from(
        "\"InstallConfigStore\"\n{\n  \"Software\"\n  {\n    \"Valve\"\n    {\n      \"Steam\"\n      {\n        \"CompatToolMapping\"\n        {\n",
    );
    for fixture in fixtures {
        if let Some(proton) = fixture.proton {
            let raw_exe = format!("\"{}\"", fixture.exe.display());
            let appid = match fixture.app_id {
                Some(app_id) => app_id as u32,
                None => shortcut_app_id(&raw_exe, fixture.name),
            };
            text.push_str(&format!(
                "          \"{appid}\"\n          {{\n            \"name\" \"{proton}\"\n            \"config\" \"\"\n            \"priority\" \"250\"\n          }}\n"
            ));
        }
    }
    text.push_str("        }\n      }\n    }\n  }\n}\n");
    text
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
    if !config_path.exists() {
        fs::write(&config_path, config_vdf(fixtures)).unwrap();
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

fn make_game_dir(root: &Path, folder: &str, exe: &str) -> PathBuf {
    let dir = root.join(folder);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(exe), b"Windows executable bytes\n").unwrap();
    dir
}

#[test]
fn admin_detects_shortcut_as_pending_with_proton_and_slots_only_see_ready() {
    let daemon = Daemon::new();
    let dir = make_game_dir(
        &daemon.world.home.join("Juegos"),
        "Shortcut Game",
        "game.exe",
    );
    let canonical = fs::canonicalize(&dir).unwrap();
    let account = "76561198000000123";
    daemon.game_shortcut(
        account,
        "Shortcut Game",
        &dir,
        "game.exe",
        Some("GE-Proton11-14"),
    );
    // A Linux native shortcut (not a Windows .exe inside a folder) is left out.
    write_steam_shortcuts(
        &daemon.steam_root(),
        "76561198000000456",
        &[ShortcutFixture {
            name: "Native Tool",
            exe: PathBuf::from("/usr/bin/true"),
            start: PathBuf::from("/usr"),
            proton: None,
            app_id: None,
            launch_options: "",
        }],
    );
    // Malformed and oversized files in other accounts never break the listing.
    let malformed = daemon
        .steam_root()
        .join("userdata/76561198000000789/config");
    fs::create_dir_all(&malformed).unwrap();
    fs::write(malformed.join("shortcuts.vdf"), b"\x00shortcuts\x00\x01bad").unwrap();
    let huge = daemon
        .steam_root()
        .join("userdata/76561198000000999/config");
    fs::create_dir_all(&huge).unwrap();
    let file = fs::File::create(huge.join("shortcuts.vdf")).unwrap();
    file.set_len(32 * 1024 * 1024).unwrap();

    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(
        !response.body.contains(account) && !response.body.contains("76561198000000456"),
        "account ids leaked: {}",
        response.body
    );
    let games = response.json()["games"].as_array().unwrap().clone();
    let detected: Vec<&Value> = games
        .iter()
        .filter(|game| game["source"] == "local" && game["detected"] == true)
        .collect();
    assert_eq!(detected.len(), 1, "{games:?}");
    let game = detected[0];
    assert_eq!(game["name"], "Shortcut Game");
    assert_eq!(game["state"], "pending");
    assert_eq!(game["dir"], canonical.display().to_string());
    assert_eq!(game["exe"], "game.exe");
    assert_eq!(game["proton"], "GE-Proton11-14");
    let id = game["id"].as_str().expect("candidate id");
    assert!(
        !id.contains("76561198000000123"),
        "candidate id leaks account: {id}"
    );

    assert!(!daemon.slot_has_local_game(1, id));
    let out = daemon.cli(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let listed = stdout(&out);
    assert!(
        listed.contains(&format!(
            "{id}\tShortcut Game\t{}\tgame.exe\tGE-Proton11-14\tpending\tdetected\n",
            canonical.display()
        )),
        "{listed}"
    );
    assert!(!listed.contains("76561198000000123"), "{listed}");

    // A shortcut whose executable is missing is shown unavailable with a reason.
    daemon.game_shortcut(
        "76561198000000124",
        "Missing Game",
        &daemon.world.home.join("Juegos/Gone"),
        "gone.exe",
        Some("GE-Proton11-14"),
    );
    let response = daemon.admin("POST", "/games/rescan", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let missing = response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["name"] == "Missing Game" && game["detected"] == true)
        .cloned()
        .expect("missing candidate listed");
    assert_eq!(missing["state"], "unavailable");
    assert!(
        missing["reason"]
            .as_str()
            .unwrap()
            .contains("does not exist"),
        "{missing}"
    );

    // A malformed/huge shortcut file does not break slot listing either.
    let slot = daemon.slot(1, "GET", "/games", None);
    assert_eq!(slot.status, 200, "{}", slot.body);
    assert!(slot.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .all(|game| game["state"] == "ready"));
}

#[test]
fn configured_game_with_same_executable_is_not_listed_twice_and_old_config_stays_ready() {
    let daemon = Daemon::new();
    let dir = make_game_dir(
        &daemon.world.home.join("Juegos"),
        "Already Added",
        "game.exe",
    );
    let out = daemon.cli(&[
        "game",
        "add",
        "already",
        "--name",
        "Already Added",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "added game 'already'\n");
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(!config.contains("state ="), "{config}");
    daemon.game_shortcut(
        "76561198000000222",
        "Already Added",
        &dir,
        "game.exe",
        Some("GE-Proton11-14"),
    );
    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let body = response.json();
    let matching: Vec<&Value> = body["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|game| game["source"] == "local" && game["name"] == "Already Added")
        .collect();
    assert_eq!(matching.len(), 1, "{matching:?}");
    assert_eq!(matching[0]["id"], "already");
    assert_eq!(matching[0]["state"], "ready");
    assert!(matching[0].get("detected").is_none() || matching[0]["detected"] == false);

    // The game is ready in slots at once, as game add always did.
    let out = daemon.cli(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        format!(
            "already\tAlready Added\t{}\tgame.exe\tGE-Proton11-14\n",
            fs::canonicalize(&dir).unwrap().display()
        )
    );
}

#[test]
fn confirm_pending_requires_test_approval_and_keeps_failed_reason() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Manual Game", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "manual",
        "--name",
        "Manual Game",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "confirmed game 'manual' (pending test)\n");
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(config.contains("state = \"pending\""), "{config}");

    // Approval without a test launch is refused and changes nothing.
    let before = fs::read(daemon.world.config_path()).unwrap();
    let response = daemon.admin(
        "POST",
        "/games/local/manual/test-result",
        Some(r#"{"worked":true}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "test_not_started");
    assert_eq!(fs::read(daemon.world.config_path()).unwrap(), before);
    let out = daemon.cli(&["game", "test-ok", "manual"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("test launch"), "{}", stderr(&out));
    assert_eq!(fs::read(daemon.world.config_path()).unwrap(), before);

    // Admin list shows pending; slot list hides it and refuses normal launch.
    let game = daemon
        .admin_local_game("manual")
        .expect("pending game listed");
    assert_eq!(game["state"], "pending");
    assert_eq!(game["name"], "Manual Game");
    assert_eq!(
        game["dir"],
        fs::canonicalize(&dir).unwrap().display().to_string()
    );
    assert_eq!(game["exe"], "game.exe");
    assert_eq!(game["proton"], "GE-Proton11-14");
    assert!(!daemon.slot_has_local_game(1, "manual"));

    // Test launch needs a running console; then it picks the named profile and
    // uses the existing local launch path.
    let response = daemon.admin(
        "POST",
        "/consoles/1/games/manual/test",
        Some(r#"{"profile":"a"}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "console_not_running");
    daemon.start_console(1);
    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"manual"}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "game_not_ready");
    assert!(
        response.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("pending"),
        "{}",
        response.body
    );
    let out = daemon.cli(&["game", "test", "manual", "--console", "1", "--profile", "a"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "started test launch for game 'manual' on console 1 with profile 'a'\n"
    );
    let calls = daemon.fake.invocations();
    let pick = calls
        .iter()
        .find(|call| call.iter().any(|arg| arg == "pick"))
        .expect("pick invocation");
    assert!(pick.iter().any(|arg| arg == "a"), "{pick:?}");
    let launch = calls
        .iter()
        .rfind(|call| call.iter().any(|arg| arg == "launch"))
        .expect("launch invocation");
    assert!(
        launch.windows(2).any(|w| w == ["local", "manual"]),
        "{launch:?}"
    );

    // Saying it failed keeps it pending with the reason; approval then needs a new test.
    let out = daemon.cli(&["game", "test-fail", "manual", "--reason", "black screen"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "game 'manual' stays pending: black screen\n");
    let game = daemon.admin_local_game("manual").unwrap();
    assert_eq!(game["state"], "pending");
    assert_eq!(game["reason"], "black screen");
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(config.contains("reason = \"black screen\""), "{config}");
    let response = daemon.admin(
        "POST",
        "/games/local/manual/test-result",
        Some(r#"{"worked":true}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "test_not_started");
    assert!(!daemon.slot_has_local_game(1, "manual"));

    // A second test launch and explicit worked result makes it ready.
    let out = daemon.cli(&["game", "test", "manual", "--console", "1", "--profile", "a"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = daemon.cli(&["game", "test-ok", "manual"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "game 'manual' is ready\n");
    let game = daemon.admin_local_game("manual").unwrap();
    assert_eq!(game["state"], "ready");
    assert!(game["reason"].is_null());
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    let manual = config.split("id = \"manual\"").nth(1).unwrap();
    assert!(!manual.contains("state ="), "{config}");
    assert!(!manual.contains("reason ="), "{config}");

    assert!(daemon.slot_has_local_game(1, "manual"));
    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"manual"}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
}

#[test]
fn daemon_restart_with_game_gone_clears_test_marker_and_refuses_approval() {
    let mut daemon = Daemon::new();
    let dir = make_game_dir(
        &daemon.world.home.join("Juegos"),
        "Restart Game",
        "game.exe",
    );
    let out = daemon.cli(&[
        "game",
        "confirm",
        "restart",
        "--name",
        "Restart Game",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    let out = daemon.cli(&[
        "game",
        "test",
        "restart",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(config.contains("test_launched = true"), "{config}");
    assert_eq!(
        daemon.admin_local_game("restart").unwrap()["state"],
        "pending"
    );

    daemon.fake.set("ps.out", "1\n");
    daemon.restart();
    let game = daemon
        .admin_local_game("restart")
        .expect("pending after restart");
    assert_eq!(game["state"], "pending");
    assert!(!daemon.slot_has_local_game(1, "restart"));

    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(!config.contains("test_launched = true"), "{config}");
    let before = fs::read(daemon.world.config_path()).unwrap();
    let out = daemon.cli(&["game", "test-ok", "restart"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("test launch") && stderr(&out).contains("game test"),
        "{}",
        stderr(&out)
    );
    assert_eq!(fs::read(daemon.world.config_path()).unwrap(), before);
    assert_eq!(
        daemon.admin_local_game("restart").unwrap()["state"],
        "pending"
    );

    // A new test attempt can be started and approved after the restart.
    let out = daemon.cli(&[
        "game",
        "test",
        "restart",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = daemon.cli(&["game", "test-ok", "restart"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        daemon.admin_local_game("restart").unwrap()["state"],
        "ready"
    );
    assert!(daemon.slot_has_local_game(1, "restart"));
}

#[test]
fn shortcut_deleted_or_changed_after_confirm_never_duplicates_or_drops_the_game() {
    let daemon = Daemon::new();
    let root = daemon.world.home.join("Juegos");
    let first = make_game_dir(&root, "First Game", "first.exe");
    let second = make_game_dir(&root, "Second Game", "second.exe");
    daemon.game_shortcut(
        "76561198000000301",
        "First Game",
        &first,
        "first.exe",
        Some("GE-Proton11-14"),
    );
    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let candidate = response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["detected"] == true && game["name"] == "First Game")
        .cloned()
        .expect("detected first");
    let candidate_id = candidate["id"].as_str().unwrap().to_string();
    let out = daemon.cli(&[
        "game",
        "confirm",
        "first",
        "--name",
        "First Game",
        "--dir",
        arg(&first),
        "--exe",
        "first.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_ne!(candidate_id, "first");

    // Deleting the shortcut leaves the configured pending game untouched.
    fs::remove_file(
        daemon
            .steam_root()
            .join("userdata/76561198000000301/config/shortcuts.vdf"),
    )
    .unwrap();
    let response = daemon.admin("POST", "/games/rescan", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let list = response.json();
    let firsts: Vec<&Value> = list["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|game| game["source"] == "local" && game["name"] == "First Game")
        .collect();
    assert_eq!(firsts.len(), 1, "{firsts:?}");
    assert_eq!(firsts[0]["id"], "first");
    assert_eq!(firsts[0]["state"], "pending");
    assert!(firsts[0].get("detected").is_none() || firsts[0]["detected"] == false);

    // Changing the shortcut to another executable lists a new candidate once,
    // while the confirmed pending game stays as it was.
    daemon.game_shortcut(
        "76561198000000301",
        "Second Game",
        &second,
        "second.exe",
        Some("GE-Proton11-14"),
    );
    let response = daemon.admin("POST", "/games/rescan", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let list = response.json();
    let games = list["games"].as_array().unwrap();
    assert_eq!(
        games
            .iter()
            .filter(|game| game["name"] == "First Game")
            .count(),
        1,
        "{games:?}"
    );
    let detected_second: Vec<&Value> = games
        .iter()
        .filter(|game| game["name"] == "Second Game" && game["detected"] == true)
        .collect();
    assert_eq!(detected_second.len(), 1, "{games:?}");
    assert_eq!(detected_second[0]["state"], "pending");

    // The CLI rescan shows the same pending candidate and no duplicates.
    let out = daemon.cli(&["game", "rescan"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let listed = stdout(&out);
    assert_eq!(listed.matches("\tFirst Game\t").count(), 1, "{listed}");
    assert!(
        listed.contains("Second Game\t") && listed.contains("\tpending\tdetected\n"),
        "{listed}"
    );
}

#[test]
fn test_launch_is_admin_only_and_refuses_unmounted_or_wrong_state() {
    let daemon = Daemon::new();
    let dir = make_game_dir(
        &daemon.world.home.join("Juegos"),
        "Mounted Game",
        "game.exe",
    );
    // Start the console before confirming: new pending games are not mounted
    // until the console starts (or restarts) after confirmation.
    daemon.start_console(1);
    let out = daemon.cli(&[
        "game",
        "confirm",
        "mounted",
        "--name",
        "Mounted Game",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let response = daemon.admin(
        "POST",
        "/consoles/1/games/mounted/test",
        Some(r#"{"profile":"a"}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "game_not_available");
    assert!(
        response.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("restart the console"),
        "{}",
        response.body
    );

    // Slot sockets have none of the admin test/confirm/rescan routes.
    for (method, target, body) in [
        (
            "POST",
            "/consoles/1/games/mounted/test",
            Some(r#"{"profile":"a"}"#),
        ),
        (
            "POST",
            "/games/local/mounted/test-result",
            Some(r#"{"worked":true}"#),
        ),
        ("POST", "/config/games/confirm", Some("{}")),
        ("POST", "/games/rescan", None),
    ] {
        let response = daemon.slot(1, method, target, body);
        assert_eq!(response.status, 404, "{method} {target}: {}", response.body);
    }

    // Ready games are not pending; unknown ids and profiles are clear errors.
    let ready_dir = make_game_dir(&daemon.world.home.join("Juegos"), "Ready Game", "ready.exe");
    let out = daemon.cli(&[
        "game",
        "add",
        "ready",
        "--name",
        "Ready Game",
        "--dir",
        arg(&ready_dir),
        "--exe",
        "ready.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let response = daemon.admin(
        "POST",
        "/consoles/1/games/ready/test",
        Some(r#"{"profile":"a"}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "game_not_pending");
    let response = daemon.admin(
        "POST",
        "/consoles/1/games/nope/test",
        Some(r#"{"profile":"a"}"#),
    );
    assert_eq!(response.status, 404, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "game_not_found");

    // Stop and start the console so the pending game is mounted; then a bad
    // profile is refused and the slot still sees only the ready game.
    let response = daemon.admin("POST", "/consoles/1/stop", None);
    assert_eq!(response.status, 200, "{}", response.body);
    daemon.start_console(1);
    let response = daemon.admin(
        "POST",
        "/consoles/1/games/mounted/test",
        Some(r#"{"profile":"missing"}"#),
    );
    assert_eq!(response.status, 404, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "profile_not_found");
    assert!(daemon.slot_has_local_game(1, "ready"));
    assert!(!daemon.slot_has_local_game(1, "mounted"));
    assert!(!daemon.slot_has_local_game(2, "mounted"));
}

#[test]
fn confirm_validates_like_game_add_and_rejected_input_keeps_config_identical() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Valid Game", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "valid",
        "--name",
        "Valid Game",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let original = fs::read(daemon.world.config_path()).unwrap();

    for (args, expected) in [
        (
            vec![
                "game",
                "confirm",
                "Bad",
                "--name",
                "Bad",
                "--dir",
                arg(&dir),
                "--exe",
                "game.exe",
            ],
            "invalid game id 'Bad'",
        ),
        (
            vec![
                "game",
                "confirm",
                "missing-exe",
                "--name",
                "Missing",
                "--dir",
                arg(&dir),
                "--exe",
                "missing.exe",
                "--proton",
                "GE-Proton11-14",
            ],
            "game exe does not exist",
        ),
        (
            vec![
                "game",
                "confirm",
                "bad-proton",
                "--name",
                "Bad Proton",
                "--dir",
                arg(&dir),
                "--exe",
                "game.exe",
                "--proton",
                "../bad",
            ],
            "invalid Proton tool",
        ),
    ] {
        let out = daemon.cli(&args);
        assert_eq!(
            out.status.code(),
            Some(1),
            "args {args:?}: {}",
            stderr(&out)
        );
        assert!(
            stderr(&out).contains(expected),
            "args {args:?}: expected '{expected}', got {}",
            stderr(&out)
        );
        assert_eq!(
            fs::read(daemon.world.config_path()).unwrap(),
            original,
            "args {args:?}"
        );
    }
    // Confirming an existing pending game edits its data and keeps it pending.
    let out = daemon.cli(&[
        "game",
        "confirm",
        "valid",
        "--name",
        "Valid Edited",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        daemon.admin_local_game("valid").unwrap()["name"],
        "Valid Edited"
    );
    assert_eq!(
        daemon.admin_local_game("valid").unwrap()["state"],
        "pending"
    );

    // Confirming over a ready game is refused like game add.
    let ready_dir = make_game_dir(&daemon.world.home.join("Juegos"), "Ready Game", "ready.exe");
    let out = daemon.cli(&[
        "game",
        "add",
        "ready",
        "--name",
        "Ready Game",
        "--dir",
        arg(&ready_dir),
        "--exe",
        "ready.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let ready_config = fs::read(daemon.world.config_path()).unwrap();
    let out = daemon.cli(&[
        "game",
        "confirm",
        "ready",
        "--name",
        "Changed",
        "--dir",
        arg(&ready_dir),
        "--exe",
        "ready.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("already exists"), "{}", stderr(&out));
    assert_eq!(fs::read(daemon.world.config_path()).unwrap(), ready_config);

    let response = daemon.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "via-api",
                "name": "Via API",
                "dir": dir,
                "exe": "game.exe",
                "proton": "GE-Proton11-14"
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["game"]["state"], "pending");
    assert!(daemon.admin_local_game("via-api").is_some());
}

#[test]
fn pending_game_on_running_console_becomes_ready_without_restart_after_approval() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Live Game", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "live",
        "--name",
        "Live Game",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.fake.clear_log();
    daemon.start_console(1);
    let calls = daemon.fake.invocations();
    let run = calls
        .iter()
        .find(|call| call.first().map(String::as_str) == Some("run"))
        .expect("podman run");
    let canonical = fs::canonicalize(&dir).unwrap();
    let game_mount = format!(
        "type=bind,\"source={}\",destination=/run/oc-games/live,ro",
        canonical.display()
    );
    assert!(
        run.windows(2)
            .any(|w| w[0] == "--mount" && w[1] == game_mount),
        "{run:?}"
    );
    assert!(
        run.windows(2)
            .any(|w| w[0] == "--label" && w[1] == "open-console.games=live"),
        "{run:?}"
    );
    assert!(!daemon.slot_has_local_game(1, "live"));

    let out = daemon.cli(&["game", "test", "live", "--console", "1", "--profile", "a"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = daemon.cli(&["game", "test-ok", "live"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(daemon.slot_has_local_game(1, "live"));
    let response = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"live"}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
}

#[test]
fn game_events_announce_game_list_changes_and_old_config_files_stay_loadable() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Event Game", "game.exe");
    let mut ws = WsClient::connect(&daemon.world.admin_socket(), "/events", &daemon.world);
    let _snapshot = ws.read_json().expect("snapshot");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "event-game",
        "--name",
        "Event Game",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let event = read_matching_event(&mut ws, |event| {
        event["type"] == "games_changed" && event["id"] == "event-game"
    });
    assert_eq!(event["source"], "local");

    // An old config file without state fields loads unchanged and stays ready.
    let env = TestEnv::new();
    let library = env.home.join(".local/share/Steam/steamapps");
    fs::create_dir_all(library.join("common")).unwrap();
    install_library_proton(&library, "Proton - Experimental");
    fs::create_dir_all(library.join("common/SteamLinuxRuntime_4")).unwrap();
    fs::write(
        library.join("appmanifest_4183110.acf"),
        "\"AppState\"\n{\n  \"appid\" \"4183110\"\n  \"installdir\" \"SteamLinuxRuntime_4\"\n}\n",
    )
    .unwrap();
    install_compat_proton(&env.home, "GE-Proton11-14");
    let game_dir = make_game_dir(&env.home.join("Juegos"), "Old Game", "old.exe");
    fs::create_dir_all(env.config_dir()).unwrap();
    let body = format!(
        "[[games]]\nid = \"old\"\nname = \"Old Game\"\ndir = \"{}\"\nexe = \"old.exe\"\nproton = \"GE-Proton11-14\"\n",
        fs::canonicalize(&game_dir).unwrap().display()
    );
    fs::write(env.config_path(), &body).unwrap();
    let out = env.ocd(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        format!(
            "old\tOld Game\t{}\told.exe\tGE-Proton11-14\n",
            fs::canonicalize(&game_dir).unwrap().display()
        )
    );
    assert_eq!(fs::read_to_string(env.config_path()).unwrap(), body);

    // A hand-edited invalid state does not lock out config loading.
    fs::write(
        env.config_path(),
        format!(
            "[[games]]\nid = \"old\"\nname = \"Old Game\"\ndir = \"{}\"\nexe = \"old.exe\"\nstate = \"exploded\"\n",
            fs::canonicalize(&game_dir).unwrap().display()
        ),
    )
    .unwrap();
    let out = env.ocd(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("unavailable"), "{}", stdout(&out));
}

#[test]
fn signed_stored_appid_selects_shortcut_proton() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Signed App", "game.exe");
    let appid: i32 = -123_456_789;
    write_steam_shortcuts(
        &daemon.steam_root(),
        "76561198000000601",
        &[ShortcutFixture {
            name: "Signed App",
            exe: dir.join("game.exe"),
            start: dir.clone(),
            proton: Some("GE-Proton11-14"),
            app_id: Some(appid),
            launch_options: "",
        }],
    );
    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let games = response.json();
    let game = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["source"] == "local" && game["name"] == "Signed App")
        .cloned()
        .expect("signed appid shortcut listed");
    assert_eq!(game["proton"], "GE-Proton11-14", "{game}");
    assert_eq!(game["state"], "pending", "{game}");
}

#[test]
fn internal_tool_name_resolves_to_its_folder() {
    let daemon = Daemon::new();
    let compat = daemon
        .world
        .home
        .join(".local/share/Steam/compatibilitytools.d/GE-Proton11-14");
    fs::write(
        compat.join("compatibilitytool.vdf"),
        "\"compatibilitytools\"\n{\n  \"compat_tools\"\n  {\n    \"GE-Proton11-14-x86_64\"\n    {\n      \"install_path\" \".\"\n      \"display_name\" \"GE-Proton11-14-x86_64\"\n    }\n  }\n}\n",
    )
    .unwrap();
    let dir = make_game_dir(
        &daemon.world.home.join("Juegos"),
        "Internal Tool",
        "game.exe",
    );
    daemon.game_shortcut(
        "76561198000000602",
        "Internal Tool",
        &dir,
        "game.exe",
        Some("GE-Proton11-14-x86_64"),
    );
    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let games = response.json();
    let game = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["source"] == "local" && game["name"] == "Internal Tool")
        .cloned()
        .expect("internal tool shortcut listed");
    assert_eq!(game["proton"], "GE-Proton11-14", "{game}");
    assert_eq!(game["state"], "pending", "{game}");
    assert!(game["reason"].is_null(), "{game}");
}

#[test]
fn confirm_with_own_id_new_name_and_edited_exe_lists_one_game() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Own Id Game", "old.exe");
    fs::write(dir.join("new.exe"), b"new exe\n").unwrap();
    daemon.game_shortcut(
        "76561198000000610",
        "Shortcut Old Name",
        &dir,
        "old.exe",
        Some("GE-Proton11-14"),
    );
    let response = daemon.admin("GET", "/games", None);
    let detected_id = response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["detected"] == true)
        .and_then(|game| game["id"].as_str())
        .unwrap()
        .to_string();
    let out = daemon.cli(&[
        "game",
        "confirm",
        "my-own-id",
        "--name",
        "My New Name",
        "--dir",
        arg(&dir),
        "--exe",
        "new.exe",
        "--proton",
        "GE-Proton11-14",
        "--from",
        &detected_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let response = daemon.admin("POST", "/games/rescan", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let list = response.json();
    let local: Vec<&Value> = list["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|game| game["source"] == "local")
        .collect();
    assert_eq!(local.len(), 1, "{local:?}");
    assert_eq!(local[0]["id"], "my-own-id");
    assert_eq!(local[0]["name"], "My New Name");
    assert_eq!(local[0]["exe"], "new.exe");
    assert_eq!(local[0]["state"], "pending");
}

#[test]
fn editing_exe_on_confirm_lists_one_game() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Edited Exe", "old.exe");
    fs::write(dir.join("new.exe"), b"new exe\n").unwrap();
    daemon.game_shortcut(
        "76561198000000603",
        "Edited Exe",
        &dir,
        "old.exe",
        Some("GE-Proton11-14"),
    );
    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let candidate_id = response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["detected"] == true && game["name"] == "Edited Exe")
        .and_then(|game| game["id"].as_str())
        .expect("detected candidate")
        .to_string();
    let out = daemon.cli(&[
        "game",
        "confirm",
        &candidate_id,
        "--name",
        "Edited Exe",
        "--dir",
        arg(&dir),
        "--exe",
        "new.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let response = daemon.admin("POST", "/games/rescan", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let list = response.json();
    let matching: Vec<&Value> = list["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|game| game["source"] == "local" && game["name"] == "Edited Exe")
        .collect();
    assert_eq!(matching.len(), 1, "{matching:?}");
    assert_eq!(matching[0]["id"], candidate_id);
    assert_eq!(matching[0]["exe"], "new.exe");
}

#[test]
fn failed_test_launch_cannot_be_approved_and_stays_off_slots() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Failed Test", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "failed-test",
        "--name",
        "Failed Test",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    let out = daemon.cli(&[
        "game",
        "test",
        "failed-test",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report = daemon.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"source":"local","id":"failed-test","state":"ended","reason":"failed","message":"the game could not be opened"}"#),
    );
    assert_eq!(report.status, 200, "{}", report.body);
    let before = fs::read(daemon.world.config_path()).unwrap();
    let out = daemon.cli(&["game", "test-ok", "failed-test"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(fs::read(daemon.world.config_path()).unwrap(), before);
    let response = daemon.admin(
        "POST",
        "/games/local/failed-test/test-result",
        Some(r#"{"worked":true}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "test_not_started");
    assert_eq!(
        daemon.admin_local_game("failed-test").unwrap()["state"],
        "pending"
    );
    assert!(!daemon.slot_has_local_game(1, "failed-test"));
}

#[test]
fn test_launch_with_another_profile_refuses_and_keeps_running_game() {
    let daemon = Daemon::new();
    let runner = make_game_dir(&daemon.world.home.join("Juegos"), "Runner", "runner.exe");
    let out = daemon.cli(&[
        "game",
        "add",
        "runner",
        "--name",
        "Runner",
        "--dir",
        arg(&runner),
        "--exe",
        "runner.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let pending = make_game_dir(&daemon.world.home.join("Juegos"), "Pending", "pending.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "pending",
        "--name",
        "Pending",
        "--dir",
        arg(&pending),
        "--exe",
        "pending.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    let response = daemon.admin("POST", "/consoles/1/profile", Some(r#"{"profile":"a"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    let response = daemon.admin(
        "POST",
        "/consoles/1/launch",
        Some(r#"{"source":"local","id":"runner"}"#),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    daemon.fake.clear_log();
    let response = daemon.admin(
        "POST",
        "/consoles/1/games/pending/test",
        Some(r#"{"profile":"b"}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    let session = daemon.slot(1, "GET", "/session", None).json();
    assert_eq!(session["session"]["profile"], "a", "{session}");
    assert_eq!(session["session"]["game"]["id"], "runner", "{session}");
    let calls = daemon.fake.invocations();
    assert!(
        !calls
            .iter()
            .any(|call| call.iter().any(|arg| arg == "pick" || arg == "stop")),
        "{calls:?}"
    );
}

#[test]
fn refused_test_leaves_profile_unchanged() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Unmounted", "game.exe");
    daemon.start_console(1);
    let response = daemon.admin("POST", "/consoles/1/profile", Some(r#"{"profile":"a"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    let out = daemon.cli(&[
        "game",
        "confirm",
        "unmounted",
        "--name",
        "Unmounted",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let response = daemon.admin(
        "POST",
        "/consoles/1/games/unmounted/test",
        Some(r#"{"profile":"b"}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(
        response.json()["error"]["code"],
        "game_not_available",
        "{}",
        response.body
    );
    let session = daemon.slot(1, "GET", "/session", None).json();
    assert_eq!(session["session"]["state"], "active", "{session}");
    assert_eq!(session["session"]["profile"], "a", "{session}");
}

#[test]
fn detected_entries_report_proton_default_for_own_default_and_unresolved_tools() {
    let d = Daemon::new();
    let own_dir = make_game_dir(&d.world.home.join("Juegos"), "Own Proton", "game.exe");
    let default_dir = make_game_dir(
        &d.world.home.join("Juegos"),
        "Default Proton Shortcut",
        "game.exe",
    );
    let unresolved_dir = make_game_dir(&d.world.home.join("Juegos"), "Unresolved Tool", "game.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "76561198000000701",
        &[
            ShortcutFixture {
                name: "Own Proton",
                exe: own_dir.join("game.exe"),
                start: own_dir.clone(),
                proton: Some("GE-Proton11-14"),
                app_id: None,
                launch_options: "",
            },
            ShortcutFixture {
                name: "Default Proton Shortcut",
                exe: default_dir.join("game.exe"),
                start: default_dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "",
            },
            ShortcutFixture {
                name: "Unresolved Tool",
                exe: unresolved_dir.join("game.exe"),
                start: unresolved_dir.clone(),
                proton: Some("proton_63"),
                app_id: None,
                launch_options: "",
            },
        ],
    );
    for (method, path) in [("GET", "/games"), ("POST", "/games/rescan")] {
        let response = d.admin(method, path, None);
        assert_eq!(response.status, 200, "{method} {path}: {}", response.body);
        let games = response.json();
        let find = |name: &str| {
            games["games"]
                .as_array()
                .unwrap()
                .iter()
                .find(|game| game["detected"] == true && game["name"] == name)
                .cloned()
                .unwrap_or_else(|| panic!("missing {name} in {method} {path}: {games}"))
        };
        let own = find("Own Proton");
        assert_eq!(own["proton"], "GE-Proton11-14", "{method} {path}: {own}");
        assert_eq!(own["proton_default"], false, "{method} {path}: {own}");

        let default = find("Default Proton Shortcut");
        assert_eq!(
            default["proton"], "Proton - Experimental",
            "{method} {path}: {default}"
        );
        assert_eq!(
            default["proton_default"], true,
            "{method} {path}: {default}"
        );

        let unresolved = find("Unresolved Tool");
        assert_eq!(
            unresolved["proton"], "Proton - Experimental",
            "{method} {path}: {unresolved}"
        );
        assert_eq!(
            unresolved["proton_default"], true,
            "{method} {path}: {unresolved}"
        );
        let reason = unresolved["reason"].as_str().unwrap_or("");
        assert!(
            reason.contains("proton_63") && reason.to_lowercase().contains("default"),
            "{method} {path}: {unresolved}"
        );
    }
}

#[test]
fn confirming_detected_without_proton_stores_own_proton_or_none_for_default() {
    let d = Daemon::new();
    let own_dir = make_game_dir(&d.world.home.join("Juegos"), "Own Confirm", "own.exe");
    let default_dir = make_game_dir(
        &d.world.home.join("Juegos"),
        "Default Confirm",
        "default.exe",
    );
    let unresolved_dir = make_game_dir(
        &d.world.home.join("Juegos"),
        "Unresolved Confirm",
        "unresolved.exe",
    );
    write_steam_shortcuts(
        &d.steam_root(),
        "76561198000000702",
        &[
            ShortcutFixture {
                name: "Own Confirm",
                exe: own_dir.join("own.exe"),
                start: own_dir.clone(),
                proton: Some("GE-Proton11-14"),
                app_id: None,
                launch_options: "",
            },
            ShortcutFixture {
                name: "Default Confirm",
                exe: default_dir.join("default.exe"),
                start: default_dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "",
            },
            ShortcutFixture {
                name: "Unresolved Confirm",
                exe: unresolved_dir.join("unresolved.exe"),
                start: unresolved_dir.clone(),
                proton: Some("proton_63"),
                app_id: None,
                launch_options: "",
            },
        ],
    );
    let detected = d.admin("POST", "/games/rescan", None).json();
    let detected_id = |name: &str| {
        detected["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|game| game["detected"] == true && game["name"] == name)
            .and_then(|game| game["id"].as_str())
            .unwrap_or_else(|| panic!("missing detected {name}: {detected}"))
            .to_string()
    };
    let confirm = |id: &str, name: &str, dir: &Path, exe: &str| {
        let out = d.cli(&[
            "game",
            "confirm",
            id,
            "--name",
            name,
            "--dir",
            arg(dir),
            "--exe",
            exe,
        ]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    };
    let own_id = detected_id("Own Confirm");
    confirm(&own_id, "Own Confirm", &own_dir, "own.exe");
    let default_id = detected_id("Default Confirm");
    confirm(&default_id, "Default Confirm", &default_dir, "default.exe");
    let unresolved_id = detected_id("Unresolved Confirm");
    confirm(
        &unresolved_id,
        "Unresolved Confirm",
        &unresolved_dir,
        "unresolved.exe",
    );

    let config: toml::Value =
        toml::from_str(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    let entry = |id: &str| {
        config["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|game| game["id"].as_str() == Some(id))
            .unwrap()
            .clone()
    };

    let own = d.admin_local_game(&own_id).unwrap();
    assert_eq!(own["state"], "pending", "{own}");
    assert_eq!(own["proton"], "GE-Proton11-14", "{own}");
    assert_eq!(own["proton_default"], false, "{own}");
    assert_eq!(
        entry(&own_id)["proton"].as_str(),
        Some("GE-Proton11-14"),
        "{config}"
    );

    for (id, label) in [
        (&default_id, "Default Confirm"),
        (&unresolved_id, "Unresolved Confirm"),
    ] {
        let game = d.admin_local_game(id).unwrap();
        assert_eq!(game["state"], "pending", "{label}: {game}");
        assert_eq!(game["proton"], "Proton - Experimental", "{label}: {game}");
        assert_eq!(game["proton_default"], true, "{label}: {game}");
        let raw = entry(id);
        assert!(
            raw.get("proton").is_none(),
            "{label} pinned the PC fallback: {raw}"
        );
    }
}

#[test]
fn confirm_without_proton_uses_detected_shortcut_proton() {
    let daemon = Daemon::new();
    let dir = make_game_dir(
        &daemon.world.home.join("Juegos"),
        "Detected Proton",
        "game.exe",
    );
    daemon.game_shortcut(
        "76561198000000604",
        "Detected Proton",
        &dir,
        "game.exe",
        Some("GE-Proton11-14"),
    );
    let out = daemon.cli(&[
        "game",
        "confirm",
        "detected-proton",
        "--name",
        "Detected Proton",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let game = daemon.admin_local_game("detected-proton").unwrap();
    assert_eq!(game["proton"], "GE-Proton11-14", "{game}");
    assert_eq!(game["state"], "pending", "{game}");
}

#[test]
fn concurrent_test_launches_never_both_approve_or_leave_ambiguous_state() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Twice", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "twice",
        "--name",
        "Twice",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.start_console(2);
    wait_for_path(&daemon.world.slot_socket(2));
    let socket1 = daemon.world.admin_socket();
    let socket2 = socket1.clone();
    let first = std::thread::spawn(move || {
        raw_http(
            &socket1,
            "POST",
            "/consoles/1/games/twice/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(10)),
        )
        .expect("first test request")
    });
    let second = std::thread::spawn(move || {
        raw_http(
            &socket2,
            "POST",
            "/consoles/2/games/twice/test",
            Some(r#"{"profile":"b"}"#),
            Some(Duration::from_secs(10)),
        )
        .expect("second test request")
    });
    let first = first.join().unwrap();
    let second = second.join().unwrap();
    let mut statuses = [first.status, second.status];
    statuses.sort();
    assert_eq!(statuses, [200, 409], "{} / {}", first.body, second.body);
    let winner = if first.status == 200 { 1 } else { 2 };
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(config.contains("test_launched = true"), "{config}");
    let report = daemon.slot(
        winner,
        "POST",
        "/session/game-state",
        Some(r#"{"source":"local","id":"twice","state":"ended","reason":"failed","message":"failed"}"#),
    );
    assert_eq!(report.status, 200, "{}", report.body);
    let out = daemon.cli(&["game", "test-ok", "twice"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(!daemon.slot_has_local_game(winner, "twice"));
}

#[test]
fn direction_overrides_are_stripped_from_detected_names() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Bidi", "game.exe");
    daemon.game_shortcut(
        "76561198000000605",
        "Evil\u{202e}Game\u{2066}",
        &dir,
        "game.exe",
        Some("GE-Proton11-14"),
    );
    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(
        !response.body.contains('\u{202e}') && !response.body.contains('\u{2066}'),
        "direction override leaked: {}",
        response.body
    );
    assert!(response.body.contains("EvilGame"), "{}", response.body);
}

#[test]
fn non_utf8_shortcut_name_does_not_hide_the_accounts_other_shortcuts() {
    let daemon = Daemon::new();
    let bad = make_game_dir(&daemon.world.home.join("Juegos"), "Bad Name", "bad.exe");
    let good = make_game_dir(&daemon.world.home.join("Juegos"), "Good Name", "good.exe");
    let mut out = Vec::new();
    out.push(0);
    cstr(&mut out, "shortcuts");
    for (index, (name, dir, exe)) in [
        (&b"Bad\xffName"[..], &bad, "bad.exe"),
        (&b"Good Name"[..], &good, "good.exe"),
    ]
    .into_iter()
    .enumerate()
    {
        out.push(0);
        cstr(&mut out, &index.to_string());
        out.push(1);
        cstr(&mut out, "AppName");
        out.extend_from_slice(name);
        out.push(0);
        vdf_string(&mut out, "Exe", &format!("\"{}\"", dir.join(exe).display()));
        vdf_string(&mut out, "StartDir", &format!("\"{}\"", dir.display()));
        vdf_string(&mut out, "LaunchOptions", "");
        out.push(8);
    }
    out.push(8);
    let shortcuts_path = daemon
        .steam_root()
        .join("userdata/76561198000000606/config/shortcuts.vdf");
    fs::create_dir_all(shortcuts_path.parent().unwrap()).unwrap();
    fs::write(&shortcuts_path, out).unwrap();
    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(
        response.body.contains("Good Name"),
        "good shortcut hidden: {}",
        response.body
    );
    assert!(
        !response.body.contains('\u{fffd}'),
        "invalid name leaked replacement char: {}",
        response.body
    );
}

#[test]
fn unresolvable_proton_alias_falls_back_to_pc_default_with_reason() {
    let daemon = Daemon::new();
    let dir = make_game_dir(
        &daemon.world.home.join("Juegos"),
        "Unknown Tool",
        "game.exe",
    );
    daemon.game_shortcut(
        "76561198000000607",
        "Unknown Tool",
        &dir,
        "game.exe",
        Some("proton_63"),
    );
    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let games = response.json();
    let game = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["name"] == "Unknown Tool")
        .cloned()
        .expect("shortcut listed");
    assert_eq!(game["state"], "pending", "{game}");
    assert_eq!(game["proton"], "Proton - Experimental", "{game}");
    let reason = game["reason"].as_str().unwrap_or("");
    assert!(
        reason.contains("proton_63") && reason.to_lowercase().contains("default"),
        "{game}"
    );
}

#[test]
fn launch_options_are_parsed_into_args_and_saved_only_when_confirmed() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Options", "game.exe");
    write_steam_shortcuts(
        &daemon.steam_root(),
        "76561198000000608",
        &[ShortcutFixture {
            name: "Options",
            exe: dir.join("game.exe"),
            start: dir.clone(),
            proton: Some("GE-Proton11-14"),
            app_id: None,
            launch_options: "-screen-fullscreen 0",
        }],
    );
    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let games = response.json();
    let game = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["name"] == "Options")
        .cloned()
        .expect("options shortcut listed");
    assert_eq!(game["state"], "pending", "{game}");
    assert_eq!(game["launch_options"], "-screen-fullscreen 0", "{game}");
    assert_eq!(game["args"], json!(["-screen-fullscreen", "0"]), "{game}");
    let reason = game["reason"].as_str().unwrap_or("");
    assert!(
        reason.to_lowercase().contains("launch options")
            && reason.to_lowercase().contains("imported"),
        "{game}"
    );
    let out = daemon.cli(&[
        "game",
        "confirm",
        "options",
        "--name",
        "Options",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
        "--arg",
        "-screen-fullscreen",
        "--arg",
        "0",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config =
        toml::from_str::<toml::Value>(&fs::read_to_string(daemon.world.config_path()).unwrap())
            .unwrap();
    let saved = config["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["id"].as_str() == Some("options"))
        .unwrap();
    assert_eq!(
        saved["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["-screen-fullscreen", "0"],
        "{saved}"
    );
    let games = daemon.admin("POST", "/games/rescan", None).json();
    assert_eq!(games["games"].as_array().unwrap().len(), 1, "{games}");
}

#[test]
fn confirming_one_option_variant_links_and_keeps_the_other_listed() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "ZeldaMario", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[
            ShortcutFixture {
                name: "Zelda",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: Some("GE-Proton11-14"),
                app_id: None,
                launch_options: "-f \"D:\\roms\\zelda.iso\"",
            },
            ShortcutFixture {
                name: "Mario",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: Some("GE-Proton11-14"),
                app_id: None,
                launch_options: "-f \"D:\\roms\\mario.iso\"",
            },
        ],
    );
    let out = d.cli(&[
        "game",
        "confirm",
        "zelda",
        "--name",
        "Zelda",
        "--dir",
        arg(&dir),
        "--exe",
        "emu.exe",
        "--arg",
        "-f",
        "--arg",
        "D:\\roms\\zelda.iso",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let games = d.admin("POST", "/games/rescan", None).json();
    let local: Vec<&Value> = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["source"] == "local" && g["state"] == "pending")
        .collect();
    let zeldas = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["name"] == "Zelda")
        .collect::<Vec<_>>();
    assert_eq!(zeldas.len(), 1, "{games}");
    assert_eq!(zeldas[0]["id"], "zelda", "{games}");
    assert_eq!(local.len(), 2, "{games}");
    assert!(
        games["games"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["name"] == "Mario" && g["detected"] == true),
        "{games}"
    );
}

#[test]
fn steam_tool_names_resolve_to_installed_tools() {
    let daemon = Daemon::new();
    install_library_proton(
        &daemon.world.home.join(".local/share/Steam/steamapps"),
        "Proton Hotfix",
    );
    let cases = [
        ("Stable Tool", "proton-stable", "Proton 11.0"),
        (
            "Experimental Tool",
            "proton_experimental",
            "Proton - Experimental",
        ),
        ("Hotfix Tool", "proton_hotfix", "Proton Hotfix"),
        ("Numbered Tool", "proton_11", "Proton 11.0"),
    ];
    let mut shortcut_fixtures = Vec::new();
    for (name, tool, _) in cases {
        let dir = make_game_dir(&daemon.world.home.join("Juegos"), name, "game.exe");
        shortcut_fixtures.push(ShortcutFixture {
            name,
            exe: dir.join("game.exe"),
            start: dir,
            proton: Some(tool),
            app_id: None,
            launch_options: "",
        });
    }
    write_steam_shortcuts(
        &daemon.steam_root(),
        "76561198000000609",
        &shortcut_fixtures,
    );
    let response = daemon.admin("POST", "/games/rescan", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let games = response.json();
    for (name, _, expected) in cases {
        let game = games["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|game| game["source"] == "local" && game["name"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("missing {name} in {games}"));
        assert_eq!(game["proton"], expected, "{name}: {game}");
        assert_eq!(game["state"], "pending", "{name}: {game}");
    }
}

#[test]
fn uninstalled_and_unknown_steam_tool_names_fall_back_with_reason() {
    let daemon = Daemon::new();
    fs::remove_dir_all(
        daemon
            .world
            .home
            .join(".local/share/Steam/steamapps/common/Proton - Experimental"),
    )
    .unwrap();
    let cases = [
        ("Hotfix Missing", "proton_hotfix"),
        ("Experimental Missing", "proton_experimental"),
        ("Numbered Missing", "proton_9"),
        ("Next Tool", "proton_next"),
        ("Beta Tool", "proton_beta"),
    ];
    let mut fixtures = Vec::new();
    for (name, tool) in cases {
        let dir = make_game_dir(&daemon.world.home.join("Juegos"), name, "game.exe");
        fixtures.push(ShortcutFixture {
            name,
            exe: dir.join("game.exe"),
            start: dir,
            proton: Some(tool),
            app_id: None,
            launch_options: "",
        });
    }
    write_steam_shortcuts(&daemon.steam_root(), "76561198000000611", &fixtures);
    let response = daemon.admin("POST", "/games/rescan", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let games = response.json();
    for (name, tool) in cases {
        let game = games["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|game| game["source"] == "local" && game["name"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("missing {name} in {games}"));
        assert_eq!(game["proton"], "Proton 11.0", "{name}: {game}");
        assert_eq!(game["state"], "pending", "{name}: {game}");
        let reason = game["reason"].as_str().unwrap_or("");
        assert!(
            reason.contains(tool) && reason.to_lowercase().contains("default"),
            "{name}: {game}"
        );
    }
}

#[test]
fn confirming_with_daemon_stopped_while_console_runs_cannot_test_old_definition() {
    let mut daemon = Daemon::new();
    let old = make_game_dir(&daemon.world.home.join("Juegos"), "Old Def", "old.exe");
    let new = make_game_dir(&daemon.world.home.join("Juegos"), "New Def", "new.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "olddef",
        "--name",
        "Old Def",
        "--dir",
        arg(&old),
        "--exe",
        "old.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.child.kill_wait();
    wait_until("old daemon gone", || {
        raw_http(
            &daemon.world.admin_socket(),
            "GET",
            "/status",
            None,
            Some(Duration::from_millis(200)),
        )
        .is_err()
    });
    let out = daemon.cli(&[
        "game",
        "confirm",
        "olddef",
        "--name",
        "Old Def",
        "--dir",
        arg(&new),
        "--exe",
        "new.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.fake.set("ps.out", "1\n");
    daemon.start();
    let response = daemon.admin(
        "POST",
        "/consoles/1/games/olddef/test",
        Some(r#"{"profile":"a"}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(
        response.json()["error"]["code"],
        "game_not_available",
        "{}",
        response.body
    );
}

#[test]
fn launch_that_fails_before_the_test_is_marked_cannot_be_approved() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Race", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "race",
        "--name",
        "Race",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    d.fake.set("oc-profile.launch.gate", "1");
    let socket = d.world.admin_socket();
    let test = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/1/games/race/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    wait_until("launch opening", || {
        d.slot(1, "GET", "/session", None).body.contains("opening")
    });
    let report = d.slot(
        1,
        "POST",
        "/session/game-state",
        Some(
            r#"{"source":"local","id":"race","state":"ended","reason":"failed","message":"boom"}"#,
        ),
    );
    assert_eq!(report.status, 200, "{}", report.body);
    d.fake.clear("oc-profile.launch.gate");
    test.join().unwrap();
    let out = d.cli(&["game", "test-ok", "race"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(!d.slot_has_local_game(1, "race"));
}

#[test]
fn proton_hotfix_never_silently_becomes_another_proton() {
    let d = Daemon::new();
    install_library_proton(
        &d.world.home.join(".local/share/Steam/steamapps"),
        "Proton Hotfix",
    );
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Hotfix", "game.exe");
    d.game_shortcut("1", "Hotfix", &dir, "game.exe", Some("proton_hotfix"));
    let games = d.admin("POST", "/games/rescan", None).json();
    let game = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == "Hotfix")
        .unwrap();
    assert_eq!(game["proton"], "Proton Hotfix", "{game}");
}

#[test]
fn ready_game_still_launches_on_a_console_started_before_the_upgrade() {
    let mut d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Ready", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "ready",
        "--name",
        "Ready",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    d.child.kill_wait();
    // Older daemons wrote the same metadata without the "definition" pair.
    let meta = d
        .world
        .xdg_data_home
        .join("open-console/consoles/1/local-games-meta/ready");
    let bytes = fs::read(&meta).unwrap();
    let mut fields: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    fields.pop();
    let mut old = Vec::new();
    for pair in fields.chunks(2) {
        if pair[0] != b"definition" {
            for field in pair {
                old.extend_from_slice(field);
                old.push(0);
            }
        }
    }
    fs::write(&meta, old).unwrap();
    d.fake.set("ps.out", "1\n");
    d.start();
    let pick = d.slot(1, "POST", "/session/profile", Some(r#"{"profile":"a"}"#));
    assert_eq!(pick.status, 200, "{}", pick.body);
    let launch = d.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"ready"}"#),
    );
    assert_eq!(launch.status, 200, "{}", launch.body);
}

#[test]
fn test_launch_error_clears_marker_and_allows_a_new_attempt() {
    let daemon = Daemon::new();
    let dir = make_game_dir(
        &daemon.world.home.join("Juegos"),
        "Launch Error",
        "game.exe",
    );
    let out = daemon.cli(&[
        "game",
        "confirm",
        "launch-error",
        "--name",
        "Launch Error",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    let out = daemon.cli(&[
        "game",
        "test",
        "launch-error",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = daemon.cli(&[
        "game",
        "test-fail",
        "launch-error",
        "--reason",
        "black screen",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(config.contains("reason = \"black screen\""), "{config}");

    daemon.fake.set("oc-profile.launch.rc", "1");
    let out = daemon.cli(&[
        "game",
        "test",
        "launch-error",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(!config.contains("test_launched = true"), "{config}");
    assert!(config.contains("reason = \"black screen\""), "{config}");
    let out = daemon.cli(&["game", "test-ok", "launch-error"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("test launch") && stderr(&out).contains("game test"),
        "{}",
        stderr(&out)
    );

    daemon.fake.clear("oc-profile.launch.rc");
    let out = daemon.cli(&[
        "game",
        "test",
        "launch-error",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(!config.contains("reason = \"black screen\""), "{config}");
    let out = daemon.cli(&["game", "test-ok", "launch-error"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn stale_report_and_second_attempt_after_failure_and_success() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Retry", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "retry",
        "--name",
        "Retry",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    let out = daemon.cli(&["game", "test", "retry", "--console", "1", "--profile", "a"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let failed =
        r#"{"source":"local","id":"retry","state":"ended","reason":"failed","message":"boom"}"#;
    let report = daemon.slot(1, "POST", "/session/game-state", Some(failed));
    assert_eq!(report.status, 200, "{}", report.body);
    let out = daemon.cli(&["game", "test-ok", "retry"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));

    // A duplicate report from the finished attempt is ignored.
    let stale = daemon.slot(1, "POST", "/session/game-state", Some(failed));
    assert_eq!(stale.status, 200, "{}", stale.body);
    assert_eq!(stale.json()["changed"], false, "{}", stale.body);

    let out = daemon.cli(&["game", "test", "retry", "--console", "1", "--profile", "a"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = daemon.cli(&["game", "test-ok", "retry"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(daemon.admin_local_game("retry").unwrap()["state"], "ready");

    // After success the game is no longer pending: no second test or approval.
    let out = daemon.cli(&["game", "test-ok", "retry"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let response = daemon.admin(
        "POST",
        "/consoles/1/games/retry/test",
        Some(r#"{"profile":"a"}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "game_not_pending");
}

#[test]
fn normal_close_before_approval_keeps_test_approvable() {
    let daemon = Daemon::new();
    let dir = make_game_dir(
        &daemon.world.home.join("Juegos"),
        "Normal Close",
        "game.exe",
    );
    let out = daemon.cli(&[
        "game",
        "confirm",
        "normal-close",
        "--name",
        "Normal Close",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    let out = daemon.cli(&[
        "game",
        "test",
        "normal-close",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report = daemon.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"source":"local","id":"normal-close","state":"running"}"#),
    );
    assert_eq!(report.status, 200, "{}", report.body);
    let closed = daemon.slot(1, "POST", "/session/close-game", None);
    assert_eq!(closed.status, 200, "{}", closed.body);
    let out = daemon.cli(&["game", "test-ok", "normal-close"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        daemon.admin_local_game("normal-close").unwrap()["state"],
        "ready"
    );
}

#[test]
fn offline_confirm_definition_change_drops_attempt_and_blocks_approval() {
    let mut daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Edit Def", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "edit-def",
        "--name",
        "Edit Def",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    let out = daemon.cli(&[
        "game",
        "test",
        "edit-def",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.child.kill_wait();
    wait_until("old daemon gone", || {
        raw_http(
            &daemon.world.admin_socket(),
            "GET",
            "/status",
            None,
            Some(Duration::from_millis(200)),
        )
        .is_err()
    });
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(config.contains("test_launched = true"), "{config}");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "edit-def",
        "--name",
        "Edited Def",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(!config.contains("test_launched = true"), "{config}");
    let out = daemon.cli(&["game", "test-ok", "edit-def"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("systemctl --user start ocd"),
        "{}",
        stderr(&out)
    );
    daemon.fake.set("ps.out", "1\n");
    daemon.start();
    let before = fs::read(daemon.world.config_path()).unwrap();
    let out = daemon.cli(&["game", "test-ok", "edit-def"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert_eq!(fs::read(daemon.world.config_path()).unwrap(), before);
}

#[test]
fn dropped_test_request_whose_profile_pick_fails_cannot_be_approved() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Drop", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "drop",
        "--name",
        "Drop",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    d.fake.set("oc-profile.pick.gate", "1");
    let body = r#"{"profile":"a"}"#;
    let mut stream = UnixStream::connect(d.world.admin_socket()).unwrap();
    write!(
        stream,
        "POST /consoles/1/games/drop/test HTTP/1.1\r\nHost: ocd\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    wait_for_path(&d.fake.control.join("oc-profile.pick.started"));
    drop(stream);
    std::thread::sleep(Duration::from_millis(300));
    d.fake.set("oc-profile.pick.rc", "1");
    d.fake.clear("oc-profile.pick.gate");
    std::thread::sleep(Duration::from_secs(1));
    let out = d.cli(&["game", "test-ok", "drop"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
}

#[test]
fn daemon_dying_before_the_launch_returns_leaves_nothing_approvable_offline() {
    let mut d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Dies", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "dies",
        "--name",
        "Dies",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    d.fake.set("oc-profile.launch.gate", "1");
    let socket = d.world.admin_socket();
    let test = std::thread::spawn(move || {
        let _ = raw_http(
            &socket,
            "POST",
            "/consoles/1/games/dies/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        );
    });
    wait_for_path(&d.fake.control.join("oc-profile.launch.started"));
    d.child.kill_wait();
    d.fake.clear("oc-profile.launch.gate");
    let _ = test.join();
    let out = d.cli(&["game", "test-ok", "dies"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
}

#[test]
fn confirming_in_a_folder_shared_by_two_shortcuts_hides_neither() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Shared", "alpha.exe");
    make_game_dir(&d.world.home.join("Juegos"), "Shared", "beta.exe");
    make_game_dir(&d.world.home.join("Juegos"), "Shared", "beta2.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[
            ShortcutFixture {
                name: "Alpha",
                exe: dir.join("alpha.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "",
            },
            ShortcutFixture {
                name: "Beta",
                exe: dir.join("beta.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "",
            },
        ],
    );
    let out = d.cli(&[
        "game",
        "confirm",
        "mybeta",
        "--name",
        "My Beta",
        "--dir",
        arg(&dir),
        "--exe",
        "beta2.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let games = d.admin("POST", "/games/rescan", None).json();
    let names: Vec<&str> = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["name"].as_str())
        .collect();
    assert!(
        names.contains(&"Alpha") && names.contains(&"Beta"),
        "{names:?}"
    );
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(!config.contains("detected_shortcut"), "{config}");
}

#[test]
fn pick_failure_removes_attempt_and_allows_a_new_test() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Pick Fail", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "pick-fail",
        "--name",
        "Pick Fail",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.fake.set("oc-profile.pick.rc", "2");
    let out = daemon.cli(&[
        "game",
        "test",
        "pick-fail",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(!config.contains("test_launched = true"), "{config}");
    let out = daemon.cli(&["game", "test-ok", "pick-fail"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    daemon.fake.clear("oc-profile.pick.rc");
    let out = daemon.cli(&[
        "game",
        "test",
        "pick-fail",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = daemon.cli(&["game", "test-ok", "pick-fail"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn failed_report_during_pick_removes_the_starting_attempt() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Pick Report", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "pick-report",
        "--name",
        "Pick Report",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.fake.set("oc-profile.pick.gate", "1");
    let socket = daemon.world.admin_socket();
    let test = std::thread::spawn(move || {
        let _ = raw_http(
            &socket,
            "POST",
            "/consoles/1/games/pick-report/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        );
    });
    wait_for_path(&daemon.fake.control.join("oc-profile.pick.started"));
    let report = daemon.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"source":"local","id":"pick-report","state":"ended","reason":"failed","message":"boom"}"#),
    );
    assert_eq!(report.status, 200, "{}", report.body);
    daemon.fake.clear("oc-profile.pick.gate");
    let _ = test.join();
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(!config.contains("test_launched = true"), "{config}");
    let out = daemon.cli(&["game", "test-ok", "pick-report"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
}

#[test]
fn test_ok_during_starting_launch_is_refused_then_approves_after_launch_returns() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "During", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "during",
        "--name",
        "During",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.fake.set("oc-profile.launch.gate", "1");
    let socket = daemon.world.admin_socket();
    let test = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/1/games/during/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    wait_for_path(&daemon.fake.control.join("oc-profile.launch.started"));
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(!config.contains("test_launched = true"), "{config}");
    let out = daemon.cli(&["game", "test-ok", "during"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    daemon.fake.clear("oc-profile.launch.gate");
    test.join().unwrap();
    let out = daemon.cli(&["game", "test-ok", "during"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn client_disconnect_at_pick_and_launch_continues_success_or_failure() {
    // Pick succeeds after disconnect: daemon task completes pick+launch+record.
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Drop Ok", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "drop-ok",
        "--name",
        "Drop Ok",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.fake.set("oc-profile.pick.gate", "1");
    let body = r#"{"profile":"a"}"#;
    let mut stream = UnixStream::connect(daemon.world.admin_socket()).unwrap();
    write!(
        stream,
        "POST /consoles/1/games/drop-ok/test HTTP/1.1\r\nHost: ocd\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    wait_for_path(&daemon.fake.control.join("oc-profile.pick.started"));
    drop(stream);
    daemon.fake.clear("oc-profile.pick.gate");
    wait_until("launched marker after drop", || {
        fs::read_to_string(daemon.world.config_path())
            .is_ok_and(|config| config.contains("test_launched = true"))
    });
    let out = daemon.cli(&["game", "test-ok", "drop-ok"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    // Launch fails after disconnect: no marker, approval refused.
    let daemon = Daemon::new();
    let fail_dir = make_game_dir(&daemon.world.home.join("Juegos"), "Drop Fail", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "drop-fail",
        "--name",
        "Drop Fail",
        "--dir",
        arg(&fail_dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.fake.set("oc-profile.launch.rc", "1");
    daemon.fake.set("oc-profile.launch.gate", "1");
    let mut stream = UnixStream::connect(daemon.world.admin_socket()).unwrap();
    write!(
        stream,
        "POST /consoles/1/games/drop-fail/test HTTP/1.1\r\nHost: ocd\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    wait_for_path(&daemon.fake.control.join("oc-profile.launch.started"));
    drop(stream);
    daemon.fake.clear("oc-profile.launch.gate");
    wait_until("failed launch request finished", || {
        !daemon
            .slot(1, "GET", "/session", None)
            .body
            .contains("opening")
    });
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(!config.contains("test_launched = true"), "{config}");
    let out = daemon.cli(&["game", "test-ok", "drop-fail"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));

    // Launch succeeds after disconnect: marker recorded, approval works.
    let daemon = Daemon::new();
    let ok_dir = make_game_dir(&daemon.world.home.join("Juegos"), "Drop Launch", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "drop-launch",
        "--name",
        "Drop Launch",
        "--dir",
        arg(&ok_dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.fake.set("oc-profile.launch.gate", "1");
    let mut stream = UnixStream::connect(daemon.world.admin_socket()).unwrap();
    write!(
        stream,
        "POST /consoles/1/games/drop-launch/test HTTP/1.1\r\nHost: ocd\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    wait_for_path(&daemon.fake.control.join("oc-profile.launch.started"));
    drop(stream);
    daemon.fake.clear("oc-profile.launch.gate");
    wait_until("launched marker after launch drop", || {
        fs::read_to_string(daemon.world.config_path())
            .is_ok_and(|config| config.contains("test_launched = true"))
    });
    let out = daemon.cli(&["game", "test-ok", "drop-launch"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn daemon_killed_during_pick_leaves_nothing_approvable_after_restart() {
    let mut daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Kill Pick", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "kill-pick",
        "--name",
        "Kill Pick",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.fake.set("oc-profile.pick.gate", "1");
    let socket = daemon.world.admin_socket();
    let test = std::thread::spawn(move || {
        let _ = raw_http(
            &socket,
            "POST",
            "/consoles/1/games/kill-pick/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        );
    });
    wait_for_path(&daemon.fake.control.join("oc-profile.pick.started"));
    daemon.child.kill_wait();
    daemon.fake.clear("oc-profile.pick.gate");
    let _ = test.join();
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(!config.contains("test_launched = true"), "{config}");
    let out = daemon.cli(&["game", "test-ok", "kill-pick"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    daemon.fake.set("ps.out", "1\n");
    daemon.restart();
    let out = daemon.cli(&["game", "test-ok", "kill-pick"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
}

#[test]
fn daemon_killed_during_launch_restart_refuses_and_allows_new_test() {
    let mut daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Kill Launch", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "kill-launch",
        "--name",
        "Kill Launch",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    daemon.fake.set("oc-profile.launch.gate", "1");
    let socket = daemon.world.admin_socket();
    let test = std::thread::spawn(move || {
        let _ = raw_http(
            &socket,
            "POST",
            "/consoles/1/games/kill-launch/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        );
    });
    wait_for_path(&daemon.fake.control.join("oc-profile.launch.started"));
    daemon.child.kill_wait();
    daemon.fake.clear("oc-profile.launch.gate");
    let _ = test.join();
    let out = daemon.cli(&["game", "test-ok", "kill-launch"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("systemctl --user start ocd"),
        "{}",
        stderr(&out)
    );
    daemon.fake.set("ps.out", "1\n");
    daemon.restart();
    let out = daemon.cli(&["game", "test-ok", "kill-launch"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let out = daemon.cli(&[
        "game",
        "test",
        "kill-launch",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = daemon.cli(&["game", "test-ok", "kill-launch"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn test_ok_with_daemon_stopped_refuses_and_after_restart_with_game_running_approves() {
    let mut daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Alive", "game.exe");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "alive",
        "--name",
        "Alive",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    let out = daemon.cli(&["game", "test", "alive", "--console", "1", "--profile", "a"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.child.kill_wait();
    wait_until("old daemon gone", || {
        raw_http(
            &daemon.world.admin_socket(),
            "GET",
            "/status",
            None,
            Some(Duration::from_millis(200)),
        )
        .is_err()
    });
    let before = fs::read(daemon.world.config_path()).unwrap();
    let out = daemon.cli(&["game", "test-ok", "alive"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("systemctl --user start ocd"),
        "{}",
        stderr(&out)
    );
    assert_eq!(fs::read(daemon.world.config_path()).unwrap(), before);
    daemon.fake.set("ps.out", "1\n");
    daemon.fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false,"game_state_known":true,"game":{"source":"local","id":"alive","state":"running"}}"#,
    );
    daemon.start();
    let out = daemon.cli(&["game", "test-ok", "alive"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(daemon.admin_local_game("alive").unwrap()["state"], "ready");
}

#[test]
fn confirming_another_game_in_folder_with_already_linked_shortcut_gets_no_link_or_proton() {
    let daemon = Daemon::new();
    let dir = make_game_dir(
        &daemon.world.home.join("Juegos"),
        "Shared Linked",
        "alpha.exe",
    );
    fs::write(dir.join("alpha2.exe"), b"alpha2\n").unwrap();
    fs::write(dir.join("beta2.exe"), b"beta2\n").unwrap();
    daemon.game_shortcut(
        "76561198000000612",
        "Alpha Linked",
        &dir,
        "alpha.exe",
        Some("GE-Proton11-14"),
    );
    let response = daemon.admin("GET", "/games", None);
    let detected_id = response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["detected"] == true)
        .and_then(|game| game["id"].as_str())
        .unwrap()
        .to_string();
    let out = daemon.cli(&[
        "game",
        "confirm",
        "owner",
        "--name",
        "Owner",
        "--dir",
        arg(&dir),
        "--exe",
        "alpha2.exe",
        "--from",
        &detected_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        daemon.admin_local_game("owner").unwrap()["proton"],
        "GE-Proton11-14"
    );
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert!(config.contains("detected_shortcut"), "{config}");
    let out = daemon.cli(&[
        "game",
        "confirm",
        "other",
        "--name",
        "Other",
        "--dir",
        arg(&dir),
        "--exe",
        "beta2.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        daemon.admin_local_game("other").unwrap()["proton"],
        "Proton - Experimental"
    );
    let config = fs::read_to_string(daemon.world.config_path()).unwrap();
    assert_eq!(config.matches("detected_shortcut").count(), 1, "{config}");
    let other = config.split("id = \"other\"").nth(1).unwrap();
    assert!(!other.contains("detected_shortcut"), "{config}");
}

#[test]
fn oversized_launch_metadata_refuses_ready_launch_with_clear_reason() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Oversized", "game.exe");
    let out = daemon.cli(&[
        "game",
        "add",
        "oversized",
        "--name",
        "Oversized",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.start_console(1);
    let meta = daemon
        .world
        .xdg_data_home
        .join("open-console/consoles/1/local-games-meta/oversized");
    fs::write(&meta, vec![b'x'; 70 * 1024]).unwrap();
    let pick = daemon.admin("POST", "/consoles/1/profile", Some(r#"{"profile":"a"}"#));
    assert_eq!(pick.status, 200, "{}", pick.body);
    let launch = daemon.admin(
        "POST",
        "/consoles/1/launch",
        Some(r#"{"source":"local","id":"oversized"}"#),
    );
    assert_eq!(launch.status, 409, "{}", launch.body);
    assert_eq!(launch.json()["error"]["code"], "game_not_available");
    let message = launch.json()["error"]["message"]
        .as_str()
        .unwrap_or("")
        .to_lowercase();
    assert!(
        message.contains("metadata") && (message.contains("large") || message.contains("limit")),
        "{}",
        launch.body
    );
    let slot_launch = daemon.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"oversized"}"#),
    );
    assert_eq!(slot_launch.status, 409, "{}", slot_launch.body);
    assert_eq!(slot_launch.json()["error"]["code"], "game_not_available");
    let slot_message = slot_launch.json()["error"]["message"]
        .as_str()
        .unwrap_or("")
        .to_lowercase();
    assert!(
        slot_message.contains("metadata")
            && (slot_message.contains("large") || slot_message.contains("limit")),
        "{}",
        slot_launch.body
    );
}

#[test]
fn test_launch_is_recorded_while_another_console_is_busy() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Busy", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "busy",
        "--name",
        "Busy",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    d.fake.set("run.gate", "1");
    let socket = d.world.admin_socket();
    let other = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/2/start",
            None,
            Some(Duration::from_secs(20)),
        )
        .map(|r| r.status)
    });
    wait_for_path(&d.fake.control.join("run.started"));
    let test = d.cli(&["game", "test", "busy", "--console", "1", "--profile", "a"]);
    d.fake.clear("run.gate");
    let _ = other.join();
    assert_eq!(test.status.code(), Some(0), "{}", stderr(&test));
    let out = d.cli(&["game", "test-ok", "busy"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn same_shortcut_in_two_accounts_still_lists_one_game_after_confirm() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Twice", "old.exe");
    make_game_dir(&d.world.home.join("Juegos"), "Twice", "new.exe");
    d.game_shortcut("1", "Twice", &dir, "old.exe", None);
    d.game_shortcut("2", "Twice", &dir, "old.exe", None);
    let response = d.admin("GET", "/games", None);
    let detected_id = response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["detected"] == true)
        .and_then(|game| game["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        "mine",
        "--name",
        "Mine",
        "--dir",
        arg(&dir),
        "--exe",
        "new.exe",
        "--proton",
        "GE-Proton11-14",
        "--from",
        &detected_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let games = d.admin("POST", "/games/rescan", None).json();
    let local: Vec<&Value> = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["source"] == "local")
        .collect();
    assert_eq!(local.len(), 1, "{local:?}");
}

#[test]
fn same_executable_with_different_names_counts_as_one_shortcut() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Same Exe", "old.exe");
    make_game_dir(&d.world.home.join("Juegos"), "Same Exe", "new.exe");
    d.game_shortcut("1", "Old Name", &dir, "old.exe", None);
    d.game_shortcut("2", "Other Name", &dir, "old.exe", None);
    let response = d.admin("GET", "/games", None);
    let detected_id = response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["detected"] == true)
        .and_then(|game| game["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        "mine",
        "--name",
        "Mine",
        "--dir",
        arg(&dir),
        "--exe",
        "new.exe",
        "--from",
        &detected_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(config.contains("detected_shortcut"), "{config}");
    let games = d.admin("POST", "/games/rescan", None).json();
    let local: Vec<&Value> = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["source"] == "local")
        .collect();
    assert_eq!(local.len(), 1, "{local:?}");
}

#[test]
fn two_games_each_in_two_accounts_do_not_use_folder_fallback() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Two Games", "alpha.exe");
    make_game_dir(&d.world.home.join("Juegos"), "Two Games", "beta.exe");
    make_game_dir(&d.world.home.join("Juegos"), "Two Games", "gamma2.exe");
    for account in ["1", "2"] {
        write_steam_shortcuts(
            &d.steam_root(),
            account,
            &[
                ShortcutFixture {
                    name: "Alpha",
                    exe: dir.join("alpha.exe"),
                    start: dir.clone(),
                    proton: Some("GE-Proton11-14"),
                    app_id: None,
                    launch_options: "",
                },
                ShortcutFixture {
                    name: "Beta",
                    exe: dir.join("beta.exe"),
                    start: dir.clone(),
                    proton: Some("GE-Proton11-14"),
                    app_id: None,
                    launch_options: "",
                },
            ],
        );
    }
    let out = d.cli(&[
        "game",
        "confirm",
        "mine",
        "--name",
        "Mine",
        "--dir",
        arg(&dir),
        "--exe",
        "gamma2.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(!config.contains("detected_shortcut"), "{config}");
    assert_eq!(
        d.admin_local_game("mine").unwrap()["proton"],
        "Proton - Experimental"
    );
    let games = d.admin("POST", "/games/rescan", None).json();
    let names: Vec<&str> = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["source"] == "local")
        .filter_map(|g| g["name"].as_str())
        .collect();
    assert!(
        names.contains(&"Mine") && names.contains(&"Alpha") && names.contains(&"Beta"),
        "{names:?}"
    );
}

#[test]
fn identical_confirm_keeps_a_starting_attempt() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Same", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "same",
        "--name",
        "Same",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    d.fake.set("oc-profile.launch.gate", "1");
    let socket = d.world.admin_socket();
    let test = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/1/games/same/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    wait_for_path(&d.fake.control.join("oc-profile.launch.started"));
    let out = d.cli(&[
        "game",
        "confirm",
        "same",
        "--name",
        "Same",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.fake.clear("oc-profile.launch.gate");
    let response = test.join().unwrap();
    assert_eq!(response.status, 200, "{}", response.body);
    let out = d.cli(&["game", "test-ok", "same"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn console_stop_during_launch_ends_attempt_with_truthful_error() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Stop Mid", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "stop-mid",
        "--name",
        "Stop Mid",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    d.fake.set("oc-profile.launch.gate", "1");
    d.fake.set("stop.gate", "1");
    let socket = d.world.admin_socket();
    let test = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/1/games/stop-mid/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    wait_for_path(&d.fake.control.join("oc-profile.launch.started"));
    let stop_socket = d.world.admin_socket();
    let stop = std::thread::spawn(move || {
        raw_http(
            &stop_socket,
            "POST",
            "/consoles/1/stop",
            None,
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    std::thread::sleep(Duration::from_millis(100));
    d.fake.clear("oc-profile.launch.gate");
    wait_for_path(&d.fake.control.join("stop.started"));
    d.fake.clear("stop.gate");
    let stopped = stop.join().unwrap();
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    let response = test.join().unwrap();
    assert_ne!(response.status, 200, "{}", response.body);
    let error = response.json()["error"]["message"]
        .as_str()
        .unwrap_or("")
        .to_lowercase();
    assert!(error.contains("stop"), "{}", response.body);
    assert!(!error.contains("config_in_use"), "{}", response.body);
    let out = d.cli(&["game", "test-ok", "stop-mid"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
}

#[test]
fn test_result_bookkeeping_succeeds_while_another_console_is_busy() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Result Busy", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "result-busy",
        "--name",
        "Result Busy",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    let out = d.cli(&[
        "game",
        "test",
        "result-busy",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.fake.set("run.gate", "1");
    let socket = d.world.admin_socket();
    let other = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/2/start",
            None,
            Some(Duration::from_secs(20)),
        )
        .map(|r| r.status)
    });
    wait_for_path(&d.fake.control.join("run.started"));
    let out = d.cli(&["game", "test-ok", "result-busy"]);
    d.fake.clear("run.gate");
    let _ = other.join();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn disk_error_recording_the_test_marker_is_reported_and_not_approvable() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Disk", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "disk",
        "--name",
        "Disk",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    fs::set_permissions(d.world.config_dir(), fs::Permissions::from_mode(0o500)).unwrap();
    let response = d.admin(
        "POST",
        "/consoles/1/games/disk/test",
        Some(r#"{"profile":"a"}"#),
    );
    fs::set_permissions(d.world.config_dir(), fs::Permissions::from_mode(0o700)).unwrap();
    assert_ne!(response.status, 200, "{}", response.body);
    let error = response.json()["error"]["message"]
        .as_str()
        .unwrap_or("")
        .to_lowercase();
    assert!(
        error.contains("opened") && error.contains("recorded"),
        "{}",
        response.body
    );
    let out = d.cli(&["game", "test-ok", "disk"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(!d.slot_has_local_game(1, "disk"));
}

#[test]
fn args_that_make_launch_metadata_too_large_are_refused_online_and_offline() {
    let long_arg = "a".repeat(1018);
    let args: Vec<&str> = std::iter::repeat_n(long_arg.as_str(), 64).collect();
    // Online add through the daemon.
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home, "H", "game.exe");
    let mut command = vec![
        "game",
        "add",
        "h",
        "--name",
        "H",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ];
    for value in &args {
        command.push("--arg");
        command.push(value);
    }
    let out = d.cli(&command);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let err = stderr(&out).to_lowercase();
    assert!(err.contains("metadata") && err.contains("limit"), "{err}");
    assert!(
        !d.world.config_path().exists()
            || !fs::read_to_string(d.world.config_path())
                .unwrap()
                .contains("\nid = \"h\"")
    );

    // Offline add and confirm with the same arguments.
    let env = TestEnv::new();
    let library = env.home.join(".local/share/Steam/steamapps");
    fs::create_dir_all(library.join("common")).unwrap();
    install_library_proton(&library, "Proton - Experimental");
    install_library_proton(&library, "Proton 11.0");
    install_compat_proton(&env.home, "GE-Proton11-14");
    let offline_dir = make_game_dir(&env.home, "H", "game.exe");
    for (subcommand, id) in [("add", "h-off"), ("confirm", "c-off")] {
        let mut command = vec![
            "game",
            subcommand,
            id,
            "--name",
            "H",
            "--dir",
            arg(&offline_dir),
            "--exe",
            "game.exe",
            "--proton",
            "GE-Proton11-14",
        ];
        for value in &args {
            command.push("--arg");
            command.push(value);
        }
        let out = env.ocd(&command);
        assert_eq!(out.status.code(), Some(1), "{subcommand}: {}", stdout(&out));
        let err = stderr(&out).to_lowercase();
        assert!(
            err.contains("metadata") && err.contains("limit"),
            "{subcommand}: {err}"
        );
    }
    // Online confirm too.
    let confirm_dir = make_game_dir(&d.world.home, "H", "game.exe");
    let mut command = vec![
        "game",
        "confirm",
        "c",
        "--name",
        "H",
        "--dir",
        arg(&confirm_dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ];
    for value in &args {
        command.push("--arg");
        command.push(value);
    }
    let out = d.cli(&command);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let err = stderr(&out).to_lowercase();
    assert!(err.contains("metadata") && err.contains("limit"), "{err}");
}

#[test]
fn reload_is_serialized_with_config_writers() {
    let d = Daemon::new();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(d.world.config_dir().join(".config.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX,) },
        0
    );
    let socket = d.world.admin_socket();
    let reload = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/config/reload",
            None,
            Some(Duration::from_secs(20)),
        )
        .unwrap()
        .status
    });
    std::thread::sleep(Duration::from_millis(500));
    let finished_while_locked = reload.is_finished();
    drop(lock);
    assert_eq!(reload.join().unwrap(), 200);
    assert!(
        !finished_while_locked,
        "reload read the config without the writers' lock"
    );
}

#[test]
fn confirming_another_exe_does_not_hide_shortcuts_that_share_one_executable() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Emu", "emu.exe");
    make_game_dir(&d.world.home.join("Juegos"), "Emu", "other.exe");
    let shortcut = |name: &'static str, rom: &'static str| ShortcutFixture {
        name,
        exe: dir.join("emu.exe"),
        start: dir.clone(),
        proton: None,
        app_id: None,
        launch_options: rom,
    };
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[
            shortcut("Zelda", "zelda.rom"),
            shortcut("Mario", "mario.rom"),
        ],
    );
    let out = d.cli(&[
        "game",
        "confirm",
        "mine",
        "--name",
        "Mine",
        "--dir",
        arg(&dir),
        "--exe",
        "other.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let games = d.admin("POST", "/games/rescan", None).json();
    let names: Vec<&str> = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["name"].as_str())
        .collect();
    assert!(
        names.contains(&"Zelda") && names.contains(&"Mario"),
        "{names:?}"
    );
}

#[test]
fn shortcut_identity_lists_distinct_options_and_dedups_account_copies() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Emu2", "emu.exe");
    let fixture = |name: &'static str, options: &'static str| ShortcutFixture {
        name,
        exe: dir.join("emu.exe"),
        start: dir.clone(),
        proton: None,
        app_id: None,
        launch_options: options,
    };
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[fixture("Zelda", "zelda.rom"), fixture("Mario", "mario.rom")],
    );
    write_steam_shortcuts(
        &d.steam_root(),
        "2",
        &[fixture("Zelda Renamed", "zelda.rom")],
    );
    let first = d.admin("POST", "/games/rescan", None).json();
    let detected: Vec<(String, String)> = first["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["source"] == "local" && g["detected"] == true)
        .map(|g| {
            (
                g["name"].as_str().unwrap().to_string(),
                g["id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let names: Vec<&str> = detected.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(detected.len(), 2, "{detected:?}");
    assert!(
        names.contains(&"Zelda") && names.contains(&"Mario"),
        "{names:?}"
    );
    assert_ne!(detected[0].1, detected[1].1, "{detected:?}");
    let second = d.admin("POST", "/games/rescan", None).json();
    let mut first_pairs = detected.clone();
    first_pairs.sort();
    let mut second_pairs: Vec<(String, String)> = second["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["source"] == "local" && g["detected"] == true)
        .map(|g| {
            (
                g["name"].as_str().unwrap().to_string(),
                g["id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    second_pairs.sort();
    assert_eq!(first_pairs, second_pairs);
}

#[test]
fn shortcut_identity_confirm_table_for_name_args_exe_and_folder_edits() {
    // Exact identity convenience: same exe, folder and parsed options equal to
    // the args links even when the name/id is the user's own.
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "EditName", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Zelda",
            exe: dir.join("emu.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "zelda.rom",
        }],
    );
    let out = d.cli(&[
        "game",
        "confirm",
        "zelda-new-name",
        "--name",
        "Renamed Zelda",
        "--dir",
        arg(&dir),
        "--exe",
        "emu.exe",
        "--arg",
        "zelda.rom",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(fs::read_to_string(d.world.config_path())
        .unwrap()
        .contains("detected_shortcut"));
    let games = d.admin("POST", "/games/rescan", None).json();
    assert_eq!(games["games"].as_array().unwrap().len(), 1, "{games}");

    // Edited args without --from: no guessing; both are listed and the hint
    // names the detected id and --from.
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "EditArgs1", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Zelda",
            exe: dir.join("emu.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "zelda.rom",
        }],
    );
    let detected_id = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        "zelda-args",
        "--name",
        "Edited Args",
        "--dir",
        arg(&dir),
        "--exe",
        "emu.exe",
        "--arg",
        "different.rom",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let stdout_text = stdout(&out);
    assert!(
        stdout_text.contains(&detected_id) && stdout_text.contains("--from"),
        "hint missing from confirm output: {stdout_text}"
    );
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(!config.contains("detected_shortcut"), "{config}");
    let names: Vec<String> = d.admin("POST", "/games/rescan", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["name"].as_str().map(str::to_string))
        .collect();
    assert!(
        names.contains(&"Edited Args".to_string()) && names.contains(&"Zelda".to_string()),
        "{names:?}"
    );

    // Edited args with two candidates also links/hides nothing.
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "EditArgs2", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[
            ShortcutFixture {
                name: "Zelda",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "zelda.rom",
            },
            ShortcutFixture {
                name: "Mario",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "mario.rom",
            },
        ],
    );
    let out = d.cli(&[
        "game",
        "confirm",
        "ambiguous-args",
        "--name",
        "Ambiguous",
        "--dir",
        arg(&dir),
        "--exe",
        "emu.exe",
        "--arg",
        "other.rom",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(!config.contains("detected_shortcut"), "{config}");
    let names: Vec<String> = d.admin("POST", "/games/rescan", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["name"].as_str().map(str::to_string))
        .collect();
    assert!(
        names.contains(&"Zelda".to_string()) && names.contains(&"Mario".to_string()),
        "{names:?}"
    );

    // Edited exe in a folder with one shortcut: no guessing, both listed,
    // hint suggests --from.
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "EditExe", "emu.exe");
    make_game_dir(&d.world.home.join("Juegos"), "EditExe", "other.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Zelda",
            exe: dir.join("emu.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "",
        }],
    );
    let detected_id = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        "edited-exe",
        "--name",
        "Edited Exe",
        "--dir",
        arg(&dir),
        "--exe",
        "other.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains(&detected_id) && stdout(&out).contains("--from"),
        "{}",
        stdout(&out)
    );
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(!config.contains("detected_shortcut"), "{config}");
    let names: Vec<String> = d.admin("POST", "/games/rescan", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["name"].as_str().map(str::to_string))
        .collect();
    assert!(
        names.contains(&"Edited Exe".to_string()) && names.contains(&"Zelda".to_string()),
        "{names:?}"
    );

    // Edited folder with one matching candidate: no guessing either.
    let d = Daemon::new();
    let original = make_game_dir(&d.world.home.join("Juegos"), "EditFolderOld", "emu.exe");
    let moved = make_game_dir(&d.world.home.join("Juegos"), "EditFolderNew", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Zelda",
            exe: original.join("emu.exe"),
            start: original.clone(),
            proton: None,
            app_id: None,
            launch_options: "zelda.rom",
        }],
    );
    let out = d.cli(&[
        "game",
        "confirm",
        "edited-folder",
        "--name",
        "Zelda",
        "--dir",
        arg(&moved),
        "--exe",
        "emu.exe",
        "--arg",
        "zelda.rom",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(!config.contains("detected_shortcut"), "{config}");
    let names: Vec<String> = d.admin("POST", "/games/rescan", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["name"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        names.iter().filter(|name| *name == "Zelda").count(),
        2,
        "{names:?}"
    );

    // Confirming a different exe in a folder with two option variants leaves both.
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "SharedEmu", "emu.exe");
    make_game_dir(&d.world.home.join("Juegos"), "SharedEmu", "other.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[
            ShortcutFixture {
                name: "Zelda",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "zelda.rom",
            },
            ShortcutFixture {
                name: "Mario",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "mario.rom",
            },
        ],
    );
    let out = d.cli(&[
        "game",
        "confirm",
        "shared-exe",
        "--name",
        "Shared",
        "--dir",
        arg(&dir),
        "--exe",
        "other.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(!config.contains("detected_shortcut"), "{config}");
    let names: Vec<String> = d.admin("POST", "/games/rescan", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["name"].as_str().map(str::to_string))
        .collect();
    assert!(
        names.contains(&"Zelda".to_string()) && names.contains(&"Mario".to_string()),
        "{names:?}"
    );
}

#[test]
fn reload_and_test_results_never_leave_memory_different_from_file() {
    let d = Daemon::new();
    let mut games = Vec::new();
    for i in 0..6 {
        let id = format!("race-{i}");
        let dir = make_game_dir(
            &d.world.home.join("Juegos"),
            &format!("Race {i}"),
            "game.exe",
        );
        let out = d.cli(&[
            "game",
            "confirm",
            &id,
            "--name",
            &format!("Race {i}"),
            "--dir",
            arg(&dir),
            "--exe",
            "game.exe",
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        games.push((id, i % 2 == 0));
    }
    d.start_console(1);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut reloaders = Vec::new();
    for _ in 0..3 {
        let socket = d.world.admin_socket();
        let stop = stop.clone();
        reloaders.push(std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let response = raw_http(
                    &socket,
                    "POST",
                    "/config/reload",
                    None,
                    Some(Duration::from_secs(10)),
                )
                .expect("reload request");
                assert_eq!(response.status, 200, "{}", response.body);
                std::thread::sleep(Duration::from_millis(1));
            }
        }));
    }
    for (id, worked) in &games {
        let out = d.cli(&["game", "test", id, "--console", "1", "--profile", "a"]);
        assert_eq!(out.status.code(), Some(0), "test {id}: {}", stderr(&out));
        let out = if *worked {
            d.cli(&["game", "test-ok", id])
        } else {
            d.cli(&["game", "test-fail", id, "--reason", "race fail"])
        };
        assert_eq!(out.status.code(), Some(0), "result {id}: {}", stderr(&out));
        let ended =
            format!(r#"{{"source":"local","id":"{id}","state":"ended","reason":"exited"}}"#);
        let report = d.slot(1, "POST", "/session/game-state", Some(&ended));
        assert_eq!(report.status, 200, "{}", report.body);
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for thread in reloaders {
        thread.join().unwrap();
    }
    let config_text = fs::read_to_string(d.world.config_path()).unwrap();
    let config: toml::Value = toml::from_str(&config_text).unwrap();
    let admin = d.admin("GET", "/games", None).json();
    for (id, worked) in &games {
        let admin_game = admin["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["source"] == "local" && g["id"] == *id)
            .unwrap_or_else(|| panic!("missing admin game {id}"));
        let file_game = config["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"].as_str() == Some(id.as_str()))
            .unwrap_or_else(|| panic!("missing file game {id}"));
        let file_state = file_game
            .get("state")
            .and_then(toml::Value::as_str)
            .unwrap_or("ready");
        assert_eq!(admin_game["state"], file_state, "game {id}: {config_text}");
        if *worked {
            assert_eq!(file_state, "ready", "game {id}: {config_text}");
            assert!(admin_game["reason"].is_null(), "game {id}: {admin_game}");
        } else {
            assert_eq!(file_state, "pending", "game {id}: {config_text}");
            assert_eq!(admin_game["reason"], "race fail", "game {id}: {admin_game}");
            assert_eq!(
                file_game.get("reason").and_then(toml::Value::as_str),
                Some("race fail"),
                "game {id}: {config_text}"
            );
        }
    }
}

#[test]
fn failed_console_stop_cancels_test_with_truthful_stop_failure() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Stop Fail", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "stop-fail",
        "--name",
        "Stop Fail",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    d.fake.set("oc-profile.launch.gate", "1");
    let socket = d.world.admin_socket();
    let test = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/1/games/stop-fail/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    wait_for_path(&d.fake.control.join("oc-profile.launch.started"));
    d.fake.set("container-inspect.rc", "1");
    let stop_socket = d.world.admin_socket();
    let stop = std::thread::spawn(move || {
        raw_http(
            &stop_socket,
            "POST",
            "/consoles/1/stop",
            None,
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    std::thread::sleep(Duration::from_millis(100));
    d.fake.clear("oc-profile.launch.gate");
    let stopped = stop.join().unwrap();
    assert_ne!(stopped.status, 200, "{}", stopped.body);
    let response = test.join().unwrap();
    assert_ne!(response.status, 200, "{}", response.body);
    let error = response.json()["error"]["message"]
        .as_str()
        .unwrap_or("")
        .to_lowercase();
    assert!(
        error.contains("stop") && error.contains("fail"),
        "{}",
        response.body
    );
}

#[test]
fn confirm_without_from_lists_both_and_prints_hint_in_same_folder() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "SkyrimModded", "skyrim.exe");
    fs::write(dir.join("SkyrimSE.exe"), b"original exe\n").unwrap();
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Skyrim",
            exe: dir.join("SkyrimSE.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "",
        }],
    );
    let response = d.admin("GET", "/games", None);
    let detected_id = response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        "modded",
        "--name",
        "Skyrim",
        "--dir",
        arg(&dir),
        "--exe",
        "skyrim.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let stdout_text = stdout(&out);
    assert!(
        stdout_text.contains(&detected_id) && stdout_text.contains("--from"),
        "{stdout_text}"
    );
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(!config.contains("detected_shortcut"), "{config}");
    let names: Vec<String> = d.admin("POST", "/games/rescan", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["name"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        names.iter().filter(|name| *name == "Skyrim").count(),
        2,
        "{names:?}"
    );

    // The API response also carries the additive hint.
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "modded-api",
                "name": "Skyrim",
                "dir": dir,
                "exe": "skyrim.exe"
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let body = response.json();
    let hint = body["hint"].as_str().unwrap_or("");
    assert!(
        hint.contains(&detected_id) && hint.contains("--from"),
        "{body}"
    );
    assert_eq!(
        body["link_hint"]["shortcuts"][0]["id"], detected_id,
        "{body}"
    );
    assert_eq!(body["linked_shortcut"], Value::Null, "{body}");
}

#[test]
fn confirm_from_links_explicit_id_and_edit_keeps_link() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "EditDir", "game.exe");
    fs::create_dir_all(dir.join("bin")).unwrap();
    fs::write(dir.join("bin/new.exe"), b"new exe\n").unwrap();
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Edit",
            exe: dir.join("game.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "",
        }],
    );
    let detected_id = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        "mine",
        "--name",
        "Mine",
        "--dir",
        arg(&dir),
        "--exe",
        "bin/new.exe",
        "--from",
        &detected_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(config.contains("detected_shortcut"), "{config}");
    let names: Vec<String> = d.admin("POST", "/games/rescan", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["name"].as_str().map(str::to_string))
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");

    let out = d.cli(&[
        "game",
        "confirm",
        "mine",
        "--name",
        "Mine",
        "--dir",
        arg(&dir.join("bin")),
        "--exe",
        "new.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(config.contains("detected_shortcut"), "{config}");
    let games = d.admin("POST", "/games/rescan", None).json();
    assert_eq!(games["games"].as_array().unwrap().len(), 1, "{games}");
}

#[test]
fn explicit_from_unknown_and_already_linked_are_refused() {
    let d = Daemon::new();
    let dir_a = make_game_dir(&d.world.home.join("Juegos"), "FromA", "a.exe");
    let dir_b = make_game_dir(&d.world.home.join("Juegos"), "FromB", "b.exe");
    d.game_shortcut("1", "Alpha", &dir_a, "a.exe", None);
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[
            ShortcutFixture {
                name: "Alpha",
                exe: dir_a.join("a.exe"),
                start: dir_a.clone(),
                proton: None,
                app_id: None,
                launch_options: "",
            },
            ShortcutFixture {
                name: "Beta",
                exe: dir_b.join("b.exe"),
                start: dir_b.clone(),
                proton: None,
                app_id: None,
                launch_options: "",
            },
        ],
    );
    let detected: Vec<(String, String)> = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["detected"] == true)
        .map(|g| {
            (
                g["name"].as_str().unwrap().to_string(),
                g["id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let alpha_id = detected
        .iter()
        .find(|(name, _)| name == "Alpha")
        .unwrap()
        .1
        .clone();
    let beta_id = detected
        .iter()
        .find(|(name, _)| name == "Beta")
        .unwrap()
        .1
        .clone();
    let out = d.cli(&[
        "game",
        "confirm",
        "owner",
        "--name",
        "Owner",
        "--dir",
        arg(&dir_a),
        "--exe",
        "a.exe",
        "--from",
        &alpha_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let before = fs::read(d.world.config_path()).unwrap();
    let out = d.cli(&[
        "game",
        "confirm",
        "other",
        "--name",
        "Other",
        "--dir",
        arg(&dir_b),
        "--exe",
        "b.exe",
        "--from",
        &alpha_id,
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("already linked") && stderr(&out).contains("owner"),
        "{}",
        stderr(&out)
    );
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);

    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "unknown-from",
                "name": "Unknown",
                "dir": dir_b,
                "exe": "b.exe",
                "from": "missing-detected-id"
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 400, "{}", response.body);
    assert!(
        response.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not found"),
        "{}",
        response.body
    );
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);

    // Switching an existing linked game to another unlinked shortcut works.
    let out = d.cli(&[
        "game",
        "confirm",
        "owner",
        "--name",
        "Owner",
        "--dir",
        arg(&dir_b),
        "--exe",
        "b.exe",
        "--from",
        &beta_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let names: Vec<String> = d.admin("POST", "/games/rescan", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["detected"] == true)
        .filter_map(|g| g["name"].as_str().map(str::to_string))
        .collect();
    assert!(names.contains(&"Alpha".to_string()), "{names:?}");
    assert!(!names.contains(&"Beta".to_string()), "{names:?}");
}

#[test]
fn editing_linked_game_keeps_link_and_removing_lists_shortcut_again() {
    let d = Daemon::new();
    let old_dir = make_game_dir(&d.world.home.join("Juegos"), "LinkedOld", "old.exe");
    let new_dir = make_game_dir(&d.world.home.join("Juegos"), "LinkedNew", "new.exe");
    d.game_shortcut("1", "Linked", &old_dir, "old.exe", None);
    let detected_id = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        "own",
        "--name",
        "Linked",
        "--dir",
        arg(&old_dir),
        "--exe",
        "old.exe",
        "--from",
        &detected_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    let link_line = config
        .lines()
        .find(|line| line.starts_with("detected_shortcut = "))
        .unwrap()
        .to_string();
    for (name, dir, exe, extra_args) in [
        ("Renamed", old_dir.clone(), "old.exe", vec![]),
        ("Renamed", new_dir.clone(), "new.exe", vec!["--flag"]),
    ] {
        let mut command = vec![
            "game",
            "confirm",
            "own",
            "--name",
            name,
            "--dir",
            arg(&dir),
            "--exe",
            exe,
        ];
        for value in &extra_args {
            command.push("--arg");
            command.push(value);
        }
        let out = d.cli(&command);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        let config = fs::read_to_string(d.world.config_path()).unwrap();
        assert!(config.contains(&link_line), "{config}");
        let games = d.admin("POST", "/games/rescan", None).json();
        assert_eq!(games["games"].as_array().unwrap().len(), 1, "{games}");
    }
    let out = d.cli(&["game", "remove", "own"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let games = d.admin("POST", "/games/rescan", None).json();
    let detected: Vec<&str> = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["detected"] == true)
        .filter_map(|g| g["name"].as_str())
        .collect();
    assert_eq!(detected, vec!["Linked"], "{games}");
}

#[test]
fn launch_options_are_complete_and_parsed_as_five_arguments() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Retro", "retroarch.exe");
    let options = "-L \"D:\\emulators\\retroarch\\cores\\snes9x_libretro.dll\" --config \"D:\\emulators\\retroarch\\player-one.cfg\" \"D:\\roms\\snes\\The Legend of Zelda.sfc\"";
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Retro",
            exe: dir.join("retroarch.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: options,
        }],
    );
    let games = d.admin("POST", "/games/rescan", None).json();
    let game = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .unwrap();
    assert_eq!(game["launch_options"], options, "{game}");
    let args: Vec<&str> = game["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    assert_eq!(
        args,
        vec![
            "-L",
            "D:\\emulators\\retroarch\\cores\\snes9x_libretro.dll",
            "--config",
            "D:\\emulators\\retroarch\\player-one.cfg",
            "D:\\roms\\snes\\The Legend of Zelda.sfc",
        ],
        "{game}"
    );
    let mut command = vec![
        "game",
        "confirm",
        "retro",
        "--name",
        "Retro",
        "--dir",
        arg(&dir),
        "--exe",
        "retroarch.exe",
    ];
    for value in &args {
        command.push("--arg");
        command.push(value);
    }
    let out = d.cli(&command);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config =
        toml::from_str::<toml::Value>(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    let saved = config["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"].as_str() == Some("retro"))
        .unwrap();
    assert_eq!(
        saved["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect::<Vec<_>>(),
        args
    );
    let after = d.admin("POST", "/games/rescan", None).json();
    assert_eq!(after["games"].as_array().unwrap().len(), 1, "{after}");
}

#[test]
fn launch_options_with_double_spaces_are_distinct_identities() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Spaces", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[
            ShortcutFixture {
                name: "Two Spaces",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "\"Game  II.iso\"",
            },
            ShortcutFixture {
                name: "One Space",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "\"Game II.iso\"",
            },
        ],
    );
    let games = d.admin("POST", "/games/rescan", None).json();
    let detected: Vec<&Value> = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["detected"] == true)
        .collect();
    assert_eq!(detected.len(), 2, "{detected:?}");
    assert_ne!(detected[0]["id"], detected[1]["id"], "{detected:?}");
    let two = detected.iter().find(|g| g["name"] == "Two Spaces").unwrap();
    let one = detected.iter().find(|g| g["name"] == "One Space").unwrap();
    assert_eq!(two["args"], json!(["Game  II.iso"]), "{two}");
    assert_eq!(one["args"], json!(["Game II.iso"]), "{one}");
}

#[test]
fn special_or_oversized_launch_options_are_never_silently_dropped() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Special", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[
            ShortcutFixture {
                name: "Command Placeholder",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "VK_ICD_FILENAMES=x.json %command%",
            },
            ShortcutFixture {
                name: "Too Long",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: &"x".repeat(17 * 1024),
            },
        ],
    );
    let games = d.admin("POST", "/games/rescan", None).json();
    let special = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == "Command Placeholder")
        .unwrap();
    assert_eq!(
        special["launch_options"], "VK_ICD_FILENAMES=x.json %command%",
        "{special}"
    );
    assert!(special.get("args").is_none(), "{special}");
    assert_eq!(special["state"], "pending", "{special}");
    assert!(
        special["reason"]
            .as_str()
            .unwrap_or("")
            .contains("fill them in by hand"),
        "{special}"
    );
    let too_long = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == "Too Long")
        .unwrap();
    assert!(too_long.get("launch_options").is_none(), "{too_long}");
    assert!(too_long.get("args").is_none(), "{too_long}");
    assert_eq!(too_long["state"], "unavailable", "{too_long}");
    let reason = too_long["reason"].as_str().unwrap_or("").to_lowercase();
    assert!(
        reason.contains("launch options") && reason.contains("too long"),
        "{too_long}"
    );
}

#[test]
fn slot_launch_of_configured_unavailable_game_says_safe_reason() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Gone", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "gone",
        "--name",
        "Gone",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    let pick = d.slot(1, "POST", "/session/profile", Some(r#"{"profile":"a"}"#));
    assert_eq!(pick.status, 200, "{}", pick.body);
    fs::remove_dir_all(&dir).unwrap();
    let launch = d.slot(
        1,
        "POST",
        "/session/launch",
        Some(r#"{"source":"local","id":"gone"}"#),
    );
    assert_eq!(launch.status, 409, "{}", launch.body);
    assert_eq!(launch.json()["error"]["code"], "game_not_ready");
    let message = launch.json()["error"]["message"]
        .as_str()
        .unwrap_or("")
        .to_lowercase();
    assert!(
        message.contains("folder does not exist") || message.contains("not ready"),
        "{}",
        launch.body
    );
    assert!(!launch.body.contains("/var/tmp"), "{}", launch.body);
    assert!(!launch.body.contains("Juegos"), "{}", launch.body);
}

// Minimal WebSocket text-frame client for event assertions.
struct WsClient {
    stream: UnixStream,
    buffer: Vec<u8>,
}

impl WsClient {
    fn connect(socket: &Path, target: &str, world: &TestEnv) -> Self {
        let _ = world;
        let mut stream = UnixStream::connect(socket).expect("connect ws");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .write_all(
                format!(
                    "GET {target} HTTP/1.1\r\nHost: ocd\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
        let mut buffer = Vec::new();
        loop {
            let mut chunk = [0u8; 1024];
            let read = stream.read(&mut chunk).expect("read ws handshake");
            assert!(read > 0, "connection closed during ws handshake");
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                buffer.drain(..position + 4);
                break;
            }
        }
        Self { stream, buffer }
    }

    fn read_json(&mut self) -> Option<Value> {
        loop {
            match self.take_frame() {
                Some(Some(payload)) if payload.is_empty() => {}
                Some(Some(payload)) => {
                    return Some(serde_json::from_slice(&payload).expect("event JSON"));
                }
                Some(None) => return None,
                None => {}
            }
            let mut chunk = [0u8; 4096];
            match self.stream.read(&mut chunk) {
                Ok(0) | Err(_) => return None,
                Ok(read) => self.buffer.extend_from_slice(&chunk[..read]),
            }
        }
    }

    fn take_frame(&mut self) -> Option<Option<Vec<u8>>> {
        if self.buffer.len() < 2 {
            return None;
        }
        let opcode = self.buffer[0] & 0x0f;
        let mut offset = 2;
        let len = match self.buffer[1] & 0x7f {
            126 => {
                if self.buffer.len() < 4 {
                    return None;
                }
                offset = 4;
                u16::from_be_bytes([self.buffer[2], self.buffer[3]]) as usize
            }
            127 => {
                if self.buffer.len() < 10 {
                    return None;
                }
                offset = 10;
                u64::from_be_bytes(self.buffer[2..10].try_into().unwrap()) as usize
            }
            other => other as usize,
        };
        if self.buffer.len() < offset + len {
            return None;
        }
        let payload = self.buffer[offset..offset + len].to_vec();
        self.buffer.drain(..offset + len);
        if opcode == 1 {
            Some(Some(payload))
        } else if opcode == 8 {
            Some(None)
        } else {
            Some(Some(Vec::new()))
        }
    }
}

fn read_matching_event(ws: &mut WsClient, mut matches: impl FnMut(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match ws.read_json() {
            Some(event) if matches(&event) => return event,
            Some(_) => {}
            None => panic!("event stream closed"),
        }
    }
    panic!("timed out waiting for matching event");
}

#[test]
fn a_terminal_user_can_see_the_launch_options_of_a_detected_game() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Emu", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Zelda",
            exe: dir.join("emu.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "-f \"D:\\roms\\zelda.iso\"",
        }],
    );
    let out = d.cli(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let listed = stdout(&out);
    assert!(listed.contains("zelda.iso"), "{listed}");
    assert!(
        listed.contains("-f \"D:\\roms\\zelda.iso\""),
        "full launch options missing: {listed}"
    );
    assert!(
        listed.contains(r"--arg '-f' --arg 'D:'\\'roms'\\'zelda.iso'"),
        "ready-made --arg values missing: {listed}"
    );
    let out = d.cli(&["game", "rescan"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let rescanned = stdout(&out);
    assert!(rescanned.contains("zelda.iso"), "{rescanned}");
    assert!(
        rescanned.contains(r"--arg '-f' --arg 'D:'\\'roms'\\'zelda.iso'"),
        "{rescanned}"
    );
}

#[test]
fn confirm_carries_detected_launch_options_by_default_and_explicit_empty_means_none() {
    // Detected id without --arg carries the parsed options.
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Emu", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Zelda",
            exe: dir.join("emu.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "-f \"D:\\roms\\zelda.iso\"",
        }],
    );
    let detected_id = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        &detected_id,
        "--name",
        "Zelda",
        "--dir",
        arg(&dir),
        "--exe",
        "emu.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config =
        toml::from_str::<toml::Value>(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    let saved = config["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"].as_str() == Some(detected_id.as_str()))
        .unwrap();
    assert_eq!(
        saved["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["-f", "D:\\roms\\zelda.iso"],
        "{saved}"
    );

    // Explicit empty list from the CLI means no arguments.
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Emu", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Zelda",
            exe: dir.join("emu.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "-f \"D:\\roms\\zelda.iso\"",
        }],
    );
    let detected_id = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        &detected_id,
        "--name",
        "Zelda",
        "--dir",
        arg(&dir),
        "--exe",
        "emu.exe",
        "--no-args",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config =
        toml::from_str::<toml::Value>(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    let saved = config["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"].as_str() == Some(detected_id.as_str()))
        .unwrap();
    assert!(
        saved.get("args").is_none() || saved["args"].as_array().is_some_and(|args| args.is_empty()),
        "{saved}"
    );

    // Explicit empty list from the API means no arguments.
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Emu", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Zelda",
            exe: dir.join("emu.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "-f \"D:\\roms\\zelda.iso\"",
        }],
    );
    let detected_id = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": detected_id,
                "name": "Zelda",
                "dir": arg(&dir),
                "exe": "emu.exe",
                "args": []
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let config =
        toml::from_str::<toml::Value>(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    let saved = config["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"].as_str() == Some(detected_id.as_str()))
        .unwrap();
    assert!(
        saved.get("args").is_none() || saved["args"].as_array().is_some_and(|args| args.is_empty()),
        "{saved}"
    );
}

#[test]
fn confirm_of_unparseable_launch_options_works_and_says_they_were_not_carried() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Special", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Special",
            exe: dir.join("emu.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "VK_ICD_FILENAMES=x.json %command%",
        }],
    );
    let detected = d.admin("GET", "/games", None).json();
    let game = detected["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .unwrap();
    let detected_id = game["id"].as_str().unwrap().to_string();
    let note = game["reason"].as_str().unwrap_or("").to_lowercase();
    assert!(
        note.contains("launch options") && note.contains("not carry"),
        "entry note must say the launch options will not be carried: {game}"
    );
    let out = d.cli(&[
        "game",
        "confirm",
        &detected_id,
        "--name",
        "Special",
        "--dir",
        arg(&dir),
        "--exe",
        "emu.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out).to_lowercase();
    assert!(
        text.contains("launch options") && text.contains("not carried"),
        "confirm must say the launch options were not carried: {}",
        stdout(&out)
    );
    let config =
        toml::from_str::<toml::Value>(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    let saved = config["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"].as_str() == Some(detected_id.as_str()))
        .unwrap();
    assert!(
        saved.get("args").is_none() || saved["args"].as_array().is_some_and(|args| args.is_empty()),
        "{saved}"
    );

    // The API also reports the warning additively.
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Special", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Special",
            exe: dir.join("emu.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "VK_ICD_FILENAMES=x.json %command%",
        }],
    );
    let detected_id = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": detected_id,
                "name": "Special",
                "dir": arg(&dir),
                "exe": "emu.exe"
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let warning = response.json()["warning"]
        .as_str()
        .unwrap_or("")
        .to_lowercase();
    assert!(
        warning.contains("launch options") && warning.contains("not carried"),
        "{}",
        response.body
    );
}

#[test]
fn editing_a_confirmed_game_without_args_clears_them_as_before() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Manual", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "manual",
        "--name",
        "Manual",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
        "--arg",
        "--windowed",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config =
        toml::from_str::<toml::Value>(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    assert_eq!(config["games"][0]["args"].as_array().unwrap().len(), 1);
    let out = d.cli(&[
        "game",
        "confirm",
        "manual",
        "--name",
        "Manual",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config =
        toml::from_str::<toml::Value>(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    let saved = &config["games"][0];
    assert!(
        saved.get("args").is_none() || saved["args"].as_array().is_some_and(|args| args.is_empty()),
        "{saved}"
    );
}

#[test]
fn from_naming_a_shortcut_linked_by_its_detected_id_says_already_linked() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Linked", "a.exe");
    d.game_shortcut("1", "Alpha", &dir, "a.exe", None);
    let detected_id = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        &detected_id,
        "--name",
        "Alpha",
        "--dir",
        arg(&dir),
        "--exe",
        "a.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let before = fs::read(d.world.config_path()).unwrap();
    let out = d.cli(&[
        "game",
        "confirm",
        "other",
        "--name",
        "Other",
        "--dir",
        arg(&dir),
        "--exe",
        "a.exe",
        "--from",
        &detected_id,
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let err = stderr(&out);
    assert!(
        err.contains("already linked") && err.contains(&detected_id),
        "{err}"
    );
    assert!(!err.contains("not found"), "{err}");
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
}

#[test]
fn confirm_link_hint_is_a_complete_command() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "SkyrimModded", "skyrim.exe");
    fs::write(dir.join("SkyrimSE.exe"), b"original exe\n").unwrap();
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Skyrim",
            exe: dir.join("SkyrimSE.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "",
        }],
    );
    let detected_id = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        "modded",
        "--name",
        "Skyrim",
        "--dir",
        arg(&dir),
        "--exe",
        "skyrim.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    let hint = text
        .lines()
        .find_map(|line| line.strip_prefix("hint: "))
        .unwrap_or_else(|| panic!("missing hint in {text}"));
    assert!(
        hint.contains("ocd game confirm modded")
            && hint.contains("--name Skyrim")
            && hint.contains("--dir")
            && hint.contains("--exe skyrim.exe")
            && hint.contains("--from")
            && hint.contains(&detected_id),
        "hint is not a working command: {hint}"
    );
    assert!(!hint.contains("<detected-id>"), "{hint}");
}

#[test]
fn key_value_launch_options_after_the_first_token_are_plain_arguments() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "KeyValue", "emu.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[
            ShortcutFixture {
                name: "KeyValue Args",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "+set k=v -ResX=1920 ResX=1920",
            },
            ShortcutFixture {
                name: "Leading KeyValue",
                exe: dir.join("emu.exe"),
                start: dir.clone(),
                proton: None,
                app_id: None,
                launch_options: "ResX=1920",
            },
        ],
    );
    let games = d.admin("POST", "/games/rescan", None).json();
    for (name, expected) in [
        (
            "KeyValue Args",
            vec!["+set", "k=v", "-ResX=1920", "ResX=1920"],
        ),
        ("Leading KeyValue", vec!["ResX=1920"]),
    ] {
        let game = games["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["name"] == name)
            .unwrap_or_else(|| panic!("missing {name}: {games}"));
        assert_eq!(game["state"], "pending", "{game}");
        assert_eq!(
            game["args"]
                .as_array()
                .map(|args| args.iter().map(|v| v.as_str().unwrap()).collect::<Vec<_>>()),
            Some(expected),
            "{game}"
        );
    }
}

#[test]
fn the_game_observer_clears_a_test_marker_without_blocking_an_async_worker() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Observer", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "observer",
        "--name",
        "Observer",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    let out = d.cli(&[
        "game",
        "test",
        "observer",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(fs::read_to_string(d.world.config_path())
        .unwrap()
        .contains("test_launched = true"));
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(d.world.config_dir().join(".config.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX) },
        0
    );
    let started = Instant::now();
    let report = d.slot(
        1,
        "POST",
        "/session/game-state",
        Some(
            r#"{"source":"local","id":"observer","state":"ended","reason":"failed","message":"boom"}"#,
        ),
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "game-state report blocked on the config lock: {:?}",
        started.elapsed()
    );
    assert_eq!(report.status, 200, "{}", report.body);
    assert!(fs::read_to_string(d.world.config_path())
        .unwrap()
        .contains("test_launched = true"));
    drop(lock);
    wait_until("test marker cleared after config lock release", || {
        fs::read_to_string(d.world.config_path())
            .is_ok_and(|config| !config.contains("test_launched = true"))
    });
}

#[test]
fn deferred_old_attempt_cleanup_keeps_a_retry_marker_approvable() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Retry Race", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "retry-race",
        "--name",
        "Retry Race",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    let out = d.cli(&[
        "game",
        "test",
        "retry-race",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(d.world.config_dir().join(".config.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX) },
        0
    );
    let failed = r#"{"source":"local","id":"retry-race","state":"ended","reason":"failed","message":"boom"}"#;
    let report = d.slot(1, "POST", "/session/game-state", Some(failed));
    assert_eq!(report.status, 200, "{}", report.body);
    let socket = d.world.admin_socket();
    let retry = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/1/games/retry-race/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    std::thread::sleep(Duration::from_millis(150));
    drop(lock);
    let response = retry.join().expect("retry thread");
    assert_eq!(response.status, 200, "{}", response.body);
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(config.contains("test_launched = true"), "{config}");
    let out = d.cli(&["game", "test-ok", "retry-race"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn slot_stale_ended_report_offloads_marker_cleanup_from_the_async_worker() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Stale Slot", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "stale-slot",
        "--name",
        "Stale Slot",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    let config = config.replace(
        "state = \"pending\"",
        "state = \"pending\"\ntest_launched = true",
    );
    fs::write(d.world.config_path(), config).unwrap();
    let reload = d.admin("POST", "/config/reload", None);
    assert_eq!(reload.status, 200, "{}", reload.body);
    assert!(fs::read_to_string(d.world.config_path())
        .unwrap()
        .contains("test_launched = true"));
    d.start_console(1);
    d.fake.set("oc-profile.pick.gate", "1");
    let socket = d.world.admin_socket();
    let launch = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/1/games/stale-slot/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    wait_for_path(&d.fake.control.join("oc-profile.pick.started"));
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(d.world.config_dir().join(".config.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX) },
        0
    );
    let report_socket = d.world.slot_socket(1);
    let report = std::thread::spawn(move || {
        raw_http(
            &report_socket,
            "POST",
            "/session/game-state",
            Some(r#"{"source":"local","id":"stale-slot","state":"ended","reason":"failed","message":"boom"}"#),
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(2) && !report.is_finished() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        report.is_finished(),
        "game-state report blocked the async worker on the config lock"
    );
    let response = report.join().unwrap();
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(fs::read_to_string(d.world.config_path())
        .unwrap()
        .contains("test_launched = true"));
    drop(lock);
    wait_until(
        "stale test marker cleared after config lock release",
        || {
            fs::read_to_string(d.world.config_path())
                .is_ok_and(|config| !config.contains("test_launched = true"))
        },
    );
    d.fake.clear("oc-profile.pick.gate");
    let _ = launch.join();
}

#[test]
fn admin_listing_contract_exposes_args_and_no_conhost_for_configured_games() {
    let d = Daemon::new();
    let dir_one = make_game_dir(&d.world.home.join("Juegos"), "List One", "one.exe");
    let dir_two = make_game_dir(&d.world.home.join("Juegos"), "List Two", "two.exe");
    let out = d.cli(&[
        "game",
        "add",
        "list-one",
        "--name",
        "List One",
        "--dir",
        arg(&dir_one),
        "--exe",
        "one.exe",
        "--proton",
        "GE-Proton11-14",
        "--arg",
        "--windowed",
        "--no-conhost",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = d.cli(&[
        "game",
        "add",
        "list-two",
        "--name",
        "List Two",
        "--dir",
        arg(&dir_two),
        "--exe",
        "two.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    for response in [
        d.admin("GET", "/games", None),
        d.admin("POST", "/games/rescan", None),
    ] {
        assert_eq!(response.status, 200, "{}", response.body);
        let body = response.json();
        let one = body["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|game| game["source"] == "local" && game["id"] == "list-one")
            .expect("list-one listed");
        assert_eq!(one["args"], json!(["--windowed"]), "{one}");
        assert_eq!(one["no_conhost"], json!(true), "{one}");
        assert_eq!(
            one["dir"],
            json!(fs::canonicalize(&dir_one).unwrap().display().to_string())
        );
        assert_eq!(one["exe"], "one.exe", "{one}");
        assert_eq!(one["proton"], "GE-Proton11-14", "{one}");
        let two = body["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|game| game["source"] == "local" && game["id"] == "list-two")
            .expect("list-two listed");
        assert_eq!(two["args"], json!([]), "{two}");
        assert_eq!(two["no_conhost"], json!(false), "{two}");
    }

    let slot = d.slot(1, "GET", "/games", None);
    assert_eq!(slot.status, 200, "{}", slot.body);
    let listed = slot.json();
    for id in ["list-one", "list-two"] {
        let game = listed["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|game| game["source"] == "local" && game["id"] == id)
            .unwrap_or_else(|| panic!("{id} missing from slot listing: {}", slot.body));
        assert!(game.get("args").is_none(), "{game}");
        assert!(game.get("no_conhost").is_none(), "{game}");
    }

    let out = d.cli(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let expected = format!(
        "list-one\tList One\t{}\tone.exe\tGE-Proton11-14\nlist-two\tList Two\t{}\ttwo.exe\tGE-Proton11-14\n",
        fs::canonicalize(&dir_one).unwrap().display(),
        fs::canonicalize(&dir_two).unwrap().display()
    );
    assert_eq!(stdout(&out), expected);
}

#[test]
fn edit_contract_cli_and_api_merge_absent_fields_and_replace_explicit_values() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Edit Me", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "edit-me",
        "--name",
        "Edit Me",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
        "--arg",
        "--old",
        "--no-conhost",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    // Edit from the CLI: absent args/proton/no_conhost keep the current ones,
    // the game becomes pending and the definition is replaced.
    let out = d.cli(&[
        "game",
        "confirm",
        "edit-me",
        "--edit",
        "--name",
        "Edited Name",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains("pending"), "{}", stdout(&out));
    let game = d.admin_local_game("edit-me").unwrap();
    assert_eq!(game["name"], "Edited Name");
    assert_eq!(game["state"], "pending");
    assert_eq!(game["args"], json!(["--old"]));
    assert_eq!(game["no_conhost"], json!(true));
    assert_eq!(game["proton"], "GE-Proton11-14");

    // Explicit values, including an empty args array and false, replace them.
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "edit-me",
                "name": "Edited Again",
                "dir": dir,
                "exe": "game.exe",
                "edit": true,
                "args": [],
                "no_conhost": false,
                "proton": "Proton 11.0"
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let game = d.admin_local_game("edit-me").unwrap();
    assert_eq!(game["state"], "pending");
    assert_eq!(game["args"], json!([]));
    assert_eq!(game["no_conhost"], json!(false));
    assert_eq!(game["proton"], "Proton 11.0");

    // Absent fields on another edit keep those new current values.
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "edit-me",
                "name": "Edited Third",
                "dir": dir,
                "exe": "game.exe",
                "edit": true
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let game = d.admin_local_game("edit-me").unwrap();
    assert_eq!(game["name"], "Edited Third");
    assert_eq!(game["state"], "pending");
    assert_eq!(game["args"], json!([]));
    assert_eq!(game["no_conhost"], json!(false));
    assert_eq!(game["proton"], "Proton 11.0");
}

#[test]
fn edit_contract_unchanged_ready_game_stays_ready_and_says_unchanged() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Same Ready", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "same-ready",
        "--name",
        "Same Ready",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
        "--arg",
        "--keep",
        "--no-conhost",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let before = fs::read(d.world.config_path()).unwrap();

    let out = d.cli(&[
        "game",
        "confirm",
        "same-ready",
        "--edit",
        "--name",
        "Same Ready",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).to_lowercase().contains("unchanged"),
        "{}",
        stdout(&out)
    );
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
    let game = d.admin_local_game("same-ready").unwrap();
    assert_eq!(game["state"], "ready");
    assert_eq!(game["args"], json!(["--keep"]));
    assert_eq!(game["no_conhost"], json!(true));

    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "same-ready",
                "name": "Same Ready",
                "dir": dir,
                "exe": "game.exe",
                "edit": true,
                "args": ["--keep"],
                "no_conhost": true,
                "proton": "GE-Proton11-14"
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(
        response.json()["unchanged"],
        json!(true),
        "{}",
        response.body
    );
    assert_eq!(
        response.json()["game"]["state"],
        "ready",
        "{}",
        response.body
    );
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
}

#[test]
fn edit_contract_pending_clears_reason_and_markers_and_unknown_is_404() {
    let mut d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Pending Edit", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "pending-edit",
        "--name",
        "Pending Edit",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    let out = d.cli(&[
        "game",
        "test",
        "pending-edit",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = d.cli(&[
        "game",
        "test-fail",
        "pending-edit",
        "--reason",
        "black screen",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(config.contains("reason = \"black screen\""), "{config}");
    let ended = d.slot(
        1,
        "POST",
        "/session/game-state",
        Some(r#"{"source":"local","id":"pending-edit","state":"ended","reason":"exited"}"#),
    );
    assert_eq!(ended.status, 200, "{}", ended.body);

    // Editing a pending game clears the failed reason and test marker.
    let out = d.cli(&[
        "game",
        "confirm",
        "pending-edit",
        "--edit",
        "--name",
        "Pending Edited",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(config.contains("state = \"pending\""), "{config}");
    assert!(!config.contains("reason ="), "{config}");
    assert!(!config.contains("test_launched"), "{config}");
    assert!(!config.contains("test_definition"), "{config}");

    // Unknown id edit is 404 and leaves the config byte-identical.
    let before = fs::read(d.world.config_path()).unwrap();
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "missing-game",
                "name": "Missing",
                "dir": dir,
                "exe": "game.exe",
                "edit": true
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 404, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "game_not_found");
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
    let out = d.cli(&[
        "game",
        "confirm",
        "missing-game",
        "--edit",
        "--name",
        "Missing",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);

    // The console still mounts the old definition: it refuses a test launch
    // asking for a restart, and the pending game is hidden from slots.
    assert!(!d.slot_has_local_game(1, "pending-edit"));
    let out = d.cli(&[
        "game",
        "test",
        "pending-edit",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("restart the console"),
        "{}",
        stderr(&out)
    );
    let stopped = d.admin("POST", "/consoles/1/stop", None);
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    d.start_console(1);

    // Launch a test (persists the marker), stop the daemon, then edit offline:
    // the marker is dropped and the game stays pending.
    let out = d.cli(&[
        "game",
        "test",
        "pending-edit",
        "--console",
        "1",
        "--profile",
        "a",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(config.contains("test_launched = true"), "{config}");
    d.child.kill_wait();
    wait_until("old daemon gone", || {
        raw_http(
            &d.world.admin_socket(),
            "GET",
            "/status",
            None,
            Some(Duration::from_millis(200)),
        )
        .is_err()
    });
    let out = d.cli(&[
        "game",
        "confirm",
        "pending-edit",
        "--edit",
        "--name",
        "Pending Offline Edited",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(config.contains("state = \"pending\""), "{config}");
    assert!(!config.contains("test_launched"), "{config}");
    assert!(!config.contains("test_definition"), "{config}");
    assert!(config.contains("Pending Offline Edited"), "{config}");
}

#[test]
fn edit_contract_unavailable_game_can_be_fixed() {
    let d = Daemon::new();
    let old_dir = make_game_dir(&d.world.home.join("Juegos"), "Gone Game", "game.exe");
    let new_dir = make_game_dir(&d.world.home.join("Juegos"), "Fixed Game", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "fixable",
        "--name",
        "Fixable",
        "--dir",
        arg(&old_dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    fs::rename(&old_dir, d.world.home.join("Juegos/Gone Game Moved")).unwrap();
    let before_edit = d.admin_local_game("fixable").unwrap();
    assert_eq!(before_edit["state"], "unavailable", "{before_edit}");
    assert!(before_edit["reason"]
        .as_str()
        .unwrap()
        .contains("does not exist"));

    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "fixable",
                "name": "Fixed",
                "dir": new_dir,
                "exe": "game.exe",
                "edit": true
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["game"]["state"], "pending");
    let game = d.admin_local_game("fixable").unwrap();
    assert_eq!(game["state"], "pending", "{game}");
    assert_eq!(game["name"], "Fixed", "{game}");
    assert_eq!(
        game["dir"],
        json!(fs::canonicalize(&new_dir).unwrap().display().to_string())
    );
    assert_eq!(game["proton"], "GE-Proton11-14", "{game}");

    // An edit of an unknown id is refused as 404 game_not_found.
    let before = fs::read(d.world.config_path()).unwrap();
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "never-added",
                "name": "Never",
                "dir": old_dir,
                "exe": "game.exe",
                "edit": true
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 404, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "game_not_found");
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
}

#[test]
fn edit_contract_refuses_while_game_open_or_console_busy() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Busy Edit", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "busy-edit",
        "--name",
        "Busy Edit",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    // Console operation in flight: config_in_use and byte-identical config.
    let before = fs::read(d.world.config_path()).unwrap();
    d.fake.set("run.gate", "1");
    let socket = d.world.admin_socket();
    let start = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/2/start",
            None,
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    wait_for_path(&d.fake.control.join("run.started"));
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "busy-edit",
                "name": "Changed While Busy",
                "dir": dir,
                "exe": "game.exe",
                "edit": true
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "config_in_use");
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
    d.fake.clear("run.gate");
    let started = start.join().unwrap();
    assert_eq!(started.status, 200, "{}", started.body);

    // Game open on a running console: game_running and byte-identical config.
    d.start_console(1);
    let pick = d.admin("POST", "/consoles/1/profile", Some(r#"{"profile":"a"}"#));
    assert_eq!(pick.status, 200, "{}", pick.body);
    let launch = d.admin(
        "POST",
        "/consoles/1/launch",
        Some(r#"{"source":"local","id":"busy-edit"}"#),
    );
    assert_eq!(launch.status, 200, "{}", launch.body);
    let before = fs::read(d.world.config_path()).unwrap();
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "busy-edit",
                "name": "Changed While Open",
                "dir": dir,
                "exe": "game.exe",
                "edit": true
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "game_running");
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
    let out = d.cli(&[
        "game",
        "confirm",
        "busy-edit",
        "--edit",
        "--name",
        "Changed While Open CLI",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
}

#[test]
fn edit_contract_refuses_while_game_is_being_tested() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Testing Edit", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "testing-edit",
        "--name",
        "Testing Edit",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    d.fake.set("oc-profile.pick.gate", "1");
    let socket = d.world.admin_socket();
    let test = std::thread::spawn(move || {
        raw_http(
            &socket,
            "POST",
            "/consoles/1/games/testing-edit/test",
            Some(r#"{"profile":"a"}"#),
            Some(Duration::from_secs(20)),
        )
        .unwrap()
    });
    wait_for_path(&d.fake.control.join("oc-profile.pick.started"));
    let before = fs::read(d.world.config_path()).unwrap();
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "testing-edit",
                "name": "Edited During Test",
                "dir": dir,
                "exe": "game.exe",
                "edit": true
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "test_in_progress");
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
    d.fake.clear("oc-profile.pick.gate");
    let tested = test.join().unwrap();
    assert_eq!(tested.status, 200, "{}", tested.body);
}

#[test]
fn edit_contract_link_rules_and_from_with_edit() {
    let d = Daemon::new();
    let dir_a = make_game_dir(&d.world.home.join("Juegos"), "Link A", "a.exe");
    let dir_b = make_game_dir(&d.world.home.join("Juegos"), "Link B", "b.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[
            ShortcutFixture {
                name: "Alpha",
                exe: dir_a.join("a.exe"),
                start: dir_a.clone(),
                proton: None,
                app_id: None,
                launch_options: "",
            },
            ShortcutFixture {
                name: "Beta",
                exe: dir_b.join("b.exe"),
                start: dir_b.clone(),
                proton: None,
                app_id: None,
                launch_options: "",
            },
        ],
    );
    let games = d.admin("POST", "/games/rescan", None).json();
    let detected_id = |name: &str| {
        games["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["detected"] == true && g["name"] == name)
            .and_then(|g| g["id"].as_str())
            .unwrap()
            .to_string()
    };
    let alpha_id = detected_id("Alpha");
    let beta_id = detected_id("Beta");
    let out = d.cli(&[
        "game",
        "add",
        "owner",
        "--name",
        "Owner",
        "--dir",
        arg(&dir_a),
        "--exe",
        "a.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    let out = d.cli(&[
        "game",
        "confirm",
        "owner",
        "--edit",
        "--name",
        "Owner Linked",
        "--dir",
        arg(&dir_a),
        "--exe",
        "a.exe",
        "--from",
        &alpha_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    let link_line = config
        .lines()
        .find(|line| line.starts_with("detected_shortcut = "))
        .expect("link stored")
        .to_string();
    let rescan = d.admin("POST", "/games/rescan", None).json();
    assert!(
        !rescan["games"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["detected"] == true && g["name"] == "Alpha"),
        "{rescan}"
    );

    // Spelled-out edit without from keeps the link (existing rule).
    let out = d.cli(&[
        "game",
        "confirm",
        "owner",
        "--edit",
        "--name",
        "Owner Renamed",
        "--dir",
        arg(&dir_a),
        "--exe",
        "a.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(config.contains(&link_line), "{config}");

    // Unknown from and a from already linked to this game's owner are refused.
    let before = fs::read(d.world.config_path()).unwrap();
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "owner",
                "name": "Owner Unknown From",
                "dir": dir_a,
                "exe": "a.exe",
                "edit": true,
                "from": "missing-detected-id"
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 400, "{}", response.body);
    assert!(
        response.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not found"),
        "{}",
        response.body
    );
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);

    // Switching the link to another unlinked shortcut is allowed.
    let out = d.cli(&[
        "game",
        "confirm",
        "owner",
        "--edit",
        "--name",
        "Owner Beta",
        "--dir",
        arg(&dir_b),
        "--exe",
        "b.exe",
        "--from",
        &beta_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let rescan = d.admin("POST", "/games/rescan", None).json();
    let names: Vec<&str> = rescan["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["detected"] == true)
        .filter_map(|g| g["name"].as_str())
        .collect();
    assert!(names.contains(&"Alpha"), "{names:?}");
    assert!(!names.contains(&"Beta"), "{names:?}");
}

#[test]
fn edit_contract_keeps_profile_layers_and_refuses_dir_change_over_overlay() {
    let d = Daemon::new();
    let dir_one = make_game_dir(&d.world.home.join("Juegos"), "Layer One", "game.exe");
    let dir_two = make_game_dir(&d.world.home.join("Juegos"), "Layer Two", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "layered",
        "--name",
        "Layered",
        "--dir",
        arg(&dir_one),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let layer = d
        .world
        .xdg_data_home
        .join("open-console/profiles/a/lib-upper/local/layered");
    let overlay_file = layer.join("game/old-save.dat");
    let prefix_file = layer.join("compatdata/pfx/save.dat");
    fs::create_dir_all(overlay_file.parent().unwrap()).unwrap();
    fs::create_dir_all(prefix_file.parent().unwrap()).unwrap();
    fs::write(&overlay_file, b"old overlay data\n").unwrap();
    fs::write(&prefix_file, b"prefix save\n").unwrap();

    // Editing the same folder never touches the profile layers.
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "layered",
                "name": "Layered Renamed",
                "dir": dir_one,
                "exe": "game.exe",
                "edit": true
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(fs::read(&overlay_file).unwrap(), b"old overlay data\n");
    assert_eq!(fs::read(&prefix_file).unwrap(), b"prefix save\n");

    // Changing dir while the old game-folder overlay holds files would mix
    // files of two folders: refused, config byte-identical, layers untouched.
    let before = fs::read(d.world.config_path()).unwrap();
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "layered",
                "name": "Layered Moved",
                "dir": dir_two,
                "exe": "game.exe",
                "edit": true
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 400, "{}", response.body);
    let message = response.json()["error"]["message"]
        .as_str()
        .unwrap_or("")
        .to_lowercase();
    assert!(
        message.contains("dir") && message.contains("layer"),
        "{}",
        response.body
    );
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
    assert_eq!(fs::read(&overlay_file).unwrap(), b"old overlay data\n");
    assert_eq!(fs::read(&prefix_file).unwrap(), b"prefix save\n");

    // A profile with only a prefix (no game-folder overlay files) can change
    // folder; its prefix data stays untouched under the same id.
    let dir_three = make_game_dir(&d.world.home.join("Juegos"), "Layer Three", "game.exe");
    let dir_four = make_game_dir(&d.world.home.join("Juegos"), "Layer Four", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "prefix-only",
        "--name",
        "Prefix Only",
        "--dir",
        arg(&dir_three),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let prefix = d
        .world
        .xdg_data_home
        .join("open-console/profiles/a/lib-upper/local/prefix-only/compatdata/pfx/save.dat");
    fs::create_dir_all(prefix.parent().unwrap()).unwrap();
    fs::write(&prefix, b"local prefix save\n").unwrap();
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "prefix-only",
                "name": "Prefix Only Moved",
                "dir": dir_four,
                "exe": "game.exe",
                "edit": true
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.json()["game"]["state"], "pending");
    assert_eq!(fs::read(&prefix).unwrap(), b"local prefix save\n");
    let game = d.admin_local_game("prefix-only").unwrap();
    assert_eq!(
        game["dir"],
        json!(fs::canonicalize(&dir_four).unwrap().display().to_string())
    );
}

#[test]
fn unchanged_edit_of_a_ready_game_matching_a_shortcut_stays_ready() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Match", "game.exe");
    d.game_shortcut("1", "Match", &dir, "game.exe", None);
    let out = d.cli(&[
        "game",
        "add",
        "match",
        "--name",
        "Match",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = d.cli(&[
        "game",
        "confirm",
        "match",
        "--edit",
        "--name",
        "Match",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "game 'match' is unchanged\n");
    assert_eq!(d.admin_local_game("match").unwrap()["state"], "ready");
}

#[test]
fn unchanged_edit_uses_effective_proton_and_keeps_absent_proton_absent() {
    let d = Daemon::new();
    let dir_one = make_game_dir(&d.world.home.join("Juegos"), "No Proton", "game.exe");
    let dir_two = make_game_dir(&d.world.home.join("Juegos"), "No Proton Two", "game.exe");
    let config_path = d.world.config_path();
    let mut config = fs::read_to_string(&config_path).unwrap();
    config.push_str(&format!(
        "\n[[games]]\nid = \"noproton\"\nname = \"No Proton\"\ndir = \"{}\"\nexe = \"game.exe\"\n\
         [[games]]\nid = \"noproton2\"\nname = \"No Proton Two\"\ndir = \"{}\"\nexe = \"game.exe\"\n",
        fs::canonicalize(&dir_one).unwrap().display(),
        fs::canonicalize(&dir_two).unwrap().display()
    ));
    fs::write(&config_path, &config).unwrap();
    let reload = d.admin("POST", "/config/reload", None);
    assert_eq!(reload.status, 200, "{}", reload.body);
    let before = fs::read(&config_path).unwrap();

    // Absent proton equals the resolved default: unchanged edit keeps ready.
    let out = d.cli(&[
        "game",
        "confirm",
        "noproton",
        "--edit",
        "--name",
        "No Proton",
        "--dir",
        arg(&dir_one),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "game 'noproton' is unchanged\n");
    assert_eq!(d.admin_local_game("noproton").unwrap()["state"], "ready");
    assert_eq!(fs::read(&config_path).unwrap(), before);

    // Naming the effective default explicitly pins it: the console runs the
    // same Proton, so the game stays ready, but the config did change and the
    // edit is not reported as unchanged.
    let out = d.cli(&[
        "game",
        "confirm",
        "noproton2",
        "--edit",
        "--name",
        "No Proton Two",
        "--dir",
        arg(&dir_two),
        "--exe",
        "game.exe",
        "--proton",
        "Proton - Experimental",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        !stdout(&out).to_lowercase().contains("unchanged"),
        "{}",
        stdout(&out)
    );
    let game2 = d.admin_local_game("noproton2").unwrap();
    assert_eq!(game2["state"], "ready", "{game2}");
    assert_eq!(game2["proton"], "Proton - Experimental", "{game2}");
    assert_eq!(game2["proton_default"], false, "{game2}");
    let after_pin = fs::read(&config_path).unwrap();
    assert_ne!(after_pin, before);
    let text = String::from_utf8_lossy(&after_pin);
    let entry2 = text.split("id = \"noproton2\"").nth(1).unwrap();
    assert!(
        entry2.contains("proton = \"Proton - Experimental\""),
        "{entry2}"
    );

    // A real definition change keeps the absent proton absent.
    let out = d.cli(&[
        "game",
        "confirm",
        "noproton",
        "--edit",
        "--name",
        "No Proton Renamed",
        "--dir",
        arg(&dir_one),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let game = d.admin_local_game("noproton").unwrap();
    assert_eq!(game["state"], "pending", "{game}");
    assert_eq!(game["name"], "No Proton Renamed", "{game}");
    assert_eq!(game["proton"], "Proton - Experimental", "{game}");
    let config: toml::Value = toml::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
    let entry = config["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"].as_str() == Some("noproton"))
        .unwrap();
    assert!(entry.get("proton").is_none(), "{entry}");
}

#[test]
fn edit_never_adds_a_link_by_itself_and_from_only_link_change_keeps_state() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Link Edit", "game.exe");
    d.game_shortcut("1", "Link Shortcut", &dir, "game.exe", None);
    let shortcut_id = d.admin("GET", "/games", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true)
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    for id in ["changed", "ready-link"] {
        let out = d.cli(&[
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
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    }
    let out = d.cli(&[
        "game",
        "confirm",
        "changed",
        "--edit",
        "--name",
        "Changed",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config: toml::Value =
        toml::from_str(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    let changed = config["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"].as_str() == Some("changed"))
        .unwrap();
    assert!(changed.get("detected_shortcut").is_none(), "{changed}");
    assert_eq!(d.admin_local_game("changed").unwrap()["state"], "pending");

    let out = d.cli(&[
        "game",
        "confirm",
        "ready-link",
        "--edit",
        "--name",
        "ready-link",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--from",
        &shortcut_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(d.admin_local_game("ready-link").unwrap()["state"], "ready");
    let config: toml::Value =
        toml::from_str(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    let ready_link = config["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"].as_str() == Some("ready-link"))
        .unwrap();
    assert!(
        ready_link.get("detected_shortcut").is_some(),
        "{ready_link}"
    );
}

#[test]
fn printed_args_have_no_backslash_inside_single_quotes() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Slash", "game.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Slash",
            exe: dir.join("game.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: r"-dir=Z:\games\ \\server\share",
        }],
    );
    let out = d.cli(&["game", "list"]);
    let text = stdout(&out);
    let line = text
        .lines()
        .find(|l| l.starts_with("  args: "))
        .expect("args line");
    let (mut quoted, mut escaped) = (false, false);
    for ch in line.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\'' => quoted = !quoted,
            '\\' if quoted => panic!("not fish safe: {line}"),
            '\\' => escaped = true,
            _ => {}
        }
    }
}

#[test]
fn editing_a_raw_invalid_entry_refuses_a_dir_change_over_its_overlay() {
    let mut d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Old", "game.exe");
    let other = make_game_dir(&d.world.home.join("Juegos"), "Other", "game.exe");
    let out = d.cli(&[
        "game",
        "confirm",
        "g1",
        "--name",
        "Old",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let cfg = fs::read_to_string(d.world.config_path()).unwrap();
    fs::write(
        d.world.config_path(),
        cfg.replace("state = \"pending\"", "state = \"Pending\""),
    )
    .unwrap();
    d.restart();
    let overlay = d
        .world
        .xdg_data_home
        .join("open-console/profiles/a/lib-upper/local/g1/game");
    fs::create_dir_all(&overlay).unwrap();
    fs::write(overlay.join("save.dat"), "x").unwrap();
    let before = fs::read(d.world.config_path()).unwrap();
    let out = d.cli(&[
        "game",
        "confirm",
        "g1",
        "--edit",
        "--name",
        "Old",
        "--dir",
        arg(&other),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
}

#[test]
fn editing_a_raw_invalid_entry_without_readable_dir_refuses_over_overlay() {
    let mut d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Raw No Dir", "game.exe");
    let mut config = fs::read_to_string(d.world.config_path()).unwrap();
    config.push_str("\n[[games]]\nid = \"raw-nodir\"\nname = \"Raw No Dir\"\nexe = \"game.exe\"\n");
    fs::write(d.world.config_path(), config).unwrap();
    d.restart();
    let overlay = d
        .world
        .xdg_data_home
        .join("open-console/profiles/a/lib-upper/local/raw-nodir/game");
    fs::create_dir_all(&overlay).unwrap();
    fs::write(overlay.join("save.dat"), "x").unwrap();
    let before = fs::read(d.world.config_path()).unwrap();
    let out = d.cli(&[
        "game",
        "confirm",
        "raw-nodir",
        "--edit",
        "--name",
        "Raw No Dir",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
}

#[test]
fn edit_conhost_flag_clears_no_conhost_and_hint_keeps_user_values() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Conhost", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "conhost",
        "--name",
        "Conhost",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
        "--arg",
        "--old",
        "--no-conhost",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = d.cli(&[
        "game",
        "confirm",
        "conhost",
        "--edit",
        "--name",
        "Conhost Renamed",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--conhost",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let game = d.admin_local_game("conhost").unwrap();
    assert_eq!(game["state"], "pending", "{game}");
    assert_eq!(game["no_conhost"], false, "{game}");
    assert_eq!(game["args"], json!(["--old"]), "{game}");
    assert_eq!(game["proton"], "GE-Proton11-14", "{game}");
    let bad = d.cli(&[
        "game",
        "confirm",
        "conhost",
        "--edit",
        "--name",
        "Conhost",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--conhost",
        "--no-conhost",
    ]);
    assert_eq!(bad.status.code(), Some(2), "{}", stderr(&bad));

    // Link hint for a first confirmation carries the person's args/proton/workaround.
    let hint_dir = make_game_dir(&d.world.home.join("Juegos"), "Hint Values", "mine.exe");
    make_game_dir(&d.world.home.join("Juegos"), "Hint Values", "other.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "2",
        &[ShortcutFixture {
            name: "Other",
            exe: hint_dir.join("other.exe"),
            start: hint_dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "",
        }],
    );
    let out = d.cli(&[
        "game",
        "confirm",
        "mine",
        "--name",
        "Mine",
        "--dir",
        arg(&hint_dir),
        "--exe",
        "mine.exe",
        "--proton",
        "GE-Proton11-14",
        "--arg",
        "keep me",
        "--no-conhost",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    let hint = text
        .lines()
        .find_map(|line| line.strip_prefix("hint: "))
        .unwrap_or_else(|| panic!("missing hint in {text}"));
    assert!(
        hint.contains("--proton GE-Proton11-14")
            && hint.contains("--arg 'keep me'")
            && hint.contains("--no-conhost")
            && hint.contains("--from"),
        "{hint}"
    );
}

#[test]
fn terminal_printing_escapes_control_characters_in_options_and_args() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Control", "game.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Control",
            exe: dir.join("game.exe"),
            start: dir.clone(),
            proton: None,
            app_id: None,
            launch_options: "-f \"line1\nline2\"",
        }],
    );
    let out = d.cli(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = stdout(&out);
    let options_line = text
        .lines()
        .find(|line| line.starts_with("  launch_options: "))
        .expect("launch options line");
    assert!(!options_line.contains('\n') && !options_line.contains('\r'));
    assert!(
        options_line.contains("\\n") && options_line.contains("not the exact"),
        "{options_line}"
    );
    assert!(
        text.lines().any(|line| line.starts_with("  args: "))
            && !text
                .lines()
                .any(|line| line.starts_with("  args: ") && line.contains("--arg")),
        "{text}"
    );
    assert!(text.to_lowercase().contains("by hand"), "{text}");
}

#[test]
fn empty_proton_selects_the_pc_default_for_add_edit_and_first_confirm() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Default Proton", "game.exe");
    // game add with --proton "" stores the PC default as absent.
    let out = d.cli(&[
        "game",
        "add",
        "add-default",
        "--name",
        "Add Default",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let game = d.admin_local_game("add-default").unwrap();
    assert_eq!(game["proton"], "Proton - Experimental", "{game}");
    let text = fs::read_to_string(d.world.config_path()).unwrap();
    let config: toml::Value = toml::from_str(&text).unwrap();
    let entry = config["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"].as_str() == Some("add-default"))
        .unwrap();
    assert!(entry.get("proton").is_none(), "{entry}");

    // API game add with "" also selects the default.
    let response = d.admin(
        "POST",
        "/config/games",
        Some(
            &json!({
                "id": "api-add-default",
                "name": "API Add Default",
                "dir": dir,
                "exe": "game.exe",
                "proton": ""
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(
        d.admin_local_game("api-add-default").unwrap()["proton"],
        "Proton - Experimental"
    );

    for id in ["edit-default", "api-edit-default"] {
        let out = d.cli(&[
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
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    }
    // An edit with "" overrides the current GE-Proton with the PC default.
    let out = d.cli(&[
        "game",
        "confirm",
        "edit-default",
        "--edit",
        "--name",
        "edit-default",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let game = d.admin_local_game("edit-default").unwrap();
    assert_eq!(game["state"], "pending", "{game}");
    assert_eq!(game["proton"], "Proton - Experimental", "{game}");
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "api-edit-default",
                "name": "api-edit-default",
                "dir": dir,
                "exe": "game.exe",
                "edit": true,
                "proton": ""
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let game = d.admin_local_game("api-edit-default").unwrap();
    assert_eq!(game["state"], "pending", "{game}");
    assert_eq!(game["proton"], "Proton - Experimental", "{game}");
    let config: toml::Value =
        toml::from_str(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    for id in ["edit-default", "api-edit-default"] {
        let entry = config["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"].as_str() == Some(id))
            .unwrap();
        assert!(entry.get("proton").is_none(), "{id}: {entry}");
    }

    // Null keeps today's edit meaning (keep the current proton).
    let out = d.cli(&[
        "game",
        "add",
        "null-edit",
        "--name",
        "Null Edit",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "null-edit",
                "name": "Null Edit Renamed",
                "dir": dir,
                "exe": "game.exe",
                "edit": true,
                "proton": null
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(
        d.admin_local_game("null-edit").unwrap()["proton"],
        "GE-Proton11-14"
    );

    // First confirmation with "" ignores the shortcut's Proton and uses the PC default.
    let shortcut_dir = make_game_dir(
        &d.world.home.join("Juegos"),
        "Shortcut Default",
        "shortcut.exe",
    );
    d.game_shortcut(
        "1",
        "Shortcut Default",
        &shortcut_dir,
        "shortcut.exe",
        Some("GE-Proton11-14"),
    );
    let detected_id = d.admin("POST", "/games/rescan", None).json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["detected"] == true && g["name"] == "Shortcut Default")
        .and_then(|g| g["id"].as_str())
        .unwrap()
        .to_string();
    let out = d.cli(&[
        "game",
        "confirm",
        &detected_id,
        "--name",
        "Shortcut Default",
        "--dir",
        arg(&shortcut_dir),
        "--exe",
        "shortcut.exe",
        "--proton",
        "",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let game = d.admin_local_game(&detected_id).unwrap();
    assert_eq!(game["state"], "pending", "{game}");
    assert_eq!(game["proton"], "Proton - Experimental", "{game}");
    let config: toml::Value =
        toml::from_str(&fs::read_to_string(d.world.config_path()).unwrap()).unwrap();
    let entry = config["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"].as_str() == Some(detected_id.as_str()))
        .unwrap();
    assert!(entry.get("proton").is_none(), "{entry}");
}

fn launch_metadata(root: &Path, id: &str) -> Option<String> {
    for e in fs::read_dir(root).ok()?.flatten() {
        let kind = e.file_type().ok()?;
        if kind.is_dir() {
            if let Some(found) = launch_metadata(&e.path(), id) {
                return Some(found);
            }
        } else if kind.is_file() && e.file_name() == id {
            let text = String::from_utf8_lossy(&fs::read(e.path()).ok()?).into_owned();
            if text.starts_with("runner\0") {
                return Some(text);
            }
        }
    }
    None
}

#[test]
fn a_default_proton_game_gives_the_console_a_real_tool() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "P", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "pd",
        "--name",
        "P",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    let meta = launch_metadata(d.world.temp.path(), "pd").unwrap();
    assert!(meta.contains("proton\0Proton - Experimental\0"), "{meta:?}");
    // Exact metadata pair format parsed by images/console/sources/local.
    assert!(meta.starts_with("runner\0proton\0"), "{meta:?}");
    assert!(
        meta.contains("proton\0Proton - Experimental\0exe\0game.exe\0"),
        "{meta:?}"
    );
}

#[test]
fn changing_the_pc_default_proton_requires_a_console_restart() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "P", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "pd-change",
        "--name",
        "P",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    d.start_console(1);
    let pick = d.admin("POST", "/consoles/1/profile", Some(r#"{"profile":"a"}"#));
    assert_eq!(pick.status, 200, "{}", pick.body);
    let common = d.world.home.join(".local/share/Steam/steamapps/common");
    fs::rename(
        common.join("Proton - Experimental"),
        d.world.home.join("Proton - Experimental moved"),
    )
    .unwrap();
    let before = fs::read(d.world.config_path()).unwrap();
    let response = d.admin(
        "POST",
        "/consoles/1/launch",
        Some(r#"{"source":"local","id":"pd-change"}"#),
    );
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "game_not_available");
    let body = response.json();
    let message = body["error"]["message"].as_str().unwrap_or("");
    assert!(
        message.contains("definition") && message.contains("restart the console"),
        "{message}"
    );
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
}

#[test]
fn pasting_the_link_hint_keeps_no_args_and_the_default_proton() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "H", "game.exe");
    write_steam_shortcuts(
        &d.steam_root(),
        "1",
        &[ShortcutFixture {
            name: "Sh",
            exe: dir.join("game.exe"),
            start: dir.clone(),
            proton: Some("GE-Proton11-14"),
            app_id: None,
            launch_options: "-fromshortcut",
        }],
    );
    let out = d.cli(&[
        "game",
        "confirm",
        "h",
        "--name",
        "H",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "",
        "--no-args",
    ]);
    let text = stdout(&out);
    let command = text
        .split("link one with: ")
        .nth(1)
        .unwrap()
        .trim()
        .replacen("ocd", TestEnv::ocd_binary(), 1);
    let pasted = d
        .world
        .command("bash")
        .args(["-c", &command])
        .output()
        .unwrap();
    assert_eq!(pasted.status.code(), Some(0), "{}", stderr(&pasted));
    let game = &fs::read_to_string(d.world.config_path()).unwrap();
    assert!(!game.contains("-fromshortcut"), "{game}");
    assert!(!game.contains("GE-Proton11-14"), "{game}");
}

#[test]
fn an_explicit_default_proton_replaces_a_pin() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "U", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "u",
        "--name",
        "U",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "Proton - Experimental",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = d.cli(&[
        "game",
        "confirm",
        "u",
        "--edit",
        "--name",
        "U",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        !stdout(&out).to_lowercase().contains("unchanged"),
        "{}",
        stdout(&out)
    );
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(
        !config.contains("proton = \"Proton - Experimental\""),
        "{config}"
    );
    let game = d.admin_local_game("u").unwrap();
    assert_eq!(game["state"], "ready", "{game}");
    assert_eq!(game["proton"], "Proton - Experimental", "{game}");
    assert_eq!(game["proton_default"], true, "{game}");
}

#[test]
fn explicit_pinned_proton_over_default_stays_ready_but_is_not_unchanged() {
    let d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Pinned", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "pinned",
        "--name",
        "Pinned",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        d.admin_local_game("pinned").unwrap()["proton_default"],
        true
    );
    let out = d.cli(&[
        "game",
        "confirm",
        "pinned",
        "--edit",
        "--name",
        "Pinned",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "Proton - Experimental",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        !stdout(&out).to_lowercase().contains("unchanged"),
        "{}",
        stdout(&out)
    );
    assert!(
        stdout(&out).contains("updated game 'pinned' (ready)"),
        "{}",
        stdout(&out)
    );
    let config = fs::read_to_string(d.world.config_path()).unwrap();
    assert!(
        config.contains("proton = \"Proton - Experimental\""),
        "{config}"
    );
    let game = d.admin_local_game("pinned").unwrap();
    assert_eq!(game["state"], "ready", "{game}");
    assert_eq!(game["proton_default"], false, "{game}");
    // Pasting the same pinned value again is unchanged.
    let out = d.cli(&[
        "game",
        "confirm",
        "pinned",
        "--edit",
        "--name",
        "Pinned",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "Proton - Experimental",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "game 'pinned' is unchanged\n");
}

#[test]
fn raw_unreadable_args_are_refused_on_edit_without_explicit_args() {
    let mut d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Raw Args", "game.exe");
    let mut config = fs::read_to_string(d.world.config_path()).unwrap();
    config.push_str(&format!(
        "\n[[games]]\nid = \"raw-args\"\nname = \"Raw Args\"\ndir = \"{}\"\nexe = \"game.exe\"\nargs = [\"-keep\", 5]\nwat = 1\n",
        fs::canonicalize(&dir).unwrap().display()
    ));
    fs::write(d.world.config_path(), config).unwrap();
    d.restart();
    let before = fs::read(d.world.config_path()).unwrap();
    let out = d.cli(&[
        "game",
        "confirm",
        "raw-args",
        "--edit",
        "--name",
        "Raw Args",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).to_lowercase().contains("args"),
        "{}",
        stderr(&out)
    );
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
    let out = d.cli(&[
        "game",
        "confirm",
        "raw-args",
        "--edit",
        "--name",
        "Raw Args",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--no-args",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let game = d.admin_local_game("raw-args").unwrap();
    assert_eq!(game["state"], "pending", "{game}");
    assert_eq!(game["args"], json!([]), "{game}");
}

#[test]
fn plain_confirm_cannot_move_a_pending_game_over_profile_overlay_files() {
    let d = Daemon::new();
    let dir_one = make_game_dir(&d.world.home.join("Juegos"), "Plain One", "game.exe");
    let dir_two = make_game_dir(&d.world.home.join("Juegos"), "Plain Two", "game.exe");
    let out = d.cli(&[
        "game",
        "add",
        "plainmove",
        "--name",
        "Plain Move",
        "--dir",
        arg(&dir_one),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let overlay_file = d
        .world
        .xdg_data_home
        .join("open-console/profiles/a/lib-upper/local/plainmove/game/old-save.dat");
    fs::create_dir_all(overlay_file.parent().unwrap()).unwrap();
    fs::write(&overlay_file, b"old overlay data\n").unwrap();

    // Editing the same folder with new arguments leaves the game pending.
    let out = d.cli(&[
        "game",
        "confirm",
        "plainmove",
        "--edit",
        "--name",
        "Plain Move",
        "--dir",
        arg(&dir_one),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
        "--arg",
        "new-arg",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(d.admin_local_game("plainmove").unwrap()["state"], "pending");
    let before = fs::read(d.world.config_path()).unwrap();

    // A plain confirm must not move it to another folder over the overlay.
    let response = d.admin(
        "POST",
        "/config/games/confirm",
        Some(
            &json!({
                "id": "plainmove",
                "name": "Plain Move",
                "dir": dir_two,
                "exe": "game.exe",
                "proton": "GE-Proton11-14",
                "args": ["new-arg"]
            })
            .to_string(),
        ),
    );
    assert_eq!(response.status, 400, "{}", response.body);
    let message = response.json()["error"]["message"]
        .as_str()
        .unwrap_or("")
        .to_lowercase();
    assert!(
        message.contains("dir") && message.contains("layer"),
        "{}",
        response.body
    );
    assert_eq!(fs::read(d.world.config_path()).unwrap(), before);
    assert_eq!(fs::read(&overlay_file).unwrap(), b"old overlay data\n");
}

#[test]
fn plain_confirm_of_a_raw_invalid_id_replaces_the_stale_entry() {
    let mut d = Daemon::new();
    let dir = make_game_dir(&d.world.home.join("Juegos"), "Raw Plain", "game.exe");
    let mut config = fs::read_to_string(d.world.config_path()).unwrap();
    config.push_str(&format!(
        "\n[[games]]\nid = \"raw-plain\"\nname = \"Raw Plain\"\ndir = \"{}\"\nexe = \"game.exe\"\nproton = \"GE-Proton11-14\"\nstate = \"Pending\"\n",
        fs::canonicalize(&dir).unwrap().display()
    ));
    fs::write(d.world.config_path(), config).unwrap();
    d.restart();
    let out = d.cli(&[
        "game",
        "confirm",
        "raw-plain",
        "--name",
        "Raw Plain",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let response = d.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let matching = response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|game| game["source"] == "local" && game["id"] == "raw-plain")
        .count();
    assert_eq!(matching, 1, "{}", response.body);
}

#[test]
fn stable_proton_tool_compares_the_whole_numeric_version() {
    let daemon = Daemon::new();
    let library = daemon.world.home.join(".local/share/Steam/steamapps");
    fs::remove_dir_all(library.join("common/Proton 11.0")).unwrap();
    install_library_proton(&library, "Proton 9.0-4");
    install_library_proton(&library, "Proton 9.0-10");
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Stable Ver", "game.exe");
    daemon.game_shortcut(
        "76561198000000613",
        "Stable Ver",
        &dir,
        "game.exe",
        Some("proton-stable"),
    );
    let response = daemon.admin("POST", "/games/rescan", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let games = response.json();
    let game = games["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|game| game["source"] == "local" && game["name"] == "Stable Ver")
        .cloned()
        .unwrap_or_else(|| panic!("missing Stable Ver in {games}"));
    assert_eq!(game["proton"], "Proton 9.0-10", "{game}");
}
