use oc_launcher::windows::*;
use std::collections::HashSet;

const L: &str = LAUNCHER_APP_ID;

fn top(policy: &mut WindowPolicy, id: u64, app_id: &str, activated: bool) -> Vec<WindowCommand> {
    policy.handle(WindowEvent::Toplevel {
        id,
        app_id: app_id.into(),
        activated,
    })
}

fn closed(policy: &mut WindowPolicy, id: u64) -> Vec<WindowCommand> {
    policy.handle(WindowEvent::Closed { id })
}

#[test]
fn only_the_exact_launcher_app_id_is_special() {
    assert!(is_launcher_app_id("open-console-launcher"));
    assert!(!is_launcher_app_id("Open-Console-Launcher"));
    assert!(!is_launcher_app_id("steam_app_1"));
    assert!(!is_launcher_app_id(""));
    let mut policy = WindowPolicy::new();
    // arbitrary classes are all game/source windows
    let mut game_ids = HashSet::new();
    for (id, name) in [
        (2, "steam_app_1"),
        (3, "Steam"),
        (4, "steamwebhelper"),
        (5, "MyGame"),
        (6, "WrappedGame"),
        (7, "org.example.App"),
    ] {
        let _ = top(&mut policy, id, name, false);
        game_ids.insert(id);
    }
    let view = policy.view();
    assert!(view.any_game_window);
    assert_eq!(view.last_game, None);
    // no command without an explicit intent
    assert_eq!(top(&mut policy, 1, L, false), vec![]);
    assert!(!policy.view().launcher_in_front);
}

#[test]
fn start_brings_launcher_front_when_no_other_window_exists() {
    let mut policy = WindowPolicy::new();
    assert_eq!(
        policy.intent(WindowIntent::Start),
        vec![WindowCommand::ShowLauncher]
    );
    // own toplevel appears unactivated: pending activation is sent once
    assert_eq!(
        top(&mut policy, 1, L, false),
        vec![WindowCommand::Activate(1)]
    );
    assert_eq!(top(&mut policy, 1, L, false), vec![]);
    assert!(!policy.view().launcher_in_front);
    assert_eq!(top(&mut policy, 1, L, true), vec![]);
    assert!(policy.view().launcher_in_front);
    assert!(!policy.view().any_game_window);
}

#[test]
fn start_after_restart_with_game_stays_hidden_and_does_not_activate() {
    let mut policy = WindowPolicy::new();
    // existing windows enumerated before Start
    assert_eq!(top(&mut policy, 2, "steam_app_1", true), vec![]);
    assert_eq!(policy.intent(WindowIntent::Start), vec![]);
    assert_eq!(top(&mut policy, 1, L, false), vec![]);
    let view = policy.view();
    assert!(!view.launcher_in_front);
    assert!(view.any_game_window);
    assert_eq!(view.last_game, Some(2));
}

#[test]
fn menu_opens_over_game_and_resume_focuses_last_game_window() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    // game appears and takes the front
    let _ = top(&mut policy, 2, "game", true);
    let _ = top(&mut policy, 1, L, false);
    assert!(!policy.view().launcher_in_front);
    assert_eq!(policy.view().last_game, Some(2));
    // chord menu: bring launcher over game
    assert_eq!(
        policy.intent(WindowIntent::MenuOpened),
        vec![WindowCommand::Activate(1)]
    );
    let _ = top(&mut policy, 1, L, true);
    let _ = top(&mut policy, 2, "game", false);
    assert!(policy.view().launcher_in_front);
    // resume sends focus back to game's window
    assert_eq!(
        policy.intent(WindowIntent::ResumeGame),
        vec![WindowCommand::Activate(2)]
    );
    // multiple game windows: last activated wins
    let _ = top(&mut policy, 3, "game-dialog", true);
    let _ = policy.intent(WindowIntent::MenuOpened);
    let _ = top(&mut policy, 1, L, true);
    assert_eq!(
        policy.intent(WindowIntent::ResumeGame),
        vec![WindowCommand::Activate(3)]
    );
    // closing the last game window falls back to the previous game window
    let _ = closed(&mut policy, 3);
    assert_eq!(
        policy.intent(WindowIntent::ResumeGame),
        vec![WindowCommand::Activate(2)]
    );
}

