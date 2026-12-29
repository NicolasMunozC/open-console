#![allow(dead_code)]
#![allow(clippy::too_many_arguments)]

use oc_admin::{
    parse_operation, AdminClient, AdminError, AdminEvent, AdminOperation, ClientTimeouts, FeedEvent,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Temporary directory removed on drop. Never touches the real config.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        // Keep paths short enough for Unix socket paths (108-byte limit); the
        // harness TMPDIR can be long. Honour an explicit absolute TMPDIR
        // (for example /var/tmp when /tmp is full), else prefer /tmp.
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_dir())
            .unwrap_or_else(|| {
                if std::path::Path::new("/tmp").is_dir() {
                    PathBuf::from("/tmp")
                } else {
                    std::env::temp_dir()
                }
            });
        let path = base.join(format!("ocd-{}-{}-{}", std::process::id(), nanos, n));
        fs::create_dir(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        for _ in 0..20 {
            if fs::remove_dir_all(&self.path).is_ok() || !self.path.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub struct FakeTool {
    pub control: PathBuf,
    pub log: PathBuf,
    pub script: PathBuf,
}

impl FakeTool {
    fn new(root: &Path, name: &str) -> Self {
        let dir = root.join(name);
        let control = dir.join("control");
        fs::create_dir_all(&control).expect("create fake tool control");
        let log = dir.join("argv.log");
        let script = dir.join(name);
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("fake-firewall-tool.sh");
        std::os::unix::fs::symlink(&fixture, &script).expect("symlink fake tool fixture");
        Self {
            control,
            log,
            script,
        }
    }

    pub fn set_exit(&self, code: i32) {
        fs::write(self.control.join("exit"), format!("{code}\n")).expect("set fake exit");
    }

    pub fn clear_exit(&self) {
        let _ = fs::remove_file(self.control.join("exit"));
    }

    pub fn set_stdout(&self, text: &str) {
        fs::write(self.control.join("stdout"), text).expect("set fake stdout");
    }

    pub fn set_stderr(&self, text: &str) {
        fs::write(self.control.join("stderr"), text).expect("set fake stderr");
    }

    pub fn clear_output(&self) {
        let _ = fs::remove_file(self.control.join("stdout"));
        let _ = fs::remove_file(self.control.join("stderr"));
    }

    pub fn clear_log(&self) {
        let _ = fs::remove_file(&self.log);
    }

    pub fn invocations(&self) -> Vec<Vec<String>> {
        read_invocations(&self.log)
    }
}

fn read_invocations(log: &Path) -> Vec<Vec<String>> {
    let text = match fs::read_to_string(log) {
        Ok(text) => text,
        Err(_) => return Vec::new(),
    };
    let mut calls = Vec::new();
    let mut current: Option<Vec<String>> = None;
    for line in text.lines() {
        match line {
            "BEGIN" => current = Some(Vec::new()),
            "END" => {
                if let Some(call) = current.take() {
                    calls.push(call);
                }
            }
            arg => {
                if let Some(call) = current.as_mut() {
                    call.push(arg.to_string());
                }
            }
        }
    }
    calls
}

pub struct TestEnv {
    pub temp: TempDir,
    pub xdg_config_home: PathBuf,
    pub xdg_data_home: PathBuf,
    pub xdg_runtime_dir: PathBuf,
    pub xdg_state_home: PathBuf,
    pub xdg_cache_home: PathBuf,
    pub home: PathBuf,
    pub fake_pkexec: FakeTool,
    pub fake_firewall_helper: FakeTool,
}

impl TestEnv {
    pub fn new() -> Self {
        let temp = TempDir::new();
        let xdg_config_home = temp.path().join("xdg-config");
        let home = temp.path().join("home");
        let xdg_data_home = home.join(".local/share");
        let xdg_runtime_dir = temp.path().join("xdg-runtime");
        let xdg_state_home = temp.path().join("xdg-state");
        let xdg_cache_home = temp.path().join("xdg-cache");
        for dir in [
            &xdg_config_home,
            &xdg_data_home,
            &xdg_runtime_dir,
            &xdg_state_home,
            &xdg_cache_home,
            &home,
        ] {
            fs::create_dir_all(dir).expect("create test env dir");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&xdg_runtime_dir, fs::Permissions::from_mode(0o700))
                .expect("private runtime dir");
        }
        let fake_pkexec = FakeTool::new(temp.path(), "pkexec");
        let fake_firewall_helper = FakeTool::new(temp.path(), "oc-firewall");
        Self {
            temp,
            xdg_config_home,
            xdg_data_home,
            xdg_runtime_dir,
            xdg_state_home,
            xdg_cache_home,
            home,
            fake_pkexec,
            fake_firewall_helper,
        }
    }

    pub fn runtime_dir(&self) -> PathBuf {
        self.xdg_runtime_dir.join("open-console")
    }

    pub fn admin_socket(&self) -> PathBuf {
        self.runtime_dir().join("ocd.sock")
    }

    pub fn slot_dir(&self, console: u32) -> PathBuf {
        self.runtime_dir()
            .join("consoles")
            .join(console.to_string())
    }

    pub fn slot_socket(&self, console: u32) -> PathBuf {
        self.slot_dir(console).join("ocd.sock")
    }

    fn env_paths(&self) -> [(&'static str, &Path); 6] {
        [
            ("HOME", &self.home),
            ("XDG_CONFIG_HOME", &self.xdg_config_home),
            ("XDG_DATA_HOME", &self.xdg_data_home),
            ("XDG_RUNTIME_DIR", &self.xdg_runtime_dir),
            ("XDG_STATE_HOME", &self.xdg_state_home),
            ("XDG_CACHE_HOME", &self.xdg_cache_home),
        ]
    }

    pub fn dead_bus_address(&self) -> String {
        format!(
            "unix:path={}",
            self.temp.path().join("no-system-bus").display()
        )
    }

    fn inherited_path() -> OsString {
        std::env::var_os("PATH")
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| OsString::from("/usr/local/bin:/usr/bin:/bin"))
    }

    /// Prepare a command with a cleared environment and only the explicit
    /// allow list plus this test's private temp directories.
    pub fn apply_env(&self, cmd: &mut Command) {
        cmd.env_clear();
        cmd.env("PATH", Self::inherited_path());
        cmd.env("USER", "tester");
        let dead_bus = self.dead_bus_address();
        cmd.env("DBUS_SYSTEM_BUS_ADDRESS", &dead_bus);
        cmd.env("DBUS_SESSION_BUS_ADDRESS", &dead_bus);
        for (key, value) in self.env_paths() {
            cmd.env(key, value);
        }
        // Guarantee tests never run the real pkexec or installed helper.
        cmd.env("OCD_PKEXEC", &self.fake_pkexec.script);
        cmd.env("OCD_FIREWALL_HELPER", &self.fake_firewall_helper.script);
    }

    /// Shared constructor for every command that runs an `ocd` binary (debug
    /// or release). Callers may add test-specific overrides afterwards.
    pub fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut cmd = Command::new(program);
        self.apply_env(&mut cmd);
        cmd
    }

    /// Path of the `ocd` binary under test, for tests that must run it
    /// through a shell while keeping the shared isolated environment.
    pub fn ocd_binary() -> &'static str {
        env!("CARGO_BIN_EXE_ocd")
    }

    pub fn ocd_command(&self, args: &[&str]) -> Command {
        let mut cmd = self.command(Self::ocd_binary());
        cmd.args(args);
        cmd
    }

    /// Set the same isolated environment on this test process for an
    /// in-process call that reads the environment, restoring it afterwards.
    pub fn with_process_env<T>(&self, f: impl FnOnce() -> T) -> T {
        static PROCESS_ENV_LOCK: Mutex<()> = Mutex::new(());
        struct Restore {
            saved: Vec<(&'static str, Option<OsString>)>,
            saved_ocd: Vec<(OsString, OsString)>,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                for (key, value) in &self.saved {
                    match value {
                        Some(value) => std::env::set_var(key, value),
                        None => std::env::remove_var(key),
                    }
                }
                let current_ocd: Vec<OsString> = std::env::vars_os()
                    .filter_map(|(key, _)| key.to_string_lossy().starts_with("OCD_").then_some(key))
                    .collect();
                for key in current_ocd {
                    std::env::remove_var(key);
                }
                for (key, value) in &self.saved_ocd {
                    std::env::set_var(key, value);
                }
            }
        }
        let _lock = PROCESS_ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let saved = self
            .env_paths()
            .into_iter()
            .map(|(key, _)| key)
            .chain(std::iter::once("USER"))
            .map(|key| (key, std::env::var_os(key)))
            .collect();
        let saved_ocd: Vec<(OsString, OsString)> = std::env::vars_os()
            .filter(|(key, _)| key.to_string_lossy().starts_with("OCD_"))
            .collect();
        for entry in &saved_ocd {
            std::env::remove_var(&entry.0);
        }
        for (key, value) in self.env_paths() {
            std::env::set_var(key, value);
        }
        std::env::set_var("USER", "tester");
        std::env::set_var("OCD_PKEXEC", &self.fake_pkexec.script);
        std::env::set_var("OCD_FIREWALL_HELPER", &self.fake_firewall_helper.script);
        let _restore = Restore { saved, saved_ocd };
        f()
    }

    pub fn config_dir(&self) -> PathBuf {
        self.xdg_config_home.join("open-console")
    }

    pub fn config_path(&self) -> PathBuf {
        self.config_dir().join("config.toml")
    }

    pub fn profile_home(&self, name: &str) -> PathBuf {
        let path = self.temp.path().join("profiles").join(name);
        fs::create_dir_all(&path).expect("create profile home");
        path
    }

    pub fn ocd(&self, args: &[&str]) -> Output {
        self.ocd_with_xdg(args, Some(&self.xdg_config_home))
    }

    pub fn ocd_without_xdg(&self, args: &[&str]) -> Output {
        self.ocd_with_xdg(args, None)
    }

    pub fn ocd_with_env(&self, args: &[&str], extra: &[(&str, &str)]) -> Output {
        let mut cmd = self.ocd_command(args);
        #[cfg(target_os = "linux")]
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        for (key, value) in extra {
            cmd.env(key, value);
        }
        cmd.output().expect("run ocd")
    }
    /// Run `ocd` in a fresh user+network namespace so host listeners on
    /// console ports (for example a real console on 28984/28989) cannot make
    /// CLI port probing depend on what else is running on the machine.
    pub fn ocd_netns(&self, args: &[&str]) -> Output {
        self.ocd_netns_with_env(args, &[])
    }

    pub fn ocd_netns_with_env(&self, args: &[&str], extra: &[(&str, &str)]) -> Output {
        let mut cmd = self.command("unshare");
        cmd.args([
            "--user",
            "--map-root-user",
            "--net",
            "--",
            env!("CARGO_BIN_EXE_ocd"),
        ]);
        cmd.args(args);
        #[cfg(target_os = "linux")]
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        for (key, value) in extra {
            cmd.env(key, value);
        }
        cmd.output().expect("run ocd in isolated network namespace")
    }

    fn ocd_with_xdg(&self, args: &[&str], xdg: Option<&Path>) -> Output {
        let mut cmd = self.ocd_command(args);
        #[cfg(target_os = "linux")]
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        match xdg {
            Some(path) => cmd.env("XDG_CONFIG_HOME", path),
            None => cmd.env_remove("XDG_CONFIG_HOME"),
        };
        cmd.output().expect("run ocd")
    }
}

