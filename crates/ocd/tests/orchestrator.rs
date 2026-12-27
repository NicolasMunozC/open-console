mod common;

use common::{FakePodman, TestEnv};
use ocd::{
    Config, Console, GameSource, HeldProfile, LibraryAccess, LibraryConfig, LibraryWarning,
    OcdError, Orchestrator, OrchestratorError, PodmanRuntime, PortProbe, Profile, ProfileState,
    RebuildConflict, RecheckOutcome, RegistryError, RuntimeConfig, RuntimeError, SessionRegistry,
    SessionState,
};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

struct FreeProbe;
impl PortProbe for FreeProbe {
    fn first_busy_port(&self, _base: u16) -> Result<Option<u16>, OcdError> {
        Ok(None)
    }
}

fn write_manifest(library: &std::path::Path, appid: u32, name: &str, build: u64, flags: u64) {
    fs::write(
        library.join(format!("appmanifest_{appid}.acf")),
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\"{appid}\"\n\t\"name\"\t\"{name}\"\n\t\"installdir\"\t\"{name}\"\n\t\"buildid\"\t\"{build}\"\n\t\"SizeOnDisk\"\t\"1\"\n\t\"StateFlags\"\t\"{flags}\"\n}}\n"
        ),
    )
    .unwrap();
}

struct Fixture {
    fake: FakePodman,
    config: Config,
    runtime_config: RuntimeConfig,
}

fn fixture(env: &TestEnv, command_timeout: Duration) -> Fixture {
    let fake = FakePodman::new(env.temp.path());
    let library = env.temp.path().join("steamapps");
    fs::create_dir_all(&library).unwrap();
    write_manifest(&library, 100, "FakeGame", 10, 4);
    let hostdev = env.temp.path().join("hostdev");
    fs::create_dir_all(hostdev.join("input")).unwrap();
    let uhid = env.temp.path().join("uhid");
    fs::write(&uhid, "").unwrap();
    let passwd = env.temp.path().join("passwd");
    fs::write(&passwd, "tester:x:1000:1000:Test:/tmp:/bin/sh\n").unwrap();
    let config_dir = env.temp.path().join("config-dir");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        env.temp.path().join("group"),
        "oc-console-1:x:102010:\noc-console-2:x:102011:\noc-console-3:x:102012:\n",
    )
    .unwrap();
    fs::write(env.temp.path().join("subgid"), "tester:100000:65536\n").unwrap();
    let profiles = vec![
        Profile {
            id: "a".to_string(),
            name: "A".to_string(),
            home: env.profile_home("a"),
            prepare: None,
        },
        Profile {
            id: "b".to_string(),
            name: "B".to_string(),
            home: env.profile_home("b"),
            prepare: None,
        },
    ];
    let consoles = vec![
        Console {
            index: 1,
            name: "Open Console 1".to_string(),
            port: 28989,
        },
        Console {
            index: 2,
            name: "Open Console 2".to_string(),
            port: 29089,
        },
        Console {
            index: 3,
            name: "Open Console 3".to_string(),
            port: 29189,
        },
    ];
    let config = Config {
        profiles,
        consoles,
        games: Vec::new(),
        invalid_games: Vec::new(),
        library: LibraryConfig {
            steamapps: Some(library.clone()),
        },
        discovery: Default::default(),
        prepare: Default::default(),
    };
    let runtime_config = RuntimeConfig {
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
        lib32_binds: Some(Vec::new()),
        command_timeout,
        start_timeout: Duration::from_secs(2),
        poll_interval: Duration::from_millis(10),
        container_stop_timeout_secs: 10,
        container_gone_timeout: Duration::from_millis(200),
        logs_tail_lines: 20,
        container_name_prefix: "open-console-".to_string(),
        runtime_dir: env.temp.path().join("runtime").join("open-console"),
        timezone: None,
    };
    Fixture {
        fake,
        config,
        runtime_config,
    }
}

fn raw_orchestrator(f: Fixture) -> (Orchestrator, FakePodman) {
    let fake = fake_clone(&f.fake);
    let orch = Orchestrator::new(
        f.config,
        PodmanRuntime::new(f.runtime_config, Box::new(FreeProbe)),
    );
    (orch, fake)
}

fn orchestrator(f: Fixture) -> (Orchestrator, FakePodman) {
    let (orch, fake) = raw_orchestrator(f);
    orch.rebuild().expect("initial rebuild");
    (orch, fake)
}

fn fake_clone(fake: &FakePodman) -> FakePodman {
    FakePodman {
        control: fake.control.clone(),
        log: fake.log.clone(),
        script: fake.script.clone(),
    }
}

fn session_state(orch: &Orchestrator, console: u32) -> SessionState {
    orch.snapshot()
        .sessions
        .into_iter()
        .find(|entry| entry.console == console)
        .expect("console in snapshot")
        .state
}

fn profile_state(orch: &Orchestrator, profile: &str) -> ProfileState {
    orch.snapshot()
        .profiles
        .into_iter()
        .find(|entry| entry.profile == profile)
        .expect("profile in snapshot")
        .state
}

fn profile_state_raw(reg: &SessionRegistry, profile: &str) -> ProfileState {
    reg.snapshot()
        .profiles
        .into_iter()
        .find(|entry| entry.profile == profile)
        .expect("profile in snapshot")
        .state
}

fn wait_for_file(path: &std::path::Path) {
    for _ in 0..400 {
        if path.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("file did not appear: {}", path.display());
}

fn library_manifest_text(appid: u32, name: &str, build: u64, flags: u64) -> String {
    format!(
        "\"AppState\"\n{{\n\t\"appid\"\t\"{appid}\"\n\t\"name\"\t\"{name}\"\n\t\"installdir\"\t\"{name}\"\n\t\"buildid\"\t\"{build}\"\n\t\"SizeOnDisk\"\t\"1\"\n\t\"StateFlags\"\t\"{flags}\"\n}}\n"
    )
}

fn held(profile: &str, access: LibraryAccess) -> HeldProfile {
    HeldProfile {
        profile: profile.to_string(),
        access,
    }
}

fn library_manifest(env: &TestEnv, build: u64, flags: u64) {
    write_manifest(
        &env.temp.path().join("steamapps"),
        100,
        "FakeGame",
        build,
        flags,
    );
}

#[test]
fn start_refuses_second_and_stop_really_stops() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));

    orch.start_console(1).expect("start");
    assert_eq!(orch.running_consoles(), vec![1]);
    fake.clear_log();
    let err = orch.start_console(1).expect_err("second start");
    assert_eq!(err, OrchestratorError::ConsoleAlreadyRunning { console: 1 });
    assert!(fake.invocations().is_empty(), "refusal must not run podman");

    let err = orch.start_console(99).expect_err("unknown console");
    assert_eq!(err, OrchestratorError::UnknownConsole { console: 99 });
    assert!(fake.invocations().is_empty());

    orch.stop_console(1).expect("stop");
    assert!(orch.running_consoles().is_empty());
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    let calls = fake.invocations();
    assert_eq!(calls[0], vec!["container", "inspect", "open-console-1"]);
    assert_eq!(calls[1], vec!["stop", "-t", "10", "id-open-console-1"]);

    fake.clear_log();
    orch.start_console(1).expect("start again after stop");
    assert_eq!(orch.running_consoles(), vec![1]);
}

#[test]
fn pick_release_and_refusals_map_to_registry() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start 1");
    orch.start_console(2).expect("start 2");
    fake.clear_log();

    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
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
            ]
        ]
    );

    fake.clear_log();
    let err = orch
        .pick(1, "b", LibraryAccess::Play)
        .expect_err("console already active");
    assert_eq!(
        err,
        OrchestratorError::Registry(RegistryError::ConsoleNotIdle { console: 1 })
    );
    let err = orch
        .pick(2, "a", LibraryAccess::Play)
        .expect_err("profile in use");
    assert_eq!(
        err,
        OrchestratorError::Registry(RegistryError::ProfileInUse {
            profile: "a".to_string(),
            console: 1
        })
    );
    let err = orch
        .pick(2, "ghost", LibraryAccess::Play)
        .expect_err("unknown profile");
    assert_eq!(
        err,
        OrchestratorError::Registry(RegistryError::UnknownProfile {
            profile: "ghost".to_string()
        })
    );
    assert!(
        fake.invocations().is_empty(),
        "registry refusals run no podman"
    );

    fake.clear_log();
    orch.release(1).expect("release");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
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
                "stop",
                "--timeout",
                "20"
            ]
        ]
    );

    fake.clear_log();
    let err = orch.release(1).expect_err("not active");
    assert_eq!(
        err,
        OrchestratorError::Registry(RegistryError::ConsoleNotActive { console: 1 })
    );
    assert!(fake.invocations().is_empty());

    fake.clear_log();
    let err = orch
        .pick(3, "a", LibraryAccess::Play)
        .expect_err("not running");
    assert_eq!(err, OrchestratorError::ConsoleNotRunning { console: 3 });
    assert!(fake.invocations().is_empty());
}

#[test]
fn update_is_refused_without_reserving_or_running_podman() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    fake.clear_log();

    let err = orch
        .pick(1, "a", LibraryAccess::Update)
        .expect_err("update unavailable");
    assert_eq!(err, OrchestratorError::UpdateNotAvailable);
    assert!(err.to_string().contains("not available yet"), "{err}");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert!(fake.invocations().is_empty());

    orch.pick(1, "a", LibraryAccess::Play).expect("pick play");
    fake.clear_log();
    let err = orch
        .switch(1, "b", LibraryAccess::Update)
        .expect_err("update unavailable");
    assert_eq!(err, OrchestratorError::UpdateNotAvailable);
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );
    assert_eq!(profile_state(&orch, "b"), ProfileState::Free);
    assert!(fake.invocations().is_empty());
}

