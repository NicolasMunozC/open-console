import { describe, it, expect, afterEach, vi } from 'vitest';
import { makeManualBridge, mountApp, ops, settle, text } from './helpers.js';

let cleanup = [];

afterEach(async () => {
  vi.useRealTimers();
  for (const fn of cleanup.reverse()) await fn();
  cleanup = [];
  document.body.innerHTML = '';
});

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function boot(bridge) {
  const h = await mountApp(bridge);
  cleanup.push(h.destroy);
  return h;
}

async function bootReady(bridge) {
  const h = await boot(bridge);
  await h.sync(() => bridge.emitConnection('ready'));
  await settle(16);
  await settle(16);
  bridge.clearRequests();
  return h;
}

async function flush(h, rounds = 3) {
  for (let i = 0; i < rounds; i += 1) {
    await settle(30);
    await h.sync(() => {});
  }
}

async function click(h, element) {
  expect(element).toBeTruthy();
  await h.sync(() => element.click());
  await settle();
}

function button(root, label) {
  return [...root.querySelectorAll('button')].find(
    (el) =>
      el.getAttribute('aria-label') === label ||
      (el.textContent || '').replace(/\s+/g, ' ').trim() === label,
  );
}

function card(root, index) {
  return root.querySelector(`[data-console-index="${index}"]`);
}

function consoleOne(overrides = {}) {
  return {
    index: 1,
    name: 'TV comedor',
    port: 28989,
    running: true,
    session: { state: 'idle' },
    ...overrides,
  };
}

function consolesResponse(list) {
  return { consoles: list };
}

