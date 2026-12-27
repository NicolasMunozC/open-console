use ocd::{
    Config, Console, HeldProfile, LibraryAccess, ObservedSession, Profile, ProfileSnapshot,
    ProfileState, RebuildConflict, RegistryError, SessionRegistry, SessionSnapshot, SessionState,
};
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::thread;

fn test_config(profiles: &[&str], consoles: &[u32]) -> Config {
    Config {
        profiles: profiles
            .iter()
            .map(|id| Profile {
                id: (*id).to_string(),
                name: id.to_uppercase(),
                home: PathBuf::from(format!("/home/example/profiles/{id}")),
                prepare: None,
            })
            .collect(),
        consoles: consoles
            .iter()
            .map(|&index| Console {
                index,
                name: format!("Console {index}"),
                port: (28989 + 100 * (index - 1)) as u16,
            })
            .collect(),
        games: Vec::new(),
        invalid_games: Vec::new(),
        library: Default::default(),
        discovery: Default::default(),
        prepare: Default::default(),
    }
}

fn held(profile: &str, access: LibraryAccess) -> HeldProfile {
    HeldProfile {
        profile: profile.to_string(),
        access,
    }
}

fn profile_state(reg: &SessionRegistry, id: &str) -> ProfileState {
    reg.snapshot()
        .profiles
        .into_iter()
        .find(|entry| entry.profile == id)
        .expect("profile in snapshot")
        .state
}

fn session_state(reg: &SessionRegistry, console: u32) -> SessionState {
    reg.snapshot()
        .sessions
        .into_iter()
        .find(|entry| entry.console == console)
        .expect("console in snapshot")
        .state
}

#[test]
fn snapshot_starts_clean_and_is_deterministic() {
    let reg = SessionRegistry::new(&test_config(&["b", "a"], &[2, 1]));
    assert_eq!(
        reg.snapshot().profiles,
        vec![
            ProfileSnapshot {
                profile: "a".to_string(),
                state: ProfileState::Free,
            },
            ProfileSnapshot {
                profile: "b".to_string(),
                state: ProfileState::Free,
            },
        ]
    );
    assert_eq!(
        reg.snapshot().sessions,
        vec![
            SessionSnapshot {
                console: 1,
                state: SessionState::Idle,
            },
            SessionSnapshot {
                console: 2,
                state: SessionState::Idle,
            },
        ]
    );
}

#[test]
fn pick_is_two_phase_and_serializes_per_console() {
    let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1, 2]));
    let ticket = reg
        .begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick starts");
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 1 });
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Starting(held("a", LibraryAccess::Play))
    );

    let before = reg.snapshot();
    let err = reg
        .begin_pick(1, "b", LibraryAccess::Play)
        .err()
        .expect("busy");
    assert_eq!(err, RegistryError::ConsoleBusy { console: 1 });
    assert_eq!(reg.snapshot(), before);
    let err = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .err()
        .expect("busy");
    assert_eq!(err, RegistryError::ConsoleBusy { console: 1 });
    assert_eq!(reg.snapshot(), before);
    let err = reg.begin_release(1).err().expect("busy");
    assert_eq!(err, RegistryError::ConsoleBusy { console: 1 });
    assert_eq!(reg.snapshot(), before);

    ticket.confirm_success().expect("confirm");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );

    let release = reg.begin_release(1).expect("release starts");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Stopping {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 1 });
    release.confirm_failure().expect("stop failure confirmed");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 1 });

    let before = reg.snapshot();
    let err = reg
        .begin_pick(1, "b", LibraryAccess::Play)
        .err()
        .expect("failed session is not idle");
    assert_eq!(err, RegistryError::ConsoleNotIdle { console: 1 });
    assert_eq!(reg.snapshot(), before);
    let err = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .err()
        .expect("failed session is not active");
    assert_eq!(err, RegistryError::ConsoleNotActive { console: 1 });
    assert_eq!(reg.snapshot(), before);

    reg.begin_release(1)
        .expect("release can be retried")
        .confirm_success()
        .expect("stop succeeds");
    assert_eq!(session_state(&reg, 1), SessionState::Idle);
    assert_eq!(profile_state(&reg, "a"), ProfileState::Free);
}