#[test]
fn pick_failures_return_to_idle_only_when_cleanup_is_confirmed() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");

    for code in [2, 3, 4] {
        fake.set("oc-profile.pick.rc", &code.to_string());
        fake.set(
            "oc-profile.pick.stderr",
            &format!("[oc-profile] confirmed-{code}\n"),
        );
        let err = orch
            .pick(1, "a", LibraryAccess::Play)
            .expect_err("confirmed failure");
        assert!(
            matches!(err, OrchestratorError::Runtime(RuntimeError::Helper { .. })),
            "{err}"
        );
        assert_eq!(session_state(&orch, 1), SessionState::Idle, "code {code}");
        assert_eq!(profile_state(&orch, "a"), ProfileState::Free, "code {code}");
    }

    fake.set("oc-profile.pick.rc", "5");
    fake.set("oc-profile.pick.stderr", "[oc-profile] stray state\n");
    let err = orch
        .pick(1, "a", LibraryAccess::Play)
        .expect_err("stray state");
    assert!(
        matches!(err, OrchestratorError::Runtime(RuntimeError::Helper { .. })),
        "{err}"
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StartFailed(held("a", LibraryAccess::Play))
    );
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );

    fake.clear("oc-profile.pick.rc");
    fake.clear("oc-profile.pick.stderr");
    orch.release(1).expect("release retry after stray state");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
}

#[test]
fn pick_timeout_drops_ticket_with_short_command_timeout() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_millis(100)));
    orch.start_console(1).expect("start");
    fake.set("oc-profile.pick.sleep", "5");
    let err = orch.pick(1, "a", LibraryAccess::Play).expect_err("timeout");
    assert!(
        matches!(
            err,
            OrchestratorError::Runtime(RuntimeError::Timeout { .. })
        ),
        "{err}"
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StartFailed(held("a", LibraryAccess::Play))
    );
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );
    fake.clear("oc-profile.pick.sleep");
    orch.release(1).expect("release retry");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
}

#[test]
fn switch_stops_old_then_picks_new_and_fails_closed_on_uncertainty() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick a");
    fake.clear_log();

    orch.switch(1, "b", LibraryAccess::Play).expect("switch b");
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("b", LibraryAccess::Play))
    );
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert_eq!(
        profile_state(&orch, "b"),
        ProfileState::InUse { console: 1 }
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
                "pick",
                "b"
            ],
        ]
    );

    fake.set("oc-profile.pick.rc", "4");
    let err = orch
        .switch(1, "a", LibraryAccess::Play)
        .expect_err("new pick confirmed failure");
    assert!(
        matches!(err, OrchestratorError::Runtime(RuntimeError::Helper { .. })),
        "{err}"
    );
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert_eq!(profile_state(&orch, "b"), ProfileState::Free);

    fake.clear("oc-profile.pick.rc");
    orch.pick(1, "a", LibraryAccess::Play)
        .expect("pick a again");
    fake.set("oc-profile.pick.rc", "5");
    let err = orch
        .switch(1, "b", LibraryAccess::Play)
        .expect_err("new pick uncertain");
    assert!(
        matches!(err, OrchestratorError::Runtime(RuntimeError::Helper { .. })),
        "{err}"
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StartFailed(held("b", LibraryAccess::Play))
    );
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert_eq!(
        profile_state(&orch, "b"),
        ProfileState::InUse { console: 1 }
    );
    fake.clear("oc-profile.pick.rc");
    orch.release(1).expect("release retry");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);

    orch.pick(1, "a", LibraryAccess::Play).expect("pick a");
    fake.set("oc-profile.stop.rc", "5");
    let err = orch
        .switch(1, "b", LibraryAccess::Play)
        .expect_err("old stop failed");
    assert!(
        matches!(err, OrchestratorError::Runtime(RuntimeError::Helper { .. })),
        "{err}"
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );
    assert_eq!(profile_state(&orch, "b"), ProfileState::Free);
    fake.clear("oc-profile.stop.rc");
    orch.release(1).expect("release after failed switch stop");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
}

#[test]
fn release_failure_fails_closed_and_can_be_retried() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");

    fake.set("oc-profile.stop.rc", "5");
    let err = orch.release(1).expect_err("stop failed");
    assert!(
        matches!(err, OrchestratorError::Runtime(RuntimeError::Helper { .. })),
        "{err}"
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );
    fake.clear("oc-profile.stop.rc");
    orch.release(1).expect("retry");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
}

#[test]
fn stop_console_releases_profile_only_after_container_is_confirmed_gone() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.set("stop.keep", "1");
    fake.set("rm.keep", "1");

    let err = orch.stop_console(1).expect_err("container remains");
    assert!(
        matches!(
            err,
            OrchestratorError::Runtime(RuntimeError::StopUnconfirmed { console: 1, .. })
        ),
        "{err}"
    );
    assert!(
        err.to_string().contains("remains marked as running"),
        "{err}"
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );
    assert_eq!(orch.running_consoles(), vec![1]);
    fake.clear_log();
    let err = orch.start_console(1).expect_err("still running");
    assert_eq!(err, OrchestratorError::ConsoleAlreadyRunning { console: 1 });
    assert!(fake.invocations().is_empty());

    fake.clear("stop.keep");
    fake.clear("rm.keep");
    orch.stop_console(1).expect("stop retry");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert!(orch.running_consoles().is_empty());

    fake.clear_log();
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.remove_container("open-console-1");
    orch.stop_console(1).expect("vanished container is gone");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert!(orch.running_consoles().is_empty());
}

#[test]
fn launch_requires_active_profile_and_takes_a_source_type() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    fake.clear_log();
    let err = orch
        .launch(1, GameSource::Steam, "100")
        .expect_err("not active");
    assert_eq!(err, OrchestratorError::LaunchRequiresActive { console: 1 });
    assert!(fake.invocations().is_empty());

    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.clear_log();
    orch.launch(1, GameSource::Steam, "100").expect("launch");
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
                "launch",
                "steam",
                "100"
            ]
        ]
    );
}

#[test]
fn rebuild_marks_unreadable_consoles_fail_closed_and_reconciles_vanished() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n2\n3\n4\n");
    fake.add_container("open-console-1");
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":false}\n",
    );
    fake.add_container("open-console-2");
    fake.status_file(
        "open-console-2",
        "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    fake.add_container("open-console-3");
    fake.status_file("open-console-3", "garbage json\n");

    let report = orch.rebuild().expect("rebuild");
    assert!(report.vanished.contains(&4), "{report:?}");
    assert!(report.unreadable.contains(&3), "{report:?}");
    assert_eq!(orch.running_consoles(), vec![1, 2, 3]);
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );
    assert_eq!(session_state(&orch, 2), SessionState::Idle);
    assert_eq!(session_state(&orch, 3), SessionState::Unknown);
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );

    fake.clear_log();
    let err = orch
        .pick(3, "b", LibraryAccess::Play)
        .expect_err("unknown console must not look free");
    assert_eq!(
        err,
        OrchestratorError::Registry(RegistryError::ConsoleNotIdle { console: 3 })
    );
    assert!(fake.invocations().is_empty());
    assert_eq!(
        profile_state(&orch, "b"),
        ProfileState::Unknown { console: 3 }
    );

    orch.stop_console(3)
        .expect("stop clears unreadable console");
    assert_eq!(session_state(&orch, 3), SessionState::Idle);
    assert_eq!(orch.running_consoles(), vec![1, 2]);
}

#[test]
fn rebuild_reconciles_a_container_that_vanished_on_its_own() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    let report = orch.rebuild().expect("rebuild");
    assert_eq!(report.vanished, vec![1]);
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert!(orch.running_consoles().is_empty());
}

#[test]
fn library_changes_are_reported_as_warnings_while_mounted() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    library_manifest(&env, 99, 4);
    assert!(orch.check_library_changes().is_empty());
    library_manifest(&env, 10, 4);

    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    assert!(orch.check_library_changes().is_empty());

    library_manifest(&env, 20, 6);
    let warnings = orch.check_library_changes();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let warning = match &warnings[0] {
        LibraryWarning::Changed(warning) => warning,
        other => panic!("expected change warning: {other:?}"),
    };
    assert_eq!(warning.console, 1);
    assert_eq!(warning.appid, 100);
    assert_eq!(warning.name, "FakeGame");
    assert_eq!(warning.old_build_id, Some(10));
    assert_eq!(warning.new_build_id, Some(20));
    assert_eq!(warning.old_state_flags, Some(4));
    assert_eq!(warning.new_state_flags, Some(6));
    assert!(warning.to_string().contains("FakeGame"), "{warning}");

    // Warnings never block and the baseline stays from the pick.
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );
    fake.clear_log();
    orch.launch(1, GameSource::Steam, "100")
        .expect("still launches");
    assert_eq!(orch.check_library_changes().len(), 1);

    orch.release(1).expect("release");
    assert!(orch.check_library_changes().is_empty());

    orch.pick(1, "a", LibraryAccess::Play).expect("pick again");
    library_manifest(&env, 20, 4);
    let warnings = orch.check_library_changes();
    assert_eq!(warnings.len(), 1);
    let warning = match &warnings[0] {
        LibraryWarning::Changed(warning) => warning,
        other => panic!("expected change warning: {other:?}"),
    };
    assert_eq!(warning.old_build_id, Some(20));
    assert_eq!(warning.new_build_id, Some(20));
    assert_eq!(warning.old_state_flags, Some(6));
    assert_eq!(warning.new_state_flags, Some(4));
}

