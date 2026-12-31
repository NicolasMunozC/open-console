//! HTTP and WebSocket route handlers for the admin and slot sockets.

use crate::api::{slot_error, ApiError};
use crate::config::{load_config, Config};
use crate::console::{
    add_console_in_config, base_port, block_for_base, ephemeral_range_note_for_block,
    remove_console_from_config,
};
use crate::daemon::{
    background_command_timeout, console_name, drop_test_attempt, mutate_test_bookkeeping,
    read_timeout, DaemonState, EventScope, EventSubscription, RequestPriority, TestAttemptPhase,
    MAX_BODY_BYTES,
};
use crate::details::{details_language, details_online};
use crate::error::OcdError;
use crate::images::{resolve_image, ResolvedImage};
use crate::local_game::{
    add_local_game_in_config, clear_local_game_test_reason_in_config, confirm_local_game_in_config,
    local_game_definition_fingerprint, mark_local_game_test_launched_in_config,
    record_local_game_test_result_in_config, remove_local_game_from_config, validate_game_id,
    LocalGameInput,
};
use crate::orchestrator::{
    normalize_stage_and_progress, valid_game_id_token, valid_game_source_token, GameReport,
    GameSource, LaunchOutcome, LiveConsole, Orchestrator, OrchestratorError, PrefixSeedJob,
    RecheckOutcome, ReportedEndReason, ReportedGame,
};
use crate::pairing::{self, PairingError, PairingGate, PairingSlot};
use crate::profile::prepare_profile;
use crate::providers::{GameProvider, GameSummary, ImageKind};
use crate::registry::RegistryError;
use crate::store::{with_config_lock, write_config_atomic};
use axum::body::{Body, Bytes};
use axum::extract::rejection::PathRejection;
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
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Instant;
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};

const MAX_WS_MESSAGE_BYTES: usize = 1024;
const MAX_WS_FRAME_BYTES: usize = 1024;
const RESPONSE_CHUNK_BYTES: usize = 64 * 1024;

struct PermitGuard {
    _slot: Option<OwnedSemaphorePermit>,
}

struct GuardedBody {
    bytes: Bytes,
    offset: usize,
    deadline: Instant,
    _guard: PermitGuard,
}

impl http_body::Body for GuardedBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        if this.offset >= this.bytes.len() {
            return Poll::Ready(None);
        }
        if Instant::now() >= this.deadline {
            return Poll::Ready(Some(Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "response deadline exceeded",
            ))));
        }
        let end = (this.offset + RESPONSE_CHUNK_BYTES).min(this.bytes.len());
        let chunk = this.bytes.slice(this.offset..end);
        this.offset = end;
        Poll::Ready(Some(Ok(http_body::Frame::data(chunk))))
    }

    fn is_end_stream(&self) -> bool {
        self.offset >= self.bytes.len()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact((self.bytes.len() - self.offset) as u64)
    }
}

fn guarded_body(bytes: impl Into<Bytes>, guard: PermitGuard) -> Body {
    Body::new(GuardedBody {
        bytes: bytes.into(),
        offset: 0,
        deadline: Instant::now() + crate::daemon::response_deadline(),
        _guard: guard,
    })
}

async fn acquire_permit(
    semaphore: Arc<Semaphore>,
    message: &'static str,
) -> Result<OwnedSemaphorePermit, ApiError> {
    semaphore
        .acquire_owned()
        .await
        .map_err(|_| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "daemon_not_ready", message))
}

async fn acquire_slot_permit(ctx: &Ctx) -> Result<Option<OwnedSemaphorePermit>, ApiError> {
    match ctx.scope {
        EventScope::Slot(console) => Ok(Some(
            acquire_permit(
                ctx.daemon.slot_request_semaphore(console),
                "slot request limiter is closed",
            )
            .await?,
        )),
        EventScope::Admin => Ok(None),
    }
}

fn invalid_path() -> ApiError {
    ApiError::bad_request("invalid path encoding")
}

