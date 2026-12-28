use oc_launcher::windows::*;
use std::collections::HashSet;

const L: &str = LAUNCHER_APP_ID;

fn top(policy: &mut WindowPolicy, id: u64, app_id: &str, activated: bool) -> Vec<WindowCommand> {
    top_min(policy, id, app_id, activated, false)
}

fn top_min(
    policy: &mut WindowPolicy,
    id: u64,
    app_id: &str,
    activated: bool,
    minimized: bool,
) -> Vec<WindowCommand> {
    policy.handle(WindowEvent::Toplevel {
        id,
        app_id: app_id.into(),
        activated,
        minimized,
    })
}

fn closed(policy: &mut WindowPolicy, id: u64) -> Vec<WindowCommand> {
    policy.handle(WindowEvent::Closed { id })
}

fn base_with_launcher() -> WindowPolicy {
    let mut policy = WindowPolicy::new();
    assert_eq!(
        policy.intent(WindowIntent::Start),
        vec![WindowCommand::ShowLauncher]
    );
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    policy
}

#[test]
fn only_the_exact_launcher_app_id_is_special() {
    assert!(is_launcher_app_id("open-console-launcher"));
    assert!(!is_launcher_app_id("Open-Console-Launcher"));
    assert!(!is_launcher_app_id("steam_app_1"));
    assert!(!is_launcher_app_id(""));
    let mut policy = WindowPolicy::new();
    let mut game_ids = HashSet::new();
    for (id, name) in [
        (2, "steam_app_1"),
        (3, "steam"),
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
    assert_eq!(top(&mut policy, 1, L, false), vec![]);
    assert!(!policy.view().launcher_in_front);
}

#[test]
fn start_shows_launcher_when_no_other_window_exists() {
    let mut policy = WindowPolicy::new();
    assert_eq!(
        policy.intent(WindowIntent::Start),
        vec![WindowCommand::ShowLauncher]
    );
    assert_eq!(
        top(&mut policy, 1, L, false),
        vec![WindowCommand::Activate(1)]
    );
    assert!(policy.view().launcher_in_front);
    assert_eq!(top(&mut policy, 1, L, true), vec![]);
    assert!(policy.view().launcher_in_front);
    assert!(!policy.view().any_game_window);
}

#[test]
fn start_after_restart_with_game_stays_hidden_and_focuses_the_game() {
    let mut policy = WindowPolicy::new();
    let _ = top(&mut policy, 2, "steam_app_1", true);
    assert_eq!(policy.intent(WindowIntent::Start), vec![]);
    let view = policy.view();
    assert!(!policy.view().launcher_in_front);
    assert!(view.any_game_window);
    assert_eq!(view.last_game, Some(2));
    // The first snapshot during that running game keeps the game focused and
    // the launcher hidden.
    let cmds = policy.update(FrontScreen::Playing, false, &[]);
    assert!(
        cmds.is_empty(),
        "restart over running game changed: {cmds:?}"
    );
    assert!(policy.game_window_visible());
    assert!(!policy.launcher_should_be_front());
    assert!(!policy.launcher_visible());
}

#[test]
fn restart_snapshot_before_the_compositor_enumerates_the_game_stays_hidden() {
    let mut policy = WindowPolicy::new();
    // The first snapshot arrives before Wayland has enumerated toplevels.
    assert!(policy.update(FrontScreen::Playing, false, &[]).is_empty());
    // Existing game window is then enumerated before Ready/Start.
    assert!(top(&mut policy, 2, "steam_app_1", true).is_empty());
    assert_eq!(policy.intent(WindowIntent::Start), vec![]);
    assert!(policy.game_window_visible());
    assert!(!policy.launcher_should_be_front());
    assert!(!policy.launcher_visible());
    assert!(!policy.view().launcher_in_front);
}

#[test]
fn menu_opens_over_game_and_resume_focuses_last_game_window() {
    let mut policy = base_with_launcher();
    let _ = policy.update(FrontScreen::Opening, false, &[]);
    let _ = policy.update(FrontScreen::Playing, false, &[]);
    // game appears after running: launcher hides, game keeps focus
    assert_eq!(
        top(&mut policy, 2, "game", true),
        vec![WindowCommand::HideLauncher]
    );
    assert!(!policy.launcher_should_be_front());
    assert!(!policy.view().launcher_in_front);
    assert_eq!(top(&mut policy, 1, L, false), vec![]);
    // chord menu: launcher is shown on top; the game keeps the seat focus
    assert_eq!(
        policy.intent(WindowIntent::MenuOpened),
        vec![WindowCommand::ShowLauncher]
    );
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    // launcher maps and gets focus by mapping: focus goes back to the game at once
    assert_eq!(
        top(&mut policy, 1, L, true),
        vec![WindowCommand::Activate(2)]
    );
    assert!(!policy.view().launcher_in_front);
    // resume hides the launcher and focuses the game's window
    let cmds = policy.intent(WindowIntent::ResumeGame);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(!policy.launcher_should_be_front());
    let _ = top(&mut policy, 2, "game", true);
    // multiple game windows appearing after running: newest wins focus
    let cmds = top(&mut policy, 3, "game-dialog", false);
    assert_eq!(cmds, vec![WindowCommand::Activate(3)]);
    assert_eq!(top(&mut policy, 3, "game-dialog", true), vec![]);
    let _ = policy.intent(WindowIntent::MenuOpened);
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    // resume chooses newest window
    let cmds = policy.intent(WindowIntent::ResumeGame);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    let _ = top(&mut policy, 3, "game-dialog", true);
    // closing the resumed window brings the launcher back (seen) and focuses
    // the older window behind it; the older window can be shown on request.
    let _ = closed(&mut policy, 3);
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    assert_eq!(
        policy.intent(WindowIntent::ShowSource),
        vec![WindowCommand::HideLauncher]
    );
    let _ = top(&mut policy, 2, "game", true);
}

#[test]
fn game_ended_brings_launcher_over_windows_the_source_leaves_open() {
    let mut policy = base_with_launcher();
    let _ = policy.update(FrontScreen::Opening, false, &[]);
    let _ = policy.update(FrontScreen::Playing, false, &[]);
    let _ = top(&mut policy, 2, "game", true);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 3, "steam", true);
    let _ = top(&mut policy, 4, "steamwebhelper", false);
    let cmds = policy.update(FrontScreen::Launcher, false, &[WindowIntent::GameEnded]);
    assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    // A source/game window exists, so it keeps the seat focus behind the launcher.
    assert_eq!(
        top(&mut policy, 1, L, true),
        vec![WindowCommand::Activate(3)]
    );
    let view = policy.view();
    assert!(view.any_game_window);
    assert!(!view.launcher_in_front);
}