#[test]
fn pick_failure_and_dropped_tickets_fail_closed_until_released() {
    let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1]));
    let ticket = reg
        .begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick starts");
    ticket.confirm_failure().expect("start failed cleanly");
    assert_eq!(session_state(&reg, 1), SessionState::Idle);
    assert_eq!(profile_state(&reg, "a"), ProfileState::Free);

    let ticket = reg
        .begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick starts");
    drop(ticket);
    assert_eq!(
        session_state(&reg, 1),
        SessionState::StartFailed(held("a", LibraryAccess::Play))
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 1 });
    let before = reg.snapshot();
    let err = reg
        .begin_pick(1, "b", LibraryAccess::Play)
        .err()
        .expect("failed start holds the console");
    assert_eq!(err, RegistryError::ConsoleNotIdle { console: 1 });
    assert_eq!(reg.snapshot(), before);

    let release = reg.begin_release(1).expect("release retry starts");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Stopping {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    drop(release);
    assert_eq!(
        session_state(&reg, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 1 });
    reg.begin_release(1)
        .expect("release retry")
        .confirm_success()
        .expect("stop succeeds");
    assert_eq!(session_state(&reg, 1), SessionState::Idle);
    assert_eq!(profile_state(&reg, "a"), ProfileState::Free);

    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let release = reg.begin_release(1).expect("release");
    drop(release);
    assert_eq!(
        session_state(&reg, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 1 });
}

#[test]
fn profile_held_in_any_state_is_refused_on_another_console() {
    let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1, 2]));
    let ticket = reg
        .begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick starts");
    let before = reg.snapshot();
    let err = reg
        .begin_pick(2, "a", LibraryAccess::Play)
        .err()
        .expect("profile reserved on console 1");
    assert_eq!(
        err,
        RegistryError::ProfileInUse {
            profile: "a".to_string(),
            console: 1
        }
    );
    assert_eq!(reg.snapshot(), before);
    drop(ticket);
    assert_eq!(
        session_state(&reg, 1),
        SessionState::StartFailed(held("a", LibraryAccess::Play))
    );

    let before = reg.snapshot();
    let err = reg
        .begin_pick(2, "a", LibraryAccess::Play)
        .err()
        .expect("failed state still holds profile");
    assert_eq!(
        err,
        RegistryError::ProfileInUse {
            profile: "a".to_string(),
            console: 1
        }
    );
    assert_eq!(reg.snapshot(), before);

    reg.begin_release(1)
        .expect("release")
        .confirm_success()
        .expect("confirm");
    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let before = reg.snapshot();
    let err = reg
        .begin_pick(2, "a", LibraryAccess::Play)
        .err()
        .expect("active on console 1");
    assert_eq!(
        err,
        RegistryError::ProfileInUse {
            profile: "a".to_string(),
            console: 1
        }
    );
    assert_eq!(reg.snapshot(), before);

    reg.begin_release(1)
        .expect("release")
        .confirm_failure()
        .expect("stop failure");
    let before = reg.snapshot();
    let err = reg
        .begin_pick(2, "a", LibraryAccess::Play)
        .err()
        .expect("failed stop still holds profile");
    assert_eq!(
        err,
        RegistryError::ProfileInUse {
            profile: "a".to_string(),
            console: 1
        }
    );
    assert_eq!(reg.snapshot(), before);
}

#[test]
fn switch_reserves_new_while_old_stays_until_old_stop_is_confirmed() {
    let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1, 2]));
    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");

    let switch = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .expect("switch starts");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Switching {
            old: held("a", LibraryAccess::Play),
            new: held("b", LibraryAccess::Play),
        }
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 1 });
    assert_eq!(profile_state(&reg, "b"), ProfileState::InUse { console: 1 });

    let before = reg.snapshot();
    let err = reg
        .begin_pick(1, "a", LibraryAccess::Play)
        .err()
        .expect("switch in flight");
    assert_eq!(err, RegistryError::ConsoleBusy { console: 1 });
    assert_eq!(reg.snapshot(), before);
    let err = reg.begin_release(1).err().expect("switch in flight");
    assert_eq!(err, RegistryError::ConsoleBusy { console: 1 });
    assert_eq!(reg.snapshot(), before);
    let err = reg
        .begin_pick(2, "b", LibraryAccess::Play)
        .err()
        .expect("new profile reserved");
    assert_eq!(
        err,
        RegistryError::ProfileInUse {
            profile: "b".to_string(),
            console: 1
        }
    );
    assert_eq!(reg.snapshot(), before);

    let start = switch.confirm_old_stopped().expect("old stopped");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Starting(held("b", LibraryAccess::Play))
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::Free);
    assert_eq!(profile_state(&reg, "b"), ProfileState::InUse { console: 1 });
    start.confirm_success().expect("new active");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Active(held("b", LibraryAccess::Play))
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::Free);
    assert_eq!(profile_state(&reg, "b"), ProfileState::InUse { console: 1 });
}

#[test]
fn switch_stop_failure_and_dropped_switch_keep_old_profile_held() {
    let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1]));
    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");

    let switch = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .expect("switch");
    switch.confirm_stop_failed().expect("stop failure");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 1 });
    assert_eq!(profile_state(&reg, "b"), ProfileState::Free);

    reg.begin_release(1)
        .expect("release old")
        .confirm_success()
        .expect("old stopped");
    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let switch = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .expect("switch");
    drop(switch);
    assert_eq!(
        session_state(&reg, 1),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 1 });
    assert_eq!(profile_state(&reg, "b"), ProfileState::Free);
    reg.begin_release(1)
        .expect("release retry")
        .confirm_success()
        .expect("stop succeeds");
    assert_eq!(session_state(&reg, 1), SessionState::Idle);
    assert_eq!(profile_state(&reg, "a"), ProfileState::Free);
}

