use oc_launcher::flow::{ApiRequest, Effect, Flow, FlowEvent};
use oc_launcher::state::*;
use oc_launcher::windows::WindowIntent;
use oc_launcher::wire::*;
use std::collections::{HashMap, HashSet};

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

fn api_err(status: u16, code: &str) -> Result<(), ApiFailure> {
    let body = format!("{{\"error\":{{\"code\":\"{code}\",\"message\":\"x\"}}}}");
    Err(ApiFailure::http(status, body.as_bytes()))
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

fn details_effects(effects: &[Effect]) -> Vec<(u64, String, String, u8)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::FetchDetails {
                token,
                source,
                id,
                priority,
            } => Some((*token, source.clone(), id.clone(), *priority)),
            _ => None,
        })
        .collect()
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
fn initial_state_is_loading_v1() {
    let flow = Flow::new("es");
    let state = flow.state();
    assert_eq!(state.version, 1);
    assert_eq!(state.screen, Screen::Loading);
    assert_eq!(state.connection, ConnectionState::Reconnecting);
    assert_eq!(state.locale, "es");
    assert!(state.profiles.is_empty());
    assert!(state.profile.is_none());
    assert!(state.games.is_empty());
    assert!(state.game.is_none());
    assert!(state.error.is_none());
    assert!(!state.pad.connected);
}

#[test]
fn snapshot_maps_profiles_and_status() {
    let flow = start_on_profiles();
    let s = flow.state();
    assert_eq!(s.console.name, "Sala");
    assert_eq!(s.connection, ConnectionState::Ok);
    assert_eq!(s.profiles.len(), 3);
    assert_eq!(s.profiles[0].status, ProfileStatus::Free);
    assert_eq!(s.profiles[1].status, ProfileStatus::InUse);
    assert_eq!(s.profiles[1].where_.as_deref(), Some("TV comedor"));
    assert_eq!(s.profiles[2].status, ProfileStatus::Unavailable);
    assert!(s.profiles.iter().all(|p| p.image.is_none()));
}

#[test]
fn pick_success_loads_games_and_details_lazily_in_neighbourhood_order() {
    let mut flow = start_on_profiles();
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    assert_eq!(flow.state().screen, Screen::OpeningProfile);
    let token = find_api(
        &eff,
        |r| matches!(r, ApiRequest::PickProfile { profile } if profile == "a"),
    )
    .unwrap();
    let eff = feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_ok(),
        },
    );
    assert!(eff.is_empty());
    assert_eq!(flow.state().screen, Screen::OpeningProfile);
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
    assert_eq!(flow.state().profile.as_ref().unwrap().id, "a");
    assert_eq!(flow.state().profile.as_ref().unwrap().name, "Perfil A");
    let fetch = find_fetch_games(&eff).expect("fetch games");
    let eff = feed(
        &mut flow,
        FlowEvent::GamesLoaded {
            token: fetch,
            result: Ok(games()),
        },
    );
    let s = flow.state();
    assert_eq!(s.games.len(), 8);
    assert_eq!(s.games[0].key, key(1));
    assert_eq!(s.games[0].source, "steam");
    assert!(!s.games[0].installed);
    assert!(s.games[1].installed);
    let details = details_effects(&eff);
    assert_eq!(details.len(), 8);
    for (idx, (_, src, id, prio)) in details.iter().enumerate() {
        assert_eq!(src, "steam");
        assert_eq!(id, &(idx + 1).to_string());
        assert_eq!(*prio, if idx < 5 { 0 } else { 1 });
    }
    // details update the game and never change the screen
    let (token, _, _, _) = details[0];
    let eff = feed(
        &mut flow,
        FlowEvent::DetailsLoaded {
            token,
            source: "steam".into(),
            id: "1".into(),
            result: Ok(WireGameDetail {
                description: Some("Descripcion".into()),
                genres: Some(vec!["Accion".into()]),
                developer: Some("Dev".into()),
                images: WireImages {
                    cover: true,
                    wide: true,
                    logo: false,
                },
            }),
        },
    );
    assert!(eff.is_empty());
    let s = flow.state();
    assert_eq!(s.screen, Screen::Games);
    assert_eq!(s.games[0].description.as_deref(), Some("Descripcion"));
    assert_eq!(
        s.games[0].genres.as_ref().unwrap(),
        &vec!["Accion".to_string()]
    );
    assert_eq!(s.games[0].developer.as_deref(), Some("Dev"));
    let cover = s.games[0].images.cover.clone().unwrap();
    let wide = s.games[0].images.wide.clone().unwrap();
    assert!(parse_image_url(&cover).is_some());
    assert!(parse_image_url(&wide).is_some());
    assert!(s.games[0].images.logo.is_none());
}

#[test]
fn details_failure_never_blocks_or_changes_screen() {
    let mut flow = start_on_games();
    let s = flow.state();
    assert_eq!(s.games.len(), 8);
    // find token from a fresh details effect? Capture by triggering game_details_changed
    let eff = feed(
        &mut flow,
        FlowEvent::GameDetailsChanged {
            source: "steam".into(),
            id: "2".into(),
        },
    );
    let details = details_effects(&eff);
    assert_eq!(details.len(), 1);
    let token = details[0].0;
    let eff = feed(
        &mut flow,
        FlowEvent::DetailsLoaded {
            token,
            source: "steam".into(),
            id: "2".into(),
            result: Err(ApiFailure::http(500, b"bad")),
        },
    );
    assert!(eff.is_empty());
    let s = flow.state();
    assert_eq!(s.screen, Screen::Games);
    assert!(s.error.is_none());
    assert!(s.games[1].description.is_none());
}

#[test]
fn pick_taken_meanwhile_and_dismiss_returns_to_profiles() {
    let mut flow = start_on_profiles();
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    let token = find_api(&eff, |r| matches!(r, ApiRequest::PickProfile { .. })).unwrap();
    let eff = feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_err(409, "profile_in_use"),
        },
    );
    assert!(eff.is_empty());
    let s = flow.state();
    assert_eq!(s.screen, Screen::Error);
    assert_eq!(s.error.as_ref().unwrap().code, ErrorCode::ProfileInUse);
    assert!(s.error.as_ref().unwrap().retry);
    // retry re-attempts the pick
    let eff = feed(&mut flow, FlowEvent::Action(Action::Retry));
    assert_eq!(flow.state().screen, Screen::OpeningProfile);
    assert!(find_api(
        &eff,
        |r| matches!(r, ApiRequest::PickProfile { profile } if profile == "a")
    )
    .is_some());
    let token = find_api(&eff, |r| matches!(r, ApiRequest::PickProfile { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_err(409, "profile_in_use"),
        },
    );
    // dismiss goes back to profiles; snapshot has the profile in use
    let eff = feed(&mut flow, FlowEvent::Action(Action::DismissError));
    assert!(eff.is_empty());
    let s = flow.state();
    assert_eq!(s.screen, Screen::Profiles);
    assert!(s.error.is_none());
    assert!(s.profile.is_none());
    assert!(s.game.is_none());
}