#[test]
fn concurrent_operations_on_one_console_stay_consistent() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    let orch = Arc::new(orch);
    orch.start_console(1).expect("start");
    fake.clear_log();

    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for profile in ["a", "b"] {
        let orch = Arc::clone(&orch);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            orch.pick(1, profile, LibraryAccess::Play)
        }));
    }
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("thread"))
        .collect();
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    assert_eq!(ok_count, 1, "results: {results:?}");
    for result in &results {
        if let Err(err) = result {
            assert_eq!(
                *err,
                OrchestratorError::Registry(RegistryError::ConsoleNotIdle { console: 1 })
            );
        }
    }
    let active = session_state(&orch, 1);
    let active_profile = match &active {
        SessionState::Active(held) => held.profile.clone(),
        other => panic!("expected active, got {other:?}"),
    };
    assert_eq!(
        profile_state(&orch, &active_profile),
        ProfileState::InUse { console: 1 }
    );
    let other = if active_profile == "a" { "b" } else { "a" };
    assert_eq!(profile_state(&orch, other), ProfileState::Free);
    let pick_calls = fake
        .invocations()
        .into_iter()
        .filter(|c| c.len() >= 7 && c[5] == "pick")
        .count();
    assert_eq!(pick_calls, 1, "only one pick reached podman");

    fake.clear_log();
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let orch = Arc::clone(&orch);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            orch.start_console(2)
        }));
    }
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("thread"))
        .collect();
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(
                r,
                Err(OrchestratorError::ConsoleAlreadyRunning { console: 2 })
            ))
            .count(),
        1,
        "{results:?}"
    );
    let run_count = fake
        .invocations()
        .into_iter()
        .filter(|c| {
            c.first().map(String::as_str) == Some("run")
                && c.contains(&"open-console-2".to_string())
        })
        .count();
    assert_eq!(run_count, 1, "only one run reached podman");
}

#[test]
fn registry_unknown_state_is_fail_closed_for_library_and_releasable() {
    let config = Config {
        profiles: vec![Profile {
            id: "a".to_string(),
            name: "A".to_string(),
            home: PathBuf::from("/home/example/a"),
            prepare: None,
        }],
        consoles: vec![
            Console {
                index: 1,
                name: "One".to_string(),
                port: 28989,
            },
            Console {
                index: 2,
                name: "Two".to_string(),
                port: 29089,
            },
        ],
        games: Vec::new(),
        invalid_games: Vec::new(),
        library: LibraryConfig::default(),
        discovery: Default::default(),
        prepare: Default::default(),
    };
    let reg = SessionRegistry::new(&config);
    let conflicts = reg.rebuild_with_unreadable(Vec::new(), vec![1]);
    assert_eq!(
        conflicts,
        vec![ocd::RebuildConflict::UnreadableConsole { console: 1 }]
    );
    assert_eq!(reg.snapshot().sessions[0].state, SessionState::Unknown);
    assert_eq!(
        reg.begin_pick(1, "a", LibraryAccess::Play).err().unwrap(),
        RegistryError::ConsoleNotIdle { console: 1 }
    );
    // An unreadable console might hold any profile, so another console is
    // refused for every profile (fail closed).
    assert_eq!(
        reg.begin_pick(2, "a", LibraryAccess::Play).err().unwrap(),
        RegistryError::ProfileMayBeInUse {
            profile: "a".to_string(),
            console: 1
        }
    );
    assert_eq!(
        profile_state_raw(&reg, "a"),
        ProfileState::Unknown { console: 1 }
    );
    let release = reg.begin_release(1).expect("unknown can be released");
    assert_eq!(
        reg.snapshot().sessions[0].state,
        SessionState::Stopping { held: Vec::new() }
    );
    drop(release);
    assert_eq!(reg.snapshot().sessions[0].state, SessionState::Unknown);
    reg.begin_release(1)
        .expect("release retry")
        .confirm_success()
        .expect("confirmed gone");
    assert_eq!(reg.snapshot().sessions[0].state, SessionState::Idle);
    reg.begin_pick(2, "a", LibraryAccess::Play)
        .expect("other console works after release")
        .confirm_failure()
        .expect("cleanup");
}

#[test]
fn operations_are_refused_until_rebuild_and_failed_rebuild_can_be_retried() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.clear_log();
    let err = orch.start_console(1).expect_err("not rebuilt");
    assert_eq!(err, OrchestratorError::NotRebuilt);
    assert!(err.to_string().contains("rebuild"), "{err}");
    assert_eq!(
        orch.pick(1, "a", LibraryAccess::Play).err().unwrap(),
        OrchestratorError::NotRebuilt
    );
    assert_eq!(
        orch.switch(1, "a", LibraryAccess::Play).err().unwrap(),
        OrchestratorError::NotRebuilt
    );
    assert_eq!(
        orch.release(1).err().unwrap(),
        OrchestratorError::NotRebuilt
    );
    assert_eq!(
        orch.launch(1, GameSource::Steam, "100").err().unwrap(),
        OrchestratorError::NotRebuilt
    );
    assert_eq!(
        orch.recheck_console(1).err().unwrap(),
        OrchestratorError::NotRebuilt
    );
    assert!(fake.invocations().is_empty(), "gate refusals run no podman");

    fake.set("ps.rc", "125");
    let err = orch.rebuild().expect_err("ps failed");
    assert!(
        matches!(
            err,
            OrchestratorError::Runtime(RuntimeError::PodmanFailed { .. })
        ),
        "{err}"
    );
    assert_eq!(
        orch.start_console(1).err().unwrap(),
        OrchestratorError::NotRebuilt
    );
    fake.clear("ps.rc");
    orch.rebuild().expect("retry rebuild");
    orch.start_console(1).expect("start after retry");

    let env2 = TestEnv::new();
    let (orch2, fake2) = raw_orchestrator(fixture(&env2, Duration::from_millis(100)));
    fake2.set("ps.sleep", "5");
    let err = orch2.rebuild().expect_err("ps timeout");
    assert!(
        matches!(
            err,
            OrchestratorError::Runtime(RuntimeError::Timeout { .. })
        ),
        "{err}"
    );
    assert_eq!(
        orch2.start_console(1).err().unwrap(),
        OrchestratorError::NotRebuilt
    );
    fake2.clear("ps.sleep");
    orch2.rebuild().expect("rebuild retry after timeout");
    orch2.start_console(1).expect("start after timeout retry");
}

#[test]
fn rebuild_reports_bad_labels_as_conflicts() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\nbad-label\n");
    fake.add_container("open-console-1");
    fake.status_file(
        "open-console-1",
        "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    let report = orch.rebuild().expect("rebuild");
    assert!(
        report.conflicts.contains(&RebuildConflict::InvalidLabel {
            label: "bad-label".to_string()
        }),
        "{report:?}"
    );
    assert_eq!(orch.running_consoles(), vec![1]);
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
}

#[test]
fn rebuild_maps_busy_missing_invalid_and_running_null_to_unknown() {
    let cases = [
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":true}\n",
        "{\"profile\":null,\"running\":false,\"session_ready\":true}\n",
        "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":\"yes\"}\n",
        "{\"profile\":null,\"running\":true,\"session_ready\":true,\"busy\":false}\n",
    ];
    for status in cases {
        let env = TestEnv::new();
        let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
        fake.set("ps.out", "1\n");
        fake.add_container("open-console-1");
        fake.status_file("open-console-1", status);
        let report = orch.rebuild().expect("rebuild");
        assert_eq!(report.unreadable, vec![1], "status {status}");
        assert!(report.vanished.is_empty(), "status {status}");
        assert_eq!(session_state(&orch, 1), SessionState::Unknown);
        assert_eq!(
            profile_state(&orch, "a"),
            ProfileState::Unknown { console: 1 },
            "status {status}"
        );
    }

    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.add_container("open-console-1");
    fake.status_file(
        "open-console-1",
        "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    let report = orch.rebuild().expect("rebuild");
    assert!(report.unreadable.is_empty());
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
}

#[test]
fn unknown_console_blocks_any_profile_and_recheck_resolves_it() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n2\n");
    fake.add_container("open-console-1");
    fake.add_container("open-console-2");
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":true}\n",
    );
    fake.status_file(
        "open-console-2",
        "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    orch.rebuild().expect("rebuild");
    assert_eq!(session_state(&orch, 1), SessionState::Unknown);
    fake.clear_log();
    for profile in ["a", "b"] {
        let err = orch
            .pick(2, profile, LibraryAccess::Play)
            .expect_err("unknown blocks any profile");
        assert_eq!(
            err,
            OrchestratorError::Registry(RegistryError::ProfileMayBeInUse {
                profile: profile.to_string(),
                console: 1
            })
        );
    }
    assert!(fake.invocations().is_empty());

    fake.status_file(
        "open-console-1",
        "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    let outcome = orch.recheck_console(1).expect("recheck idle");
    assert_eq!(outcome, RecheckOutcome::Idle);
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    orch.pick(2, "a", LibraryAccess::Play)
        .expect("pick works after recheck");

    // Recheck resolving to an active profile.
    let env2 = TestEnv::new();
    let (orch2, fake2) = raw_orchestrator(fixture(&env2, Duration::from_secs(2)));
    fake2.set("ps.out", "1\n");
    fake2.add_container("open-console-1");
    fake2.status_file("open-console-1", "garbage\n");
    orch2.rebuild().expect("rebuild unknown");
    fake2.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":false}\n",
    );
    let outcome = orch2.recheck_console(1).expect("recheck active");
    assert_eq!(
        outcome,
        RecheckOutcome::Active {
            profile: "a".to_string()
        }
    );
    assert_eq!(
        session_state(&orch2, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );

    // Recheck on a vanished container reconciles to idle.
    let env3 = TestEnv::new();
    let (orch3, fake3) = raw_orchestrator(fixture(&env3, Duration::from_secs(2)));
    fake3.set("ps.out", "1\n");
    fake3.add_container("open-console-1");
    fake3.status_file("open-console-1", "garbage\n");
    orch3.rebuild().expect("rebuild unknown");
    fake3.remove_container("open-console-1");
    let outcome = orch3.recheck_console(1).expect("recheck vanished");
    assert_eq!(outcome, RecheckOutcome::Vanished);
    assert_eq!(session_state(&orch3, 1), SessionState::Idle);
    assert!(orch3.running_consoles().is_empty());
}

#[test]
fn start_cleanup_unconfirmed_keeps_console_running_and_error_says_so() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("run.prebuild", "1");
    fake.set("run.rc", "1");
    fake.set("rm.keep", "1");
    let err = orch.start_console(1).expect_err("cleanup unconfirmed");
    assert!(
        matches!(
            err,
            OrchestratorError::Runtime(RuntimeError::ContainerNotRemoved { console: 1, .. })
        ),
        "{err}"
    );
    assert!(
        err.to_string().contains("remains marked as running"),
        "{err}"
    );
    assert_eq!(orch.running_consoles(), vec![1]);
    fake.clear_log();
    let err = orch.start_console(1).expect_err("still running");
    assert_eq!(err, OrchestratorError::ConsoleAlreadyRunning { console: 1 });
    assert!(fake.invocations().is_empty());
    fake.clear("rm.keep");
    orch.stop_console(1).expect("stop clears it");
    assert!(orch.running_consoles().is_empty());
}