#[test]
fn switch_old_stopped_then_new_failed_to_start_is_defined() {
    let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1, 2]));
    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let switch = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .expect("switch");
    let start = switch.confirm_old_stopped().expect("old stopped");
    start.confirm_failure().expect("new start failed cleanly");
    assert_eq!(session_state(&reg, 1), SessionState::Idle);
    assert_eq!(profile_state(&reg, "a"), ProfileState::Free);
    assert_eq!(profile_state(&reg, "b"), ProfileState::Free);
    reg.begin_pick(2, "b", LibraryAccess::Play)
        .expect("new profile is free after clean failure")
        .confirm_failure()
        .expect("cleanup");

    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let switch = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .expect("switch");
    let start = switch.confirm_old_stopped().expect("old stopped");
    drop(start);
    assert_eq!(
        session_state(&reg, 1),
        SessionState::StartFailed(held("b", LibraryAccess::Play))
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::Free);
    assert_eq!(profile_state(&reg, "b"), ProfileState::InUse { console: 1 });
    let before = reg.snapshot();
    let err = reg
        .begin_pick(2, "b", LibraryAccess::Play)
        .err()
        .expect("failed start holds new profile");
    assert_eq!(
        err,
        RegistryError::ProfileInUse {
            profile: "b".to_string(),
            console: 1
        }
    );
    assert_eq!(reg.snapshot(), before);
    reg.begin_release(1)
        .expect("release")
        .confirm_success()
        .expect("confirm");
    assert_eq!(profile_state(&reg, "b"), ProfileState::Free);
}

#[test]
fn update_is_exclusive_for_any_profile_and_self_compatible_in_switches() {
    let reg = SessionRegistry::new(&test_config(&["a", "b", "c"], &[1, 2, 3]));
    reg.begin_pick(1, "b", LibraryAccess::Play)
        .expect("play")
        .confirm_success()
        .expect("confirm");
    let before = reg.snapshot();
    let err = reg
        .begin_pick(2, "a", LibraryAccess::Update)
        .err()
        .expect("library mounted by play");
    assert_eq!(err, RegistryError::LibraryInUse { console: 1 });
    assert_eq!(reg.snapshot(), before);
    reg.begin_release(1)
        .expect("release")
        .confirm_success()
        .expect("confirm");

    // Update is allowed for any profile, not only one designated owner.
    reg.begin_pick(1, "b", LibraryAccess::Update)
        .expect("any profile can update")
        .confirm_success()
        .expect("confirm");
    for profile in ["a", "c"] {
        let before = reg.snapshot();
        let err = reg
            .begin_pick(2, profile, LibraryAccess::Play)
            .err()
            .expect("update holds library");
        assert_eq!(err, RegistryError::LibraryInUse { console: 1 });
        assert_eq!(reg.snapshot(), before);
    }
    let before = reg.snapshot();
    let err = reg
        .begin_pick(2, "b", LibraryAccess::Play)
        .err()
        .expect("updating profile is also held");
    assert_eq!(
        err,
        RegistryError::ProfileInUse {
            profile: "b".to_string(),
            console: 1
        }
    );
    assert_eq!(reg.snapshot(), before);

    let switch = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .expect("same profile update -> play is valid");
    switch
        .confirm_old_stopped()
        .expect("old stopped")
        .confirm_success()
        .expect("confirm");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Active(held("b", LibraryAccess::Play))
    );
    reg.begin_pick(2, "a", LibraryAccess::Play)
        .expect("shared play")
        .confirm_success()
        .expect("confirm");
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 2 });
    reg.begin_release(2)
        .expect("release")
        .confirm_success()
        .expect("confirm");
    reg.begin_release(1)
        .expect("release")
        .confirm_success()
        .expect("confirm");

    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("play")
        .confirm_success()
        .expect("confirm");
    let switch = reg
        .begin_switch(1, "a", LibraryAccess::Update)
        .expect("same profile play -> update is valid");
    switch
        .confirm_old_stopped()
        .expect("old stopped")
        .confirm_success()
        .expect("confirm");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Active(held("a", LibraryAccess::Update))
    );
    reg.begin_release(1)
        .expect("release")
        .confirm_success()
        .expect("confirm");

    let update = reg
        .begin_pick(1, "b", LibraryAccess::Update)
        .expect("update starts");
    let before = reg.snapshot();
    let err = reg
        .begin_pick(2, "a", LibraryAccess::Play)
        .err()
        .expect("in-flight update holds library");
    assert_eq!(err, RegistryError::LibraryInUse { console: 1 });
    assert_eq!(reg.snapshot(), before);
    drop(update);
    reg.begin_release(1)
        .expect("release failed update")
        .confirm_success()
        .expect("confirm");

    let play = reg
        .begin_pick(1, "a", LibraryAccess::Play)
        .expect("play starts");
    let before = reg.snapshot();
    let err = reg
        .begin_pick(2, "b", LibraryAccess::Update)
        .err()
        .expect("in-flight play blocks update");
    assert_eq!(err, RegistryError::LibraryInUse { console: 1 });
    assert_eq!(reg.snapshot(), before);
    play.confirm_success().expect("confirm");
}

