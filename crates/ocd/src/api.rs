//! JSON API error shape and exhaustive error-to-HTTP mapping.
//!
//! Every `OrchestratorError`, `RegistryError` and `RuntimeError` variant is
//! mapped in this module. Adding a variant without mapping it fails to
//! compile.

use crate::error::OcdError;
use crate::orchestrator::OrchestratorError;
use crate::pairing::PairingError;
use crate::registry::RegistryError;
use crate::runtime::{HelperError, RuntimeError};
use crate::saves::SavesError;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub extra: Option<Value>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            extra: None,
        }
    }

    pub fn with_fields(mut self, fields: Value) -> Self {
        self.extra = Some(fields);
        self
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    pub fn daemon_not_ready(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "daemon_not_ready", message)
    }

    pub fn to_json(&self) -> serde_json::Value {
        if let Some(Value::Object(fields)) = &self.extra {
            let mut object = fields.clone();
            object.insert(
                "error".to_string(),
                json!({"code": self.code, "message": self.message}),
            );
            return Value::Object(object);
        }
        json!({"error": {"code": self.code, "message": self.message}})
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = self.to_json().to_string();
        (
            self.status,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            body,
        )
            .into_response()
    }
}

impl From<OcdError> for ApiError {
    fn from(err: OcdError) -> Self {
        let message = err.to_string();
        match err {
            OcdError::Usage(_) => ApiError::new(StatusCode::BAD_REQUEST, "bad_request", message),
            OcdError::Failure(_) if message.starts_with("invalid config ") => {
                ApiError::new(StatusCode::BAD_REQUEST, "invalid_config", message)
            }
            OcdError::Failure(_) => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", message)
            }
        }
    }
}

impl From<PairingError> for ApiError {
    fn from(err: PairingError) -> Self {
        let message = err.to_string();
        match err {
            PairingError::UnknownConsole { .. } => {
                ApiError::new(StatusCode::NOT_FOUND, "console_not_found", message)
            }
            PairingError::ConsoleNotRunning { .. } => {
                ApiError::new(StatusCode::CONFLICT, "console_not_running", message)
            }
            PairingError::CredentialsUnavailable { .. } => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "sunshine_credentials_unavailable",
                message,
            ),
            PairingError::CertificateUnavailable { .. } => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "sunshine_certificate_unavailable",
                message,
            ),
            PairingError::CertificateMismatch { .. } => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "sunshine_certificate_mismatch",
                message,
            ),
            PairingError::SunshineUnavailable { .. } => {
                ApiError::new(StatusCode::BAD_GATEWAY, "sunshine_unavailable", message)
            }
            PairingError::SunshineAuthFailed { .. } => {
                ApiError::new(StatusCode::BAD_GATEWAY, "sunshine_auth_failed", message)
            }
            PairingError::SunshineUnexpected { .. } => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "sunshine_unexpected_response",
                message,
            ),
            PairingError::SunshineBadResponse { .. } => {
                ApiError::new(StatusCode::BAD_GATEWAY, "sunshine_bad_response", message)
            }
            PairingError::NoPendingRequest { .. } => {
                ApiError::new(StatusCode::CONFLICT, "no_pairing_request", message)
            }
            PairingError::MultiplePendingRequests { .. } => {
                ApiError::new(StatusCode::CONFLICT, "multiple_pairing_requests", message)
            }
            PairingError::RequestNotFound { .. } => {
                ApiError::new(StatusCode::NOT_FOUND, "pairing_request_not_found", message)
            }
            PairingError::PinRejected { .. } => {
                ApiError::new(StatusCode::CONFLICT, "pin_rejected", message)
            }
            PairingError::PairingTimeout { .. } => {
                ApiError::new(StatusCode::GATEWAY_TIMEOUT, "pairing_timeout", message)
            }
            PairingError::PairingNotConfirmed { .. } => {
                ApiError::new(StatusCode::BAD_GATEWAY, "pairing_not_confirmed", message)
            }
            PairingError::DuplicateCleanupFailed { .. } => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "pairing_duplicate_cleanup_failed",
                message,
            ),
            PairingError::StateUnavailable { .. } => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "sunshine_state_unavailable",
                message,
            ),
            PairingError::DeviceNotFound { .. } => {
                ApiError::new(StatusCode::NOT_FOUND, "device_not_found", message)
            }
            PairingError::ConsoleHasDevice { .. } => {
                ApiError::new(StatusCode::CONFLICT, "console_has_device", message)
            }
            PairingError::MalformedDeviceList { .. } => {
                ApiError::new(StatusCode::BAD_GATEWAY, "sunshine_bad_response", message)
            }
            PairingError::Busy { .. } => {
                ApiError::new(StatusCode::CONFLICT, "pairing_busy", message)
            }
        }
    }
}