#[test]
fn stop_console_falls_back_to_rm_and_releases_after_confirmed_gone() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.set("stop.keep", "1");
    fake.clear_log();
    orch.stop_console(1).expect("rm fallback stops it");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert!(orch.running_consoles().is_empty());
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["rm", "-f", "id-open-console-1"]),
        "{calls:?}"
    );
}

#[test]
fn failed_exec_reconciles_vanished_containers_and_keeps_podman_errors_fail_closed() {
    // Pick failure when the container vanished.
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    fake.remove_container("open-console-1");
    fake.clear_log();
    let err = orch
        .pick(1, "a", LibraryAccess::Play)
        .expect_err("container vanished");
    assert!(
        matches!(
            err,
            OrchestratorError::Runtime(RuntimeError::PodmanFailed { .. })
        ),
        "{err}"
    );
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert!(orch.running_consoles().is_empty());
    assert!(
        fake.invocations()
            .iter()
            .any(|c| c == &vec!["container", "exists", "open-console-1"]),
        "{:?}",
        fake.invocations()
    );

    // Release failure when the container vanished reconciles to idle/free.
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.remove_container("open-console-1");
    orch.release(1)
        .expect("vanished container release reconciles");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert!(orch.running_consoles().is_empty());

    // Switch old-stop failure when the container vanished reconciles to idle.
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.remove_container("open-console-1");
    let err = orch
        .switch(1, "b", LibraryAccess::Play)
        .expect_err("container vanished during switch");
    assert!(matches!(err, OrchestratorError::Runtime(_)), "{err}");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert_eq!(profile_state(&orch, "b"), ProfileState::Free);
    assert!(orch.running_consoles().is_empty());

    // Launch failure when the container vanished releases the profile.
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.remove_container("open-console-1");
    let err = orch
        .launch(1, GameSource::Steam, "100")
        .expect_err("container vanished during launch");
    assert!(matches!(err, OrchestratorError::Runtime(_)), "{err}");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert!(orch.running_consoles().is_empty());

    // Podman error in release keeps the profile held (fail closed).
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.set("oc-profile.stop.rc", "125");
    let err = orch.release(1).expect_err("podman error");
    assert!(
        matches!(
            err,
            OrchestratorError::Runtime(RuntimeError::PodmanFailed { .. })
        ),
        "{err}"
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );
    assert_eq!(orch.running_consoles(), vec![1]);

    // A container-exists error after a failed exec also keeps it held.
    fake.set("container-exists.rc", "125");
    let err = orch.release(1).expect_err("podman error again");
    assert!(matches!(err, OrchestratorError::Runtime(_)), "{err}");
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );
    fake.clear("oc-profile.stop.rc");
    fake.clear("container-exists.rc");
    orch.release(1).expect("retry release");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
}

#[test]
fn rebuild_container_exists_error_is_unknown_not_vanished() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.add_container("open-console-1");
    fake.status_file("open-console-1", "garbage\n");
    fake.set("container-exists.rc", "125");
    let report = orch.rebuild().expect("rebuild");
    assert!(report.vanished.is_empty(), "{report:?}");
    assert_eq!(report.unreadable, vec![1]);
    assert_eq!(session_state(&orch, 1), SessionState::Unknown);
    assert_eq!(orch.running_consoles(), vec![1]);
}

#[test]
fn library_baseline_is_captured_before_pick_and_kept_while_held() {
    // Mutate during a pick that fails with exit 5: the baseline captured
    // before the pick still detects the change while the profile is held.
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    library_manifest(&env, 10, 4);
    orch.start_console(1).expect("start");
    let manifest_path = env.temp.path().join("steamapps/appmanifest_100.acf");
    fake.set("mutate-src", &library_manifest_text(100, "FakeGame", 20, 6));
    fake.set("mutate-dest", &manifest_path.display().to_string());
    fake.set("oc-profile.pick.rc", "5");
    let err = orch.pick(1, "a", LibraryAccess::Play).expect_err("held");
    assert!(
        matches!(err, OrchestratorError::Runtime(RuntimeError::Helper { .. })),
        "{err}"
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StartFailed(held("a", LibraryAccess::Play))
    );
    let warnings = orch.check_library_changes();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    match &warnings[0] {
        LibraryWarning::Changed(w) => {
            assert_eq!(w.old_build_id, Some(10));
            assert_eq!(w.new_build_id, Some(20));
            assert_eq!(w.old_state_flags, Some(4));
            assert_eq!(w.new_state_flags, Some(6));
        }
        other => panic!("expected change warning: {other:?}"),
    }
    fake.clear("mutate-src");
    fake.clear("mutate-dest");
    fake.clear("oc-profile.pick.rc");
    orch.release(1).expect("release");
    assert!(orch.check_library_changes().is_empty());

    // Held in StopFailed keeps the baseline; successful release drops it.
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    library_manifest(&env, 10, 4);
    orch.start_console(1).expect("start");
    let manifest_path = env.temp.path().join("steamapps/appmanifest_100.acf");
    fake.set("mutate-src", &library_manifest_text(100, "FakeGame", 20, 6));
    fake.set("mutate-dest", &manifest_path.display().to_string());
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.clear("mutate-src");
    fake.clear("mutate-dest");
    assert_eq!(orch.check_library_changes().len(), 1);
    fake.set("oc-profile.stop.rc", "5");
    let err = orch.release(1).expect_err("stop failed");
    assert!(matches!(err, OrchestratorError::Runtime(_)), "{err}");
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(orch.check_library_changes().len(), 1);
    fake.clear("oc-profile.stop.rc");
    orch.release(1).expect("release");
    assert!(orch.check_library_changes().is_empty());
}

#[test]
fn library_unreadable_is_reported_as_a_warning() {
    // Current library disappears while mounted.
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    let library = env.temp.path().join("steamapps");
    fs::remove_dir_all(&library).unwrap();
    let warnings = orch.check_library_changes();
    assert!(
        warnings
            .iter()
            .any(|warning| matches!(warning, LibraryWarning::Unreadable { console: 1, .. })),
        "{warnings:?}"
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );
    fake.clear_log();
    orch.launch(1, GameSource::Steam, "100")
        .expect("warnings do not block");

    // Baseline itself could not be read when the profile was picked.
    let env2 = TestEnv::new();
    let (orch2, _fake2) = orchestrator(fixture(&env2, Duration::from_secs(2)));
    orch2.start_console(1).expect("start");
    fs::remove_dir_all(env2.temp.path().join("steamapps")).unwrap();
    orch2.pick(1, "a", LibraryAccess::Play).expect("pick");
    let warnings = orch2.check_library_changes();
    assert!(
        warnings
            .iter()
            .any(|warning| matches!(warning, LibraryWarning::Unreadable { console: 1, .. })),
        "{warnings:?}"
    );
}

#[test]
fn rebuild_captures_the_library_baseline() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    library_manifest(&env, 10, 4);
    fake.set("ps.out", "1\n");
    fake.add_container("open-console-1");
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":false}\n",
    );
    orch.rebuild().expect("rebuild");
    library_manifest(&env, 20, 6);
    let warnings = orch.check_library_changes();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    match &warnings[0] {
        LibraryWarning::Changed(w) => {
            assert_eq!(w.old_build_id, Some(10));
            assert_eq!(w.new_build_id, Some(20));
        }
        other => panic!("expected change warning: {other:?}"),
    }
}

#[test]
fn missing_profile_home_only_makes_that_profile_unavailable() {
    let env = TestEnv::new();
    let fixture = fixture(&env, Duration::from_secs(2));
    let missing_home = fixture
        .config
        .profiles
        .iter()
        .find(|p| p.id == "b")
        .unwrap()
        .home
        .clone();
    let (orch, fake) = orchestrator(fixture);
    orch.start_console(1).expect("console starts");
    fs::remove_dir_all(&missing_home).unwrap();
    fake.clear_log();
    let err = orch
        .pick(1, "b", LibraryAccess::Play)
        .expect_err("missing home");
    assert_eq!(
        err,
        OrchestratorError::ProfileHomeMissing {
            profile: "b".to_string(),
            path: missing_home
        }
    );
    assert!(fake.invocations().is_empty());
    assert_eq!(profile_state(&orch, "b"), ProfileState::Free);
    orch.pick(1, "a", LibraryAccess::Play)
        .expect("other profile still works");
}