const EXTERNAL_VALIDATORS: &[&str] = &["systemd-analyze", "desktop-file-validate"];

/// Build a command for an external validator binary from a fixed allow list
/// with a clean environment (only the inherited PATH). Callers add any
/// test-specific variables afterwards.
pub fn validator_command(program: &str) -> Command {
    assert!(
        EXTERNAL_VALIDATORS.contains(&program),
        "external validator '{program}' is not in the allowed list"
    );
    let mut cmd = Command::new(program);
    cmd.env_clear();
    cmd.env("PATH", TestEnv::inherited_path());
    cmd
}

pub fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A fake `podman` executable in a temp directory. It records every
/// invocation (one argument per line between BEGIN/END) and is driven by
/// files under `control/`. It never touches the real podman or host state.
pub struct FakePodman {
    pub control: PathBuf,
    pub log: PathBuf,
    pub script: PathBuf,
}

impl FakePodman {
    pub fn new(root: &Path) -> Self {
        let dir = root.join("fake-podman");
        let control = dir.join("control");
        fs::create_dir_all(control.join("containers")).expect("create fake podman control");
        let log = dir.join("argv.log");
        let script = dir.join("podman");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("fake-podman.sh");
        std::os::unix::fs::symlink(&fixture, &script).expect("symlink fake podman fixture");
        Self {
            control,
            log,
            script,
        }
    }