impl From<RegistryError> for ApiError {
    fn from(err: RegistryError) -> Self {
        let message = err.to_string();
        match err {
            RegistryError::UnknownConsole { .. } => {
                ApiError::new(StatusCode::NOT_FOUND, "console_not_found", message)
            }
            RegistryError::UnknownProfile { .. } => {
                ApiError::new(StatusCode::NOT_FOUND, "profile_not_found", message)
            }
            RegistryError::ConsoleBusy { .. } => {
                ApiError::new(StatusCode::CONFLICT, "console_busy", message)
            }
            RegistryError::ConsoleNotIdle { .. } => {
                ApiError::new(StatusCode::CONFLICT, "console_has_session", message)
            }
            RegistryError::ConsoleNotActive { .. } => {
                ApiError::new(StatusCode::CONFLICT, "console_not_active", message)
            }
            RegistryError::ProfileInUse { .. } => {
                ApiError::new(StatusCode::CONFLICT, "profile_in_use", message)
            }
            RegistryError::ProfileMayBeInUse { .. } => {
                ApiError::new(StatusCode::CONFLICT, "profile_may_be_in_use", message)
            }
            RegistryError::ProfileImporting { .. } => {
                ApiError::new(StatusCode::CONFLICT, "profile_in_use", message)
            }
            RegistryError::LibraryInUse { .. } => {
                ApiError::new(StatusCode::CONFLICT, "library_in_use", message)
            }
            RegistryError::StaleOperation { .. } => {
                ApiError::new(StatusCode::CONFLICT, "stale_operation", message)
            }
            RegistryError::ConsoleNotUnknown { .. } => {
                ApiError::new(StatusCode::CONFLICT, "console_not_unknown", message)
            }
        }
    }
}

impl From<SavesError> for ApiError {
    fn from(err: SavesError) -> Self {
        let message = err.to_string();
        match err {
            SavesError::NotReady => {
                ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "daemon_not_ready", message)
            }
            SavesError::Registry(inner) => ApiError::from(inner),
            SavesError::InvalidGameId(_) => {
                ApiError::new(StatusCode::BAD_REQUEST, "invalid_game_id", message)
            }
            SavesError::UnknownGame { .. } => {
                ApiError::new(StatusCode::NOT_FOUND, "game_not_found", message)
            }
            SavesError::PcSavesMissing { .. } => {
                ApiError::new(StatusCode::NOT_FOUND, "saves_not_found", message)
            }
            SavesError::AlreadyPresent { .. } => {
                ApiError::new(StatusCode::CONFLICT, "saves_already_present", message)
            }
            SavesError::PrefixInUse { .. } | SavesError::PrefixInUseLaunch { .. } => {
                ApiError::new(StatusCode::CONFLICT, "game_running_on_pc", message)
            }
            SavesError::AmbiguousLocal { candidates, .. } => {
                let list = candidates
                    .iter()
                    .map(|candidate| candidate.to_json())
                    .collect::<Vec<_>>();
                ApiError::new(StatusCode::CONFLICT, "saves_source_ambiguous", message)
                    .with_fields(json!({"candidates": list}))
            }
            SavesError::LegacyLayer { .. } => {
                ApiError::new(StatusCode::CONFLICT, "legacy_profile_layer", message)
            }
            SavesError::InsufficientSpace { .. } => ApiError::new(
                StatusCode::INSUFFICIENT_STORAGE,
                "insufficient_space",
                message,
            ),
            SavesError::Cancelled => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", message)
            }
            SavesError::InvalidPath(_) => {
                ApiError::new(StatusCode::CONFLICT, "invalid_saves_path", message)
            }
            SavesError::Io { .. } => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", message)
            }
        }
    }
}

fn helper_error(error: &HelperError, message: String) -> ApiError {
    match error {
        HelperError::UsageOrState { .. } => {
            ApiError::new(StatusCode::CONFLICT, "helper_usage_or_state", message)
        }
        HelperError::ProfileNotMounted { .. } => {
            ApiError::new(StatusCode::CONFLICT, "helper_profile_not_mounted", message)
        }
        HelperError::SetupFailed { .. } => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "helper_setup_failed",
            message,
        ),
        HelperError::StrayState { .. } => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "helper_stray_state",
            message,
        ),
        HelperError::UnexpectedExit { .. } => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "helper_unexpected_exit",
            message,
        ),
    }
}