#[test]
fn opening_keeps_launcher_seen_and_focuses_new_windows_behind_it() {
    let mut policy = base_with_launcher();
    let _ = policy.update(FrontScreen::Opening, false, &[]);
    // Source window appears while opening: launcher stays seen on top, but
    // the window keeps the seat focus (fake mapped without activation).
    assert_eq!(
        top(&mut policy, 2, "steam", false),
        vec![WindowCommand::Activate(2)]
    );
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    // If the launcher gets focus by mapping, focus returns to the source at once.
    assert_eq!(
        top(&mut policy, 1, L, true),
        vec![WindowCommand::Activate(2)]
    );
    let _ = top(&mut policy, 2, "steam", true);
    // A window seen before running never takes the seen front by itself.
    assert!(policy.update(FrontScreen::Playing, false, &[]).is_empty());
    assert!(policy.launcher_should_be_front());
    // A newer window after running hides the launcher and owns the focus.
    let cmds = top(&mut policy, 3, "anything", false);
    assert_eq!(
        cmds,
        vec![WindowCommand::HideLauncher, WindowCommand::Activate(3)]
    );
    assert_eq!(top(&mut policy, 3, "anything", true), vec![]);
    assert!(!policy.launcher_should_be_front());
    assert!(!policy.launcher_visible());
    assert_eq!(policy.view().last_game, Some(3));
    // If the game ends, the launcher is shown over what the source leaves open.
    let cmds = policy.update(FrontScreen::Launcher, false, &[WindowIntent::GameEnded]);
    assert_eq!(cmds, vec![WindowCommand::ShowLauncher]);
    assert!(policy.launcher_should_be_front());
}

#[test]
fn attention_hides_launcher_for_source_and_chord_brings_it_back_without_auto_give_way() {
    let mut policy = base_with_launcher();
    let _ = policy.update(FrontScreen::Opening, false, &[]);
    let _ = top(&mut policy, 2, "steam", false);
    let _ = top(&mut policy, 2, "steam", true);
    // Attention: launcher hides, source window is seen and focused.
    assert_eq!(
        policy.update(FrontScreen::Opening, true, &[]),
        vec![WindowCommand::HideLauncher]
    );
    assert!(!policy.launcher_should_be_front());
    assert!(!policy.launcher_visible());
    // SELECT+START: launcher is shown again on top; focus stays on the source.
    assert_eq!(
        policy.intent(WindowIntent::LauncherFront),
        vec![WindowCommand::ShowLauncher]
    );
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    assert_eq!(
        top(&mut policy, 1, L, true),
        vec![WindowCommand::Activate(2)]
    );
    // Source window closing and reopening does not hide the launcher again.
    let _ = closed(&mut policy, 2);
    assert!(policy.launcher_should_be_front());
    let cmds = top(&mut policy, 3, "steam", true);
    assert!(
        !cmds.contains(&WindowCommand::HideLauncher),
        "launcher gave way again by itself after the chord: {cmds:?}"
    );
    assert!(policy.launcher_should_be_front());
    // «Ver qué está pasando» explicitly hides the launcher to show the source.
    let cmds = policy.intent(WindowIntent::ShowSource);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    let _ = top(&mut policy, 3, "steam", true);
    assert!(!policy.launcher_should_be_front());
    // Closing that window shows the launcher again; a reopened one does not
    // hide it by itself after the chorus dismissal.
    let cmds = closed(&mut policy, 3);
    assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    let cmds = top(&mut policy, 4, "steam", true);
    assert!(
        !cmds.contains(&WindowCommand::HideLauncher),
        "launcher gave way again by itself: {cmds:?}"
    );

    // Answer arrives: attention false shows the launcher; focus stays with source.
    let mut answered = base_with_launcher();
    let _ = answered.update(FrontScreen::Opening, false, &[]);
    let _ = top(&mut answered, 2, "steam", true);
    assert_eq!(
        answered.update(FrontScreen::Opening, true, &[]),
        vec![WindowCommand::HideLauncher]
    );
    let cmds = answered.update(FrontScreen::Opening, false, &[]);
    assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
    assert!(answered.launcher_should_be_front());
    assert!(answered.launcher_visible());
}

#[test]
fn launcher_not_yet_mapped_is_shown_then_focus_stays_on_the_existing_window() {
    let mut policy = WindowPolicy::new();
    let _ = top(&mut policy, 2, "game", true);
    let _ = policy.intent(WindowIntent::Start);
    assert_eq!(
        policy.intent(WindowIntent::MenuOpened),
        vec![WindowCommand::ShowLauncher]
    );
    let _ = top(&mut policy, 3, "steam", false);
    assert_eq!(policy.intent(WindowIntent::MenuOpened), vec![]);
    // Mapping the launcher into focus immediately gives focus back to the window.
    assert_eq!(
        top(&mut policy, 1, L, true),
        vec![WindowCommand::Activate(2)]
    );
    assert!(policy.launcher_visible());
    assert!(!policy.view().launcher_in_front);
}