#[derive(Clone)]
pub struct Ctx {
    pub daemon: Arc<DaemonState>,
    pub scope: EventScope,
    pairing: Arc<PairingGate>,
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
        pairing: Arc::new(PairingGate::new()),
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
        .route("/consoles/{n}/close-game", post(admin_close_game))
        .route(
            "/consoles/{n}/pairing/requests",
            get(admin_pairing_requests),
        )
        .route("/consoles/{n}/pairing/pin", post(admin_pairing_pin))
        .route(
            "/consoles/{n}/devices",
            get(admin_pairing_devices).delete(admin_pairing_unpair_all),
        )
        .route(
            "/consoles/{n}/devices/{device}",
            delete(admin_pairing_unpair),
        )
        .route("/games", get(games))
        .route("/games/rescan", post(games_rescan))
        .route("/games/{source}/{id}", get(game_detail))
        .route("/games/{source}/{id}/images/{image}", get(game_image))
        .route(
            "/games/local/{id}/test-result",
            post(local_game_test_result),
        )
        .route("/consoles/{n}/games/{id}/test", post(admin_test_launch))
        .route("/config/reload", post(reload_config))
        .route("/config/profiles", post(config_add_profile))
        .route("/config/games", post(config_add_game))
        .route("/config/games/confirm", post(config_confirm_game))
        .route("/config/games/{id}", delete(config_remove_game))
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
        pairing: Arc::new(PairingGate::new()),
    };
    Router::new()
        .route("/profiles", get(slot_profiles))
        .route("/session/profile", post(slot_pick).delete(slot_release))
        .route("/session", get(slot_session))
        .route("/games", get(games))
        .route("/games/{source}/{id}", get(game_detail))
        .route("/games/{source}/{id}/images/{image}", get(game_image))
        .route("/session/launch", post(slot_launch))
        .route("/session/close-game", post(slot_close_game))
        .route("/session/game-state", post(slot_game_state))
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
    from: Option<String>,
    #[serde(default)]
    replace: bool,
    /// PID of the CLI process that asked (internal, so its own shell/cwd
    /// inside the source prefix is not mistaken for a game using it).
    #[serde(default)]
    client_pid: Option<u32>,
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
        "games": listing.games.iter().map(|game| {
            let mut object = json!({
                "name": game.name,
                "source": game.source,
                "id": game.id,
                "size": game.size,
                "in_profile": game.in_profile,
                "pc_has_data": game.pc_has_data,
            });
            if let Some(status) = game.pc_status {
                object["pc_status"] = json!(status.as_str());
                object["pc_candidates"] = json!(game
                    .pc_candidates
                    .iter()
                    .map(|candidate| candidate.to_json())
                    .collect::<Vec<_>>());
            }
            object
        }).collect::<Vec<_>>(),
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
    let game = match source {
        GameSource::Steam => {
            if request.from.is_some() {
                return Err(ApiError::bad_request(
                    "'from' is only valid for local games",
                ));
            }
            let appid = crate::saves::parse_appid(&request.id).map_err(ApiError::from)?;
            appid.to_string()
        }
        GameSource::Local => {
            validate_game_id(&request.id).map_err(|_| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_game_id",
                    "invalid game id",
                )
            })?;
            request.id.clone()
        }
    };
    let from = request.from.map(PathBuf::from);
    let orchestrator = ctx.daemon.orchestrator.clone();
    // Reserve synchronously before handing the copy to the blocking pool so
    // the profile is held from the moment the request is accepted.
    let reservation = orchestrator
        .reserve_import_saves(&profile)
        .map_err(ApiError::from)?;
    ctx.daemon.publish_state();
    let publish_daemon = ctx.daemon.clone();
    let replace = request.replace;
    let client_pid = request.client_pid;
    let joined = tokio::task::spawn_blocking(move || {
        let result =
            orchestrator.run_import_saves(reservation, source, &game, from, replace, client_pid);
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

fn parse_pairing_json<T: for<'de> Deserialize<'de>>(bytes: &Bytes) -> Result<T, ApiError> {
    serde_json::from_slice(bytes)
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_json", "invalid JSON body"))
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
        "local" => Ok(GameSource::Local),
        other => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_game_source",
            format!(
                "unknown game source '{}'",
                crate::text::bounded_echo(other, 32)
            ),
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
    let not_available_reason = match &err {
        OrchestratorError::GameNotAvailableWithReason { reason, .. } => Some(reason.clone()),
        _ => None,
    };
    let not_ready_reason = match &err {
        OrchestratorError::GameNotReady {
            state,
            reason: Some(reason),
            ..
        } if state == "unavailable" => Some(slot_unavailable_reason(reason)),
        _ => None,
    };
    let api = ApiError::from(err);
    if let Some(message) = in_use_message {
        return ApiError { message, ..api };
    }
    if let Some(reason) = not_available_reason {
        return ApiError::new(
            StatusCode::CONFLICT,
            "game_not_available",
            format!("the game is not available in this console: {reason}; restart the console"),
        );
    }
    if let Some(reason) = not_ready_reason {
        return ApiError::new(
            StatusCode::CONFLICT,
            "game_not_ready",
            format!("the game is not ready to launch: {reason}"),
        );
    }
    slot_error(api)
}

fn slot_unavailable_reason(reason: &str) -> String {
    let lower = reason.to_lowercase();
    if lower.contains("game folder does not exist") {
        "the game folder does not exist".to_string()
    } else if lower.contains("game folder is a symlink") || lower.contains("resolves differently") {
        "the game folder changed on disk".to_string()
    } else if lower.contains("game folder is not a directory") {
        "the game folder is not a directory".to_string()
    } else if lower.contains("game exe does not exist") {
        "the game executable does not exist".to_string()
    } else if lower.contains("game exe is not a regular file") {
        "the game executable is not a regular file".to_string()
    } else if lower.contains("game exe is outside") {
        "the game executable is outside the game folder".to_string()
    } else if lower.contains("overlaps") {
        "the game folder overlaps a forbidden path".to_string()
    } else if lower.contains("no proton tool found") {
        "no Proton tool is installed".to_string()
    } else if lower.contains("steam library path is unavailable") {
        "the Steam library is unavailable".to_string()
    } else if let Some(start) = reason.find('\'') {
        if lower.contains("proton tool") {
            if let Some(end) = reason[start + 1..].find('\'') {
                let name = &reason[start + 1..start + 1 + end];
                return format!("the configured Proton tool '{name}' is not available");
            }
        }
        "the game is not ready to launch".to_string()
    } else {
        "the game is not ready to launch".to_string()
    }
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
    let warnings = run_orchestrator(
        &ctx.daemon,
        console,
        false,
        RequestPriority::AdminLifecycle,
        move |orch| orch.start_console_with_warnings(console),
    )
    .await?;
    Ok(Json(
        json!({"console": console, "running": true, "warnings": warnings}),
    ))
}

async fn admin_stop(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let console = parse_console(&n)?;
    let cancelled = ctx.daemon.cancel_starting_test_attempts_for_console(
        console,
        &format!("console {console} stop requested during the test launch"),
    );
    let daemon = ctx.daemon.clone();
    let task = tokio::spawn(async move {
        let result = run_orchestrator(
            &daemon,
            console,
            false,
            RequestPriority::AdminLifecycle,
            move |orch| {
                orch.stop_console(console)?;
                Ok(())
            },
        )
        .await;
        match &result {
            Ok(()) => daemon.finalize_test_attempt_cancellations(
                &cancelled,
                &format!("console {console} was stopped during the test launch"),
            ),
            Err(err) => daemon.finalize_test_attempt_cancellations(
                &cancelled,
                &format!(
                    "console {console} stop failed during the test launch: {}",
                    err.message
                ),
            ),
        }
        result
    });
    match task.await {
        Ok(result) => result?,
        Err(_) => {
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "console stop task failed",
            ))
        }
    }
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

fn safe_prefix_failure_message(err: &crate::saves::SavesError) -> String {
    use crate::saves::SavesError;
    match err {
        SavesError::InsufficientSpace { .. } => {
            "not enough free space to prepare the game prefix".to_string()
        }
        SavesError::PrefixInUse { .. } | SavesError::PrefixInUseLaunch { .. } => {
            "the game is running on the PC with the same prefix; close it first".to_string()
        }
        SavesError::PcSavesMissing { .. } => "the PC prefix for the game is missing".to_string(),
        _ => "could not prepare the game prefix".to_string(),
    }
}

struct PrefixSeedGuard {
    orchestrator: Arc<Orchestrator>,
    job: PrefixSeedJob,
    armed: bool,
}

impl PrefixSeedGuard {
    fn new(orchestrator: Arc<Orchestrator>, job: PrefixSeedJob) -> Self {
        Self {
            orchestrator,
            job,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PrefixSeedGuard {
    fn drop(&mut self) {
        if self.armed {
            self.orchestrator.finish_prefix_seed_copy(&self.job);
            self.orchestrator.abandon_prefix_launch(&self.job);
        }
    }
}

async fn seed_and_finish_prefix(
    daemon: Arc<DaemonState>,
    job: PrefixSeedJob,
) -> Result<(), OrchestratorError> {
    let mut guard = PrefixSeedGuard::new(daemon.orchestrator.clone(), job.clone());
    let job_for_seed = job.clone();
    let cancel = job.cancel.clone();
    let seed = tokio::task::spawn_blocking(move || {
        let cancelled = || cancel.load(Ordering::SeqCst);
        crate::saves::seed_prefix_for_game(
            &job_for_seed.data_dir,
            &job_for_seed.profile,
            &job_for_seed.id,
            &job_for_seed.pc_prefix,
            &job_for_seed.relative_dir,
            None,
            Some(&cancelled),
        )
    })
    .await;
    daemon.orchestrator.mark_prefix_seed_finishing(&job);
    let seed_result = match seed {
        Ok(result) => result,
        Err(_) => Err(crate::saves::SavesError::Io {
            context: "prefix preparation task failed".to_string(),
            message: "task join error".to_string(),
        }),
    };
    let orchestrator = daemon.orchestrator.clone();
    let job_for_result = job.clone();
    let result = tokio::task::spawn_blocking(move || match seed_result {
        Ok(_) => orchestrator.finish_prefix_launch(&job_for_result),
        Err(crate::saves::SavesError::Cancelled) => {
            orchestrator.abandon_prefix_launch(&job_for_result);
            Err(OrchestratorError::Saves(
                crate::saves::SavesError::Cancelled,
            ))
        }
        Err(err) => {
            let safe = safe_prefix_failure_message(&err);
            orchestrator.fail_prefix_launch(&job_for_result, &safe);
            Err(OrchestratorError::Saves(err))
        }
    })
    .await;
    daemon.orchestrator.finish_prefix_seed_copy(&job);
    daemon.publish_state();
    match result {
        Ok(result) => {
            guard.disarm();
            result
        }
        Err(_) => Err(OrchestratorError::Saves(crate::saves::SavesError::Io {
            context: "prefix preparation task failed".to_string(),
            message: "task join error".to_string(),
        })),
    }
}

fn spawn_prefix_launch_on(
    handle: &tokio::runtime::Handle,
    daemon: Arc<DaemonState>,
    job: PrefixSeedJob,
) {
    handle.spawn(async move {
        let _ = seed_and_finish_prefix(daemon, job).await;
    });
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
    if source == GameSource::Local {
        validate_game_id(&request.id).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_game_id",
                format!(
                    "invalid game id '{}'",
                    crate::text::bounded_echo(&request.id, 32)
                ),
            )
        })?;
    }
    let id = request.id.clone();
    if let Some(err) = ctx.daemon.orchestrator.closing_game_error(console) {
        return Err(ApiError::from(err));
    }
    let handle = tokio::runtime::Handle::current();
    let daemon = ctx.daemon.clone();
    run_orchestrator(
        &ctx.daemon,
        console,
        false,
        RequestPriority::User,
        move |orch| match orch.launch(console, source, &id)? {
            LaunchOutcome::Preparing(job) => {
                spawn_prefix_launch_on(&handle, daemon, job);
                Ok(())
            }
            _ => Ok(()),
        },
    )
    .await?;
    Ok(Json(json!({
        "console": console,
        "launched": {"source": request.source, "id": request.id}
    })))
}

fn close_game_json(
    console: u32,
    report: &crate::orchestrator::GameCloseReport,
    admin: bool,
) -> Value {
    if admin {
        json!({
            "console": console,
            "source": report.source,
            "id": report.id,
            "outcome": report.outcome,
            "message": report.message,
        })
    } else {
        json!({
            "source": report.source,
            "id": report.id,
            "outcome": report.outcome,
            "message": report.message,
        })
    }
}

async fn admin_close_game(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let console = parse_console(&n)?;
    let report = run_orchestrator(
        &ctx.daemon,
        console,
        false,
        RequestPriority::User,
        move |orch| orch.close_game(console),
    )
    .await?;
    Ok(Json(close_game_json(console, &report, true)))
}

async fn slot_close_game(State(ctx): State<Ctx>) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let EventScope::Slot(console) = ctx.scope else {
        return Err(ApiError::not_found("route not found"));
    };
    let report = run_orchestrator(
        &ctx.daemon,
        console,
        true,
        RequestPriority::User,
        move |orch| orch.close_game(console),
    )
    .await?;
    Ok(Json(close_game_json(console, &report, false)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GameStateReportRequest {
    source: String,
    id: String,
    state: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    attention: Option<bool>,
    /// Optional stage/progress (T11): invalid values are dropped, never a 400.
    #[serde(default)]
    stage: Option<Value>,
    #[serde(default)]
    progress: Option<Value>,
}

async fn slot_game_state(State(ctx): State<Ctx>, body: Bytes) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let EventScope::Slot(console) = ctx.scope else {
        return Err(ApiError::not_found("route not found"));
    };
    let request: GameStateReportRequest = parse_json(&body)?;
    if !valid_game_source_token(&request.source) {
        return Err(ApiError::bad_request("invalid game source"));
    }
    if !valid_game_id_token(&request.id) {
        return Err(ApiError::bad_request("invalid game id"));
    }
    if request
        .message
        .as_deref()
        .is_some_and(|message| message.len() > 512)
    {
        return Err(ApiError::bad_request("game report message is too long"));
    }
    let state = match request.state.as_str() {
        "opening" | "running" | "closing" => {
            if request.reason.is_some() || request.message.is_some() {
                return Err(ApiError::bad_request(
                    "reason and message are only valid for ended reports",
                ));
            }
            match request.state.as_str() {
                "opening" => ReportedGame::Opening,
                "running" => ReportedGame::Running,
                _ => ReportedGame::Closing,
            }
        }
        "ended" => {
            if request.attention.is_some() {
                return Err(ApiError::bad_request(
                    "attention is only valid for non-ended reports",
                ));
            }
            let reason = match request.reason.as_deref() {
                Some("exited") => ReportedEndReason::Exited,
                Some("failed") => ReportedEndReason::Failed,
                Some(other) => {
                    return Err(ApiError::bad_request(format!(
                        "invalid end reason '{other}'"
                    )))
                }
                None => return Err(ApiError::bad_request("ended reports require a reason")),
            };
            if request.message.is_some() && !matches!(reason, ReportedEndReason::Failed) {
                return Err(ApiError::bad_request(
                    "only failed reports may carry a message",
                ));
            }
            ReportedGame::Ended {
                reason,
                message: request.message,
            }
        }
        other => {
            return Err(ApiError::bad_request(format!(
                "invalid game state '{other}'"
            )))
        }
    };
    let (stage, progress) = if matches!(state, ReportedGame::Ended { .. }) {
        (None, None)
    } else {
        normalize_stage_and_progress(request.stage.as_ref(), request.progress.as_ref())
    };
    let report = GameReport {
        source: request.source,
        id: request.id,
        state,
        attention: request.attention.unwrap_or(false),
        stage,
        progress,
    };
    let report_source = report.source.clone();
    let report_id = report.id.clone();
    let report_ended = matches!(report.state, ReportedGame::Ended { .. });
    let changed = ctx
        .daemon
        .orchestrator
        .apply_game_report(console, report)
        .map_err(ApiError::from)?;
    if !changed && report_ended && report_source == "local" {
        let starting_attempt = {
            let attempts = ctx
                .daemon
                .test_attempts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match attempts.get(&report_id) {
                Some(attempt) if attempt.phase == TestAttemptPhase::Starting => Some(attempt.id),
                _ => None,
            }
        };
        if let Some(attempt_id) = starting_attempt {
            let daemon = ctx.daemon.clone();
            let id = report_id.clone();
            tokio::task::spawn_blocking(move || {
                let (_, marker_cleared) = drop_test_attempt(&daemon, &id, Some(attempt_id));
                if marker_cleared {
                    daemon.publish_games_changed("local", &id);
                }
            });
        }
    }
    Ok(Json(json!({"ok": true, "changed": changed})))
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
    if source == GameSource::Local {
        validate_game_id(&request.id).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_game_id",
                format!(
                    "invalid game id '{}'",
                    crate::text::bounded_echo(&request.id, 32)
                ),
            )
        })?;
    }
    let id = request.id.clone();
    if let Some(err) = ctx.daemon.orchestrator.closing_game_error(console) {
        return Err(slot_orchestrator_error(&ctx.daemon, console, err));
    }
    let handle = tokio::runtime::Handle::current();
    let daemon = ctx.daemon.clone();
    run_orchestrator(
        &ctx.daemon,
        console,
        true,
        RequestPriority::User,
        move |orch| match orch.launch(console, source, &id)? {
            LaunchOutcome::Preparing(job) => {
                spawn_prefix_launch_on(&handle, daemon, job);
                Ok(())
            }
            _ => Ok(()),
        },
    )
    .await?;
    Ok(Json(json!({
        "launched": {"source": request.source, "id": request.id}
    })))
}

