mod common;

use common::{FakePodman, TestEnv};
use ocd::{
    Console, ConsoleStatus, HelperError, OcdError, PodmanRuntime, PortProbe, Profile,
    RuntimeConfig, RuntimeError, DEFAULT_CLOSE_GAME_COMMAND_TIMEOUT_SECS,
    DEFAULT_CLOSE_GAME_TIMEOUT_SECS, DEFAULT_COMMAND_TIMEOUT_SECS,
    DEFAULT_CONTAINER_GONE_TIMEOUT_SECS, DEFAULT_CONTAINER_STOP_TIMEOUT_SECS,
    DEFAULT_PROFILE_STOP_TIMEOUT_SECS, IMAGE_CLIENT_CLOSE_TIMEOUT_SECS,
    IMAGE_CLIENT_ESCALATION_SECS, IMAGE_LOCK_WAIT_SECS, IMAGE_PROFILE_STOP_DEFAULT_TIMEOUT_SECS,
    IMAGE_ROOT_STOP_OUTER_TIMEOUT_SECS,
};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

struct FreeProbe;
impl PortProbe for FreeProbe {
    fn first_busy_port(&self, _base: u16) -> Result<Option<u16>, OcdError> {
        Ok(None)
    }
}

struct BusyProbe(u16);
impl PortProbe for BusyProbe {
    fn first_busy_port(&self, _base: u16) -> Result<Option<u16>, OcdError> {
        Ok(Some(self.0))
    }
}

fn write_host_files(env: &TestEnv, gid: u32, subgid: &str) {
    fs::write(
        env.temp.path().join("group"),
        format!("oc-console-1:x:{gid}:\noc-console-2:x:{}:\n", gid + 1),
    )
    .unwrap();
    fs::write(env.temp.path().join("subgid"), subgid).unwrap();
}

fn fixture(env: &TestEnv) -> (RuntimeConfig, FakePodman, Console, Vec<Profile>) {
    let fake = FakePodman::new(env.temp.path());
    let library = env.temp.path().join("steamapps");
    fs::create_dir_all(&library).unwrap();
    let hostdev = env.temp.path().join("hostdev");
    fs::create_dir_all(hostdev.join("input")).unwrap();
    let uhid = env.temp.path().join("uhid");
    fs::write(&uhid, "").unwrap();
    let passwd = env.temp.path().join("passwd");
    fs::write(&passwd, "tester:x:1000:1000:Test:/tmp:/bin/sh\n").unwrap();
    let config_dir = env.temp.path().join("config-dir");
    fs::create_dir_all(&config_dir).unwrap();
    write_host_files(env, 102010, "tester:100000:65536\n");
    let home_a = env.profile_home("a");
    let home_b = env.profile_home("b");
    let config = RuntimeConfig {
        podman: fake.script.clone(),
        image: "localhost/open-console:dev".to_string(),
        data_dir: env.temp.path().join("data").join("open-console"),
        library_steamapps: library,
        local_games: Vec::new(),
        host_dev: hostdev,
        uhid: Some(uhid),
        gpu_device: Some("nvidia.com/gpu=all".to_string()),
        group_file: env.temp.path().join("group"),
        subgid_file: env.temp.path().join("subgid"),
        passwd_file: passwd,
        user: "tester".to_string(),
        user_home: env.home.clone(),
        config_dir,
        id_command: PathBuf::from("id"),
        instance_id: Some("inst-test".to_string()),
        lib32_binds: Some(vec![PathBuf::from("/usr/lib32/libnvidia-test.so")]),
        command_timeout: Duration::from_secs(5),
        close_game_command_timeout: Duration::from_secs(5),
        start_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(10),
        container_stop_timeout_secs: 10,
        container_gone_timeout: Duration::from_millis(200),
        logs_tail_lines: 20,
        container_name_prefix: "open-console-".to_string(),
        runtime_dir: env.temp.path().join("runtime").join("open-console"),
        timezone: Some("Test/Zone".to_string()),
    };
    let console = Console {
        index: 1,
        name: "Open Console 1".to_string(),
        port: 28989,
    };
    let profiles = vec![
        Profile {
            id: "b".to_string(),
            name: "B".to_string(),
            home: home_b,
        },
        Profile {
            id: "a".to_string(),
            name: "A".to_string(),
            home: home_a,
        },
    ];
    (config, fake, console, profiles)
}

fn runtime(config: RuntimeConfig) -> PodmanRuntime {
    PodmanRuntime::new(config, Box::new(FreeProbe))
}