#[test]
fn profile_released_or_taken_from_outside_reconciles() {
    // active -> released by admin while on games
    let mut flow = start_on_games();
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: false,
        },
    );
    assert!(eff.is_empty());
    let s = flow.state();
    assert_eq!(s.screen, Screen::Profiles);
    assert!(s.profile.is_none());
    assert!(s.games.is_empty());

    // playing -> profile released outside: launcher returns front
    let mut flow = start_on_games();
    let launch = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    assert_eq!(flow.state().screen, Screen::OpeningGame);
    let token = find_api(&launch, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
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
            snapshot: snap_game("steam", "1", WireGamePhase::Opening),
            fresh: false,
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::Playing);
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::Profiles);
    assert!(window_effects(&eff).contains(&WindowIntent::GameEnded));

    // active profile switched by admin while on games reloads games list
    let mut flow = start_on_games();
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("b"),
            fresh: false,
        },
    );
    let s = flow.state();
    assert_eq!(s.screen, Screen::Games);
    assert_eq!(s.profile.as_ref().unwrap().id, "b");
    assert!(s.games.is_empty());
    assert!(find_fetch_games(&eff).is_some());
}

#[test]
fn leave_profile_without_game() {
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::LeaveProfile));
    assert_eq!(flow.state().screen, Screen::ClosingProfile);
    let token = find_api(&eff, |r| matches!(r, ApiRequest::LeaveProfile)).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_ok(),
        },
    );
    assert_eq!(flow.state().screen, Screen::ClosingProfile);
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: false,
        },
    );
    assert!(eff.is_empty());
    let s = flow.state();
    assert_eq!(s.screen, Screen::Profiles);
    assert!(s.profile.is_none());
}

#[test]
fn launch_game_enters_opening_then_playing() {
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let s = flow.state();
    assert_eq!(s.screen, Screen::OpeningGame);
    assert_eq!(s.game.as_ref().unwrap().state, GamePhase::Opening);
    assert_eq!(s.game.as_ref().unwrap().key, key(1));
    let token = find_api(
        &eff,
        |r| matches!(r, ApiRequest::LaunchGame { source, id } if source == "steam" && id == "1"),
    )
    .unwrap();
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
            snapshot: snap_game("steam", "1", WireGamePhase::Opening),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::OpeningGame);
    assert_eq!(
        flow.state().game.as_ref().unwrap().state,
        GamePhase::Opening
    );
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    assert!(eff.is_empty());
    let s = flow.state();
    assert_eq!(s.screen, Screen::Playing);
    assert_eq!(s.game.as_ref().unwrap().state, GamePhase::Running);
    assert_eq!(s.game.as_ref().unwrap().name, "Game 1");
}

#[test]
fn launch_refused_by_game_running_and_by_other_failures() {
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_err(409, "game_running"),
        },
    );
    let s = flow.state();
    assert_eq!(s.screen, Screen::Error);
    assert_eq!(s.error.as_ref().unwrap().code, ErrorCode::GameRunning);
    assert!(!s.error.as_ref().unwrap().retry);
    feed(&mut flow, FlowEvent::Action(Action::DismissError));

    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(2) }));
    let token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_err(500, "launch_failed_thing"),
        },
    );
    let s = flow.state();
    assert_eq!(s.error.as_ref().unwrap().code, ErrorCode::LaunchFailed);
    assert!(s.error.as_ref().unwrap().retry);
    let eff = feed(&mut flow, FlowEvent::Action(Action::Retry));
    assert_eq!(flow.state().screen, Screen::OpeningGame);
    assert!(find_api(
        &eff,
        |r| matches!(r, ApiRequest::LaunchGame { id, .. } if id == "2")
    )
    .is_some());
}

#[test]
fn launched_game_failed_shows_error_and_retry_launches_again() {
    for snapshot_first in [false, true] {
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
                snapshot: snap_game("steam", "1", WireGamePhase::Opening),
                fresh: false,
            },
        );
        if snapshot_first {
            let eff = feed(
                &mut flow,
                FlowEvent::Snapshot {
                    snapshot: snap_active("a"),
                    fresh: false,
                },
            );
            assert_eq!(flow.state().screen, Screen::Games, "eff={eff:?}");
            let eff = feed(
                &mut flow,
                FlowEvent::GameEnded {
                    source: "steam".into(),
                    id: "1".into(),
                    reason: GameEndReason::Failed,
                },
            );
            assert_eq!(flow.state().screen, Screen::Error);
            assert!(window_effects(&eff).contains(&WindowIntent::GameEnded));
        } else {
            let eff = feed(
                &mut flow,
                FlowEvent::GameEnded {
                    source: "steam".into(),
                    id: "1".into(),
                    reason: GameEndReason::Failed,
                },
            );
            assert_eq!(flow.state().screen, Screen::Error);
            assert!(window_effects(&eff).contains(&WindowIntent::GameEnded));
        }
        let s = flow.state();
        assert_eq!(s.error.as_ref().unwrap().code, ErrorCode::GameFailed);
        assert!(s.error.as_ref().unwrap().retry);
        assert!(s.game.is_none());
        let eff = feed(&mut flow, FlowEvent::Action(Action::Retry));
        assert_eq!(flow.state().screen, Screen::OpeningGame);
        assert!(find_api(
            &eff,
            |r| matches!(r, ApiRequest::LaunchGame { id, .. } if id == "1")
        )
        .is_some());
    }
}

#[test]
fn game_ended_while_playing_returns_to_games_and_brings_launcher_front() {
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
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::Playing);
    let eff = feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Exited,
        },
    );
    let s = flow.state();
    assert_eq!(s.screen, Screen::Games);
    assert!(s.game.is_none());
    assert_eq!(window_effects(&eff), vec![WindowIntent::GameEnded]);
    // duplicate ended ignored
    let eff = feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Exited,
        },
    );
    assert!(eff.is_empty());
    assert_eq!(flow.state().screen, Screen::Games);
}