    pub fn set(&self, name: &str, value: &str) {
        fs::write(self.control.join(name), value).expect("set fake control");
    }

    pub fn clear(&self, name: &str) {
        let _ = fs::remove_file(self.control.join(name));
    }

    pub fn clear_log(&self) {
        let _ = fs::remove_file(&self.log);
    }

    pub fn create_container(&self, name: &str, id: &str, labels: &[(&str, &str)]) {
        let dir = self.control.join("containers").join(name);
        let labels_dir = dir.join("labels");
        fs::create_dir_all(&labels_dir).expect("create fake container");
        fs::write(dir.join("running"), "1\n").expect("mark fake container");
        fs::write(dir.join("id"), id).expect("write fake container id");
        for (key, value) in labels {
            fs::write(labels_dir.join(key), value).expect("write fake label");
        }
    }

    pub fn create_stopped_container(&self, name: &str, id: &str, labels: &[(&str, &str)]) {
        let dir = self.control.join("containers").join(name);
        let labels_dir = dir.join("labels");
        fs::create_dir_all(&labels_dir).expect("create fake stopped container");
        fs::write(dir.join("id"), id).expect("write fake stopped container id");
        for (key, value) in labels {
            fs::write(labels_dir.join(key), value).expect("write fake label");
        }
    }

    /// Set the container lifecycle reported by `container inspect` using the
    /// real Podman `State.Status` values (`running`, `stopping`, `exited`,
    /// `paused`, etc.).
    pub fn set_container_status(&self, name: &str, status: &str) {
        let dir = self.control.join("containers").join(name);
        fs::create_dir_all(&dir).expect("create fake container for status");
        fs::write(dir.join("status"), format!("{status}\n")).expect("write fake status");
        if status == "running" {
            fs::write(dir.join("running"), "1\n").expect("mark fake running");
        } else {
            let _ = fs::remove_file(dir.join("running"));
        }
    }

    pub fn add_container(&self, name: &str) {
        let console = name
            .strip_prefix("open-console-")
            .and_then(|suffix| suffix.parse::<u32>().ok())
            .unwrap_or(1);
        let console_value = console.to_string();
        let version = env!("CARGO_PKG_VERSION");
        let id = format!("id-{name}");
        self.create_container(
            name,
            &id,
            &[
                ("open-console.console", &console_value),
                ("open-console.version", version),
                ("open-console.profiles", "a,b"),
                ("open-console.instance", "inst-test"),
                ("open-console.contract", ocd::CONTAINER_CONTRACT_VERSION),
            ],
        );
    }

    pub fn remove_container(&self, name: &str) {
        let dir = self.control.join("containers").join(name);
        let _ = fs::remove_dir_all(&dir);
    }

    pub fn status_file(&self, name: &str, json: &str) {
        self.set(&format!("status-{name}.json"), json);
    }

    pub fn invocations(&self) -> Vec<Vec<String>> {
        read_invocations(&self.log)
    }
}

/// Reserves a unique loopback port for a fake Sunshine server in this test
/// process and never hands it out again.
pub fn reserve_fake_port() -> u16 {
    static RESERVED: std::sync::OnceLock<Mutex<BTreeSet<u16>>> = std::sync::OnceLock::new();
    let reserved = RESERVED.get_or_init(|| Mutex::new(BTreeSet::new()));
    loop {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind test port");
        let port = listener.local_addr().expect("test port address").port();
        drop(listener);
        if !(21..65514).contains(&port) {
            continue;
        }
        let mut used = reserved
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if used.insert(port) {
            return port;
        }
    }
}

/// Generates a self-signed certificate and key for fake Sunshine or client
/// certificates, using the test's isolated environment.
pub fn generate_test_cert(
    world: &TestEnv,
    dir: &Path,
    name: &str,
    common_name: &str,
) -> (PathBuf, PathBuf) {
    let cert = dir.join(format!("{name}-cert"));
    let secret = dir.join(format!("{name}-secret"));
    let out = world
        .command("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            secret.to_str().expect("key path"),
            "-out",
            cert.to_str().expect("cert path"),
            "-days",
            "1",
            "-subj",
            &format!("/CN={common_name}"),
        ])
        .output()
        .expect("run openssl for generated test certificates");
    assert!(
        out.status.success(),
        "openssl failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    (cert, secret)
}

/// A fake Sunshine HTTPS server driven by files under `control/`. Never
/// touches a real Sunshine, console or host.
pub struct FakeSunshine {
    pub control: PathBuf,
    pub port: u16,
    child: Option<Child>,
}

impl FakeSunshine {
    pub fn start(
        world: &TestEnv,
        control: &Path,
        state: &Path,
        password: &Path,
        cert: &Path,
        secret: &Path,
        port: u16,
    ) -> Self {
        fs::create_dir_all(control).expect("create fake sunshine control");
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("fake-sunshine.py");
        let stderr_file = fs::File::create(control.join("sunshine-stderr.log"))
            .expect("create fake sunshine stderr log");
        let child = world
            .command("/usr/bin/python3")
            .arg(script)
            .arg("--control")
            .arg(control)
            .arg("--state")
            .arg(state)
            .arg("--password")
            .arg(password)
            .arg("--cert")
            .arg(cert)
            .arg("--secret")
            .arg(secret)
            .arg("--port")
            .arg(port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_file))
            .spawn()
            .expect("spawn fake sunshine");
        Self {
            control: control.to_path_buf(),
            port,
            child: Some(child),
        }
    }

    pub fn set_pending(&self, entries: serde_json::Value) {
        fs::write(self.control.join("pending.json"), entries.to_string())
            .expect("write fake sunshine pending requests");
    }
}