fn fake_id(root: &Path, user: &str, uid: u32, gid: u32) -> PathBuf {
    let dir = root.join("fake-id");
    fs::create_dir_all(&dir).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("fake-id.sh");
    let path = dir.join("id");
    std::os::unix::fs::symlink(&fixture, &path).unwrap();
    fs::write(dir.join("id-values"), format!("{user}\n{uid}\n{gid}\n")).unwrap();
    path
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn start_builds_exact_podman_argv_and_private_host_layout() {
    let env = TestEnv::new();
    let (config, fake, console, profiles) = fixture(&env);
    let data = config.data_dir.clone();
    let library = config.library_steamapps.clone();
    let hostdev = config.host_dev.clone();
    let uhid = config.uhid.clone().unwrap();
    let runtime_dir = config.runtime_dir.clone();
    let rt = runtime(config);

    let started = rt.start(&console, &profiles).expect("start");
    assert_eq!(started.instance, "inst-test");
    assert_eq!(
        started.mounted_profiles,
        vec!["a".to_string(), "b".to_string()]
    );

    let calls = fake.invocations();
    assert_eq!(calls.len(), 5, "calls: {calls:?}");
    assert_eq!(
        calls[0],
        vec!["image", "exists", "localhost/open-console:dev"]
    );
    assert_eq!(
        calls[1],
        vec![
            "image",
            "inspect",
            "--format",
            "{{index .Config.Labels \"open-console.contract\"}}",
            "localhost/open-console:dev"
        ]
    );
    let state = data.join("consoles").join("1");
    let api_dir = runtime_dir.join("consoles").join("1");
    let home_a = env.profile_home("a");
    let home_b = env.profile_home("b");
    let mount_home_a = data.join("profiles/a/home");
    let upper_a = data.join("profiles/a/lib-upper");
    let work_a = data.join("profiles/a/lib-work");
    let upper_b = data.join("profiles/b/lib-upper");
    let work_b = data.join("profiles/b/lib-work");
    let version_label = format!("open-console.version={}", env!("CARGO_PKG_VERSION"));
    let expected_run = vec![
        "run".to_string(),
        "-d".into(),
        "--rm".into(),
        "--init".into(),
        "--name".into(),
        "open-console-1".into(),
        "--hostname".into(),
        "open-console-1".into(),
        "--label".into(),
        "open-console.console=1".into(),
        "--label".into(),
        version_label,
        "--label".into(),
        "open-console.contract=4".into(),
        "--label".into(),
        "open-console.profiles=a,b".into(),
        "--label".into(),
        "open-console.games=".into(),
        "--label".into(),
        "open-console.instance=inst-test".into(),
        "--userns=keep-id".into(),
        "--user".into(),
        "0".into(),
        "--security-opt".into(),
        "no-new-privileges".into(),
        "--cap-add".into(),
        "SYS_ADMIN".into(),
        "--device".into(),
        "nvidia.com/gpu=all".into(),
        "--device".into(),
        uhid.display().to_string(),
        "--network=pasta".into(),
        "-p".into(),
        "28984:28984/tcp".into(),
        "-p".into(),
        "28989:28989/tcp".into(),
        "-p".into(),
        "127.0.0.1:28990:28990".into(),
        "-p".into(),
        "29010:29010/tcp".into(),
        "-p".into(),
        "28998:28998/udp".into(),
        "-p".into(),
        "28999:28999/udp".into(),
        "-p".into(),
        "29000:29000/udp".into(),
        "-p".into(),
        "29002:29002/udp".into(),
        "--shm-size=1g".into(),
        "--ulimit".into(),
        "host".into(),
        "-e".into(),
        "OC_CONSOLE=1".into(),
        "-e".into(),
        "OC_PORT=28989".into(),
        "-e".into(),
        "OC_NAME=Open Console 1".into(),
        "-e".into(),
        "OC_SLOT_TAG=oc-console-1".into(),
        "-e".into(),
        "OC_SLOT_GID=2011".into(),
        "-e".into(),
        "OC_CONTRACT=4".into(),
        "-e".into(),
        "TZ=Test/Zone".into(),
        "-v".into(),
        format!("{}:/var/lib/oc-slot", state.display()),
        "-v".into(),
        format!("{}:/run/oc-profiles", data.join("profiles").display()),
        "-v".into(),
        format!("{}:/run/oc-profiles/a/home", home_a.display()),
        "-v".into(),
        format!("{}:/run/oc-profiles/b/home", home_b.display()),
        "-v".into(),
        format!("{}:/run/oc-library:ro", library.display()),
        "-v".into(),
        format!("{}:/run/oc-api:ro", api_dir.display()),
        "--mount".into(),
        format!(
            "type=bind,\"source={}\",destination=/run/oc-compat-tools,ro",
            state.join("compat-tools-empty").display()
        ),
        "-v".into(),
        format!(
            "{}:/run/oc-games-meta:ro",
            state.join("local-games-meta").display()
        ),
        "-v".into(),
        format!("{}:/run/oc-host-dev:ro", hostdev.display()),
        "-v".into(),
        "/usr/lib32/libnvidia-test.so:/usr/lib32/libnvidia-test.so:ro".into(),
        "localhost/open-console:dev".into(),
    ];
    assert_eq!(calls[2], expected_run);
    assert_eq!(calls[3], vec!["container", "inspect", "open-console-1"]);
    assert_eq!(
        calls[4],
        vec![
            "exec",
            "-u",
            "0",
            "id-open-console-1",
            "oc-profile",
            "status",
            "--json"
        ]
    );
    assert_eq!(mode(&state), 0o700);
    assert_eq!(mode(&runtime_dir), 0o700);
    assert_eq!(mode(&api_dir), 0o700);
    assert_eq!(mode(&mount_home_a), 0o700);
    assert_eq!(mode(&upper_a), 0o700);
    assert_eq!(mode(&work_a), 0o700);
    assert_eq!(mode(&upper_b), 0o700);
    assert_eq!(mode(&work_b), 0o700);
    for profile in ["a", "b"] {
        for old in ["compatdata", "shadercache"] {
            let path = data.join("profiles").join(profile).join(old);
            assert!(
                matches!(
                    fs::symlink_metadata(&path),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound
                ),
                "runtime must not create old profile directory {}",
                path.display()
            );
        }
    }
    for path in [&upper_a, &work_a, &upper_b, &work_b] {
        let meta = fs::symlink_metadata(path).unwrap();
        assert_eq!(meta.uid(), unsafe { libc::geteuid() }, "{}", path.display());
        assert_eq!(meta.gid(), unsafe { libc::getegid() }, "{}", path.display());
    }
    assert!(
        !state.join("root").exists(),
        "runtime must not create state files"
    );
}

#[test]
fn start_ignores_and_preserves_old_compatdata_and_shadercache_dirs() {
    let env = TestEnv::new();
    let (config, _fake, console, profiles) = fixture(&env);
    let profile_dir = config.data_dir.join("profiles/a");
    fs::create_dir_all(profile_dir.join("compatdata")).unwrap();
    fs::write(profile_dir.join("compatdata/keep.dat"), b"old compat\n").unwrap();
    let outside = env.temp.path().join("outside-old-cache");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.dat"), b"outside\n").unwrap();
    fs::create_dir_all(&profile_dir).unwrap();
    std::os::unix::fs::symlink(&outside, profile_dir.join("shadercache")).unwrap();
    let rt = runtime(config.clone());

    rt.start(&console, &profiles)
        .expect("start ignores old dirs");
    assert_eq!(
        fs::read(profile_dir.join("compatdata/keep.dat")).unwrap(),
        b"old compat\n"
    );
    assert_eq!(fs::read(outside.join("secret.dat")).unwrap(), b"outside\n");
    assert!(fs::symlink_metadata(profile_dir.join("shadercache"))
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn container_gid_follows_keep_id_shift_at_the_primary_gid_boundary() {
    for (primary_gid, expected) in [(1000u32, "2011"), (10000u32, "2010")] {
        let env = TestEnv::new();
        let (mut config, fake, console, profiles) = fixture(&env);
        fs::write(
            env.temp.path().join("passwd"),
            format!("tester:x:1000:{primary_gid}:Test:/tmp:/bin/sh\n"),
        )
        .unwrap();
        config.lib32_binds = Some(Vec::new());
        let rt = runtime(config);
        rt.start(&console, &profiles).expect("start");
        let run = fake
            .invocations()
            .into_iter()
            .find(|c| c.first().map(String::as_str) == Some("run"))
            .expect("run call");
        assert!(
            run.contains(&format!("OC_SLOT_GID={expected}")),
            "primary gid {primary_gid}: {run:?}"
        );
    }
}

#[test]
fn container_gid_accumulates_offsets_over_all_subgid_ranges_and_numeric_uid() {
    let env = TestEnv::new();
    let (mut config, fake, console, profiles) = fixture(&env);
    fs::write(
        env.temp.path().join("passwd"),
        "tester:x:1000:50:Test:/tmp:/bin/sh\n",
    )
    .unwrap();
    write_host_files(
        &env,
        100010,
        "other:1:5\ntester:100000:100\n1000:200000:100\ntester:300000:50\n",
    );
    fs::write(
        env.temp.path().join("group"),
        "oc-console-1:x:100010:\noc-console-2:x:200005:\n",
    )
    .unwrap();
    config.lib32_binds = Some(Vec::new());
    let rt = runtime(config);
    rt.start(&console, &profiles).expect("start console 1");
    let run = fake
        .invocations()
        .into_iter()
        .find(|c| c.first().map(String::as_str) == Some("run"))
        .expect("run call");
    // Host offset 10 is below primary gid 50, so container gid is 10.
    assert!(run.contains(&"OC_SLOT_GID=10".to_string()), "{run:?}");

    let mut console2 = console.clone();
    console2.index = 2;
    console2.name = "Open Console 2".to_string();
    console2.port = 29089;
    fake.clear_log();
    rt.start(&console2, &profiles).expect("start console 2");
    let run = fake
        .invocations()
        .into_iter()
        .find(|c| c.first().map(String::as_str) == Some("run"))
        .expect("run call");
    // Ranges accumulate: first count 100 + numeric uid range offset 5 = 105,
    // which is above primary gid 50, so it is shifted by one: 106.
    assert!(run.contains(&"OC_SLOT_GID=106".to_string()), "{run:?}");
}

#[test]
fn container_gid_refuses_host_group_equal_to_primary_gid() {
    let env = TestEnv::new();
    let (mut config, fake, console, profiles) = fixture(&env);
    fs::write(env.temp.path().join("group"), "oc-console-1:x:1000:\n").unwrap();
    config.lib32_binds = Some(Vec::new());
    let rt = runtime(config);
    let err = rt
        .start(&console, &profiles)
        .expect_err("primary gid group");
    assert!(matches!(err, RuntimeError::InvalidSubgid { .. }), "{err}");
    assert!(err.to_string().contains("primary gid"), "{err}");
    assert!(fake.invocations().is_empty());
}

#[test]
fn user_lookup_falls_back_to_id_commands_without_passwd_entry() {
    let env = TestEnv::new();
    let (mut config, fake, console, profiles) = fixture(&env);
    fs::write(env.temp.path().join("passwd"), "").unwrap();
    fs::write(env.temp.path().join("group"), "oc-console-1:x:100010:\n").unwrap();
    fs::write(env.temp.path().join("subgid"), "4242:100000:65536\n").unwrap();
    config.user = "tester".to_string();
    config.id_command = fake_id(env.temp.path(), "tester", 4242, 7777);
    config.lib32_binds = Some(Vec::new());
    let rt = runtime(config);
    rt.start(&console, &profiles)
        .expect("start without passwd entry");
    let run = fake
        .invocations()
        .into_iter()
        .find(|c| c.first().map(String::as_str) == Some("run"))
        .expect("run call");
    assert!(run.contains(&"OC_SLOT_GID=10".to_string()), "{run:?}");
}

#[test]
fn local_preconditions_refuse_before_any_podman_command() {
    let env = TestEnv::new();
    let (base, fake, console, profiles) = fixture(&env);

    let rt = PodmanRuntime::new(base.clone(), Box::new(BusyProbe(28994)));
    let err = rt.start(&console, &profiles).expect_err("busy port");
    assert_eq!(
        err,
        RuntimeError::PortBusy {
            console: 1,
            port: 28994
        }
    );
    assert!(err.to_string().contains("28994"), "{err}");
    assert!(fake.invocations().is_empty());

    let rt = runtime(base.clone());
    let mut over = console.clone();
    over.index = 9;
    let err = rt.start(&over, &profiles).expect_err("console limit");
    assert_eq!(
        err,
        RuntimeError::InvalidConsoleIndex { console: 9, max: 8 }
    );
    assert!(fake.invocations().is_empty());

    let mut colon_profile = profiles.clone();
    colon_profile[0].home = PathBuf::from("/tmp/bad:home");
    let rt = runtime(base.clone());
    let err = rt.start(&console, &colon_profile).expect_err("colon path");
    assert!(
        matches!(err, RuntimeError::InvalidMountPath { .. }),
        "{err}"
    );
    assert!(err.to_string().contains("bad:home"), "{err}");
    let mut comma = base.clone();
    comma.library_steamapps = PathBuf::from("/tmp/bad,lib");
    let rt = runtime(comma);
    let err = rt.start(&console, &profiles).expect_err("comma path");
    assert!(
        matches!(err, RuntimeError::InvalidMountPath { .. }),
        "{err}"
    );
    assert!(fake.invocations().is_empty());

    let mut missing_lib = base.clone();
    missing_lib.library_steamapps = env.temp.path().join("no-library");
    let rt = runtime(missing_lib);
    let err = rt.start(&console, &profiles).expect_err("missing library");
    assert!(
        matches!(err, RuntimeError::LibraryUnavailable { .. }),
        "{err}"
    );
    assert!(err.to_string().contains("no-library"), "{err}");
    assert!(fake.invocations().is_empty());

    let mut missing_uhid = base.clone();
    missing_uhid.uhid = Some(env.temp.path().join("no-uhid"));
    let rt = runtime(missing_uhid);
    let err = rt.start(&console, &profiles).expect_err("missing uhid");
    assert!(matches!(err, RuntimeError::MissingUhid { .. }), "{err}");
    assert!(err.to_string().contains("/dev/uhid"), "{err}");
    assert!(fake.invocations().is_empty());

    let mut missing_group = base.clone();
    missing_group.group_file = env.temp.path().join("no-group");
    let rt = runtime(missing_group.clone());
    let err = rt.start(&console, &profiles).expect_err("missing group");
    assert!(
        matches!(err, RuntimeError::MissingHostGroup { .. }),
        "{err}"
    );
    assert!(err.to_string().contains("oc-console-1"), "{err}");
    assert!(fake.invocations().is_empty());

    write_host_files(&env, 102010, "");
    let mut missing_subgid = base.clone();
    missing_subgid.subgid_file = env.temp.path().join("subgid");
    let rt = runtime(missing_subgid);
    let err = rt.start(&console, &profiles).expect_err("missing subgid");
    assert!(matches!(err, RuntimeError::InvalidSubgid { .. }), "{err}");
    assert!(err.to_string().contains("tester"), "{err}");
    assert!(fake.invocations().is_empty());

    write_host_files(&env, 102010, "tester:100000:65536\n");
    fake.set("image.rc", "1");
    let rt = runtime(base);
    let err = rt.start(&console, &profiles).expect_err("missing image");
    assert_eq!(
        err,
        RuntimeError::MissingImage {
            image: "localhost/open-console:dev".into()
        }
    );
    assert!(err.to_string().contains("podman build"), "{err}");
    let calls = fake.invocations();
    assert_eq!(calls.len(), 1, "no run after missing image: {calls:?}");
    assert_eq!(calls[0][0], "image");
}

#[test]
fn image_exists_exit_125_is_podman_failure_and_exit_1_is_missing() {
    let env = TestEnv::new();
    let (config, fake, console, profiles) = fixture(&env);
    fake.set("image.rc", "125");
    fake.set("image.stderr", "podman storage broken\n");
    let rt = runtime(config);
    let err = rt.start(&console, &profiles).expect_err("podman failure");
    assert!(
        matches!(
            err,
            RuntimeError::PodmanFailed {
                code: Some(125),
                ..
            }
        ),
        "{err}"
    );
    let calls = fake.invocations();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0][0], "image");
    assert!(
        !calls
            .iter()
            .any(|call| call.first().map(String::as_str) == Some("run")),
        "{calls:?}"
    );

    let env = TestEnv::new();
    let (config, fake, console, profiles) = fixture(&env);
    fake.set("image.rc", "1");
    let rt = runtime(config);
    let err = rt.start(&console, &profiles).expect_err("missing image");
    assert_eq!(
        err,
        RuntimeError::MissingImage {
            image: "localhost/open-console:dev".into()
        }
    );
    assert!(!fake
        .invocations()
        .iter()
        .any(|call| call.first().map(String::as_str) == Some("run")));
}

#[test]
fn start_timeout_kills_the_child_and_cleans_up_the_container() {
    let env = TestEnv::new();
    let (mut config, fake, console, profiles) = fixture(&env);
    // The same command timeout covers the timeout kill and the cleanup
    // commands (inspect, rm, container exists). A busy PC can take a moment
    // for each of those, so give them real room while keeping the limit far
    // below the 30 s command sleep it must enforce.
    config.command_timeout = Duration::from_secs(1);
    let rt = runtime(config);
    fake.set("run.prebuild", "1");
    fake.set("run.sleep", "30");
    let started = Instant::now();
    let err = rt.start(&console, &profiles).expect_err("timeout");
    assert!(matches!(err, RuntimeError::Timeout { .. }), "{err}");
    assert!(err.to_string().contains("timed out"), "{err}");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(900),
        "timeout returned too early to have waited for the limit: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(6),
        "timeout was not enforced (30 s sleep should be killed): {elapsed:?}"
    );
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        !fake.control.join("run.completed-sleep").exists(),
        "child survived the timeout"
    );
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["container", "inspect", "open-console-1"]),
        "timeout did not inspect before cleanup: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["rm", "-f", "id-open-console-1"]),
        "timeout did not remove the container by id: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["container", "exists", "open-console-1"]),
        "timeout did not confirm absence: {calls:?}"
    );
    assert!(!fake.control.join("containers/open-console-1").exists());
}

