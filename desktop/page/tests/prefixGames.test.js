import { describe, it, expect, afterEach } from 'vitest';
import { stageLabel } from '../src/lib/consoleText.js';
import {
  gameFingerprint,
  gameStateLine,
  testErrorMessage,
} from '../src/lib/games.js';
import { makeManualBridge, mountApp, settle, text } from './helpers.js';

let cleanup = [];
afterEach(async () => {
  for (const fn of cleanup.reverse()) await fn();
  cleanup = [];
  document.body.innerHTML = '';
});

async function bootReady(bridge) {
  const target = document.createElement('div');
  document.body.appendChild(target);
  const h = await mountApp(bridge);
  cleanup.push(h.destroy);
  await h.sync(() => bridge.emitConnection('ready'));
  await settle(16);
  await settle(16);
  await h.sync(() => {});
  await settle(16);
  bridge.clearRequests();
  return h;
}

async function click(h, element) {
  expect(element).toBeTruthy();
  await h.sync(() => element.click());
  await settle();
}

function navButton(root, label) {
  return [...root.querySelectorAll('nav button')].find((el) => text(el) === label);
}

function button(root, label) {
  return [...root.querySelectorAll('button')].find(
    (el) =>
      el.getAttribute('aria-label') === label ||
      (el.textContent || '').replace(/\s+/g, ' ').trim() === label,
  );
}

const PROFILES = {
  profiles: [
    { id: 'alex', name: 'Alex', state: 'free' },
    { id: 'leo', name: 'Leo', state: 'free' },
  ],
};
const CONSOLES = {
  consoles: [
    { index: 1, name: 'TV comedor', port: 28989, running: true, session: { state: 'idle' } },
    { index: 2, name: 'Sala', port: 29089, running: false, session: { state: 'idle' } },
  ],
};

describe('prefix-installed games in the app (T13)', () => {
  it('labels the prefix preparation stage in Spanish', () => {
    expect(stageLabel('preparing_prefix')).toBe('Preparando el prefijo del juego');
  });

  it('maps prefix-in-use and free-space refusals to clear Spanish copy', () => {
    const busy = testErrorMessage({
      code: 'game_running_on_pc',
      message: 'local:lego is running on the PC with that prefix; close it before opening the game in a console',
    });
    expect(busy.title).toMatch(/PC|prefijo/i);
    expect(busy.body).toMatch(/cierra|cerrar|PC/i);
    expect(busy.body).toMatch(/prefijo/i);

    const space = testErrorMessage({
      code: 'insufficient_space',
      message: 'not enough free space for saves: need 20 bytes, 1 available',
    });
    expect(space.title).toMatch(/espacio/i);
    expect(space.body).toMatch(/espacio/i);
    expect(space.body).toMatch(/prefijo/i);
  });

  it('shows that a prefix-installed game prepares its own prefix per profile', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        {
          source: 'local',
          id: 'lego',
          name: 'LEGO Party',
          fully_installed: true,
          state: 'ready',
          reason: null,
          dir: '/pc/.local/share/Steam/steamapps/compatdata/4321/pfx/drive_c/Program Files/LEGO Party',
          exe: 'LEGO Party.exe',
          proton: 'GE-Proton11-14',
          proton_default: false,
          prefix_installed: true,
        },
      ],
    });
    const h = await bootReady(bridge);
    await click(h, navButton(h.target, 'Juegos'));
    await settle(16);
    await h.sync(() => {});
    const card = h.target.querySelector('[data-game-id="lego"]');
    expect(card).toBeTruthy();
    await click(h, card.querySelector('.ghead'));
    const view = text(h.target.querySelector('[data-game-id="lego"]'));
    expect(view).toMatch(/prefijo/i);
    expect(view).toMatch(/cada perfil|su propio prefijo/i);
    expect(gameFingerprint({ ...{ id: 'lego' }, prefix_installed: true })).toContain('prefix_installed');
  });

  it('shows prefix preparation while a test launch waits on the console', async () => {
    let resolveTest;
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        {
          source: 'local',
          id: 'lego',
          name: 'LEGO Party',
          fully_installed: true,
          state: 'pending',
          reason: null,
          dir: '/pc/prefix/LEGO Party',
          exe: 'LEGO Party.exe',
          proton: 'GE-Proton11-14',
          proton_default: false,
          args: [],
          no_conhost: false,
          prefix_installed: true,
        },
      ],
    });
    bridge.setHandler(
      'test_game',
      () => new Promise((resolve) => (resolveTest = resolve)),
    );
    const h = await bootReady(bridge);
    await click(h, navButton(h.target, 'Juegos'));
    await settle(16);
    await h.sync(() => {});
    const card = h.target.querySelector('[data-game-id="lego"]');
    await click(h, card.querySelector('.ghead'));
    const panel = h.target.querySelector('[data-game-id="lego"] [data-test-panel]');
    expect(panel).toBeTruthy();
    await click(h, button(h.target.querySelector('[data-game-id="lego"]'), 'Probar una vez'));
    await settle(16);

    const preparing = {
      consoles: [
        {
          index: 1,
          name: 'TV comedor',
          port: 28989,
          running: true,
          session: {
            state: 'active',
            profile: 'alex',
            access: 'play',
            game: {
              source: 'local',
              id: 'lego',
              name: 'LEGO Party',
              state: 'opening',
              stage: 'preparing_prefix',
            },
          },
        },
        CONSOLES.consoles[1],
      ],
    };
    bridge.setResponse('consoles', preparing);
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 90,
        snapshot: { ready: true, rebuild_error: null, profiles: PROFILES.profiles, consoles: preparing.consoles },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const view = text(h.target.querySelector('[data-game-id="lego"]'));
    expect(view).toMatch(/preparando/i);
    expect(view).toMatch(/prefijo/i);
    resolveTest({ console: 1, test_launch: { source: 'local', id: 'lego', profile: 'alex' } });
    await settle(16);
  });

  it('keeps existing game state lines for local games', () => {
    expect(gameStateLine({ source: 'local', state: 'ready' })).toContain('Listo');
    expect(gameStateLine({ source: 'local', state: 'pending' })).toContain('Pendiente');
    expect(gameStateLine({ source: 'local', state: 'unavailable' })).toContain('No disponible');
  });
});