#[test]
fn menu_toggles_over_running_game_and_resume_returns_focus() {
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
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    let eff = feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    assert_eq!(flow.state().screen, Screen::Menu);
    assert_eq!(
        flow.state().game.as_ref().unwrap().state,
        GamePhase::Running
    );
    assert_eq!(window_effects(&eff), vec![WindowIntent::MenuOpened]);
    feed(&mut flow, FlowEvent::Input(InputEvent::Accept));
    assert_eq!(flow.state().screen, Screen::Menu);
    let eff = feed(&mut flow, FlowEvent::Action(Action::ResumeGame));
    assert_eq!(flow.state().screen, Screen::Playing);
    assert_eq!(window_effects(&eff), vec![WindowIntent::ResumeGame]);
    let eff = feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    assert_eq!(flow.state().screen, Screen::Menu);
    assert_eq!(window_effects(&eff), vec![WindowIntent::MenuOpened]);
    let eff = feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    assert_eq!(flow.state().screen, Screen::Playing);
    assert_eq!(window_effects(&eff), vec![WindowIntent::ResumeGame]);
}

#[test]
fn game_ended_while_menu_open_closes_menu() {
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
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    assert_eq!(flow.state().screen, Screen::Menu);
    let eff = feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Closed,
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
    assert!(flow.state().game.is_none());
    assert_eq!(window_effects(&eff), vec![WindowIntent::GameEnded]);
}

#[test]
fn close_game_from_menu_waits_for_game_gone() {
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
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    let eff = feed(&mut flow, FlowEvent::Action(Action::CloseGame));
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    assert_eq!(
        flow.state().game.as_ref().unwrap().state,
        GamePhase::Closing
    );
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    // still closing until snapshot/ended says gone
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
    assert!(flow.state().game.is_none());
    assert_eq!(window_effects(&eff), vec![WindowIntent::GameEnded]);
    // late duplicate close result ignored
    let eff = feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    assert!(eff.is_empty());
    assert_eq!(flow.state().screen, Screen::Games);
}

#[test]
fn close_game_failure_shows_error_and_retry_retries_close() {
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
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    let eff = feed(&mut flow, FlowEvent::Action(Action::CloseGame));
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_err(500, "boom"),
        },
    );
    let s = flow.state();
    assert_eq!(s.screen, Screen::Error);
    assert_eq!(s.error.as_ref().unwrap().code, ErrorCode::CloseFailed);
    assert!(s.error.as_ref().unwrap().retry);
    let eff = feed(&mut flow, FlowEvent::Action(Action::Retry));
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).is_some());
}

#[test]
fn change_profile_from_menu_closes_game_then_releases_then_profiles() {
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
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    let eff = feed(&mut flow, FlowEvent::Action(Action::LeaveProfile));
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).is_some());
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::LeaveProfile)).is_none());
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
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
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::ClosingProfile);
    assert!(window_effects(&eff).contains(&WindowIntent::GameEnded));
    let leave_token =
        find_api(&eff, |r| matches!(r, ApiRequest::LeaveProfile)).expect("leave after close");
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: leave_token,
            result: api_ok(),
        },
    );
    assert_eq!(flow.state().screen, Screen::ClosingProfile);
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: false,
        },
    );
    assert!(eff.is_empty());
    let s = flow.state();
    assert_eq!(s.screen, Screen::Profiles);
    assert!(s.profile.is_none());
}

#[test]
fn cancel_racing_with_game_starting() {
    // launch still in flight when cancel arrives: close is sent only after launch answers
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let launch_token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    let eff = feed(&mut flow, FlowEvent::Action(Action::CancelOpening));
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).is_none());
    let eff = feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: launch_token,
            result: api_ok(),
        },
    );
    let close_token =
        find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).expect("close after launch");
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    // game got to running before close is applied: still closing
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    assert!(eff.is_empty());
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    let eff = feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Closed,
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
    assert!(flow.state().error.is_none());
    assert!(window_effects(&eff).contains(&WindowIntent::GameEnded));

    // cancel before launch answers, launch fails: back to games without error
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let launch_token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(&mut flow, FlowEvent::Action(Action::CancelOpening));
    let eff = feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: launch_token,
            result: api_err(500, "launch failed"),
        },
    );
    assert!(eff.is_empty());
    assert_eq!(flow.state().screen, Screen::Games);
    assert!(flow.state().error.is_none());

    // cancel after launch accepted and game opening: close is sent at once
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
            snapshot: snap_game("steam", "1", WireGamePhase::Opening),
            fresh: false,
        },
    );
    let eff = feed(&mut flow, FlowEvent::Action(Action::CancelOpening));
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).is_some());
}

#[test]
fn restart_at_any_point_derives_from_fresh_snapshot() {
    // idle -> profiles
    let mut flow = Flow::new("es");
    feed(&mut flow, FlowEvent::Connection(ConnectionState::Ok));
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: true,
        },
    );
    assert_eq!(flow.state().screen, Screen::Profiles);

    // active profile -> games and fetch
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: true,
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
    assert!(find_fetch_games(&eff).is_some());

    // game opening / running / closing -> right screen, menu never restored
    for (phase, screen, state) in [
        (
            WireGamePhase::Opening,
            Screen::OpeningGame,
            GamePhase::Opening,
        ),
        (WireGamePhase::Running, Screen::Playing, GamePhase::Running),
        (
            WireGamePhase::Closing,
            Screen::ClosingGame,
            GamePhase::Closing,
        ),
    ] {
        let mut flow = Flow::new("es");
        feed(&mut flow, FlowEvent::Connection(ConnectionState::Ok));
        feed(
            &mut flow,
            FlowEvent::Snapshot {
                snapshot: snap_game("steam", "9", phase),
                fresh: true,
            },
        );
        let s = flow.state();
        assert_eq!(s.screen, screen);
        assert_eq!(s.game.as_ref().unwrap().state, state);
        assert_eq!(s.game.as_ref().unwrap().key, make_game_key("steam", "9"));
        assert_eq!(s.game.as_ref().unwrap().name, "Game 9");
        assert!(s.profile.is_some());
    }

    // fresh snapshot clears error and menu
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_err(500, "x"),
        },
    );
    assert_eq!(flow.state().screen, Screen::Error);
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: true,
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
    assert!(flow.state().error.is_none());
}