#[test]
fn start_failure_after_run_removes_and_confirms_or_reports_unremoved() {
    let env = TestEnv::new();
    let (config, fake, console, profiles) = fixture(&env);
    let rt = runtime(config);
    fake.set("run.prebuild", "1");
    fake.set("run.rc", "1");
    fake.set("run.stderr", "boom\n");
    let err = rt.start(&console, &profiles).expect_err("run failed");
    assert!(matches!(err, RuntimeError::PodmanFailed { .. }), "{err}");
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["container", "inspect", "open-console-1"]),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["rm", "-f", "id-open-console-1"]),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["container", "exists", "open-console-1"]),
        "{calls:?}"
    );
    assert!(!fake.control.join("containers/open-console-1").exists());

    let env2 = TestEnv::new();
    let (config2, fake2, console2, profiles2) = fixture(&env2);
    let rt2 = runtime(config2);
    fake2.set("run.prebuild", "1");
    fake2.set("run.rc", "1");
    fake2.set("rm.keep", "1");
    let err = rt2
        .start(&console2, &profiles2)
        .expect_err("cleanup failed");
    assert!(
        matches!(err, RuntimeError::ContainerNotRemoved { console: 1, .. }),
        "{err}"
    );
    assert!(
        err.to_string().contains("remains marked as running"),
        "{err}"
    );
    assert!(fake2.control.join("containers/open-console-1").exists());
}

