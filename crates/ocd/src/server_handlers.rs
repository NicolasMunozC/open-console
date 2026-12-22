//! HTTP and WebSocket route handlers for the admin and slot sockets.

use crate::api::{slot_error, ApiError};
use crate::config::{load_config, Config};
use crate::daemon::{
    console_name, read_timeout, DaemonState, EventScope, EventSubscription, MAX_BODY_BYTES,
};
use crate::orchestrator::{GameSource, Orchestrator, OrchestratorError, RecheckOutcome};
use crate::registry::RegistryError;
use axum::body::{Body, Bytes};
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path as AxumPath, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Clone)]
pub struct Ctx {
    pub daemon: Arc<DaemonState>,
    pub scope: EventScope,
}

fn ensure_ready(ctx: &Ctx) -> Result<(), ApiError> {
    if ctx.daemon.ready() {
        return Ok(());
    }
    match ctx.scope {
        EventScope::Admin => {
            let detail = ctx
                .daemon
                .rebuild_error()
                .map(|err| format!(": {err}"))
                .unwrap_or_default();
            Err(ApiError::daemon_not_ready(format!(
                "daemon is still rebuilding after startup{detail}"
            )))
        }
        EventScope::Slot(_) => Err(ApiError::daemon_not_ready(
            "daemon is not ready yet; try again shortly",
        )),
    }
}

async fn buffer_body(req: Request, next: Next) -> Response {
    const MAX_DRAIN_BYTES: usize = 1024 * 1024;
    let content_length = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok());
    let declared_too_large = content_length.is_some_and(|length| length > MAX_BODY_BYTES);
    if content_length.is_some_and(|length| length > MAX_DRAIN_BYTES) {
        return ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "body_too_large",
            format!("request body exceeds {MAX_BODY_BYTES} bytes"),
        )
        .into_response();
    }
    let (parts, body) = req.into_parts();
    let read = tokio::time::timeout(read_timeout(), async move {
        let mut stream = body.into_data_stream();
        let mut bytes = Vec::new();
        let mut total = 0usize;
        let mut too_large = declared_too_large;
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(_) => break,
            };
            total += chunk.len();
            if total > MAX_BODY_BYTES {
                too_large = true;
            }
            if !too_large {
                bytes.extend_from_slice(&chunk);
            } else if total > MAX_DRAIN_BYTES {
                break;
            }
        }
        (bytes, too_large)
    })
    .await;
    let (bytes, too_large) = match read {
        Err(_) if declared_too_large => {
            return ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "body_too_large",
                format!("request body exceeds {MAX_BODY_BYTES} bytes"),
            )
            .into_response()
        }
        Err(_) => {
            return ApiError::new(
                StatusCode::REQUEST_TIMEOUT,
                "request_timeout",
                "timed out reading request body",
            )
            .into_response()
        }
        Ok(result) => result,
    };
    if too_large {
        return ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "body_too_large",
            format!("request body exceeds {MAX_BODY_BYTES} bytes"),
        )
        .into_response();
    }
    let req = Request::from_parts(parts, Body::from(bytes));
    next.run(req).await
}

async fn fallback() -> Response {
    ApiError::not_found("route not found").into_response()
}

async fn method_not_allowed() -> Response {
    ApiError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "method not allowed for this route",
    )
    .into_response()
}

pub fn build_admin_router(daemon: Arc<DaemonState>) -> Router {
    let ctx = Ctx {
        daemon,
        scope: EventScope::Admin,
    };
    Router::new()
        .route("/status", get(status))
        .route("/profiles", get(admin_profiles))
        .route("/consoles", get(admin_consoles))
        .route("/consoles/{n}/start", post(admin_start))
        .route("/consoles/{n}/stop", post(admin_stop))
        .route("/consoles/{n}/recheck", post(admin_recheck))
        .route(
            "/consoles/{n}/profile",
            post(admin_pick).delete(admin_release),
        )
        .route("/consoles/{n}/launch", post(admin_launch))
        .route("/games", get(games))
        .route("/config/reload", post(reload_config))
        .route("/events", get(ws_events))
        .fallback(fallback)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn(buffer_body))
        .with_state(ctx)
}