#[test]
fn ocd_gone_and_back_rebuilds_and_never_stays_stuck_waiting() {
    let mut flow = start_on_profiles();
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    let token = find_api(&eff, |r| matches!(r, ApiRequest::PickProfile { .. })).unwrap();
    assert_eq!(flow.state().screen, Screen::OpeningProfile);
    let eff = feed(
        &mut flow,
        FlowEvent::Connection(ConnectionState::Reconnecting),
    );
    assert!(eff.is_empty());
    let s = flow.state();
    assert_eq!(s.connection, ConnectionState::Reconnecting);
    assert_eq!(s.screen, Screen::Loading);
    // late api result from before reconnect is ignored
    let eff = feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_ok(),
        },
    );
    assert!(eff.is_empty());
    assert_eq!(flow.state().screen, Screen::Loading);
    // reconnect snapshot with a game running recovers playing
    feed(&mut flow, FlowEvent::Connection(ConnectionState::Ok));
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game("steam", "3", WireGamePhase::Running),
            fresh: true,
        },
    );
    let s = flow.state();
    assert_eq!(s.connection, ConnectionState::Ok);
    assert_eq!(s.screen, Screen::Playing);
    assert_eq!(s.game.as_ref().unwrap().key, key(3));

    // non-waiting screen stays with reconnecting and rejects actions
    let mut flow = start_on_games();
    feed(
        &mut flow,
        FlowEvent::Connection(ConnectionState::Reconnecting),
    );
    assert_eq!(flow.state().screen, Screen::Games);
    assert_eq!(flow.state().connection, ConnectionState::Reconnecting);
    let eff = feed(&mut flow, FlowEvent::Action(Action::LeaveProfile));
    assert!(eff.is_empty());
    let s = flow.state();
    assert_eq!(s.screen, Screen::Error);
    assert_eq!(s.error.as_ref().unwrap().code, ErrorCode::ConnectionLost);
    assert!(s.error.as_ref().unwrap().retry);
    feed(&mut flow, FlowEvent::Connection(ConnectionState::Ok));
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: true,
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
    assert!(flow.state().error.is_none());
}

#[test]
fn stale_and_duplicate_results_and_events_are_ignored() {
    let mut flow = start_on_profiles();
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    let token = find_api(&eff, |r| matches!(r, ApiRequest::PickProfile { .. })).unwrap();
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
    let games_token = find_fetch_games(&eff).unwrap();
    // duplicate API result after transition does nothing
    let eff = feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_ok(),
        },
    );
    assert!(eff.is_empty());
    // stale games result token ignored
    let eff = feed(
        &mut flow,
        FlowEvent::GamesLoaded {
            token: games_token + 1000,
            result: Ok(games()),
        },
    );
    assert!(eff.is_empty());
    assert!(flow.state().games.is_empty());
    // good games result applied; duplicate ignored (no duplicate details)
    let eff = feed(
        &mut flow,
        FlowEvent::GamesLoaded {
            token: games_token,
            result: Ok(games()),
        },
    );
    assert_eq!(flow.state().games.len(), 8);
    assert!(!details_effects(&eff).is_empty());
    let eff = feed(
        &mut flow,
        FlowEvent::GamesLoaded {
            token: games_token,
            result: Ok(games()),
        },
    );
    assert!(eff.is_empty());
    // stale details token ignored
    let eff = feed(
        &mut flow,
        FlowEvent::DetailsLoaded {
            token: 999_999,
            source: "steam".into(),
            id: "1".into(),
            result: Ok(WireGameDetail {
                description: Some("wrong".into()),
                ..Default::default()
            }),
        },
    );
    assert!(eff.is_empty());
    assert!(flow.state().games[0].description.is_none());
}

#[test]
fn games_unavailable_shows_error_and_retry_fetches_again() {
    let mut flow = start_on_profiles();
    feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: false,
        },
    );
    let fetch = find_fetch_games(&eff).unwrap();
    let eff = feed(
        &mut flow,
        FlowEvent::GamesLoaded {
            token: fetch,
            result: Err(ApiFailure::http(
                503,
                b"{\"error\":{\"code\":\"library_unavailable\"}}",
            )),
        },
    );
    assert!(eff.is_empty());
    let s = flow.state();
    assert_eq!(s.screen, Screen::Error);
    assert_eq!(s.error.as_ref().unwrap().code, ErrorCode::GamesUnavailable);
    assert!(s.error.as_ref().unwrap().retry);
    let eff = feed(&mut flow, FlowEvent::Action(Action::Retry));
    assert!(find_fetch_games(&eff).is_some());
    assert_eq!(flow.state().screen, Screen::Games);
    assert!(flow.state().error.is_none());
}

#[test]
fn actions_that_do_not_fit_are_ignored() {
    let mut flow = start_on_profiles();
    let before = flow.state();
    for action in [
        Action::LeaveProfile,
        Action::Launch { key: key(1) },
        Action::CancelOpening,
        Action::ResumeGame,
        Action::CloseGame,
        Action::Retry,
        Action::DismissError,
    ] {
        let eff = feed(&mut flow, FlowEvent::Action(action));
        assert!(eff.is_empty());
        assert_eq!(flow.state(), before);
    }
    // unknown profile id ignored
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "zzz".into() }),
    );
    assert!(eff.is_empty());
    assert_eq!(flow.state(), before);

    let mut flow = start_on_games();
    let before = flow.state();
    for action in [
        Action::PickProfile { id: "b".into() },
        Action::CancelOpening,
        Action::ResumeGame,
        Action::CloseGame,
        Action::Retry,
        Action::DismissError,
    ] {
        let eff = feed(&mut flow, FlowEvent::Action(action));
        assert!(eff.is_empty());
        assert_eq!(flow.state(), before);
    }
    // unknown launch key ignored
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::Launch { key: "nope".into() }),
    );
    assert!(eff.is_empty());
    assert_eq!(flow.state(), before);
}

#[test]
fn snapshot_text_is_sanitized_and_bounded_in_state() {
    let mut flow = Flow::new("es");
    let mut snap = snap_idle();
    snap.console_name = format!("bad\u{0}name{}", "x".repeat(500));
    snap.profiles[0].name = "y".repeat(1000);
    feed(&mut flow, FlowEvent::Connection(ConnectionState::Ok));
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap,
            fresh: true,
        },
    );
    let s = flow.state();
    assert!(s.console.name.len() <= MAX_CONSOLE_BYTES);
    assert!(!s.console.name.contains('\u{0}'));
    assert!(s.profiles[0].name.len() <= MAX_NAME_BYTES);
}

