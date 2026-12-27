//! Real rootless Podman integration test (ignored by default).
//!
//! Run from the repository root with:
//!   cargo test -p ocd --test integration_podman -- --ignored --nocapture
//!
//! It builds a unique test image over `localhost/open-console:dev` using the
//! existing `images/console/test/Containerfile` test layer (stand-in session
//! and Steam, no GPU, no /dev/uhid), creates temporary profiles, library,
//! host-dev dir, group and subgid files, and uses a unique container name
//! prefix. It never touches the real config, data dirs, Steam library or
//! containers it did not create; everything it creates is removed on exit.

use ocd::{
    Config, Console, GameSource, LibraryAccess, LibraryConfig, Orchestrator, OrchestratorError,
    PodmanRuntime, PortProbe, Profile, ProfileState, RecheckOutcome, RuntimeConfig, RuntimeError,
    SessionState, SystemPortProbe, CONTAINER_CONTRACT_VERSION, CONTAINER_VERSION,
};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Cleanup {
    container: String,
    image: String,
    temp: PathBuf,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "integration test failed; container log tail for {}:",
                self.container
            );
            match Command::new("podman")
                .args(["logs", "--tail", "50", &self.container])
                .output()
            {
                Ok(output) => {
                    eprint!("{}", String::from_utf8_lossy(&output.stdout));
                    eprint!("{}", String::from_utf8_lossy(&output.stderr));
                }
                Err(err) => eprintln!("cannot read container logs: {err}"),
            }
        }
        let _ = Command::new("podman")
            .args(["rm", "-f", &self.container])
            .output();
        let _ = Command::new("podman")
            .args(["rmi", "-f", &self.image])
            .output();
        let _ = Command::new("podman")
            .args(["unshare", "rm", "-rf"])
            .arg(&self.temp)
            .output();
        let _ = fs::remove_dir_all(&self.temp);
    }
}