impl Drop for FakeSunshine {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Writes a minimal fully-installed Steam app manifest for tests.
pub fn write_manifest(library: &Path, appid: u32, name: &str) {
    fs::write(
        library.join(format!("appmanifest_{appid}.acf")),
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\"{appid}\"\n\t\"name\"\t\"{name}\"\n\t\"installdir\"\t\"App{appid}\"\n\t\"buildid\"\t\"1\"\n\t\"SizeOnDisk\"\t\"1\"\n\t\"StateFlags\"\t\"4\"\n}}\n"
        ),
    )
    .expect("write fake app manifest");
}

/// Installs a fake Proton tool (manifest + executable marker) under `dir`.
pub fn install_proton(dir: &Path, name: &str) {
    let dir = dir.join(name);
    fs::create_dir_all(&dir).expect("create fake proton dir");
    fs::write(dir.join("toolmanifest.vdf"), "").expect("write fake proton manifest");
    let proton = dir.join("proton");
    fs::write(&proton, "#!/bin/sh\nexit 0\n").expect("write fake proton script");
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&proton, fs::Permissions::from_mode(0o755)).expect("chmod fake proton");
}

/// Creates a local game folder with a fake executable and returns its canonical path.
pub fn make_game_dir(root: &Path, folder: &str, exe: &str) -> PathBuf {
    let dir = root.join(folder);
    fs::create_dir_all(&dir).expect("create fake game dir");
    fs::write(dir.join(exe), b"fake windows executable\n").expect("write fake game exe");
    fs::canonicalize(&dir).expect("canonical fake game dir")
}

// --- Desktop contract test helpers (desktop_contract.rs) ---

pub fn operation_name(op: &AdminOperation) -> &'static str {
    match op {
        AdminOperation::Status => "status",
        AdminOperation::Profiles => "profiles",
        AdminOperation::ProfileSaves { .. } => "profile_saves",
        AdminOperation::ImportSaves { .. } => "import_saves",
        AdminOperation::Consoles => "consoles",
        AdminOperation::StartConsole { .. } => "start_console",
        AdminOperation::StopConsole { .. } => "stop_console",
        AdminOperation::RecheckConsole { .. } => "recheck_console",
        AdminOperation::PickProfile { .. } => "pick_profile",
        AdminOperation::ReleaseProfile { .. } => "release_profile",
        AdminOperation::LaunchGame { .. } => "launch_game",
        AdminOperation::CloseGame { .. } => "close_game",
        AdminOperation::PairingRequests { .. } => "pairing_requests",
        AdminOperation::PairingPin { .. } => "pairing_pin",
        AdminOperation::Devices { .. } => "devices",
        AdminOperation::UnpairDevice { .. } => "unpair_device",
        AdminOperation::UnpairAll { .. } => "unpair_all",
        AdminOperation::Games => "games",
        AdminOperation::RescanGames => "rescan_games",
        AdminOperation::GameDetail { .. } => "game_detail",
        AdminOperation::ReloadConfig => "reload_config",
        AdminOperation::AddProfile { .. } => "add_profile",
        AdminOperation::AddConsole { .. } => "add_console",
        AdminOperation::RemoveConsole { .. } => "remove_console",
        AdminOperation::AddGame { .. } => "add_game",
        AdminOperation::ConfirmGame { .. } => "confirm_game",
        AdminOperation::RemoveGame { .. } => "remove_game",
        AdminOperation::TestGame { .. } => "test_game",
        AdminOperation::TestGameResult { .. } => "test_game_result",
    }
}

pub fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value
        .get(key)
        .unwrap_or_else(|| panic!("missing '{key}' in {value}"))
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    field(value, key)
        .as_str()
        .unwrap_or_else(|| panic!("'{key}' must be a string in {value}"))
}

pub fn flag(value: &Value, key: &str) -> bool {
    field(value, key)
        .as_bool()
        .unwrap_or_else(|| panic!("'{key}' must be a boolean in {value}"))
}

pub fn num(value: &Value, key: &str) -> u64 {
    field(value, key)
        .as_u64()
        .unwrap_or_else(|| panic!("'{key}' must be a number in {value}"))
}

pub fn list<'a>(value: &'a Value, key: &str) -> &'a Vec<Value> {
    field(value, key)
        .as_array()
        .unwrap_or_else(|| panic!("'{key}' must be an array in {value}"))
}

pub fn nullable_text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    match field(value, key) {
        Value::Null => None,
        Value::String(text) => Some(text),
        other => panic!("'{key}' must be a string or null, got {other}"),
    }
}

/// Checks presence and JSON type of the fields the page reads: `key:kind`
/// with `s` string, `b` bool, `n` number, `a` array, `o` object and `?s`/`?b`
/// nullable string/bool.
pub fn shape(value: &Value, spec: &str) {
    for item in spec.split_whitespace() {
        let (key, kind) = item.split_once(':').expect("key:kind");
        let actual = value
            .get(key)
            .unwrap_or_else(|| panic!("missing '{key}' in {value}"));
        let ok = match kind {
            "s" => actual.is_string(),
            "b" => actual.is_boolean(),
            "n" => actual.is_u64() || actual.is_i64(),
            "a" => actual.is_array(),
            "o" => actual.is_object(),
            "?s" => actual.is_null() || actual.is_string(),
            "?b" => actual.is_null() || actual.is_boolean(),
            other => panic!("unknown kind '{other}'"),
        };
        assert!(ok, "field '{key}' must be {kind} in {value}");
    }
}

fn set_env(cmd: &mut std::process::Command, key: &str, value: impl AsRef<std::ffi::OsStr>) {
    std::process::Command::env(cmd, key, value);
}

pub struct ContractDaemon {
    pub sunshine: FakeSunshine,
    pub world: TestEnv,
    pub fake: FakePodman,
    child: Option<Child>,
    pub port: u16,
    pub client_cert: PathBuf,
    pub manual_dir: PathBuf,
    pub pending_dir: PathBuf,
    pub edit_dir: PathBuf,
    pub feed_dir: PathBuf,
}