#[test]
fn concurrent_threads_race_for_the_same_profile() {
    for round in 0..8 {
        let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1, 2, 3, 4, 5, 6, 7, 8]));
        let barrier = Arc::new(Barrier::new(8));
        let mut handles = Vec::new();
        for console in 1..=8u32 {
            let reg = reg.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                match reg.begin_pick(console, "a", LibraryAccess::Play) {
                    Ok(ticket) => {
                        ticket.confirm_success().expect("confirm");
                        true
                    }
                    Err(err) => {
                        assert!(
                            matches!(err, RegistryError::ProfileInUse { .. }),
                            "unexpected error: {err}"
                        );
                        false
                    }
                }
            }));
        }
        let winners: Vec<u32> = handles
            .into_iter()
            .enumerate()
            .filter_map(|(i, handle)| handle.join().expect("thread").then_some(i as u32 + 1))
            .collect();
        assert_eq!(winners.len(), 1, "round {round}: winners {winners:?}");
        let snap = reg.snapshot();
        assert_eq!(
            snap.profiles
                .iter()
                .find(|entry| entry.profile == "a")
                .expect("a")
                .state,
            ProfileState::InUse {
                console: winners[0]
            }
        );
        let active: Vec<u32> = snap
            .sessions
            .iter()
            .filter(|entry| matches!(entry.state, SessionState::Active(_)))
            .map(|entry| entry.console)
            .collect();
        assert_eq!(active, winners, "round {round}");
    }
}

#[test]
fn concurrent_threads_race_update_against_play() {
    for round in 0..8 {
        let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1, 2, 3, 4, 5, 6]));
        let barrier = Arc::new(Barrier::new(6));
        let mut handles = Vec::new();
        for console in 1..=6u32 {
            let reg = reg.clone();
            let barrier = Arc::clone(&barrier);
            let is_update = console % 2 == 1;
            handles.push(thread::spawn(move || {
                barrier.wait();
                let result = if is_update {
                    reg.begin_pick(console, "a", LibraryAccess::Update)
                } else {
                    reg.begin_pick(console, "b", LibraryAccess::Play)
                };
                match result {
                    Ok(ticket) => {
                        ticket.confirm_success().expect("confirm");
                        Some((console, is_update))
                    }
                    Err(err) => {
                        assert!(
                            matches!(
                                err,
                                RegistryError::LibraryInUse { .. }
                                    | RegistryError::ProfileInUse { .. }
                            ),
                            "unexpected error: {err}"
                        );
                        None
                    }
                }
            }));
        }
        let winners: Vec<(u32, bool)> = handles
            .into_iter()
            .filter_map(|handle| handle.join().expect("thread"))
            .collect();
        assert_eq!(winners.len(), 1, "round {round}: winners {winners:?}");
        let (winner_console, winner_is_update) = winners[0];
        let snap = reg.snapshot();
        let active: Vec<(u32, SessionState)> = snap
            .sessions
            .iter()
            .filter(|entry| !matches!(entry.state, SessionState::Idle))
            .map(|entry| (entry.console, entry.state.clone()))
            .collect();
        assert_eq!(active.len(), 1, "round {round}: {active:?}");
        assert_eq!(active[0].0, winner_console);
        assert_eq!(
            snap.profiles
                .iter()
                .find(|entry| entry.profile == "a")
                .expect("a")
                .state,
            if winner_is_update {
                ProfileState::InUse {
                    console: winner_console,
                }
            } else {
                ProfileState::Free
            }
        );
        assert_eq!(
            snap.profiles
                .iter()
                .find(|entry| entry.profile == "b")
                .expect("b")
                .state,
            if winner_is_update {
                ProfileState::Free
            } else {
                ProfileState::InUse {
                    console: winner_console,
                }
            }
        );
    }
}