fn listing_response(body: Bytes) -> Response {
    let mut response = Response::new(Body::from(body));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

async fn games(State(ctx): State<Ctx>) -> Result<Response, ApiError> {
    ensure_ready(&ctx)?;
    let body = if matches!(ctx.scope, EventScope::Slot(_)) {
        ctx.daemon
            .games_cache
            .get_listing(ctx.daemon.orchestrator.clone())
            .await
            .map_err(|message| library_error(&ctx, message))?
            .slot_body
    } else {
        ctx.daemon
            .games_cache
            .get(ctx.daemon.orchestrator.clone())
            .await
            .map_err(|message| library_error(&ctx, message))?
    };
    Ok(listing_response(body))
}

async fn games_rescan(State(ctx): State<Ctx>) -> Result<Response, ApiError> {
    ensure_ready(&ctx)?;
    let body = ctx
        .daemon
        .games_cache
        .rescan(ctx.daemon.orchestrator.clone())
        .await
        .map_err(|message| library_error(&ctx, message))?
        .body;
    Ok(listing_response(body))
}

fn library_error(ctx: &Ctx, message: String) -> ApiError {
    let slot = matches!(ctx.scope, EventScope::Slot(_));
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "library_unavailable",
        if slot {
            "game library is not available".to_string()
        } else {
            message
        },
    )
}