#[test]
fn daemon_not_ready_failure_maps_to_not_ready_with_retry() {
    let mut flow = start_on_profiles();
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    let token = find_api(&eff, |r| matches!(r, ApiRequest::PickProfile { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: Err(ApiFailure::http(
                503,
                br#"{"error":{"code":"daemon_not_ready","message":"rebuilding"}}"#,
            )),
        },
    );
    let s = flow.state();
    assert_eq!(s.screen, Screen::Error);
    assert_eq!(s.error.as_ref().unwrap().code, ErrorCode::NotReady);
    assert!(s.error.as_ref().unwrap().retry);
}

// Randomized sequence test with invariants.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<T: Clone>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize].clone()
    }
}

fn check_invariants(
    state: &LauncherState,
    latest: &SlotSnapshot,
    pending: &HashMap<u64, ApiRequest>,
    accepted: &HashMap<u64, ApiRequest>,
    last_was_fresh: bool,
) {
    assert_eq!(state.version, 1);
    assert!(!state.console.name.contains('\u{0}'));
    match state.screen {
        Screen::Profiles => {
            assert!(state.profile.is_none(), "profiles screen has profile");
            assert!(state.game.is_none(), "profiles screen has game");
            assert!(state.error.is_none());
        }
        Screen::OpeningProfile => {
            assert!(state.game.is_none(), "opening_profile has game");
            assert!(state.error.is_none());
            assert!(
                latest.session.profile.is_none(),
                "stuck opening_profile although snapshot has active profile"
            );
            let pick_in_flight = pending
                .values()
                .chain(accepted.values())
                .any(|r| matches!(r, ApiRequest::PickProfile { .. }));
            if latest.session.profile.is_none() {
                assert!(pick_in_flight, "opening_profile without a pick request");
            }
        }
        Screen::Games => {
            assert!(state.profile.is_some(), "games screen without profile");
            assert!(state.game.is_none(), "games screen has game");
            assert!(state.error.is_none());
            assert!(latest.session.game.is_none(), "games screen while snapshot has game: state={state:?} latest={latest:?} pending={pending:?} accepted={accepted:?}");
        }
        Screen::OpeningGame => {
            assert!(state.profile.is_some());
            assert_eq!(state.game.as_ref().unwrap().state, GamePhase::Opening);
            assert!(state.error.is_none());
            if latest.session.game.is_none() {
                let launch_present = pending
                    .values()
                    .chain(accepted.values())
                    .any(|r| matches!(r, ApiRequest::LaunchGame { .. }));
                assert!(
                    launch_present,
                    "stuck opening_game without snapshot game or launch request"
                );
            }
        }
        Screen::Playing | Screen::Menu => {
            assert!(state.profile.is_some());
            assert_eq!(state.game.as_ref().unwrap().state, GamePhase::Running);
            assert!(state.error.is_none());
            assert_eq!(
                latest.session.game.as_ref().map(|g| g.state),
                Some(WireGamePhase::Running),
                "playing/menu with snapshot not running"
            );
        }
        Screen::ClosingGame => {
            assert!(state.profile.is_some());
            assert_eq!(state.game.as_ref().unwrap().state, GamePhase::Closing);
            assert!(state.error.is_none());
            if latest.session.game.is_none() {
                let launch_present = pending
                    .values()
                    .chain(accepted.values())
                    .any(|r| matches!(r, ApiRequest::LaunchGame { .. }));
                let close_present = pending
                    .values()
                    .chain(accepted.values())
                    .any(|r| matches!(r, ApiRequest::CloseGame));
                assert!(
                    launch_present || close_present,
                    "stuck closing_game without game or close/launch request"
                );
            }
        }
        Screen::ClosingProfile => {
            assert!(state.game.is_none());
            assert!(state.error.is_none());
            if latest.session.profile.is_none() {
                let release_in_flight = pending
                    .values()
                    .any(|r| matches!(r, ApiRequest::LeaveProfile));
                assert!(
                    release_in_flight,
                    "stuck closing_profile although snapshot is idle and no release is in flight"
                );
            }
            let _ = accepted;
        }
        Screen::Error => {
            assert!(state.error.is_some(), "error screen without error");
        }
        Screen::Loading => {}
    }
    if last_was_fresh {
        assert!(state.error.is_none(), "fresh snapshot must clear error");
        if let Some(g) = &latest.session.game {
            let expected = match g.state {
                WireGamePhase::Opening => Screen::OpeningGame,
                WireGamePhase::Running => Screen::Playing,
                WireGamePhase::Closing => Screen::ClosingGame,
            };
            assert_eq!(state.screen, expected, "fresh snapshot screen mismatch");
        } else if latest.session.profile.is_some() {
            assert_eq!(
                state.screen,
                Screen::Games,
                "fresh active snapshot screen mismatch"
            );
        } else {
            assert_eq!(
                state.screen,
                Screen::Profiles,
                "fresh idle snapshot screen mismatch"
            );
        }
    }
    if let Some(err) = &state.error {
        assert_eq!(state.screen, Screen::Error);
        assert!(ErrorCode::ALL.contains(&err.code));
    }
}