impl From<RuntimeError> for ApiError {
    fn from(err: RuntimeError) -> Self {
        let message = err.to_string();
        match err {
            RuntimeError::Timeout { .. } => {
                ApiError::new(StatusCode::GATEWAY_TIMEOUT, "runtime_timeout", message)
            }
            RuntimeError::Spawn { .. } => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "podman_unavailable",
                message,
            ),
            RuntimeError::PodmanFailed { .. } => {
                ApiError::new(StatusCode::BAD_GATEWAY, "podman_failed", message)
            }
            RuntimeError::UnexpectedOutput { .. } => {
                ApiError::new(StatusCode::BAD_GATEWAY, "podman_unexpected_output", message)
            }
            RuntimeError::Helper { error, .. } => helper_error(&error, message),
            RuntimeError::InvalidStatusJson { .. } => {
                ApiError::new(StatusCode::BAD_GATEWAY, "invalid_helper_status", message)
            }
            RuntimeError::InvalidConsoleIndex { .. } => {
                ApiError::new(StatusCode::BAD_REQUEST, "invalid_console_index", message)
            }
            RuntimeError::InvalidPortBlock { .. } => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "invalid_port_block",
                message,
            ),
            RuntimeError::PortBusy { .. } => {
                ApiError::new(StatusCode::CONFLICT, "port_busy", message)
            }
            RuntimeError::PortProbe { .. } => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "port_probe_failed",
                message,
            ),
            RuntimeError::InvalidMountPath { .. } => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "invalid_mount_path",
                message,
            ),
            RuntimeError::MissingProfileHome { .. } => {
                ApiError::new(StatusCode::CONFLICT, "profile_home_missing", message)
            }
            RuntimeError::LibraryUnavailable { .. } => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "library_unavailable",
                message,
            ),
            RuntimeError::MissingUhid { .. } => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "host_setup_missing",
                message,
            ),
            RuntimeError::MissingImage { .. } => {
                ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "image_missing", message)
            }
            RuntimeError::ImageContractMismatch { .. } => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "image_contract_mismatch",
                message,
            ),
            RuntimeError::MissingHostGroup { .. } => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "host_group_missing",
                message,
            ),
            RuntimeError::InvalidSubgid { .. } => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "subgid_invalid", message)
            }
            RuntimeError::Io { .. } => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", message)
            }
            RuntimeError::PathOverlap { .. } => {
                ApiError::new(StatusCode::CONFLICT, "path_overlap", message)
            }
            RuntimeError::UserLookup { .. } => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "user_lookup_failed",
                message,
            ),
            RuntimeError::NotReady { .. } => {
                ApiError::new(StatusCode::BAD_GATEWAY, "console_not_ready", message)
            }
            RuntimeError::ContainerNotRemoved { .. } => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "container_not_removed",
                message,
            ),
            RuntimeError::RunPending { .. } => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "container_start_pending",
                message,
            ),
            RuntimeError::ContainerConflict { .. } => {
                ApiError::new(StatusCode::CONFLICT, "container_conflict", message)
            }
            RuntimeError::StopUnconfirmed { .. } => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "stop_unconfirmed",
                message,
            ),
        }
    }
}