pub fn build_slot_router(daemon: Arc<DaemonState>, console: u32) -> Router {
    let ctx = Ctx {
        daemon,
        scope: EventScope::Slot(console),
    };
    Router::new()
        .route("/profiles", get(slot_profiles))
        .route("/session/profile", post(slot_pick).delete(slot_release))
        .route("/session", get(slot_session))
        .route("/games", get(games))
        .route("/session/launch", post(slot_launch))
        .route("/events", get(ws_events))
        .fallback(fallback)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn(buffer_body))
        .with_state(ctx)
}

async fn status(State(ctx): State<Ctx>) -> Json<Value> {
    Json(ctx.daemon.status_json())
}

async fn admin_profiles(State(ctx): State<Ctx>) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    Ok(Json(ctx.daemon.profiles_json(false)))
}

async fn slot_profiles(State(ctx): State<Ctx>) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    Ok(Json(ctx.daemon.profiles_json(true)))
}

async fn admin_consoles(State(ctx): State<Ctx>) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    Ok(Json(ctx.daemon.consoles_json()))
}

async fn slot_session(State(ctx): State<Ctx>) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let EventScope::Slot(console) = ctx.scope else {
        return Err(ApiError::not_found("route not found"));
    };
    Ok(Json(ctx.daemon.session_json_for(console)))
}

fn parse_console(raw: &str) -> Result<u32, ApiError> {
    let index: u32 = raw
        .parse()
        .map_err(|_| ApiError::bad_request(format!("invalid console number '{raw}'")))?;
    if index == 0 || index > crate::console::MAX_CONSOLE_INDEX {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_console_index",
            format!(
                "console number must be between 1 and {}",
                crate::console::MAX_CONSOLE_INDEX
            ),
        ));
    }
    Ok(index)
}

fn parse_json<T: for<'de> Deserialize<'de>>(bytes: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(bytes).map_err(|err| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_json",
            format!("invalid JSON body: {err}"),
        )
    })
}

#[derive(Deserialize)]
struct ProfileRequest {
    #[serde(alias = "id")]
    profile: String,
}

#[derive(Deserialize)]
struct LaunchRequest {
    source: String,
    id: String,
}

fn parse_source(source: &str) -> Result<GameSource, ApiError> {
    match source {
        "steam" => Ok(GameSource::Steam),
        other => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_game_source",
            format!("unknown game source '{other}'"),
        )),
    }
}

fn slot_orchestrator_error(
    daemon: &Arc<DaemonState>,
    console: u32,
    err: OrchestratorError,
) -> ApiError {
    let _ = console;
    let in_use_message = match &err {
        OrchestratorError::Registry(RegistryError::ProfileInUse { console, .. })
        | OrchestratorError::Registry(RegistryError::ProfileMayBeInUse { console, .. }) => {
            let config = daemon.orchestrator.config_snapshot();
            console_name(&config, *console)
                .map(|name| format!("en uso en {name}"))
                .or_else(|| Some("en uso en otra consola".to_string()))
        }
        _ => None,
    };
    let api = ApiError::from(err);
    if let Some(message) = in_use_message {
        return ApiError { message, ..api };
    }
    slot_error(api)
}

async fn run_orchestrator<T, F>(
    daemon: &Arc<DaemonState>,
    slot: Option<u32>,
    operation: F,
) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(Arc<Orchestrator>) -> Result<T, OrchestratorError> + Send + 'static,
{
    let orchestrator = daemon.orchestrator.clone();
    let daemon_for_task = daemon.clone();
    let result = tokio::task::spawn_blocking(move || {
        let result = operation(orchestrator);
        daemon_for_task.publish_state();
        result
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "operation task failed",
        )
    })?;
    match result {
        Ok(value) => Ok(value),
        Err(err) => match slot {
            Some(console) => Err(slot_orchestrator_error(daemon, console, err)),
            None => Err(ApiError::from(err)),
        },
    }
}

