use oc_launcher::flow::{ApiRequest, Effect, Flow, FlowEvent};
use oc_launcher::state::*;
use oc_launcher::windows::WindowIntent;
use oc_launcher::wire::*;

fn profile(id: &str, name: &str, state: WireProfileState) -> WireProfile {
    WireProfile {
        id: id.into(),
        name: name.into(),
        state,
        console_name: if state == WireProfileState::InUse {
            Some("TV comedor".into())
        } else {
            None
        },
        message: None,
    }
}

fn snap_idle() -> SlotSnapshot {
    SlotSnapshot {
        ready: true,
        console_name: "Sala".into(),
        profiles: vec![
            profile("a", "Perfil A", WireProfileState::Free),
            profile("b", "Perfil B", WireProfileState::InUse),
            profile("c", "Perfil C", WireProfileState::Conflict),
        ],
        session: WireSession {
            state: "idle".into(),
            profile: None,
            game: None,
        },
    }
}

fn snap_active(id: &str) -> SlotSnapshot {
    let mut s = snap_idle();
    s.session.state = "active".into();
    s.session.profile = Some(id.into());
    s
}

fn wgame(source: &str, id: &str) -> WireGameState {
    WireGameState {
        source: source.into(),
        id: id.into(),
        name: Some(format!("Game {id}")),
        state: WireGamePhase::Running,
        stage: None,
        progress: None,
        attention: false,
    }
}

fn snap_game(source: &str, id: &str, state: WireGamePhase) -> SlotSnapshot {
    let mut s = snap_active("a");
    let mut g = wgame(source, id);
    g.state = state;
    s.session.game = Some(g);
    s
}

fn snap_game_stage(
    source: &str,
    id: &str,
    state: WireGamePhase,
    stage: Option<GameStage>,
    progress: Option<u8>,
) -> SlotSnapshot {
    let mut s = snap_game(source, id, state);
    if let Some(g) = s.session.game.as_mut() {
        g.stage = stage;
        g.progress = progress;
    }
    s
}

fn games() -> Vec<WireGame> {
    (1..=8)
        .map(|n| WireGame {
            source: "steam".into(),
            id: format!("{n}"),
            name: format!("Game {n}"),
            fully_installed: n % 2 == 0,
        })
        .collect()
}

fn key(n: u32) -> String {
    make_game_key("steam", &n.to_string())
}

fn api_ok() -> Result<(), ApiFailure> {
    Ok(())
}

fn feed(flow: &mut Flow, event: FlowEvent) -> Vec<Effect> {
    flow.handle(event)
}

fn find_api(effects: &[Effect], pred: impl Fn(&ApiRequest) -> bool) -> Option<u64> {
    effects.iter().find_map(|e| match e {
        Effect::Api { token, request } if pred(request) => Some(*token),
        _ => None,
    })
}

fn find_fetch_games(effects: &[Effect]) -> Option<u64> {
    effects.iter().find_map(|e| match e {
        Effect::FetchGames { token } => Some(*token),
        _ => None,
    })
}

fn window_effects(effects: &[Effect]) -> Vec<WindowIntent> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Window(intent) => Some(*intent),
            _ => None,
        })
        .collect()
}

fn start_on_profiles() -> Flow {
    let mut flow = Flow::new("es");
    feed(&mut flow, FlowEvent::Connection(ConnectionState::Ok));
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: true,
        },
    );
    assert_eq!(flow.state().screen, Screen::Profiles, "effects={eff:?}");
    flow
}

fn start_on_games() -> Flow {
    let mut flow = start_on_profiles();
    let pick = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    let token = find_api(
        &pick,
        |r| matches!(r, ApiRequest::PickProfile { profile } if profile == "a"),
    )
    .unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_ok(),
        },
    );
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: false,
        },
    );
    let fetch = find_fetch_games(&eff).expect("fetch games");
    let eff = feed(
        &mut flow,
        FlowEvent::GamesLoaded {
            token: fetch,
            result: Ok(games()),
        },
    );
    assert_eq!(flow.state().screen, Screen::Games, "effects={eff:?}");
    flow
}

