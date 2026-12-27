mod common;

use common::*;
use oc_launcher::flow::{ApiRequest, Effect, Flow, FlowEvent};
use oc_launcher::state::parse_page_action;
use oc_launcher::state::*;
use oc_launcher::wire::*;
use serde_json::Value;
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn profile(id: &str, name: &str, state: WireProfileState) -> WireProfile {
    WireProfile {
        id: id.into(),
        name: name.into(),
        state,
        console_name: None,
        message: None,
    }
}

fn base_snapshot() -> SlotSnapshot {
    SlotSnapshot {
        ready: true,
        console_name: "Sala".into(),
        profiles: vec![
            profile("a", "A", WireProfileState::Free),
            profile("b", "B", WireProfileState::InUse),
        ],
        session: WireSession {
            state: "active".into(),
            profile: Some("a".into()),
            game: None,
        },
    }
}

fn assert_no_nulls(value: &Value) {
    match value {
        Value::Null => panic!("state JSON must omit absent optional fields, found null"),
        Value::Array(items) => {
            for item in items {
                assert_no_nulls(item);
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                let _ = key;
                assert_no_nulls(item);
            }
        }
        _ => {}
    }
}

#[test]
fn state_json_matches_l74_fields_and_omits_absent_optionals() {
    let mut flow = Flow::new("es");
    assert_eq!(flow.state().version, 1);
    flow.handle(FlowEvent::Connection(ConnectionState::Ok));
    flow.handle(FlowEvent::Snapshot {
        snapshot: base_snapshot(),
        fresh: true,
    });
    let eff = flow.handle(FlowEvent::GamesLoaded {
        token: 999,
        result: Err(ApiFailure::http(500, b"{}")),
    });
    assert!(eff.is_empty());

    let mut flow = Flow::new("es");
    flow.handle(FlowEvent::Connection(ConnectionState::Ok));
    flow.handle(FlowEvent::Snapshot {
        snapshot: base_snapshot(),
        fresh: true,
    });
    let eff = flow.handle(FlowEvent::Snapshot {
        snapshot: base_snapshot(),
        fresh: true,
    });
    let token = eff
        .iter()
        .find_map(|e| match e {
            Effect::FetchGames { token } => Some(*token),
            _ => None,
        })
        .expect("fetch games");
    let eff = flow.handle(FlowEvent::GamesLoaded {
        token,
        result: Ok(vec![WireGame {
            source: "steam".into(),
            id: "1".into(),
            name: "Game One".into(),
            fully_installed: true,
        }]),
    });
    let detail_token = eff
        .iter()
        .find_map(|e| match e {
            Effect::FetchDetails { token, .. } => Some(*token),
            _ => None,
        })
        .unwrap();
    flow.handle(FlowEvent::DetailsLoaded {
        token: detail_token,
        source: "steam".into(),
        id: "1".into(),
        result: Ok(WireGameDetail {
            description: Some("Desc".into()),
            genres: Some(vec!["Accion".into()]),
            developer: Some("Dev".into()),
            images: WireImages {
                cover: true,
                wide: true,
                logo: false,
            },
        }),
    });
    let value = serde_json::to_value(flow.state()).unwrap();
    assert_no_nulls(&value);
    let obj = value.as_object().unwrap();
    for key in [
        "version",
        "console",
        "locale",
        "connection",
        "screen",
        "profiles",
        "profile",
        "games",
        "pad",
    ] {
        assert!(obj.contains_key(key), "missing state field {key}");
    }
    assert!(!obj.contains_key("game"), "game omitted when no game");
    assert!(!obj.contains_key("error"), "error omitted when no error");
    assert_eq!(obj["version"], 1);
    assert_eq!(obj["connection"], "ok");
    assert_eq!(obj["screen"], "games");
    assert_eq!(obj["console"]["name"], "Sala");
    assert_eq!(obj["locale"], "es");
    assert_eq!(obj["pad"]["connected"], false);
    assert_eq!(obj["profiles"][0]["status"], "free");
    assert_eq!(obj["profiles"][1]["status"], "in_use");
    assert_eq!(obj["profile"]["id"], "a");
    let game = &obj["games"][0];
    assert_eq!(game["key"], make_game_key("steam", "1"));
    assert_eq!(game["source"], "steam");
    assert_eq!(game["name"], "Game One");
    assert_eq!(game["installed"], true);
    assert_eq!(game["description"], "Desc");
    assert_eq!(game["genres"][0], "Accion");
    assert_eq!(game["developer"], "Dev");
    assert!(parse_image_url(game["images"]["cover"].as_str().unwrap()).is_some());
    assert!(parse_image_url(game["images"]["wide"].as_str().unwrap()).is_some());
    assert!(game["images"].get("logo").is_none());

    let eff = flow.handle(FlowEvent::Action(Action::Launch {
        key: make_game_key("steam", "1"),
    }));
    assert!(eff.iter().any(|e| matches!(
        e,
        Effect::Api {
            request: ApiRequest::LaunchGame { .. },
            ..
        }
    )));
    flow.handle(FlowEvent::Snapshot {
        snapshot: {
            let mut s = base_snapshot();
            s.session.game = Some(WireGameState {
                source: "steam".into(),
                id: "1".into(),
                name: Some("Game One".into()),
                state: WireGamePhase::Running,
                stage: None,
                progress: None,
                attention: false,
            });
            s
        },
        fresh: false,
    });
    assert_eq!(flow.state().screen, Screen::Playing);
    let value = serde_json::to_value(flow.state()).unwrap();
    assert_no_nulls(&value);
    assert_eq!(value["screen"], "playing");
    assert_eq!(value["game"]["state"], "running");
    assert_eq!(value["game"]["key"], make_game_key("steam", "1"));
    flow.handle(FlowEvent::Input(InputEvent::Menu));
    let value = serde_json::to_value(flow.state()).unwrap();
    assert_eq!(value["screen"], "menu");
    flow.handle(FlowEvent::Input(InputEvent::Menu));

    let mut flow = Flow::new("es");
    flow.handle(FlowEvent::Connection(ConnectionState::Ok));
    flow.handle(FlowEvent::Snapshot {
        snapshot: {
            let mut s = base_snapshot();
            s.session.state = "idle".into();
            s.session.profile = None;
            s
        },
        fresh: true,
    });
    let eff = flow.handle(FlowEvent::Action(Action::PickProfile { id: "a".into() }));
    let token = eff
        .iter()
        .find_map(|e| match e {
            Effect::Api { token, .. } => Some(*token),
            _ => None,
        })
        .unwrap();
    flow.handle(FlowEvent::ApiResult {
        token,
        result: Err(ApiFailure::http(
            409,
            br#"{"error":{"code":"profile_in_use","message":"x"}}"#,
        )),
    });
    let value = serde_json::to_value(flow.state()).unwrap();
    assert_no_nulls(&value);
    assert_eq!(value["screen"], "error");
    assert_eq!(value["error"]["code"], "profile_in_use");
    assert_eq!(value["error"]["retry"], true);
    assert!(value.get("game").is_none());

    let mut s = base_snapshot();
    s.session.state = "idle".into();
    s.session.profile = None;
    s.profiles[1].console_name = Some("TV comedor".into());
    let mut flow = Flow::new("es");
    flow.handle(FlowEvent::Connection(ConnectionState::Ok));
    flow.handle(FlowEvent::Snapshot {
        snapshot: s,
        fresh: true,
    });
    let value = serde_json::to_value(flow.state()).unwrap();
    assert_eq!(value["profiles"][1]["where"], "TV comedor");
    assert_eq!(value["screen"], "profiles");
}