#[test]
fn game_ended_brings_launcher_over_windows_the_source_leaves_open() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    let _ = top(&mut policy, 2, "game", true);
    let _ = top(&mut policy, 1, L, false);
    // Steam's own windows stay open after the game ends
    let _ = top(&mut policy, 3, "Steam", true);
    let _ = top(&mut policy, 4, "steamwebhelper", false);
    assert_eq!(
        policy.intent(WindowIntent::GameEnded),
        vec![WindowCommand::Activate(1)]
    );
    let _ = top(&mut policy, 1, L, true);
    let _ = top(&mut policy, 3, "Steam", false);
    let view = policy.view();
    assert!(view.launcher_in_front);
    assert!(view.any_game_window);
}

#[test]
fn opening_keeps_launcher_front_until_a_window_after_running_appears() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    // Launch begins: opening phase.
    let _ = policy.set_session(FrontPhase::Opening, false, false);
    // Steam's source window appears while the game is opening: the launcher
    // stays in front (it is re-activated when the source tries to take over).
    assert_eq!(
        top(&mut policy, 2, "Steam", true),
        vec![WindowCommand::Activate(1)]
    );
    let _ = top(&mut policy, 1, L, true);
    let _ = top(&mut policy, 2, "Steam", false);
    assert!(policy.launcher_should_be_front());
    // The game is running: a window that appeared before running still does
    // not take the front by itself (L89); only resuming or a new window does.
    assert!(policy
        .set_session(FrontPhase::Running, false, false)
        .is_empty());
    assert!(policy.launcher_should_be_front());
    // A newer window that comes after the game is running makes way.
    assert_eq!(
        top(&mut policy, 3, "anything", true),
        vec![WindowCommand::Activate(3)]
    );
    let _ = top(&mut policy, 2, "Steam", false);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, false);
    assert!(!policy.launcher_should_be_front());
    assert_eq!(policy.view().last_game, Some(3));
    // If the game ends, the explicit intent raises the launcher over what the
    // source leaves open.
    assert_eq!(
        policy.intent(WindowIntent::GameEnded),
        vec![WindowCommand::Activate(1)]
    );
}

#[test]
fn attention_and_show_source_give_way_and_the_chord_brings_the_launcher_back() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    let _ = policy.set_session(FrontPhase::Opening, false, false);
    let _ = top(&mut policy, 2, "Steam", true);
    let _ = top(&mut policy, 1, L, true);
    // The source needs an answer: the source window gets the front.
    assert_eq!(
        policy.set_session(FrontPhase::Opening, true, false),
        vec![WindowCommand::Activate(2)]
    );
    assert!(!policy.launcher_should_be_front());
    // Chord brings the launcher back while attention stays true.
    assert_eq!(
        policy.intent(WindowIntent::LauncherFront),
        vec![WindowCommand::Activate(1)]
    );
    assert!(policy.launcher_should_be_front());
    // The player asks to see again.
    assert_eq!(
        policy.intent(WindowIntent::ShowSource),
        vec![WindowCommand::Activate(2)]
    );
    // Answer arrives: launcher returns to the opening screen.
    assert_eq!(
        policy.set_session(FrontPhase::Opening, false, false),
        vec![WindowCommand::Activate(1)]
    );
    assert!(policy.launcher_should_be_front());
}

#[test]
fn launcher_not_yet_mapped_is_shown_then_activated_when_it_appears() {
    let mut policy = WindowPolicy::new();
    // restart hidden with a running game
    let _ = top(&mut policy, 2, "game", true);
    let _ = policy.intent(WindowIntent::Start);
    assert_eq!(
        policy.intent(WindowIntent::MenuOpened),
        vec![WindowCommand::ShowLauncher]
    );
    // extra events before own window maps do not duplicate the request
    let _ = top(&mut policy, 3, "Steam", false);
    assert_eq!(
        policy.intent(WindowIntent::MenuOpened),
        vec![WindowCommand::ShowLauncher]
    );
    assert_eq!(
        top(&mut policy, 1, L, false),
        vec![WindowCommand::Activate(1)]
    );
    let _ = top(&mut policy, 1, L, true);
    assert!(policy.view().launcher_in_front);
}

#[test]
fn game_ended_before_launcher_ever_mapped_shows_and_activates_it() {
    let mut policy = WindowPolicy::new();
    let _ = top(&mut policy, 2, "game", true);
    let _ = policy.intent(WindowIntent::Start);
    assert_eq!(
        policy.intent(WindowIntent::GameEnded),
        vec![WindowCommand::ShowLauncher]
    );
    let _ = top(&mut policy, 2, "Steam", false);
    assert!(!policy.view().launcher_in_front);
    assert_eq!(
        top(&mut policy, 1, L, false),
        vec![WindowCommand::Activate(1)]
    );
}