#[test]
fn game_ended_before_launcher_ever_mapped_shows_it_without_stealing_focus() {
    let mut policy = WindowPolicy::new();
    let _ = top(&mut policy, 2, "game", true);
    let _ = policy.intent(WindowIntent::Start);
    assert_eq!(
        policy.intent(WindowIntent::GameEnded),
        vec![WindowCommand::ShowLauncher]
    );
    assert_eq!(top(&mut policy, 1, L, false), vec![]);
    assert_eq!(
        top(&mut policy, 1, L, true),
        vec![WindowCommand::Activate(2)]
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
    assert_eq!(closed(&mut policy, 2), vec![WindowCommand::Activate(1)]);
    let view = policy.view();
    assert!(!view.any_game_window);
    assert_eq!(view.last_game, None);
    assert_eq!(policy.intent(WindowIntent::ResumeGame), vec![]);
    assert_eq!(closed(&mut policy, 1), vec![]);
    assert!(!policy.view().launcher_in_front);
    let _ = policy.intent(WindowIntent::MenuOpened);
    assert!(policy.launcher_should_be_front());
}

#[test]
fn disconnected_manager_is_safe() {
    let mut policy = WindowPolicy::new();
    let _ = policy.intent(WindowIntent::Start);
    let _ = top(&mut policy, 1, L, false);
    let _ = top(&mut policy, 1, L, true);
    assert_eq!(policy.handle(WindowEvent::Disconnected), vec![]);
    assert!(policy.launcher_should_be_front());
    assert!(policy.view().launcher_in_front);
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
        let commands = match seed % 8 {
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
            5 => policy.intent(WindowIntent::ShowSource),
            6 => policy.intent(WindowIntent::LauncherFront),
            _ => {
                let screen = match seed % 6 {
                    0 => FrontScreen::Launcher,
                    1 => FrontScreen::Opening,
                    2 => FrontScreen::Playing,
                    3 => FrontScreen::Menu,
                    4 => FrontScreen::Closing,
                    _ => FrontScreen::Error,
                };
                let attention = seed & 4 != 0;
                policy.update(screen, attention, &[WindowIntent::GameEnded])
            }
        };
        for command in commands {
            match command {
                WindowCommand::ShowLauncher | WindowCommand::HideLauncher => {}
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
    let mut policy = base_with_launcher();
    let _ = policy.update(FrontScreen::Launcher, false, &[]);
    let cmds = top(&mut policy, 2, "steam", false);
    assert_eq!(cmds, vec![WindowCommand::Activate(2)]);
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());

    for snapshot_first in [false, true] {
        let mut policy = WindowPolicy::new();
        let _ = top(&mut policy, 2, "steam", true);
        if snapshot_first {
            let _ = policy.update(FrontScreen::Launcher, false, &[]);
            let cmds = policy.intent(WindowIntent::Start);
            assert!(
                cmds.contains(&WindowCommand::ShowLauncher),
                "restart stayed hidden on a no-game screen: {cmds:?}"
            );
        } else {
            let _ = policy.intent(WindowIntent::Start);
            let cmds = policy.update(FrontScreen::Launcher, false, &[]);
            assert!(
                cmds.contains(&WindowCommand::ShowLauncher),
                "restart with a source window stayed hidden after the snapshot: {cmds:?}"
            );
        }
        assert!(policy.launcher_should_be_front());
        assert!(policy.launcher_visible());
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
    let mut policy = base_with_launcher();
    let _ = policy.update(FrontScreen::Opening, false, &[]);
    let cmds = top(&mut policy, 2, "game", true);
    assert_eq!(cmds, vec![]);
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    let _ = top(&mut policy, 1, L, true);
    let cmds = policy.update(FrontScreen::Playing, false, &[]);
    assert!(
        cmds.is_empty(),
        "window that appeared before running was activated by itself: {cmds:?}"
    );
    assert!(policy.launcher_should_be_front());
    let cmds = policy.intent(WindowIntent::MenuOpened);
    assert!(cmds.contains(&WindowCommand::ShowLauncher) || cmds.is_empty());
    let cmds = policy.intent(WindowIntent::ResumeGame);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
}

#[test]
fn t6f_k2_pre_existing_source_window_still_never_comes_front_by_itself() {
    let mut policy = base_with_launcher();
    let _ = top(&mut policy, 2, "steam", false);
    let _ = policy.update(FrontScreen::Opening, false, &[]);
    let cmds = top(&mut policy, 2, "steam", true);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    let _ = top(&mut policy, 1, L, true);
    assert!(policy.update(FrontScreen::Playing, false, &[]).is_empty());
    assert!(policy.launcher_should_be_front());
    let _ = policy.intent(WindowIntent::MenuOpened);
    let cmds = policy.intent(WindowIntent::ResumeGame);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
}

#[test]
fn t6f_k2_splash_then_main_window_and_source_window_during_opening() {
    let mut policy = base_with_launcher();
    let _ = policy.update(FrontScreen::Opening, false, &[]);
    let cmds = top(&mut policy, 2, "splash", true);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    let _ = top(&mut policy, 1, L, true);
    assert!(policy.update(FrontScreen::Playing, false, &[]).is_empty());
    let _ = top(&mut policy, 2, "splash", true);
    assert_eq!(
        top(&mut policy, 3, "main", false),
        vec![WindowCommand::HideLauncher, WindowCommand::Activate(3)]
    );
    let _ = top(&mut policy, 3, "main", true);
    let _ = top(&mut policy, 1, L, false);
    assert_eq!(policy.view().last_game, Some(3));
    let _ = policy.intent(WindowIntent::MenuOpened);
    let cmds = policy.intent(WindowIntent::ResumeGame);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
}

#[test]
fn f1_f2_error_menu_and_closing_always_keep_launcher_seen() {
    for screen in [
        FrontScreen::Launcher,
        FrontScreen::Menu,
        FrontScreen::Closing,
        FrontScreen::Error,
    ] {
        let mut policy = base_with_launcher();
        let _ = policy.update(FrontScreen::Opening, false, &[]);
        let _ = policy.update(FrontScreen::Playing, false, &[]);
        let _ = top(&mut policy, 2, "game", true);
        assert!(!policy.launcher_should_be_front());
        assert!(!policy.launcher_visible());
        let cmds = policy.update(screen, true, &[]);
        assert!(
            cmds.contains(&WindowCommand::ShowLauncher),
            "screen {screen:?} left the launcher hidden: {cmds:?}"
        );
        assert!(policy.launcher_should_be_front(), "screen {screen:?}");
        assert!(policy.launcher_visible(), "screen {screen:?}");
    }
}

#[test]
fn table_front_rule_over_all_screens_and_window_situations() {
    #[derive(Clone, Copy, Debug)]
    enum Situation {
        NoWindow,
        PreExisting,
        Eligible,
        Attention,
        SourceRequested,
        ChosenThenBack,
    }
    let situations = [
        Situation::NoWindow,
        Situation::PreExisting,
        Situation::Eligible,
        Situation::Attention,
        Situation::SourceRequested,
        Situation::ChosenThenBack,
    ];
    let screens = [
        FrontScreen::Launcher,
        FrontScreen::Opening,
        FrontScreen::Playing,
        FrontScreen::Menu,
        FrontScreen::Closing,
        FrontScreen::Error,
    ];
    for screen in screens {
        for situation in situations {
            let mut policy = base_with_launcher();
            let has_window = !matches!(situation, Situation::NoWindow);
            if has_window {
                let _ = top(&mut policy, 2, "steam", false);
            }
            let _ = policy.update(FrontScreen::Opening, false, &[]);
            let mut attention = false;
            match situation {
                Situation::NoWindow => {}
                Situation::PreExisting => {}
                Situation::Eligible => {
                    let _ = policy.update(FrontScreen::Playing, false, &[]);
                    let _ = top(&mut policy, 3, "game", true);
                    let _ = policy.update(screen, false, &[]);
                }
                Situation::Attention => {
                    attention = true;
                }
                Situation::SourceRequested => {
                    let _ = policy.intent(WindowIntent::ShowSource);
                }
                Situation::ChosenThenBack => {
                    let _ = policy.update(FrontScreen::Playing, false, &[]);
                    let _ = policy.intent(WindowIntent::ResumeGame);
                    let _ = policy.intent(WindowIntent::LauncherFront);
                }
            }
            if !matches!(situation, Situation::Eligible) {
                let _ = policy.update(screen, attention, &[]);
            }
            let exception_a = matches!(screen, FrontScreen::Playing)
                && matches!(situation, Situation::Eligible)
                && has_window;
            let exception_b = matches!(screen, FrontScreen::Opening | FrontScreen::Playing)
                && has_window
                && matches!(situation, Situation::Attention | Situation::SourceRequested);
            let expect_seen = !(exception_a || exception_b);
            assert_eq!(
                policy.launcher_should_be_front(),
                expect_seen,
                "screen={screen:?} situation={situation:?}"
            );
            assert_eq!(
                policy.launcher_visible(),
                expect_seen,
                "visible screen={screen:?} situation={situation:?}"
            );
        }
    }
}

#[test]
fn y1_source_visible_attention_lifecycle_and_focus_rules() {
    // Source window exists before the launch (prepared): focus goes to it as
    // soon as it maps even while the launcher stays seen; when attention hides
    // the launcher, the source stays focused.
    let mut policy = base_with_launcher();
    assert_eq!(
        top(&mut policy, 2, "steam", false),
        vec![WindowCommand::Activate(2)]
    );
    let cmds = policy.update(FrontScreen::Opening, true, &[]);
    assert_eq!(cmds, vec![WindowCommand::HideLauncher]);
    assert!(!policy.launcher_visible());

    // Cold: source window appears later while attention is pending; launcher
    // hides then, focus goes to the source, and closing it shows the launcher.
    let mut cold0 = base_with_launcher();
    assert!(cold0.update(FrontScreen::Opening, true, &[]).is_empty());
    assert_eq!(
        top(&mut cold0, 2, "steam", false),
        vec![WindowCommand::HideLauncher, WindowCommand::Activate(2)]
    );
    assert!(!cold0.launcher_visible());
    let cmds = closed(&mut cold0, 2);
    assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
    assert!(cold0.launcher_visible());

    // Cold with chord before the window: chord dismisses the source exception;
    // the window appears with focus on it and launcher stays seen, also when
    // the source closes and reopens.
    let mut cold = base_with_launcher();
    let _ = cold.update(FrontScreen::Opening, true, &[]);
    assert_eq!(cold.intent(WindowIntent::LauncherFront), vec![]);
    assert!(cold.launcher_should_be_front());
    assert!(cold.launcher_visible());
    assert_eq!(
        top(&mut cold, 2, "steam", false),
        vec![WindowCommand::Activate(2)]
    );
    let _ = closed(&mut cold, 2);
    assert_eq!(
        top(&mut cold, 3, "steam", false),
        vec![WindowCommand::Activate(3)]
    );
    // Launcher mapped/focused must give focus back at once.
    assert_eq!(top(&mut cold, 1, L, true), vec![WindowCommand::Activate(3)]);
    // Game's own window (newest) takes focus while opening.
    let cmds = top(&mut cold, 4, "steam_app_1", false);
    assert!(cmds.contains(&WindowCommand::Activate(4)), "{cmds:?}");
    // Game ends: launcher seen; focus stays on newest remaining window.
    let cmds = cold.update(FrontScreen::Error, false, &[WindowIntent::GameEnded]);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert!(cold.launcher_should_be_front());
    assert_eq!(top(&mut cold, 1, L, true), vec![WindowCommand::Activate(4)]);
}

#[test]
fn local_game_window_seen_while_opening_is_shown_and_focused_over_prepared_steam() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    // Prepared Steam window exists before the local launch and keeps the
    // seat focus while no game source is current.
    assert_eq!(
        top(&mut policy, 2, "steam", false),
        vec![WindowCommand::Activate(2)]
    );
    let _ = top(&mut policy, 2, "steam", true);
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    assert!(policy.launcher_should_be_front());
    // Once the local game exists Steam is foreign: the local game's window
    // appearing while opening keeps the seat focus behind the launcher and
    // Steam is never shown or focused.
    let cmds = top(&mut policy, 3, "local_game", false);
    assert_eq!(cmds, vec![WindowCommand::Activate(3)], "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    assert_eq!(
        top(&mut policy, 1, L, true),
        vec![WindowCommand::Activate(3)]
    );
    // Running: local window becomes eligible, is shown and keeps the focus;
    // Steam stays open but ineligible.
    let cmds = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    assert_eq!(cmds, vec![WindowCommand::HideLauncher], "{cmds:?}");
    assert!(!policy.launcher_visible());
    assert!(policy.is_eligible(3));
    assert!(!policy.is_eligible(2));
    // Steam asking for activation must not take the seat focus from the game.
    assert_eq!(
        top(&mut policy, 2, "steam", true),
        vec![WindowCommand::Activate(3)]
    );
    assert!(!policy.launcher_visible());
    // Closing the local game returns to the launcher seen over Steam and
    // gives Steam the seat focus back.
    let cmds = state_game_ended(&mut policy, source);
    assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
    assert!(cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
}

fn state_game_ended(policy: &mut WindowPolicy, source: Option<&str>) -> Vec<WindowCommand> {
    // The flow goes back to the games screen and emits GameEnded; model the
    // local game window closing before that.
    let cmds = closed(policy, 3);
    let mut all = cmds;
    all.extend(policy.update_with_source(
        FrontScreen::Launcher,
        false,
        source,
        &[WindowIntent::GameEnded],
    ));
    all
}

#[test]
fn local_game_ignores_a_steam_window_prepared_while_it_runs() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    let cmds = top(&mut policy, 3, "local_game", false);
    assert_eq!(
        cmds,
        vec![WindowCommand::HideLauncher, WindowCommand::Activate(3)],
        "{cmds:?}"
    );
    // Prepared Steam appears later while the local game is in front: it must
    // not become eligible, hide/show anything or take the focus.
    let cmds = top(&mut policy, 4, "steam", false);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert!(!policy.is_eligible(4));
    assert_eq!(
        top(&mut policy, 4, "steam", true),
        vec![WindowCommand::Activate(3)]
    );
    assert!(!policy.launcher_visible());
    // When the local game closes, the launcher returns and the prepared
    // Steam takes the seat focus back once the local game has ended (it can
    // then finish loading).
    let cmds = state_game_ended(&mut policy, source);
    assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
    assert!(cmds.contains(&WindowCommand::Activate(4)), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    // Opening a Steam game afterwards keeps the Steam source focused while
    // the launcher is seen, and a new game window appears after running.
    let _ = policy.update_with_source(FrontScreen::Opening, false, Some("steam"), &[]);
    let _ = policy.update_with_source(FrontScreen::Playing, false, Some("steam"), &[]);
    assert!(policy.launcher_should_be_front());
    let cmds = top(&mut policy, 5, "steam_app_100", false);
    assert_eq!(
        cmds,
        vec![WindowCommand::HideLauncher, WindowCommand::Activate(5)],
        "{cmds:?}"
    );
}

#[test]
fn foreign_steam_maps_during_opening_and_running_before_the_game_window() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    // Steam's own client window maps while the local game opens.
    let cmds = top(&mut policy, 2, "steam", false);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    assert!(!policy.is_eligible(2));
    assert_eq!(policy.window_reason(2), "foreign_source");
    assert_eq!(policy.front_window_id(), None);
    // Steam asks for activation, and the game becomes known to run while
    // Steam is already mapped.
    let cmds = top(&mut policy, 2, "steam", true);
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    let cmds = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    // The game's own window maps: it takes the front and the focus; Steam
    // stays ineligible.
    let cmds = top(&mut policy, 3, "steam_app_0", false);
    assert_eq!(
        cmds,
        vec![WindowCommand::HideLauncher, WindowCommand::Activate(3)],
        "{cmds:?}"
    );
    assert_eq!(policy.front_window_id(), Some(3));
    assert!(policy.is_eligible(3));
    assert!(!policy.is_eligible(2));
    assert_eq!(policy.window_reason(2), "foreign_source");
}

#[test]
fn foreign_steam_maps_after_running_before_the_game_window() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    assert!(policy.launcher_should_be_front());
    // Steam maps once the game is known to run, still before its window.
    let cmds = top(&mut policy, 2, "steam", false);
    assert!(cmds.is_empty(), "{cmds:?}");
    let cmds = top(&mut policy, 2, "steam", true);
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    assert!(!policy.is_eligible(2));
    // The game window still becomes eligible and takes the front.
    let cmds = top(&mut policy, 3, "steam_app_0", false);
    assert_eq!(
        cmds,
        vec![WindowCommand::HideLauncher, WindowCommand::Activate(3)],
        "{cmds:?}"
    );
    assert_eq!(policy.front_window_id(), Some(3));
    assert!(!policy.is_eligible(2));
}

#[test]
fn foreign_steam_newer_during_opening_never_covers_the_local_game_window() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    // The game's window maps first; it keeps the seat focus behind the
    // launcher while opening.
    let cmds = top(&mut policy, 3, "steam_app_0", false);
    assert_eq!(cmds, vec![WindowCommand::Activate(3)], "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    // Steam maps after the game's window, still during opening.
    let cmds = top(&mut policy, 2, "steam", false);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert!(!policy.is_eligible(2));
    assert!(policy.launcher_should_be_front());
    // Mapping the launcher gives the focus back to the game, not to Steam.
    assert_eq!(
        top(&mut policy, 1, L, true),
        vec![WindowCommand::Activate(3)]
    );
    // Steam asking to be activated does not take the focus from the game.
    let cmds = top(&mut policy, 2, "steam", true);
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert_eq!(cmds, vec![WindowCommand::Activate(3)], "{cmds:?}");
    // Running: the game window becomes eligible and takes the front; Steam
    // never does.
    let cmds = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert_eq!(policy.front_window_id(), Some(3));
    assert!(policy.is_eligible(3));
    assert!(!policy.is_eligible(2));
    assert_eq!(
        top(&mut policy, 1, L, true),
        vec![WindowCommand::Activate(3)]
    );
}

#[test]
fn only_foreign_steam_present_while_a_local_game_plays_keeps_launcher_seen_and_focused() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    let cmds = top(&mut policy, 2, "steam", true);
    assert!(!cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    assert_eq!(policy.front_window_id(), None);
    assert!(!policy.game_window_visible());
    assert_eq!(policy.window_reason(2), "foreign_source");
    // The launcher keeps the focus.
    assert_eq!(top(&mut policy, 1, L, true), vec![]);
    assert!(policy.view().launcher_in_front);
    assert!(!policy.view().any_game_window);
    assert!(!policy.is_eligible(2));
    // Other intents never show or focus it either.
    assert_eq!(policy.intent(WindowIntent::ShowSource), vec![]);
    assert_eq!(policy.intent(WindowIntent::ResumeGame), vec![]);
    assert!(policy.launcher_should_be_front());
    assert_eq!(policy.front_window_id(), None);
}

#[test]
fn launcher_restart_during_a_local_game_never_adopts_foreign_steam() {
    let mut policy = WindowPolicy::new();
    let _ = top(&mut policy, 3, "steam_app_0", true);
    let _ = top(&mut policy, 2, "steam", true);
    assert_eq!(policy.intent(WindowIntent::Start), vec![]);
    let cmds = policy.update_with_source(FrontScreen::Playing, false, Some("local"), &[]);
    assert!(cmds.contains(&WindowCommand::Activate(3)), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(policy.game_window_visible());
    assert!(policy.is_eligible(3));
    assert!(!policy.is_eligible(2));
    assert!(!policy.launcher_should_be_front());
    assert_eq!(policy.front_window_id(), Some(3));

    // Restart with only the foreign Steam window while a local game plays:
    // the launcher is shown and keeps the focus.
    let mut only_steam = WindowPolicy::new();
    let _ = top(&mut only_steam, 2, "steam", true);
    assert_eq!(only_steam.intent(WindowIntent::Start), vec![]);
    let cmds = only_steam.update_with_source(FrontScreen::Playing, false, Some("local"), &[]);
    assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(only_steam.launcher_should_be_front());
    assert_eq!(only_steam.front_window_id(), None);
    assert_eq!(top(&mut only_steam, 1, L, true), vec![]);
    assert!(only_steam.view().launcher_in_front);
    assert!(!only_steam.is_eligible(2));
}

#[test]
fn foreign_source_is_decided_when_choosing_even_when_the_app_id_arrives_late() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    // The window maps before its app_id is known.
    let _ = top(&mut policy, 2, "", false);
    // The app_id arrives as Steam's own client window: it is foreign from now
    // on, the launcher comes back and keeps the focus.
    let cmds = top(&mut policy, 2, "steam", false);
    assert_eq!(
        cmds,
        vec![WindowCommand::ShowLauncher, WindowCommand::Activate(1)],
        "{cmds:?}"
    );
    assert!(!policy.is_eligible(2));
    assert_eq!(policy.window_reason(2), "foreign_source");
    assert!(policy.launcher_should_be_front());
    // The game's own window arriving later is not blocked by the foreign one.
    let cmds = top(&mut policy, 3, "local_game", false);
    assert_eq!(
        cmds,
        vec![WindowCommand::HideLauncher, WindowCommand::Activate(3)],
        "{cmds:?}"
    );
    assert!(!policy.is_eligible(2));
    assert_eq!(policy.front_window_id(), Some(3));
}

#[test]
fn menu_and_resume_never_choose_a_foreign_steam_window() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    let _ = top(&mut policy, 3, "steam_app_0", true);
    let _ = top(&mut policy, 2, "steam", true);
    // Steam made itself newest; the game kept the focus.
    let cmds = policy.intent(WindowIntent::MenuOpened);
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    assert_eq!(
        top(&mut policy, 1, L, true),
        vec![WindowCommand::Activate(3)]
    );
    let cmds = policy.intent(WindowIntent::ResumeGame);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(!policy.launcher_should_be_front());
    assert!(policy.is_eligible(3));
    assert!(!policy.is_eligible(2));
    assert_eq!(policy.front_window_id(), Some(3));
}