#[test]
fn actions_inputs_screens_and_error_codes_are_closed_lists() {
    let screens = [
        (Screen::Loading, "loading"),
        (Screen::Profiles, "profiles"),
        (Screen::OpeningProfile, "opening_profile"),
        (Screen::Games, "games"),
        (Screen::OpeningGame, "opening_game"),
        (Screen::Playing, "playing"),
        (Screen::Menu, "menu"),
        (Screen::ClosingGame, "closing_game"),
        (Screen::ClosingProfile, "closing_profile"),
        (Screen::Error, "error"),
    ];
    for (screen, text) in screens {
        assert_eq!(serde_json::to_value(screen).unwrap(), text);
    }
    let inputs = [
        (InputEvent::Up, "up"),
        (InputEvent::Down, "down"),
        (InputEvent::Left, "left"),
        (InputEvent::Right, "right"),
        (InputEvent::Accept, "accept"),
        (InputEvent::Back, "back"),
        (InputEvent::Prev, "prev"),
        (InputEvent::Next, "next"),
        (InputEvent::Menu, "menu"),
    ];
    for (input, text) in inputs {
        assert_eq!(serde_json::to_value(input).unwrap(), text);
        assert_eq!(InputEvent::parse_wire(text), Some(input));
    }
    assert_eq!(
        serde_json::to_value(Action::PickProfile { id: "a".into() }).unwrap(),
        serde_json::json!({"action": "pick_profile", "id": "a"})
    );
    assert_eq!(
        serde_json::to_value(Action::LeaveProfile).unwrap(),
        serde_json::json!({"action": "leave_profile"})
    );
    assert_eq!(
        serde_json::to_value(Action::Launch { key: "k".into() }).unwrap(),
        serde_json::json!({"action": "launch", "key": "k"})
    );
    assert_eq!(
        serde_json::to_value(Action::CancelOpening).unwrap(),
        serde_json::json!({"action": "cancel_opening"})
    );
    assert_eq!(
        serde_json::to_value(Action::ShowSource).unwrap(),
        serde_json::json!({"action": "show_source"})
    );
    assert_eq!(
        serde_json::to_value(Action::OpenMenu).unwrap(),
        serde_json::json!({"action": "open_menu"})
    );
    assert_eq!(
        serde_json::to_value(Action::ResumeGame).unwrap(),
        serde_json::json!({"action": "resume_game"})
    );
    assert_eq!(
        serde_json::to_value(Action::CloseGame).unwrap(),
        serde_json::json!({"action": "close_game"})
    );
    assert_eq!(
        serde_json::to_value(Action::Retry).unwrap(),
        serde_json::json!({"action": "retry"})
    );
    assert_eq!(
        serde_json::to_value(Action::DismissError).unwrap(),
        serde_json::json!({"action": "dismiss_error"})
    );
    let mut seen = HashSet::new();
    for code in ErrorCode::ALL {
        let text = serde_json::to_value(code).unwrap();
        assert_eq!(text.as_str(), Some(code.as_str()));
        assert!(seen.insert(code.as_str()), "duplicate error code");
    }
    assert_eq!(seen.len(), 11);
}