impl ContractDaemon {
    pub fn new() -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let world = TestEnv::new();
        let fake = FakePodman::new(world.temp.path());
        let temp = world.temp.path();
        fs::create_dir_all(temp.join("hostdev/input")).unwrap();
        fs::write(temp.join("uhid"), "").unwrap();
        fs::write(
            temp.join("passwd"),
            "tester:x:1000:1000:Test:/tmp:/bin/sh\n",
        )
        .unwrap();
        let groups: String = (1..=8)
            .map(|index| format!("oc-console-{index}:x:{}:\n", 104010 + index))
            .collect();
        fs::write(temp.join("group"), groups).unwrap();
        fs::write(temp.join("subgid"), "tester:100000:65536\n").unwrap();

        let library = world.home.join(".local/share/Steam/steamapps");
        fs::create_dir_all(library.join("common")).unwrap();
        for name in ["Proton - Experimental", "Proton 11.0"] {
            install_proton(&library.join("common"), name);
        }
        install_proton(
            &world.home.join(".local/share/Steam/compatibilitytools.d"),
            "GE-Proton11-14",
        );
        write_manifest(&library, 100, "Fake Game");
        let save =
            library.join("compatdata/100/pfx/drive_c/users/steamuser/Saved Games/Fake/save.dat");
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, b"pc save bytes\n").unwrap();

        let games = world.home.join("Juegos");
        let manual_dir = make_game_dir(&games, "Manual Game", "game.exe");
        let pending_dir = make_game_dir(&games, "Pending Game", "game.exe");
        let edit_dir = make_game_dir(&games, "Edit Game", "game.exe");
        let feed_dir = make_game_dir(&games, "Feed Game", "game.exe");

        let certs_dir = temp.join("certs");
        fs::create_dir_all(&certs_dir).unwrap();
        let (server_cert, server_secret) =
            generate_test_cert(&world, &certs_dir, "sunshine", "127.0.0.1");
        let (client_cert, _) = generate_test_cert(&world, &certs_dir, "client", "phone");
        let session = world.xdg_data_home.join("open-console/consoles/1/session");
        let sunshine_config = session.join(".config/sunshine");
        let credentials = sunshine_config.join("credentials");
        fs::create_dir_all(&credentials).unwrap();
        let password_path = session.join("sunshine-web-password");
        fs::write(&password_path, "contract-test-password").unwrap();
        fs::set_permissions(&password_path, fs::Permissions::from_mode(0o600)).unwrap();
        let state_path = sunshine_config.join("sunshine_state.json");
        fs::write(
            &state_path,
            json!({"root":{"uniqueid":"contract-state","named_devices":[]}}).to_string(),
        )
        .unwrap();
        let ca = credentials.join(format!("ca{}.pem", "cert"));
        fs::copy(&server_cert, &ca).unwrap();
        fs::set_permissions(&ca, fs::Permissions::from_mode(0o600)).unwrap();

        let control = temp.join("sunshine-control");
        fs::create_dir_all(&control).unwrap();
        let port = reserve_fake_port();
        let sunshine = FakeSunshine::start(
            &world,
            &control,
            &state_path,
            &password_path,
            &server_cert,
            &server_secret,
            port,
        );
        let home_a = world.profile_home("a");
        let home_b = world.profile_home("b");
        fs::create_dir_all(world.config_dir()).unwrap();
        fs::write(
            world.config_path(),
            format!(
                "[[profiles]]\nid = \"a\"\nname = \"Profile A\"\nhome = \"{}\"\n\
                 [[profiles]]\nid = \"b\"\nname = \"Profile B\"\nhome = \"{}\"\n\
                 [[consoles]]\nindex = 1\nname = \"TV comedor\"\nport = {}\n\
                 [library]\nsteamapps = \"{}\"\n",
                home_a.display(),
                home_b.display(),
                port - 1,
                library.display()
            ),
        )
        .unwrap();
        Self {
            sunshine,
            world,
            fake,
            child: None,
            port,
            client_cert,
            manual_dir,
            pending_dir,
            edit_dir,
            feed_dir,
        }
    }

    pub fn spawn(&mut self) {
        let temp = self.world.temp.path();
        let mut cmd = self.world.ocd_command(&["serve"]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (key, value) in [
            ("OCD_PODMAN", self.fake.script.clone()),
            ("OCD_HOST_DEV", temp.join("hostdev")),
            ("OCD_UHID", temp.join("uhid")),
            ("OCD_GPU_DEVICE", PathBuf::from("")),
            ("OCD_GROUP_FILE", temp.join("group")),
            ("OCD_SUBGID_FILE", temp.join("subgid")),
            ("OCD_PASSWD_FILE", temp.join("passwd")),
            ("OCD_USER", PathBuf::from("tester")),
            ("OCD_LIB32_BINDS", PathBuf::from("")),
            ("OCD_INSTANCE_ID", PathBuf::from("inst-test")),
            ("OCD_PORT_PROBE", PathBuf::from("free")),
            ("OCD_RECHECK_INTERVAL_MS", PathBuf::from("600000")),
            ("OCD_REBUILD_BACKOFF_MS", PathBuf::from("20")),
            ("OCD_EVENTS_BACKOFF_MS", PathBuf::from("20")),
            ("OCD_GAMES_CACHE_TTL_MS", PathBuf::from("10")),
            ("OCD_GAMES_CACHE_MAX_AGE_MS", PathBuf::from("20")),
            ("OCD_PAIRING_CONFIRM_TIMEOUT_MS", PathBuf::from("1000")),
            ("OCD_PAIRING_TIMEOUT_MS", PathBuf::from("1000")),
            ("OCD_PAIRING_REQUEST_TIMEOUT_MS", PathBuf::from("1000")),
            ("OCD_PAIRING_OPERATION_TIMEOUT_MS", PathBuf::from("3000")),
        ] {
            set_env(&mut cmd, key, value);
        }
        #[cfg(target_os = "linux")]
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0
                    || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        self.child = Some(cmd.spawn().expect("spawn ocd serve"));
    }

    pub fn kill_daemon(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id() as i32;
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
                libc::kill(pid, libc::SIGKILL);
            }
            let _ = child.wait();
        }
    }

    pub fn client(&self) -> AdminClient {
        AdminClient::with_timeouts(
            self.world.admin_socket(),
            ClientTimeouts {
                request_ms: 5_000,
                long_ms: 5_000,
                ws_connect_ms: 500,
                ws_keepalive_ms: 5_000,
                ws_pong_ms: 500,
                backoff_base_ms: 20,
                backoff_max_ms: 40,
            },
        )
    }
}