#[test]
fn show_source_and_attention_with_only_a_foreign_window_keep_the_launcher() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    let _ = top(&mut policy, 2, "steam", true);
    let cmds = policy.intent(WindowIntent::ShowSource);
    assert!(!cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    assert_eq!(policy.front_window_id(), None);
    assert!(!policy.is_eligible(2));
    // Attention cannot show it either.
    let cmds = policy.update_with_source(FrontScreen::Opening, true, source, &[]);
    assert!(!cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    assert_eq!(policy.front_window_id(), None);
}

#[test]
fn after_the_local_game_ends_steam_regains_the_seat_focus() {
    for end_source in [None, Some("local")] {
        let mut policy = base_with_launcher();
        let source = Some("local");
        let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
        let _ = top(&mut policy, 2, "steam", false);
        let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
        let cmds = top(&mut policy, 3, "steam_app_0", false);
        assert_eq!(
            cmds,
            vec![WindowCommand::HideLauncher, WindowCommand::Activate(3)],
            "{cmds:?}"
        );
        // The game window closes: with only the foreign Steam window left the
        // launcher returns and keeps the focus.
        let cmds = closed(&mut policy, 3);
        assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
        assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
        assert!(policy.launcher_should_be_front());
        // The session reports the game ended: Steam gets the seat focus back.
        let cmds = policy.update_with_source(FrontScreen::Launcher, false, end_source, &[]);
        assert!(cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
        assert!(policy.launcher_should_be_front());
    }
}

#[test]
fn source_steam_keeps_its_own_client_window_eligible_for_focus_and_attention() {
    let mut policy = base_with_launcher();
    let source = Some("steam");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    // Steam's own client window (app_id exactly `steam`) keeps the seat focus
    // behind the launcher while it prepares.
    let cmds = top(&mut policy, 2, "steam", false);
    assert_eq!(cmds, vec![WindowCommand::Activate(2)], "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    // Attention shows Steam and gives it the front.
    let cmds = policy.update_with_source(FrontScreen::Opening, true, source, &[]);
    assert_eq!(cmds, vec![WindowCommand::HideLauncher], "{cmds:?}");
    assert!(!policy.launcher_visible());
    let cmds = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
    // Running: the game window becomes eligible; warning windows of the Steam
    // game are newer windows and take the front like today.
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    let cmds = top(&mut policy, 3, "steam_app_1", false);
    assert_eq!(
        cmds,
        vec![WindowCommand::HideLauncher, WindowCommand::Activate(3)],
        "{cmds:?}"
    );
    let cmds = top(&mut policy, 4, "steam_app_1_warning", false);
    assert_eq!(cmds, vec![WindowCommand::Activate(4)], "{cmds:?}");
    assert!(policy.is_eligible(3));
    assert!(policy.is_eligible(4));
    assert_eq!(policy.window_reason(2), "source_client");
}

#[test]
fn no_current_game_keeps_the_old_policy_for_a_steam_window() {
    let mut policy = base_with_launcher();
    let _ = policy.update(FrontScreen::Opening, false, &[]);
    let cmds = top(&mut policy, 2, "steam", false);
    assert_eq!(cmds, vec![WindowCommand::Activate(2)], "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    let cmds = policy.update(FrontScreen::Opening, true, &[]);
    assert_eq!(cmds, vec![WindowCommand::HideLauncher], "{cmds:?}");
    assert_eq!(policy.front_window_id(), Some(2));
    assert_eq!(policy.window_reason(2), "screen_opening");
}

#[test]
fn late_app_id_of_foreign_steam_mapped_before_the_game_window_never_blocks_it() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    // Steam maps with an empty app_id before the game's own window.
    let _ = top(&mut policy, 2, "", false);
    let cmds = top(&mut policy, 3, "steam_app_0", false);
    assert!(cmds.contains(&WindowCommand::Activate(3)), "{cmds:?}");
    assert!(policy.is_eligible(3));
    assert_eq!(policy.front_window_id(), Some(3));
    // The late app_id shows it was Steam's client window all along: the game
    // keeps the front and the focus.
    let cmds = top(&mut policy, 2, "steam", false);
    assert!(!cmds.contains(&WindowCommand::Activate(2)), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(policy.is_eligible(3));
    assert!(!policy.is_eligible(2));
    assert_eq!(policy.front_window_id(), Some(3));
}

#[test]
fn late_app_id_of_foreign_steam_before_the_game_window_leaves_it_eligible() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    let _ = top(&mut policy, 2, "", false);
    let _ = top(&mut policy, 2, "steam", false);
    assert!(!policy.is_eligible(2));
    assert!(policy.launcher_should_be_front());
    // The game's own window appearing later is eligible and takes the front.
    let cmds = top(&mut policy, 3, "steam_app_0", false);
    assert_eq!(
        cmds,
        vec![WindowCommand::HideLauncher, WindowCommand::Activate(3)],
        "{cmds:?}"
    );
    assert!(policy.is_eligible(3));
    assert_eq!(policy.front_window_id(), Some(3));
}

#[test]
fn local_game_launcher_window_gives_way_to_the_game_window() {
    let mut policy = base_with_launcher();
    let source = Some("local");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    // The local game's own launcher window appears first and takes the front.
    let cmds = top(&mut policy, 2, "local_launcher", false);
    assert_eq!(
        cmds,
        vec![WindowCommand::HideLauncher, WindowCommand::Activate(2)],
        "{cmds:?}"
    );
    // The game's own window appears later while playing: the newest wins.
    let cmds = top(&mut policy, 3, "steam_app_0", false);
    assert_eq!(cmds, vec![WindowCommand::Activate(3)], "{cmds:?}");
    assert!(policy.is_eligible(2));
    assert!(policy.is_eligible(3));
    assert_eq!(policy.front_window_id(), Some(3));
}

#[test]
fn same_source_client_window_is_never_taken_for_the_game_and_resume_prefers_the_game() {
    let mut policy = base_with_launcher();
    let source = Some("steam");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    // Steam's own client window maps while the game opens and keeps the seat
    // focus there, as before.
    let cmds = top(&mut policy, 26, "steam", false);
    assert!(cmds.contains(&WindowCommand::Activate(26)), "{cmds:?}");
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    let cmds = top(&mut policy, 27, "steam_app_332310", true);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(policy.is_eligible(27));
    assert!(!policy.is_eligible(26));
    assert_eq!(policy.window_reason(26), "source_client");
    // Steam activates itself later while playing: it never becomes the game.
    let cmds = top(&mut policy, 26, "steam", true);
    assert!(
        !cmds.contains(&WindowCommand::Activate(26)),
        "client window was focused over the game: {cmds:?}"
    );
    assert!(cmds.contains(&WindowCommand::Activate(27)), "{cmds:?}");
    assert!(!policy.is_eligible(26));
    assert_eq!(policy.front_window_id(), Some(27));

    // Menu opened over the game; the Wine game minimizes itself on losing
    // focus, then Steam activates.
    let cmds = policy.intent(WindowIntent::MenuOpened);
    assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
    let cmds = top_min(&mut policy, 27, "steam_app_332310", false, true);
    assert!(
        cmds.contains(&WindowCommand::Activate(27)),
        "a minimized game window was not activated/unminimized: {cmds:?}"
    );
    let cmds = top(&mut policy, 26, "steam", true);
    assert!(
        !cmds.contains(&WindowCommand::Activate(26)),
        "Steam took focus behind the menu: {cmds:?}"
    );
    assert!(cmds.contains(&WindowCommand::Activate(27)), "{cmds:?}");
    // Even when the policy still believes the minimized window is active, it
    // must ask to activate it again so the compositor unminimizes it.
    let cmds = top_min(&mut policy, 27, "steam_app_332310", true, true);
    assert!(
        cmds.contains(&WindowCommand::Activate(27)),
        "already-active minimized game was not activated: {cmds:?}"
    );
    // Resume selects and unminimizes the game, not Steam.
    let cmds = policy.intent(WindowIntent::ResumeGame);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(cmds.contains(&WindowCommand::Activate(27)), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(26)), "{cmds:?}");
    assert!(policy.is_eligible(27));
    assert!(!policy.is_eligible(26));
    assert_eq!(policy.front_window_id(), Some(27));
}

#[test]
fn resume_prefers_front_before_menu_then_newest_non_client_and_client_only_fallback() {
    let mut policy = base_with_launcher();
    let source = Some("steam");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = top(&mut policy, 26, "steam", true);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    let _ = top(&mut policy, 27, "steam_app_10", true);
    let _ = top(&mut policy, 29, "steam_app_10_second", true);
    assert_eq!(policy.front_window_id(), Some(29));

    // The front before the menu stays the resume target while it is open,
    // even if the client becomes newer/activated under the menu.
    let _ = policy.intent(WindowIntent::MenuOpened);
    let _ = top(&mut policy, 26, "steam", true);
    let cmds = policy.intent(WindowIntent::ResumeGame);
    assert!(cmds.contains(&WindowCommand::Activate(29)), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(26)), "{cmds:?}");

    // Front-before-menu closed: resume chooses the newest remaining non-client.
    let _ = policy.intent(WindowIntent::MenuOpened);
    let _ = top(&mut policy, 26, "steam", true);
    let _ = closed(&mut policy, 29);
    let cmds = policy.intent(WindowIntent::ResumeGame);
    assert!(cmds.contains(&WindowCommand::Activate(27)), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(26)), "{cmds:?}");
    assert!(policy.is_eligible(27));

    // Only the source client window remains: L89-L90 resume still shows it.
    let _ = policy.intent(WindowIntent::MenuOpened);
    let _ = closed(&mut policy, 27);
    let cmds = policy.intent(WindowIntent::ResumeGame);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(cmds.contains(&WindowCommand::Activate(26)), "{cmds:?}");
    assert_eq!(policy.front_window_id(), Some(26));
}

