import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import {
  createFakeBridge,
  FAKE_PROFILES,
  FAKE_GAMES,
  FAKE_FAILING_PROFILE_ID,
  FAKE_STAGES,
  FAKE_TRANSITIONS,
} from '../src/bridge.fake.js';
import { ERROR_CODES } from '../src/i18n/index.js';

function make(query = '', extra = {}) {
  return createFakeBridge({ query, ...extra });
}

describe('fake bridge', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('starts in loading and moves to profiles after the startup delay', () => {
    const b = make();
    const states = [];
    b.onState((s) => states.push(s));
    expect(states[0].version).toBe(1);
    expect(states[0].screen).toBe('loading');
    vi.advanceTimersByTime(FAKE_TRANSITIONS.loadingMs);
    expect(states[states.length - 1].screen).toBe('profiles');
    expect(states[states.length - 1].connection).toBe('ok');
    expect(states[states.length - 1].pad.connected).toBe(true);
    expect(states[states.length - 1].console.name).toBeTruthy();
    b.dispose();
  });

  it('has 12 mixed-source games and free, in-use and unavailable profiles', () => {
    expect(FAKE_GAMES).toHaveLength(12);
    const sources = new Set(FAKE_GAMES.map((g) => g.source));
    expect(sources.size).toBeGreaterThanOrEqual(4);
    expect(FAKE_GAMES.some((g) => g.source === 'Steam')).toBe(true);
    expect(FAKE_GAMES.some((g) => !/steam/i.test(g.source))).toBe(true);
    const statuses = new Set(FAKE_PROFILES.map((p) => p.status));
    expect(statuses.has('free')).toBe(true);
    expect(statuses.has('in_use')).toBe(true);
    expect(statuses.has('unavailable')).toBe(true);
    const inUse = FAKE_PROFILES.find((p) => p.status === 'in_use');
    expect(inUse.where).toBeTruthy();
  });

  it('runs the whole flow: pick, launch, menu, close, switch profile', () => {
    const b = make();
    const states = [];
    b.onState((s) => states.push(s));
    const last = () => states[states.length - 1];
    vi.advanceTimersByTime(FAKE_TRANSITIONS.loadingMs);

    const profile = FAKE_PROFILES.find(
      (p) => p.status === 'free' && p.id !== FAKE_FAILING_PROFILE_ID,
    );
    b.send('pick_profile', profile.id);
    expect(last().screen).toBe('opening_profile');
    expect(last().profile.id).toBe(profile.id);
    vi.advanceTimersByTime(FAKE_TRANSITIONS.openingProfileMs);
    expect(last().screen).toBe('games');
    expect(last().profile.id).toBe(profile.id);
    expect(last().games.length).toBeGreaterThan(0);

    const game = last().games[0];
    b.send('launch', game.key);
    expect(last().screen).toBe('opening_game');
    expect(last().game.state).toBe('opening');
    vi.advanceTimersByTime(FAKE_TRANSITIONS.openingGameMs);
    expect(last().screen).toBe('playing');
    expect(last().game.state).toBe('running');

    // M toggles the in-game menu as the logic chord would
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'm', cancelable: true }));
    expect(last().screen).toBe('menu');
    b.send('resume_game');
    expect(last().screen).toBe('playing');

    b.send('close_game');
    expect(last().screen).toBe('closing_game');
    expect(last().game.state).toBe('closing');
    vi.advanceTimersByTime(FAKE_TRANSITIONS.closingGameMs);
    expect(last().screen).toBe('games');
    expect(last().game).toBeFalsy();

    b.send('launch', game.key);
    vi.advanceTimersByTime(FAKE_TRANSITIONS.openingGameMs);
    expect(last().screen).toBe('playing');

    // switch profile over a running game: leave_profile closes and clears
    b.send('leave_profile');
    expect(['closing_game', 'closing_profile']).toContain(last().screen);
    vi.advanceTimersByTime(
      FAKE_TRANSITIONS.closingGameMs + FAKE_TRANSITIONS.closingProfileMs + 10,
    );
    expect(last().screen).toBe('profiles');
    expect(last().profile).toBeFalsy();
    expect(last().game).toBeFalsy();
    b.dispose();
  });

  it('does not cancel profile opening, but cancels game opening', () => {
    const b = make();
    const states = [];
    b.onState((s) => states.push(s));
    const last = () => states[states.length - 1];
    vi.advanceTimersByTime(FAKE_TRANSITIONS.loadingMs);
    const profile = FAKE_PROFILES.find(
      (p) => p.status === 'free' && p.id !== FAKE_FAILING_PROFILE_ID,
    );
    b.send('pick_profile', profile.id);
    b.send('cancel_opening');
    expect(last().screen).toBe('opening_profile');
    vi.advanceTimersByTime(FAKE_TRANSITIONS.openingProfileMs);
    expect(last().screen).toBe('games');

    const game = last().games[0];
    b.send('launch', game.key);
    b.send('cancel_opening');
    expect(last().screen).toBe('closing_game');
    expect(last().game.state).toBe('closing');
    vi.advanceTimersByTime(FAKE_TRANSITIONS.closingGameMs);
    expect(last().screen).toBe('games');
    expect(last().game).toBeFalsy();
    vi.advanceTimersByTime(FAKE_TRANSITIONS.openingGameMs * 2);
    expect(last().screen).toBe('games');

    // leaving a profile with no game open has no extra confirmation in the logic
    b.send('leave_profile');
    expect(last().screen).toBe('closing_profile');
    vi.advanceTimersByTime(FAKE_TRANSITIONS.closingProfileMs);
    expect(last().screen).toBe('profiles');
    b.dispose();
  });

  it('cycles every error code through the failing profile and supports retry/dismiss', () => {
    const b = make();
    const states = [];
    b.onState((s) => states.push(s));
    const last = () => states[states.length - 1];
    vi.advanceTimersByTime(FAKE_TRANSITIONS.loadingMs);
    const seen = [];
    for (let i = 0; i < ERROR_CODES.length; i++) {
      b.send('pick_profile', FAKE_FAILING_PROFILE_ID);
      expect(last().screen).toBe('opening_profile');
      vi.advanceTimersByTime(FAKE_TRANSITIONS.openingProfileMs);
      expect(last().screen).toBe('error');
      expect(last().error.retry).toBe(true);
      seen.push(last().error.code);
      if (i === 0) {
        b.send('retry');
        expect(last().screen).toBe('opening_profile');
      } else {
        b.send('dismiss_error');
        expect(last().screen).toBe('profiles');
      }
      if (i === 0) {
        // A retry schedules another attempt, which yields the next code.
        vi.advanceTimersByTime(FAKE_TRANSITIONS.openingProfileMs);
        expect(last().screen).toBe('error');
        seen.push(last().error.code);
        b.send('dismiss_error');
        expect(last().screen).toBe('profiles');
        i++;
      }
    }
    expect(new Set(seen)).toEqual(new Set(ERROR_CODES));
    b.dispose();
  });

  it('rejects actions that do not fit the current screen', () => {
    const b = make('?screen=profiles');
    const states = [];
    b.onState((s) => states.push(s));
    const before = JSON.stringify(states[states.length - 1]);
    b.send('launch', FAKE_GAMES[0].key);
    b.send('resume_game');
    b.send('close_game');
    b.send('cancel_opening');
    b.send('retry');
    expect(JSON.stringify(states[states.length - 1])).toBe(before);
    b.dispose();
  });

  it('maps arrows, Enter, Escape, PageUp, PageDown and M to input events', () => {
    const b = make('?screen=games');
    const inputs = [];
    b.onInput((x) => inputs.push(x));
    const fire = (key) => {
      const ev = new KeyboardEvent('keydown', { key, cancelable: true });
      window.dispatchEvent(ev);
      return ev.defaultPrevented;
    };
    expect(fire('ArrowLeft')).toBe(true);
    expect(fire('ArrowRight')).toBe(true);
    expect(fire('ArrowUp')).toBe(true);
    expect(fire('ArrowDown')).toBe(true);
    expect(fire('Enter')).toBe(true);
    expect(fire('Escape')).toBe(true);
    expect(fire('PageUp')).toBe(true);
    expect(fire('PageDown')).toBe(true);
    expect(fire('m')).toBe(true);
    expect(fire('M')).toBe(true);
    expect(inputs).toEqual([
      'left',
      'right',
      'up',
      'down',
      'accept',
      'back',
      'prev',
      'next',
      'menu',
      'menu',
    ]);
    expect(fire('x')).toBe(false);
    b.dispose();
  });

  it('supports debug scenarios for every screen and edge state', () => {
    const screens = [
      'loading',
      'profiles',
      'opening_profile',
      'games',
      'opening_game',
      'playing',
      'menu',
      'closing_game',
      'closing_profile',
      'error',
    ];
    for (const screen of screens) {
      const b = make(`?screen=${screen}`);
      const states = [];
      b.onState((s) => states.push(s));
      expect(states[0].screen, screen).toBe(screen);
      b.dispose();
    }

    const emptyP = make('?screen=profiles&empty=profiles');
    const sP = [];
    emptyP.onState((s) => sP.push(s));
    expect(sP[0].profiles).toEqual([]);
    emptyP.dispose();

    const emptyG = make('?screen=games&empty=games');
    const sG = [];
    emptyG.onState((s) => sG.push(s));
    expect(sG[0].games).toEqual([]);
    emptyG.dispose();

    const hundred = make('?screen=games&hundred=1');
    const sH = [];
    hundred.onState((s) => sH.push(s));
    expect(sH[0].games.length).toBe(100);
    expect(new Set(sH[0].games.map((g) => g.key)).size).toBe(100);
    hundred.dispose();

    const long = make('?screen=profiles&long=1');
    const sL = [];
    long.onState((s) => sL.push(s));
    expect(sL[0].profiles.some((p) => p.name.length > 40)).toBe(true);
    long.dispose();

    const broken = make('?screen=games&broken=1');
    const sB = [];
    broken.onState((s) => sB.push(s));
    const allImgs = sB[0].games.flatMap((g) => Object.values(g.images || {}));
    expect(allImgs.some((v) => /^javascript:/i.test(v))).toBe(true);
    expect(allImgs.some((v) => /^oc-image:/.test(v))).toBe(true);
    broken.dispose();

    const off = make('?screen=playing&pad=off&connection=reconnecting');
    const sO = [];
    off.onState((s) => sO.push(s));
    expect(sO[0].pad.connected).toBe(false);
    expect(sO[0].connection).toBe('reconnecting');
    off.dispose();
  });

  it('exposes every T11 stage and progress in debug scenarios', () => {
    for (const stage of FAKE_STAGES) {
      const screen = stage.startsWith('closing_') ? 'closing_game' : 'opening_game';
      const b = make(`?screen=${screen}&stage=${stage}&progress=35`);
      const states = [];
      b.onState((s) => states.push(s));
      expect(states[0].game.stage, stage).toBe(stage);
      expect(states[0].game.progress, stage).toBe(35);
      if (['starting_client', 'updating_client', 'closing_client'].includes(stage)) {
        expect(states[0].game.client, stage).toBe('Steam');
      }
      b.dispose();
    }
    const noClient = make('?screen=opening_game&stage=starting_client&client=0');
    const sNo = [];
    noClient.onState((s) => sNo.push(s));
    expect(sNo[0].game.client).toBeUndefined();
    noClient.dispose();
    const bad = make('?screen=opening_game&stage=booting&progress=101');
    const sBad = [];
    bad.onState((s) => sBad.push(s));
    expect(sBad[0].game.stage).toBeUndefined();
    expect(sBad[0].game.progress).toBeUndefined();
    bad.dispose();
  });

  it('exposes debug state/input injection only on the dev fake', () => {
    const b = make('?screen=profiles');
    const states = [];
    const inputs = [];
    b.onState((s) => states.push(s));
    b.onInput((x) => inputs.push(x));
    b.debugEmitInput('accept');
    expect(inputs).toEqual(['accept']);
    b.debugEmitState({ screen: 'games' });
    expect(states[states.length - 1].screen).toBe('games');
    b.dispose();
  });
});
