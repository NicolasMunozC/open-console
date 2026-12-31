//! Behavioural tests for hand-added local games (T9): CLI config, provider,
//! launch/mount contract, removal refusals and local save imports.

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
    _child: OwnedChild,
    data_dir: PathBuf,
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
            groups.push_str(&format!("oc-console-{index}:x:{}:\n", 103010 + index));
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
        let child = spawn_serve(&world, &fake, &hostdev, &uhid, &passwd, &group, &subgid);
        let _ = library;
        Self {
            world,
            fake,
            _child: child,
            data_dir,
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

    fn cli(&self, args: &[&str]) -> Output {
        self.world.ocd(args)
    }
}

fn spawn_serve(
    world: &TestEnv,
    fake: &FakePodman,
    hostdev: &Path,
    uhid: &Path,
    passwd: &Path,
    group: &Path,
    subgid: &Path,
) -> OwnedChild {
    let mut cmd = world.ocd_command(&["serve"]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("OCD_PODMAN", &fake.script)
        .env("OCD_HOST_DEV", hostdev)
        .env("OCD_UHID", uhid)
        .env("OCD_GPU_DEVICE", "")
        .env("OCD_GROUP_FILE", group)
        .env("OCD_SUBGID_FILE", subgid)
        .env("OCD_PASSWD_FILE", passwd)
        .env("OCD_USER", "tester")
        .env("OCD_LIB32_BINDS", "")
        .env("OCD_INSTANCE_ID", "inst-test")
        .env("OCD_PORT_PROBE", "free")
        .env("OCD_RECHECK_INTERVAL_MS", "600000")
        .env("OCD_REBUILD_BACKOFF_MS", "20")
        .env("OCD_EVENTS_BACKOFF_MS", "20");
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
    let owned = OwnedChild::new(child);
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
    owned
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

fn make_game_dir(root: &Path, exe: &str) -> PathBuf {
    let dir = root.join("Graveyard Keeper v1.4");
    fs::create_dir_all(dir.join("Graveyard Keeper_Data")).unwrap();
    fs::write(dir.join(exe), b"Windows executable bytes\n").unwrap();
    fs::write(dir.join("Graveyard Keeper_Data/data.bin"), b"game data\n").unwrap();
    dir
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

#[test]
fn game_add_list_remove_without_daemon_and_keeps_files_and_saves() {
    let env = TestEnv::new();
    add_steam_library(&env);
    let games_root = env.home.join("Juegos");
    let dir = make_game_dir(&games_root, "Graveyard Keeper.exe");
    let canonical_dir = fs::canonicalize(&dir).unwrap();
    let before = fs::read(dir.join("Graveyard Keeper.exe")).unwrap();

    let out = env.ocd(&[
        "game",
        "add",
        "graveyard-keeper",
        "--name",
        "Graveyard Keeper",
        "--dir",
        arg(&dir),
        "--exe",
        "Graveyard Keeper.exe",
        "--proton",
        "GE-Proton11-14",
        "--arg",
        "-screen-fullscreen",
        "--arg",
        "0",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "added game 'graveyard-keeper'\n");
    assert!(out.stderr.is_empty());
    let config = fs::read_to_string(env.config_path()).unwrap();
    assert!(config.contains("[[games]]"), "{config}");
    assert!(config.contains("id = \"graveyard-keeper\""), "{config}");
    assert!(config.contains("proton = \"GE-Proton11-14\""), "{config}");
    assert!(
        config.contains("-screen-fullscreen") && config.contains("args = ["),
        "{config}"
    );
    assert_eq!(
        fs::metadata(env.config_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let out = env.ocd(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        format!(
            "graveyard-keeper\tGraveyard Keeper\t{}\tGraveyard Keeper.exe\tGE-Proton11-14\n",
            canonical_dir.display()
        )
    );

    // Default Proton comes from what the PC has: Proton - Experimental first.
    let second = env.home.join("Juegos/Other Game");
    fs::create_dir_all(&second).unwrap();
    fs::write(second.join("other.exe"), b"exe\n").unwrap();
    let out = env.ocd(&[
        "game",
        "add",
        "other",
        "--name",
        "Other",
        "--dir",
        arg(&second),
        "--exe",
        "other.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = env.ocd(&["game", "list"]);
    assert!(stdout(&out).contains("other\tOther\t"), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("\tProton - Experimental\n"),
        "{}",
        stdout(&out)
    );

    // Removing the game never deletes game files or profile saves.
    let save = env
        .xdg_data_home
        .join("open-console/profiles/a/lib-upper/local/graveyard-keeper/compatdata/pfx/save.dat");
    fs::create_dir_all(save.parent().unwrap()).unwrap();
    fs::write(&save, b"profile save\n").unwrap();
    let out = env.ocd(&["game", "remove", "graveyard-keeper"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "removed game 'graveyard-keeper'\n");
    assert_eq!(fs::read(dir.join("Graveyard Keeper.exe")).unwrap(), before);
    assert!(dir.join("Graveyard Keeper_Data/data.bin").is_file());
    assert_eq!(fs::read(&save).unwrap(), b"profile save\n");
    let out = env.ocd(&["game", "remove", "graveyard-keeper"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        "ocd: game 'graveyard-keeper' does not exist\n"
    );
}

#[test]
fn game_list_is_read_only_and_default_proton_falls_back_to_compat_tools() {
    let env = TestEnv::new();
    let out = env.ocd(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert!(!env.config_path().exists());

    install_compat_proton(&env.home, "GE-Proton11-14");
    let dir = env.home.join("Juegos/Plain");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("game.exe"), b"exe\n").unwrap();
    let out = env.ocd(&[
        "game",
        "add",
        "plain",
        "--name",
        "Plain",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = env.ocd(&["game", "list"]);
    assert!(
        stdout(&out).ends_with("\tgame.exe\tGE-Proton11-14\n"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn game_add_validates_strictly_and_keeps_config_byte_identical() {
    let env = TestEnv::new();
    add_steam_library(&env);
    fs::create_dir_all(env.config_dir()).unwrap();
    let profile_home = env.profile_home("a");
    fs::write(
        env.config_path(),
        format!(
            "[[profiles]]\nid = \"a\"\nname = \"A\"\nhome = \"{}\"\n",
            profile_home.display()
        ),
    )
    .unwrap();
    let dir = make_game_dir(&env.home.join("Juegos"), "Graveyard Keeper.exe");
    let out = env.ocd(&[
        "game",
        "add",
        "graveyard-keeper",
        "--name",
        "Graveyard Keeper",
        "--dir",
        arg(&dir),
        "--exe",
        "Graveyard Keeper.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let original = fs::read(env.config_path()).unwrap();

    let reject = |args: &[&str], expected: &str| {
        let out = env.ocd(args);
        assert_eq!(
            out.status.code(),
            Some(1),
            "args {args:?}: {}",
            stderr(&out)
        );
        assert!(
            stderr(&out).starts_with("ocd: ") && stderr(&out).contains(expected),
            "args {args:?}: expected '{expected}', got: {}",
            stderr(&out)
        );
        assert_eq!(
            fs::read(env.config_path()).unwrap(),
            original,
            "args {args:?}"
        );
    };

    reject(
        &[
            "game",
            "add",
            "Bad",
            "--name",
            "Bad",
            "--dir",
            arg(&dir),
            "--exe",
            "Graveyard Keeper.exe",
        ],
        "invalid game id 'Bad'",
    );
    reject(
        &[
            "game",
            "add",
            "graveyard-keeper",
            "--name",
            "Again",
            "--dir",
            arg(&dir),
            "--exe",
            "Graveyard Keeper.exe",
        ],
        "game 'graveyard-keeper' already exists",
    );
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            "relative/dir",
            "--exe",
            "game.exe",
        ],
        "game dir must be an absolute path",
    );
    let missing = env.temp.path().join("no-such-dir");
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            arg(&missing),
            "--exe",
            "game.exe",
        ],
        "game dir does not exist",
    );
    let dotted = format!(
        "{}/../Juegos/Graveyard Keeper v1.4",
        env.temp.path().display()
    );
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            &dotted,
            "--exe",
            "Graveyard Keeper.exe",
        ],
        "must not contain '..'",
    );
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            arg(&env.home),
            "--exe",
            "anything",
        ],
        "must not be the user HOME",
    );
    let inside_profile = profile_home.join("game");
    fs::create_dir_all(&inside_profile).unwrap();
    fs::write(inside_profile.join("game.exe"), b"exe\n").unwrap();
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            arg(&inside_profile),
            "--exe",
            "game.exe",
        ],
        "overlaps profile 'a' home",
    );
    let inside_data = env.xdg_data_home.join("open-console/testing-game");
    fs::create_dir_all(&inside_data).unwrap();
    fs::write(inside_data.join("game.exe"), b"exe\n").unwrap();
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            arg(&inside_data),
            "--exe",
            "game.exe",
        ],
        "overlaps the ocd data directory",
    );
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            arg(&dir),
            "--exe",
            "/absolute/exe",
        ],
        "game exe must be a relative path",
    );
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            arg(&dir),
            "--exe",
            "../outside.exe",
        ],
        "must not contain '..'",
    );
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            arg(&dir),
            "--exe",
            "missing.exe",
        ],
        "game exe does not exist",
    );
    fs::create_dir_all(dir.join("subdir")).unwrap();
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            arg(&dir),
            "--exe",
            "subdir",
        ],
        "game exe is not a regular file",
    );
    let outside = env.temp.path().join("outside.exe");
    fs::write(&outside, b"outside\n").unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("escape.exe")).unwrap();
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            arg(&dir),
            "--exe",
            "escape.exe",
        ],
        "game exe is outside the game dir",
    );
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            arg(&dir),
            "--exe",
            "Graveyard Keeper.exe",
            "--proton",
            "../GE-Proton11-14",
        ],
        "invalid Proton tool",
    );
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "X",
            "--dir",
            arg(&dir),
            "--exe",
            "Graveyard Keeper.exe",
            "--proton",
            "No-Such-Proton",
        ],
        "Proton tool 'No-Such-Proton' not found",
    );
    reject(
        &[
            "game",
            "add",
            "x",
            "--name",
            "",
            "--dir",
            arg(&dir),
            "--exe",
            "Graveyard Keeper.exe",
        ],
        "name must not be empty",
    );

    let listed = env.ocd(&["game", "list"]);
    assert_eq!(listed.status.code(), Some(0), "{}", stderr(&listed));
}

