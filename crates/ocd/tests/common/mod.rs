#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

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
        let path =
            std::env::temp_dir().join(format!("ocd-test-{}-{}-{}", std::process::id(), nanos, n));
        fs::create_dir(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub struct TestEnv {
    pub temp: TempDir,
    pub xdg_config_home: PathBuf,
    pub home: PathBuf,
}

impl TestEnv {
    pub fn new() -> Self {
        let temp = TempDir::new();
        let xdg_config_home = temp.path().join("xdg");
        let home = temp.path().join("home");
        fs::create_dir_all(&xdg_config_home).expect("create XDG dir");
        fs::create_dir_all(&home).expect("create HOME dir");
        Self {
            temp,
            xdg_config_home,
            home,
        }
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

    fn ocd_with_xdg(&self, args: &[&str], xdg: Option<&Path>) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ocd"));
        cmd.args(args).env("HOME", &self.home);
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