#[test]
fn stop_console_holds_the_console_lock() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(5)));
    let orch = Arc::new(orch);
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.set("stop.gate", "1");
    let first = {
        let orch = Arc::clone(&orch);
        thread::spawn(move || orch.stop_console(1))
    };
    wait_for_file(&fake.control.join("stop.started"));
    let (tx, rx) = std::sync::mpsc::channel();
    let second = {
        let orch = Arc::clone(&orch);
        thread::spawn(move || {
            let result = orch.start_console(1);
            let _ = tx.send(result);
        })
    };
    let early = rx.recv_timeout(Duration::from_millis(150));
    fake.clear("stop.gate");
    let first_result = first.join().expect("stop thread");
    second.join().expect("start thread");
    let second_result = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("second result");
    assert!(
        early.is_err(),
        "start_console completed while stop_console was in flight: {early:?}"
    );
    first_result.expect("stop");
    second_result.expect("start after stop");
}

#[test]
fn release_holds_the_console_lock() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(5)));
    let orch = Arc::new(orch);
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.set("oc-profile.stop.gate", "1");
    let first = {
        let orch = Arc::clone(&orch);
        thread::spawn(move || orch.release(1))
    };
    wait_for_file(&fake.control.join("oc-profile.stop.started"));
    let (tx, rx) = std::sync::mpsc::channel();
    let second = {
        let orch = Arc::clone(&orch);
        thread::spawn(move || {
            let result = orch.pick(1, "b", LibraryAccess::Play);
            let _ = tx.send(result);
        })
    };
    let early = rx.recv_timeout(Duration::from_millis(150));
    fake.clear("oc-profile.stop.gate");
    let first_result = first.join().expect("release thread");
    second.join().expect("pick thread");
    let second_result = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("second result");
    assert!(
        early.is_err(),
        "pick completed while release was in flight: {early:?}"
    );
    first_result.expect("release");
    second_result.expect("pick after release");
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("b", LibraryAccess::Play))
    );
}

#[test]
fn switch_holds_the_console_lock() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(5)));
    let orch = Arc::new(orch);
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.set("oc-profile.stop.gate", "1");
    let first = {
        let orch = Arc::clone(&orch);
        thread::spawn(move || orch.switch(1, "b", LibraryAccess::Play))
    };
    wait_for_file(&fake.control.join("oc-profile.stop.started"));
    let (tx, rx) = std::sync::mpsc::channel();
    let second = {
        let orch = Arc::clone(&orch);
        thread::spawn(move || {
            let result = orch.pick(1, "b", LibraryAccess::Play);
            let _ = tx.send(result);
        })
    };
    let early = rx.recv_timeout(Duration::from_millis(150));
    fake.clear("oc-profile.stop.gate");
    let first_result = first.join().expect("switch thread");
    second.join().expect("pick thread");
    let second_result = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("second result");
    assert!(
        early.is_err(),
        "pick completed while switch was in flight: {early:?}"
    );
    first_result.expect("switch");
    assert_eq!(
        second_result.err(),
        Some(OrchestratorError::Registry(RegistryError::ConsoleNotIdle {
            console: 1
        }))
    );
}

#[test]
fn runtime_start_does_not_hold_the_global_state_mutex() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(5)));
    let orch = Arc::new(orch);
    fake.set("run.gate", "1");
    let starter = {
        let orch = Arc::clone(&orch);
        thread::spawn(move || orch.start_console(1))
    };
    wait_for_file(&fake.control.join("run.started"));
    let (tx, rx) = std::sync::mpsc::channel();
    let probe = {
        let orch = Arc::clone(&orch);
        thread::spawn(move || {
            let result = orch.running_consoles();
            let _ = tx.send(result);
        })
    };
    let early = rx.recv_timeout(Duration::from_millis(150));
    let early_was_ok = early.is_ok();
    fake.clear("run.gate");
    let start_result = starter.join().expect("start thread");
    probe.join().expect("probe thread");
    let probe_result = match early {
        Ok(result) => result,
        Err(_) => rx
            .recv_timeout(Duration::from_secs(2))
            .expect("probe result"),
    };
    assert!(
        early_was_ok,
        "running_consoles blocked while runtime.start was in flight"
    );
    start_result.expect("start");
    assert!(probe_result.is_empty());
}

#[test]
fn pick_refuses_profile_not_mounted_at_start_until_console_restart() {
    let env = TestEnv::new();
    let fixture = fixture(&env, Duration::from_secs(2));
    let home_b = fixture
        .config
        .profiles
        .iter()
        .find(|p| p.id == "b")
        .unwrap()
        .home
        .clone();
    let (orch, fake) = orchestrator(fixture);
    fs::remove_dir_all(&home_b).unwrap();
    orch.start_console(1).expect("start without b home");
    fs::create_dir_all(&home_b).unwrap();
    fake.clear_log();
    let err = orch
        .pick(1, "b", LibraryAccess::Play)
        .expect_err("b was not mounted at start");
    assert_eq!(
        err,
        OrchestratorError::ProfileNotMounted {
            console: 1,
            profile: "b".to_string()
        }
    );
    assert!(err.to_string().contains("restart the console"), "{err}");
    assert!(fake.invocations().is_empty());
    assert_eq!(profile_state(&orch, "b"), ProfileState::Free);
    assert_eq!(session_state(&orch, 1), SessionState::Idle);

    orch.pick(1, "a", LibraryAccess::Play)
        .expect("mounted profile works");
    orch.release(1).expect("release a");
    orch.stop_console(1).expect("stop");
    orch.start_console(1).expect("restart with b home present");
    orch.pick(1, "b", LibraryAccess::Play)
        .expect("pick b after restart");
}

#[test]
fn rebuild_recovers_mounted_profiles_and_treats_missing_labels_as_conflicts() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.create_container(
        "open-console-1",
        "id-recovered",
        &[
            ("open-console.console", "1"),
            ("open-console.version", env!("CARGO_PKG_VERSION")),
            ("open-console.contract", "3"),
            ("open-console.profiles", "a"),
            ("open-console.instance", "inst-recovered"),
        ],
    );
    fake.status_file(
        "open-console-1",
        "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    let report = orch.rebuild().expect("rebuild");
    assert!(report.conflicts.is_empty(), "{report:?}");
    assert_eq!(orch.running_consoles(), vec![1]);
    fake.clear_log();
    let err = orch
        .pick(1, "b", LibraryAccess::Play)
        .expect_err("b not in profiles label");
    assert_eq!(
        err,
        OrchestratorError::ProfileNotMounted {
            console: 1,
            profile: "b".to_string()
        }
    );
    assert!(err.to_string().contains("restart the console"), "{err}");
    assert!(fake.invocations().is_empty());
    orch.pick(1, "a", LibraryAccess::Play)
        .expect("a mounted in label");
    orch.release(1).expect("release uses recovered instance");
    fake.clear_log();
    orch.stop_console(1).expect("stop uses recovered instance");
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|c| c == &vec!["stop", "-t", "10", "id-recovered"]),
        "{calls:?}"
    );

    for missing in ["profiles", "instance"] {
        let env = TestEnv::new();
        let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
        fake.set("ps.out", "1\n");
        let mut labels = vec![
            ("open-console.console", "1".to_string()),
            (
                "open-console.version",
                env!("CARGO_PKG_VERSION").to_string(),
            ),
            ("open-console.profiles", "a,b".to_string()),
            ("open-console.instance", "inst-test".to_string()),
        ];
        labels.retain(|(key, _)| !key.ends_with(missing));
        let refs: Vec<(&str, &str)> = labels.iter().map(|(k, v)| (*k, v.as_str())).collect();
        fake.create_container("open-console-1", "id-bad", &refs);
        fake.status_file(
            "open-console-1",
            "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
        );
        let report = orch.rebuild().expect("rebuild bad labels");
        assert!(
            report.conflicts.iter().any(|conflict| matches!(
                conflict,
                RebuildConflict::InvalidContainerLabels { console: 1, .. }
            )),
            "missing {missing}: {report:?}"
        );
        assert!(
            report.unreadable.contains(&1),
            "missing {missing}: {report:?}"
        );
        assert_eq!(session_state(&orch, 1), SessionState::Unknown);
        assert_eq!(
            profile_state(&orch, "a"),
            ProfileState::Unknown { console: 1 }
        );
    }
}

#[test]
fn two_unknown_consoles_resolve_without_blocking_each_other() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n2\n");
    fake.add_container("open-console-1");
    fake.add_container("open-console-2");
    fake.status_file("open-console-1", "garbage\n");
    fake.status_file("open-console-2", "garbage\n");
    orch.rebuild().expect("rebuild unknowns");
    assert_eq!(session_state(&orch, 1), SessionState::Unknown);
    assert_eq!(session_state(&orch, 2), SessionState::Unknown);

    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":false}\n",
    );
    fake.status_file(
        "open-console-2",
        "{\"profile\":\"b\",\"running\":true,\"session_ready\":true,\"busy\":false}\n",
    );
    assert_eq!(
        orch.recheck_console(1).expect("recheck 1"),
        RecheckOutcome::Active {
            profile: "a".to_string()
        }
    );
    assert_eq!(
        orch.recheck_console(2).expect("recheck 2"),
        RecheckOutcome::Active {
            profile: "b".to_string()
        }
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );
    assert_eq!(
        session_state(&orch, 2),
        SessionState::Active(held("b", LibraryAccess::Play))
    );

    // If both report the same profile, the second stays fail-closed Unknown.
    let env2 = TestEnv::new();
    let (orch2, fake2) = raw_orchestrator(fixture(&env2, Duration::from_secs(2)));
    fake2.set("ps.out", "1\n2\n");
    fake2.add_container("open-console-1");
    fake2.add_container("open-console-2");
    fake2.status_file("open-console-1", "garbage\n");
    fake2.status_file("open-console-2", "garbage\n");
    orch2.rebuild().expect("rebuild unknowns");
    let same = "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":false}\n";
    fake2.status_file("open-console-1", same);
    fake2.status_file("open-console-2", same);
    assert_eq!(
        orch2.recheck_console(1).expect("recheck 1"),
        RecheckOutcome::Active {
            profile: "a".to_string()
        }
    );
    let err = orch2.recheck_console(2).expect_err("same profile conflict");
    assert_eq!(
        err,
        OrchestratorError::Registry(RegistryError::ProfileInUse {
            profile: "a".to_string(),
            console: 1
        })
    );
    assert_eq!(session_state(&orch2, 2), SessionState::Unknown);
}