describe('restart required notice and console restart', () => {
  it('names missing profiles and games, ignores old daemons and malformed fields, and updates on events', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [
        { id: 'alex', name: 'Alex', state: 'free' },
        { id: 'newp', name: 'Perfil Nuevo', state: 'free' },
        { id: 'late', name: 'Perfil Tardío', state: 'free' },
      ],
    });
    bridge.setResponse('games', {
      games: [
        { source: 'local', id: 'newg', name: 'Juego Nuevo', fully_installed: true, state: 'ready', reason: null },
        { source: 'local', id: 'late-game', name: 'Juego Tardío', fully_installed: true, state: 'ready', reason: null },
      ],
    });
    bridge.setResponse(
      'consoles',
      consolesResponse([
        consoleOne({ restart_required: { profiles: ['newp'], games: ['newg'] } }),
        consoleOne({ index: 2, name: 'Sala', port: 29089 }),
        consoleOne({
          index: 3,
          name: 'Estudio',
          port: 29189,
          running: false,
          restart_required: { profiles: ['late'], games: [] },
        }),
      ]),
    );
    const h = await bootReady(bridge);

    const one = card(h.target, 1);
    expect(text(one)).toContain('necesita reiniciarse');
    expect(text(one)).toContain('Perfil Nuevo');
    expect(text(one)).toContain('Juego Nuevo');
    expect(text(one)).not.toContain('Alex');
    expect(button(one, 'Reiniciar consola')).toBeTruthy();

    const oldDaemon = card(h.target, 2);
    expect(text(oldDaemon)).not.toContain('necesita reiniciarse');
    expect(button(oldDaemon, 'Reiniciar consola')).toBeFalsy();
    expect(text(oldDaemon)).toContain('Encendida');

    // A stopped console never shows a restart action even with stale data.
    const stopped = card(h.target, 3);
    expect(text(stopped)).not.toContain('Perfil Tardío');
    expect(button(stopped, 'Reiniciar consola')).toBeFalsy();

    const profiles = [
      { id: 'alex', name: 'Alex', state: 'free' },
      { id: 'newp', name: 'Perfil Nuevo', state: 'free' },
      { id: 'late', name: 'Perfil Tardío', state: 'free' },
    ];
    const games = [
      { source: 'local', id: 'newg', name: 'Juego Nuevo', fully_installed: true, state: 'ready', reason: null },
      { source: 'local', id: 'late-game', name: 'Juego Tardío', fully_installed: true, state: 'ready', reason: null },
    ];

    // The event stream clears and later re-adds the notice without a reload.
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 7,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles,
          consoles: [
            consoleOne({ restart_required: { profiles: [], games: [] } }),
            consoleOne({ index: 2, name: 'Sala', port: 29089 }),
            consoleOne({ index: 3, name: 'Estudio', port: 29189, running: false }),
          ],
        },
      }),
    );
    await settle();
    expect(text(card(h.target, 1))).not.toContain('necesita reiniciarse');
    expect(button(card(h.target, 1), 'Reiniciar consola')).toBeFalsy();

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 8,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles,
          consoles: [
            consoleOne({
              restart_required: { profiles: ['late'], games: ['late-game'] },
            }),
            consoleOne({ index: 2, name: 'Sala', port: 29089 }),
            consoleOne({ index: 3, name: 'Estudio', port: 29189, running: false }),
          ],
        },
      }),
    );
    await settle();
    const updated = card(h.target, 1);
    expect(text(updated)).toContain('Perfil Tardío');
    expect(text(updated)).toContain('Juego Tardío');
    expect(button(updated, 'Reiniciar consola')).toBeTruthy();
  });

  it('restarts an idle console with stop then start and reports a failed stop without starting', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [{ id: 'newp', name: 'Perfil Nuevo', state: 'free' }],
    });
    bridge.setResponse(
      'consoles',
      consolesResponse([consoleOne({ restart_required: { profiles: ['newp'], games: [] } })]),
    );
    const h = await bootReady(bridge);
    bridge.setHandler('start_console', () => {
      throw new Error('start must not be sent when stop failed');
    });
    bridge.setHandler('stop_console', () =>
      Promise.reject({ code: 'console_busy', message: 'console 1 is busy' }),
    );

    await click(h, button(card(h.target, 1), 'Reiniciar consola'));
    await flush(h);
    expect(ops(bridge.requests).filter((op) => op === 'stop_console' || op === 'start_console')).toEqual(['stop_console']);
    const view = text(card(h.target, 1));
    expect(view).toContain('No se pudo reiniciar TV comedor');
    expect(view).toContain('console 1 is busy');
    expect(view).toContain('Encendida');
    expect(button(card(h.target, 1), 'Reiniciar consola')).toBeTruthy();
  });

  it('says clearly when the console stopped but the start failed, and succeeds when both work', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [{ id: 'newp', name: 'Perfil Nuevo', state: 'free' }],
    });
    bridge.setResponse(
      'consoles',
      consolesResponse([consoleOne({ restart_required: { profiles: ['newp'], games: [] } })]),
    );
    const h = await bootReady(bridge);

    let running = true;
    let needsRestart = true;
    bridge.setHandler('consoles', () =>
      Promise.resolve(
        consolesResponse([
          consoleOne({
            running,
            restart_required:
              running && needsRestart ? { profiles: ['newp'], games: [] } : { profiles: [], games: [] },
          }),
        ]),
      ),
    );
    bridge.setHandler('stop_console', () => {
      running = false;
      return Promise.resolve({ console: 1, running: false });
    });
    bridge.setHandler('start_console', () =>
      Promise.reject({ code: 'console_not_ready', message: 'console 1 did not become ready' }),
    );

    await click(h, button(card(h.target, 1), 'Reiniciar consola'));
    await flush(h);
    expect(ops(bridge.requests).filter((op) => op === 'stop_console' || op === 'start_console')).toEqual(['stop_console', 'start_console']);
    const failed = text(card(h.target, 1));
    expect(failed).toContain('Se apagó TV comedor, pero no se pudo volver a encender');
    expect(failed).toContain('console 1 did not become ready');
    expect(failed).toContain('Apagada');
    expect(button(card(h.target, 1), 'Encender consola TV comedor')).toBeTruthy();
    expect(button(card(h.target, 1), 'Reiniciar consola')).toBeFalsy();

    // Now the console is off: turn it on, then restart successfully with warnings.
    bridge.clearHandler('start_console');
    bridge.setResponse('consoles', consolesResponse([consoleOne({ restart_required: { profiles: ['newp'], games: [] } })]));
    running = true;
    bridge.setHandler('consoles', () =>
      Promise.resolve(
        consolesResponse([
          consoleOne({
            running,
            restart_required:
              running && needsRestart ? { profiles: ['newp'], games: [] } : { profiles: [], games: [] },
          }),
        ]),
      ),
    );
    await click(h, button(card(h.target, 1), 'Encender consola TV comedor'));
    await flush(h);
    expect(text(card(h.target, 1))).toContain('Encendida');

    bridge.clearRequests();
    needsRestart = false;
    let releaseStart;
    const startGate = new Promise((res) => {
      releaseStart = res;
    });
    bridge.setHandler('stop_console', () => {
      running = false;
      return Promise.resolve({ console: 1, running: false });
    });
    bridge.setHandler('start_console', async () => {
      await startGate;
      running = true;
      return { console: 1, running: true, warnings: ['local game skipped at start'] };
    });
    const restart = button(card(h.target, 1), 'Reiniciar consola');
    await h.sync(() => {
      restart.click();
      restart.click();
    });
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'stop_console')).toHaveLength(1);
    expect(text(card(h.target, 1))).toContain('Reiniciando…');
    releaseStart();
    await flush(h);
    expect(bridge.requests.filter((r) => r.op === 'start_console')).toHaveLength(1);
    const ok = card(h.target, 1);
    expect(text(ok)).toContain('Encendida');
    expect(text(ok)).toContain('Avisos al encender');
    expect(text(ok)).toContain('local game skipped at start');
    expect(text(ok)).not.toContain('necesita reiniciarse');
  });

  it('confirms a restart with a session or game open and binds the confirmation to live facts', async () => {
    const bridge = makeManualBridge();
    const profiles = [
      { id: 'ana', name: 'Ana', state: 'in_use', console: 1, console_name: 'TV comedor' },
      { id: 'newp', name: 'Perfil Nuevo', state: 'free' },
    ];
    bridge.setResponse('profiles', { profiles });
    const activeGame = (name) =>
      consoleOne({
        session: {
          state: 'active',
          profile: 'ana',
          access: 'play',
          game: { source: 'steam', id: '332310', name, state: 'running' },
        },
        restart_required: { profiles: ['newp'], games: [] },
      });
    bridge.setResponse('consoles', consolesResponse([activeGame('LEGO Worlds')]));
    const h = await bootReady(bridge);

    await click(h, button(card(h.target, 1), 'Reiniciar consola'));
    let dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('¿Reiniciar TV comedor?');
    expect(text(dialog)).toContain('Ana');
    expect(text(dialog)).toContain('LEGO Worlds');
    expect(text(dialog)).toContain('se cerrará el juego');
    expect(ops(bridge.requests).filter((op) => op === 'stop_console' || op === 'start_console')).toEqual([]);

    await click(h, button(dialog, 'Cancelar'));
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(ops(bridge.requests).filter((op) => op === 'stop_console' || op === 'start_console')).toEqual([]);

    // Changing the live session facts closes the confirmation and a stale
    // accept never sends a request.
    await click(h, button(card(h.target, 1), 'Reiniciar consola'));
    dialog = h.target.querySelector('[role="dialog"]');
    const staleAccept = button(dialog, 'Sí, reiniciar');
    expect(staleAccept).toBeTruthy();
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 30,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles,
          consoles: [activeGame('Stardew Valley')],
        },
      }),
    );
    await settle();
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    await h.sync(() => staleAccept.click());
    await settle();
    expect(ops(bridge.requests).filter((op) => op === 'stop_console' || op === 'start_console')).toEqual([]);

    // A profile-only session also asks for confirmation.
    bridge.setHandler('consoles', () =>
      Promise.resolve(
        consolesResponse([
          consoleOne({
            session: { state: 'active', profile: 'ana', access: 'play' },
            restart_required: { profiles: ['newp'], games: [] },
          }),
        ]),
      ),
    );
    bridge.setResponse('consoles', consolesResponse([activeGame('LEGO Worlds')]));
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 31,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles,
          consoles: [
            consoleOne({
              session: { state: 'active', profile: 'ana', access: 'play' },
              restart_required: { profiles: ['newp'], games: [] },
            }),
          ],
        },
      }),
    );
    await settle();
    await click(h, button(card(h.target, 1), 'Reiniciar consola'));
    dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('Ana');
    expect(text(dialog)).toContain('sesión abierta');
    expect(text(dialog)).not.toContain('se cerrará el juego');

    bridge.setHandler('stop_console', () => Promise.resolve({ console: 1, running: false }));
    bridge.setHandler('start_console', () => Promise.resolve({ console: 1, running: true, warnings: [] }));
    bridge.setResponse('consoles', consolesResponse([consoleOne({ running: false })]));
    await click(h, button(dialog, 'Sí, reiniciar'));
    await flush(h);
    expect(ops(bridge.requests).filter((op) => op === 'stop_console' || op === 'start_console')).toEqual(['stop_console', 'start_console']);
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
  });

  it('device-list waiting continues to work across a console restart', async () => {
    vi.useFakeTimers();
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [{ id: 'newp', name: 'Perfil Nuevo', state: 'free' }],
    });
    const runningConsole = (restartRequired) =>
      consoleOne({
        restart_required: restartRequired ? { profiles: ['newp'], games: [] } : { profiles: [], games: [] },
      });
    let running = true;
    bridge.setHandler('consoles', () =>
      Promise.resolve(
        consolesResponse([
          running ? runningConsole(true) : consoleOne({ running: false, session: { state: 'idle' } }),
        ]),
      ),
    );
    let healthy = false;
    let devicesCalls = 0;
    bridge.setHandler('devices', () => {
      devicesCalls += 1;
      if (!healthy) throw { code: 'sunshine_unavailable', message: 'sunshine is still starting' };
      return { console: 1, devices: [{ name: 'Tablet', uuid: 'tab-1', enabled: true }] };
    });
    bridge.setResponse(
      'consoles',
      consolesResponse([consoleOne({ restart_required: { profiles: ['newp'], games: [] } })]),
    );
    const h = await boot(bridge);
    await h.sync(() => bridge.emitConnection('ready'));
    await flush(h);
    expect(text(card(h.target, 1))).toContain('La consola está terminando de arrancar');
    expect(devicesCalls).toBe(1);

    bridge.setHandler('stop_console', () => {
      running = false;
      return Promise.resolve({ console: 1, running: false });
    });
    bridge.setHandler('start_console', () => {
      running = true;
      return Promise.resolve({ console: 1, running: true, warnings: [] });
    });
    await click(h, button(card(h.target, 1), 'Reiniciar consola'));
    await flush(h);
    const afterRestart = devicesCalls;
    expect(afterRestart).toBeGreaterThanOrEqual(2);
    expect(text(card(h.target, 1))).toContain('La consola está terminando de arrancar');
    expect(text(card(h.target, 1))).not.toContain('Sunshine no responde');

    await vi.advanceTimersByTimeAsync(1500);
    await flush(h);
    expect(devicesCalls).toBe(afterRestart + 1);
    expect(text(card(h.target, 1))).toContain('La consola está terminando de arrancar');

    healthy = true;
    await vi.advanceTimersByTimeAsync(1500);
    await flush(h);
    expect(text(card(h.target, 1))).toContain('Tablet');
    expect(text(card(h.target, 1))).not.toContain('La consola está terminando de arrancar');
  });

  it('treats already running as a successful restart when another client started it', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [{ id: 'newp', name: 'Perfil Nuevo', state: 'free' }],
    });
    let running = true;
    bridge.setHandler('consoles', () =>
      Promise.resolve(
        consolesResponse([
          consoleOne({
            running,
            restart_required: running ? { profiles: ['newp'], games: [] } : { profiles: [], games: [] },
          }),
        ]),
      ),
    );
    bridge.setResponse(
      'consoles',
      consolesResponse([consoleOne({ restart_required: { profiles: ['newp'], games: [] } })]),
    );
    const h = await bootReady(bridge);
    bridge.clearHandler('consoles');
    bridge.setHandler('stop_console', () => {
      running = false;
      return Promise.resolve({ console: 1, running: false });
    });
    bridge.setHandler('start_console', () => {
      running = true;
      return Promise.reject({ code: 'console_already_running', message: 'console 1 is already running' });
    });

    await click(h, button(card(h.target, 1), 'Reiniciar consola'));
    await flush(h);
    expect(ops(bridge.requests).filter((op) => op === 'stop_console' || op === 'start_console')).toEqual([
      'stop_console',
      'start_console',
    ]);
    const view = text(card(h.target, 1));
    expect(view).toContain('Encendida');
    expect(view).not.toContain('no se pudo volver a encender');
    expect(view).not.toContain('No se pudo reiniciar');
    expect(view).not.toContain('console_already_running');
    expect(
      [...card(h.target, 1).querySelectorAll('[role="alert"]')].some((el) =>
        text(el).includes('volver a encender'),
      ),
    ).toBe(false);
  });

  it('keeps the console off after a failed start without a fresh consoles answer', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [{ id: 'newp', name: 'Perfil Nuevo', state: 'free' }],
    });
    bridge.setResponse(
      'consoles',
      consolesResponse([consoleOne({ restart_required: { profiles: ['newp'], games: [] } })]),
    );
    const h = await bootReady(bridge);
    // Even when no fresh consoles answer arrives, the stop/start facts keep
    // the card truthfully off after the start fails.
    bridge.setFailure('consoles', { code: 'transport', message: 'consoles did not answer' });
    bridge.setHandler('stop_console', () => Promise.resolve({ console: 1, running: false }));
    bridge.setHandler('start_console', () =>
      Promise.reject({ code: 'console_not_ready', message: 'console 1 did not become ready' }),
    );

    await click(h, button(card(h.target, 1), 'Reiniciar consola'));
    await flush(h);
    const cardOne = card(h.target, 1);
    expect(text(cardOne)).toContain('Apagada');
    expect(text(cardOne)).toContain('Se apagó TV comedor, pero no se pudo volver a encender');
    expect(button(cardOne, 'Encender consola TV comedor')).toBeTruthy();
    expect(button(cardOne, 'Reiniciar consola')).toBeFalsy();
  });
});


describe('image outdated notice', () => {
  it('shows the outdated image notice on a running console with the restart action', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse(
      'consoles',
      consolesResponse([
        consoleOne({ image_outdated: true }),
        consoleOne({ index: 2, name: 'Sala', port: 29089, running: false, image_outdated: true }),
      ]),
    );
    const h = await bootReady(bridge);
    const one = card(h.target, 1);
    expect(one.querySelector('[data-image-outdated]')).toBeTruthy();
    expect(text(one)).toMatch(/imagen/i);
    expect(text(one)).toMatch(/desactualizada/i);
    expect(text(one)).toMatch(/PC/i);
    expect(button(one, 'Reiniciar consola')).toBeTruthy();

    const stopped = card(h.target, 2);
    expect(stopped.querySelector('[data-image-outdated]')).toBeFalsy();
    expect(button(stopped, 'Reiniciar consola')).toBeFalsy();
  });
});