#[test]
fn randomized_sequences_keep_invariants() {
    for seed in 1..=40u64 {
        let mut rng = Rng(0x9e3779b97f4a7c15 ^ seed);
        let mut flow = Flow::new("es");
        let mut pending: HashMap<u64, ApiRequest> = HashMap::new();
        let mut accepted: HashMap<u64, ApiRequest> = HashMap::new();
        let mut pending_games: Option<u64> = None;
        let mut pending_details: HashSet<u64> = HashSet::new();
        let mut latest_snapshot = SlotSnapshot {
            ready: true,
            console_name: "Sala".into(),
            profiles: vec![
                profile("a", "A", WireProfileState::Free),
                profile("b", "B", WireProfileState::Free),
            ],
            session: WireSession {
                state: "idle".into(),
                profile: None,
                game: None,
            },
        };

        for _ in 0..200 {
            let roll = rng.below(100);
            let mut fresh = false;
            let mut answered_api: Option<u64> = None;
            let mut answered_games: Option<u64> = None;
            let mut answered_details: Option<u64> = None;
            let mut answer_ok = false;

            let effects: Vec<Effect> = match roll {
                0..=16 => {
                    let mut s = latest_snapshot.clone();
                    let pstate = rng.below(4);
                    s.session.profile = match pstate {
                        0 => None,
                        1 => Some("a".into()),
                        2 => Some("b".into()),
                        _ => s.session.profile.clone(),
                    };
                    if s.session.profile.is_some() {
                        s.session.state = "active".into();
                    } else {
                        s.session.state = "idle".into();
                    }
                    let gstate = rng.below(6);
                    s.session.game = match gstate {
                        0 | 1 => None,
                        2 => Some(WireGameState {
                            source: "steam".into(),
                            id: "1".into(),
                            name: Some("G1".into()),
                            state: WireGamePhase::Opening,
                            stage: None,
                            progress: None,
                            attention: false,
                        }),
                        3 | 4 => Some(WireGameState {
                            source: "steam".into(),
                            id: "1".into(),
                            name: Some("G1".into()),
                            state: WireGamePhase::Running,
                            stage: None,
                            progress: None,
                            attention: false,
                        }),
                        _ => Some(WireGameState {
                            source: "steam".into(),
                            id: "2".into(),
                            name: Some("G2".into()),
                            state: WireGamePhase::Closing,
                            stage: None,
                            progress: None,
                            attention: false,
                        }),
                    };
                    if s.session.game.is_some() && s.session.profile.is_none() {
                        s.session.profile = Some("a".into());
                        s.session.state = "active".into();
                    }
                    for p in &mut s.profiles {
                        p.state = if rng.below(2) == 0 {
                            WireProfileState::Free
                        } else {
                            WireProfileState::InUse
                        };
                    }
                    latest_snapshot = s.clone();
                    fresh = rng.below(5) == 0;
                    feed(&mut flow, FlowEvent::Snapshot { snapshot: s, fresh })
                }
                17..=21 => {
                    let c = if rng.below(2) == 0 {
                        ConnectionState::Ok
                    } else {
                        ConnectionState::Reconnecting
                    };
                    let eff = feed(&mut flow, FlowEvent::Connection(c));
                    // a reconnect drop clears pending operations on the flow side
                    if c == ConnectionState::Reconnecting {
                        pending.clear();
                        accepted.clear();
                    }
                    eff
                }
                22..=33 => {
                    let action = match rng.below(8) {
                        0 => Action::PickProfile {
                            id: rng.pick(&["a".to_string(), "b".to_string(), "x".to_string()]),
                        },
                        1 => Action::LeaveProfile,
                        2 => Action::Launch {
                            key: rng.pick(&[key(1), key(2), "bad".to_string()]),
                        },
                        3 => Action::CancelOpening,
                        4 => Action::ResumeGame,
                        5 => Action::CloseGame,
                        6 => Action::Retry,
                        _ => Action::DismissError,
                    };
                    feed(&mut flow, FlowEvent::Action(action))
                }
                34..=38 => feed(&mut flow, FlowEvent::Input(InputEvent::Menu)),
                39..=52 => {
                    let token = if pending.is_empty() || rng.below(5) == 0 {
                        rng.below(10_000) + 100_000
                    } else {
                        let mut keys: Vec<u64> = pending.keys().copied().collect();
                        keys.sort();
                        keys[rng.below(keys.len() as u64) as usize]
                    };
                    let result = if rng.below(7) == 0 {
                        api_err(409, "profile_in_use")
                    } else if rng.below(9) == 0 {
                        api_err(500, "boom")
                    } else {
                        answer_ok = true;
                        api_ok()
                    };
                    answered_api = Some(token);
                    feed(&mut flow, FlowEvent::ApiResult { token, result })
                }
                53..=58 => {
                    let token = match pending_games {
                        Some(t) if rng.below(4) != 0 => t,
                        _ => rng.below(10_000) + 50_000,
                    };
                    let result = if rng.below(8) == 0 {
                        Err(ApiFailure::http(503, b"x"))
                    } else {
                        Ok(games())
                    };
                    answered_games = Some(token);
                    feed(&mut flow, FlowEvent::GamesLoaded { token, result })
                }
                59..=66 => {
                    let token = if pending_details.is_empty() {
                        rng.below(10_000) + 80_000
                    } else {
                        let mut v: Vec<u64> = pending_details.iter().copied().collect();
                        v.sort();
                        v[rng.below(v.len() as u64) as usize]
                    };
                    let source = "steam".to_string();
                    let id = if rng.below(2) == 0 { "1" } else { "2" }.to_string();
                    let result = if rng.below(6) == 0 {
                        Err(ApiFailure::timeout())
                    } else {
                        Ok(WireGameDetail {
                            description: Some("d".into()),
                            genres: None,
                            developer: None,
                            images: WireImages::default(),
                        })
                    };
                    answered_details = Some(token);
                    feed(
                        &mut flow,
                        FlowEvent::DetailsLoaded {
                            token,
                            source,
                            id,
                            result,
                        },
                    )
                }
                67..=72 => {
                    let id = rng.pick(&["1".to_string(), "2".to_string()]);
                    if latest_snapshot
                        .session
                        .game
                        .as_ref()
                        .map(|g| g.source == "steam" && g.id == id)
                        .unwrap_or(false)
                    {
                        latest_snapshot.session.game = None;
                    }
                    feed(
                        &mut flow,
                        FlowEvent::GameEnded {
                            source: "steam".into(),
                            id,
                            reason: rng.pick(&[
                                GameEndReason::Exited,
                                GameEndReason::Closed,
                                GameEndReason::Failed,
                            ]),
                        },
                    )
                }
                73..=76 => feed(&mut flow, FlowEvent::PadConnected(rng.below(2) == 0)),
                77..=79 => feed(
                    &mut flow,
                    FlowEvent::GameDetailsChanged {
                        source: "steam".into(),
                        id: "1".into(),
                    },
                ),
                _ => feed(&mut flow, FlowEvent::Action(Action::DismissError)),
            };

            if let Some(t) = answered_api {
                if let Some(req) = pending.remove(&t) {
                    if answer_ok {
                        accepted.insert(t, req);
                    }
                }
            }
            if let Some(t) = answered_games {
                if pending_games == Some(t) {
                    pending_games = None;
                }
            }
            if let Some(t) = answered_details {
                pending_details.remove(&t);
            }
            for e in &effects {
                match e {
                    Effect::Api { token, request } => {
                        pending.insert(*token, request.clone());
                    }
                    Effect::FetchGames { token } => pending_games = Some(*token),
                    Effect::FetchDetails { token, .. } => {
                        pending_details.insert(*token);
                    }
                    Effect::Window(_) => {}
                }
            }
            let last_was_fresh = fresh;
            let state = flow.state();
            // fresh snapshot clears pending ops from before (flow invalidates them)
            if fresh {
                pending.clear();
                accepted.clear();
            }
            check_invariants(
                &state,
                &latest_snapshot,
                &pending,
                &accepted,
                last_was_fresh,
            );
        }
    }
}