async fn admin_start(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let console = parse_console(&n)?;
    run_orchestrator(&ctx.daemon, None, move |orch| {
        orch.start_console(console)?;
        Ok(())
    })
    .await?;
    Ok(Json(json!({"console": console, "running": true})))
}

async fn admin_stop(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let console = parse_console(&n)?;
    run_orchestrator(&ctx.daemon, None, move |orch| {
        orch.stop_console(console)?;
        Ok(())
    })
    .await?;
    Ok(Json(json!({"console": console, "running": false})))
}

fn recheck_json(console: u32, outcome: RecheckOutcome) -> Value {
    match outcome {
        RecheckOutcome::Idle => json!({"console": console, "outcome": "idle"}),
        RecheckOutcome::Active { profile } => {
            json!({"console": console, "outcome": "active", "profile": profile})
        }
        RecheckOutcome::StartFailed { profile } => {
            json!({"console": console, "outcome": "start_failed", "profile": profile})
        }
        RecheckOutcome::Unknown => json!({"console": console, "outcome": "unknown"}),
        RecheckOutcome::Vanished => json!({"console": console, "outcome": "vanished"}),
    }
}

async fn admin_recheck(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let console = parse_console(&n)?;
    let outcome =
        run_orchestrator(&ctx.daemon, None, move |orch| orch.recheck_console(console)).await?;
    Ok(Json(recheck_json(console, outcome)))
}

async fn admin_pick(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let console = parse_console(&n)?;
    let request: ProfileRequest = parse_json(&body)?;
    if request.profile.is_empty() {
        return Err(ApiError::bad_request("profile id must not be empty"));
    }
    let profile = request.profile.clone();
    run_orchestrator(&ctx.daemon, None, move |orch| {
        orch.pick(console, &profile, crate::registry::LibraryAccess::Play)
    })
    .await?;
    Ok(Json(json!({
        "console": console,
        "profile": request.profile,
        "state": "active"
    })))
}

async fn admin_release(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let console = parse_console(&n)?;
    run_orchestrator(&ctx.daemon, None, move |orch| orch.release(console)).await?;
    Ok(Json(
        json!({"console": console, "profile": null, "state": "idle"}),
    ))
}

async fn admin_launch(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let console = parse_console(&n)?;
    let request: LaunchRequest = parse_json(&body)?;
    let source = parse_source(&request.source)?;
    if request.id.is_empty() {
        return Err(ApiError::bad_request("game id must not be empty"));
    }
    let id = request.id.clone();
    run_orchestrator(&ctx.daemon, None, move |orch| {
        orch.launch(console, source, &id)
    })
    .await?;
    Ok(Json(json!({
        "console": console,
        "launched": {"source": request.source, "id": request.id}
    })))
}

async fn slot_pick(State(ctx): State<Ctx>, body: Bytes) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let EventScope::Slot(console) = ctx.scope else {
        return Err(ApiError::not_found("route not found"));
    };
    let request: ProfileRequest = parse_json(&body)?;
    if request.profile.is_empty() {
        return Err(ApiError::bad_request("profile id must not be empty"));
    }
    let profile = request.profile.clone();
    run_orchestrator(&ctx.daemon, Some(console), move |orch| {
        orch.pick(console, &profile, crate::registry::LibraryAccess::Play)
    })
    .await?;
    Ok(Json(json!({"profile": request.profile, "state": "active"})))
}

async fn slot_release(State(ctx): State<Ctx>) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let EventScope::Slot(console) = ctx.scope else {
        return Err(ApiError::not_found("route not found"));
    };
    run_orchestrator(&ctx.daemon, Some(console), move |orch| {
        orch.release(console)
    })
    .await?;
    Ok(Json(json!({"profile": null, "state": "idle"})))
}