#[test]
fn rebuild_restores_consistent_sessions() {
    let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1, 2, 3]));
    let conflicts = reg.rebuild(vec![
        ObservedSession {
            console: 1,
            profile: "a".to_string(),
            access: LibraryAccess::Play,
        },
        ObservedSession {
            console: 2,
            profile: "b".to_string(),
            access: LibraryAccess::Play,
        },
    ]);
    assert!(conflicts.is_empty(), "conflicts: {conflicts:?}");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Active(held("a", LibraryAccess::Play))
    );
    assert_eq!(
        session_state(&reg, 2),
        SessionState::Active(held("b", LibraryAccess::Play))
    );
    assert_eq!(session_state(&reg, 3), SessionState::Idle);
    let before = reg.snapshot();
    let err = reg
        .begin_pick(3, "a", LibraryAccess::Play)
        .err()
        .expect("profile restored as in use");
    assert_eq!(
        err,
        RegistryError::ProfileInUse {
            profile: "a".to_string(),
            console: 1
        }
    );
    assert_eq!(reg.snapshot(), before);

    let conflicts = reg.rebuild(vec![ObservedSession {
        console: 1,
        profile: "b".to_string(),
        access: LibraryAccess::Update,
    }]);
    assert!(conflicts.is_empty(), "conflicts: {conflicts:?}");
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Active(held("b", LibraryAccess::Update))
    );
    let before = reg.snapshot();
    let err = reg
        .begin_pick(2, "a", LibraryAccess::Play)
        .err()
        .expect("restored update holds library");
    assert_eq!(err, RegistryError::LibraryInUse { console: 1 });
    assert_eq!(reg.snapshot(), before);
}

#[test]
fn rebuild_duplicate_profile_blocks_involved_consoles_and_profile() {
    let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1, 2, 3]));
    let conflicts = reg.rebuild(vec![
        ObservedSession {
            console: 1,
            profile: "a".to_string(),
            access: LibraryAccess::Play,
        },
        ObservedSession {
            console: 2,
            profile: "a".to_string(),
            access: LibraryAccess::Play,
        },
    ]);
    assert_eq!(
        conflicts,
        vec![RebuildConflict::DuplicateProfile {
            profile: "a".to_string(),
            consoles: vec![1, 2],
        }]
    );
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Blocked {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(
        session_state(&reg, 2),
        SessionState::Blocked {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(
        profile_state(&reg, "a"),
        ProfileState::Conflict {
            consoles: vec![1, 2]
        }
    );
    assert_eq!(profile_state(&reg, "b"), ProfileState::Free);

    let before = reg.snapshot();
    let err = reg
        .begin_pick(3, "a", LibraryAccess::Play)
        .err()
        .expect("conflicted profile blocked");
    assert_eq!(
        err,
        RegistryError::ProfileInUse {
            profile: "a".to_string(),
            console: 1
        }
    );
    assert_eq!(reg.snapshot(), before);
    let before = reg.snapshot();
    let err = reg
        .begin_pick(1, "b", LibraryAccess::Play)
        .err()
        .expect("blocked console");
    assert_eq!(err, RegistryError::ConsoleNotIdle { console: 1 });
    assert_eq!(reg.snapshot(), before);

    reg.begin_pick(3, "b", LibraryAccess::Play)
        .expect("uninvolved profile and console stay usable")
        .confirm_failure()
        .expect("cleanup");

    reg.begin_release(1)
        .expect("release one side of the conflict")
        .confirm_success()
        .expect("confirm");
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 2 });
    let before = reg.snapshot();
    let err = reg
        .begin_pick(3, "a", LibraryAccess::Play)
        .err()
        .expect("still conflicted on console 2");
    assert_eq!(
        err,
        RegistryError::ProfileInUse {
            profile: "a".to_string(),
            console: 2
        }
    );
    assert_eq!(reg.snapshot(), before);
}

#[test]
fn rebuild_update_alongside_others_blocks_all_involved_sessions() {
    let reg = SessionRegistry::new(&test_config(&["a", "b", "c"], &[1, 2, 3]));
    let conflicts = reg.rebuild(vec![
        ObservedSession {
            console: 1,
            profile: "a".to_string(),
            access: LibraryAccess::Update,
        },
        ObservedSession {
            console: 2,
            profile: "b".to_string(),
            access: LibraryAccess::Play,
        },
    ]);
    assert_eq!(
        conflicts,
        vec![RebuildConflict::UpdateAlongsideOthers {
            console: 1,
            profile: "a".to_string(),
            others: vec![2],
        }]
    );
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Blocked {
            held: vec![held("a", LibraryAccess::Update)]
        }
    );
    assert_eq!(
        session_state(&reg, 2),
        SessionState::Blocked {
            held: vec![held("b", LibraryAccess::Play)]
        }
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 1 });
    assert_eq!(profile_state(&reg, "b"), ProfileState::InUse { console: 2 });

    let before = reg.snapshot();
    let err = reg
        .begin_pick(3, "c", LibraryAccess::Play)
        .err()
        .expect("blocked update still holds library");
    assert_eq!(err, RegistryError::LibraryInUse { console: 1 });
    assert_eq!(reg.snapshot(), before);
    let before = reg.snapshot();
    let err = reg
        .begin_pick(3, "c", LibraryAccess::Update)
        .err()
        .expect("blocked update refuses another update too");
    assert_eq!(err, RegistryError::LibraryInUse { console: 1 });
    assert_eq!(reg.snapshot(), before);
    let before = reg.snapshot();
    let err = reg
        .begin_pick(3, "a", LibraryAccess::Update)
        .err()
        .expect("held profile is refused");
    assert_eq!(
        err,
        RegistryError::ProfileInUse {
            profile: "a".to_string(),
            console: 1
        }
    );
    assert_eq!(reg.snapshot(), before);
}