#[test]
fn t11_opening_follows_last_stage_and_progress_and_old_ocd_has_none() {
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "steam",
                "1",
                WireGamePhase::Opening,
                Some(GameStage::PreparingGraphics),
                Some(45),
            ),
            fresh: false,
        },
    );
    let s = flow.state();
    assert_eq!(s.screen, Screen::OpeningGame);
    let game = s.game.unwrap();
    assert_eq!(game.stage, Some(GameStage::PreparingGraphics));
    assert_eq!(game.progress, Some(45));
    assert_eq!(game.client.as_deref(), Some("Steam"));

    // Stages may repeat or go backwards; the state follows the last snapshot.
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "steam",
                "1",
                WireGamePhase::Opening,
                Some(GameStage::Installing),
                None,
            ),
            fresh: false,
        },
    );
    assert_eq!(
        flow.state().game.unwrap().stage,
        Some(GameStage::Installing)
    );
    assert_eq!(flow.state().game.unwrap().progress, None);
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "steam",
                "1",
                WireGamePhase::Opening,
                Some(GameStage::StartingClient),
                Some(0),
            ),
            fresh: false,
        },
    );
    let game = flow.state().game.unwrap();
    assert_eq!(game.stage, Some(GameStage::StartingClient));
    assert_eq!(game.progress, Some(0));

    // A source without a client table row gets no client label.
    let mut local = start_on_games();
    let eff = feed(
        &mut local,
        FlowEvent::Action(Action::Launch { key: key(1) }),
    );
    let token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut local,
        FlowEvent::ApiResult {
            token,
            result: api_ok(),
        },
    );
    feed(
        &mut local,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "local",
                "1",
                WireGamePhase::Opening,
                Some(GameStage::Launching),
                None,
            ),
            fresh: false,
        },
    );
    assert!(local.state().game.unwrap().client.is_none());
}

#[test]
fn t11_natural_running_to_closing_shows_closing_and_returns_to_games_safely() {
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(2) }));
    let token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage("steam", "2", WireGamePhase::Running, None, None),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::Playing);

    // The game ends by itself: ocd reports closing with the client stage.
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "steam",
                "2",
                WireGamePhase::Closing,
                Some(GameStage::ClosingClient),
                None,
            ),
            fresh: false,
        },
    );
    let state = flow.state();
    assert_eq!(state.screen, Screen::ClosingGame);
    let game = state.game.as_ref().expect("closing game status");
    let GameStatus { key: game_key, .. } = game;
    assert_eq!(game_key, &key(2));
    assert_eq!(game.state, GamePhase::Closing);
    assert_eq!(game.stage, Some(GameStage::ClosingClient));
    assert!(state.error.is_none());
    let game_value = serde_json::to_value(game).unwrap();
    assert!(game_value.get("waiting").is_none());
    assert!(game_value.get("source_window").is_none());
    assert!(!eff.iter().any(|e| matches!(e, Effect::Window(_))));

    // Nothing unsafe can slip in while closing.
    let before = flow.state();
    for action in [
        Action::Launch { key: key(1) },
        Action::PickProfile { id: "b".into() },
        Action::CancelOpening,
        Action::LeaveProfile,
        Action::CloseGame,
    ] {
        let eff = feed(&mut flow, FlowEvent::Action(action));
        assert!(eff.is_empty(), "action slipped in while closing: {eff:?}");
        assert_eq!(flow.state(), before);
    }

    // Only the ended event brings the games screen back (same games list).
    let eff = feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "2".into(),
            reason: GameEndReason::Exited,
        },
    );
    assert!(window_effects(&eff).contains(&WindowIntent::GameEnded));
    let state = flow.state();
    assert_eq!(state.screen, Screen::Games);
    assert!(state.game.is_none());
    assert!(state.error.is_none());
    assert_eq!(state.games.len(), 8);
    let games_value = serde_json::to_value(&state.games).unwrap();
    assert!(games_value
        .as_array()
        .unwrap()
        .iter()
        .any(|g| g["key"] == key(2)));
}