fn game_not_found(source: &str, id: &str) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "game_not_found",
        format!("game '{source}:{id}' not found"),
    )
}

fn image_not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "image_not_found", "image not found")
}

fn parse_game_provider(
    ctx: &Ctx,
    source: &str,
    id: &str,
) -> Result<(std::sync::Arc<dyn GameProvider>, String), ApiError> {
    let provider = ctx.daemon.registry.provider(source).ok_or_else(|| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_game_source",
            format!(
                "unknown game source '{}'",
                crate::text::bounded_echo(source, 32)
            ),
        )
    })?;
    let canonical = provider
        .normalize_id(id)
        .map_err(|message| ApiError::new(StatusCode::BAD_REQUEST, "invalid_game_id", message))?;
    Ok((provider, canonical))
}

async fn find_listed_game(
    ctx: &Ctx,
    provider: &std::sync::Arc<dyn GameProvider>,
    source: &str,
    id: &str,
) -> Result<GameSummary, ApiError> {
    let listing = ctx
        .daemon
        .games_cache
        .get_listing(ctx.daemon.orchestrator.clone())
        .await
        .map_err(|message| library_error(ctx, message))?;
    let found = listing
        .games
        .iter()
        .find(|game| game.source == source && game.id == id)
        .cloned()
        .ok_or_else(|| game_not_found(provider.source(), id))?;
    if matches!(ctx.scope, EventScope::Slot(_)) && found.state != "ready" {
        return Err(game_not_found(provider.source(), id));
    }
    Ok(found)
}

async fn game_detail(
    State(ctx): State<Ctx>,
    path: Result<AxumPath<(String, String)>, PathRejection>,
) -> Result<Response, ApiError> {
    ensure_ready(&ctx)?;
    let AxumPath((source, id)) = path.map_err(|_| invalid_path())?;
    let slot_permit = acquire_slot_permit(&ctx).await?;
    let (provider, canonical_id) = parse_game_provider(&ctx, &source, &id)?;
    let canonical_source = provider.source().to_string();
    let summary = find_listed_game(&ctx, &provider, &canonical_source, &canonical_id).await?;
    let config = ctx.daemon.orchestrator.config_snapshot();
    let data_dir = ctx.daemon.orchestrator.data_dir();
    let language = details_language(&config);
    let online = details_online(&config);
    let details = ctx.daemon.details.clone();
    let provider_task = provider.clone();
    let source_task = canonical_source.clone();
    let id_task = canonical_id.clone();
    let language_task = language.clone();
    let admin_scope = matches!(ctx.scope, EventScope::Admin);
    let ((detail, needs_fetch), permits) = tokio::task::spawn_blocking(move || {
        let permits = PermitGuard { _slot: slot_permit };
        let mut images = serde_json::Map::new();
        for kind in [ImageKind::Cover, ImageKind::Wide, ImageKind::Logo] {
            if resolve_image(
                provider_task.as_ref(),
                &config,
                &data_dir,
                &source_task,
                &id_task,
                kind,
            )
            .is_some()
            {
                images.insert(
                    kind.as_str().to_string(),
                    Value::String(format!(
                        "/games/{source_task}/{id_task}/images/{}",
                        kind.as_str()
                    )),
                );
            }
        }
        let lookup = details.lookup(&source_task, &id_task, &language_task);
        let needs_fetch = lookup.needs_fetch();
        let mut object = serde_json::Map::new();
        object.insert("source".to_string(), Value::String(summary.source));
        object.insert("id".to_string(), Value::String(summary.id));
        object.insert("name".to_string(), Value::String(summary.name));
        object.insert(
            "fully_installed".to_string(),
            Value::Bool(summary.fully_installed),
        );
        object.insert("state".to_string(), Value::String(summary.state.clone()));
        object.insert(
            "reason".to_string(),
            match &summary.reason {
                Some(reason) => Value::String(reason.clone()),
                None => Value::Null,
            },
        );
        if admin_scope {
            if let Some(dir) = &summary.dir {
                object.insert("dir".to_string(), Value::String(dir.display().to_string()));
            }
            if let Some(exe) = &summary.exe {
                object.insert("exe".to_string(), Value::String(exe.clone()));
            }
            if let Some(proton) = &summary.proton {
                object.insert("proton".to_string(), Value::String(proton.clone()));
            }
            if let Some(args) = &summary.args {
                object.insert(
                    "args".to_string(),
                    Value::Array(args.iter().cloned().map(Value::String).collect()),
                );
            }
            if let Some(no_conhost) = summary.no_conhost {
                object.insert("no_conhost".to_string(), Value::Bool(no_conhost));
            }
            if summary.prefix_installed == Some(true) {
                object.insert("prefix_installed".to_string(), Value::Bool(true));
            }
            if let Some(proton_default) = summary.proton_default {
                object.insert("proton_default".to_string(), Value::Bool(proton_default));
            }
            if summary.detected {
                object.insert("detected".to_string(), Value::Bool(true));
            }
        }
        if let Some(text) = lookup.text() {
            if let Some(description) = text.description.filter(|value| !value.is_empty()) {
                object.insert("description".to_string(), Value::String(description));
            }
            if !text.genres.is_empty() {
                object.insert(
                    "genres".to_string(),
                    Value::Array(
                        text.genres
                            .into_iter()
                            .filter(|value| !value.is_empty())
                            .map(Value::String)
                            .collect(),
                    ),
                );
            }
            if let Some(developer) = text.developer.filter(|value| !value.is_empty()) {
                object.insert("developer".to_string(), Value::String(developer));
            }
        }
        object.insert("images".to_string(), Value::Object(images));
        ((Value::Object(object), needs_fetch), permits)
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "game detail task failed",
        )
    })?;
    if needs_fetch && online {
        ctx.daemon
            .details
            .request_fetch(&ctx.daemon, &canonical_source, &canonical_id, &language);
    }
    let bytes = serde_json::to_vec(&detail).map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "game detail serialization failed",
        )
    })?;
    let mut response = Response::new(guarded_body(bytes, permits));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Ok(response)
}
fn etag_matches(header_value: &str, etag: &str) -> bool {
    header_value.split(',').any(|candidate| {
        let candidate = candidate.trim();
        candidate == "*" || candidate == etag || candidate.strip_prefix("W/") == Some(etag)
    })
}

