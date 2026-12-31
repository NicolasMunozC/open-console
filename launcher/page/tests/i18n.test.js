import { describe, it, expect } from 'vitest';
import es from '../src/i18n/es.js';
import en from '../src/i18n/en.js';
import {
  getStrings,
  resolveLocale,
  format,
  formatError,
  ERROR_CODES,
  errorKeyFor,
} from '../src/i18n/index.js';

function flatten(obj, prefix = '') {
  const out = {};
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === 'object') Object.assign(out, flatten(v, key));
    else out[key] = v;
  }
  return out;
}

describe('i18n', () => {
  it('has the same keys in Spanish and English, all non-empty strings', () => {
    const a = flatten(es);
    const b = flatten(en);
    expect(Object.keys(a).sort()).toEqual(Object.keys(b).sort());
    for (const [k, v] of Object.entries(a)) {
      expect(typeof v, k).toBe('string');
      expect(v.trim().length, k).toBeGreaterThan(0);
    }
    for (const [k, v] of Object.entries(b)) {
      expect(typeof v, k).toBe('string');
      expect(v.trim().length, k).toBeGreaterThan(0);
    }
  });

  it('resolves locale with English fallback', () => {
    expect(resolveLocale('es')).toBe('es');
    expect(resolveLocale('es-MX')).toBe('es');
    expect(resolveLocale('ES_ar')).toBe('es');
    expect(resolveLocale('en')).toBe('en');
    expect(resolveLocale('en-GB')).toBe('en');
    expect(resolveLocale('fr-FR')).toBe('en');
    expect(resolveLocale('')).toBe('en');
    expect(resolveLocale(undefined)).toBe('en');
  });

  it('returns Spanish, English and English fallback strings', () => {
    expect(getStrings('es').profiles.title).toMatch(/Quién juega/);
    expect(getStrings('en').profiles.title).toMatch(/Who/i);
    expect(getStrings('de').profiles.title).toBe(en.profiles.title);
    expect(getStrings('es-MX').profiles.title).toBe(es.profiles.title);
  });

  it('formats placeholders and leaves unknown placeholders untouched', () => {
    expect(format('Hola {name}', { name: 'Ana' })).toBe('Hola Ana');
    expect(format('Hola {name}', {})).toBe('Hola {name}');
    expect(format('a {x} b {y}', { x: 1, y: 'z' })).toBe('a 1 b z');
  });

  it('maps every known error code to clear text, never the raw code', () => {
    expect(ERROR_CODES.length).toBeGreaterThan(10);
    expect(ERROR_CODES).toContain('profile_in_use');
    expect(ERROR_CODES).toContain('profile_home_missing');
    expect(ERROR_CODES).toContain('library_unavailable');
    expect(ERROR_CODES).toContain('game_not_found');
    for (const code of ERROR_CODES) {
      expect(errorKeyFor(code), code).toBeTruthy();
      for (const lang of ['es', 'en']) {
        const s = getStrings(lang);
        const msg = formatError(s, code);
        expect(msg.title.length, code).toBeGreaterThan(3);
        expect(msg.body.length, code).toBeGreaterThan(10);
        for (const part of [msg.title, msg.body]) {
          expect(part).not.toContain(code);
        }
      }
    }
  });

  it('gives a general message for unknown error codes and never echoes them', () => {
    for (const lang of ['es', 'en']) {
      const s = getStrings(lang);
      const msg = formatError(s, 'totally_unknown_code_123');
      expect(msg.title).toBe(s.errors.generic.title);
      expect(msg.body).toBe(s.errors.generic.body);
      expect(msg.title + msg.body).not.toContain('totally_unknown_code_123');
    }
  });

  it('opening texts do not promise a time in either language', () => {
    for (const lang of ['es', 'en']) {
      const s = getStrings(lang);
      for (const text of [s.openingProfile.body, s.openingGame.body]) {
        expect(text).not.toMatch(/minuto|minute/i);
      }
      expect(s.openingGame.attention).toMatch(
        lang === 'es' ? /necesita una respuesta/i : /needs an answer/i,
      );
      expect(s.openingGame.attention).not.toMatch(/steam|minuto|minute/i);
      expect(s.openingGame.viewSource).not.toMatch(/steam|minuto|minute/i);
      expect(s.openingProfile.elapsed.length).toBeGreaterThan(3);
    }
    expect(es.openingProfile.body).toContain('Puede tardar un poco');
    expect(en.openingProfile.body).toMatch(/may take a little while/i);
  });

  it('game_failed says the game could not be opened and to try again in a moment', () => {
    expect(ERROR_CODES).toContain('game_failed');
    const esMsg = formatError(es, 'game_failed');
    const enMsg = formatError(en, 'game_failed');
    expect(esMsg.title).toMatch(/No se pudo abrir el juego/);
    expect(esMsg.body).toMatch(/Inténtalo de nuevo en un momento/);
    expect(enMsg.title).toMatch(/could not open the game/i);
    expect(enMsg.body).toMatch(/try again in a moment/i);
    for (const msg of [esMsg, enMsg]) {
      const all = `${msg.title} ${msg.body}`;
      expect(all).not.toMatch(/steam|library|apperror/i);
      expect(all).not.toMatch(/\/\w/);
    }
  });

  it('the missing-pad notice only offers connecting a controller', () => {
    expect(es.pad.disconnected).toMatch(/conecta un mando/i);
    expect(en.pad.disconnected).toMatch(/connect (a|one)/i);
    for (const lang of ['es', 'en']) {
      expect(getStrings(lang).pad.disconnected).not.toMatch(/teclado|keyboard/i);
    }
  });

  it('client names come from data, never from the page copy', () => {
    for (const strings of [es, en]) {
      const flat = flatten(strings);
      for (const [key, value] of Object.entries(flat)) {
        expect(value, key).not.toMatch(/steam/i);
      }
      expect(strings.stages.startingClient).toContain('{client}');
      expect(strings.stages.updatingClient).toContain('{client}');
      expect(strings.stages.closingClient).toContain('{client}');
      expect(strings.stages.startingClientNeutral).not.toContain('{client}');
      expect(strings.stages.closingClientNeutral).not.toContain('{client}');
      expect(strings.stages.closingClientHint).not.toMatch(/nube|cloud/i);
    }
  });

  it('neutral Spanish avoids voseo', () => {
    const flat = flatten(es);
    for (const value of Object.values(flat)) {
      expect(value).not.toMatch(/\bvos\b/i);
      expect(value).not.toMatch(/\belegí\b|\bintentá\b|\bvolvé\b|\btenés\b|\bpodés\b/i);
    }
  });
});