#[test]
fn t6f_show_source_and_chord_on_opening_game() {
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
            snapshot: snap_game("steam", "1", WireGamePhase::Opening),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::OpeningGame);
    // show_source is parsed from the page payload and only fits opening_game.
    let action: Action = serde_json::from_str(r#"{"action":"show_source"}"#)
        .expect("show_source action must deserialize");
    let eff = feed(&mut flow, FlowEvent::Action(action.clone()));
    let labels: Vec<String> = window_effects(&eff)
        .into_iter()
        .map(|intent| format!("{intent:?}"))
        .collect();
    assert_eq!(labels, vec!["ShowSource".to_string()]);
    // The pad menu chord while the opening screen is hidden brings the
    // launcher back to the front.
    let eff = feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    let labels: Vec<String> = window_effects(&eff)
        .into_iter()
        .map(|intent| format!("{intent:?}"))
        .collect();
    assert_eq!(labels, vec!["LauncherFront".to_string()]);
    // The action is ignored on other screens.
    feed(&mut flow, FlowEvent::Action(Action::CancelOpening));
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: false,
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: false,
        },
    );
    let before = serde_json::to_value(flow.state()).unwrap();
    let eff = feed(&mut flow, FlowEvent::Action(action));
    assert!(eff.is_empty(), "show_source outside opening_game: {eff:?}");
    assert_eq!(
        serde_json::to_value(flow.state()).unwrap()["screen"],
        before["screen"]
    );
}

#[test]
fn t6f_f2_menu_chord_brings_launcher_back_on_every_screen() {
    let mut flow = Flow::new("es");
    flow.handle(FlowEvent::Connection(ConnectionState::Ok));
    for snapshot in [snap_idle(), {
        let mut s = snap_idle();
        s.session.state = "active".into();
        s.session.profile = Some("a".into());
        s
    }] {
        flow.handle(FlowEvent::Snapshot {
            snapshot,
            fresh: true,
        });
        let before = flow.state().screen;
        let eff = feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
        let labels: Vec<String> = window_effects(&eff)
            .into_iter()
            .map(|intent| format!("{intent:?}"))
            .collect();
        assert_eq!(
            labels,
            vec!["LauncherFront".to_string()],
            "menu chord did nothing on screen {before:?}"
        );
    }
}

#[test]
fn t6f_running_without_a_window_is_playing_and_cancel_opening_is_ignored() {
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
            snapshot: snap_game("steam", "1", WireGamePhase::Opening),
            fresh: false,
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    let s = flow.state();
    assert_eq!(s.screen, Screen::Playing);
    assert_eq!(s.game.as_ref().unwrap().state, GamePhase::Running);

    // F3: cancel_opening is not valid once ocd's game is running; it never
    // sends close-game and leaves the running game alone.
    let before = flow.state();
    let eff = feed(&mut flow, FlowEvent::Action(Action::CancelOpening));
    assert!(
        find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).is_none(),
        "cancel_opening closed a running game: {eff:?}"
    );
    assert_eq!(flow.state(), before);

    // ShowSource is still available, and the menu is reachable over the
    // running game (F4).
    let eff = feed(&mut flow, FlowEvent::Action(Action::ShowSource));
    assert_eq!(window_effects(&eff), vec![WindowIntent::ShowSource]);
    let eff = feed(&mut flow, FlowEvent::Action(Action::OpenMenu));
    assert_eq!(flow.state().screen, Screen::Menu);
    assert_eq!(window_effects(&eff), vec![WindowIntent::MenuOpened]);
    // B/back from the menu is resume, never close.
    let eff = feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    assert_eq!(flow.state().screen, Screen::Playing);
    assert_eq!(window_effects(&eff), vec![WindowIntent::ResumeGame]);

    // A window appearing or closing never changes the flow's screen anymore.
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::Playing);
}

#[test]
fn cancel_opening_press_arriving_after_running_never_closes_the_game() {
    // Launch accepted, ocd goes straight to running (no opening snapshot
    // processed first), then the old cancel press arrives.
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
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::Playing);
    let eff = feed(&mut flow, FlowEvent::Action(Action::CancelOpening));
    assert!(
        eff.is_empty(),
        "running game was touched by cancel_opening: {eff:?}"
    );
    assert_eq!(flow.state().screen, Screen::Playing);
    assert_eq!(
        flow.state().game.as_ref().unwrap().state,
        GamePhase::Running
    );
}

#[test]
fn change_profile_waits_for_own_close_answer_before_release() {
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
    feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    let eff = feed(&mut flow, FlowEvent::Action(Action::LeaveProfile));
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    assert_eq!(flow.state().screen, Screen::ClosingGame);

    // The server's game-ended event and snapshot arrive before the close
    // request is answered: stay on closing_game and send no release yet.
    let eff = feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Closed,
        },
    );
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::LeaveProfile)).is_none());
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: false,
        },
    );
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::LeaveProfile)).is_none());
    assert_eq!(flow.state().screen, Screen::ClosingGame);

    // Once our close request answers, the release is sent and closing_profile
    // remains until its own answer arrives, even if an idle snapshot is early.
    let eff = feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    let leave_token =
        find_api(&eff, |r| matches!(r, ApiRequest::LeaveProfile)).expect("release after answer");
    assert_eq!(flow.state().screen, Screen::ClosingProfile);
    let eff = feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: false,
        },
    );
    assert!(eff.is_empty());
    assert_eq!(flow.state().screen, Screen::ClosingProfile);
    // A pick cannot slip in before the release request is answered.
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::PickProfile { .. })).is_none());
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

#[test]
fn launch_after_close_waits_for_close_answer() {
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
            snapshot: snap_game("steam", "1", WireGamePhase::Running),
            fresh: false,
        },
    );
    feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    let eff = feed(&mut flow, FlowEvent::Action(Action::CloseGame));
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Closed,
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(2) }));
    assert!(
        eff.is_empty(),
        "launch slipped in before close answer: {eff:?}"
    );
    let _eff = feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(2) }));
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).is_some());
}

#[test]
fn pick_after_release_waits_for_release_answer() {
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::LeaveProfile));
    let leave_token = find_api(&eff, |r| matches!(r, ApiRequest::LeaveProfile)).unwrap();
    assert_eq!(flow.state().screen, Screen::ClosingProfile);
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_idle(),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::ClosingProfile);
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::PickProfile { .. })).is_none());
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: leave_token,
            result: api_ok(),
        },
    );
    assert_eq!(flow.state().screen, Screen::Profiles);
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::PickProfile { .. })).is_some());
}