async fn game_image(
    State(ctx): State<Ctx>,
    path: Result<AxumPath<(String, String, String)>, PathRejection>,
    headers: axum::http::HeaderMap,
) -> Result<Response, ApiError> {
    ensure_ready(&ctx)?;
    let AxumPath((source, id, image)) = path.map_err(|_| invalid_path())?;
    let slot_permit = acquire_slot_permit(&ctx).await?;
    let (provider, canonical_id) = parse_game_provider(&ctx, &source, &id)?;
    let canonical_source = provider.source().to_string();
    let _ = find_listed_game(&ctx, &provider, &canonical_source, &canonical_id).await?;
    let kind = ImageKind::parse(&image).ok_or_else(image_not_found)?;
    let config = ctx.daemon.orchestrator.config_snapshot();
    let data_dir = ctx.daemon.orchestrator.data_dir();
    let provider_task = provider.clone();
    let source_task = canonical_source;
    let id_task = canonical_id;
    let (resolved, permits) = tokio::task::spawn_blocking(move || {
        let permits = PermitGuard { _slot: slot_permit };
        let resolved = resolve_image(
            provider_task.as_ref(),
            &config,
            &data_dir,
            &source_task,
            &id_task,
            kind,
        );
        (resolved, permits)
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "image task failed",
        )
    })?;
    let Some(image) = resolved else {
        drop(permits);
        return Err(image_not_found());
    };
    let ResolvedImage {
        bytes,
        content_type,
        etag: etag_value,
    } = image;
    let etag = HeaderValue::from_str(&etag_value).map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "invalid image validator",
        )
    })?;
    if let Some(value) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
    {
        if etag_matches(value, &etag_value) {
            let mut response = Response::new(guarded_body(Bytes::new(), permits));
            *response.status_mut() = StatusCode::NOT_MODIFIED;
            response.headers_mut().insert(header::ETAG, etag);
            return Ok(response);
        }
    }
    let mut response = Response::new(guarded_body(bytes, permits));
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response.headers_mut().insert(header::ETAG, etag);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(response)
}
async fn limit_slot_requests(State(ctx): State<Ctx>, request: Request, next: Next) -> Response {
    let EventScope::Slot(console) = ctx.scope else {
        return next.run(request).await;
    };
    // Game detail and image handlers acquire and carry the permit themselves
    // so it stays with the blocking work and the response body.
    if request.uri().path().starts_with("/games/") {
        return next.run(request).await;
    }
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
            daemon.sync_test_attempts_with_config();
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
        OcdError::Failure(_)
            if message.starts_with("game ") && message.ends_with(" does not exist") =>
        {
            ApiError::new(StatusCode::NOT_FOUND, "game_not_found", message)
        }
        OcdError::Failure(_)
            if message.starts_with("game ") && message.ends_with(" is not pending") =>
        {
            ApiError::new(StatusCode::CONFLICT, "game_not_pending", message)
        }
        OcdError::Failure(_) if message.contains("has no test launch to report") => {
            ApiError::new(StatusCode::CONFLICT, "test_not_started", message)
        }
        OcdError::Failure(_)
            if message.starts_with("game ") && message.contains(" is unavailable:") =>
        {
            ApiError::new(StatusCode::CONFLICT, "game_not_ready", message)
        }
        OcdError::Failure(_) => ApiError::new(StatusCode::BAD_REQUEST, "invalid_config", message),
    }
}

#[derive(Deserialize)]
struct AddProfileRequest {
    id: String,
    name: String,
    #[serde(default)]
    home: Option<String>,
}

#[derive(Deserialize)]
struct AddGameRequest {
    id: String,
    name: String,
    dir: String,
    exe: String,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    proton: Option<String>,
    #[serde(default)]
    no_conhost: Option<bool>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    edit: bool,
}

async fn config_add_game(State(ctx): State<Ctx>, body: Bytes) -> Result<Json<Value>, ApiError> {
    let request: AddGameRequest = parse_json(&body)?;
    if request.from.is_some() {
        return Err(ApiError::bad_request(
            "from is only valid when confirming a detected game",
        ));
    }
    if request.edit {
        return Err(ApiError::bad_request(
            "edit is only valid when confirming a game",
        ));
    }
    let input = LocalGameInput {
        id: request.id.clone(),
        name: request.name.clone(),
        dir: request.dir.clone(),
        exe: request.exe.clone(),
        args: Some(request.args.clone().unwrap_or_default()),
        proton: request.proton.clone(),
        no_conhost: Some(request.no_conhost.unwrap_or(false)),
        from: None,
        edit: false,
    };
    let value = run_config_task(&ctx.daemon, move |daemon| {
        let path = daemon.config_path.clone();
        let orchestrator = daemon.orchestrator.clone();
        with_config_lock(&path, || -> Result<(Value, Config), ApiError> {
            let mut config = load_config(&path).map_err(ApiError::from)?;
            let game =
                add_local_game_in_config(&mut config, &input).map_err(config_validation_error)?;
            let persist_path = path.clone();
            let applied = orchestrator
                .persist_and_reload_config(config, move |cfg| {
                    write_config_atomic(&persist_path, cfg)?;
                    crate::daemon::maybe_pause_after_config_write();
                    Ok(())
                })
                .map_err(ApiError::from)?;
            Ok((
                json!({"game": {"id": game.id, "name": game.name, "state": "ready"}}),
                applied,
            ))
        })
    })
    .await?;
    ctx.daemon.publish_games_changed("local", &request.id);
    Ok(Json(value))
}

async fn config_confirm_game(State(ctx): State<Ctx>, body: Bytes) -> Result<Json<Value>, ApiError> {
    let request: AddGameRequest = parse_json(&body)?;
    let id = request.id.clone();
    let id_task = id.clone();
    let edit = request.edit;
    let input = LocalGameInput {
        id: request.id.clone(),
        name: request.name.clone(),
        dir: request.dir.clone(),
        exe: request.exe.clone(),
        args: request.args.clone(),
        proton: request.proton.clone(),
        no_conhost: request.no_conhost,
        from: request.from.clone(),
        edit,
    };
    let value = run_config_task(&ctx.daemon, move |daemon| {
        let attempts_guard = if edit {
            Some(
                daemon
                    .test_attempts
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            )
        } else {
            None
        };
        if edit {
            if let Some(guard) = &attempts_guard {
                if guard.get(&id_task).is_some() {
                    return Err(test_in_progress(&id_task));
                }
            }
            if daemon.orchestrator.tracks_game("local", &id_task) {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "game_running",
                    format!("game '{id_task}' is already running; close it first"),
                ));
            }
        }
        let path = daemon.config_path.clone();
        let orchestrator = daemon.orchestrator.clone();
        with_config_lock(&path, || -> Result<(Value, Config), ApiError> {
            if edit {
                if let Some(guard) = &attempts_guard {
                    if guard.get(&id_task).is_some() {
                        return Err(test_in_progress(&id_task));
                    }
                }
                if daemon.orchestrator.tracks_game("local", &id_task) {
                    return Err(ApiError::new(
                        StatusCode::CONFLICT,
                        "game_running",
                        format!("game '{id_task}' is already running; close it first"),
                    ));
                }
            }
            let mut config = load_config(&path).map_err(ApiError::from)?;
            let outcome = confirm_local_game_in_config(&mut config, &input)
                .map_err(config_validation_error)?;
            let unchanged = outcome.unchanged;
            let hint = outcome.hint_message();
            let hinted = outcome.hints.clone();
            let linked_shortcut = outcome.linked_shortcut.clone();
            let warning = outcome.warning.clone();
            let game = outcome.game;
            let applied = if unchanged {
                config
            } else {
                let persist_path = path.clone();
                let persist = move |cfg: &Config| {
                    write_config_atomic(&persist_path, cfg)?;
                    crate::daemon::maybe_pause_after_config_write();
                    Ok(())
                };
                if edit {
                    orchestrator
                        .persist_and_reload_config_editing_game(config, &game.id, persist)
                        .map_err(ApiError::from)?
                } else {
                    orchestrator
                        .persist_and_reload_config(config, persist)
                        .map_err(ApiError::from)?
                }
            };
            let mut response = json!({
                "game": {"id": game.id, "name": game.name, "state": game.state.as_str()},
                "linked_shortcut": linked_shortcut,
            });
            if edit {
                response["unchanged"] = json!(unchanged);
            }
            if let Some(hint) = hint {
                response["hint"] = json!(hint);
                response["link_hint"] = json!({
                    "shortcuts": hinted.iter().map(|hint| json!({"id": hint.id, "name": hint.name})).collect::<Vec<_>>(),
                    "message": hint,
                });
            }
            if let Some(warning) = warning {
                response["warning"] = json!(warning);
            }
            Ok((response, applied))
        })
    })
    .await?;
    if value.get("unchanged").and_then(Value::as_bool) != Some(true) {
        ctx.daemon.publish_games_changed("local", &id);
    }
    Ok(Json(value))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestResultRequest {
    worked: bool,
    #[serde(default)]
    reason: Option<String>,
}