#[test]
fn launcher_restart_adopts_the_game_not_a_later_activated_client_window() {
    let mut policy = WindowPolicy::new();
    let _ = top(&mut policy, 27, "steam_app_332310", true);
    let _ = top(&mut policy, 26, "steam", true);
    let _ = policy.intent(WindowIntent::Start);
    let cmds = policy.update_with_source(FrontScreen::Playing, false, Some("steam"), &[]);
    assert!(policy.is_eligible(27));
    assert!(!policy.is_eligible(26));
    assert_eq!(policy.window_reason(26), "source_client");
    assert_eq!(policy.front_window_id(), Some(27));
    assert!(!policy.launcher_should_be_front());
    assert!(cmds.contains(&WindowCommand::Activate(27)), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(26)), "{cmds:?}");

    // Restart with only the source client window: adoption is not an
    // exception, so the launcher stays in front and waits.
    let mut only = WindowPolicy::new();
    let _ = top(&mut only, 26, "steam", true);
    let _ = only.intent(WindowIntent::Start);
    let cmds = only.update_with_source(FrontScreen::Playing, false, Some("steam"), &[]);
    assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
    assert!(!only.is_eligible(26));
    assert_eq!(only.front_window_id(), None);
    assert!(only.launcher_should_be_front());
}

