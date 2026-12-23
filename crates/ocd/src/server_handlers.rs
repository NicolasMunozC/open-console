//! HTTP and WebSocket route handlers for the admin and slot sockets.

use crate::api::{slot_error, ApiError};
use crate::config::{load_config, Config};
use crate::console::{
    add_console_in_config, base_port, block_for_base, ephemeral_range_note_for_block,
    remove_console_from_config,
};
use crate::daemon::{
    background_command_timeout, console_name, read_timeout, DaemonState, EventScope,
    EventSubscription, RequestPriority, MAX_BODY_BYTES,
};
use crate::error::OcdError;
use crate::orchestrator::{GameSource, Orchestrator, OrchestratorError, RecheckOutcome};
use crate::profile::validate_profile_for_config;
use crate::registry::RegistryError;
use crate::store::{with_config_lock, write_config_atomic};
use axum::body::{Body, Bytes};
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path as AxumPath, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

const MAX_WS_MESSAGE_BYTES: usize = 1024;
const MAX_WS_FRAME_BYTES: usize = 1024;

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
        .route("/profiles/{id}/import-saves", post(profile_import_saves))
        .route("/profiles/{id}/saves", get(profile_saves))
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
        .route("/config/profiles", post(config_add_profile))
        .route("/config/consoles", post(config_add_console))
        .route("/config/consoles/{n}", delete(config_remove_console))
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
        .layer(middleware::from_fn_with_state(
            ctx.clone(),
            limit_slot_requests,
        ))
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

#[derive(Deserialize)]
struct ImportSavesRequest {
    source: String,
    #[serde(alias = "game")]
    id: String,
    #[serde(default)]
    replace: bool,
}

fn import_report_json(report: &crate::saves::ImportReport) -> Value {
    json!({
        "profile": report.profile,
        "imported": {
            "source": report.source,
            "id": report.id,
            "bytes": report.bytes,
            "files": report.files,
            "symlinks": report.symlinks,
            "skipped": report.skipped.iter().map(|entry| json!({
                "path": entry.path,
                "kind": entry.kind,
            })).collect::<Vec<_>>(),
            "replaced": report.replaced,
            "backup": report.backup,
        }
    })
}

fn saves_listing_json(listing: &crate::saves::SavesListing) -> Value {
    json!({
        "profile": listing.profile,
        "games": listing.games.iter().map(|game| json!({
            "name": game.name,
            "source": game.source,
            "id": game.id,
            "size": game.size,
            "in_profile": game.in_profile,
            "pc_has_data": game.pc_has_data,
        })).collect::<Vec<_>>(),
    })
}

async fn profile_import_saves(
    State(ctx): State<Ctx>,
    AxumPath(profile): AxumPath<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let request: ImportSavesRequest = parse_json(&body)?;
    let source = parse_source(&request.source)?;
    let appid = crate::saves::parse_appid(&request.id).map_err(ApiError::from)?;
    let game = appid.to_string();
    let orchestrator = ctx.daemon.orchestrator.clone();
    // Reserve synchronously before handing the copy to the blocking pool so
    // the profile is held from the moment the request is accepted.
    let reservation = orchestrator
        .reserve_import_saves(&profile)
        .map_err(ApiError::from)?;
    ctx.daemon.publish_state();
    let publish_daemon = ctx.daemon.clone();
    let replace = request.replace;
    let joined = tokio::task::spawn_blocking(move || {
        let result = orchestrator.run_import_saves(reservation, source, &game, replace);
        publish_daemon.publish_state();
        result
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "import task failed",
        )
    })?;
    let report = joined.map_err(ApiError::from)?;
    Ok(Json(import_report_json(&report)))
}

async fn profile_saves(
    State(ctx): State<Ctx>,
    AxumPath(profile): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let orchestrator = ctx.daemon.orchestrator.clone();
    let listing = tokio::task::spawn_blocking(move || orchestrator.list_profile_saves(&profile))
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "saves listing task failed",
            )
        })?
        .map_err(ApiError::from)?;
    Ok(Json(saves_listing_json(&listing)))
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
    console: u32,
    slot: bool,
    priority: RequestPriority,
    operation: F,
) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(Arc<Orchestrator>) -> Result<T, OrchestratorError> + Send + 'static,
{
    let guard = daemon
        .acquire_console_op(console, priority)
        .await
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "console_busy",
                format!("console {console} is busy with another operation"),
            )
        })?;
    let orchestrator = daemon.orchestrator.clone();
    let daemon_for_task = daemon.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _guard = guard;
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
        Err(err) => {
            if slot {
                Err(slot_orchestrator_error(daemon, console, err))
            } else {
                Err(ApiError::from(err))
            }
        }
    }
}

async fn admin_start(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let console = parse_console(&n)?;
    run_orchestrator(
        &ctx.daemon,
        console,
        false,
        RequestPriority::AdminLifecycle,
        move |orch| {
            orch.start_console(console)?;
            Ok(())
        },
    )
    .await?;
    Ok(Json(json!({"console": console, "running": true})))
}