#[test]
fn rebuild_unknown_profile_and_duplicate_console_conflict() {
    let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1, 2, 3]));
    let conflicts = reg.rebuild(vec![ObservedSession {
        console: 1,
        profile: "ghost".to_string(),
        access: LibraryAccess::Play,
    }]);
    assert_eq!(
        conflicts,
        vec![RebuildConflict::UnknownProfile {
            console: 1,
            profile: "ghost".to_string(),
        }]
    );
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Blocked {
            held: vec![held("ghost", LibraryAccess::Play)]
        }
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::Free);
    let before = reg.snapshot();
    let err = reg
        .begin_pick(1, "a", LibraryAccess::Play)
        .err()
        .expect("blocked console");
    assert_eq!(err, RegistryError::ConsoleNotIdle { console: 1 });
    assert_eq!(reg.snapshot(), before);
    reg.begin_pick(2, "a", LibraryAccess::Play)
        .expect("uninvolved console")
        .confirm_failure()
        .expect("cleanup");

    let conflicts = reg.rebuild(vec![ObservedSession {
        console: 1,
        profile: "ghost".to_string(),
        access: LibraryAccess::Update,
    }]);
    assert_eq!(
        conflicts,
        vec![RebuildConflict::UnknownProfile {
            console: 1,
            profile: "ghost".to_string(),
        }]
    );
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Blocked {
            held: vec![held("ghost", LibraryAccess::Update)]
        }
    );
    let before = reg.snapshot();
    let err = reg
        .begin_pick(2, "a", LibraryAccess::Play)
        .err()
        .expect("blocked update counts as library holder");
    assert_eq!(err, RegistryError::LibraryInUse { console: 1 });
    assert_eq!(reg.snapshot(), before);

    let conflicts = reg.rebuild(vec![
        ObservedSession {
            console: 1,
            profile: "a".to_string(),
            access: LibraryAccess::Play,
        },
        ObservedSession {
            console: 1,
            profile: "b".to_string(),
            access: LibraryAccess::Play,
        },
    ]);
    assert_eq!(
        conflicts,
        vec![RebuildConflict::DuplicateConsole { console: 1 }]
    );
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Blocked {
            held: vec![
                held("a", LibraryAccess::Play),
                held("b", LibraryAccess::Play)
            ]
        }
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::InUse { console: 1 });
    assert_eq!(profile_state(&reg, "b"), ProfileState::InUse { console: 1 });
}