describe('profile change failure text', () => {
  it('maps release_failed to a text that says the profile could not be closed', () => {
    expect(ERROR_CODES).toContain('release_failed');
    expect(errorKeyFor('release_failed')).toBeTruthy();
    const esMsg = formatError(es, 'release_failed');
    const enMsg = formatError(en, 'release_failed');
    expect(`${esMsg.title} ${esMsg.body}`).toMatch(/perfil/i);
    expect(`${esMsg.title} ${esMsg.body}`).toMatch(/cerrar/i);
    expect(`${enMsg.title} ${enMsg.body}`).toMatch(/profile/i);
    expect(`${enMsg.title} ${enMsg.body}`).toMatch(/closed/i);
    for (const msg of [esMsg, enMsg]) {
      expect(msg.title).not.toBe(es.title ?? '');
      expect(`${msg.title} ${msg.body}`).not.toBe(
        `${getStrings('en').errors.generic.title} ${getStrings('en').errors.generic.body}`,
      );
    }
  });


  it('maps every launcher state error code and every daemon pick/launch error code to its own text', () => {
    const stateCodes = [
      'connection_lost',
      'not_ready',
      'games_unavailable',
      'profile_in_use',
      'profile_unavailable',
      'profile_missing',
      'restart_required',
      'image_update_required',
      'game_not_ready',
      'game_missing',
      'pick_failed',
      'release_failed',
      'launch_failed',
      'game_running',
      'game_failed',
      'close_failed',
    ];
    const apiCodes = [
      'bad_request',
      'body_too_large',
      'config_in_use',
      'config_write_failed',
      'console_already_running',
      'console_busy',
      'console_has_device',
      'console_has_session',
      'console_not_active',
      'console_not_found',
      'console_not_ready',
      'console_not_running',
      'console_not_unknown',
      'console_pending',
      'container_conflict',
      'container_not_removed',
      'container_start_pending',
      'contract_mismatch',
      'daemon_not_ready',
      'device_not_found',
      'game_mismatch',
      'game_not_available',
      'game_not_found',
      'game_not_pending',
      'game_not_ready',
      'game_running',
      'game_running_on_pc',
      'helper_profile_not_mounted',
      'helper_setup_failed',
      'helper_stray_state',
      'helper_unexpected_exit',
      'helper_usage_or_state',
      'host_group_missing',
      'host_setup_missing',
      'image_contract_mismatch',
      'image_missing',
      'image_not_found',
      'insufficient_space',
      'internal_error',
      'invalid_client_name',
      'invalid_config',
      'invalid_console_index',
      'invalid_device_id',
      'invalid_game_id',
      'invalid_game_source',
      'invalid_helper_status',
      'invalid_json',
      'invalid_mount_path',
      'invalid_pin',
      'invalid_port_block',
      'invalid_pairing_request',
      'invalid_replace',
      'invalid_saves_path',
      'io_error',
      'launch_requires_active',
      'legacy_profile_layer',
      'library_in_use',
      'library_unavailable',
      'method_not_allowed',
      'multiple_pairing_requests',
      'no_game',
      'no_pairing_request',
      'not_found',
      'pairing_busy',
      'pairing_duplicate_cleanup_failed',
      'pairing_not_confirmed',
      'pairing_request_not_found',
      'pairing_timeout',
      'path_overlap',
      'pin_rejected',
      'podman_failed',
      'podman_unavailable',
      'podman_unexpected_output',
      'port_busy',
      'port_probe_failed',
      'profile_home_missing',
      'profile_in_use',
      'profile_may_be_in_use',
      'profile_not_found',
      'profile_not_found',
      'profile_not_mounted',
      'rebuild_already_done',
      'request_timeout',
      'runtime_timeout',
      'saves_already_present',
      'saves_not_found',
      'stale_operation',
      'stop_unconfirmed',
      'subgid_invalid',
      'sunshine_auth_failed',
      'sunshine_bad_response',
      'sunshine_certificate_mismatch',
      'sunshine_certificate_unavailable',
      'sunshine_credentials_unavailable',
      'sunshine_state_unavailable',
      'sunshine_unavailable',
      'sunshine_unexpected_response',
      'test_in_progress',
      'test_not_started',
      'update_not_available',
      'user_lookup_failed',
    ];
    for (const [lang, restartWord] of [['es', /reinici/i], ['en', /restart/i]]) {
      const s = getStrings(lang);
      for (const code of stateCodes) {
        const key = errorKeyFor(code);
        expect(key, `${lang} ${code}`).toBeTruthy();
        expect(s.errors[key], `${lang} ${code} -> ${key}`).toBeTruthy();
        const msg = formatError(s, code);
        expect(msg.title, code).not.toBe(s.errors.generic.title);
        expect(msg.body, code).not.toBe(s.errors.generic.body);
      }
      for (const code of apiCodes) {
        const key = errorKeyFor(code);
        expect(key, `${lang} ${code}`).toBeTruthy();
        expect(s.errors[key], `${lang} ${code} -> ${key}`).toBeTruthy();
        const msg = formatError(s, code);
        expect(`${msg.title} ${msg.body}`, code).not.toContain(code);
      }
      const restart = formatError(s, 'restart_required');
      expect(restart.title).toMatch(restartWord);
      expect(restart.body).toMatch(restartWord);
      expect(formatError(s, 'restart_required')).not.toEqual(formatError(s, 'unknown_code'));
      expect(formatError(s, 'pick_failed').title).not.toBe(s.errors.generic.title);
      expect(formatError(s, 'launch_failed').title).not.toBe(s.errors.generic.title);
      expect(formatError(s, 'game_not_ready').title).not.toBe(s.errors.generic.title);
      expect(formatError(s, 'game_missing').title).not.toBe(s.errors.generic.title);
    }
  });
});


