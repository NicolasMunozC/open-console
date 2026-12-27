use oc_launcher::windows::*;

const L: &str = LAUNCHER_APP_ID;

fn top(policy: &mut WindowPolicy, id: u64, app_id: &str, activated: bool) -> Vec<WindowCommand> {
    policy.handle(WindowEvent::Toplevel {
        id,
        app_id: app_id.into(),
        activated,
        minimized: false,
    })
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
fn t11_natural_closing_keeps_launcher_over_the_closing_source_window() {
    let mut policy = base_with_launcher();
    let _ = policy.update_with_source(FrontScreen::Opening, false, Some("steam"), &[]);
    let _ = policy.update_with_source(FrontScreen::Playing, false, Some("steam"), &[]);
    let hide = top(&mut policy, 2, "steam_app_1", true);
    assert!(hide.contains(&WindowCommand::HideLauncher));
    assert!(!policy.launcher_should_be_front());

    // Natural running -> closing: the launcher is seen again at once.
    let cmds = policy.update_with_source(FrontScreen::Closing, false, Some("steam"), &[]);
    assert!(
        cmds.contains(&WindowCommand::ShowLauncher),
        "natural closing did not show the launcher: {cmds:?}"
    );
    assert!(!cmds.contains(&WindowCommand::HideLauncher));
    assert!(policy.launcher_should_be_front());

    // A closing source window that maps or asks for focus during closing never
    // takes the front from the launcher.
    for (id, app) in [(3, "steam"), (4, "steamwebhelper"), (5, "steam_app_1")] {
        let cmds = top(&mut policy, id, app, true);
        assert!(
            !cmds.contains(&WindowCommand::HideLauncher),
            "closing source window {app} hid the launcher: {cmds:?}"
        );
        assert!(policy.launcher_should_be_front(), "{app} took the front");
    }

    // The ended event returns to the games screen with the launcher still seen.
    let cmds = policy.update_with_source(
        FrontScreen::Launcher,
        false,
        None,
        &[WindowIntent::GameEnded],
    );
    assert!(!cmds.contains(&WindowCommand::HideLauncher));
    assert!(policy.launcher_should_be_front());
}