async fn local_game_test_result(
    State(ctx): State<Ctx>,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    validate_game_id(&id)
        .map_err(|message| ApiError::new(StatusCode::BAD_REQUEST, "invalid_game_id", message))?;
    let request: TestResultRequest = parse_json(&body)?;
    if request.worked && request.reason.is_some() {
        return Err(ApiError::bad_request(
            "reason is only valid when worked is false",
        ));
    }
    let daemon = ctx.daemon.clone();
    let id_task = id.clone();
    let value = tokio::task::spawn_blocking(move || -> Result<Json<Value>, ApiError> {
        let mut attempts = daemon
            .test_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (_, updated) = mutate_test_bookkeeping::<_, ApiError>(&daemon, &id_task, |config| {
            if let Some(game_config) = config.games.iter().find(|game| game.id == id_task) {
                if game_config.state == crate::config::LocalGameState::Pending {
                    let Some(attempt) = attempts.get(&id_task) else {
                        return Err(config_validation_error(OcdError::failure(format!(
                            "game '{id_task}' has no test launch to report; run 'ocd game test' first"
                        ))));
                    };
                    match attempt.phase {
                        TestAttemptPhase::Starting => {
                            return Err(ApiError::new(
                                StatusCode::CONFLICT,
                                "test_not_started",
                                format!(
                                    "game '{id_task}' test launch is still starting; wait for it to start before reporting a result"
                                ),
                            ));
                        }
                        TestAttemptPhase::Launched => {
                            let current_definition =
                                local_game_definition_fingerprint(config, game_config);
                            if attempt.definition != current_definition
                                || !game_config.test_launched
                                || game_config.test_definition.as_deref()
                                    != Some(current_definition.as_str())
                            {
                                return Err(config_validation_error(OcdError::failure(format!(
                                    "game '{id_task}' has no test launch to report for its current definition; run 'ocd game test' first"
                                ))));
                            }
                        }
                    }
                }
            }
            record_local_game_test_result_in_config(
                config,
                &id_task,
                request.worked,
                request.reason.clone(),
            )
            .map_err(config_validation_error)?;
            Ok(true)
        })?;
        attempts.remove(&id_task, None);
        let Some(game) = updated else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "game_not_found",
                format!("game '{id_task}' does not exist"),
            ));
        };
        Ok(Json(json!({"game": {
            "id": game.id,
            "name": game.name,
            "state": game.state.as_str(),
            "reason": game.reason,
        }})))
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "test result task failed",
        )
    })??;
    ctx.daemon.publish_games_changed("local", &id);
    ctx.daemon.publish_state();
    Ok(value)
}

fn test_in_progress(id: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "test_in_progress",
        format!(
            "game '{id}' already has a test launch in progress; report its result with game test-ok or game test-fail first"
        ),
    )
}

async fn promote_test_attempt(
    daemon: Arc<DaemonState>,
    id: String,
    attempt_id: u64,
) -> Result<bool, ApiError> {
    tokio::task::spawn_blocking(move || -> Result<bool, ApiError> {
        let mut attempts = daemon
            .test_attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(current) = attempts.get(&id).cloned() else {
            return Ok(false);
        };
        if current.id != attempt_id || current.phase != TestAttemptPhase::Starting {
            return Ok(false);
        }
        let result = mutate_test_bookkeeping::<_, OcdError>(&daemon, &id, |config| {
            let Some(game) = config.games.iter().find(|game| game.id == id) else {
                return Ok(false);
            };
            let current_definition = local_game_definition_fingerprint(config, game);
            if game.state != crate::config::LocalGameState::Pending
                || current_definition != current.definition
            {
                return Ok(false);
            }
            mark_local_game_test_launched_in_config(config, &id)?;
            let _ = clear_local_game_test_reason_in_config(config, &id);
            Ok(true)
        });
        match result {
            Ok((true, _)) => {
                attempts.promote(&id, attempt_id, &current.definition);
                Ok(true)
            }
            Ok((false, _)) => {
                attempts.remove(&id, Some(attempt_id));
                Ok(false)
            }
            Err(err) => {
                attempts.remove(&id, Some(attempt_id));
                Err(ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "config_write_failed",
                    format!("game '{id}' opened but the test launch could not be recorded: {err}"),
                ))
            }
        }
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "test launch recording task failed",
        )
    })?
}

enum TestSetup {
    Launched,
    InProgress,
    Preparing(PrefixSeedJob),
}

async fn drop_test_attempt_async(
    daemon: Arc<DaemonState>,
    id: String,
    attempt_id: Option<u64>,
) -> bool {
    tokio::task::spawn_blocking(move || drop_test_attempt(&daemon, &id, attempt_id).1)
        .await
        .unwrap_or(false)
}