impl From<OrchestratorError> for ApiError {
    fn from(err: OrchestratorError) -> Self {
        let message = err.to_string();
        match err {
            OrchestratorError::Registry(inner) => inner.into(),
            OrchestratorError::Runtime(inner) => inner.into(),
            OrchestratorError::Saves(inner) => inner.into(),
            OrchestratorError::UpdateNotAvailable => {
                ApiError::new(StatusCode::CONFLICT, "update_not_available", message)
            }
            OrchestratorError::NotRebuilt => {
                ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "daemon_not_ready", message)
            }
            OrchestratorError::RebuildAlreadyDone => {
                ApiError::new(StatusCode::CONFLICT, "rebuild_already_done", message)
            }
            OrchestratorError::UnknownConsole { .. } => {
                ApiError::new(StatusCode::NOT_FOUND, "console_not_found", message)
            }
            OrchestratorError::ConsoleNotRunning { .. } => {
                ApiError::new(StatusCode::CONFLICT, "console_not_running", message)
            }
            OrchestratorError::ConsoleAlreadyRunning { .. } => {
                ApiError::new(StatusCode::CONFLICT, "console_already_running", message)
            }
            OrchestratorError::ConsoleHasSession { .. } => {
                ApiError::new(StatusCode::CONFLICT, "console_has_session", message)
            }
            OrchestratorError::ConsoleNotUnknown { .. } => {
                ApiError::new(StatusCode::CONFLICT, "console_not_unknown", message)
            }
            OrchestratorError::ConsolePending { .. } => {
                ApiError::new(StatusCode::CONFLICT, "console_pending", message)
            }
            OrchestratorError::ContractMismatch { .. } => {
                ApiError::new(StatusCode::CONFLICT, "contract_mismatch", message)
            }
            OrchestratorError::LaunchRequiresActive { .. } => {
                ApiError::new(StatusCode::CONFLICT, "launch_requires_active", message)
            }
            OrchestratorError::GameRunning { .. } => {
                ApiError::new(StatusCode::CONFLICT, "game_running", message)
            }
            OrchestratorError::GameNotFound { .. } => {
                ApiError::new(StatusCode::NOT_FOUND, "game_not_found", message)
            }
            OrchestratorError::GameNotAvailable { .. }
            | OrchestratorError::GameNotAvailableWithReason { .. } => {
                ApiError::new(StatusCode::CONFLICT, "game_not_available", message)
            }
            OrchestratorError::GameNotReady { .. } => {
                ApiError::new(StatusCode::CONFLICT, "game_not_ready", message)
            }
            OrchestratorError::GameNotPending { .. } => {
                ApiError::new(StatusCode::CONFLICT, "game_not_pending", message)
            }
            OrchestratorError::TestProfileInUse { .. } => {
                ApiError::new(StatusCode::CONFLICT, "profile_in_use", message)
            }
            OrchestratorError::NoGame { .. } => {
                ApiError::new(StatusCode::CONFLICT, "no_game", message)
            }
            OrchestratorError::GameMismatch { .. } => {
                ApiError::new(StatusCode::CONFLICT, "game_mismatch", message)
            }
            OrchestratorError::ProfileHomeMissing { .. } => {
                ApiError::new(StatusCode::CONFLICT, "profile_home_missing", message)
            }
            OrchestratorError::ProfileNotMounted { .. } => {
                ApiError::new(StatusCode::CONFLICT, "profile_not_mounted", message)
            }
            OrchestratorError::ConfigReload(_) => {
                ApiError::new(StatusCode::CONFLICT, "config_in_use", message)
            }
            OrchestratorError::ConfigWrite(_) => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "config_write_failed",
                message,
            ),
        }
    }
}

/// Slot responses must not leak host paths, profile homes or podman output.
/// Map an error to a safe message for the slot socket.
pub fn slot_error(err: ApiError) -> ApiError {
    let safe = match err.code {
        "bad_request"
        | "invalid_json"
        | "invalid_game_source"
        | "invalid_game_id"
        | "game_not_found"
        | "image_not_found"
        | "invalid_console_index"
        | "not_found"
        | "method_not_allowed"
        | "request_timeout"
        | "body_too_large"
        | "profile_not_found"
        | "library_unavailable" => err.message.clone(),
        "profile_in_use" | "profile_may_be_in_use" => "profile is in use".to_string(),
        "profile_home_missing" | "profile_not_mounted" => {
            "profile is not available in this console".to_string()
        }
        "console_not_found" => "this console does not exist".to_string(),
        "console_not_running" => "the console is not running".to_string(),
        "console_has_session" => "the console already has a session".to_string(),
        "console_not_active" => "the console has no active profile".to_string(),
        "launch_requires_active" => "pick a profile first".to_string(),
        "no_game" => "no game is running".to_string(),
        "game_running" | "game_mismatch" => err.message.clone(),
        "game_not_available" => {
            "the game is not available in this console; restart the console".to_string()
        }
        "game_not_ready" => {
            if err.message.contains("pending") {
                "the game is pending confirmation on the PC".to_string()
            } else {
                "the game is not ready to launch".to_string()
            }
        }
        "game_not_pending" => "the game is not pending".to_string(),
        "game_running_on_pc" => {
            "the game is running on the PC with the same prefix; close it first".to_string()
        }
        "insufficient_space" => {
            "not enough free space to prepare the game prefix; free space and try again".to_string()
        }
        "update_not_available" => "Update is not available yet".to_string(),
        "library_in_use" => "the library is in use".to_string(),
        "port_busy" => "the console cannot start because a port is busy".to_string(),
        "contract_mismatch" => {
            "this console must be restarted before picking a profile".to_string()
        }
        "daemon_not_ready" => err.message.clone(),
        _ => "the console operation failed".to_string(),
    };
    ApiError {
        status: err.status,
        code: err.code,
        message: safe,
        extra: None,
    }
}