#[test]
fn page_actions_parse_from_the_tauri_command_arguments() {
    let id = Value::String("a".into());
    assert_eq!(
        parse_page_action("pick_profile", Some(&id)),
        Some(Action::PickProfile { id: "a".into() })
    );
    let key = Value::String("g:737465616d:31".into());
    assert_eq!(
        parse_page_action("launch", Some(&key)),
        Some(Action::Launch {
            key: "g:737465616d:31".into()
        })
    );
    let null = Value::Null;
    assert_eq!(
        parse_page_action("leave_profile", Some(&null)),
        Some(Action::LeaveProfile)
    );
    assert_eq!(
        parse_page_action("leave_profile", None),
        Some(Action::LeaveProfile)
    );
    assert_eq!(
        parse_page_action("cancel_opening", Some(&null)),
        Some(Action::CancelOpening)
    );
    assert_eq!(
        parse_page_action("show_source", Some(&null)),
        Some(Action::ShowSource)
    );
    assert_eq!(
        parse_page_action("open_menu", Some(&null)),
        Some(Action::OpenMenu)
    );
    assert_eq!(
        parse_page_action("resume_game", None),
        Some(Action::ResumeGame)
    );
    assert_eq!(
        parse_page_action("close_game", None),
        Some(Action::CloseGame)
    );
    assert_eq!(parse_page_action("retry", None), Some(Action::Retry));
    assert_eq!(
        parse_page_action("dismiss_error", None),
        Some(Action::DismissError)
    );
    // Missing, empty, non-string or oversized arguments and unknown actions
    // are rejected without touching state.
    assert_eq!(parse_page_action("pick_profile", None), None);
    assert_eq!(parse_page_action("pick_profile", Some(&null)), None);
    assert_eq!(
        parse_page_action("pick_profile", Some(&Value::from(1))),
        None
    );
    assert_eq!(
        parse_page_action("pick_profile", Some(&Value::String(String::new()))),
        None
    );
    assert_eq!(
        parse_page_action(
            "pick_profile",
            Some(&Value::String("x".repeat(MAX_ID_BYTES + 33)))
        ),
        None
    );
    assert_eq!(parse_page_action("launch", Some(&Value::Null)), None);
    assert_eq!(parse_page_action("launch", Some(&Value::from(true))), None);
    assert_eq!(
        parse_page_action("launch", Some(&Value::String("x".repeat(4097)))),
        None
    );
    assert_eq!(parse_page_action("unknown", Some(&id)), None);
}