#[test]
fn t11_closing_stage_order_and_player_close_and_old_ocd() {
    // Player close from the menu passes through closing_game then closing_client.
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let launch_token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: launch_token,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage("steam", "1", WireGamePhase::Running, None, None),
            fresh: false,
        },
    );
    feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    let eff = feed(&mut flow, FlowEvent::Action(Action::CloseGame));
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "steam",
                "1",
                WireGamePhase::Closing,
                Some(GameStage::ClosingGame),
                None,
            ),
            fresh: false,
        },
    );
    assert_eq!(
        flow.state().game.unwrap().stage,
        Some(GameStage::ClosingGame)
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "steam",
                "1",
                WireGamePhase::Closing,
                Some(GameStage::ClosingClient),
                None,
            ),
            fresh: false,
        },
    );
    assert_eq!(
        flow.state().game.unwrap().stage,
        Some(GameStage::ClosingClient)
    );
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Closed,
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);

    // Cancelling an opening goes closing (game then client) before games too.
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let launch_token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: launch_token,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "steam",
                "1",
                WireGamePhase::Opening,
                Some(GameStage::StartingClient),
                Some(10),
            ),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::OpeningGame);
    let eff = feed(&mut flow, FlowEvent::Action(Action::CancelOpening));
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    for stage in [GameStage::ClosingGame, GameStage::ClosingClient] {
        feed(
            &mut flow,
            FlowEvent::Snapshot {
                snapshot: snap_game_stage("steam", "1", WireGamePhase::Closing, Some(stage), None),
                fresh: false,
            },
        );
        assert_eq!(flow.state().screen, Screen::ClosingGame);
        assert_eq!(flow.state().game.unwrap().stage, Some(stage));
    }
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Closed,
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);

    // Old ocd without stages still closes naturally back to games.
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let launch_token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: launch_token,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game("steam", "1", WireGamePhase::Closing),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    assert!(flow.state().game.unwrap().stage.is_none());
    feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Exited,
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
}

#[test]
fn t11_change_profile_from_menu_completes_after_closing_stages() {
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let launch_token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: launch_token,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage("steam", "1", WireGamePhase::Running, None, None),
            fresh: false,
        },
    );
    feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    let eff = feed(&mut flow, FlowEvent::Action(Action::LeaveProfile));
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    for stage in [GameStage::ClosingGame, GameStage::ClosingClient] {
        feed(
            &mut flow,
            FlowEvent::Snapshot {
                snapshot: snap_game_stage("steam", "1", WireGamePhase::Closing, Some(stage), None),
                fresh: false,
            },
        );
        assert_eq!(flow.state().screen, Screen::ClosingGame);
    }
    let eff = feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Closed,
        },
    );
    let leave_token =
        find_api(&eff, |r| matches!(r, ApiRequest::LeaveProfile)).expect("release after closing");
    assert_eq!(flow.state().screen, Screen::ClosingProfile);
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::ClosingProfile);
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: leave_token,
            result: api_ok(),
        },
    );
    assert_eq!(flow.state().screen, Screen::Profiles);
}

#[test]
fn t11_failed_opening_that_closes_the_client_first_still_shows_the_failure() {
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let t = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: t,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "steam",
                "1",
                WireGamePhase::Opening,
                Some(GameStage::Launching),
                None,
            ),
            fresh: false,
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "steam",
                "1",
                WireGamePhase::Closing,
                Some(GameStage::ClosingClient),
                None,
            ),
            fresh: false,
        },
    );
    feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Failed,
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::Error);
    assert_eq!(
        flow.state().error.as_ref().map(|e| e.code),
        Some(ErrorCode::GameFailed)
    );
}