async fn run_admin_test_launch_task(
    daemon: Arc<DaemonState>,
    console: u32,
    id: String,
    profile: String,
    _test_guard: OwnedMutexGuard<()>,
) -> Result<Json<Value>, ApiError> {
    if daemon
        .test_attempts
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&id)
        .is_some()
    {
        return Err(test_in_progress(&id));
    }
    let attempt_slot = Arc::new(std::sync::Mutex::new(None::<u64>));
    let slot_for_op = attempt_slot.clone();
    let daemon_for_register = daemon.clone();
    let id_for_op = id.clone();
    let profile_for_op = profile.clone();
    let setup = run_orchestrator(
        &daemon,
        console,
        false,
        RequestPriority::User,
        move |orch| {
            let needs_pick = orch.prepare_test_launch(console, &id_for_op, &profile_for_op)?;
            let config = orch.config_snapshot();
            let Some(game) = config.games.iter().find(|game| game.id == id_for_op) else {
                return Err(OrchestratorError::GameNotFound {
                    source: "local".to_string(),
                    id: id_for_op,
                });
            };
            let definition = local_game_definition_fingerprint(&config, game);
            let attempt_id = match daemon_for_register
                .test_attempts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .begin(&id_for_op, definition, console)
            {
                Ok(attempt_id) => attempt_id,
                Err(()) => return Ok(TestSetup::InProgress),
            };
            *slot_for_op
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(attempt_id);
            if needs_pick {
                orch.pick(
                    console,
                    &profile_for_op,
                    crate::registry::LibraryAccess::Play,
                )?;
            }
            match orch.launch_for_test(console, &id_for_op)? {
                LaunchOutcome::Launched => Ok(TestSetup::Launched),
                LaunchOutcome::Preparing(job) => Ok(TestSetup::Preparing(job)),
                LaunchOutcome::AlreadyPreparing => Ok(TestSetup::InProgress),
            }
        },
    )
    .await;
    let attempt_id = *attempt_slot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match setup {
        Ok(TestSetup::InProgress) => Err(test_in_progress(&id)),
        Ok(TestSetup::Preparing(job)) => {
            if let Err(err) = seed_and_finish_prefix(daemon.clone(), job).await {
                if let Some(attempt_id) = attempt_id {
                    daemon.discard_test_attempt_cancellation(attempt_id);
                }
                let marker_cleared =
                    drop_test_attempt_async(daemon.clone(), id.clone(), attempt_id).await;
                if marker_cleared {
                    daemon.publish_games_changed("local", &id);
                }
                return Err(ApiError::from(err));
            }
            if let Some(attempt_id) = attempt_id {
                match promote_test_attempt(daemon.clone(), id.clone(), attempt_id).await {
                    Ok(true) => daemon.publish_games_changed("local", &id),
                    Ok(false) => {
                        let reason = {
                            let daemon = daemon.clone();
                            tokio::task::spawn_blocking(move || {
                                daemon.wait_test_attempt_cancellation(attempt_id)
                            })
                            .await
                            .unwrap_or_else(|_| {
                                "the test launch ended before it could be recorded".to_string()
                            })
                        };
                        let marker_cleared =
                            drop_test_attempt_async(daemon.clone(), id.clone(), Some(attempt_id))
                                .await;
                        if marker_cleared {
                            daemon.publish_games_changed("local", &id);
                        }
                        return Err(ApiError::new(
                            StatusCode::CONFLICT,
                            "test_not_started",
                            format!(
                                "game '{id}' opened but the test launch could not be recorded: {reason}"
                            ),
                        ));
                    }
                    Err(err) => {
                        let marker_cleared =
                            drop_test_attempt_async(daemon.clone(), id.clone(), Some(attempt_id))
                                .await;
                        if marker_cleared {
                            daemon.publish_games_changed("local", &id);
                        }
                        return Err(err);
                    }
                }
            }
            Ok(Json(json!({
                "console": console,
                "test_launch": {"source": "local", "id": id, "profile": profile},
            })))
        }
        Ok(TestSetup::Launched) => {
            if let Some(attempt_id) = attempt_id {
                match promote_test_attempt(daemon.clone(), id.clone(), attempt_id).await {
                    Ok(true) => daemon.publish_games_changed("local", &id),
                    Ok(false) => {
                        let reason = {
                            let daemon = daemon.clone();
                            tokio::task::spawn_blocking(move || {
                                daemon.wait_test_attempt_cancellation(attempt_id)
                            })
                            .await
                            .unwrap_or_else(|_| {
                                "the test launch ended before it could be recorded".to_string()
                            })
                        };
                        let marker_cleared =
                            drop_test_attempt_async(daemon.clone(), id.clone(), Some(attempt_id))
                                .await;
                        if marker_cleared {
                            daemon.publish_games_changed("local", &id);
                        }
                        return Err(ApiError::new(
                            StatusCode::CONFLICT,
                            "test_not_started",
                            format!(
                                "game '{id}' opened but the test launch could not be recorded: {reason}"
                            ),
                        ));
                    }
                    Err(err) => {
                        let marker_cleared =
                            drop_test_attempt_async(daemon.clone(), id.clone(), Some(attempt_id))
                                .await;
                        if marker_cleared {
                            daemon.publish_games_changed("local", &id);
                        }
                        return Err(err);
                    }
                }
            }
            Ok(Json(json!({
                "console": console,
                "test_launch": {"source": "local", "id": id, "profile": profile},
            })))
        }
        Err(err) => {
            if let Some(attempt_id) = attempt_id {
                daemon.discard_test_attempt_cancellation(attempt_id);
                let marker_cleared =
                    drop_test_attempt_async(daemon.clone(), id.clone(), Some(attempt_id)).await;
                if marker_cleared {
                    daemon.publish_games_changed("local", &id);
                }
            }
            Err(err)
        }
    }
}

async fn admin_test_launch(
    State(ctx): State<Ctx>,
    AxumPath((n, game_id)): AxumPath<(String, String)>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let console = parse_console(&n)?;
    validate_game_id(&game_id)
        .map_err(|message| ApiError::new(StatusCode::BAD_REQUEST, "invalid_game_id", message))?;
    let request: ProfileRequest = parse_json(&body)?;
    if request.profile.is_empty() {
        return Err(ApiError::bad_request("profile id must not be empty"));
    }
    let test_guard = ctx.daemon.test_launch_lock.clone().lock_owned().await;
    let daemon = ctx.daemon.clone();
    let task = tokio::spawn(run_admin_test_launch_task(
        daemon,
        console,
        game_id,
        request.profile,
        test_guard,
    ));
    match task.await {
        Ok(result) => result,
        Err(_) => Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "test launch task failed",
        )),
    }
}

async fn config_remove_game(
    State(ctx): State<Ctx>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    validate_game_id(&id)
        .map_err(|message| ApiError::new(StatusCode::BAD_REQUEST, "invalid_game_id", message))?;
    let id_task = id.clone();
    let value = run_config_task(&ctx.daemon, move |daemon| {
        let path = daemon.config_path.clone();
        let orchestrator = daemon.orchestrator.clone();
        with_config_lock(&path, || -> Result<(Value, Config), ApiError> {
            let mut config = load_config(&path).map_err(ApiError::from)?;
            let removed = remove_local_game_from_config(&mut config, &id_task)
                .map_err(config_validation_error)?;
            let persist_path = path.clone();
            let applied = orchestrator
                .persist_and_reload_config(config, move |cfg| {
                    write_config_atomic(&persist_path, cfg)?;
                    crate::daemon::maybe_pause_after_config_write();
                    Ok(())
                })
                .map_err(ApiError::from)?;
            Ok((json!({"removed": {"id": removed}}), applied))
        })
    })
    .await?;
    ctx.daemon.publish_games_changed("local", &id);
    Ok(Json(value))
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
            let mut prepared = prepare_profile(
                &config,
                &request.id,
                &request.name,
                request.home.as_deref().map(Path::new),
            )
            .map_err(config_validation_error)?;
            let profile = prepared.profile.clone();
            config.profiles.push(profile.clone());
            let persist_path = path.clone();
            let applied = orchestrator
                .persist_and_reload_config(config, move |cfg| {
                    write_config_atomic(&persist_path, cfg)?;
                    crate::daemon::maybe_pause_after_config_write();
                    Ok(())
                })
                .map_err(ApiError::from)?;
            prepared.disarm();
            Ok((
                json!({"profile": {"id": profile.id, "name": profile.name, "home": profile.home}}),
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
        with_config_lock(&path, || -> Result<(Value, Config), ApiError> {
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
    })
    .await?;
    Ok(Json(value))
}

fn pairing_target(ctx: &Ctx, raw: &str) -> Result<LiveConsole, ApiError> {
    let console = parse_console(raw)?;
    match ctx.daemon.orchestrator.live_console(console) {
        Ok(target) => Ok(target),
        Err(OrchestratorError::UnknownConsole { .. }) => {
            Err(ApiError::from(PairingError::UnknownConsole { console }))
        }
        Err(_) => Err(ApiError::from(PairingError::ConsoleNotRunning { console })),
    }
}

async fn spawn_pairing<T, F>(
    data_dir: std::path::PathBuf,
    slot: Option<PairingSlot>,
    operation: F,
) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(&Path) -> Result<T, PairingError> + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let held_slot = slot.is_some();
        let _slot = slot;
        if held_slot {
            pairing::maybe_panic_for_test();
        }
        operation(&data_dir)
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "pairing task failed",
        )
    })?
    .map_err(ApiError::from)
}