#[test]
fn menu_focus_is_bounded_and_stays_seen_when_the_game_minimizes_repeatedly() {
    let mut policy = base_with_launcher();
    let source = Some("steam");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = top(&mut policy, 26, "steam", true);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    let _ = top(&mut policy, 27, "steam_app_332310", true);
    let _ = policy.intent(WindowIntent::MenuOpened);
    assert!(policy.launcher_should_be_front());
    assert!(policy.launcher_visible());
    let mut activations = 0u32;
    for i in 0..60 {
        let cmds = top_min(&mut policy, 27, "steam_app_332310", i % 2 == 0, true);
        assert!(!cmds.contains(&WindowCommand::Activate(26)), "{cmds:?}");
        activations += cmds
            .iter()
            .filter(|c| **c == WindowCommand::Activate(27))
            .count() as u32;
        let cmds = top(&mut policy, 26, "steam", true);
        assert!(!cmds.contains(&WindowCommand::Activate(26)), "{cmds:?}");
        activations += cmds
            .iter()
            .filter(|c| **c == WindowCommand::Activate(27))
            .count() as u32;
        let cmds = top(&mut policy, 1, LAUNCHER_APP_ID, true);
        assert!(!cmds.contains(&WindowCommand::Activate(26)), "{cmds:?}");
        activations += cmds
            .iter()
            .filter(|c| **c == WindowCommand::Activate(27))
            .count() as u32;
        assert!(policy.launcher_should_be_front(), "menu lost the pad/front");
        assert!(policy.launcher_visible());
    }
    assert!(
        (1..=3).contains(&activations),
        "menu focus commands were not bounded: {activations}"
    );
    // Explicit resume resets the bound and activates/unminimizes the game.
    let cmds = policy.intent(WindowIntent::ResumeGame);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert!(cmds.contains(&WindowCommand::Activate(27)), "{cmds:?}");
    assert!(!cmds.contains(&WindowCommand::Activate(26)), "{cmds:?}");
}