#[test]
fn rebuild_is_refused_after_success_and_does_not_free_an_in_flight_pick() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(5)));
    let orch = Arc::new(orch);
    orch.start_console(1).expect("start");
    fake.set("oc-profile.pick.gate", "1");
    let picker = {
        let orch = Arc::clone(&orch);
        thread::spawn(move || orch.pick(1, "a", LibraryAccess::Play))
    };
    wait_for_file(&fake.control.join("oc-profile.pick.started"));
    fake.clear_log();
    let err = orch.rebuild().expect_err("second rebuild");
    assert_eq!(err, OrchestratorError::RebuildAlreadyDone);
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Starting(held("a", LibraryAccess::Play))
    );
    assert!(
        fake.invocations().is_empty(),
        "refused rebuild ran podman: {:?}",
        fake.invocations()
    );
    fake.clear("oc-profile.pick.gate");
    picker.join().expect("pick thread").expect("pick");
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );

    fake.clear_log();
    assert_eq!(
        orch.rebuild().expect_err("third rebuild"),
        OrchestratorError::RebuildAlreadyDone
    );
    assert!(fake.invocations().is_empty());
}

#[test]
fn stop_console_keeps_profile_held_when_stop_succeeds_but_exists_check_errors() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick");
    fake.set("container-exists.rc", "125");
    let err = orch.stop_console(1).expect_err("exists check error");
    assert!(
        matches!(
            err,
            OrchestratorError::Runtime(RuntimeError::StopUnconfirmed { console: 1, .. })
        ),
        "{err}"
    );
    assert!(
        err.to_string().contains("remains marked as running"),
        "{err}"
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );
    assert_eq!(orch.running_consoles(), vec![1]);
    fake.clear("container-exists.rc");
    orch.stop_console(1).expect("stop retry");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert!(orch.running_consoles().is_empty());
}

#[test]
fn recheck_console_holds_the_console_lock_while_checking_status() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(5)));
    fake.set("ps.out", "1\n");
    fake.add_container("open-console-1");
    fake.status_file("open-console-1", "garbage\n");
    orch.rebuild().expect("rebuild unknown");
    assert_eq!(session_state(&orch, 1), SessionState::Unknown);
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":false}\n",
    );
    fake.set("oc-profile.status.gate", "1");
    let orch = Arc::new(orch);
    let rechecker = {
        let orch = Arc::clone(&orch);
        thread::spawn(move || orch.recheck_console(1))
    };
    wait_for_file(&fake.control.join("oc-profile.status.started"));
    let (tx, rx) = std::sync::mpsc::channel();
    let stopper = {
        let orch = Arc::clone(&orch);
        thread::spawn(move || {
            let result = orch.stop_console(1);
            let _ = tx.send(result);
        })
    };
    let early = rx.recv_timeout(Duration::from_millis(150));
    let early_was_err = early.is_err();
    fake.clear("oc-profile.status.gate");
    let recheck_result = rechecker.join().expect("recheck thread");
    stopper.join().expect("stop thread");
    let stop_result = match early {
        Ok(result) => result,
        Err(_) => rx
            .recv_timeout(Duration::from_secs(2))
            .expect("stop result"),
    };
    assert!(
        early_was_err,
        "stop_console completed while recheck_console was in flight"
    );
    assert_eq!(
        recheck_result.expect("recheck"),
        RecheckOutcome::Active {
            profile: "a".to_string()
        }
    );
    stop_result.expect("stop");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
}

#[test]
fn stop_console_never_touches_unknown_consoles_or_unowned_containers() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.create_container("open-console-99", "foreign-99", &[]);
    fake.create_container("open-console-1", "foreign-1", &[]);
    fake.clear_log();
    let err = orch.stop_console(99).expect_err("unknown console");
    assert_eq!(err, OrchestratorError::UnknownConsole { console: 99 });
    assert!(fake.invocations().is_empty());
    assert!(fake.control.join("containers/open-console-99").exists());

    // No tracked entry: stop inspects by name. A foreign container with
    // neither console nor instance label is refused untouched.
    let err = orch
        .stop_console(1)
        .expect_err("foreign untracked container is refused");
    assert!(
        matches!(
            err,
            OrchestratorError::Runtime(RuntimeError::ContainerConflict { console: 1, .. })
        ),
        "{err}"
    );
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|call| call == &vec!["container", "inspect", "open-console-1"]),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|call| matches!(
            call.first().map(String::as_str),
            Some("rm") | Some("stop") | Some("run")
        )),
        "{calls:?}"
    );
    assert!(fake.control.join("containers/open-console-1").exists());

    // No container at all: stop is a no-op after inspecting by name.
    fake.remove_container("open-console-1");
    fake.clear_log();
    orch.stop_console(1)
        .expect("idle console stop with no container");
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|call| call == &vec!["container", "inspect", "open-console-1"]),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|call| matches!(
            call.first().map(String::as_str),
            Some("rm") | Some("stop") | Some("run")
        )),
        "{calls:?}"
    );
}

#[test]
fn version_is_informational_and_contract_mismatch_only_blocks_new_picks() {
    // Version differs but contract matches: picks still work, stop/release work.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.create_container(
        "open-console-1",
        "old-version-id",
        &[
            ("open-console.console", "1"),
            ("open-console.version", "0.0.1-old"),
            ("open-console.contract", "3"),
            ("open-console.profiles", "a,b"),
            ("open-console.instance", "inst-old-version"),
        ],
    );
    fake.status_file(
        "open-console-1",
        "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    orch.rebuild().expect("rebuild old version");
    orch.pick(1, "a", LibraryAccess::Play)
        .expect("old version label is informational");
    orch.release(1).expect("release old version");
    orch.stop_console(1).expect("stop old version");

    // Contract mismatch: new picks refuse with restart-console, but stop,
    // release and recheck still work after an ocd upgrade.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.create_container(
        "open-console-1",
        "old-contract-id",
        &[
            ("open-console.console", "1"),
            ("open-console.version", env!("CARGO_PKG_VERSION")),
            ("open-console.contract", "999"),
            ("open-console.profiles", "a,b"),
            ("open-console.instance", "inst-old-contract"),
        ],
    );
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":false}\n",
    );
    let report = orch.rebuild().expect("rebuild old contract");
    assert!(report.conflicts.is_empty(), "{report:?}");
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );
    let err = orch
        .switch(1, "b", LibraryAccess::Play)
        .expect_err("contract mismatch blocks new pick");
    assert!(
        matches!(err, OrchestratorError::ContractMismatch { console: 1 }),
        "{err}"
    );
    assert!(err.to_string().contains("restart the console"), "{err}");
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );
    orch.release(1)
        .expect("release works across contract mismatch");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    orch.stop_console(1)
        .expect("stop works across contract mismatch");
    assert!(orch.running_consoles().is_empty());

    // Recheck resolves after contract mismatch too.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.create_container(
        "open-console-1",
        "old-contract-id",
        &[
            ("open-console.console", "1"),
            ("open-console.version", env!("CARGO_PKG_VERSION")),
            ("open-console.contract", "999"),
            ("open-console.profiles", "a,b"),
            ("open-console.instance", "inst-old-contract"),
        ],
    );
    fake.status_file("open-console-1", "garbage\n");
    orch.rebuild().expect("rebuild unknown old contract");
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":false}\n",
    );
    assert_eq!(
        orch.recheck_console(1).expect("recheck old contract"),
        RecheckOutcome::Active {
            profile: "a".to_string()
        }
    );
    orch.release(1).expect("release after recheck");
}

#[test]
fn inspect_failure_during_rebuild_is_recovered_by_recheck_stop_and_release() {
    // Recheck adopts instance/profiles once inspect works.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.add_container("open-console-1");
    fake.set("container-inspect.rc", "125");
    let report = orch.rebuild().expect("rebuild");
    assert!(report.unreadable.contains(&1), "{report:?}");
    assert_eq!(session_state(&orch, 1), SessionState::Unknown);
    assert_eq!(orch.running_consoles(), vec![1]);
    fake.clear("container-inspect.rc");
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":false}\n",
    );
    assert_eq!(
        orch.recheck_console(1).expect("recheck adopts"),
        RecheckOutcome::Active {
            profile: "a".to_string()
        }
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );

    // Stop adopts and removes once inspect works.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.add_container("open-console-1");
    fake.set("container-inspect.rc", "125");
    orch.rebuild().expect("rebuild");
    fake.clear("container-inspect.rc");
    orch.stop_console(1).expect("stop adopts instance");
    assert!(orch.running_consoles().is_empty());
    assert!(!fake.control.join("containers/open-console-1").exists());

    // Release adopts and stops the profile once inspect works.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.add_container("open-console-1");
    fake.set("container-inspect.rc", "125");
    orch.rebuild().expect("rebuild");
    fake.clear("container-inspect.rc");
    orch.release(1).expect("release adopts instance");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    assert!(fake.control.join("containers/open-console-1").exists());
}