#[test]
fn hand_edited_bad_local_game_paths_show_invalid_without_locking_out() {
    let env = TestEnv::new();
    add_steam_library(&env);
    fs::create_dir_all(env.config_dir()).unwrap();
    for (body, expected) in [
        (
            "[[games]]\nid = \"g\"\nname = \"G\"\ndir = \"/tmp/../etc\"\nexe = \"game.exe\"\n",
            "must not contain '..'",
        ),
        (
            "[[games]]\nid = \"g\"\nname = \"G\"\ndir = \"relative\"\nexe = \"game.exe\"\n",
            "must be absolute",
        ),
        (
            "[[games]]\nid = \"g\"\nname = \"G\"\ndir = \"/tmp/x\"\nexe = \"../game.exe\"\n",
            "unavailable",
        ),
    ] {
        fs::write(env.config_path(), body).unwrap();
        let out = env.ocd(&["game", "list"]);
        assert_eq!(out.status.code(), Some(0), "body {body}: {}", stderr(&out));
        assert!(
            stdout(&out).contains(expected),
            "body {body}: {}",
            stdout(&out)
        );
        assert_eq!(fs::read_to_string(env.config_path()).unwrap(), body);
        let out = env.ocd(&["profile", "list"]);
        assert_eq!(out.status.code(), Some(0), "body {body}: {}", stderr(&out));
    }
}