#[test]
fn image_requests_are_canonicalized_and_bad_ones_rejected() {
    let cover = image_url("steam", "332310", ImageKind::Cover);
    assert_eq!(
        normalize_image_request(&cover).as_deref(),
        Some(cover.as_str())
    );
    let local = cover.replacen("oc-image://", "http://oc-image.localhost/", 1);
    assert_eq!(
        normalize_image_request(&local).as_deref(),
        Some(cover.as_str())
    );
    for bad in [
        "file:///etc/passwd",
        "http://example.com/x",
        "https://oc-image.localhost/x/y/cover",
        "oc-image://",
        "oc-image://00/00/cover",
        "oc-image://nothex/00/cover",
        "oc-image://737465616d/333332333130/other",
        "oc-image://737465616d/333332333130/cover/extra",
        "oc-image://737465616d/333332333130/cover?x=1",
        "oc-image://../../etc/passwd",
        "data:image/png;base64,AAAA",
        "/games/steam/1/images/cover",
    ] {
        assert_eq!(normalize_image_request(bad), None, "bad url: {bad}");
    }
}

#[test]
fn debug_binary_prints_json_states_and_handles_actions_and_images() {
    let temp = TempDir::new();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let server = rt.block_on(FakeServer::start(temp.path()));
    server.add_profile("a", "Perfil A", "free");
    server.set_games(vec![("steam", "1", "Game One", true)]);
    server.set_image("steam", "1", "cover", &[1, 2, 3], "image/png", "\"e1\"");
    let cover_url = image_url("steam", "1", ImageKind::Cover);

    let mut child = Command::new(env!("CARGO_BIN_EXE_oc-launcher-debug"))
        .arg("--socket")
        .arg(&server.path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn debug binary");
    let mut stdin = Some(child.stdin.take().unwrap());
    let stdout = child.stdout.take().unwrap();
    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let _ = line_tx.send(line);
        }
    });

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut states = Vec::new();
    let mut saw_image = false;
    let mut exited = false;
    let mut sent_actions = false;
    let mut saw_profiles = false;
    while Instant::now() < deadline {
        match line_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                let value: Value = serde_json::from_str(&line).expect("debug line is JSON");
                if let Some(result) = value.get("image_result") {
                    assert_eq!(result["ok"], true);
                    assert_eq!(result["content_type"], "image/png");
                    assert_eq!(result["bytes"], 3);
                    saw_image = true;
                } else {
                    assert_eq!(value["version"], 1);
                    if value["screen"] == "profiles" && !sent_actions {
                        saw_profiles = true;
                        let pipe = stdin.as_mut().unwrap();
                        writeln!(pipe, "pick_profile a").unwrap();
                        writeln!(pipe, "{{\"image\":\"{cover_url}\"}}").unwrap();
                        pipe.flush().unwrap();
                        drop(stdin.take());
                        sent_actions = true;
                    }
                    states.push(value);
                }
                if saw_image
                    && states.iter().any(|s| s["screen"] == "games")
                    && child.try_wait().unwrap().is_some()
                {
                    exited = true;
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if child.try_wait().unwrap().is_some() {
                    exited = true;
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                exited = true;
                break;
            }
        }
    }
    if !exited {
        let _ = child.kill();
    }
    let status = child.wait().expect("wait debug binary");
    assert!(status.success(), "debug binary exit status: {status:?}");
    assert!(
        saw_profiles,
        "debug binary must reach profiles before actions"
    );
    assert!(saw_image, "debug binary must answer image requests");
    assert!(
        states.iter().any(|s| s["screen"] == "profiles"),
        "debug binary must print profiles state: {states:?}"
    );
    assert!(
        states
            .iter()
            .any(|s| s["screen"] == "games" && s["games"].as_array().map(|g| g.len()) == Some(1)),
        "debug binary must print games state: {states:?}"
    );
    drop(server);
}