impl Drop for ContractDaemon {
    fn drop(&mut self) {
        self.kill_daemon();
    }
}

pub async fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

pub async fn wait_ready(client: &AdminClient) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !matches!(client.fetch_status().await, Ok(status) if status.ready) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("daemon becomes ready");
}

pub struct Harness {
    client: AdminClient,
    pub seen: BTreeSet<&'static str>,
}

impl Harness {
    pub fn new(client: AdminClient) -> Self {
        Self {
            client,
            seen: BTreeSet::new(),
        }
    }

    pub async fn request(&mut self, value: Value) -> Result<Value, AdminError> {
        let operation = parse_operation(&value)
            .unwrap_or_else(|err| panic!("page JSON must parse {value}: {err}"));
        self.seen.insert(operation_name(&operation));
        self.client.execute(operation).await
    }

    pub async fn ok(&mut self, value: Value) -> Value {
        match self.request(value.clone()).await {
            Ok(answer) => answer,
            Err(err) => panic!("{value} failed: {err} ({err:?})"),
        }
    }

    pub async fn refusal(&mut self, value: Value, status: u16, code: &str, message_has: &str) {
        let err = match self.request(value.clone()).await {
            Ok(answer) => panic!("{value} must be refused, got {answer}"),
            Err(err) => err,
        };
        match &err {
            AdminError::Api {
                status: actual,
                code: actual_code,
                message,
            } => {
                assert_eq!(*actual, status, "{value}: {err:?}");
                assert_eq!(actual_code, code, "{value}: {err:?}");
                assert!(
                    message.contains(message_has),
                    "{value}: {message:?} lacks {message_has:?}"
                );
            }
            other => panic!("{value} must be a daemon API refusal, got {other:?}"),
        }
        assert_eq!(err.status(), Some(status));
        assert_eq!(err.code(), code);
        assert!(err.message().contains(message_has));
    }

    pub async fn refusals(&mut self, cases: &[(Value, u16, &str, &str)]) {
        for (value, status, code, message_has) in cases {
            self.refusal(value.clone(), *status, code, message_has)
                .await;
        }
    }
}

pub async fn wait_feed(
    rx: &mut mpsc::UnboundedReceiver<FeedEvent>,
    label: &str,
    mut matches: impl FnMut(&FeedEvent) -> bool,
) -> FeedEvent {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = rx.recv().await.expect("feed closed");
            if matches(&event) {
                break event;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for feed {label}"))
}

pub async fn expect_snapshot(rx: &mut mpsc::UnboundedReceiver<FeedEvent>, label: &str) -> Value {
    match wait_feed(rx, label, |event| {
        matches!(
            event,
            FeedEvent::Event(AdminEvent::Snapshot { ready: true, .. })
        )
    })
    .await
    {
        FeedEvent::Event(AdminEvent::Snapshot { snapshot, .. }) => snapshot,
        _ => unreachable!(),
    }
}

pub fn find_game<'a>(games: &'a [Value], source: &str, id: &str) -> &'a Value {
    games
        .iter()
        .find(|game| text(game, "source") == source && text(game, "id") == id)
        .unwrap_or_else(|| panic!("game {source}:{id} not listed in {games:?}"))
}

pub fn console_at(consoles: &[Value], index: u64) -> &Value {
    consoles
        .iter()
        .find(|entry| num(entry, "index") == index)
        .unwrap_or_else(|| panic!("console {index} not listed in {consoles:?}"))
}

/// A private D-Bus daemon in a temp directory. Never touches the real system
/// bus or the host's Avahi.
pub struct PrivateBus {
    temp: TempDir,
    pub address: String,
    pid: i32,
}

