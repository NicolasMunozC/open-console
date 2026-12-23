#![allow(dead_code)]

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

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
        // harness TMPDIR can be long. /tmp is the system temp directory.
        let base = if std::path::Path::new("/tmp").is_dir() {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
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

pub struct TestEnv {
    pub temp: TempDir,
    pub xdg_config_home: PathBuf,
    pub xdg_data_home: PathBuf,
    pub xdg_runtime_dir: PathBuf,
    pub xdg_state_home: PathBuf,
    pub xdg_cache_home: PathBuf,
    pub home: PathBuf,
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
        Self {
            temp,
            xdg_config_home,
            xdg_data_home,
            xdg_runtime_dir,
            xdg_state_home,
            xdg_cache_home,
            home,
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
        for (key, value) in self.env_paths() {
            cmd.env(key, value);
        }
    }

    /// Shared constructor for every command that runs an `ocd` binary (debug
    /// or release). Callers may add test-specific overrides afterwards.
    pub fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut cmd = Command::new(program);
        self.apply_env(&mut cmd);
        cmd
    }

    pub fn ocd_command(&self, args: &[&str]) -> Command {
        let mut cmd = self.command(env!("CARGO_BIN_EXE_ocd"));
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
        let text = match fs::read_to_string(&self.log) {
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
}
