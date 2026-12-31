import es from './es.js';
import en from './en.js';

/**
 * Maps every known launcher-side error code to one of the canonical error
 * texts. Unknown codes always fall back to `errors.generic`.
 */
export const ERROR_CODE_MAP = {
  // Launcher state error codes (closed list, crates/oc-launcher/src/state.rs).
  connection_lost: 'connection_lost',
  not_ready: 'service',
  games_unavailable: 'games_unavailable',
  profile_in_use: 'profile_in_use',
  profile_unavailable: 'profile_unavailable',
  profile_missing: 'profile_missing',
  restart_required: 'restart_required',
  image_update_required: 'image_update_required',
  game_not_ready: 'game_not_ready',
  game_missing: 'game_missing',
  pick_failed: 'pick_failed',
  release_failed: 'profile_close_failed',
  launch_failed: 'launch_failed',
  game_running: 'game_running',
  game_failed: 'game_failed',
  close_failed: 'close_failed',
  // Daemon API error codes.
  bad_request: 'internal',
  body_too_large: 'internal',
  config_in_use: 'profile_busy',
  config_write_failed: 'storage',
  console_already_running: 'console_state',
  console_busy: 'profile_busy',
  console_has_device: 'console_state',
  console_has_session: 'console_state',
  console_not_active: 'launch_state',
  console_not_found: 'console_state',
  console_not_ready: 'service',
  console_not_running: 'launch_state',
  console_not_unknown: 'console_state',
  console_pending: 'console_state',
  container_conflict: 'console_state',
  container_not_removed: 'storage',
  container_start_pending: 'service',
  contract_mismatch: 'image_update_required',
  daemon_not_ready: 'service',
  device_not_found: 'internal',
  game_mismatch: 'close_failed',
  game_not_available: 'restart_required',
  game_not_found: 'game_missing',
  game_not_pending: 'game_not_ready',
  game_running_on_pc: 'game_running',
  helper_profile_not_mounted: 'restart_required',
  helper_setup_failed: 'service',
  helper_stray_state: 'service',
  helper_unexpected_exit: 'service',
  helper_usage_or_state: 'profile_busy',
  host_group_missing: 'service',
  host_setup_missing: 'service',
  image_contract_mismatch: 'image_update_required',
  image_missing: 'service',
  image_not_found: 'game_missing',
  insufficient_space: 'space',
  internal_error: 'internal',
  invalid_client_name: 'internal',
  invalid_config: 'internal',
  invalid_console_index: 'internal',
  invalid_device_id: 'internal',
  invalid_game_id: 'game_missing',
  invalid_game_source: 'game_missing',
  invalid_helper_status: 'service',
  invalid_json: 'internal',
  invalid_mount_path: 'internal',
  invalid_operation: 'internal',
  invalid_pin: 'internal',
  invalid_port_block: 'service',
  invalid_pairing_request: 'internal',
  invalid_replace: 'internal',
  invalid_saves_path: 'invalid_saves_path',
  io_error: 'storage',
  launch_requires_active: 'launch_state',
  legacy_profile_layer: 'profile_legacy',
  library_in_use: 'profile_busy',
  library_unavailable: 'library_unavailable',
  method_not_allowed: 'internal',
  multiple_pairing_requests: 'internal',
  no_game: 'launch_state',
  no_pairing_request: 'internal',
  not_found: 'internal',
  pairing_busy: 'profile_busy',
  pairing_duplicate_cleanup_failed: 'service',
  pairing_not_confirmed: 'service',
  pairing_request_not_found: 'internal',
  pairing_timeout: 'timeout',
  path_overlap: 'storage',
  pin_rejected: 'internal',
  podman_failed: 'service',
  podman_unavailable: 'service',
  podman_unexpected_output: 'service',
  port_busy: 'service',
  port_probe_failed: 'service',
  profile_home_missing: 'profile_missing',
  profile_may_be_in_use: 'profile_state',
  profile_not_found: 'profile_missing',
  profile_not_mounted: 'restart_required',
  rebuild_already_done: 'service',
  request_timeout: 'timeout',
  runtime_timeout: 'timeout',
  saves_already_present: 'storage',
  saves_not_found: 'storage',
  stale_operation: 'profile_busy',
  stop_unconfirmed: 'timeout',
  subgid_invalid: 'service',
  sunshine_auth_failed: 'service',
  sunshine_bad_response: 'service',
  sunshine_certificate_mismatch: 'service',
  sunshine_certificate_unavailable: 'service',
  sunshine_credentials_unavailable: 'service',
  sunshine_state_unavailable: 'service',
  sunshine_unavailable: 'service',
  sunshine_unexpected_response: 'service',
  test_in_progress: 'profile_busy',
  test_not_started: 'internal',
  update_not_available: 'internal',
  user_lookup_failed: 'internal',
};

export const ERROR_CODES = Object.freeze(Object.keys(ERROR_CODE_MAP));

export function errorKeyFor(code) {
  if (typeof code !== 'string') return null;
  return Object.prototype.hasOwnProperty.call(ERROR_CODE_MAP, code) ? ERROR_CODE_MAP[code] : null;
}

export function resolveLocale(locale) {
  if (typeof locale === 'string' && locale.toLowerCase().startsWith('es')) return 'es';
  return 'en';
}

const STRINGS = { es, en };

export function getStrings(locale) {
  const lang = resolveLocale(locale);
  if (lang === 'es') return es;
  return en;
}

export function format(template, vars = {}) {
  if (typeof template !== 'string') return '';
  return template.replace(/\{([a-zA-Z0-9_]+)\}/g, (whole, name) =>
    Object.prototype.hasOwnProperty.call(vars, name) ? String(vars[name]) : whole,
  );
}

export function formatError(strings, code) {
  const key = errorKeyFor(code) || 'generic';
  const entry =
    (strings.errors && (strings.errors[key] || strings.errors.generic)) ||
    getStrings('en').errors.generic;
  return { title: entry.title, body: entry.body };
}