#[test]
fn t6f_show_source_action_and_game_attention_are_additive() {
    let action: Action = serde_json::from_str(r#"{"action":"show_source"}"#)
        .expect("show_source action must deserialize");
    assert_eq!(
        serde_json::to_value(&action).unwrap(),
        serde_json::json!({"action": "show_source"})
    );
    let null = Value::Null;
    let parsed = oc_launcher::state::parse_page_action("show_source", Some(&null))
        .expect("show_source must parse from the page");
    assert_eq!(
        serde_json::to_value(&parsed).unwrap(),
        serde_json::json!({"action": "show_source"})
    );
    assert_eq!(
        oc_launcher::state::parse_page_action("show_source", None)
            .map(|a| serde_json::to_value(a).unwrap()),
        Some(serde_json::json!({"action": "show_source"}))
    );

    use oc_launcher::flow::{Flow, FlowEvent};
    use oc_launcher::state::ConnectionState;
    use oc_launcher::wire::parse_frame;

    let with_attention = r#"{"type":"snapshot","seq":1,"snapshot":{"ready":true,"console_name":"Sala","profiles":[],"session":{"state":"active","profile":"a","game":{"source":"steam","id":"100","name":"Juego","state":"opening","attention":true}}}}"#;
    let event = parse_frame(with_attention).expect("attention snapshot must parse");
    let oc_launcher::wire::ServerEvent::Snapshot(snapshot) = event else {
        panic!("expected snapshot");
    };
    let mut flow = Flow::new("es");
    flow.handle(FlowEvent::Connection(ConnectionState::Ok));
    flow.handle(FlowEvent::Snapshot {
        snapshot,
        fresh: true,
    });
    let state = serde_json::to_value(flow.state()).unwrap();
    assert_eq!(state["screen"], "opening_game");
    assert_eq!(state["game"]["attention"], true);

    let without_attention = r#"{"type":"snapshot","seq":2,"snapshot":{"ready":true,"console_name":"Sala","profiles":[],"session":{"state":"active","profile":"a","game":{"source":"steam","id":"100","name":"Juego","state":"opening"}}}}"#;
    let event = parse_frame(without_attention).expect("plain snapshot must parse");
    let oc_launcher::wire::ServerEvent::Snapshot(snapshot) = event else {
        panic!("expected snapshot");
    };
    flow.handle(FlowEvent::Snapshot {
        snapshot,
        fresh: true,
    });
    let state = serde_json::to_value(flow.state()).unwrap();
    assert!(state["game"].get("attention").is_none());
}

#[test]
fn t6f_waiting_fields_are_additive_and_omitted_when_false() {
    let running: GameStatus = serde_json::from_str(
        r#"{"key":"k","name":"N","state":"running","waiting":true,"source_window":true}"#,
    )
    .expect("waiting fields must deserialize");
    assert!(running.waiting);
    assert!(running.source_window);
    let plain = serde_json::json!({"key":"k","name":"N","state":"running"});
    let decoded: GameStatus = serde_json::from_value(plain).expect("old state still parses");
    assert!(!decoded.waiting);
    assert!(!decoded.source_window);
    let value = serde_json::to_value(decoded).unwrap();
    assert!(value.get("waiting").is_none());
    assert!(value.get("source_window").is_none());
    let action: Action =
        serde_json::from_str(r#"{"action":"open_menu"}"#).expect("open_menu action");
    assert_eq!(
        serde_json::to_value(action).unwrap(),
        serde_json::json!({"action": "open_menu"})
    );
    assert_eq!(parse_page_action("open_menu", None), Some(Action::OpenMenu));
}

#[test]
fn t11_stage_and_progress_are_additive_validated_and_old_ocd_still_works() {
    use oc_launcher::flow::{Flow, FlowEvent};
    use oc_launcher::state::ConnectionState;
    use oc_launcher::wire::parse_frame;

    fn snapshot_with_game_fields(fields: &str) -> String {
        format!(
            r#"{{"type":"snapshot","seq":1,"snapshot":{{"ready":true,"console_name":"Sala","profiles":[],"session":{{"state":"active","profile":"a","game":{{"source":"steam","id":"100","name":"Juego","state":"opening"{fields}}}}}}}}}"#
        )
    }

    fn state_for(fields: &str) -> Value {
        let text = snapshot_with_game_fields(fields);
        let event = parse_frame(&text).expect("snapshot must parse");
        let oc_launcher::wire::ServerEvent::Snapshot(snapshot) = event else {
            panic!("expected snapshot");
        };
        let mut flow = Flow::new("es");
        flow.handle(FlowEvent::Connection(ConnectionState::Ok));
        flow.handle(FlowEvent::Snapshot {
            snapshot,
            fresh: true,
        });
        serde_json::to_value(flow.state()).unwrap()
    }

    const STAGES: &[&str] = &[
        "starting_client",
        "updating_client",
        "signing_in",
        "syncing",
        "installing",
        "preparing_graphics",
        "launching",
        "closing_game",
        "closing_client",
    ];
    for stage in STAGES {
        let fields = format!(r#","stage":"{stage}","progress":45"#);
        let state = state_for(&fields);
        assert_eq!(state["game"]["stage"], *stage, "stage {stage}");
        assert_eq!(state["game"]["progress"], 45, "progress for {stage}");
        assert_eq!(state["game"]["client"], "Steam");
    }

    for progress in ["0", "100"] {
        let state = state_for(&format!(r#","stage":"installing","progress":{progress}"#));
        assert_eq!(state["game"]["progress"], progress.parse::<u64>().unwrap());
    }

    // Out of range, wrong type or missing stage: progress is absent, the
    // snapshot and stage still work and the message never fails.
    for fields in [
        r#","stage":"installing","progress":101"#,
        r#","stage":"installing","progress":-1"#,
        r#","stage":"installing","progress":42.5"#,
        r#","stage":"installing","progress":"40""#,
        r#","stage":"installing","progress":true"#,
        r#","stage":"installing","progress":null"#,
        r#","progress":40"#,
    ] {
        let state = state_for(fields);
        let game = &state["game"];
        assert!(
            game.get("progress").is_none(),
            "progress for {fields}: {game}"
        );
        if fields.contains("installing") {
            assert_eq!(game["stage"], "installing", "stage for {fields}");
        } else {
            assert!(game.get("stage").is_none(), "stage for {fields}: {game}");
        }
    }

    // Unknown or wrong-typed stage is absent (never an error) and takes the
    // progress with it.
    for fields in [
        r#","stage":"booting","progress":40"#,
        r#","stage":"Steam","progress":40"#,
        r#","stage":3,"progress":40"#,
        r#","stage":null,"progress":40"#,
    ] {
        let state = state_for(fields);
        let game = &state["game"];
        assert!(game.get("stage").is_none(), "stage for {fields}: {game}");
        assert!(
            game.get("progress").is_none(),
            "progress for {fields}: {game}"
        );
    }

    // Old ocd without the additive fields keeps working.
    let state = state_for("");
    assert_eq!(state["screen"], "opening_game");
    assert_eq!(state["game"]["state"], "opening");
    assert!(state["game"].get("stage").is_none());
    assert!(state["game"].get("progress").is_none());

    // Persisted/plain state objects without the new optionals still decode
    // and re-serialize without nulls.
    let plain = serde_json::json!({"key":"k","name":"N","state":"opening"});
    let decoded: GameStatus = serde_json::from_value(plain).expect("old state parses");
    let value = serde_json::to_value(decoded).unwrap();
    assert!(value.get("stage").is_none());
    assert!(value.get("progress").is_none());
    assert!(value.get("client").is_none());
}