describe('image mismatch and invalid saves path launcher text', () => {
  it('says the image must be updated on the PC instead of advising a restart', () => {
    for (const [lang, pattern] of [
      ['es', /imagen|imagen de la consola/i],
      ['en', /image/i],
    ]) {
      const msg = formatError(getStrings(lang), 'contract_mismatch');
      expect(msg.title).toMatch(pattern);
      const all = `${msg.title} ${msg.body}`;
      expect(all).toMatch(lang === 'es' ? /actualiza|reconstruye/i : /update|rebuild/i);
      expect(all).toMatch(lang === 'es' ? /PC/i : /PC/i);
      expect(all).toMatch(lang === 'es' ? /reinicia/i : /restart/i);
    }
  });

  it('gives invalid_saves_path its own clear message, not the generic storage text', () => {
    const esMsg = formatError(es, 'invalid_saves_path');
    const enMsg = formatError(en, 'invalid_saves_path');
    expect(errorKeyFor('invalid_saves_path')).toBe('invalid_saves_path');
    expect(esMsg.title).not.toBe(es.errors.storage.title);
    expect(enMsg.title).not.toBe(en.errors.storage.title);
    expect(`${esMsg.title} ${esMsg.body}`).toMatch(/ruta|perfil/i);
    expect(`${enMsg.title} ${enMsg.body}`).toMatch(/path|profile/i);
  });
});