async fn slot_launch(State(ctx): State<Ctx>, body: Bytes) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let EventScope::Slot(console) = ctx.scope else {
        return Err(ApiError::not_found("route not found"));
    };
    let request: LaunchRequest = parse_json(&body)?;
    let source = parse_source(&request.source)?;
    if request.id.is_empty() {
        return Err(ApiError::bad_request("game id must not be empty"));
    }
    let id = request.id.clone();
    run_orchestrator(&ctx.daemon, Some(console), move |orch| {
        orch.launch(console, source, &id)
    })
    .await?;
    Ok(Json(json!({
        "launched": {"source": request.source, "id": request.id}
    })))
}

async fn games(State(ctx): State<Ctx>) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let orchestrator = ctx.daemon.orchestrator.clone();
    let slot = matches!(ctx.scope, EventScope::Slot(_));
    let result = tokio::task::spawn_blocking(move || -> Result<Vec<Value>, ApiError> {
        let config = orchestrator.config_snapshot();
        let path = config.steamapps_path().map_err(|err| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "library_unavailable",
                if slot {
                    "Steam library is not available".to_string()
                } else {
                    err.to_string()
                },
            )
        })?;
        let listing = oc_steam::scan(&path).map_err(|err| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "library_unavailable",
                if slot {
                    "Steam library is not available".to_string()
                } else {
                    err.to_string()
                },
            )
        })?;
        Ok(listing
            .games
            .into_iter()
            .map(|game| {
                json!({
                    "source": "steam",
                    "id": game.appid.to_string(),
                    "name": game.name,
                    "fully_installed": game.fully_installed,
                })
            })
            .collect())
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "games task failed",
        )
    })?;
    Ok(Json(json!({"games": result?})))
}

async fn reload_config(State(ctx): State<Ctx>) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let _guard = ctx.daemon.reload_lock.lock().await;
    let daemon = ctx.daemon.clone();
    let config_path = daemon.config_path.clone();
    let applied: Config = tokio::task::spawn_blocking(move || -> Result<Config, ApiError> {
        let candidate = load_config(&config_path).map_err(ApiError::from)?;
        daemon
            .orchestrator
            .reload_config(candidate)
            .map_err(ApiError::from)
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "reload task failed",
        )
    })??;
    ctx.daemon.sync_listeners(&applied).await?;
    ctx.daemon.publish_state();
    Ok(Json(json!({
        "reloaded": true,
        "profiles": applied.profiles.len(),
        "consoles": applied.consoles.len()
    })))
}

async fn ws_events(
    State(ctx): State<Ctx>,
    Extension(permit): Extension<Arc<tokio::sync::OwnedSemaphorePermit>>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if let Err(err) = ensure_ready(&ctx) {
        return err.into_response();
    }
    let ws = match ws {
        Ok(ws) => ws,
        Err(_) => return ApiError::bad_request("WebSocket upgrade required").into_response(),
    };
    let daemon = ctx.daemon.clone();
    let subscription = daemon.subscribe_events(ctx.scope);
    ws.on_upgrade(move |socket| async move {
        let _permit = permit;
        ws_session(socket, daemon, subscription).await;
    })
    .into_response()
}

async fn ws_session(socket: WebSocket, daemon: Arc<DaemonState>, subscription: EventSubscription) {
    let EventSubscription {
        id,
        snapshot,
        mut rx,
        mut cancel,
    } = subscription;
    let (mut sink, mut stream) = socket.split();
    let initial = tokio::select! {
        result = sink.send(Message::Text(snapshot.into())) => result,
        _ = cancel.changed() => return,
    };
    if initial.is_err() {
        daemon.remove_subscriber(id);
        return;
    }
    loop {
        tokio::select! {
            _ = cancel.changed() => {
                if *cancel.borrow() { break; }
            }
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = sink.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(_)) => {}
                }
            }
            message = rx.recv() => {
                match message {
                    Some(text) => {
                        let send = sink.send(Message::Text(text.into()));
                        tokio::select! {
                            result = send => if result.is_err() { break; },
                            _ = cancel.changed() => {
                                if *cancel.borrow() { break; }
                            }
                        }
                    }
                    None => break,
                }
            }
        }
    }
    daemon.remove_subscriber(id);
}