#[test]
fn rebuild_unknown_console_session_can_be_released() {
    let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1, 2]));
    let conflicts = reg.rebuild(vec![ObservedSession {
        console: 99,
        profile: "a".to_string(),
        access: LibraryAccess::Play,
    }]);
    assert_eq!(
        conflicts,
        vec![RebuildConflict::UnknownConsole {
            console: 99,
            profile: "a".to_string(),
        }]
    );
    assert_eq!(
        session_state(&reg, 99),
        SessionState::Blocked {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(
        profile_state(&reg, "a"),
        ProfileState::InUse { console: 99 }
    );

    let before = reg.snapshot();
    let err = reg
        .begin_pick(99, "b", LibraryAccess::Play)
        .err()
        .expect("pick on unknown console stays refused");
    assert_eq!(err, RegistryError::UnknownConsole { console: 99 });
    assert_eq!(reg.snapshot(), before);

    let release = reg
        .begin_release(99)
        .expect("recorded session can be released");
    assert_eq!(
        session_state(&reg, 99),
        SessionState::Stopping {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    release
        .confirm_failure()
        .expect("failed stop keeps reservation");
    assert_eq!(
        session_state(&reg, 99),
        SessionState::StopFailed {
            held: vec![held("a", LibraryAccess::Play)]
        }
    );
    assert_eq!(
        profile_state(&reg, "a"),
        ProfileState::InUse { console: 99 }
    );

    reg.begin_release(99)
        .expect("release retry on unknown console")
        .confirm_success()
        .expect("confirm");
    let snap = reg.snapshot();
    assert!(
        snap.sessions.iter().all(|entry| entry.console != 99),
        "unknown console must disappear after release: {:?}",
        snap.sessions
    );
    assert_eq!(profile_state(&reg, "a"), ProfileState::Free);
    assert_eq!(
        reg.begin_release(99).err().expect("no session left"),
        RegistryError::UnknownConsole { console: 99 }
    );
}

#[test]
fn stale_tickets_cannot_change_rebuilt_state() {
    let reg = SessionRegistry::new(&test_config(&["a", "b", "c"], &[1]));

    let stale = reg.begin_pick(1, "a", LibraryAccess::Play).expect("pick");
    assert!(reg.rebuild(Vec::new()).is_empty());
    assert_eq!(session_state(&reg, 1), SessionState::Idle);
    let fresh = reg.begin_pick(1, "b", LibraryAccess::Play).expect("pick");
    let before = reg.snapshot();
    assert_eq!(
        stale.confirm_success(),
        Err(RegistryError::StaleOperation { console: 1 })
    );
    assert_eq!(reg.snapshot(), before);
    fresh.confirm_failure().expect("cleanup");

    let stale = reg.begin_pick(1, "a", LibraryAccess::Play).expect("pick");
    assert!(reg.rebuild(Vec::new()).is_empty());
    let fresh = reg.begin_pick(1, "b", LibraryAccess::Play).expect("pick");
    let before = reg.snapshot();
    drop(stale);
    assert_eq!(reg.snapshot(), before);
    fresh.confirm_failure().expect("cleanup");

    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let stale = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .expect("switch");
    assert!(reg.rebuild(Vec::new()).is_empty());
    let fresh = reg.begin_pick(1, "c", LibraryAccess::Play).expect("pick");
    let before = reg.snapshot();
    let err = stale
        .confirm_old_stopped()
        .err()
        .expect("stale switch result");
    assert_eq!(err, RegistryError::StaleOperation { console: 1 });
    assert_eq!(reg.snapshot(), before);
    fresh.confirm_failure().expect("cleanup");

    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let stale = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .expect("switch");
    assert!(reg.rebuild(Vec::new()).is_empty());
    let fresh = reg.begin_pick(1, "c", LibraryAccess::Play).expect("pick");
    let before = reg.snapshot();
    assert_eq!(
        stale.confirm_stop_failed(),
        Err(RegistryError::StaleOperation { console: 1 })
    );
    assert_eq!(reg.snapshot(), before);
    fresh.confirm_failure().expect("cleanup");

    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let stale = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .expect("switch");
    assert!(reg.rebuild(Vec::new()).is_empty());
    let fresh = reg.begin_pick(1, "c", LibraryAccess::Play).expect("pick");
    let before = reg.snapshot();
    drop(stale);
    assert_eq!(reg.snapshot(), before);
    fresh.confirm_failure().expect("cleanup");

    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let stale = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .expect("switch")
        .confirm_old_stopped()
        .expect("old stopped");
    assert!(reg.rebuild(Vec::new()).is_empty());
    let fresh = reg.begin_pick(1, "c", LibraryAccess::Play).expect("pick");
    let before = reg.snapshot();
    assert_eq!(
        stale.confirm_success(),
        Err(RegistryError::StaleOperation { console: 1 })
    );
    assert_eq!(reg.snapshot(), before);
    fresh.confirm_failure().expect("cleanup");

    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let stale = reg
        .begin_switch(1, "b", LibraryAccess::Play)
        .expect("switch")
        .confirm_old_stopped()
        .expect("old stopped");
    assert!(reg.rebuild(Vec::new()).is_empty());
    let fresh = reg.begin_pick(1, "c", LibraryAccess::Play).expect("pick");
    let before = reg.snapshot();
    drop(stale);
    assert_eq!(reg.snapshot(), before);
    fresh.confirm_failure().expect("cleanup");

    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let stale = reg.begin_release(1).expect("release");
    assert!(reg.rebuild(Vec::new()).is_empty());
    let fresh = reg.begin_pick(1, "b", LibraryAccess::Play).expect("pick");
    let before = reg.snapshot();
    assert_eq!(
        stale.confirm_success(),
        Err(RegistryError::StaleOperation { console: 1 })
    );
    assert_eq!(reg.snapshot(), before);
    fresh.confirm_failure().expect("cleanup");

    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let stale = reg.begin_release(1).expect("release");
    assert!(reg.rebuild(Vec::new()).is_empty());
    let fresh = reg.begin_pick(1, "b", LibraryAccess::Play).expect("pick");
    let before = reg.snapshot();
    assert_eq!(
        stale.confirm_failure(),
        Err(RegistryError::StaleOperation { console: 1 })
    );
    assert_eq!(reg.snapshot(), before);
    fresh.confirm_failure().expect("cleanup");

    reg.begin_pick(1, "a", LibraryAccess::Play)
        .expect("pick")
        .confirm_success()
        .expect("confirm");
    let stale = reg.begin_release(1).expect("release");
    assert!(reg.rebuild(Vec::new()).is_empty());
    let fresh = reg.begin_pick(1, "b", LibraryAccess::Play).expect("pick");
    let before = reg.snapshot();
    drop(stale);
    assert_eq!(reg.snapshot(), before);
    fresh.confirm_failure().expect("cleanup");
}

#[test]
fn concurrent_switches_race_for_the_same_profile() {
    let profiles = ["p0", "p1", "p2", "p3", "p4", "p5", "p6", "p7", "shared"];
    let consoles: Vec<u32> = (1..=8).collect();
    for round in 0..200 {
        let reg = SessionRegistry::new(&test_config(&profiles, &consoles));
        for console in 1..=8u32 {
            let profile = profiles[(console - 1) as usize];
            reg.begin_pick(console, profile, LibraryAccess::Play)
                .expect("setup pick")
                .confirm_success()
                .expect("setup confirm");
        }
        let barrier = Arc::new(Barrier::new(8));
        let mut handles = Vec::new();
        for console in 1..=8u32 {
            let reg = reg.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                barrier.wait();
                let result = reg.begin_switch(console, "shared", LibraryAccess::Play);
                (console, result)
            }));
        }
        let mut winners = Vec::new();
        for handle in handles {
            let (console, result) = handle.join().expect("thread");
            match result {
                Ok(ticket) => winners.push((console, ticket)),
                Err(err) => assert!(
                    matches!(&err, RegistryError::ProfileInUse { profile, .. } if profile == "shared"),
                    "round {round}: unexpected error {err}"
                ),
            }
        }
        assert_eq!(
            winners.len(),
            1,
            "round {round}: winning consoles {:?}",
            winners
                .iter()
                .map(|(console, _)| *console)
                .collect::<Vec<_>>()
        );
        let (winner_console, ticket) = winners.remove(0);
        assert_eq!(
            session_state(&reg, winner_console),
            SessionState::Switching {
                old: held(profiles[(winner_console - 1) as usize], LibraryAccess::Play),
                new: held("shared", LibraryAccess::Play),
            },
            "round {round}"
        );
        assert_eq!(
            profile_state(&reg, "shared"),
            ProfileState::InUse {
                console: winner_console
            },
            "round {round}"
        );
        let snap = reg.snapshot();
        assert!(
            snap.profiles
                .iter()
                .all(|entry| !matches!(entry.state, ProfileState::Conflict { .. })),
            "round {round}: profile conflict in snapshot: {:?}",
            snap.profiles
        );
        drop(ticket);
    }
}

