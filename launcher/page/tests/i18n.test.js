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
});