async fn admin_stop(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let console = parse_console(&n)?;
    run_orchestrator(
        &ctx.daemon,
        console,
        false,
        RequestPriority::AdminLifecycle,
        move |orch| {
            orch.stop_console(console)?;
            Ok(())
        },
    )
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
    let guard = ctx.daemon.try_begin_background_op(console).ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "console_busy",
            format!("console {console} is busy with another operation"),
        )
    })?;
    let daemon = ctx.daemon.clone();
    let publish_daemon = daemon.clone();
    let orchestrator = daemon.orchestrator.clone();
    let timeout = background_command_timeout();
    let outcome = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let abort = || daemon.has_pending_priority_op(console);
        orchestrator.recheck_console_background(console, timeout, &abort)
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "operation task failed",
        )
    })?;
    publish_daemon.publish_state();
    let outcome = outcome?;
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
    let result = run_orchestrator(
        &ctx.daemon,
        console,
        false,
        RequestPriority::User,
        move |orch| orch.pick(console, &profile, crate::registry::LibraryAccess::Play),
    )
    .await;
    ctx.daemon.spawn_library_check();
    result?;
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
    run_orchestrator(
        &ctx.daemon,
        console,
        false,
        RequestPriority::AdminLifecycle,
        move |orch| orch.release(console),
    )
    .await?;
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
    run_orchestrator(
        &ctx.daemon,
        console,
        false,
        RequestPriority::User,
        move |orch| orch.launch(console, source, &id),
    )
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
    let result = run_orchestrator(
        &ctx.daemon,
        console,
        true,
        RequestPriority::User,
        move |orch| orch.pick(console, &profile, crate::registry::LibraryAccess::Play),
    )
    .await;
    ctx.daemon.spawn_library_check();
    result?;
    Ok(Json(json!({"profile": request.profile, "state": "active"})))
}

async fn slot_release(State(ctx): State<Ctx>) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let EventScope::Slot(console) = ctx.scope else {
        return Err(ApiError::not_found("route not found"));
    };
    run_orchestrator(
        &ctx.daemon,
        console,
        true,
        RequestPriority::User,
        move |orch| orch.release(console),
    )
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
    run_orchestrator(
        &ctx.daemon,
        console,
        true,
        RequestPriority::User,
        move |orch| orch.launch(console, source, &id),
    )
    .await?;
    Ok(Json(json!({
        "launched": {"source": request.source, "id": request.id}
    })))
}

async fn games(State(ctx): State<Ctx>) -> Result<Response, ApiError> {
    ensure_ready(&ctx)?;
    let slot = matches!(ctx.scope, EventScope::Slot(_));
    let body = ctx
        .daemon
        .games_cache
        .get(ctx.daemon.orchestrator.clone())
        .await
        .map_err(|message| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "library_unavailable",
                if slot {
                    "Steam library is not available".to_string()
                } else {
                    message
                },
            )
        })?;
    let mut response = Response::new(Body::from(body));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Ok(response)
}

async fn limit_slot_requests(State(ctx): State<Ctx>, request: Request, next: Next) -> Response {
    let EventScope::Slot(console) = ctx.scope else {
        return next.run(request).await;
    };
    let semaphore = ctx.daemon.slot_request_semaphore(console);
    let Ok(_permit) = semaphore.acquire_owned().await else {
        return ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "daemon_not_ready",
            "slot request limiter is closed",
        )
        .into_response();
    };
    next.run(request).await
}

async fn run_config_task<T, F>(daemon: &Arc<DaemonState>, operation: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(Arc<DaemonState>) -> Result<(T, Config), ApiError> + Send + 'static,
{
    let daemon = daemon.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let result = async {
            let _reload = daemon.reload_lock.lock().await;
            let blocking_daemon = daemon.clone();
            let joined = tokio::task::spawn_blocking(move || operation(blocking_daemon))
                .await
                .map_err(|_| {
                    ApiError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal_error",
                        "config task failed",
                    )
                })?;
            let (value, applied) = joined?;
            daemon.sync_listeners(&applied).await?;
            daemon.publish_state();
            Ok(value)
        }
        .await;
        let _ = tx.send(result);
    });
    rx.await.map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "config task result lost",
        )
    })?
}

fn config_validation_error(err: OcdError) -> ApiError {
    let message = err.to_string();
    match err {
        OcdError::Usage(_) => ApiError::bad_request(message),
        OcdError::Failure(_) if message.starts_with("invalid config ") => {
            ApiError::new(StatusCode::BAD_REQUEST, "invalid_config", message)
        }
        OcdError::Failure(_)
            if message.starts_with("console ") && message.ends_with(" does not exist") =>
        {
            ApiError::new(StatusCode::NOT_FOUND, "console_not_found", message)
        }
        OcdError::Failure(_) => ApiError::new(StatusCode::BAD_REQUEST, "invalid_config", message),
    }
}