#[test]
fn attention_and_show_source_prefer_the_game_window_and_use_the_client_when_alone() {
    let mut policy = base_with_launcher();
    let source = Some("steam");
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = top(&mut policy, 26, "steam", true);
    let _ = top(&mut policy, 27, "steam_app_332310", true);
    let cmds = policy.update_with_source(FrontScreen::Opening, true, source, &[]);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert_eq!(policy.front_window_id(), Some(27));
    let cmds = policy.intent(WindowIntent::ShowSource);
    assert!(
        cmds.is_empty() || cmds.contains(&WindowCommand::Activate(27)),
        "{cmds:?}"
    );
    assert_eq!(policy.front_window_id(), Some(27));

    let mut only = base_with_launcher();
    let _ = only.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = top(&mut only, 26, "steam", true);
    let cmds = only.update_with_source(FrontScreen::Opening, true, source, &[]);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert_eq!(only.front_window_id(), Some(26));
    let _ = only.intent(WindowIntent::LauncherFront);
    let cmds = only.intent(WindowIntent::ShowSource);
    assert!(cmds.contains(&WindowCommand::HideLauncher), "{cmds:?}");
    assert_eq!(only.front_window_id(), Some(26));
}

#[test]
fn l120_replay_resume_returns_to_the_minimized_game() {
    let mut p = WindowPolicy::new();
    p.intent(WindowIntent::Start);
    let ev = |p: &mut WindowPolicy, id, app: &str, activated, minimized| {
        p.handle(WindowEvent::Toplevel {
            id,
            app_id: app.into(),
            activated,
            minimized,
        })
    };
    ev(&mut p, 25, LAUNCHER_APP_ID, true, false);
    p.update_with_source(FrontScreen::Opening, false, Some("steam"), &[]);
    ev(&mut p, 20, "steam", true, false);
    p.update_with_source(FrontScreen::Playing, false, Some("steam"), &[]);
    ev(&mut p, 21, "steam_app_332310", true, false);
    p.update_with_source(
        FrontScreen::Menu,
        false,
        Some("steam"),
        &[WindowIntent::MenuOpened],
    );
    for _ in 0..5 {
        ev(&mut p, 20, "steam", true, false);
        ev(&mut p, 21, "steam_app_332310", false, true);
    }
    ev(&mut p, 20, "steam", true, false);
    let c = p.update_with_source(
        FrontScreen::Playing,
        false,
        Some("steam"),
        &[WindowIntent::ResumeGame],
    );
    assert!(c.contains(&WindowCommand::Activate(21)), "{c:?}");
    assert!(!c.contains(&WindowCommand::Activate(20)), "{c:?}");
}

