//! Admin client for the Open Console desktop app (T2).
//!
//! One client for HTTP/1.1 JSON and the WebSocket `/events` over the admin
//! Unix socket `$XDG_RUNTIME_DIR/open-console/ocd.sock`. It never opens TCP
//! and never connects to a slot socket. It lives in its own crate so its tests
//! run without WebKitGTK.

mod action;
mod client;
mod doctor;
mod error;
mod feed;
mod firewall;
mod operations;

pub use action::{
    execute_doctor_action, execute_doctor_action_with, execute_doctor_action_with_kill,
    parse_doctor_action, ActionError, ActionPartial, ActionPrograms, ActionResult, DoctorAction,
    ACTION_TIMEOUT, CDI_ETC_JSON_PATH, CDI_ETC_YAML_PATH, CDI_RUN_JSON_PATH, CDI_RUN_YAML_PATH,
    MODPROBE_PATH, NVIDIA_CTK_PATH, SYSTEMCTL_PATH,
};
pub use client::{
    admin_socket_path, admin_socket_path_from_env, AdminClient, ClientTimeouts, Status,
};
pub use doctor::{
    doctor_binary_path, doctor_binary_path_for_home, run_doctor, run_doctor_with,
    validate_doctor_binary, DoctorError, DoctorRun, DOCTOR_BINARY_RELATIVE,
    DOCTOR_MAX_OUTPUT_BYTES, DOCTOR_MAX_STDERR_BYTES, DOCTOR_TIMEOUT,
};
pub use error::{AdminError, PairingOutcome, PairingOutcomeDevice};
pub use feed::{AdminEvent, AdminFeed, FeedEvent};
pub use firewall::{
    open_console_firewall, open_console_firewall_with, validate_console_number,
    FirewallCheckOutcome, FirewallConsoleState, FirewallError, CONSOLE_FIREWALL_HELPER_PATH,
    CONSOLE_FIREWALL_PKEXEC_PATH,
};
pub use operations::{parse_operation, AdminOperation, RequestSpec, TimeoutClass};

/// Connection state exposed to the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Connecting,
    Ready,
    Rebuilding,
    Stopped,
}

impl ConnectionState {
    pub fn as_str(self) -> &'static str {
        match self {
            ConnectionState::Connecting => "connecting",
            ConnectionState::Ready => "ready",
            ConnectionState::Rebuilding => "rebuilding",
            ConnectionState::Stopped => "stopped",
        }
    }
}

impl std::fmt::Display for ConnectionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}