#[test]
fn start_removes_a_console_that_never_becomes_ready_and_reports_log_tail() {
    let env = TestEnv::new();
    let (mut config, fake, console, profiles) = fixture(&env);
    config.start_timeout = Duration::from_millis(80);
    config.poll_interval = Duration::from_millis(10);
    let rt = runtime(config);
    fake.set(
        "status.json",
        "{\"profile\":null,\"running\":false,\"session_ready\":false,\"busy\":false}\n",
    );
    fake.set("logs.txt", "first line\nlast-error-marker\n");
    let err = rt.start(&console, &profiles).expect_err("never ready");
    match &err {
        RuntimeError::NotReady { console, tail } => {
            assert_eq!(*console, 1);
            assert!(tail.contains("last-error-marker"), "tail: {tail:?}");
        }
        other => panic!("unexpected error: {other:?}"),
    }
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|c| { c.len() >= 4 && c[0] == "logs" && c[1] == "--tail" && c[2] == "20" }),
        "logs tail not requested: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["rm", "-f", "id-open-console-1"]),
        "console not removed by id: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["container", "exists", "open-console-1"]),
        "console absence not confirmed: {calls:?}"
    );
    assert!(!fake.control.join("containers/open-console-1").exists());
}

#[test]
fn stop_inspects_and_removes_by_id_falls_back_and_reports_unconfirmed() {
    let env = TestEnv::new();
    let (config, fake, _console, _profiles) = fixture(&env);
    let rt = runtime(config);

    fake.add_container("open-console-1");
    rt.stop(1, "inst-test").expect("stop");
    assert!(!fake.control.join("containers/open-console-1").exists());
    let calls = fake.invocations();
    assert_eq!(calls[0], vec!["container", "inspect", "open-console-1"]);
    assert_eq!(calls[1], vec!["stop", "-t", "10", "id-open-console-1"]);
    assert_eq!(calls[2], vec!["container", "exists", "open-console-1"]);

    // Vanished container: inspect shows none, nothing is touched.
    fake.clear_log();
    rt.stop(1, "inst-test").expect("already gone is gone");
    let calls = fake.invocations();
    assert_eq!(
        calls,
        vec![
            vec!["container", "inspect", "open-console-1"],
            vec!["container", "exists", "open-console-1"]
        ]
    );

    // Stop succeeds but leaves the container: rm -f by id removes it.
    fake.clear_log();
    fake.add_container("open-console-1");
    fake.set("stop.keep", "1");
    rt.stop(1, "inst-test")
        .expect("rm fallback removes surviving container");
    assert!(!fake.control.join("containers/open-console-1").exists());
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["rm", "-f", "id-open-console-1"]),
        "{calls:?}"
    );
    fake.clear("stop.keep");

    // Stop and rm both fail: absence is not confirmed.
    fake.clear_log();
    fake.add_container("open-console-1");
    fake.set("stop.rc", "125");
    fake.set("rm.rc", "125");
    let err = rt.stop(1, "inst-test").expect_err("still exists");
    assert!(
        matches!(err, RuntimeError::StopUnconfirmed { console: 1, .. }),
        "{err}"
    );
    assert!(
        err.to_string().contains("remains marked as running"),
        "{err}"
    );
    assert!(fake.control.join("containers/open-console-1").exists());
    fake.clear("stop.rc");
    fake.clear("rm.rc");

    // A container-exists error after a failed stop is not treated as gone.
    fake.clear_log();
    fake.add_container("open-console-1");
    fake.set("stop.rc", "125");
    fake.set("rm.keep", "1");
    fake.set("container-exists.rc", "125");
    let err = rt.stop(1, "inst-test").expect_err("exists error");
    assert!(
        matches!(err, RuntimeError::StopUnconfirmed { console: 1, .. }),
        "{err}"
    );
    assert!(
        err.to_string().contains("cannot check if container exists"),
        "{err}"
    );
    assert!(
        err.to_string().contains("remains marked as running"),
        "{err}"
    );
    assert!(fake.control.join("containers/open-console-1").exists());
    fake.clear("stop.rc");
    fake.clear("rm.keep");
    fake.clear("container-exists.rc");
    fake.remove_container("open-console-1");

    // A container-exists error after a successful stop is also not gone.
    fake.clear_log();
    fake.add_container("open-console-1");
    fake.set("container-exists.rc", "125");
    let err = rt
        .stop(1, "inst-test")
        .expect_err("exists error after stop");
    assert!(
        matches!(err, RuntimeError::StopUnconfirmed { console: 1, .. }),
        "{err}"
    );
    assert!(
        err.to_string().contains("remains marked as running"),
        "{err}"
    );
    fake.clear("container-exists.rc");
    fake.remove_container("open-console-1");

    // Stop command timeout: rm -f fallback still confirms absence.
    let env2 = TestEnv::new();
    let (mut config2, fake2, _c2, _p2) = fixture(&env2);
    config2.command_timeout = Duration::from_millis(100);
    let rt2 = runtime(config2);
    fake2.add_container("open-console-1");
    fake2.set("stop.sleep", "5");
    let started = Instant::now();
    rt2.stop(1, "inst-test").expect("timeout then rm fallback");
    assert!(started.elapsed() < Duration::from_secs(2));
    let calls = fake2.invocations();
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["rm", "-f", "id-open-console-1"]),
        "{calls:?}"
    );
    assert!(!fake2.control.join("containers/open-console-1").exists());
}