#[test]
fn window_mapped_after_menu_wins_resume_then_closed_falls_back() {
    let source = Some("steam");
    let mut policy = base_with_launcher();
    let _ = policy.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = top(&mut policy, 26, "steam", true);
    let _ = policy.update_with_source(FrontScreen::Playing, false, source, &[]);
    let _ = top(&mut policy, 27, "steam_app_332310", true);
    let _ = policy.update_with_source(
        FrontScreen::Menu,
        false,
        source,
        &[WindowIntent::MenuOpened],
    );
    // The game's main window maps while the menu is open: it does not take
    // the front under the menu, but it wins on resume (newest such).
    let _ = top(&mut policy, 29, "steam_app_332310_main", true);
    let c = policy.update_with_source(
        FrontScreen::Playing,
        false,
        source,
        &[WindowIntent::ResumeGame],
    );
    assert!(c.contains(&WindowCommand::Activate(29)), "{c:?}");
    assert!(!c.contains(&WindowCommand::Activate(27)), "{c:?}");

    // If the window mapped under the menu closed before resume, the window
    // that was front before the menu wins.
    let mut closed_new = base_with_launcher();
    let _ = closed_new.update_with_source(FrontScreen::Opening, false, source, &[]);
    let _ = top(&mut closed_new, 26, "steam", true);
    let _ = closed_new.update_with_source(FrontScreen::Playing, false, source, &[]);
    let _ = top(&mut closed_new, 27, "steam_app_332310", true);
    let _ = closed_new.update_with_source(
        FrontScreen::Menu,
        false,
        source,
        &[WindowIntent::MenuOpened],
    );
    let _ = top(&mut closed_new, 29, "steam_app_332310_main", true);
    let _ = closed(&mut closed_new, 29);
    let c = closed_new.update_with_source(
        FrontScreen::Playing,
        false,
        source,
        &[WindowIntent::ResumeGame],
    );
    assert!(c.contains(&WindowCommand::Activate(27)), "{c:?}");
    assert!(!c.contains(&WindowCommand::Activate(26)), "{c:?}");
}

#[test]
fn new_opening_clears_a_prompt_dismissed_in_the_previous_opening() {
    let mut policy = base_with_launcher();
    let _ = policy.update(FrontScreen::Opening, true, &[]);
    let _ = top(&mut policy, 2, "steam", false);
    // The player dismisses the pending prompt with the chord.
    let cmds = policy.intent(WindowIntent::LauncherFront);
    assert!(cmds.contains(&WindowCommand::ShowLauncher), "{cmds:?}");
    assert!(policy.launcher_should_be_front());
    // A retry starts a new opening while attention is still pending: the
    // dismissal belongs to the old opening and must not hide this prompt.
    let _ = policy.update(FrontScreen::Error, true, &[]);
    let cmds = policy.update(FrontScreen::Opening, true, &[]);
    assert_eq!(
        cmds,
        vec![WindowCommand::HideLauncher],
        "stale dismissal hid the new opening's prompt"
    );
}

#[test]
fn dismissal_is_cleared_after_cancel_and_reopen() {
    let mut policy = base_with_launcher();
    let _ = policy.update(FrontScreen::Opening, true, &[]);
    let _ = top(&mut policy, 2, "steam", false);
    let _ = policy.intent(WindowIntent::LauncherFront);
    assert!(policy.launcher_should_be_front());
    let _ = policy.update(FrontScreen::Closing, true, &[]);
    assert!(policy.launcher_should_be_front());
    let _ = policy.update(FrontScreen::Launcher, true, &[]);
    assert!(policy.launcher_should_be_front());
    let cmds = policy.update(FrontScreen::Opening, true, &[]);
    assert_eq!(cmds, vec![WindowCommand::HideLauncher]);
}

#[test]
fn dismissal_is_kept_within_one_opening() {
    let mut policy = base_with_launcher();
    let _ = policy.update(FrontScreen::Opening, true, &[]);
    let _ = top(&mut policy, 2, "steam", false);
    let _ = policy.intent(WindowIntent::LauncherFront);
    assert!(policy.launcher_should_be_front());
    let _ = policy.update(FrontScreen::Opening, true, &[]);
    assert!(policy.launcher_should_be_front());
}