#[test]
fn t11_failed_opening_shows_error_in_every_shutdown_order_and_reconnect() {
    for variant in 0..4 {
        let mut flow = start_on_games();
        let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
        let launch_token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
        feed(
            &mut flow,
            FlowEvent::ApiResult {
                token: launch_token,
                result: api_ok(),
            },
        );
        feed(
            &mut flow,
            FlowEvent::Snapshot {
                snapshot: snap_game_stage(
                    "steam",
                    "1",
                    WireGamePhase::Opening,
                    Some(GameStage::Launching),
                    None,
                ),
                fresh: false,
            },
        );
        feed(
            &mut flow,
            FlowEvent::Snapshot {
                snapshot: snap_game_stage(
                    "steam",
                    "1",
                    WireGamePhase::Closing,
                    Some(GameStage::ClosingClient),
                    None,
                ),
                fresh: false,
            },
        );
        assert_eq!(flow.state().screen, Screen::ClosingGame);
        match variant {
            0 => {
                // Ended event, then the snapshot without the game.
                feed(
                    &mut flow,
                    FlowEvent::GameEnded {
                        source: "steam".into(),
                        id: "1".into(),
                        reason: GameEndReason::Failed,
                    },
                );
                assert_eq!(flow.state().screen, Screen::Error, "variant {variant}");
                feed(
                    &mut flow,
                    FlowEvent::Snapshot {
                        snapshot: snap_active("a"),
                        fresh: false,
                    },
                );
            }
            1 => {
                // Snapshot without the game first, then the ended event.
                feed(
                    &mut flow,
                    FlowEvent::Snapshot {
                        snapshot: snap_active("a"),
                        fresh: false,
                    },
                );
                assert_eq!(flow.state().screen, Screen::Games, "variant {variant}");
                feed(
                    &mut flow,
                    FlowEvent::GameEnded {
                        source: "steam".into(),
                        id: "1".into(),
                        reason: GameEndReason::Failed,
                    },
                );
            }
            2 | 3 => {
                // A reconnect between closing and the ended event, with the
                // fresh snapshot still closing (2) or already without the game (3).
                feed(
                    &mut flow,
                    FlowEvent::Connection(ConnectionState::Reconnecting),
                );
                feed(&mut flow, FlowEvent::Connection(ConnectionState::Ok));
                let eff = if variant == 2 {
                    feed(
                        &mut flow,
                        FlowEvent::Snapshot {
                            snapshot: snap_game_stage(
                                "steam",
                                "1",
                                WireGamePhase::Closing,
                                Some(GameStage::ClosingClient),
                                None,
                            ),
                            fresh: true,
                        },
                    )
                } else {
                    feed(
                        &mut flow,
                        FlowEvent::Snapshot {
                            snapshot: snap_active("a"),
                            fresh: true,
                        },
                    )
                };
                if let Some(fetch) = find_fetch_games(&eff) {
                    feed(
                        &mut flow,
                        FlowEvent::GamesLoaded {
                            token: fetch,
                            result: Ok(games()),
                        },
                    );
                }
                if variant == 2 {
                    assert_eq!(flow.state().screen, Screen::ClosingGame);
                } else {
                    assert_eq!(flow.state().screen, Screen::Games);
                }
                feed(
                    &mut flow,
                    FlowEvent::GameEnded {
                        source: "steam".into(),
                        id: "1".into(),
                        reason: GameEndReason::Failed,
                    },
                );
                if variant == 2 {
                    feed(
                        &mut flow,
                        FlowEvent::Snapshot {
                            snapshot: snap_active("a"),
                            fresh: false,
                        },
                    );
                }
            }
            _ => unreachable!(),
        }
        let state = flow.state();
        assert_eq!(state.screen, Screen::Error, "variant {variant}");
        assert_eq!(
            state.error.as_ref().map(|e| e.code),
            Some(ErrorCode::GameFailed),
            "variant {variant}"
        );
        assert!(state.error.as_ref().unwrap().retry, "variant {variant}");
        let eff = feed(&mut flow, FlowEvent::Action(Action::Retry));
        assert_eq!(
            flow.state().screen,
            Screen::OpeningGame,
            "variant {variant}"
        );
        assert!(
            find_api(
                &eff,
                |r| matches!(r, ApiRequest::LaunchGame { id, .. } if id == "1")
            )
            .is_some(),
            "retry did not launch again for variant {variant}"
        );
    }
}

#[test]
fn t11_player_requested_close_cancel_and_profile_change_never_error_on_failed_reason() {
    // Player close from the menu.
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let launch_token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: launch_token,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage("steam", "1", WireGamePhase::Running, None, None),
            fresh: false,
        },
    );
    feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    let eff = feed(&mut flow, FlowEvent::Action(Action::CloseGame));
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "steam",
                "1",
                WireGamePhase::Closing,
                Some(GameStage::ClosingClient),
                None,
            ),
            fresh: false,
        },
    );
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Failed,
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
    assert!(flow.state().error.is_none());

    // Player cancel of an opening.
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let launch_token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: launch_token,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage(
                "steam",
                "1",
                WireGamePhase::Opening,
                Some(GameStage::Launching),
                None,
            ),
            fresh: false,
        },
    );
    let eff = feed(&mut flow, FlowEvent::Action(Action::CancelOpening));
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Failed,
        },
    );
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    assert!(flow.state().error.is_none());
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
    assert!(flow.state().error.is_none());

    // Player profile change closes the game first and still releases after a
    // slow failed close, never showing an error.
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let launch_token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: launch_token,
            result: api_ok(),
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game_stage("steam", "1", WireGamePhase::Running, None, None),
            fresh: false,
        },
    );
    feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    let eff = feed(&mut flow, FlowEvent::Action(Action::LeaveProfile));
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Failed,
        },
    );
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    assert!(flow.state().error.is_none());
    let eff = feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    let leave_token =
        find_api(&eff, |r| matches!(r, ApiRequest::LeaveProfile)).expect("release after close");
    assert_eq!(flow.state().screen, Screen::ClosingProfile);
    assert!(flow.state().error.is_none());
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: false,
        },
    );
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: leave_token,
            result: api_ok(),
        },
    );
    assert_eq!(flow.state().screen, Screen::Profiles);
    assert!(flow.state().error.is_none());
}