#[test]
fn stop_unconfirmed_after_timeout_and_rm_failure_says_so() {
    let env = TestEnv::new();
    let (mut config, fake, _console, _profiles) = fixture(&env);
    config.command_timeout = Duration::from_millis(100);
    config.container_gone_timeout = Duration::from_millis(60);
    let rt = runtime(config);
    fake.add_container("open-console-1");
    fake.set("stop.sleep", "5");
    fake.set("rm.keep", "1");
    let err = rt.stop(1, "inst-test").expect_err("not confirmed gone");
    assert!(
        matches!(err, RuntimeError::StopUnconfirmed { console: 1, .. }),
        "{err}"
    );
    assert!(
        err.to_string().contains("remains marked as running"),
        "{err}"
    );
    assert!(fake.control.join("containers/open-console-1").exists());
}

#[test]
fn exec_commands_map_exit_codes_use_argv_and_reject_garbage_status() {
    let env = TestEnv::new();
    let (config, fake, _console, _profiles) = fixture(&env);
    let rt = runtime(config);
    fake.add_container("open-console-1");

    for (code, expected) in [(2, "usage"), (3, "mounted"), (4, "setup"), (5, "stray")] {
        fake.set("oc-profile.pick.rc", &code.to_string());
        fake.set(
            "oc-profile.pick.stderr",
            &format!("[oc-profile] marker-{code}\n"),
        );
        let err = rt
            .exec_pick(1, "inst-test", "a")
            .expect_err("helper failure");
        match (&err, code) {
            (
                RuntimeError::Helper {
                    error: HelperError::UsageOrState { message },
                    console: 1,
                },
                2,
            ) => {
                assert!(message.contains("marker-2"), "{message}");
            }
            (
                RuntimeError::Helper {
                    error: HelperError::ProfileNotMounted { message },
                    console: 1,
                },
                3,
            ) => {
                assert!(message.contains("marker-3"), "{message}");
            }
            (
                RuntimeError::Helper {
                    error: HelperError::SetupFailed { message },
                    console: 1,
                },
                4,
            ) => {
                assert!(message.contains("marker-4"), "{message}");
            }
            (
                RuntimeError::Helper {
                    error: HelperError::StrayState { message },
                    console: 1,
                },
                5,
            ) => {
                assert!(message.contains("marker-5"), "{message}");
            }
            other => panic!("unexpected mapping {expected}: {other:?}"),
        }
    }
    fake.clear("oc-profile.pick.rc");
    fake.clear("oc-profile.pick.stderr");

    fake.clear_log();
    rt.exec_pick(1, "inst-test", "a").expect("pick ok");
    rt.exec_launch(1, "inst-test", "steam", "100")
        .expect("launch ok");
    rt.exec_stop(1, "inst-test", 20).expect("stop ok");
    let status = rt.status(1, "inst-test").expect("status ok");
    assert_eq!(
        status,
        ConsoleStatus {
            profile: None,
            running: false,
            session_ready: true,
            busy: false,
            game: None,
            game_state_known: false,
        }
    );
    assert_eq!(
        fake.invocations(),
        vec![
            vec!["container", "inspect", "open-console-1"],
            vec![
                "exec",
                "-u",
                "0",
                "id-open-console-1",
                "oc-profile",
                "pick",
                "a"
            ],
            vec!["container", "inspect", "open-console-1"],
            vec![
                "exec",
                "-u",
                "0",
                "id-open-console-1",
                "oc-profile",
                "launch",
                "steam",
                "100"
            ],
            vec!["container", "inspect", "open-console-1"],
            vec![
                "exec",
                "-u",
                "0",
                "id-open-console-1",
                "oc-profile",
                "stop",
                "--timeout",
                "20"
            ],
            vec!["container", "inspect", "open-console-1"],
            vec![
                "exec",
                "-u",
                "0",
                "id-open-console-1",
                "oc-profile",
                "status",
                "--json"
            ],
        ]
    );

    fake.status_file("open-console-1", "not json at all");
    let err = rt.status(1, "inst-test").expect_err("garbage status");
    assert!(
        matches!(err, RuntimeError::InvalidStatusJson { console: 1, .. }),
        "{err}"
    );

    fake.status_file(
        "open-console-1",
        "{\"profile\":42,\"running\":true,\"session_ready\":true}",
    );
    let err = rt.status(1, "inst-test").expect_err("wrong types");
    assert!(
        matches!(err, RuntimeError::InvalidStatusJson { console: 1, .. }),
        "{err}"
    );

    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":false,\"busy\":false}",
    );
    let status = rt.status(1, "inst-test").expect("valid non-ready status");
    assert_eq!(
        status,
        ConsoleStatus {
            profile: Some("a".to_string()),
            running: true,
            session_ready: false,
            busy: false,
            game: None,
            game_state_known: false,
        }
    );

    fake.status_file(
        "open-console-1",
        "{\"profile\":null,\"running\":false,\"session_ready\":true}",
    );
    let err = rt.status(1, "inst-test").expect_err("missing busy");
    assert!(
        matches!(err, RuntimeError::InvalidStatusJson { console: 1, .. }),
        "{err}"
    );
    fake.status_file(
        "open-console-1",
        "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":\"yes\"}",
    );
    let err = rt.status(1, "inst-test").expect_err("invalid busy");
    assert!(
        matches!(err, RuntimeError::InvalidStatusJson { console: 1, .. }),
        "{err}"
    );
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":true}",
    );
    let status = rt.status(1, "inst-test").expect("busy status");
    assert!(status.busy);
}

#[test]
fn list_running_consoles_reads_labels_and_sorts() {
    let env = TestEnv::new();
    let (config, fake, _console, _profiles) = fixture(&env);
    let rt = runtime(config);
    fake.set("ps.out", "2\n1\n2\n\n");
    assert_eq!(rt.list_running_consoles().expect("list"), vec![1, 2]);
    let calls = fake.invocations();
    assert_eq!(
        calls[0],
        vec![
            "ps",
            "-a",
            "--filter",
            "label=open-console.console",
            "--format",
            "{{.Label \"open-console.console\"}}"
        ]
    );
}

