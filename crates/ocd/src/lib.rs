//! `ocd`: the Open Console daemon and its config library.

mod api;
mod cli;
mod client;
mod config;
mod console;
mod daemon;
mod details;
mod dirfd;
mod discovery;
mod doctor;
mod error;
mod firewall;
mod game_detect;
mod games;
mod images;
mod library;
mod local_game;
mod local_provider;
mod orchestrator;
mod pairing;
mod profile;
mod providers;
mod registry;
mod runtime;
mod saves;
mod server_handlers;
mod steam_provider;
mod store;
mod test_overrides;
mod text;

pub use cli::{run_cli, USAGE};
pub use config::{
    admin_socket_path_from_env, config_dir_from_env, config_path_from_env, data_dir_from_env,
    default_steamapps_dir_for_home, load_config, runtime_dir_from_env, serialize_config,
    user_home_from_env, validate_profile_id, Config, Console, DetailsConfig, DiscoveryConfig,
    LibraryConfig, LocalGame, LocalGameState, Profile, CONFIG_DIR_NAME, CONFIG_FILE_NAME,
};
pub use console::{
    add_console, base_port, block_for_base, port_block_fits, remove_console, PortProbe,
    SkippedBlock, SystemPortProbe, BLOCK_HIGH_OFFSET, BLOCK_LOW_OFFSET, FIRST_BASE_PORT,
    MAX_CONSOLES, MAX_CONSOLE_INDEX, MAX_PORT, PORT_STEP,
};
pub use daemon::run_serve;
pub use error::OcdError;
pub use games::GamesCache;
pub use library::{LibraryChangeWarning, LibrarySnapshot, LibraryWarning};
pub use local_game::{add_local_game, remove_local_game, LocalGameInput};
pub use orchestrator::{
    GameSource, Orchestrator, OrchestratorError, RebuildReport, RecheckOutcome,
};
pub use profile::{add_profile, AddedProfile};
pub use registry::{
    HeldProfile, ImportTicket, LibraryAccess, ObservedSession, PickTicket, ProfileSnapshot,
    ProfileState, RebuildConflict, RegistryError, RegistrySnapshot, ReleaseTicket, SessionRegistry,
    SessionSnapshot, SessionState, StartTicket, SwitchTicket,
};
pub use runtime::{
    ConsoleStatus, HelperError, ListedConsoles, PodmanRuntime, RuntimeConfig, RuntimeError,
    StartedConsole, CLOSE_GAME_TIMEOUT_MARGIN_SECS, CONTAINER_CONTRACT_VERSION, CONTAINER_VERSION,
    DEFAULT_CLOSE_GAME_COMMAND_TIMEOUT_SECS, DEFAULT_CLOSE_GAME_TIMEOUT_SECS,
    DEFAULT_COMMAND_TIMEOUT_SECS, DEFAULT_CONTAINER_GONE_TIMEOUT_SECS,
    DEFAULT_CONTAINER_NAME_PREFIX, DEFAULT_CONTAINER_STOP_TIMEOUT_SECS, DEFAULT_IMAGE,
    DEFAULT_PROFILE_STOP_TIMEOUT_SECS, IMAGE_CLIENT_CLOSE_TIMEOUT_SECS,
    IMAGE_CLIENT_ESCALATION_SECS, IMAGE_LOCK_WAIT_SECS, IMAGE_PROFILE_STOP_DEFAULT_TIMEOUT_SECS,
    IMAGE_ROOT_STOP_OUTER_TIMEOUT_SECS,
};
pub use saves::{ImportReport, SavedGame, SavesError, SavesListing, SkippedEntry};
pub use store::{update_config, write_config_atomic};