fn start_console_or_report(orch: &Orchestrator, console: u32, container: &str, what: &str) {
    if let Err(err) = orch.start_console(console) {
        eprintln!("{what} failed for console {console} (container {container}): {err}");
        if let OrchestratorError::Runtime(RuntimeError::PortBusy { port, .. }) = &err {
            eprintln!("busy port: {port}");
        }
        panic!("{what} failed for console {console}: {err}");
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn snapshot_tree(root: &Path) -> Vec<String> {
    fn walk(base: &Path, path: &Path, out: &mut Vec<String>) {
        let meta = fs::symlink_metadata(path).unwrap();
        let rel = path
            .strip_prefix(base)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let kind = if meta.file_type().is_symlink() {
            "l".to_string()
        } else if meta.is_dir() {
            "d".to_string()
        } else if meta.is_file() {
            "f".to_string()
        } else {
            format!("s{:o}", meta.mode() & libc::S_IFMT)
        };
        let content = if meta.file_type().is_symlink() {
            format!("{:?}", fs::read_link(path).unwrap())
        } else if meta.is_file() {
            format!("{:?}", fs::read(path).unwrap())
        } else {
            String::new()
        };
        out.push(format!(
            "{rel}|{kind}|{:o}|{}|{}|{content}",
            meta.mode() & 0o7777,
            meta.mtime(),
            meta.mtime_nsec()
        ));
        if meta.is_dir() {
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
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

#[test]
#[ignore = "uses real rootless podman; run explicitly with --ignored"]
fn real_podman_test_layer_start_pick_launch_release_stop() {
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let pid = std::process::id();
    let tag = format!("t5d2-it-{pid}-{suffix}");
    let test_image = format!("localhost/open-console-t5d2-test:{tag}");
    let name_prefix = format!("oc-t5d2-it-{pid}-{suffix}-");
    // /var/tmp is outside the worktree and supports overlayfs upperdirs
    // (a tmpfs /tmp does not).
    let temp_root = if PathBuf::from("/var/tmp").is_dir() {
        PathBuf::from("/var/tmp")
    } else {
        std::env::temp_dir()
    };
    let temp = temp_root.join(format!("ocd-t5d2-it-{pid}-{suffix}"));

    // Pick a console index whose port block is free on this host.
    let probe = SystemPortProbe;
    let mut busy_blocks = Vec::new();
    let mut selected = None;
    for index in 1..=8u32 {
        let base = ocd::base_port(index).expect("index within limit");
        match probe.first_busy_port(base) {
            Ok(None) => {
                selected = Some((index, base));
                break;
            }
            Ok(Some(port)) => {
                eprintln!(
                    "console block {index} (base {base}, block {}..={}) busy at port {port}",
                    base - 5,
                    base + 21
                );
                busy_blocks.push((index, base, port));
            }
            Err(err) => panic!("probe ports for console {index} base {base}: {err}"),
        }
    }
    let (console_index, base) = selected.unwrap_or_else(|| {
        panic!("a free console port block among consoles 1..=8 (busy ports: {busy_blocks:?})")
    });
    let container_name = format!("{name_prefix}{console_index}");
    let _cleanup = Cleanup {
        container: container_name.clone(),
        image: test_image.clone(),
        temp: temp.clone(),
    };

    let product_image = Command::new("podman")
        .args(["image", "exists", "localhost/open-console:dev"])
        .status()
        .expect("run podman");
    assert!(
        product_image.success(),
        "product image localhost/open-console:dev is missing; build it with: podman build -t localhost/open-console:dev -f images/console/Containerfile ."
    );

    let repo = repo_root();
    let context = repo.join("images/console");
    let containerfile = context.join("test/Containerfile");
    let build = Command::new("podman")
        .args(["build", "-q", "-t", &test_image, "-f"])
        .arg(&containerfile)
        .arg(&context)
        .output()
        .expect("run podman build");
    assert!(
        build.status.success(),
        "test image build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    fs::create_dir_all(&temp).expect("create integration temp dir");

    let library = temp.join("steamapps");
    fs::create_dir_all(library.join("common/FakeGame")).unwrap();
    fs::write(
        library.join("common/FakeGame/game.bin"),
        "fake game data for integration test\n",
    )
    .unwrap();
    fs::write(
        library.join("appmanifest_100.acf"),
        "\"AppState\"\n{\n\t\"appid\"\t\"100\"\n\t\"name\"\t\"FakeGame\"\n\t\"installdir\"\t\"FakeGame\"\n\t\"buildid\"\t\"1\"\n\t\"SizeOnDisk\"\t\"1\"\n\t\"StateFlags\"\t\"4\"\n}\n",
    )
    .unwrap();
    let profiles_root = temp.join("Profile homes");
    let home_a = profiles_root.join("Account A/home");
    let home_b = profiles_root.join("Account B/home");
    fs::create_dir_all(&home_a).unwrap();
    fs::create_dir_all(&home_b).unwrap();

    let hostdev = temp.join("hostdev");
    fs::create_dir_all(hostdev.join("input")).unwrap();
    let mut groups = String::new();
    for index in 1..=8u32 {
        groups.push_str(&format!("oc-console-{index}:x:{}:\n", 102009 + index));
    }
    let group_file = temp.join("group");
    fs::write(&group_file, groups).unwrap();
    let subgid_file = temp.join("subgid");
    fs::write(&subgid_file, "tester:100000:65536\n").unwrap();
    let passwd_file = temp.join("passwd");
    fs::write(&passwd_file, "tester:x:1000:1000:Test:/tmp:/bin/sh\n").unwrap();
    let user_home = temp.join("home");
    fs::create_dir_all(&user_home).unwrap();
    let config_dir = temp.join("config-dir");
    fs::create_dir_all(&config_dir).unwrap();

    let console = Console {
        index: console_index,
        name: format!("Integration Test {console_index}"),
        port: base,
    };
    let config = Config {
        profiles: vec![
            Profile {
                id: "a".to_string(),
                name: "Profile A".to_string(),
                home: home_a.clone(),
                prepare: None,
            },
            Profile {
                id: "b".to_string(),
                name: "Profile B".to_string(),
                home: home_b.clone(),
                prepare: None,
            },
        ],
        consoles: vec![console],
        games: Vec::new(),
        invalid_games: Vec::new(),
        library: LibraryConfig {
            steamapps: Some(library.clone()),
        },
        discovery: Default::default(),
        prepare: Default::default(),
    };
    let runtime_config = RuntimeConfig {
        podman: PathBuf::from("podman"),
        image: test_image.clone(),
        data_dir: temp.join("data/open-console"),
        library_steamapps: library.clone(),
        local_games: Vec::new(),
        host_dev: hostdev,
        uhid: None,
        gpu_device: None,
        group_file,
        subgid_file,
        passwd_file,
        user: "tester".to_string(),
        user_home,
        config_dir,
        id_command: PathBuf::from("id"),
        instance_id: None,
        lib32_binds: Some(Vec::new()),
        command_timeout: Duration::from_secs(30),
        start_timeout: Duration::from_secs(30),
        poll_interval: Duration::from_millis(100),
        container_stop_timeout_secs: 5,
        container_gone_timeout: Duration::from_secs(15),
        logs_tail_lines: 5,
        container_name_prefix: name_prefix,
        runtime_dir: temp.join("runtime/open-console"),
        timezone: None,
    };
    let config_for_rebuild = config.clone();
    let runtime_config_for_rebuild = runtime_config.clone();
    let orch = Orchestrator::new(
        config,
        PodmanRuntime::new(runtime_config, Box::new(SystemPortProbe)),
    );

    // Leave a stopped container with our labels and name; rebuild must list
    // it and start must remove it by id before creating the real console.
    let leftover_labels = [
        format!("open-console.console={console_index}"),
        format!("open-console.version={CONTAINER_VERSION}"),
        format!("open-console.contract={CONTAINER_CONTRACT_VERSION}"),
        "open-console.profiles=a,b".to_string(),
        "open-console.instance=integration-leftover".to_string(),
    ];
    let leftover = Command::new("podman")
        .args(["create", "--name", &container_name])
        .args(
            leftover_labels
                .iter()
                .flat_map(|label| ["--label", label.as_str()]),
        )
        .arg(&test_image)
        .output()
        .expect("create stopped leftover container");
    assert!(
        leftover.status.success(),
        "leftover create failed: {}",
        String::from_utf8_lossy(&leftover.stderr)
    );

    orch.rebuild().expect("rebuild before serving");
    start_console_or_report(
        &orch,
        console_index,
        &container_name,
        "start real console container removing stopped leftover",
    );
    assert_eq!(orch.running_consoles(), vec![console_index]);

    orch.pick(console_index, "a", LibraryAccess::Play)
        .expect("pick profile a");
    assert_eq!(
        orch.snapshot().profiles[0].state,
        ProfileState::InUse {
            console: console_index
        }
    );

    orch.launch(console_index, GameSource::Steam, "100")
        .expect("launch fake steam game");

    // Wait for the stand-in Steam to write its report through the real
    // profile namespace, proving launch ran inside the profile.
    let report = home_a.join(".oc-test/report.txt");
    let mut seen = false;
    for _ in 0..100 {
        if report.is_file() {
            seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(seen, "fake steam did not write its profile report");

    orch.release(console_index).expect("release profile");
    assert!(matches!(
        orch.snapshot()
            .sessions
            .iter()
            .find(|entry| entry.console == console_index)
            .expect("console session")
            .state,
        SessionState::Idle
    ));

    orch.stop_console(console_index)
        .expect("stop real console container");
    assert!(orch.running_consoles().is_empty());

    // Start the same console again and pick again.
    start_console_or_report(
        &orch,
        console_index,
        &container_name,
        "start real console container a second time",
    );
    orch.pick(console_index, "a", LibraryAccess::Play)
        .expect("pick profile a after second start");
    orch.release(console_index)
        .expect("release profile after second start");
    orch.pick(console_index, "b", LibraryAccess::Play)
        .expect("pick profile b after second start");
    orch.release(console_index)
        .expect("release profile b after second start");
    orch.stop_console(console_index)
        .expect("stop real console container a second time");
    assert!(orch.running_consoles().is_empty());

    // Interrupted pick: kill -9 oc-profile mid-pick, then a fresh
    // orchestrator rebuild must restore StartFailed holding the profile.
    start_console_or_report(
        &orch,
        console_index,
        &container_name,
        "start real console container a third time",
    );
    let watcher_script = r#"i=0; while [ $i -lt 300000 ]; do if [ -f /run/oc-ctl/pending ] && [ ! -f /run/oc-ctl/active ]; then p=$(pgrep -f '^(/bin/bash )?/usr/local/bin/oc-profile pick' | head -n1); if [ -n "$p" ]; then kill -KILL "$p"; echo "$p" > /run/oc-ctl/kill-result; exit 0; fi; fi; [ -f /run/oc-ctl/stop-watch ] && exit 1; i=$((i+1)); done; exit 1"#;
    let mut killed = false;
    for _ in 0..3 {
        let _ = Command::new("podman")
            .args([
                "exec",
                "-u",
                "0",
                &container_name,
                "oc-profile",
                "stop",
                "--timeout",
                "5",
            ])
            .output();
        let clean = Command::new("podman")
            .args([
                "exec",
                "-u",
                "0",
                &container_name,
                "sh",
                "-c",
                "rm -f /run/oc-ctl/kill-result /run/oc-ctl/stop-watch",
            ])
            .output()
            .expect("clean kill markers");
        assert!(clean.status.success());
        let watcher = Command::new("podman")
            .args(["exec", "-d", "-u", "0", &container_name, "sh", "-c"])
            .arg(watcher_script)
            .output()
            .expect("spawn kill watcher");
        assert!(
            watcher.status.success(),
            "watcher failed: {}",
            String::from_utf8_lossy(&watcher.stderr)
        );
        std::thread::sleep(Duration::from_millis(50));
        let _pick = Command::new("podman")
            .args([
                "exec",
                "-u",
                "0",
                &container_name,
                "oc-profile",
                "pick",
                "a",
            ])
            .output()
            .expect("run killed pick");
        for _ in 0..200 {
            let found = Command::new("podman")
                .args([
                    "exec",
                    "-u",
                    "0",
                    &container_name,
                    "test",
                    "-e",
                    "/run/oc-ctl/kill-result",
                ])
                .status()
                .expect("check kill result");
            if found.success() {
                killed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = Command::new("podman")
            .args([
                "exec",
                "-u",
                "0",
                &container_name,
                "sh",
                "-c",
                "touch /run/oc-ctl/stop-watch",
            ])
            .output();
        std::thread::sleep(Duration::from_millis(50));
        if killed {
            break;
        }
    }
    assert!(killed, "could not kill oc-profile pick mid-pick");

    let rebuilt = Orchestrator::new(
        config_for_rebuild.clone(),
        PodmanRuntime::new(
            runtime_config_for_rebuild.clone(),
            Box::new(SystemPortProbe),
        ),
    );
    rebuilt.rebuild().expect("rebuild after interrupted pick");
    let session = rebuilt
        .snapshot()
        .sessions
        .into_iter()
        .find(|entry| entry.console == console_index)
        .expect("console session after rebuild");
    assert!(
        matches!(&session.state, SessionState::StartFailed(held) if held.profile == "a"),
        "interrupted pick must map to StartFailed: {:?}",
        session.state
    );
    assert_eq!(
        rebuilt.snapshot().profiles[0].state,
        ProfileState::InUse {
            console: console_index
        }
    );
    let err = rebuilt
        .launch(console_index, GameSource::Steam, "100")
        .expect_err("launch refused while StartFailed");
    assert!(err.to_string().contains("no active profile"), "{err}");
    rebuilt
        .release(console_index)
        .expect("release interrupted pick");
    assert!(matches!(
        rebuilt
            .snapshot()
            .sessions
            .iter()
            .find(|entry| entry.console == console_index)
            .expect("console session")
            .state,
        SessionState::Idle
    ));
    assert_eq!(rebuilt.snapshot().profiles[0].state, ProfileState::Free);
    rebuilt
        .pick(console_index, "a", LibraryAccess::Play)
        .expect("pick works again after release");
    rebuilt
        .release(console_index)
        .expect("release after recovery");
    rebuilt
        .stop_console(console_index)
        .expect("stop after recovery");

    // Restart-during-stop with real Podman: a harmless labelled container
    // ignores TERM for a few seconds, a real `podman stop -t 5` puts it in
    // Running=false / Status=stopping, and a fresh rebuild must hold the
    // profile Unknown without removing the stopping container.
    let stopping_labels = [
        format!("open-console.console={console_index}"),
        format!("open-console.version={CONTAINER_VERSION}"),
        format!("open-console.contract={CONTAINER_CONTRACT_VERSION}"),
        "open-console.profiles=a,b".to_string(),
        "open-console.instance=integration-stopping".to_string(),
    ];
    let started = Command::new("podman")
        .args(["run", "-d", "--rm", "--name", &container_name])
        .args(
            stopping_labels
                .iter()
                .flat_map(|label| ["--label", label.as_str()]),
        )
        .args([
            "--entrypoint",
            "/bin/sh",
            &test_image,
            "-c",
            "trap '' TERM; sleep 20",
        ])
        .output()
        .expect("run harmless container ignoring TERM");
    assert!(
        started.status.success(),
        "harmless stopping container failed: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    let stop_thread = std::thread::spawn({
        let container_name = container_name.clone();
        move || {
            Command::new("podman")
                .args(["stop", "-t", "5", &container_name])
                .output()
                .expect("run real podman stop")
        }
    });
    let mut seen_stopping = false;
    for _ in 0..100 {
        let inspect = Command::new("podman")
            .args([
                "container",
                "inspect",
                &container_name,
                "--format",
                "{{.State.Running}} {{.State.Status}}",
            ])
            .output()
            .expect("inspect stopping container");
        if inspect.status.success()
            && String::from_utf8_lossy(&inspect.stdout).trim() == "false stopping"
        {
            seen_stopping = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        seen_stopping,
        "real container never reached status stopping"
    );

    let stopping_orch = Orchestrator::new(
        config_for_rebuild.clone(),
        PodmanRuntime::new(
            runtime_config_for_rebuild.clone(),
            Box::new(SystemPortProbe),
        ),
    );
    let report = stopping_orch
        .rebuild()
        .expect("rebuild during real podman stop");
    assert!(report.unreadable.contains(&console_index), "{report:?}");
    assert_eq!(
        stopping_orch.snapshot().profiles[0].state,
        ProfileState::Unknown {
            console: console_index
        }
    );
    assert!(matches!(
        stopping_orch
            .snapshot()
            .sessions
            .iter()
            .find(|entry| entry.console == console_index)
            .expect("console session")
            .state,
        SessionState::Unknown
    ));
    let err = stopping_orch
        .start_console(console_index)
        .expect_err("start must not remove the stopping container");
    assert!(
        matches!(err, OrchestratorError::ConsoleAlreadyRunning { .. }),
        "{err}"
    );
    let still_there = Command::new("podman")
        .args(["container", "exists", &container_name])
        .status()
        .expect("check stopping container");
    assert!(
        still_there.success(),
        "start removed the container mid-shutdown"
    );

    let stop_output = stop_thread.join().expect("join podman stop");
    assert!(
        stop_output.status.success(),
        "real podman stop failed: {}",
        String::from_utf8_lossy(&stop_output.stderr)
    );
    let mut gone = false;
    for _ in 0..100 {
        let exists = Command::new("podman")
            .args(["container", "exists", &container_name])
            .status()
            .expect("check stopped container gone");
        if !exists.success() {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(gone, "real --rm container still exists after stop");
    assert_eq!(
        stopping_orch
            .recheck_console(console_index)
            .expect("recheck after real stop finished"),
        RecheckOutcome::Vanished
    );
    assert_eq!(
        stopping_orch.snapshot().profiles[0].state,
        ProfileState::Free
    );
    assert!(stopping_orch.running_consoles().is_empty());
}

#[test]
#[ignore = "uses real rootless podman; run explicitly with --ignored"]
fn real_podman_import_saves_then_pick_sees_imported_save_and_isolates_profiles() {
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let pid = std::process::id();
    let tag = format!("t5i-it-{pid}-{suffix}");
    let test_image = format!("localhost/open-console-t5i-test:{tag}");
    let name_prefix = format!("oc-t5i-it-{pid}-{suffix}-");
    let temp_root = if PathBuf::from("/var/tmp").is_dir() {
        PathBuf::from("/var/tmp")
    } else {
        std::env::temp_dir()
    };
    let temp = temp_root.join(format!("ocd-t5i-it-{pid}-{suffix}"));

    // Pick from the top so this test does not collide with the other ignored
    // integration test, which picks the lowest free console index.
    let probe = SystemPortProbe;
    let mut selected = None;
    for index in (1..=8u32).rev() {
        let base = ocd::base_port(index).expect("index within limit");
        match probe.first_busy_port(base) {
            Ok(None) => {
                selected = Some((index, base));
                break;
            }
            Ok(Some(_)) => {}
            Err(err) => panic!("probe ports for console {index} base {base}: {err}"),
        }
    }
    let (console_index, base) = selected.expect("a free console port block among consoles 1..=8");
    let container_name = format!("{name_prefix}{console_index}");
    let _cleanup = Cleanup {
        container: container_name.clone(),
        image: test_image.clone(),
        temp: temp.clone(),
    };

    let product_image = Command::new("podman")
        .args(["image", "exists", "localhost/open-console:dev"])
        .status()
        .expect("run podman");
    assert!(
        product_image.success(),
        "product image localhost/open-console:dev is missing; build it with: podman build -t localhost/open-console:dev -f images/console/Containerfile ."
    );
    let repo = repo_root();
    let context = repo.join("images/console");
    let build = Command::new("podman")
        .args(["build", "-q", "-t", &test_image, "-f"])
        .arg(context.join("test/Containerfile"))
        .arg(&context)
        .output()
        .expect("run podman build");
    assert!(
        build.status.success(),
        "test image build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    fs::create_dir_all(&temp).expect("create integration temp dir");

    let library = temp.join("steamapps");
    fs::create_dir_all(library.join("common/FakeGame")).unwrap();
    fs::write(
        library.join("common/FakeGame/game.bin"),
        "fake game data for integration test\n",
    )
    .unwrap();
    fs::write(
        library.join("appmanifest_100.acf"),
        "\"AppState\"\n{\n\t\"appid\"\t\"100\"\n\t\"name\"\t\"FakeGame\"\n\t\"installdir\"\t\"FakeGame\"\n\t\"buildid\"\t\"1\"\n\t\"SizeOnDisk\"\t\"1\"\n\t\"StateFlags\"\t\"4\"\n}\n",
    )
    .unwrap();
    // The PC's prefix 100 carries the save to import; prefix 200 must never be
    // visible to either profile.
    let source_pfx = library.join("compatdata/100/pfx");
    fs::create_dir_all(&source_pfx).unwrap();
    fs::write(source_pfx.join("saved-game.dat"), "imported-save-a").unwrap();
    let pc_only = library.join("compatdata/200/pfx");
    fs::create_dir_all(&pc_only).unwrap();
    fs::write(pc_only.join("pc-only.dat"), "pc private prefix").unwrap();

    let profiles_root = temp.join("Profile homes");
    let home_a = profiles_root.join("Account A/home");
    let home_b = profiles_root.join("Account B/home");
    fs::create_dir_all(&home_a).unwrap();
    fs::create_dir_all(&home_b).unwrap();
    let hostdev = temp.join("hostdev");
    fs::create_dir_all(hostdev.join("input")).unwrap();
    let mut groups = String::new();
    for index in 1..=8u32 {
        groups.push_str(&format!("oc-console-{index}:x:{}:\n", 102009 + index));
    }
    let group_file = temp.join("group");
    fs::write(&group_file, groups).unwrap();
    let subgid_file = temp.join("subgid");
    fs::write(&subgid_file, "tester:100000:65536\n").unwrap();
    let passwd_file = temp.join("passwd");
    fs::write(&passwd_file, "tester:x:1000:1000:Test:/tmp:/bin/sh\n").unwrap();
    let user_home = temp.join("home");
    fs::create_dir_all(&user_home).unwrap();
    let config_dir = temp.join("config-dir");
    fs::create_dir_all(&config_dir).unwrap();
    let data_dir = temp.join("data/open-console");

    let console = Console {
        index: console_index,
        name: format!("Integration Test {console_index}"),
        port: base,
    };
    let config = Config {
        profiles: vec![
            Profile {
                id: "a".to_string(),
                name: "Profile A".to_string(),
                home: home_a.clone(),
                prepare: None,
            },
            Profile {
                id: "b".to_string(),
                name: "Profile B".to_string(),
                home: home_b.clone(),
                prepare: None,
            },
        ],
        consoles: vec![console],
        games: Vec::new(),
        invalid_games: Vec::new(),
        library: LibraryConfig {
            steamapps: Some(library.clone()),
        },
        discovery: Default::default(),
        prepare: Default::default(),
    };
    let runtime_config = RuntimeConfig {
        podman: PathBuf::from("podman"),
        image: test_image.clone(),
        data_dir: data_dir.clone(),
        library_steamapps: library.clone(),
        local_games: Vec::new(),
        host_dev: hostdev,
        uhid: None,
        gpu_device: None,
        group_file,
        subgid_file,
        passwd_file,
        user: "tester".to_string(),
        user_home,
        config_dir,
        id_command: PathBuf::from("id"),
        instance_id: None,
        lib32_binds: Some(Vec::new()),
        command_timeout: Duration::from_secs(30),
        start_timeout: Duration::from_secs(30),
        poll_interval: Duration::from_millis(100),
        container_stop_timeout_secs: 5,
        container_gone_timeout: Duration::from_secs(15),
        logs_tail_lines: 5,
        container_name_prefix: name_prefix,
        runtime_dir: temp.join("runtime/open-console"),
        timezone: None,
    };
    let orch = Orchestrator::new(
        config,
        PodmanRuntime::new(runtime_config, Box::new(SystemPortProbe)),
    );
    orch.rebuild().expect("rebuild before serving");

    let library_before = snapshot_tree(&library);
    orch.import_saves("a", GameSource::Steam, "100", false)
        .expect("import saves into fresh profile a");

    let marker = data_dir.join("profiles/a/.steamapps-v2");
    let marker_meta = fs::symlink_metadata(&marker).expect("marker created by import");
    assert!(marker_meta.is_file() && !marker_meta.file_type().is_symlink());
    assert_eq!(marker_meta.len(), 0);
    assert_eq!(marker_meta.permissions().mode() & 0o7777, 0o600);
    assert_eq!(marker_meta.uid(), unsafe { libc::geteuid() });
    assert_eq!(marker_meta.gid(), unsafe { libc::getegid() });
    assert!(fs::symlink_metadata(data_dir.join("profiles/a/compatdata")).is_err());
    assert!(fs::symlink_metadata(data_dir.join("profiles/a/shadercache")).is_err());

    start_console_or_report(
        &orch,
        console_index,
        &container_name,
        "start real console after import",
    );
    orch.pick(console_index, "a", LibraryAccess::Play)
        .expect("real pick of imported profile a");
    orch.launch(console_index, GameSource::Steam, "100")
        .expect("launch fake steam game in a");

    let report_a = home_a.join(".oc-test/report.txt");
    let mut seen = false;
    for _ in 0..100 {
        if report_a.is_file() {
            seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(seen, "fake steam did not write profile a report");
    let text_a = fs::read_to_string(&report_a).unwrap();
    assert!(
        text_a.contains("saved_game: [imported-save-a]"),
        "profile a did not see imported save:\n{text_a}"
    );
    assert!(
        text_a.contains("compatdata_list: [100 ]"),
        "profile a exposed a PC prefix besides the imported one:\n{text_a}"
    );
    assert!(
        !text_a.contains("pc-only"),
        "profile a exposed PC-only prefix:\n{text_a}"
    );
    orch.release(console_index).expect("release profile a");

    let marker_b = data_dir.join("profiles/b/.steamapps-v2");
    assert!(!marker_b.exists(), "profile b must still be fresh");
    orch.pick(console_index, "b", LibraryAccess::Play)
        .expect("real pick of fresh profile b");
    assert!(
        fs::symlink_metadata(&marker_b)
            .map(|meta| meta.is_file() && !meta.file_type().is_symlink())
            .unwrap_or(false),
        "image pick did not create profile b marker"
    );
    orch.launch(console_index, GameSource::Steam, "100")
        .expect("launch fake steam game in b");
    let report_b = home_b.join(".oc-test/report.txt");
    let mut seen_b = false;
    for _ in 0..100 {
        if report_b.is_file() {
            seen_b = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(seen_b, "fake steam did not write profile b report");
    let text_b = fs::read_to_string(&report_b).unwrap();
    assert!(
        text_b.contains("saved_game: [missing]"),
        "profile b saw profile a's imported save:\n{text_b}"
    );
    assert!(
        !text_b.contains("imported-save-a"),
        "profile b leaked profile a save:\n{text_b}"
    );
    assert!(
        text_b.contains("compatdata_list: []"),
        "profile b exposed PC prefixes before its own write:\n{text_b}"
    );
    assert!(
        !text_b.contains("pc-only"),
        "profile b exposed PC-only prefix:\n{text_b}"
    );
    orch.release(console_index).expect("release profile b");
    orch.stop_console(console_index)
        .expect("stop real console after import test");
    assert_eq!(
        snapshot_tree(&library),
        library_before,
        "PC library changed during import/pick/launch"
    );
}