#[test]
fn start_refuses_path_overlaps_and_user_home_without_podman() {
    let env = TestEnv::new();
    let (base, fake, console, profiles) = fixture(&env);
    let lib = base.library_steamapps.clone();
    fs::create_dir_all(&lib).unwrap();

    let mut overlap_profile = profiles.clone();
    overlap_profile[0].home = lib.clone();
    let rt = runtime(base.clone());
    let err = rt.start(&console, &overlap_profile).expect_err("overlap");
    assert!(matches!(err, RuntimeError::PathOverlap { .. }), "{err}");
    assert!(err.to_string().contains("overlap"), "{err}");
    assert!(fake.invocations().is_empty());

    let mut inside_lib = profiles.clone();
    inside_lib[0].home = lib.join("inside");
    fs::create_dir_all(&inside_lib[0].home).unwrap();
    let err = runtime(base.clone())
        .start(&console, &inside_lib)
        .expect_err("inside library");
    assert!(matches!(err, RuntimeError::PathOverlap { .. }), "{err}");
    assert!(fake.invocations().is_empty());

    let mut inside_data = profiles.clone();
    inside_data[0].home = base.data_dir.join("profiles/x");
    fs::create_dir_all(&inside_data[0].home).unwrap();
    let err = runtime(base.clone())
        .start(&console, &inside_data)
        .expect_err("inside data");
    assert!(matches!(err, RuntimeError::PathOverlap { .. }), "{err}");
    assert!(fake.invocations().is_empty());

    let config_dir = base.config_dir.clone();
    let mut in_config = profiles.clone();
    in_config[0].home = config_dir.join("profile-a");
    fs::create_dir_all(&in_config[0].home).unwrap();
    let err = runtime(base.clone())
        .start(&console, &in_config)
        .expect_err("inside config dir");
    assert!(matches!(err, RuntimeError::PathOverlap { .. }), "{err}");
    assert!(err.to_string().contains("config"), "{err}");
    assert!(fake.invocations().is_empty());

    let cfg_root = env.temp.path().join("cfg-root");
    let cfg_dir = cfg_root.join("open-console");
    fs::create_dir_all(&cfg_dir).unwrap();
    let mut config_parent = profiles.clone();
    config_parent[0].home = cfg_root;
    let mut with_cfg = base.clone();
    with_cfg.config_dir = cfg_dir;
    let err = runtime(with_cfg)
        .start(&console, &config_parent)
        .expect_err("contains config dir");
    assert!(matches!(err, RuntimeError::PathOverlap { .. }), "{err}");
    assert!(err.to_string().contains("config"), "{err}");
    assert!(fake.invocations().is_empty());

    let mut home_equal = base.clone();
    home_equal.user_home = profiles[0].home.clone();
    let err = runtime(home_equal)
        .start(&console, &profiles)
        .expect_err("equal user home");
    assert!(matches!(err, RuntimeError::PathOverlap { .. }), "{err}");
    assert!(err.to_string().contains("HOME"), "{err}");
    assert!(fake.invocations().is_empty());

    let mut home_above = base.clone();
    let parent = profiles[0].home.parent().unwrap().to_path_buf();
    home_above.user_home = profiles[0].home.clone();
    let mut above_profiles = profiles.clone();
    above_profiles[0].home = parent;
    let err = runtime(home_above)
        .start(&console, &above_profiles)
        .expect_err("above user home");
    assert!(matches!(err, RuntimeError::PathOverlap { .. }), "{err}");
    assert!(err.to_string().contains("HOME"), "{err}");
    assert!(fake.invocations().is_empty());
}

#[test]
fn start_skips_a_missing_profile_home() {
    let env = TestEnv::new();
    let (config, fake, console, profiles) = fixture(&env);
    let missing_profile = profiles[0].clone();
    fs::remove_dir_all(&missing_profile.home).unwrap();
    let rt = runtime(config);
    let started = rt
        .start(&console, &profiles)
        .expect("start skips missing home");
    assert_eq!(started.mounted_profiles, vec!["a".to_string()]);
    let run = fake
        .invocations()
        .into_iter()
        .find(|c| c.first().map(String::as_str) == Some("run"))
        .expect("run call");
    let text = run.join(" ");
    assert!(
        !text.contains(&format!("{}:", missing_profile.home.display())),
        "missing home must not be mounted: {text}"
    );
    let existing = profiles
        .iter()
        .find(|p| p.id != missing_profile.id)
        .unwrap();
    assert!(
        text.contains(&existing.home.display().to_string()),
        "{text}"
    );
    assert!(text.contains("open-console.profiles=a"), "{text}");
}

#[test]
fn list_running_consoles_reports_bad_labels_instead_of_failing() {
    let env = TestEnv::new();
    let (config, fake, _console, _profiles) = fixture(&env);
    let rt = runtime(config);
    fake.set("ps.out", "2\nnot-a-number\n1\n");
    let listed = rt.list_running_consoles_report().expect("list");
    assert_eq!(listed.consoles, vec![1, 2]);
    assert_eq!(listed.invalid_labels, vec!["not-a-number".to_string()]);
}

#[test]
fn pipe_readers_are_bounded_by_the_command_timeout() {
    let env = TestEnv::new();
    let (mut config, fake, console, profiles) = fixture(&env);
    config.command_timeout = Duration::from_millis(100);
    let rt = runtime(config);
    fake.set("image.orphan", "1");
    let started = Instant::now();
    let err = rt.start(&console, &profiles).expect_err("pipe timeout");
    assert!(matches!(err, RuntimeError::Timeout { .. }), "{err}");
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "pipe join was not bounded: {:?}",
        started.elapsed()
    );
}

#[test]
fn start_refuses_unowned_container_with_same_name_without_removing_it() {
    let env = TestEnv::new();
    let (config, fake, console, profiles) = fixture(&env);
    fake.create_container(
        "open-console-1",
        "foreign-id",
        &[
            ("open-console.console", "1"),
            ("open-console.version", env!("CARGO_PKG_VERSION")),
            ("open-console.profiles", "a,b"),
            ("open-console.instance", "other-instance"),
        ],
    );
    fake.set("run.rc", "125");
    fake.set("run.stderr", "Error: name is already in use\n");
    let rt = runtime(config);
    let err = rt.start(&console, &profiles).expect_err("name conflict");
    assert!(
        matches!(err, RuntimeError::ContainerConflict { console: 1, .. }),
        "{err}"
    );
    assert!(err.to_string().contains("refusing to touch"), "{err}");
    assert!(
        !fake
            .invocations()
            .iter()
            .any(|c| c.first().map(String::as_str) == Some("rm")),
        "unowned container was removed: {:?}",
        fake.invocations()
    );
    assert!(fake.control.join("containers/open-console-1").exists());
}

#[test]
fn start_records_instance_and_profiles_labels_and_stop_uses_the_id() {
    let env = TestEnv::new();
    let (config, fake, console, profiles) = fixture(&env);
    let rt = runtime(config);
    let started = rt.start(&console, &profiles).expect("start");
    assert_eq!(started.instance, "inst-test");
    let run = fake
        .invocations()
        .into_iter()
        .find(|c| c.first().map(String::as_str) == Some("run"))
        .expect("run call");
    assert!(
        run.contains(&"open-console.profiles=a,b".to_string()),
        "{run:?}"
    );
    assert!(
        run.contains(&"open-console.instance=inst-test".to_string()),
        "{run:?}"
    );

    fake.clear_log();
    rt.stop(1, "inst-test").expect("stop");
    let calls = fake.invocations();
    assert_eq!(calls[0], vec!["container", "inspect", "open-console-1"]);
    assert_eq!(calls[1], vec!["stop", "-t", "10", "id-open-console-1"]);
    assert!(!fake.control.join("containers/open-console-1").exists());
}

#[test]
fn stop_refuses_unowned_container_and_never_touches_it() {
    let env = TestEnv::new();
    let (config, fake, _console, _profiles) = fixture(&env);
    fake.create_container(
        "open-console-1",
        "foreign-id",
        &[
            ("open-console.console", "1"),
            ("open-console.version", env!("CARGO_PKG_VERSION")),
            ("open-console.profiles", "a,b"),
            ("open-console.instance", "other-instance"),
        ],
    );
    let rt = runtime(config);
    let err = rt.stop(1, "inst-test").expect_err("unowned");
    assert!(
        matches!(err, RuntimeError::ContainerConflict { console: 1, .. }),
        "{err}"
    );
    let calls = fake.invocations();
    assert_eq!(calls, vec![vec!["container", "inspect", "open-console-1"]]);
    assert!(fake.control.join("containers/open-console-1").exists());
}