#[test]
fn closed_toplevels_are_cleaned_up() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    let _ = top(&mut policy, 2, "game", true);
    let _ = top(&mut policy, 1, L, false);
    assert_eq!(closed(&mut policy, 2), vec![]);
    let view = policy.view();
    assert!(!view.any_game_window);
    assert_eq!(view.last_game, None);
    assert_eq!(policy.intent(WindowIntent::ResumeGame), vec![]);
    // closing own window clears own id
    assert_eq!(closed(&mut policy, 1), vec![]);
    assert!(!policy.view().launcher_in_front);
    assert_eq!(
        policy.intent(WindowIntent::MenuOpened),
        vec![WindowCommand::ShowLauncher]
    );
}

#[test]
fn disconnected_manager_is_safe() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    assert_eq!(policy.handle(WindowEvent::Disconnected), vec![]);
    assert_eq!(
        policy.intent(WindowIntent::MenuOpened),
        vec![WindowCommand::Activate(1)]
    );
}

#[test]
fn randomized_policy_commands_target_open_toplevels_and_view_is_consistent() {
    let mut policy = WindowPolicy::new();
    let mut seed = 0xdead_beef_u64;
    let mut open: HashSet<u64> = HashSet::new();
    let mut own: Option<u64> = None;
    let mut next_id = 1;
    let _ = policy.intent(WindowIntent::Start);
    for step in 0..500 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let commands = match seed % 6 {
            0 => {
                let id = next_id;
                next_id += 1;
                open.insert(id);
                let app = if seed & 1 == 0 && own.is_none() {
                    own = Some(id);
                    L.to_string()
                } else {
                    format!("app{id}")
                };
                let act = seed & 2 != 0;
                top(&mut policy, id, &app, act)
            }
            1 if !open.is_empty() => {
                let mut ids: Vec<u64> = open.iter().copied().collect();
                ids.sort();
                let id = ids[(seed as usize) % ids.len()];
                open.remove(&id);
                if own == Some(id) {
                    own = None;
                }
                closed(&mut policy, id)
            }
            2 if !open.is_empty() => {
                let mut ids: Vec<u64> = open.iter().copied().collect();
                ids.sort();
                let id = ids[(seed as usize) % ids.len()];
                let app = if own == Some(id) { L } else { "app" };
                top(&mut policy, id, app, true)
            }
            3 => policy.intent(WindowIntent::MenuOpened),
            4 => policy.intent(WindowIntent::ResumeGame),
            _ => policy.intent(WindowIntent::GameEnded),
        };
        for command in commands {
            match command {
                WindowCommand::ShowLauncher => {}
                WindowCommand::Activate(id) => {
                    assert!(open.contains(&id), "activate closed id {id} at step {step}");
                }
            }
        }
        let view = policy.view();
        assert_eq!(view.any_game_window, open.iter().any(|id| Some(*id) != own));
        if let Some(id) = view.last_game {
            assert!(open.contains(&id));
        }
        if view.launcher_in_front {
            assert!(own.is_some());
        }
    }
}

#[test]
fn t6f_f2_no_game_source_window_never_buries_launcher_and_restart_returns_to_it() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    // Games/profiles screens: no game running, a source window appears.
    let _ = policy.set_session(FrontPhase::None, false, false);
    let commands = top(&mut policy, 2, "Steam", true);
    assert!(
        commands.contains(&WindowCommand::Activate(1)),
        "source window buried the launcher: {commands:?}"
    );
    assert!(policy.launcher_should_be_front());

    // Restart while a source window is still open on a no-game screen:
    // whichever order the snapshot and Ready arrive in, the launcher shows.
    for snapshot_first in [false, true] {
        let mut policy = WindowPolicy::new();
        let _ = top(&mut policy, 2, "Steam", true);
        if snapshot_first {
            let _ = policy.set_session(FrontPhase::None, false, false);
            let cmds = policy.intent(WindowIntent::Start);
            assert!(
                cmds.contains(&WindowCommand::ShowLauncher)
                    || cmds.contains(&WindowCommand::Activate(1)),
                "restart stayed hidden on a no-game screen: {cmds:?}"
            );
        } else {
            let _ = policy.intent(WindowIntent::Start);
            let cmds = policy.set_session(FrontPhase::None, false, false);
            assert!(
                !cmds.is_empty(),
                "restart with a source window stayed hidden after the snapshot"
            );
        }
        assert!(policy.launcher_should_be_front());
    }
}