#[test]
fn stopped_leftover_is_removed_by_start_or_stop_and_foreign_leftover_is_a_conflict() {
    let stopped_labels = |instance: &str| {
        [
            ("open-console.console", "1".to_string()),
            (
                "open-console.version",
                env!("CARGO_PKG_VERSION").to_string(),
            ),
            ("open-console.contract", "3".to_string()),
            ("open-console.profiles", "a,b".to_string()),
            ("open-console.instance", instance.to_string()),
        ]
    };
    // Start removes our stopped leftover by id and then starts normally.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    let labels = stopped_labels("leftover-inst");
    let refs: Vec<(&str, &str)> = labels.iter().map(|(k, v)| (*k, v.as_str())).collect();
    fake.create_stopped_container("open-console-1", "stopped-id", &refs);
    let report = orch.rebuild().expect("rebuild stopped leftover");
    assert!(report.conflicts.is_empty(), "{report:?}");
    assert_eq!(orch.running_consoles(), vec![1]);
    fake.clear_log();
    orch.start_console(1).expect("start removes leftover");
    let calls = fake.invocations();
    assert!(
        calls.iter().any(|c| c == &vec!["rm", "-f", "stopped-id"]),
        "{calls:?}"
    );
    assert!(orch.pick(1, "a", LibraryAccess::Play).is_ok());

    // Stop removes our stopped leftover by id.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    let labels = stopped_labels("leftover-inst");
    let refs: Vec<(&str, &str)> = labels.iter().map(|(k, v)| (*k, v.as_str())).collect();
    fake.create_stopped_container("open-console-1", "stopped-id", &refs);
    orch.rebuild().expect("rebuild stopped leftover");
    fake.clear_log();
    orch.stop_console(1).expect("stop removes leftover");
    let calls = fake.invocations();
    assert!(
        calls.iter().any(|c| c == &vec!["rm", "-f", "stopped-id"]),
        "{calls:?}"
    );
    assert!(!fake.control.join("containers/open-console-1").exists());

    // Foreign stopped leftover: conflict reported, never touched.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.create_stopped_container("open-console-1", "foreign-id", &[]);
    let report = orch.rebuild().expect("rebuild foreign leftover");
    assert!(
        report.conflicts.iter().any(|conflict| matches!(
            conflict,
            RebuildConflict::InvalidContainerLabels { console: 1, .. }
        )),
        "{report:?}"
    );
    fake.clear_log();
    let err = orch.start_console(1).expect_err("foreign conflict");
    assert!(
        matches!(
            err,
            OrchestratorError::Runtime(RuntimeError::ContainerConflict { console: 1, .. })
        ),
        "{err}"
    );
    let err = orch.stop_console(1).expect_err("foreign conflict on stop");
    assert!(
        matches!(
            err,
            OrchestratorError::Runtime(RuntimeError::ContainerConflict { console: 1, .. })
        ),
        "{err}"
    );
    assert!(
        !fake.invocations().iter().any(|c| matches!(
            c.first().map(String::as_str),
            Some("rm") | Some("stop") | Some("run")
        )),
        "foreign container touched: {:?}",
        fake.invocations()
    );
    assert!(fake.control.join("containers/open-console-1").exists());
}

#[test]
fn late_container_after_run_timeout_is_pending_and_stop_removes_it() {
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_millis(100)));
    fake.set("run.sleep", "5");
    let err = orch.start_console(1).expect_err("run timeout");
    let instance = match err {
        OrchestratorError::Runtime(RuntimeError::RunPending {
            console: 1,
            instance,
            ..
        }) => instance,
        other => panic!("unexpected error: {other:?}"),
    };
    assert_eq!(orch.running_consoles(), vec![1]);
    fake.clear("run.sleep");
    fake.clear_log();
    let err = orch
        .start_console(1)
        .expect_err("pending blocks second start");
    assert_eq!(err, OrchestratorError::ConsolePending { console: 1 });
    assert!(fake.invocations().is_empty());

    let labels = [
        ("open-console.console", "1"),
        ("open-console.version", env!("CARGO_PKG_VERSION")),
        ("open-console.contract", "3"),
        ("open-console.profiles", "a,b"),
        ("open-console.instance", instance.as_str()),
    ];
    fake.create_container("open-console-1", "late-id", &labels);
    fake.clear_log();
    orch.stop_console(1)
        .expect("stop finds and removes late container");
    assert!(orch.running_consoles().is_empty());
    assert!(!fake.control.join("containers/open-console-1").exists());
    assert!(
        fake.invocations().iter().any(|c| {
            c == &vec!["stop", "-t", "10", "late-id"] || c == &vec!["rm", "-f", "late-id"]
        }),
        "{:?}",
        fake.invocations()
    );
    orch.start_console(1)
        .expect("start works after pending stop");
}

#[test]
fn stop_works_on_labelled_container_missing_from_config_and_lists_it() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "9\n");
    fake.create_container(
        "open-console-9",
        "id-9",
        &[
            ("open-console.console", "9"),
            ("open-console.version", env!("CARGO_PKG_VERSION")),
            ("open-console.contract", "3"),
            ("open-console.profiles", "a"),
            ("open-console.instance", "inst-9"),
        ],
    );
    fake.status_file(
        "open-console-9",
        "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    orch.rebuild().expect("rebuild console not in config");
    assert_eq!(orch.running_consoles(), vec![9]);
    orch.stop_console(9)
        .expect("stop labelled console not in config");
    assert!(orch.running_consoles().is_empty());
    assert!(!fake.control.join("containers/open-console-9").exists());
}

#[test]
fn recovery_table_every_state_returns_to_idle_once_podman_works() {
    let is_idle = |orch: &Orchestrator, console: u32| {
        let snapshot = orch.snapshot();
        snapshot
            .sessions
            .iter()
            .find(|s| s.console == console)
            .map(|s| matches!(s.state, SessionState::Idle))
            .unwrap_or(true)
    };

    // idle
    {
        let env = TestEnv::new();
        let (orch, _fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
        orch.stop_console(1).expect("idle stop");
        assert!(is_idle(&orch, 1), "idle");
    }
    // active
    {
        let env = TestEnv::new();
        let (orch, _fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
        orch.start_console(1).unwrap();
        orch.pick(1, "a", LibraryAccess::Play).unwrap();
        orch.release(1).expect("active release");
        assert!(is_idle(&orch, 1), "active");
    }
    // stop failed
    {
        let env = TestEnv::new();
        let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
        orch.start_console(1).unwrap();
        orch.pick(1, "a", LibraryAccess::Play).unwrap();
        fake.set("oc-profile.stop.rc", "5");
        orch.release(1).expect_err("stop failed");
        fake.clear("oc-profile.stop.rc");
        orch.release(1).expect("stop-failed release");
        assert!(is_idle(&orch, 1), "stop failed");
    }
    // start failed
    {
        let env = TestEnv::new();
        let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
        orch.start_console(1).unwrap();
        fake.set("oc-profile.pick.rc", "5");
        orch.pick(1, "a", LibraryAccess::Play)
            .expect_err("start failed");
        fake.clear("oc-profile.pick.rc");
        orch.release(1).expect("start-failed release");
        assert!(is_idle(&orch, 1), "start failed");
    }
    // blocked
    {
        let env = TestEnv::new();
        let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
        fake.set("ps.out", "1\n2\n");
        fake.add_container("open-console-1");
        fake.add_container("open-console-2");
        let active = "{\"profile\":\"a\",\"running\":true,\"session_ready\":true,\"busy\":false}\n";
        fake.status_file("open-console-1", active);
        fake.status_file("open-console-2", active);
        orch.rebuild().unwrap();
        assert!(matches!(
            session_state(&orch, 1),
            SessionState::Blocked { .. }
        ));
        orch.stop_console(1).expect("blocked stop");
        orch.stop_console(2).expect("blocked stop 2");
        assert!(is_idle(&orch, 1), "blocked 1");
        assert!(is_idle(&orch, 2), "blocked 2");
    }
    // unknown
    {
        let env = TestEnv::new();
        let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
        fake.set("ps.out", "1\n");
        fake.add_container("open-console-1");
        fake.status_file("open-console-1", "garbage\n");
        orch.rebuild().unwrap();
        fake.status_file(
            "open-console-1",
            "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
        );
        orch.recheck_console(1).expect("unknown recheck");
        assert!(is_idle(&orch, 1), "unknown");
    }
    // untracked (labelled container for a console no longer in config)
    {
        let env = TestEnv::new();
        let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
        fake.set("ps.out", "9\n");
        fake.create_container(
            "open-console-9",
            "id-9",
            &[
                ("open-console.console", "9"),
                ("open-console.version", env!("CARGO_PKG_VERSION")),
                ("open-console.contract", "3"),
                ("open-console.profiles", "a"),
                ("open-console.instance", "inst-9"),
            ],
        );
        fake.status_file(
            "open-console-9",
            "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
        );
        orch.rebuild().unwrap();
        assert_eq!(orch.running_consoles(), vec![9]);
        orch.stop_console(9).expect("untracked stop");
        assert!(is_idle(&orch, 9), "untracked");
    }
    // pending (podman run timed out, no container appeared)
    {
        let env = TestEnv::new();
        let (orch, fake) = orchestrator(fixture(&env, Duration::from_millis(100)));
        fake.set("run.sleep", "5");
        orch.start_console(1).expect_err("run timeout");
        fake.clear("run.sleep");
        orch.stop_console(1).expect("pending stop");
        assert!(is_idle(&orch, 1), "pending");
    }
}

#[test]
fn interrupted_pick_maps_to_start_failed_holding_profile_and_recoverable() {
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n2\n");
    fake.add_container("open-console-1");
    fake.add_container("open-console-2");
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    fake.status_file(
        "open-console-2",
        "{\"profile\":null,\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    let report = orch.rebuild().expect("rebuild interrupted pick");
    assert!(report.conflicts.is_empty(), "{report:?}");
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StartFailed(held("a", LibraryAccess::Play))
    );
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );
    assert_eq!(profile_state(&orch, "b"), ProfileState::Free);
    assert_eq!(session_state(&orch, 2), SessionState::Idle);

    let err = orch
        .launch(1, GameSource::Steam, "100")
        .expect_err("launch refused while start failed");
    assert_eq!(err, OrchestratorError::LaunchRequiresActive { console: 1 });
    orch.pick(2, "b", LibraryAccess::Play)
        .expect("other console picks another profile");
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );

    orch.release(1).expect("release cleans interrupted pick");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    orch.pick(1, "a", LibraryAccess::Play)
        .expect("pick works again after release");
}