#[test]
fn start_generates_unique_instance_labels() {
    let env = TestEnv::new();
    let (mut config, fake, console, profiles) = fixture(&env);
    config.instance_id = None;
    let rt = runtime(config);
    let first = rt.start(&console, &profiles).expect("start 1");
    assert!(!first.instance.is_empty());
    rt.stop(1, &first.instance).expect("stop 1");
    let second = rt.start(&console, &profiles).expect("start 2");
    assert!(!second.instance.is_empty());
    assert_ne!(first.instance, second.instance);
    let instances: Vec<String> = fake
        .invocations()
        .into_iter()
        .filter(|c| c.first().map(String::as_str) == Some("run"))
        .flat_map(|c| {
            c.windows(2)
                .filter(|w| w[0] == "--label" && w[1].starts_with("open-console.instance="))
                .map(|w| w[1].clone())
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(instances.len(), 2, "{instances:?}");
    assert_ne!(instances[0], instances[1]);
}

#[test]
fn stop_accepts_old_version_and_contract_labels() {
    let env = TestEnv::new();
    let (config, fake, _console, _profiles) = fixture(&env);
    fake.create_container(
        "open-console-1",
        "old-id",
        &[
            ("open-console.console", "1"),
            ("open-console.version", "0.0.1-old"),
            ("open-console.contract", "999"),
            ("open-console.profiles", "a,b"),
            ("open-console.instance", "inst-test"),
        ],
    );
    let rt = runtime(config);
    rt.stop(1, "inst-test")
        .expect("ownership ignores version/contract");
    assert!(!fake.control.join("containers/open-console-1").exists());
}

#[test]
fn stop_removes_a_stopped_leftover_by_id_without_stop_command() {
    let env = TestEnv::new();
    let (config, fake, _console, _profiles) = fixture(&env);
    fake.create_stopped_container(
        "open-console-1",
        "stopped-id",
        &[
            ("open-console.console", "1"),
            ("open-console.version", env!("CARGO_PKG_VERSION")),
            ("open-console.contract", "4"),
            ("open-console.profiles", "a,b"),
            ("open-console.instance", "inst-test"),
        ],
    );
    let rt = runtime(config);
    rt.stop(1, "inst-test").expect("remove stopped leftover");
    let calls = fake.invocations();
    assert_eq!(calls[0], vec!["container", "inspect", "open-console-1"]);
    assert_eq!(calls[1], vec!["rm", "-f", "stopped-id"]);
    assert!(
        !calls
            .iter()
            .any(|c| c.first().map(String::as_str) == Some("stop")),
        "{calls:?}"
    );
    assert!(!fake.control.join("containers/open-console-1").exists());
}

#[test]
fn run_timeout_keeps_instance_pending_when_container_has_not_appeared() {
    let env = TestEnv::new();
    let (mut config, fake, console, profiles) = fixture(&env);
    config.command_timeout = Duration::from_millis(100);
    let rt = runtime(config);
    fake.set("run.sleep", "5");
    let err = rt.start(&console, &profiles).expect_err("run timeout");
    match err {
        RuntimeError::RunPending {
            console: 1,
            instance,
            mounted_profiles,
            ..
        } => {
            assert!(!instance.is_empty());
            assert_eq!(mounted_profiles, vec!["a".to_string(), "b".to_string()]);
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(
        !fake
            .invocations()
            .iter()
            .any(|c| c.first().map(String::as_str) == Some("rm")),
        "no container existed to remove"
    );
}

#[test]
fn absence_is_only_confirmed_by_container_exists_exit_one() {
    let env = TestEnv::new();
    let (config, fake, _console, _profiles) = fixture(&env);
    fake.create_container(
        "open-console-1",
        "id-open-console-1",
        &[
            ("open-console.console", "1"),
            ("open-console.version", env!("CARGO_PKG_VERSION")),
            ("open-console.contract", "4"),
            ("open-console.profiles", "a,b"),
            ("open-console.instance", "inst-test"),
        ],
    );
    fake.set("container-inspect.rc", "125");
    fake.set(
        "container-inspect.stderr",
        "Error: no such container: open-console-1\n",
    );
    let rt = runtime(config);
    let err = rt
        .stop(1, "inst-test")
        .expect_err("inspect error is uncertain");
    assert!(
        matches!(err, RuntimeError::StopUnconfirmed { console: 1, .. }),
        "{err}"
    );
    assert!(fake.control.join("containers/open-console-1").exists());
    assert!(
        !fake
            .invocations()
            .iter()
            .any(|c| matches!(c.first().map(String::as_str), Some("stop") | Some("rm"))),
        "must not touch on uncertain inspect"
    );
    fake.clear("container-inspect.rc");
    fake.clear("container-inspect.stderr");

    // Missing container with container-exists error is uncertain, not gone.
    let env2 = TestEnv::new();
    let (config2, fake2, _c2, _p2) = fixture(&env2);
    fake2.set("container-exists.rc", "125");
    let rt2 = runtime(config2);
    let err = rt2
        .stop(1, "inst-test")
        .expect_err("exists error is uncertain");
    assert!(
        matches!(err, RuntimeError::StopUnconfirmed { console: 1, .. }),
        "{err}"
    );
    fake2.clear("container-exists.rc");
    rt2.stop(1, "inst-test")
        .expect("container-exists exit 1 confirms absence");
}

#[test]
fn console_api_dir_is_created_at_0700_before_the_container_starts_and_mounted_read_only() {
    let env = TestEnv::new();
    let (config, fake, console, profiles) = fixture(&env);
    let runtime_dir = config.runtime_dir.clone();
    let api_dir = runtime_dir.join("consoles").join("1");
    let rt = runtime(config);
    fake.set("image.gate", "1");
    let handle = thread::spawn(move || rt.start(&console, &profiles));
    let started = fake.control.join("image.started");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !started.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(started.exists(), "image probe did not start");
    assert_eq!(
        mode(&api_dir),
        0o700,
        "api dir must exist before podman run"
    );
    fake.clear("image.gate");
    handle.join().unwrap().expect("start");
    let run = fake
        .invocations()
        .into_iter()
        .find(|call| call.first().map(String::as_str) == Some("run"))
        .expect("run invocation");
    let mount = format!("{}:/run/oc-api:ro", api_dir.display());
    assert!(run.contains(&mount), "{run:?}");
    let contract = run
        .iter()
        .find(|arg| arg.starts_with("open-console.contract="))
        .expect("contract label");
    assert_eq!(contract, "open-console.contract=4");
}

#[test]
fn default_stop_timeouts_leave_clear_margins_for_graceful_shutdown() {
    let env = TestEnv::new();
    let defaults = env.with_process_env(RuntimeConfig::default);
    assert!(defaults.data_dir.starts_with(env.temp.path()));
    assert!(defaults.config_dir.starts_with(env.temp.path()));
    assert!(defaults.runtime_dir.starts_with(env.temp.path()));
    assert_eq!(defaults.user_home, env.home);
    assert_eq!(DEFAULT_CONTAINER_STOP_TIMEOUT_SECS, 105);
    assert_eq!(
        defaults.container_stop_timeout_secs,
        DEFAULT_CONTAINER_STOP_TIMEOUT_SECS
    );
    assert_eq!(
        defaults.command_timeout,
        Duration::from_secs(DEFAULT_COMMAND_TIMEOUT_SECS)
    );
    assert_eq!(
        defaults.container_gone_timeout,
        Duration::from_secs(DEFAULT_CONTAINER_GONE_TIMEOUT_SECS)
    );
    assert_eq!(DEFAULT_CLOSE_GAME_TIMEOUT_SECS, 10);
    assert_eq!(IMAGE_CLIENT_CLOSE_TIMEOUT_SECS, 60);
    assert_eq!(IMAGE_CLIENT_ESCALATION_SECS, 6);
    assert_eq!(IMAGE_PROFILE_STOP_DEFAULT_TIMEOUT_SECS, 70);
    assert_eq!(IMAGE_LOCK_WAIT_SECS, 80);
    assert_eq!(IMAGE_ROOT_STOP_OUTER_TIMEOUT_SECS, 90);
    assert_eq!(DEFAULT_PROFILE_STOP_TIMEOUT_SECS, 100);
    assert_eq!(DEFAULT_COMMAND_TIMEOUT_SECS, 115);
    assert_eq!(
        defaults.close_game_command_timeout,
        Duration::from_secs(DEFAULT_CLOSE_GAME_COMMAND_TIMEOUT_SECS)
    );
    // Each outer layer must outlast the inner one:
    const {
        // image client close < oc-profile stop default < lock wait < root stop
        // outer < ocd profile stop exec < podman stop -t < console stop command.
        assert!(
            IMAGE_CLIENT_CLOSE_TIMEOUT_SECS + IMAGE_CLIENT_ESCALATION_SECS
                < IMAGE_PROFILE_STOP_DEFAULT_TIMEOUT_SECS,
            "profile stop default must outlast the client close plus its escalation"
        );
        assert!(
            IMAGE_PROFILE_STOP_DEFAULT_TIMEOUT_SECS < IMAGE_LOCK_WAIT_SECS,
            "the helper lock wait must outlast a full profile stop"
        );
        assert!(
            IMAGE_LOCK_WAIT_SECS < IMAGE_ROOT_STOP_OUTER_TIMEOUT_SECS,
            "the root stop outer bound must outlast the helper lock wait"
        );
        assert!(
            IMAGE_ROOT_STOP_OUTER_TIMEOUT_SECS < DEFAULT_PROFILE_STOP_TIMEOUT_SECS,
            "ocd's profile stop/release/switch exec limit must outlast the image"
        );
        assert!(
            IMAGE_ROOT_STOP_OUTER_TIMEOUT_SECS < DEFAULT_CONTAINER_STOP_TIMEOUT_SECS,
            "podman stop -t must outlast the image's root stop outer bound"
        );
        assert!(
            DEFAULT_CONTAINER_STOP_TIMEOUT_SECS < DEFAULT_COMMAND_TIMEOUT_SECS,
            "the console stop command limit must outlast podman stop -t"
        );
        assert!(
            DEFAULT_CLOSE_GAME_TIMEOUT_SECS
                + IMAGE_CLIENT_CLOSE_TIMEOUT_SECS
                + IMAGE_CLIENT_ESCALATION_SECS
                < DEFAULT_CLOSE_GAME_COMMAND_TIMEOUT_SECS,
            "close-game exec limit must fit the game wait, client close and escalation"
        );
        assert!(
            DEFAULT_CLOSE_GAME_COMMAND_TIMEOUT_SECS < 100,
            "launcher close-game budget is 100 s"
        );
        assert!(
            DEFAULT_PROFILE_STOP_TIMEOUT_SECS < 120 && DEFAULT_COMMAND_TIMEOUT_SECS < 120,
            "ocd release must answer within the launcher's 120 s budget"
        );
        assert!(
            DEFAULT_COMMAND_TIMEOUT_SECS < 130,
            "console stop and release stay below the launcher's 130 s budget"
        );
    };
}

#[test]
fn stop_waits_for_unknown_container_states_instead_of_removing_by_id() {
    for status in [
        "stopping",
        "removing",
        "paused",
        "restarting",
        "initialized",
    ] {
        let env = TestEnv::new();
        let (config, fake, _console, _profiles) = fixture(&env);
        let rt = runtime(config);
        fake.add_container("open-console-1");
        fake.set_container_status("open-console-1", status);
        rt.stop(1, "inst-test")
            .expect("unknown state stops gracefully");
        let calls = fake.invocations();
        assert_eq!(
            calls[0],
            vec!["container", "inspect", "open-console-1"],
            "{status}"
        );
        assert!(
            calls
                .iter()
                .any(|call| call == &vec!["stop", "-t", "10", "id-open-console-1"]),
            "{status}: expected podman stop, got {calls:?}"
        );
        assert!(
            !calls
                .iter()
                .any(|call| call.first().map(String::as_str) == Some("rm")),
            "{status}: must not remove by id before stop finishes: {calls:?}"
        );
        assert!(!fake.control.join("containers/open-console-1").exists());
    }
}

#[test]
fn cleanup_after_failed_start_refuses_unknown_container_states() {
    let env = TestEnv::new();
    let (config, fake, console, profiles) = fixture(&env);
    let rt = runtime(config);
    fake.set("run.prebuild", "1");
    fake.set("run.rc", "1");
    fake.set("run.status", "stopping");
    let err = rt
        .start(&console, &profiles)
        .expect_err("unknown container is not removed");
    assert!(
        matches!(err, RuntimeError::ContainerNotRemoved { console: 1, .. }),
        "{err}"
    );
    let calls = fake.invocations();
    assert!(
        !calls
            .iter()
            .any(|call| call.first().map(String::as_str) == Some("rm")),
        "failed-start cleanup removed a stopping container: {calls:?}"
    );
    assert!(fake.control.join("containers/open-console-1").exists());
    assert_eq!(
        fs::read_to_string(fake.control.join("containers/open-console-1/status"))
            .unwrap()
            .trim(),
        "stopping"
    );
}

#[test]
fn start_refuses_image_with_wrong_or_missing_contract_and_says_what_to_rebuild() {
    for label in ["2", ""] {
        let env = TestEnv::new();
        let (config, fake, console, profiles) = fixture(&env);
        fake.set("image.contract", label);
        let rt = runtime(config);
        let err = rt
            .start(&console, &profiles)
            .expect_err("contract mismatch");
        let text = err.to_string();
        assert!(text.contains("contract"), "{text}");
        assert!(text.contains("rebuild"), "{text}");
        assert!(
            !fake
                .invocations()
                .iter()
                .any(|c| c.first().map(String::as_str) == Some("run")),
            "container must not start with a mismatched image"
        );
    }
}

#[test]
fn close_game_uses_its_own_bounded_timeout_and_status_accepts_stage_fields() {
    let env = TestEnv::new();
    let (mut config, fake, _console, _profiles) = fixture(&env);
    config.close_game_command_timeout = Duration::from_millis(100);
    let rt = runtime(config);
    fake.add_container("open-console-1");
    fake.set("oc-profile.close-game.sleep", "5");
    let start = Instant::now();
    let err = rt
        .exec_close_game(1, "inst-test", DEFAULT_CLOSE_GAME_TIMEOUT_SECS)
        .expect_err("close-game must time out on its own limit");
    assert!(matches!(err, RuntimeError::Timeout { .. }), "{err}");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "close-game did not honor its own timeout: {:?}",
        start.elapsed()
    );
    fake.clear("oc-profile.close-game.sleep");

    fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false,"game_state_known":true,"game":{"source":"steam","id":"100","state":"closing","stage":"closing_client","progress":40}}"#,
    );
    let status = rt.status(1, "inst-test").expect("status with stage");
    let game = status.game.expect("game status");
    assert_eq!(game.stage, Some(serde_json::json!("closing_client")));
    assert_eq!(game.progress, Some(serde_json::json!(40)));
    fake.status_file(
        "open-console-1",
        r#"{"profile":"a","running":true,"session_ready":true,"busy":false,"game_state_known":true,"game":{"source":"steam","id":"100","state":"closing"}}"#,
    );
    let status = rt.status(1, "inst-test").expect("status without stage");
    assert!(status.game.expect("game status").stage.is_none());
}