#[test]
fn close_after_cancel_waits_for_close_answer() {
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let launch_token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(&mut flow, FlowEvent::Action(Action::CancelOpening));
    let eff = feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: launch_token,
            result: api_ok(),
        },
    );
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    feed(
        &mut flow,
        FlowEvent::GameEnded {
            source: "steam".into(),
            id: "1".into(),
            reason: GameEndReason::Closed,
        },
    );
    feed(
        &mut flow,
        FlowEvent::Snapshot {
            snapshot: snap_active("a"),
            fresh: false,
        },
    );
    assert_eq!(flow.state().screen, Screen::ClosingGame);
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(2) }));
    assert!(eff.is_empty());
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_ok(),
        },
    );
    assert_eq!(flow.state().screen, Screen::Games);
}

#[test]
fn profile_change_real_failures_use_release_failed() {
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::LeaveProfile));
    let token = find_api(&eff, |r| matches!(r, ApiRequest::LeaveProfile)).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_err(500, "internal_error"),
        },
    );
    let s = flow.state();
    assert_eq!(s.screen, Screen::Error);
    assert_eq!(s.error.as_ref().unwrap().code, ErrorCode::ReleaseFailed);

    // Failing to close the game while changing profile also reports it as a
    // profile-change failure that can be retried.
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
    feed(&mut flow, FlowEvent::Input(InputEvent::Menu));
    let eff = feed(&mut flow, FlowEvent::Action(Action::LeaveProfile));
    let close_token = find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token: close_token,
            result: api_err(500, "internal_error"),
        },
    );
    let s = flow.state();
    assert_eq!(s.screen, Screen::Error);
    assert_eq!(s.error.as_ref().unwrap().code, ErrorCode::ReleaseFailed);
    assert!(s.error.as_ref().unwrap().retry);
    let eff = feed(&mut flow, FlowEvent::Action(Action::Retry));
    assert!(find_api(&eff, |r| matches!(r, ApiRequest::CloseGame)).is_some());
}

#[test]
fn restart_required_refusals_map_to_no_retry_messages() {
    // Pick: profile not mounted (and equivalent helper refusals).
    for code in ["profile_not_mounted", "helper_profile_not_mounted"] {
        let mut flow = start_on_profiles();
        let eff = feed(
            &mut flow,
            FlowEvent::Action(Action::PickProfile { id: "a".into() }),
        );
        let token = find_api(&eff, |r| matches!(r, ApiRequest::PickProfile { .. })).unwrap();
        feed(
            &mut flow,
            FlowEvent::ApiResult {
                token,
                result: api_err(409, code),
            },
        );
        let s = flow.state();
        assert_eq!(s.screen, Screen::Error, "{code}");
        let err = s.error.as_ref().unwrap();
        assert_eq!(err.code, ErrorCode::RestartRequired, "{code}");
        assert!(!err.retry, "{code}");
    }

    // Launch: a game/profile that is not mounted or a changed definition.
    for code in [
        "game_not_available",
        "profile_not_mounted",
        "helper_profile_not_mounted",
    ] {
        let mut flow = start_on_games();
        let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
        let token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
        feed(
            &mut flow,
            FlowEvent::ApiResult {
                token,
                result: api_err(409, code),
            },
        );
        let s = flow.state();
        assert_eq!(s.screen, Screen::Error, "{code}");
        let err = s.error.as_ref().unwrap();
        assert_eq!(err.code, ErrorCode::RestartRequired, "{code}");
        assert!(!err.retry, "{code}");
        // Retry is ignored when the error has no retry.
        let eff = feed(&mut flow, FlowEvent::Action(Action::Retry));
        assert!(eff.is_empty(), "{code}: {eff:?}");
    }

    // An incompatible container contract means the image on the PC must be
    // updated; restarting the console cannot help.
    for (pick, code) in [(true, "contract_mismatch"), (false, "contract_mismatch")] {
        let mut flow = if pick {
            start_on_profiles()
        } else {
            start_on_games()
        };
        let eff = if pick {
            feed(
                &mut flow,
                FlowEvent::Action(Action::PickProfile { id: "a".into() }),
            )
        } else {
            feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }))
        };
        let token = find_api(&eff, |r| {
            matches!(
                r,
                ApiRequest::PickProfile { .. } | ApiRequest::LaunchGame { .. }
            )
        })
        .unwrap();
        feed(
            &mut flow,
            FlowEvent::ApiResult {
                token,
                result: api_err(409, code),
            },
        );
        let s = flow.state();
        assert_eq!(s.screen, Screen::Error);
        let err = s.error.as_ref().unwrap();
        assert_eq!(err.code, ErrorCode::ImageUpdateRequired);
        assert!(!err.retry);
        let eff = feed(&mut flow, FlowEvent::Action(Action::Retry));
        assert!(eff.is_empty(), "image mismatch must not retry: {eff:?}");
    }

    // A pending/unavailable game has its own truthful message with no retry.
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_err(409, "game_not_ready"),
        },
    );
    let s = flow.state();
    let err = s.error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::GameNotReady);
    assert!(!err.retry);

    // A missing game has its own message with no retry.
    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_err(404, "game_not_found"),
        },
    );
    let s = flow.state();
    let err = s.error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::GameMissing);
    assert!(!err.retry);
}

#[test]
fn pick_and_launch_fallbacks_keep_their_specific_codes() {
    let mut flow = start_on_profiles();
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    let token = find_api(&eff, |r| matches!(r, ApiRequest::PickProfile { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_err(500, "some_unknown_code"),
        },
    );
    let s = flow.state();
    let err = s.error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::PickFailed);
    assert!(err.retry);

    let mut flow = start_on_games();
    let eff = feed(&mut flow, FlowEvent::Action(Action::Launch { key: key(1) }));
    let token = find_api(&eff, |r| matches!(r, ApiRequest::LaunchGame { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_err(500, "some_unknown_code"),
        },
    );
    let s = flow.state();
    let err = s.error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::LaunchFailed);
    assert!(err.retry);
}

#[test]
fn missing_profile_home_uses_the_profile_missing_message_not_restart() {
    let mut flow = start_on_profiles();
    let eff = feed(
        &mut flow,
        FlowEvent::Action(Action::PickProfile { id: "a".into() }),
    );
    let token = find_api(&eff, |r| matches!(r, ApiRequest::PickProfile { .. })).unwrap();
    feed(
        &mut flow,
        FlowEvent::ApiResult {
            token,
            result: api_err(409, "profile_home_missing"),
        },
    );
    let s = flow.state();
    let err = s.error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::ProfileMissing);
    assert!(!err.retry);
}