fn acquire_pairing_slot(ctx: &Ctx, console: u32) -> Result<PairingSlot, ApiError> {
    ctx.pairing
        .try_acquire(console)
        .ok_or_else(|| ApiError::from(PairingError::Busy { console }))
}

fn paired_device_json(device: &pairing::PairedDevice) -> Value {
    json!({
        "name": device.name,
        "uuid": device.uuid,
        "enabled": device.enabled,
    })
}

fn pairing_device_summary(device: &pairing::PairedDevice) -> Value {
    json!({
        "name": device.name,
        "uuid": device.uuid,
    })
}

fn pairing_outcome_fields(outcome: &pairing::PairOutcome, console: u32) -> Value {
    json!({
        "console": console,
        "paired": outcome.device.as_ref().map(paired_device_json),
        "confirmed": outcome.confirmed,
        "previously_paired": outcome.previously_paired,
        "replaced": outcome.replaced.iter().map(pairing_device_summary).collect::<Vec<_>>(),
        "remaining": outcome.remaining.iter().map(pairing_device_summary).collect::<Vec<_>>(),
        "unverified": outcome.unverified.iter().map(pairing_device_summary).collect::<Vec<_>>(),
    })
}

async fn admin_pairing_requests(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let target = pairing_target(&ctx, &n)?;
    let console = target.console;
    let port = target.port;
    let orchestrator = ctx.daemon.orchestrator.clone();
    let data_dir = orchestrator.data_dir();
    let requests = spawn_pairing(data_dir, None, move |data_dir| {
        let check = || orchestrator.live_console_matches(&target);
        pairing::list_requests(data_dir, console, port, &check)
    })
    .await?;
    Ok(Json(json!({
        "console": console,
        "requests": requests.iter().map(|request| json!({
            "id": request.id,
            "name": request.name,
            "address": request.address,
        })).collect::<Vec<_>>(),
    })))
}

#[derive(Default)]
enum PairingReplaceField {
    #[default]
    Missing,
    Bool(bool),
    Invalid,
}

impl<'de> serde::Deserialize<'de> for PairingReplaceField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = <Value as serde::Deserialize>::deserialize(deserializer)?;
        Ok(match value {
            Value::Bool(value) => Self::Bool(value),
            _ => Self::Invalid,
        })
    }
}

#[derive(Deserialize)]
struct PairingPinRequest {
    pin: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, alias = "pairing_id")]
    request: Option<String>,
    #[serde(default)]
    replace: PairingReplaceField,
}

async fn admin_pairing_pin(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let request: PairingPinRequest = parse_pairing_json(&body)?;
    if !pairing::valid_pin(&request.pin) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_pin",
            "PIN must contain exactly 4 numeric digits",
        ));
    }
    if let Some(name) = &request.name {
        if !pairing::valid_client_name(name) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_client_name",
                "client name must contain between 1 and 128 bytes",
            ));
        }
    }
    if let Some(id) = &request.request {
        if !pairing::valid_pairing_id(id) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_pairing_request",
                "pairing request id must contain exactly 32 hexadecimal characters",
            ));
        }
    }
    let replace = match request.replace {
        PairingReplaceField::Missing => false,
        PairingReplaceField::Bool(value) => value,
        PairingReplaceField::Invalid => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_replace",
                "replace must be true or false",
            ));
        }
    };
    let target = pairing_target(&ctx, &n)?;
    let console = target.console;
    let port = target.port;
    let slot = acquire_pairing_slot(&ctx, console)?;
    let orchestrator = ctx.daemon.orchestrator.clone();
    let data_dir = orchestrator.data_dir();
    let pin = request.pin;
    let name = request.name;
    let request_id = request.request;
    let outcome = spawn_pairing(data_dir, Some(slot), move |data_dir| {
        let check = || orchestrator.live_console_matches(&target);
        pairing::pair_device(
            data_dir,
            console,
            port,
            &pin,
            name.as_deref(),
            request_id.as_deref(),
            replace,
            &check,
        )
    })
    .await?;
    let fields = pairing_outcome_fields(&outcome, console);
    if let Some(failure) = outcome.failure {
        let mut api = ApiError::from(failure.error).with_fields(fields);
        api.message = failure.message;
        return Err(api);
    }
    Ok(Json(fields))
}

async fn admin_pairing_devices(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let target = pairing_target(&ctx, &n)?;
    let console = target.console;
    let port = target.port;
    let orchestrator = ctx.daemon.orchestrator.clone();
    let data_dir = orchestrator.data_dir();
    let devices = spawn_pairing(data_dir, None, move |data_dir| {
        let check = || orchestrator.live_console_matches(&target);
        pairing::list_devices(data_dir, console, port, &check)
    })
    .await?;
    Ok(Json(json!({
        "console": console,
        "devices": devices.iter().map(paired_device_json).collect::<Vec<_>>(),
    })))
}

async fn admin_pairing_unpair(
    State(ctx): State<Ctx>,
    AxumPath((n, device)): AxumPath<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    if !pairing::valid_device_id(&device) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_device_id",
            "device id must contain 1 to 64 ASCII letters, digits, '-' or '_'",
        ));
    }
    let target = pairing_target(&ctx, &n)?;
    let console = target.console;
    let port = target.port;
    let slot = acquire_pairing_slot(&ctx, console)?;
    let orchestrator = ctx.daemon.orchestrator.clone();
    let data_dir = orchestrator.data_dir();
    let device_for_task = device.clone();
    spawn_pairing(data_dir, Some(slot), move |data_dir| {
        let check = || orchestrator.live_console_matches(&target);
        pairing::unpair_device(data_dir, console, port, &device_for_task, &check)
    })
    .await?;
    Ok(Json(json!({
        "console": console,
        "uuid": device,
        "removed": true,
    })))
}

async fn admin_pairing_unpair_all(
    State(ctx): State<Ctx>,
    AxumPath(n): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    ensure_ready(&ctx)?;
    let target = pairing_target(&ctx, &n)?;
    let console = target.console;
    let port = target.port;
    let slot = acquire_pairing_slot(&ctx, console)?;
    let orchestrator = ctx.daemon.orchestrator.clone();
    let data_dir = orchestrator.data_dir();
    spawn_pairing(data_dir, Some(slot), move |data_dir| {
        let check = || orchestrator.live_console_matches(&target);
        pairing::unpair_all(data_dir, console, port, &check)
    })
    .await?;
    Ok(Json(json!({"console": console, "unpaired": true})))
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

#[cfg(test)]
mod unavailable_reason_tests {
    use super::slot_unavailable_reason;

    #[test]
    fn specific_proton_and_library_reasons_win_over_the_quoted_fallback() {
        for (reason, expected) in [
            (
                "no Proton tool found in the Steam library 'x' or compatibilitytools.d",
                "no Proton tool is installed",
            ),
            (
                "Steam library path is unavailable: '/x'",
                "the Steam library is unavailable",
            ),
            (
                "Proton tool 'GE' not found in the Steam library or compatibilitytools.d",
                "the configured Proton tool 'GE' is not available",
            ),
        ] {
            assert_eq!(slot_unavailable_reason(reason), expected);
        }
    }
}