#[test]
fn t6f_f3_only_the_first_launcher_window_is_ours() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    let _ = top(&mut policy, 2, L, true);
    assert!(!policy.view().launcher_in_front);
    assert_eq!(policy.view().last_game, Some(2));
}

#[test]
fn t6f_k2_window_appearing_while_opening_waits_for_resume() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    let _ = policy.set_session(FrontPhase::Opening, false, false);
    // The game window appears before the session knows the game is running.
    let cmds = top(&mut policy, 2, "game", true);
    assert!(
        cmds.contains(&WindowCommand::Activate(1)),
        "launcher lost the front while opening: {cmds:?}"
    );
    let _ = top(&mut policy, 1, L, true);
    let cmds = policy.set_session(FrontPhase::Running, false, false);
    assert!(
        cmds.is_empty(),
        "window that appeared before running was activated by itself: {cmds:?}"
    );
    assert!(policy.launcher_should_be_front());
    assert_eq!(
        policy.intent(WindowIntent::MenuOpened),
        vec![WindowCommand::Activate(1)]
    );
    assert_eq!(
        policy.intent(WindowIntent::ResumeGame),
        vec![WindowCommand::Activate(2)]
    );
}

#[test]
fn t6f_k2_source_window_during_opening_stays_back_until_a_new_window_after_running() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    let _ = policy.set_session(FrontPhase::Opening, false, false);
    // Steam's source window (or a splash) appears while opening.
    let cmds = top(&mut policy, 2, "Steam", true);
    assert!(cmds.contains(&WindowCommand::Activate(1)));
    let _ = top(&mut policy, 1, L, true);
    // When the game runs, that earlier window still does not take the front.
    let cmds = policy.set_session(FrontPhase::Running, false, false);
    assert!(
        cmds.is_empty(),
        "source window during opening took the front at Running: {cmds:?}"
    );
    assert!(policy.launcher_should_be_front());
    // A new window that appears after running does take the front.
    assert_eq!(
        top(&mut policy, 3, "game", true),
        vec![WindowCommand::Activate(3)]
    );
    let _ = top(&mut policy, 1, L, false);
    assert!(!policy.launcher_should_be_front());
}

#[test]
fn t6f_k2_pre_existing_source_window_still_never_comes_front_by_itself() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    // Source window already there before this launch.
    let _ = top(&mut policy, 2, "Steam", false);
    let _ = policy.set_session(FrontPhase::Opening, false, false);
    // During opening it does not bury the launcher.
    let cmds = top(&mut policy, 2, "Steam", true);
    assert!(cmds.contains(&WindowCommand::Activate(1)));
    let _ = top(&mut policy, 1, L, true);
    // When running it still does not take over by itself.
    assert!(policy
        .set_session(FrontPhase::Running, false, false)
        .is_empty());
    assert!(policy.launcher_should_be_front());
    // Resuming always shows the newest window that is not the launcher's.
    let _ = policy.intent(WindowIntent::MenuOpened);
    assert_eq!(
        policy.intent(WindowIntent::ResumeGame),
        vec![WindowCommand::Activate(2)]
    );
}

#[test]
fn t6f_k2_splash_then_main_window_and_source_window_during_opening() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    let _ = policy.set_session(FrontPhase::Opening, false, false);
    // Splash (or source window) appears while opening: launcher keeps front.
    let cmds = top(&mut policy, 2, "splash", true);
    assert!(cmds.contains(&WindowCommand::Activate(1)));
    let _ = top(&mut policy, 1, L, true);
    // Running does not activate the splash that appeared before running.
    assert!(policy
        .set_session(FrontPhase::Running, false, false)
        .is_empty());
    let _ = top(&mut policy, 2, "splash", true);
    // Main window appeared after running: it takes the front.
    assert_eq!(
        top(&mut policy, 3, "main", true),
        vec![WindowCommand::Activate(3)]
    );
    let _ = top(&mut policy, 1, L, false);
    assert_eq!(policy.view().last_game, Some(3));
    // And resuming always shows the newest non-launcher window.
    let _ = policy.intent(WindowIntent::MenuOpened);
    assert_eq!(
        policy.intent(WindowIntent::ResumeGame),
        vec![WindowCommand::Activate(3)]
    );
}