#[test]
fn recheck_maps_interrupted_pick_from_unknown_active_and_adoption_paths() {
    // Unknown -> StartFailed.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.add_container("open-console-1");
    fake.status_file("open-console-1", "garbage\n");
    orch.rebuild().expect("rebuild unknown");
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    assert_eq!(
        orch.recheck_console(1)
            .expect("recheck unknown interrupted"),
        RecheckOutcome::StartFailed {
            profile: "a".to_string()
        }
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StartFailed(held("a", LibraryAccess::Play))
    );
    assert_eq!(
        profile_state(&orch, "a"),
        ProfileState::InUse { console: 1 }
    );
    assert_eq!(
        orch.launch(1, GameSource::Steam, "100")
            .expect_err("launch refused"),
        OrchestratorError::LaunchRequiresActive { console: 1 }
    );
    orch.release(1).expect("release after recheck");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);

    // Active -> StartFailed after the profile session died.
    let env = TestEnv::new();
    let (orch, fake) = orchestrator(fixture(&env, Duration::from_secs(2)));
    orch.start_console(1).expect("start");
    orch.pick(1, "a", LibraryAccess::Play).expect("pick active");
    assert_eq!(
        session_state(&orch, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    assert_eq!(
        orch.recheck_console(1)
            .expect("recheck dead active session"),
        RecheckOutcome::StartFailed {
            profile: "a".to_string()
        }
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StartFailed(held("a", LibraryAccess::Play))
    );
    assert_eq!(
        orch.launch(1, GameSource::Steam, "100")
            .expect_err("launch refused after session died"),
        OrchestratorError::LaunchRequiresActive { console: 1 }
    );
    orch.release(1).expect("release dead session");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
    orch.pick(1, "a", LibraryAccess::Play)
        .expect("pick works after release");

    // Adoption path: inspect failed at rebuild, then recheck adopts and maps.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "1\n");
    fake.add_container("open-console-1");
    fake.set("container-inspect.rc", "125");
    orch.rebuild().expect("rebuild inspect failed");
    assert_eq!(session_state(&orch, 1), SessionState::Unknown);
    fake.clear("container-inspect.rc");
    fake.status_file(
        "open-console-1",
        "{\"profile\":\"a\",\"running\":false,\"session_ready\":true,\"busy\":false}\n",
    );
    assert_eq!(
        orch.recheck_console(1).expect("recheck adoption path"),
        RecheckOutcome::StartFailed {
            profile: "a".to_string()
        }
    );
    assert_eq!(
        session_state(&orch, 1),
        SessionState::StartFailed(held("a", LibraryAccess::Play))
    );
    orch.release(1).expect("release adopted interrupted pick");
    assert_eq!(session_state(&orch, 1), SessionState::Idle);
    assert_eq!(profile_state(&orch, "a"), ProfileState::Free);
}

#[test]
fn container_status_classification_holds_profiles_for_unknown_states_until_gone() {
    // Real Podman 6.2.1 states captured with a harmless container:
    // created/running/paused/stopping/exited. Only definitely ended states
    // (exited, dead, created) may be treated as stopped leftovers.
    for status in [
        "stopped",
        "stopping",
        "removing",
        "paused",
        "restarting",
        "initialized",
        "mystery",
    ] {
        let env = TestEnv::new();
        let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
        fake.set("ps.out", "1\n");
        fake.add_container("open-console-1");
        fake.set_container_status("open-console-1", status);
        let report = orch.rebuild().expect("rebuild unknown status");
        assert!(
            report.unreadable.contains(&1),
            "{status}: report={report:?}"
        );
        assert_eq!(session_state(&orch, 1), SessionState::Unknown, "{status}");
        assert_eq!(
            profile_state(&orch, "a"),
            ProfileState::Unknown { console: 1 },
            "{status}"
        );
        fake.clear_log();
        let err = orch
            .start_console(1)
            .expect_err("start must not remove an unknown-state container");
        assert_eq!(
            err,
            OrchestratorError::ConsoleAlreadyRunning { console: 1 },
            "{status}"
        );
        assert!(
            !fake.invocations().iter().any(|call| matches!(
                call.first().map(String::as_str),
                Some("rm") | Some("stop") | Some("run")
            )),
            "{status}: start touched container: {:?}",
            fake.invocations()
        );
        assert_eq!(
            orch.recheck_console(1).expect("recheck unknown status"),
            RecheckOutcome::Unknown,
            "{status}"
        );
        assert_eq!(session_state(&orch, 1), SessionState::Unknown, "{status}");
        assert_eq!(
            profile_state(&orch, "a"),
            ProfileState::Unknown { console: 1 },
            "{status}"
        );
        fake.remove_container("open-console-1");
        assert_eq!(
            orch.recheck_console(1).expect("recheck gone"),
            RecheckOutcome::Vanished,
            "{status}"
        );
        assert_eq!(session_state(&orch, 1), SessionState::Idle, "{status}");
        assert_eq!(profile_state(&orch, "a"), ProfileState::Free, "{status}");
        assert!(orch.running_consoles().is_empty(), "{status}");
    }

    for status in ["exited", "dead", "created"] {
        let env = TestEnv::new();
        let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
        fake.set("ps.out", "1\n");
        fake.add_container("open-console-1");
        fake.set_container_status("open-console-1", status);
        let report = orch.rebuild().expect("rebuild stopped leftover");
        assert!(report.unreadable.is_empty(), "{status}: report={report:?}");
        assert_eq!(session_state(&orch, 1), SessionState::Idle, "{status}");
        assert_eq!(profile_state(&orch, "a"), ProfileState::Free, "{status}");
        assert_eq!(orch.running_consoles(), vec![1], "{status}");
        fake.clear_log();
        orch.stop_console(1).expect("stop removes stopped leftover");
        let calls = fake.invocations();
        assert!(
            calls
                .iter()
                .any(|call| call == &vec!["rm", "-f", "id-open-console-1"]),
            "{status}: {calls:?}"
        );
        assert!(
            !calls
                .iter()
                .any(|call| call.first().map(String::as_str) == Some("stop")),
            "{status}: stopped leftover should be removed by id: {calls:?}"
        );
        assert!(orch.running_consoles().is_empty(), "{status}");
    }
}

#[test]
fn untracked_late_container_is_adopted_by_stop_and_start() {
    let labels = |instance: &str| {
        [
            ("open-console.console", "1".to_string()),
            (
                "open-console.version",
                env!("CARGO_PKG_VERSION").to_string(),
            ),
            ("open-console.contract", "3".to_string()),
            ("open-console.profiles", "a,b".to_string()),
            ("open-console.instance", instance.to_string()),
        ]
    };

    // A running container that appears after rebuild with no tracked entry:
    // start adopts and reports already running (never container_conflict);
    // stop adopts by name and removes it.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "");
    orch.rebuild().expect("rebuild empty");
    fake.add_container("open-console-1");
    fake.clear_log();
    let err = orch
        .start_console(1)
        .expect_err("late running container is adopted");
    assert_eq!(err, OrchestratorError::ConsoleAlreadyRunning { console: 1 });
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|call| call == &vec!["container", "inspect", "open-console-1"]),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|call| matches!(
            call.first().map(String::as_str),
            Some("rm") | Some("stop") | Some("run")
        )),
        "{calls:?}"
    );
    fake.clear_log();
    orch.stop_console(1).expect("stop adopts late container");
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|call| call.first().map(String::as_str) == Some("stop")),
        "{calls:?}"
    );
    assert!(!fake.control.join("containers/open-console-1").exists());
    assert!(orch.running_consoles().is_empty());

    // A stopped leftover that appears after rebuild is adopted by name too.
    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "");
    orch.rebuild().expect("rebuild empty");
    let stop_labels = labels("late-stopped");
    let refs: Vec<(&str, &str)> = stop_labels
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    fake.create_stopped_container("open-console-1", "late-stopped-id", &refs);
    fake.clear_log();
    orch.start_console(1)
        .expect("start adopts late stopped leftover");
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|call| call == &vec!["rm", "-f", "late-stopped-id"]),
        "{calls:?}"
    );
    assert!(orch.running_consoles() == vec![1]);

    let env = TestEnv::new();
    let (orch, fake) = raw_orchestrator(fixture(&env, Duration::from_secs(2)));
    fake.set("ps.out", "");
    orch.rebuild().expect("rebuild empty");
    fake.create_stopped_container("open-console-1", "late-stopped-id", &refs);
    fake.clear_log();
    orch.stop_console(1)
        .expect("stop adopts late stopped leftover");
    let calls = fake.invocations();
    assert!(
        calls
            .iter()
            .any(|call| call == &vec!["rm", "-f", "late-stopped-id"]),
        "{calls:?}"
    );
    assert!(!fake.control.join("containers/open-console-1").exists());
}