#[test]
fn local_provider_lists_details_and_user_cover() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Graveyard Keeper.exe");
    let out = daemon.cli(&[
        "game",
        "add",
        "graveyard-keeper",
        "--name",
        "Graveyard Keeper",
        "--dir",
        arg(&dir),
        "--exe",
        "Graveyard Keeper.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let body = response.json();
    let games = body["games"].as_array().unwrap();
    assert!(
        games.iter().any(|g| g["source"] == "local"
            && g["id"] == "graveyard-keeper"
            && g["name"] == "Graveyard Keeper"),
        "{body}"
    );

    let response = daemon.admin("GET", "/games/local/graveyard-keeper", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let detail = response.json();
    assert_eq!(detail["source"], "local");
    assert_eq!(detail["id"], "graveyard-keeper");
    assert_eq!(detail["name"], "Graveyard Keeper");
    assert_eq!(detail["fully_installed"], true);
    assert_eq!(detail["images"], json!({}));
    assert!(detail.get("description").is_none());

    // A user image works through the existing user-image path for local too.
    let cover_dir = daemon.data_dir.join("games/local/graveyard-keeper");
    fs::create_dir_all(&cover_dir).unwrap();
    let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\x0aIDATx\x9cc\x00\x01\x00\x00\x05\x00\x01\r\n-\xb4\x00\x00\x00\x00IEND\xaeB`\x82";
    fs::write(cover_dir.join("cover.png"), png).unwrap();
    let response = daemon.admin("GET", "/games/local/graveyard-keeper", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let detail = response.json();
    assert_eq!(
        detail["images"]["cover"],
        "/games/local/graveyard-keeper/images/cover"
    );
    let response = daemon.admin("GET", "/games/local/graveyard-keeper/images/cover", None);
    assert_eq!(response.status, 200, "{}", response.body);

    let response = daemon.admin("GET", "/games/local/Not%20Valid", None);
    assert_eq!(response.status, 400, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "invalid_game_id");
}

#[test]
fn console_mounts_local_game_and_removal_waits_until_stopped() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Graveyard Keeper.exe");
    let out = daemon.cli(&[
        "game",
        "add",
        "graveyard-keeper",
        "--name",
        "Graveyard Keeper",
        "--dir",
        arg(&dir),
        "--exe",
        "Graveyard Keeper.exe",
        "--proton",
        "GE-Proton11-14",
        "--arg",
        "--windowed",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.fake.clear_log();
    let response = daemon.admin("POST", "/consoles/1/start", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let calls = daemon.fake.invocations();
    let run = calls
        .iter()
        .find(|call| call.first().map(String::as_str) == Some("run"))
        .expect("podman run");
    let canonical_dir = fs::canonicalize(&dir).unwrap();
    let game_mount = format!(
        "type=bind,\"source={}\",destination=/run/oc-games/graveyard-keeper,ro",
        canonical_dir.display()
    );
    assert!(
        run.windows(2)
            .any(|w| w[0] == "--mount" && w[1] == game_mount),
        "{run:?}"
    );
    assert!(
        run.windows(2)
            .any(|w| w[0] == "-v" && w[1].ends_with(":/run/oc-games-meta:ro")),
        "{run:?}"
    );
    let compat_tools = daemon
        .world
        .home
        .join(".local/share/Steam/compatibilitytools.d");
    let compat_mount = format!(
        "type=bind,\"source={}\",destination=/run/oc-compat-tools,ro",
        compat_tools.display()
    );
    assert!(
        run.windows(2)
            .any(|w| w[0] == "--mount" && w[1] == compat_mount),
        "{run:?}"
    );
    assert!(
        run.windows(2)
            .any(|w| w[0] == "--label" && w[1] == "open-console.games=graveyard-keeper"),
        "{run:?}"
    );
    let meta = daemon
        .data_dir
        .join("consoles/1/local-games-meta/graveyard-keeper");
    let bytes = fs::read(&meta).expect("metadata file");
    let fields: Vec<&[u8]> = bytes.split(|b| *b == 0).filter(|s| !s.is_empty()).collect();
    assert!(
        fields
            .windows(2)
            .any(|w| w[0] == b"runner" && w[1] == b"proton"),
        "{fields:?}"
    );
    assert!(
        fields
            .windows(2)
            .any(|w| w[0] == b"proton" && w[1] == b"GE-Proton11-14"),
        "{fields:?}"
    );
    assert!(
        fields
            .windows(2)
            .any(|w| w[0] == b"exe" && w[1] == b"Graveyard Keeper.exe"),
        "{fields:?}"
    );
    assert!(
        fields
            .windows(2)
            .any(|w| w[0] == b"arg" && w[1] == b"--windowed"),
        "{fields:?}"
    );

    // Removing while the console has the folder mounted is refused.
    let original = fs::read(daemon.world.config_path()).unwrap();
    let out = daemon.cli(&["game", "remove", "graveyard-keeper"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("in use") && stderr(&out).contains("console"),
        "{}",
        stderr(&out)
    );
    assert_eq!(fs::read(daemon.world.config_path()).unwrap(), original);
    let response = daemon.admin("DELETE", "/config/games/graveyard-keeper", None);
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "config_in_use");

    // A game added after the console started is listed but launch says restart.
    let later = daemon.world.home.join("Juegos/Later Game");
    fs::create_dir_all(&later).unwrap();
    fs::write(later.join("later.exe"), b"exe\n").unwrap();
    let out = daemon.cli(&[
        "game",
        "add",
        "later",
        "--name",
        "Later Game",
        "--dir",
        arg(&later),
        "--exe",
        "later.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let response = daemon.admin("POST", "/consoles/1/profile", Some(r#"{"profile":"a"}"#));
    assert_eq!(response.status, 200, "{}", response.body);
    let response = daemon.admin(
        "POST",
        "/consoles/1/launch",
        Some(r#"{"source":"local","id":"later"}"#),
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

    // Release then stop, then removal succeeds and leaves files/saves alone.
    let response = daemon.admin("DELETE", "/consoles/1/profile", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let response = daemon.admin("POST", "/consoles/1/stop", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let save = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/graveyard-keeper/compatdata/pfx/save.dat");
    fs::create_dir_all(save.parent().unwrap()).unwrap();
    fs::write(&save, b"save stays\n").unwrap();
    let out = daemon.cli(&["game", "remove", "graveyard-keeper"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(dir.join("Graveyard Keeper.exe").is_file());
    assert_eq!(fs::read(&save).unwrap(), b"save stays\n");
}

#[test]
fn local_import_saves_copies_pc_prefix_once_with_explicit_from() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Graveyard Keeper.exe");
    let out = daemon.cli(&[
        "game",
        "add",
        "graveyard-keeper",
        "--name",
        "Graveyard Keeper",
        "--dir",
        arg(&dir),
        "--exe",
        "Graveyard Keeper.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    let pc_prefix = daemon.world.temp.path().join("pc-prefix");
    let pc_save_dir = pc_prefix
        .join("pfx/drive_c/users/steamuser/AppData/LocalLow/Lazy Bear Games/Graveyard Keeper");
    fs::create_dir_all(&pc_save_dir).unwrap();
    let save = pc_save_dir.join("save.dat");
    fs::write(&save, b"pc save\n").unwrap();

    let body = json!({
        "source": "local",
        "id": "graveyard-keeper",
        "from": pc_prefix,
        "replace": false,
    })
    .to_string();
    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(&body));
    assert_eq!(response.status, 200, "{}", response.body);
    let json = response.json();
    assert_eq!(json["imported"]["source"], "local");
    assert_eq!(json["imported"]["id"], "graveyard-keeper");
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/graveyard-keeper/compatdata/pfx/drive_c/users/steamuser/AppData/LocalLow/Lazy Bear Games/Graveyard Keeper/save.dat");
    assert_eq!(fs::read(&dest).unwrap(), b"pc save\n");
    assert_eq!(fs::read(&save).unwrap(), b"pc save\n");
    let marker = daemon.data_dir.join("profiles/a/.steamapps-v2");
    assert_eq!(
        fs::symlink_metadata(&marker).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let response = daemon.admin("POST", "/profiles/a/import-saves", Some(&body));
    assert_eq!(response.status, 409, "{}", response.body);
    assert_eq!(response.json()["error"]["code"], "saves_already_present");

    let out = daemon.cli(&["profile", "saves", "a"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("Graveyard Keeper\tlocal\tgraveyard-keeper\t"),
        "{}",
        stdout(&out)
    );
    let response = daemon.admin("GET", "/profiles/a/saves", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let listing = response.json();
    let local = listing["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["source"] == "local" && g["id"] == "graveyard-keeper")
        .expect("local game listed");
    assert_eq!(local["in_profile"], true);
    assert_eq!(local["pc_has_data"], false);

    let out = daemon.cli(&["profile", "import-saves", "a", "local", "graveyard-keeper"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("the PC has no Proton saves for local:graveyard-keeper"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn local_import_cli_ignores_unrelated_process_arguments_and_requires_pfx() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Graveyard Keeper.exe");
    let out = daemon.cli(&[
        "game",
        "add",
        "graveyard-keeper",
        "--name",
        "Graveyard Keeper",
        "--dir",
        arg(&dir),
        "--exe",
        "Graveyard Keeper.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let pc = daemon.world.temp.path().join("pc-prefix");
    let save_dir = pc.join("pfx/drive_c/users/steamuser/Saved Games/gk");
    fs::create_dir_all(&save_dir).unwrap();
    fs::write(save_dir.join("save.dat"), b"pc save\n").unwrap();

    // A process that merely has the path in its arguments must not block import.
    let mut sleeper = daemon
        .world
        .command("sleep")
        .arg("30")
        .arg(&pc)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn unrelated process");
    let out = daemon.cli(&[
        "profile",
        "import-saves",
        "a",
        "local",
        "graveyard-keeper",
        "--from",
        arg(&pc),
    ]);
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr(&out));
    assert!(
        stdout(&out).contains("imported local:graveyard-keeper into profile 'a'"),
        "{}",
        stdout(&out)
    );

    // A process really using that prefix still blocks the import.
    let mut real = daemon
        .world
        .command("sh")
        .arg("-c")
        .arg(format!(
            "WINEPREFIX='{}' exec sleep 30",
            pc.join("pfx").display()
        ))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn prefix user");
    let out = daemon.cli(&[
        "profile",
        "import-saves",
        "b",
        "local",
        "graveyard-keeper",
        "--from",
        arg(&pc),
    ]);
    let _ = real.kill();
    let _ = real.wait();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("running on the PC"),
        "{}",
        stderr(&out)
    );

    // --from must actually be a prefix directory containing pfx.
    let junk = daemon.world.temp.path().join("junk");
    fs::create_dir_all(&junk).unwrap();
    let out = daemon.cli(&[
        "profile",
        "import-saves",
        "a",
        "local",
        "graveyard-keeper",
        "--from",
        arg(&junk),
        "--replace",
    ]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    let out = daemon.cli(&[
        "profile",
        "import-saves",
        "a",
        "local",
        "graveyard-keeper",
        "--from",
        arg(&pc.join("pfx")),
        "--replace",
    ]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    let out = daemon.cli(&[
        "profile",
        "import-saves",
        "a",
        "local",
        "graveyard-keeper",
        "--from",
        arg(&daemon.world.home),
        "--replace",
    ]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    assert!(!daemon.data_dir.join("profiles/a/private-key").exists());

    // An empty compatdata directory left by a pick is not an existing save.
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/graveyard-keeper/compatdata");
    fs::remove_dir_all(&dest).unwrap();
    fs::create_dir_all(&dest).unwrap();
    let out = daemon.cli(&[
        "profile",
        "import-saves",
        "a",
        "local",
        "graveyard-keeper",
        "--from",
        arg(&pc),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}{}",
        stdout(&out),
        stderr(&out)
    );
    assert!(dest
        .join("pfx/drive_c/users/steamuser/Saved Games/gk/save.dat")
        .is_file());
}

#[test]
fn game_folder_with_colon_and_comma_is_available_and_safely_mounted() {
    let daemon = Daemon::new();
    let dir = daemon.world.home.join("Juegos/Game: Test, v1.4");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("Game.exe"), b"exe\n").unwrap();
    let out = daemon.cli(&[
        "game",
        "add",
        "cc",
        "--name",
        "CC",
        "--dir",
        arg(&dir),
        "--exe",
        "Game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    daemon.fake.clear_log();
    let response = daemon.admin("POST", "/consoles/1/start", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let run = daemon
        .fake
        .invocations()
        .into_iter()
        .find(|c| c.first().map(String::as_str) == Some("run"))
        .expect("run");
    assert!(run.contains(&"--mount".to_string()), "{run:?}");
    let canonical = fs::canonicalize(&dir).unwrap();
    let mount_arg = run.iter().find(|a| {
        a.starts_with("type=bind,")
            && a.contains(&format!("\"source={}\"", canonical.display()))
            && a.contains("destination=/run/oc-games/cc")
    });
    assert!(
        mount_arg.is_some(),
        "safe quoted bind mount missing: {run:?}"
    );
    let response = daemon.admin("GET", "/games", None);
    let list = response.json();
    let game = list["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["source"] == "local" && g["id"] == "cc")
        .expect("cc listed");
    assert_eq!(game["state"], "ready");
}

#[test]
fn bad_game_is_skipped_at_start_with_warning_and_shown_unavailable() {
    let daemon = Daemon::new();
    let good = daemon.world.home.join("Juegos/Good");
    fs::create_dir_all(&good).unwrap();
    fs::write(good.join("good.exe"), b"exe\n").unwrap();
    let bad = daemon.world.home.join("Juegos/Bad");
    fs::create_dir_all(&bad).unwrap();
    fs::write(bad.join("bad.exe"), b"exe\n").unwrap();
    for (id, dir, exe) in [("good", &good, "good.exe"), ("bad", &bad, "bad.exe")] {
        let out = daemon.cli(&[
            "game",
            "add",
            id,
            "--name",
            id,
            "--dir",
            arg(dir),
            "--exe",
            exe,
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    }
    fs::remove_dir_all(&bad).unwrap();
    let outside = daemon.world.home.join("Documents");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("bad.exe"), b"secret\n").unwrap();
    std::os::unix::fs::symlink(&outside, &bad).unwrap();
    daemon.fake.clear_log();
    let response = daemon.admin("POST", "/consoles/1/start", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let run = daemon
        .fake
        .invocations()
        .into_iter()
        .find(|c| c.first().map(String::as_str) == Some("run"))
        .expect("run");
    assert!(
        run.windows(2)
            .any(|w| w[0] == "--label" && w[1] == "open-console.games=good"),
        "{run:?}"
    );
    assert!(
        !run.iter().any(|a| a.contains("/run/oc-games/bad")),
        "{run:?}"
    );
    let response = daemon.admin("GET", "/games", None);
    let list = response.json();
    let games = list["games"].as_array().unwrap();
    let bad_entry = games
        .iter()
        .find(|g| g["source"] == "local" && g["id"] == "bad")
        .expect("bad listed");
    assert_eq!(bad_entry["state"], "unavailable");
    assert!(
        bad_entry["reason"].as_str().unwrap().contains("symlink"),
        "{bad_entry}"
    );
    let good_entry = games
        .iter()
        .find(|g| g["source"] == "local" && g["id"] == "good")
        .expect("good listed");
    assert_eq!(good_entry["state"], "ready");
}

#[test]
fn bad_games_config_entry_does_not_lock_out_and_can_be_removed() {
    let env = TestEnv::new();
    add_steam_library(&env);
    fs::create_dir_all(env.config_dir()).unwrap();
    let body = "[[games]]\nid = \"x\"\nname = \"X\"\ndir = \"/nope\"\nexe = \"e\"\nwat = 1\n\
                [[games]]\nid = \"y\"\nname = \"Y\"\ndir = \"/nope\"\nexe = \"../e\"\n";
    fs::write(env.config_path(), body).unwrap();
    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = env.ocd(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let listed = stdout(&out);
    assert!(listed.contains("x\tX\t"), "{listed}");
    assert!(listed.contains("unavailable"), "{listed}");
    assert!(
        listed.contains("unknown field")
            || listed.contains("wat")
            || listed.contains("does not exist"),
        "{listed}"
    );
    let out = env.ocd(&["game", "remove", "x"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config = fs::read_to_string(env.config_path()).unwrap();
    assert!(!config.contains("id = \"x\""), "{config}");
    assert!(config.contains("id = \"y\""), "{config}");
    let out = env.ocd(&["profile", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn game_add_refuses_system_runtime_nested_and_reused_layer_ids() {
    let daemon = Daemon::new();
    let out = daemon.cli(&[
        "game", "add", "etc", "--name", "Etc", "--dir", "/etc", "--exe", "hostname",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("/etc") || stderr(&out).contains("system"),
        "{}",
        stderr(&out)
    );

    let rt = daemon.world.runtime_dir();
    fs::write(rt.join("g.exe"), b"x\n").unwrap();
    let out = daemon.cli(&[
        "game",
        "add",
        "rt",
        "--name",
        "RT",
        "--dir",
        arg(&rt),
        "--exe",
        "g.exe",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).contains("runtime"), "{}", stderr(&out));

    let parent = daemon.world.home.join("Juegos/Nested");
    let child = parent.join("child");
    fs::create_dir_all(&child).unwrap();
    fs::write(parent.join("game.exe"), b"x\n").unwrap();
    fs::write(child.join("game.exe"), b"x\n").unwrap();
    let out = daemon.cli(&[
        "game",
        "add",
        "inner",
        "--name",
        "Inner",
        "--dir",
        arg(&child),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = daemon.cli(&[
        "game",
        "add",
        "outer",
        "--name",
        "Outer",
        "--dir",
        arg(&parent),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("overlaps game 'inner'"),
        "{}",
        stderr(&out)
    );

    // Removing and re-adding an id with another folder must not reuse old profile data.
    let out = daemon.cli(&[
        "game",
        "add",
        "reuse",
        "--name",
        "Reuse",
        "--dir",
        arg(&child),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let save = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/reuse/compatdata/pfx/save.dat");
    fs::create_dir_all(save.parent().unwrap()).unwrap();
    fs::write(&save, b"old save\n").unwrap();
    let out = daemon.cli(&["game", "remove", "reuse"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let other = daemon.world.home.join("Juegos/OtherFolder");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("game.exe"), b"x\n").unwrap();
    let out = daemon.cli(&[
        "game",
        "add",
        "reuse",
        "--name",
        "Reuse",
        "--dir",
        arg(&other),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("profile data") || err.contains("saves"),
        "{err}"
    );
    assert_eq!(fs::read(&save).unwrap(), b"old save\n");
}

#[test]
fn no_conhost_is_optional_per_game_and_defaults_off() {
    let env = TestEnv::new();
    add_steam_library(&env);
    let dir = env.home.join("Juegos/ConsoleGame");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("game.exe"), b"x\n").unwrap();
    let out = env.ocd(&[
        "game",
        "add",
        "console",
        "--name",
        "Console",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
        "--no-conhost",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = fs::read_to_string(env.config_path()).unwrap();
    assert!(text.contains("no_conhost = true"), "{text}");
    let out = env.ocd(&[
        "game",
        "add",
        "pad",
        "--name",
        "Pad",
        "--dir",
        arg(&dir),
        "--exe",
        "game.exe",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let text = fs::read_to_string(env.config_path()).unwrap();
    let pad = text.split("id = \"pad\"").nth(1).unwrap();
    assert!(!pad.contains("no_conhost"), "{text}");
}

#[test]
fn duplicate_hand_edited_game_ids_are_unavailable_and_not_mounted() {
    let daemon = Daemon::new();
    let first = daemon.world.home.join("Juegos/Dup One");
    let second = daemon.world.home.join("Juegos/Dup Two");
    for dir in [&first, &second] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("game.exe"), b"exe\n").unwrap();
    }
    let out = daemon.cli(&[
        "game",
        "add",
        "dup",
        "--name",
        "Dup One",
        "--dir",
        arg(&first),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let config_path = daemon.world.config_path();
    let mut text = fs::read_to_string(&config_path).unwrap();
    text.push_str(&format!(
        "\n[[games]]\nid = \"dup\"\nname = \"Dup Two\"\ndir = \"{}\"\nexe = \"game.exe\"\nproton = \"GE-Proton11-14\"\n",
        second.display()
    ));
    fs::write(&config_path, text).unwrap();
    let response = daemon.admin("POST", "/config/reload", None);
    assert_eq!(response.status, 200, "{}", response.body);

    let out = daemon.cli(&["game", "list"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let listed = stdout(&out);
    let rows: Vec<&str> = listed.lines().filter(|l| l.starts_with("dup\t")).collect();
    assert_eq!(rows.len(), 2, "{listed}");
    for row in rows {
        assert!(row.contains("\tunavailable\t"), "{row}");
        assert!(row.to_lowercase().contains("duplicate"), "{row}");
    }

    daemon.fake.clear_log();
    let response = daemon.admin("POST", "/consoles/1/start", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let calls = daemon.fake.invocations();
    let run = calls
        .iter()
        .find(|call| call.first().map(String::as_str) == Some("run"))
        .expect("podman run");
    assert!(
        !run.iter().any(|a| a.contains("/run/oc-games/dup")),
        "{run:?}"
    );
    assert!(
        !run.windows(2)
            .any(|w| w[0] == "--label" && w[1] == "open-console.games=dup"),
        "{run:?}"
    );

    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let list = response.json();
    let dups: Vec<&Value> = list["games"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["source"] == "local" && g["id"] == "dup")
        .collect();
    assert_eq!(dups.len(), 2, "{}", response.body);
    for game in dups {
        assert_eq!(game["state"], "unavailable", "{game}");
        assert!(
            game["reason"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .contains("duplicate"),
            "{game}"
        );
    }
}

#[test]
fn invalid_games_without_usable_id_are_removable_by_listed_handle() {
    let env = TestEnv::new();
    add_steam_library(&env);
    fs::create_dir_all(env.config_dir()).unwrap();
    let ok_dir = env.home.join("Juegos/Ok");
    fs::create_dir_all(&ok_dir).unwrap();
    fs::write(ok_dir.join("game.exe"), b"exe\n").unwrap();
    let body = format!(
        "[[games]]\nid = \"ok\"\nname = \"Ok\"\ndir = \"{}\"\nexe = \"game.exe\"\nproton = \"GE-Proton11-14\"\n\
         [[games]]\nname = \"No id\"\ndir = \"/nope\"\nexe = \"e\"\n\
         [[games]]\nid = \"Bad ID\"\nname = \"Bad\"\ndir = \"/nope\"\nexe = \"e\"\n",
        ok_dir.display()
    );
    fs::write(env.config_path(), &body).unwrap();
    for needle in ["\tNo id\t", "\tBad\t"] {
        let out = env.ocd(&["game", "list"]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        let listed = stdout(&out);
        let row = listed
            .lines()
            .find(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("missing entry {needle} in: {listed}"));
        let handle = row.split('\t').next().unwrap();
        assert!(handle != "-", "unusable entry listed without handle: {row}");
        assert!(
            handle.len() <= 32
                && handle
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                && handle
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'),
            "listed handle is not accepted by game remove: {handle}"
        );
        let out = env.ocd(&["game", "remove", handle]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "remove {handle} failed: {}",
            stderr(&out)
        );
        let config = fs::read_to_string(env.config_path()).unwrap();
        assert!(!config.contains(needle.trim()), "{config}");
        assert!(config.contains("id = \"ok\""), "{config}");
    }
    assert_eq!(
        fs::read_to_string(env.config_path())
            .unwrap()
            .matches("[[games]]")
            .count(),
        1
    );
}

#[test]
fn reused_id_is_allowed_when_the_profile_layer_has_only_empty_folders() {
    let daemon = Daemon::new();
    let first = daemon.world.home.join("Juegos/Reuse A");
    let second = daemon.world.home.join("Juegos/Reuse B");
    for dir in [&first, &second] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("game.exe"), b"exe\n").unwrap();
    }
    let add = |dir: &Path| {
        daemon.cli(&[
            "game",
            "add",
            "reuse",
            "--name",
            "Reuse",
            "--dir",
            arg(dir),
            "--exe",
            "game.exe",
            "--proton",
            "GE-Proton11-14",
        ])
    };
    let out = add(&first);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    for rel in [
        "profiles/a/lib-upper/local/reuse/game",
        "profiles/a/lib-upper/local/reuse/compatdata",
        "profiles/a/lib-work/local/reuse/game",
    ] {
        fs::create_dir_all(daemon.data_dir.join(rel)).unwrap();
    }
    let out = daemon.cli(&["game", "remove", "reuse"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = add(&second);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));

    let save = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/reuse/compatdata/pfx/save.dat");
    fs::create_dir_all(save.parent().unwrap()).unwrap();
    fs::write(&save, b"old save\n").unwrap();
    let out = daemon.cli(&["game", "remove", "reuse"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = add(&first);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("new game id"), "{err}");
    assert!(err.contains("discard") || err.contains("delete"), "{err}");
    assert_eq!(fs::read(&save).unwrap(), b"old save\n");
}

#[test]
fn local_import_from_shell_cwd_inside_prefix_is_not_blocked_by_that_shell() {
    let daemon = Daemon::new();
    let dir = make_game_dir(&daemon.world.home.join("Juegos"), "Graveyard Keeper.exe");
    let out = daemon.cli(&[
        "game",
        "add",
        "graveyard-keeper",
        "--name",
        "Graveyard Keeper",
        "--dir",
        arg(&dir),
        "--exe",
        "Graveyard Keeper.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let pc = daemon.world.temp.path().join("pc-prefix");
    let save_dir = pc.join("pfx/drive_c/users/steamuser/Saved Games/gk");
    fs::create_dir_all(&save_dir).unwrap();
    fs::write(save_dir.join("save.dat"), b"pc save\n").unwrap();
    let bin = TestEnv::ocd_binary();
    let mut cmd = daemon.world.command("sh");
    cmd.current_dir(&pc)
        .arg("-c")
        .arg("\"$1\" profile import-saves a local graveyard-keeper --from \"$2\"")
        .arg("sh")
        .arg(bin)
        .arg(arg(&pc));
    let out = cmd.output().expect("run shell with ocd");
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        stdout(&out),
        stderr(&out)
    );
    let dest = daemon
        .data_dir
        .join("profiles/a/lib-upper/local/graveyard-keeper/compatdata/pfx/drive_c/users/steamuser/Saved Games/gk/save.dat");
    assert_eq!(fs::read(&dest).unwrap(), b"pc save\n");

    // A real unrelated process with its working directory inside the prefix
    // still means the game is using it.
    let mut other = daemon.world.command("sleep");
    other
        .current_dir(&pc)
        .arg("30")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut sleeper = other.spawn().expect("spawn prefix cwd sleeper");
    let out = daemon.cli(&[
        "profile",
        "import-saves",
        "b",
        "local",
        "graveyard-keeper",
        "--from",
        arg(&pc),
    ]);
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("running on the PC"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn unowned_folder_inside_steam_common_is_allowed_and_mounted_read_only() {
    let daemon = Daemon::new();
    let library = daemon.world.home.join(".local/share/Steam/steamapps");
    let game_dir = library.join("common/Manual Windows Game");
    fs::create_dir_all(&game_dir).unwrap();
    let exe = game_dir.join("Manual.exe");
    fs::write(&exe, b"manual exe bytes\n").unwrap();
    let before_exe = fs::read(&exe).unwrap();
    let canonical = fs::canonicalize(&game_dir).unwrap();
    let out = daemon.cli(&[
        "game",
        "add",
        "manual-win",
        "--name",
        "Manual Windows Game",
        "--dir",
        arg(&game_dir),
        "--exe",
        "Manual.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), "added game 'manual-win'\n");
    let response = daemon.admin("GET", "/games", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let game = response.json()["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["source"] == "local" && g["id"] == "manual-win")
        .cloned()
        .expect("manual game listed");
    assert_eq!(game["state"], "ready", "{game}");
    assert_eq!(game["dir"], canonical.display().to_string(), "{game}");

    daemon.fake.clear_log();
    let response = daemon.admin("POST", "/consoles/1/start", None);
    assert_eq!(response.status, 200, "{}", response.body);
    let run = daemon
        .fake
        .invocations()
        .into_iter()
        .find(|call| call.first().map(String::as_str) == Some("run"))
        .expect("podman run");
    let mount = format!(
        "type=bind,\"source={}\",destination=/run/oc-games/manual-win,ro",
        canonical.display()
    );
    assert!(
        run.windows(2).any(|w| w[0] == "--mount" && w[1] == mount),
        "{run:?}"
    );
    assert_eq!(fs::read(&exe).unwrap(), before_exe);
}

#[test]
fn truncated_steam_manifest_refuses_folders_inside_common_but_not_outside() {
    let env = TestEnv::new();
    let library = add_steam_library(&env);
    let common = library.join("common");
    let game_dir = common.join("Unowned After Truncated Manifest");
    fs::create_dir_all(&game_dir).unwrap();
    fs::write(game_dir.join("game.exe"), b"exe\n").unwrap();
    fs::write(
        library.join("appmanifest_999.acf"),
        "\"AppState\"\n{\n  \"appid\" \"999\"\n",
    )
    .unwrap();
    let before = fs::read(env.config_path()).ok();
    let out = env.ocd(&[
        "game",
        "add",
        "unowned",
        "--name",
        "Unowned",
        "--dir",
        arg(&game_dir),
        "--exe",
        "game.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(stdout(&out).is_empty(), "{}", stdout(&out));
    let err = stderr(&out).to_lowercase();
    assert!(err.contains("manifest"), "{err}");
    assert!(
        err.contains("steam") || err.contains("library") || err.contains("common"),
        "{err}"
    );
    assert_eq!(fs::read(env.config_path()).ok(), before);

    let outside = make_game_dir(&env.home.join("Juegos"), "outside.exe");
    let out = env.ocd(&[
        "game",
        "add",
        "outside",
        "--name",
        "Outside",
        "--dir",
        arg(&outside),
        "--exe",
        "outside.exe",
        "--proton",
        "GE-Proton11-14",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn steam_library_common_tools_and_installed_games_stay_refused_for_local_games() {
    let env = TestEnv::new();
    let library = add_steam_library(&env);
    let common = library.join("common");
    let installed = common.join("Installed Steam Game");
    fs::create_dir_all(&installed).unwrap();
    fs::write(installed.join("installed.exe"), b"installed\n").unwrap();
    let nested = installed.join("nested");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("nested.exe"), b"nested\n").unwrap();
    fs::write(
        library.join("appmanifest_555.acf"),
        "\"AppState\"\n{\n  \"appid\" \"555\"\n  \"installdir\" \"Installed Steam Game\"\n}\n",
    )
    .unwrap();
    let compatdata = library.join("compatdata/10");
    fs::create_dir_all(&compatdata).unwrap();
    fs::write(compatdata.join("game.exe"), b"compatdata\n").unwrap();
    let before_config = fs::read(env.config_path()).ok();

    let cases = [
        ("lib-root", library.clone(), "appmanifest_555.acf"),
        ("common-root", common.clone(), "appmanifest_555.acf"),
        (
            "proton-tool",
            common.join("Proton - Experimental"),
            "proton",
        ),
        (
            "runtime-tool",
            common.join("SteamLinuxRuntime_4"),
            "appmanifest_4183110.acf",
        ),
        ("installed-game", installed.clone(), "installed.exe"),
        ("inside-installed", nested.clone(), "nested.exe"),
        ("library-data", compatdata.clone(), "game.exe"),
    ];
    for (id, dir, exe) in cases {
        let out = env.ocd(&[
            "game",
            "add",
            id,
            "--name",
            id,
            "--dir",
            arg(&dir),
            "--exe",
            exe,
            "--proton",
            "GE-Proton11-14",
        ]);
        assert_eq!(out.status.code(), Some(1), "case {id}: {}", stderr(&out));
        assert!(stdout(&out).is_empty(), "case {id}");
        let err = stderr(&out);
        assert!(
            err.to_lowercase().contains("steam")
                || err.to_lowercase().contains("library")
                || err.to_lowercase().contains("common"),
            "case {id}: {err}"
        );
        assert_eq!(fs::read(env.config_path()).ok(), before_config, "case {id}");
    }
}