impl PrivateBus {
    pub fn start() -> Self {
        let temp = TempDir::new();
        let socket = temp.path().join("bus");
        let address = format!("unix:path={}", socket.display());
        let output = Command::new("dbus-daemon")
            .args([
                "--session",
                &format!("--address={address}"),
                "--fork",
                "--nopidfile",
                "--print-address=1",
                "--print-pid=1",
            ])
            .output()
            .expect("spawn private dbus-daemon");
        assert!(
            output.status.success(),
            "dbus-daemon failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut pid = None;
        let mut printed_address = None;
        for line in stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
        {
            if line.starts_with("unix:") {
                printed_address = Some(line.to_string());
            } else if let Ok(value) = line.parse::<i32>() {
                pid = Some(value);
            }
        }
        let pid = pid.unwrap_or_else(|| panic!("dbus-daemon did not print a pid: {stdout:?}"));
        let address = printed_address.unwrap_or(address);
        Self { temp, address, pid }
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        unsafe {
            libc::kill(self.pid, libc::SIGTERM);
        }
        for _ in 0..100 {
            if !Path::new(&format!("/proc/{}", self.pid)).exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        unsafe {
            libc::kill(self.pid, libc::SIGKILL);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeServiceCall {
    pub interface: i32,
    pub protocol: i32,
    pub flags: u32,
    pub name: String,
    pub kind: String,
    pub domain: String,
    pub host: String,
    pub port: u16,
    pub txt: Vec<Vec<u8>>,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.Avahi")]
enum FakeAvahiError {
    CollisionError(String),
    TooManyObjectsError(String),
    Failed(String),
}

#[derive(Default)]
struct FakeGroupData {
    owner: Option<String>,
    active: bool,
    services: Vec<FakeServiceCall>,
    committed: Vec<FakeServiceCall>,
    state: i32,
}

#[derive(Default)]
struct FakeAvahiState {
    groups: std::collections::BTreeMap<String, FakeGroupData>,
    groups_created: usize,
    entry_group_calls: usize,
    add_service_calls: usize,
    commit_calls: usize,
    reset_calls: usize,
    free_calls: usize,
    alternative_calls: Vec<String>,
    force_collision_once: bool,
    object_limit: Option<usize>,
    hang: bool,
}

impl FakeAvahiState {
    fn remove_groups_owned_by(&mut self, owner: &str) {
        for group in self.groups.values_mut() {
            if group.active && group.owner.as_deref() == Some(owner) {
                group.owner = None;
                group.active = false;
                group.services.clear();
                group.committed.clear();
                group.state = 0;
            }
        }
    }

    fn established_services(&self) -> Vec<FakeServiceCall> {
        let mut calls = Vec::new();
        for group in self.groups.values() {
            if group.active && group.state == 2 {
                calls.extend(group.committed.iter().cloned());
            }
        }
        calls
    }

    fn all_added_services(&self) -> Vec<FakeServiceCall> {
        let mut calls = Vec::new();
        for group in self.groups.values() {
            if group.active {
                calls.extend(group.services.iter().cloned());
            }
        }
        calls
    }

    fn active_client_objects(&self, owner: &str) -> usize {
        self.groups
            .values()
            .filter(|group| group.active && group.owner.as_deref() == Some(owner))
            .map(|group| 1 + group.services.len())
            .sum()
    }

    fn object_limit(&self) -> usize {
        self.object_limit.unwrap_or(64)
    }
}

async fn wait_while_hanging(state: &Arc<Mutex<FakeAvahiState>>) {
    loop {
        let hanging = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .hang;
        if !hanging {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

#[derive(Clone)]
struct FakeAvahiServer {
    state: Arc<Mutex<FakeAvahiState>>,
}

#[zbus::interface(name = "org.freedesktop.Avahi.Server")]
impl FakeAvahiServer {
    async fn entry_group_new(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> Result<zbus::zvariant::OwnedObjectPath, FakeAvahiError> {
        wait_while_hanging(&self.state).await;
        let owner = header.sender().map(|sender| sender.to_string());
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.entry_group_calls += 1;
        if let Some(owner) = owner.as_deref() {
            if state.active_client_objects(owner) + 1 > state.object_limit() {
                return Err(FakeAvahiError::TooManyObjectsError(
                    "entry group limit exceeded".to_string(),
                ));
            }
        }
        let mut chosen = None;
        for index in 1..=64 {
            let path = format!("/EntryGroup/{index}");
            if !state.groups.get(&path).is_some_and(|group| group.active) {
                chosen = Some(path);
                break;
            }
        }
        let Some(path) = chosen else {
            return Err(FakeAvahiError::TooManyObjectsError(
                "fake Avahi entry group pool exhausted".to_string(),
            ));
        };
        state.groups_created += 1;
        state.groups.insert(
            path.clone(),
            FakeGroupData {
                owner,
                active: true,
                ..FakeGroupData::default()
            },
        );
        zbus::zvariant::OwnedObjectPath::try_from(path)
            .map_err(|err| FakeAvahiError::Failed(err.to_string()))
    }

    async fn get_state(&self) -> i32 {
        wait_while_hanging(&self.state).await;
        2
    }

    async fn get_version_string(&self) -> String {
        wait_while_hanging(&self.state).await;
        "fake-avahi".to_string()
    }

    async fn get_alternative_service_name(&self, name: String) -> String {
        wait_while_hanging(&self.state).await;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.alternative_calls.push(name.clone());
        if let Some((prefix, suffix)) = name.rsplit_once(" #") {
            if let Ok(number) = suffix.parse::<u32>() {
                return format!("{prefix} #{}", number + 1);
            }
        }
        format!("{name} #2")
    }
}

#[derive(Clone)]
struct FakeEntryGroup {
    state: Arc<Mutex<FakeAvahiState>>,
    path: String,
}

impl FakeEntryGroup {
    async fn emit_state(
        &self,
        conn: &zbus::Connection,
        state: i32,
        error: &str,
    ) -> Result<(), FakeAvahiError> {
        conn.emit_signal(
            None::<&str>,
            self.path.as_str(),
            "org.freedesktop.Avahi.EntryGroup",
            "StateChanged",
            &(state, error),
        )
        .await
        .map_err(|err| FakeAvahiError::Failed(err.to_string()))
    }
}

#[zbus::interface(name = "org.freedesktop.Avahi.EntryGroup")]
impl FakeEntryGroup {
    async fn add_service(
        &self,
        interface: i32,
        protocol: i32,
        flags: u32,
        name: String,
        kind: String,
        domain: String,
        host: String,
        port: u16,
        txt: Vec<Vec<u8>>,
    ) -> Result<(), FakeAvahiError> {
        wait_while_hanging(&self.state).await;
        if name.is_empty() || name.len() > 63 {
            return Err(FakeAvahiError::Failed(format!(
                "invalid service name length: {}",
                name.len()
            )));
        }
        if kind != "_nvstream._tcp" {
            return Err(FakeAvahiError::Failed(format!(
                "unexpected service type: {kind}"
            )));
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.add_service_calls += 1;
        let active_group = state.groups.get(&self.path).filter(|group| group.active);
        let Some(group) = active_group else {
            return Err(FakeAvahiError::Failed("entry group was freed".to_string()));
        };
        let owner = group.owner.clone().unwrap_or_default();
        if state.active_client_objects(&owner) + 1 > state.object_limit() {
            return Err(FakeAvahiError::TooManyObjectsError(
                "object limit exceeded".to_string(),
            ));
        }
        let conflict = state.groups.iter().any(|(path, group)| {
            path != &self.path
                && group.active
                && (group.state == 1 || group.state == 2)
                && group
                    .committed
                    .iter()
                    .any(|existing| existing.name == name && existing.kind == kind)
        });
        if conflict {
            return Err(FakeAvahiError::CollisionError(format!(
                "name \"{name}\" is already held"
            )));
        }
        let group = state
            .groups
            .get_mut(&self.path)
            .expect("active group exists");
        group.services.push(FakeServiceCall {
            interface,
            protocol,
            flags,
            name,
            kind,
            domain,
            host,
            port,
            txt,
        });
        Ok(())
    }

    async fn commit(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<(), FakeAvahiError> {
        wait_while_hanging(&self.state).await;
        let emissions: Vec<(i32, &'static str)> = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.commit_calls += 1;
            let forced_collision = state.force_collision_once;
            if forced_collision {
                state.force_collision_once = false;
            }
            let services = match state.groups.get(&self.path) {
                Some(group) if group.active => group.services.clone(),
                _ => return Err(FakeAvahiError::Failed("entry group was freed".to_string())),
            };
            if services.is_empty() {
                return Err(FakeAvahiError::Failed(
                    "cannot commit an empty entry group".to_string(),
                ));
            }
            let conflict = forced_collision
                || state.groups.iter().any(|(path, group)| {
                    path != &self.path
                        && group.active
                        && (group.state == 1 || group.state == 2)
                        && group.committed.iter().any(|existing| {
                            services.iter().any(|service| {
                                existing.name == service.name && existing.kind == service.kind
                            })
                        })
                });
            let group = state.groups.get_mut(&self.path).expect("group exists");
            if conflict {
                group.state = 3;
                group.committed.clear();
                return Err(FakeAvahiError::CollisionError("name collision".to_string()));
            }
            group.committed = services;
            group.state = 2;
            vec![(1, ""), (2, "")]
        };
        for (state, error) in emissions {
            self.emit_state(conn, state, error).await?;
        }
        Ok(())
    }

    async fn reset(&self) -> Result<(), FakeAvahiError> {
        wait_while_hanging(&self.state).await;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.reset_calls += 1;
        let Some(group) = state.groups.get_mut(&self.path) else {
            return Err(FakeAvahiError::Failed("entry group was freed".to_string()));
        };
        if !group.active {
            return Err(FakeAvahiError::Failed("entry group was freed".to_string()));
        }
        group.services.clear();
        group.committed.clear();
        group.state = 0;
        Ok(())
    }

    async fn free(&self) -> Result<(), FakeAvahiError> {
        wait_while_hanging(&self.state).await;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.free_calls += 1;
        if let Some(group) = state.groups.get_mut(&self.path) {
            if group.active {
                group.active = false;
                group.owner = None;
                group.services.clear();
                group.committed.clear();
                group.state = 0;
            }
        }
        Ok(())
    }

    async fn get_state(&self) -> i32 {
        wait_while_hanging(&self.state).await;
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .groups
            .get(&self.path)
            .map(|group| group.state)
            .unwrap_or(0)
    }
}

/// Fake Avahi service on a private bus. Mirrors the Avahi D-Bus API needed by
/// `ocd` and records calls for assertions; it never publishes anything on the
/// network.
pub struct FakeAvahi {
    conn: Option<zbus::Connection>,
    rt: Option<tokio::runtime::Runtime>,
    state: Arc<Mutex<FakeAvahiState>>,
}

impl FakeAvahi {
    pub fn start(bus: &PrivateBus) -> Self {
        let state = Arc::new(Mutex::new(FakeAvahiState::default()));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("fake avahi runtime");
        let state_for_start = state.clone();
        let address = bus.address.clone();
        let conn = rt.block_on(async move {
            let parsed: zbus::Address = address.parse().expect("bus address");
            let conn = zbus::connection::Builder::address(parsed)
                .expect("address builder")
                .build()
                .await
                .expect("connect fake avahi to private bus");
            conn.object_server()
                .at(
                    "/",
                    FakeAvahiServer {
                        state: state_for_start.clone(),
                    },
                )
                .await
                .expect("register fake Avahi server");
            for index in 1..=64 {
                let path = format!("/EntryGroup/{index}");
                conn.object_server()
                    .at(
                        path.as_str(),
                        FakeEntryGroup {
                            state: state_for_start.clone(),
                            path: path.clone(),
                        },
                    )
                    .await
                    .expect("register fake entry group");
            }
            let mut requested = false;
            for _ in 0..50 {
                if conn.request_name("org.freedesktop.Avahi").await.is_ok() {
                    requested = true;
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            assert!(requested, "fake Avahi could not own org.freedesktop.Avahi");
            let conn_watch = conn.clone();
            let state_watch = state_for_start.clone();
            tokio::spawn(async move {
                let Ok(proxy) = zbus::fdo::DBusProxy::new(&conn_watch).await else {
                    return;
                };
                let Ok(mut stream) = proxy.receive_name_owner_changed().await else {
                    return;
                };
                use futures_util::StreamExt;
                while let Some(signal) = stream.next().await {
                    let Ok(args) = signal.args() else {
                        continue;
                    };
                    let name = args.name().to_string();
                    if name.starts_with(':') && args.new_owner().as_ref().is_none() {
                        state_watch
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .remove_groups_owned_by(&name);
                    }
                }
            });
            conn
        });
        Self {
            conn: Some(conn),
            rt: Some(rt),
            state,
        }
    }

    pub fn services(&self) -> Vec<FakeServiceCall> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .established_services()
    }

    pub fn all_added_services(&self) -> Vec<FakeServiceCall> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .all_added_services()
    }

    pub fn groups_created(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .groups_created
    }

    pub fn entry_group_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry_group_calls
    }

    pub fn add_service_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .add_service_calls
    }

    pub fn commit_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .commit_calls
    }

    pub fn active_groups(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .groups
            .values()
            .filter(|group| group.active)
            .count()
    }

    pub fn set_object_limit(&self, limit: usize) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .object_limit = Some(limit);
    }

    pub fn set_hang(&self, hang: bool) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .hang = hang;
    }

    pub fn alternative_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .alternative_calls
            .clone()
    }

    pub fn collide_next_commit(&self) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .force_collision_once = true;
    }

    pub fn reset_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .reset_calls
    }

    pub fn free_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .free_calls
    }
}

impl Drop for FakeAvahi {
    fn drop(&mut self) {
        drop(self.conn.take());
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(std::time::Duration::from_millis(500));
        }
    }
}