#[test]
fn rebuild_duplicate_update_never_lists_own_console() {
    let reg = SessionRegistry::new(&test_config(&["a", "b"], &[1, 2]));
    let conflicts = reg.rebuild(vec![
        ObservedSession {
            console: 1,
            profile: "a".to_string(),
            access: LibraryAccess::Update,
        },
        ObservedSession {
            console: 1,
            profile: "a".to_string(),
            access: LibraryAccess::Update,
        },
    ]);
    assert_eq!(
        conflicts,
        vec![RebuildConflict::DuplicateConsole { console: 1 }]
    );
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Blocked {
            held: vec![held("a", LibraryAccess::Update)]
        }
    );

    let conflicts = reg.rebuild(vec![
        ObservedSession {
            console: 1,
            profile: "a".to_string(),
            access: LibraryAccess::Update,
        },
        ObservedSession {
            console: 1,
            profile: "a".to_string(),
            access: LibraryAccess::Update,
        },
        ObservedSession {
            console: 2,
            profile: "b".to_string(),
            access: LibraryAccess::Play,
        },
    ]);
    assert_eq!(
        conflicts,
        vec![
            RebuildConflict::DuplicateConsole { console: 1 },
            RebuildConflict::UpdateAlongsideOthers {
                console: 1,
                profile: "a".to_string(),
                others: vec![2],
            },
        ]
    );
    assert_eq!(
        session_state(&reg, 1),
        SessionState::Blocked {
            held: vec![held("a", LibraryAccess::Update)]
        }
    );
    assert_eq!(
        session_state(&reg, 2),
        SessionState::Blocked {
            held: vec![held("b", LibraryAccess::Play)]
        }
    );
}

#[test]
fn errors_have_clear_messages() {
    assert_eq!(
        RegistryError::ProfileInUse {
            profile: "a".to_string(),
            console: 2
        }
        .to_string(),
        "profile 'a' is in use by console 2"
    );
    assert_eq!(
        RegistryError::LibraryInUse { console: 3 }.to_string(),
        "library is in use by console 3"
    );
    assert_eq!(
        RegistryError::ConsoleBusy { console: 1 }.to_string(),
        "console 1 is busy with another operation"
    );
}