#[derive(Deserialize)]
struct AddProfileRequest {
    id: String,
    name: String,
    home: String,
}

#[derive(Deserialize)]
struct AddConsoleRequest {
    name: Option<String>,
}

async fn config_add_profile(State(ctx): State<Ctx>, body: Bytes) -> Result<Json<Value>, ApiError> {
    let request: AddProfileRequest = parse_json(&body)?;
    let value = run_config_task(&ctx.daemon, move |daemon| {
        let path = daemon.config_path.clone();
        let orchestrator = daemon.orchestrator.clone();
        with_config_lock(&path, || -> Result<(Value, Config), ApiError> {
            let mut config = load_config(&path).map_err(ApiError::from)?;
            let profile = validate_profile_for_config(
                &config,
                &request.id,
                &request.name,
                Path::new(&request.home),
            )
            .map_err(config_validation_error)?;
            config.profiles.push(profile.clone());
            let persist_path = path.clone();
            let applied = orchestrator
                .persist_and_reload_config(config, move |cfg| {
                    write_config_atomic(&persist_path, cfg)?;
                    crate::daemon::maybe_pause_after_config_write();
                    Ok(())
                })
                .map_err(ApiError::from)?;
            Ok((
                json!({"profile": {"id": profile.id, "name": profile.name}}),
                applied,
            ))
        })
    })
    .await?;
    Ok(Json(value))
}

async fn config_add_console(State(ctx): State<Ctx>, body: Bytes) -> Result<Json<Value>, ApiError> {
    let request: AddConsoleRequest = if body.is_empty() {
        AddConsoleRequest { name: None }
    } else {
        parse_json(&body)?
    };
    let value = run_config_task(&ctx.daemon, move |daemon| {
        let path = daemon.config_path.clone();
        let orchestrator = daemon.orchestrator.clone();
        with_config_lock(&path, || -> Result<(Value, Config), ApiError> {
            let mut config = load_config(&path).map_err(ApiError::from)?;
            let probe = orchestrator.port_probe();
            let mut skipped = Vec::new();
            let console = add_console_in_config(
                &mut config,
                request.name.as_deref(),
                probe.as_ref(),
                |skip| {
                    let note = base_port(skip.index)
                        .and_then(block_for_base)
                        .and_then(|(low, high)| ephemeral_range_note_for_block(low, high))
                        .unwrap_or_default();
                    skipped.push(json!({
                        "index": skip.index,
                        "port": skip.port,
                        "note": note,
                    }));
                },
            )
            .map_err(config_validation_error)?;
            let persist_path = path.clone();
            let applied = orchestrator
                .persist_and_reload_config(config, move |cfg| {
                    write_config_atomic(&persist_path, cfg)?;
                    crate::daemon::maybe_pause_after_config_write();
                    Ok(())
                })
                .map_err(ApiError::from)?;
            Ok((
                json!({
                    "console": {
                        "index": console.index,
                        "name": console.name,
                        "port": console.port,
                    },
                    "skipped": skipped,
                }),
                applied,
            ))
        })
    })
    .await?;
    Ok(Json(value))
}

async fn config_remove_console(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let index = parse_console(&n)?;
    let value = run_config_task(&ctx.daemon, move |daemon| {
        let path = daemon.config_path.clone();
        let orchestrator = daemon.orchestrator.clone();
        with_config_lock(&path, || -> Result<(Value, Config), ApiError> {
            let mut config = load_config(&path).map_err(ApiError::from)?;
            let removed =
                remove_console_from_config(&mut config, index).map_err(config_validation_error)?;
            let persist_path = path.clone();
            let applied = orchestrator
                .persist_and_reload_config(config, move |cfg| {
                    write_config_atomic(&persist_path, cfg)?;
                    crate::daemon::maybe_pause_after_config_write();
                    Ok(())
                })
                .map_err(ApiError::from)?;
            Ok((
                json!({"removed": {
                    "index": removed.index,
                    "name": removed.name,
                    "port": removed.port,
                }}),
                applied,
            ))
        })
    })
    .await?;
    Ok(Json(value))
}

async fn reload_config(State(ctx): State<Ctx>) -> Result<Json<Value>, ApiError> {
    let value = run_config_task(&ctx.daemon, move |daemon| {
        let path = daemon.config_path.clone();
        let orchestrator = daemon.orchestrator.clone();
        let candidate = load_config(&path).map_err(ApiError::from)?;
        let applied = orchestrator
            .reload_config(candidate)
            .map_err(ApiError::from)?;
        Ok((
            json!({
                "reloaded": true,
                "profiles": applied.profiles.len(),
                "consoles": applied.consoles.len(),
            }),
            applied,
        ))
    })
    .await?;
    Ok(Json(value))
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
        Ok(ws) => ws
            .max_message_size(MAX_WS_MESSAGE_BYTES)
            .max_frame_size(MAX_WS_FRAME_BYTES),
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
