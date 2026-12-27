import es from './es.js';
import en from './en.js';

/**
 * Maps every known launcher-side error code to one of the canonical error
 * texts. Unknown codes always fall back to `errors.generic`.
 */
export const ERROR_CODE_MAP = {
  profile_in_use: 'profile_in_use',
  release_failed: 'profile_close_failed',
  profile_may_be_in_use: 'profile_state',
  profile_home_missing: 'profile_missing',
  profile_not_found: 'profile_missing',
  profile_not_mounted: 'profile_state',
  profile_unavailable: 'profile_unavailable',
  legacy_profile_layer: 'profile_legacy',
  console_busy: 'profile_busy',
  console_not_active: 'launch_state',
  console_not_running: 'launch_state',
  console_not_ready: 'service',
  daemon_not_ready: 'service',
  socket_error: 'service',
  podman_unavailable: 'service',
  podman_failed: 'service',
  container_start_pending: 'service',
  image_missing: 'service',
  host_setup_missing: 'service',
  host_group_missing: 'service',
  contract_mismatch: 'service',
  helper_setup_failed: 'service',
  helper_unexpected_exit: 'service',
  helper_stray_state: 'service',
  helper_usage_or_state: 'profile_busy',
  helper_profile_not_mounted: 'profile_state',
  stale_operation: 'profile_busy',
  library_unavailable: 'library_unavailable',
  game_not_found: 'game_missing',
  invalid_game_source: 'game_missing',
  invalid_game_id: 'game_missing',
  game_running_on_pc: 'game_running',
  game_failed: 'game_failed',
  launch_requires_active: 'launch_state',
  insufficient_space: 'space',
  runtime_timeout: 'timeout',
  request_timeout: 'timeout',
  stop_unconfirmed: 'timeout',
  container_not_removed: 'storage',
  config_write_failed: 'storage',
  container_conflict: 'storage',
  io_error: 'storage',
  internal_error: 'internal',
  bad_request: 'internal',
  invalid_json: 'internal',
  not_found: 'internal',
  body_too_large: 'internal',
  method_not_allowed: 'internal',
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
