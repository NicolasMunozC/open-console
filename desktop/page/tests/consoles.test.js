import { describe, it, expect, afterEach } from 'vitest';
import { makeManualBridge, mountApp, ops, settle, text } from './helpers.js';

let cleanup = [];

afterEach(async () => {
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

function twoConsoles(overrides = {}) {
  return {
    consoles: [
      {
        index: 1,
        name: 'TV comedor',
        port: 28989,
        running: false,
        session: { state: 'idle' },
        ...(overrides[1] || {}),
      },
      {
        index: 2,
        name: 'Sala',
        port: 29089,
        running: false,
        session: { state: 'idle' },
        ...(overrides[2] || {}),
      },
    ],
  };
}

describe('consoles view', () => {
  it('lists all configured consoles with running, session, profile, game and warnings', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('status', {
      ready: true,
      rebuild_error: null,
      version: '0.1.0',
      discovery: {
        enabled: true,
        state: 'partial',
        reason: 'una consola no se anuncia',
        consoles: [
          {
            console: 1,
            name: 'TV comedor',
            port: 28989,
            state: 'announced',
            announced_name: 'TV comedor',
            reason: null,
          },
          {
            console: 2,
            name: 'Habitación',
            port: 29089,
            state: 'error',
            announced_name: null,
            reason: 'Avahi rechazó el nombre',
          },
        ],
      },
    });
    bridge.setResponse('profiles', {
      profiles: [
        { id: 'ana', name: 'Ana', state: 'in_use', console: 1, console_name: 'TV comedor' },
        { id: 'leo', name: 'Leo', state: 'free' },
      ],
    });
    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: {
          name: 'TV comedor',
          port: 28989,
          running: true,
          session: {
            state: 'active',
            profile: 'ana',
            access: 'play',
            game: {
              source: 'steam',
              id: '332310',
              name: 'LEGO Worlds',
              state: 'running',
            },
          },
        },
        2: { name: 'Habitación', port: 29089 },
      }),
    );

    const h = await bootReady(bridge);
    const view = text(h.target);
    expect(view).toContain('Servicio en marcha');
    expect(view).toContain('ocd 0.1.0');
    expect(view).toContain('TV comedor');
    expect(view).toContain('Habitación');
    expect(view).toContain('Consola 1 · puerto 28989');
    expect(view).toContain('Consola 2 · puerto 29089');
    expect(view).toContain('Encendida');
    expect(view).toContain('Apagada');
    expect(view).toContain('Sesión activa');
    expect(view).toContain('Ana');
    expect(view).toContain('LEGO Worlds');
    expect(view).toContain('una consola no se anuncia');
    expect(view).toContain('Avahi rechazó el nombre');
    expect(view).not.toContain('Tablet');
    expect(view).not.toContain('TV o monitor');
    expect(h.target.querySelector('[aria-live="polite"]')).toBeTruthy();
  });

  it('shows the empty state and no dead action buttons while keeping section navigation', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [] });
    const h = await bootReady(bridge);
    const view = text(h.target.querySelector('[data-section="consoles"]'));
    expect(view).toContain('Todavía no hay consolas');
    expect(view).toContain('TV, teléfono o tableta');
    expect(view).not.toContain('TV o monitor');
    expect(view).toContain('Crear mi primera consola');
    const navButtons = [...h.target.querySelectorAll('nav button')];
    expect(navButtons.map((el) => text(el))).toEqual(['Consolas', 'Perfiles', 'Juegos', 'Doctor']);
    expect(navButtons[0].getAttribute('aria-current')).toBe('page');
    expect(
      h.target.querySelectorAll(
        '[data-section="consoles"] button, [data-section="consoles"] [role="button"]',
      ),
    ).toHaveLength(1);
    expect(h.target.querySelector('nav')?.textContent).toContain('Consolas');
  });

  it('shows stopped, preparing and reconnecting daemon states', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.sync(() => bridge.emitConnection('stopped'));
    expect(text(h.target)).toContain('Servicio parado');
    expect(text(h.target)).toContain('El servicio está parado');
    expect(h.target.querySelector('[data-section="consoles"]')?.hasAttribute('hidden')).toBe(true);
    expect(
      [...(h.target.querySelector('.down')?.querySelectorAll('button') || [])].map((el) =>
        text(el),
      ),
    ).toEqual(['Ir al doctor']);

    bridge.setResponse('status', {
      ready: false,
      rebuild_error: 'podman is not answering',
    });
    await h.sync(() => bridge.emitConnection('rebuilding'));
    await settle(16);
    expect(text(h.target)).toContain('Preparando el servicio');
    expect(text(h.target)).toContain('podman is not answering');

    await h.sync(() => bridge.emitConnection('connecting'));
    expect(text(h.target)).toContain('Reconectando');
    expect(text(h.target)).toContain('se reconectará sola');

    bridge.setResponse('status', { ready: true, rebuild_error: null, version: '0.1.0' });
    bridge.setResponse('consoles', twoConsoles());
    await h.sync(() => bridge.emitConnection('ready'));
    await settle(16);
    await settle(16);
    expect(text(h.target)).toContain('Servicio en marcha');
    expect(text(h.target)).toContain('TV comedor');
    expect(h.target.querySelector('[aria-label="Encender consola TV comedor"]')).toBeTruthy();
  });

  it('keeps consoles independent, guards double clicks and shows start warnings', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', twoConsoles());
    const h = await bootReady(bridge);

    const pendingOne = deferred();
    bridge.setHandler('start_console', (op) => {
      if (op.console === 1) return pendingOne.promise;
      return Promise.resolve({
        console: 2,
        running: true,
        warnings: ["local game 'x' is unavailable and was skipped: missing folder"],
      });
    });

    const startOne = h.target.querySelector('[aria-label="Encender consola TV comedor"]');
    await h.sync(() => {
      startOne.click();
      startOne.click();
    });
    await settle();

    expect(ops(bridge.requests).filter((op) => op === 'start_console')).toHaveLength(1);
    expect(startOne.disabled).toBe(true);
    expect(text(card(h.target, 1))).toContain('Encendiendo…');
    expect(text(card(h.target, 1))).toContain('no hace falta hacer nada');

    const startTwo = h.target.querySelector('[aria-label="Encender consola Sala"]');
    expect(startTwo.disabled).toBe(false);
    await click(h, startTwo);
    await settle(16);

    expect(bridge.requests.filter((r) => r.op === 'start_console').map((r) => r.console)).toEqual([
      1, 2,
    ]);
    expect(text(card(h.target, 2))).toContain('Avisos al encender');
    expect(text(card(h.target, 2))).toContain("local game 'x' is unavailable");
    expect(text(card(h.target, 1))).toContain('Encendiendo…');

    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: { running: true, session: { state: 'idle' } },
        2: { running: true, session: { state: 'idle' } },
      }),
    );
    pendingOne.resolve({ console: 1, running: true, warnings: [] });
    await settle(16);
    await settle(16);

    expect(text(card(h.target, 1))).toContain('Encendida');
    expect(h.target.querySelector('[aria-label="Apagar consola TV comedor"]')).toBeTruthy();
    expect(text(card(h.target, 1))).not.toContain('Encendiendo…');
  });

  it('shows per-console errors and timeout feedback, and load errors from the store', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', twoConsoles());
    const h = await bootReady(bridge);

    bridge.setFailure('start_console', (op) => {
      if (op.console === 1) {
        return {
          code: 'timeout',
          message: 'daemon did not answer POST /consoles/1/start in time',
        };
      }
      return { code: 'console_busy', message: 'console 2 is busy', status: 409 };
    });

    await click(h, h.target.querySelector('[aria-label="Encender consola TV comedor"]'));
    await settle(16);
    expect(text(card(h.target, 1))).toContain('Tiempo de espera agotado al encender TV comedor');
    expect(text(card(h.target, 1))).toContain('POST /consoles/1/start');
    expect(card(h.target, 1).querySelector('[role="alert"]')).toBeTruthy();
    expect(card(h.target, 2).querySelector('[role="alert"]')).toBeFalsy();
    expect(h.target.querySelector('[aria-label="Encender consola TV comedor"]').disabled).toBe(false);

    await click(h, h.target.querySelector('[aria-label="Encender consola Sala"]'));
    await settle(16);
    expect(text(card(h.target, 2))).toContain('No se pudo encender Sala');
    expect(text(card(h.target, 2))).toContain('console 2 is busy');
    expect(text(card(h.target, 1))).toContain('Tiempo de espera agotado');

    bridge.setFailure('consoles', {
      code: 'podman_unavailable',
      message: 'podman is not answering',
      status: 503,
    });
    bridge.emitEvent({
      type: 'game',
      seq: 90,
      console: 1,
      source: 'steam',
      id: '332310',
      state: 'running',
    });
    await settle(16);
    await settle(16);
    expect(text(h.target)).toContain('No se pudieron cargar las consolas');
    expect(text(h.target)).toContain('podman is not answering');

    bridge.setHandler('consoles', () => Promise.resolve(twoConsoles()));
    bridge.emitEvent({
      type: 'game',
      seq: 91,
      console: 1,
      source: 'steam',
      id: '332310',
      state: 'running',
    });
    await settle(16);
    await settle(16);
    expect(text(h.target)).not.toContain('No se pudieron cargar las consolas');
  });

  it('asks confirmation naming who and what, cancels with button or Escape, and accepts once', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [{ id: 'ana', name: 'Ana', state: 'in_use', console: 1, console_name: 'TV comedor' }],
    });
    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: {
          running: true,
          session: {
            state: 'active',
            profile: 'ana',
            access: 'play',
            game: { source: 'steam', id: '332310', name: 'LEGO Worlds', state: 'running' },
          },
        },
      }),
    );
    const h = await bootReady(bridge);
    const pendingStop = deferred();
    bridge.setHandler('stop_console', () => pendingStop.promise);

    const stopOne = () => h.target.querySelector('[aria-label="Apagar consola TV comedor"]');

    await click(h, stopOne());
    let dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(dialog.getAttribute('aria-modal')).toBe('true');
    expect(text(dialog)).toContain('¿Apagar TV comedor?');
    expect(text(dialog)).toContain('Ana');
    expect(text(dialog)).toContain('LEGO Worlds');
    expect(text(dialog)).toContain('se cerrará el juego');
    expect(bridge.requests.filter((r) => r.op === 'stop_console')).toHaveLength(0);

    await click(h, button(dialog, 'Cancelar'));
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'stop_console')).toHaveLength(0);

    await click(h, stopOne());
    dialog = h.target.querySelector('[role="dialog"]');
    await h.sync(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'stop_console')).toHaveLength(0);

    await click(h, stopOne());
    dialog = h.target.querySelector('[role="dialog"]');
    const accept = button(dialog, 'Sí, apagar');
    await h.sync(() => {
      accept.click();
      accept.click();
    });
    await settle();
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'stop_console')).toHaveLength(1);
    expect(bridge.requests.find((r) => r.op === 'stop_console').console).toBe(1);
    expect(stopOne().disabled).toBe(true);
    expect(text(card(h.target, 1))).toContain('Apagando…');

    bridge.setResponse(
      'consoles',
      twoConsoles({ 1: { running: false, session: { state: 'idle' } } }),
    );
    pendingStop.resolve({ console: 1, running: false });
    await settle(16);
    await settle(16);
    expect(text(card(h.target, 1))).toContain('Apagada');
  });

  it('confirms a session without a game by profile name and stops an idle console directly', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [{ id: 'leo', name: 'Leo', state: 'in_use', console: 2, console_name: 'Sala' }],
    });
    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: { running: true, session: { state: 'active', profile: 'leo', access: 'play' } },
        2: { running: true, session: { state: 'idle' } },
      }),
    );
    const h = await bootReady(bridge);
    bridge.setHandler('stop_console', (op) =>
      Promise.resolve({ console: op.console, running: false }),
    );

    await click(h, h.target.querySelector('[aria-label="Apagar consola TV comedor"]'));
    const dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('Leo');
    expect(text(dialog)).toContain('sesión abierta');
    expect(text(dialog)).not.toContain('juego');
    await click(h, button(dialog, 'Cancelar'));

    await click(h, h.target.querySelector('[aria-label="Apagar consola Sala"]'));
    await settle(16);
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'stop_console')).toHaveLength(1);
    expect(bridge.requests.find((r) => r.op === 'stop_console').console).toBe(2);
  });

  it('handles a console disappearing while busy without ghost feedback', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', twoConsoles());
    const h = await bootReady(bridge);

    const pending = deferred();
    bridge.setHandler('start_console', () => pending.promise);
    await h.sync(() => {
      h.target.querySelector('[aria-label="Encender consola TV comedor"]').click();
    });
    await settle();
    expect(text(card(h.target, 1))).toContain('Encendiendo…');

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 95,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
          consoles: [{ index: 2, name: 'Sala', port: 29089, running: false, session: { state: 'idle' } }],
        },
      }),
    );
    await settle();
    expect(card(h.target, 1)).toBeFalsy();
    expect(text(h.target)).toContain('Sala');

    pending.reject({ code: 'console_not_found', message: 'console 1 not found', status: 404 });
    await settle(16);
    expect(text(h.target)).not.toContain('console 1 not found');
    expect(h.target.querySelector('[role="alert"]')).toBeFalsy();

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 96,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
          consoles: [
            { index: 1, name: 'TV comedor', port: 28989, running: false, session: { state: 'idle' } },
            { index: 2, name: 'Sala', port: 29089, running: false, session: { state: 'idle' } },
          ],
        },
      }),
    );
    await settle();
    const back = card(h.target, 1);
    expect(back).toBeTruthy();
    expect(text(back)).toContain('Apagada');
    expect(text(back)).not.toContain('Encendiendo…');
    expect(back.querySelector('[role="alert"]')).toBeFalsy();
    expect(back.querySelector('[aria-label="Encender consola TV comedor"]').disabled).toBe(false);
  });

  it('updates console game state from events', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [{ id: 'ana', name: 'Ana', state: 'in_use', console: 1, console_name: 'TV comedor' }],
    });
    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: { running: true, session: { state: 'active', profile: 'ana', access: 'play' } },
      }),
    );
    const h = await bootReady(bridge);
    expect(text(card(h.target, 1))).not.toContain('LEGO Worlds');

    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: {
          running: true,
          session: {
            state: 'active',
            profile: 'ana',
            access: 'play',
            game: { source: 'steam', id: '332310', name: 'LEGO Worlds', state: 'opening', stage: 'launching', progress: 45 },
          },
        },
      }),
    );
    await h.sync(() =>
      bridge.emitEvent({
        type: 'game',
        seq: 100,
        console: 1,
        source: 'steam',
        id: '332310',
        state: 'opening',
      }),
    );
    await settle(16);
    await settle(16);
    expect(text(card(h.target, 1))).toContain('LEGO Worlds');
    expect(text(card(h.target, 1))).toContain('Abriendo');
    expect(text(card(h.target, 1))).toContain('Lanzando');
    expect(text(card(h.target, 1))).toContain('45%');

    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: { running: true, session: { state: 'active', profile: 'ana', access: 'play' } },
      }),
    );
    await h.sync(() =>
      bridge.emitEvent({
        type: 'game_ended',
        seq: 101,
        console: 1,
        source: 'steam',
        id: '332310',
        reason: 'exited',
      }),
    );
    await settle(16);
    await settle(16);
    expect(text(card(h.target, 1))).not.toContain('LEGO Worlds');
  });

  it('makes the rest of the app inert and keeps dialog focus while another action completes', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [{ id: 'ana', name: 'Ana', state: 'in_use', console: 1, console_name: 'TV comedor' }],
    });
    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: {
          running: true,
          session: {
            state: 'active',
            profile: 'ana',
            access: 'play',
            game: { source: 'steam', id: '332310', name: 'LEGO Worlds', state: 'running' },
          },
        },
      }),
    );
    const h = await bootReady(bridge);
    const pendingStart = deferred();
    bridge.setHandler('start_console', (op) => {
      if (op.console === 2) return pendingStart.promise;
      return Promise.resolve({ console: op.console, running: true, warnings: [] });
    });

    const startTwo = h.target.querySelector('[aria-label="Encender consola Sala"]');
    startTwo.focus();
    await h.sync(() => startTwo.click());
    await settle();

    await click(h, h.target.querySelector('[aria-label="Apagar consola TV comedor"]'));
    await settle();
    const dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    const cancel = button(dialog, 'Cancelar');
    expect(document.activeElement).toBe(cancel);
    expect(h.target.querySelector('header').hasAttribute('inert')).toBe(true);
    expect(h.target.querySelector('main').hasAttribute('inert')).toBe(true);
    expect(dialog.closest('[inert]')).toBeFalsy();

    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: {
          running: true,
          session: {
            state: 'active',
            profile: 'ana',
            access: 'play',
            game: { source: 'steam', id: '332310', name: 'LEGO Worlds', state: 'running' },
          },
        },
        2: { running: true, session: { state: 'idle' } },
      }),
    );
    pendingStart.resolve({ console: 2, running: true, warnings: [] });
    await settle(16);
    await settle(16);
    await h.sync(() => {});

    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();
    expect(document.activeElement).toBe(cancel);

    const stopTwo = h.target.querySelector('[aria-label="Apagar consola Sala"]');
    expect(stopTwo).toBeTruthy();
    await h.sync(() => stopTwo.click());
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'stop_console')).toHaveLength(0);
    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();

    await click(h, cancel);
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(h.target.querySelector('header').hasAttribute('inert')).toBe(false);
    expect(h.target.querySelector('main').hasAttribute('inert')).toBe(false);
  });

  it('restores focus only to the control whose focus was lost, never from another control', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', twoConsoles());
    const h = await bootReady(bridge);
    const pending = deferred();
    bridge.setHandler('start_console', (op) => {
      if (op.console === 1) return pending.promise;
      return Promise.resolve({ console: op.console, running: true, warnings: [] });
    });

    const startOne = h.target.querySelector('[aria-label="Encender consola TV comedor"]');
    startOne.focus();
    expect(document.activeElement).toBe(startOne);
    await h.sync(() => startOne.click());
    await settle();
    expect(startOne.disabled).toBe(true);
    startOne.blur();
    expect(document.activeElement).not.toBe(startOne);

    bridge.setResponse(
      'consoles',
      twoConsoles({ 1: { running: true, session: { state: 'idle' } } }),
    );
    pending.resolve({ console: 1, running: true, warnings: [] });
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    await settle();

    const stopOne = h.target.querySelector('[aria-label="Apagar consola TV comedor"]');
    expect(stopOne).toBeTruthy();
    expect(document.activeElement).toBe(stopOne);

    const pendingTwo = deferred();
    bridge.setHandler('start_console', (op) => {
      if (op.console === 2) return pendingTwo.promise;
      return Promise.resolve({ console: op.console, running: true, warnings: [] });
    });
    const startTwo = h.target.querySelector('[aria-label="Encender consola Sala"]');
    startTwo.focus();
    await h.sync(() => startTwo.click());
    await settle();
    startTwo.blur();
    const stopOneAgain = h.target.querySelector('[aria-label="Apagar consola TV comedor"]');
    stopOneAgain.focus();
    expect(document.activeElement).toBe(stopOneAgain);

    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: { running: true, session: { state: 'idle' } },
        2: { running: true, session: { state: 'idle' } },
      }),
    );
    pendingTwo.resolve({ console: 2, running: true, warnings: [] });
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    await settle();
    expect(document.activeElement).toBe(h.target.querySelector('[aria-label="Apagar consola TV comedor"]'));
  });

  it('updates the confirmation text on change and never acts on stale information', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [
        { id: 'ana', name: 'Ana', state: 'in_use', console: 1, console_name: 'TV comedor' },
        { id: 'leo', name: 'Leo', state: 'free' },
      ],
    });
    const gameConsole = (profile, gameName) => ({
      index: 1,
      name: 'TV comedor',
      port: 28989,
      running: true,
      session: {
        state: 'active',
        profile,
        access: 'play',
        game: { source: 'steam', id: '332310', name: gameName, state: 'running' },
      },
    });
    const second = { index: 2, name: 'Sala', port: 29089, running: false, session: { state: 'idle' } };
    bridge.setResponse('consoles', { consoles: [gameConsole('ana', 'LEGO Worlds'), second] });
    const h = await bootReady(bridge);

    await click(h, h.target.querySelector('[aria-label="Apagar consola TV comedor"]'));
    await settle();
    let dialog = h.target.querySelector('[role="dialog"]');
    expect(text(dialog)).toContain('Ana');
    expect(text(dialog)).toContain('LEGO Worlds');

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 110,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [
            { id: 'ana', name: 'Ana', state: 'free' },
            { id: 'leo', name: 'Leo', state: 'in_use', console: 1, console_name: 'TV comedor' },
          ],
          consoles: [gameConsole('leo', 'Stardew Valley'), second],
        },
      }),
    );
    await settle();
    dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('Leo');
    expect(text(dialog)).toContain('Stardew Valley');
    expect(text(dialog)).not.toContain('Ana');
    expect(text(dialog)).not.toContain('LEGO Worlds');

    const accept = button(dialog, 'Sí, apagar');
    bridge.emitEvent({
      type: 'state',
      seq: 111,
      snapshot: {
        ready: true,
        rebuild_error: null,
        profiles: [{ id: 'leo', name: 'Leo', state: 'free' }],
        consoles: [
          { index: 1, name: 'TV comedor', port: 28989, running: false, session: { state: 'idle' } },
          second,
        ],
      },
    });
    await h.sync(() => accept.click());
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'stop_console')).toHaveLength(0);
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
  });

  it('closes the confirmation when the confirmed console disappears or stops', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [{ id: 'ana', name: 'Ana', state: 'in_use', console: 1, console_name: 'TV comedor' }],
    });
    const runningOne = {
      index: 1,
      name: 'TV comedor',
      port: 28989,
      running: true,
      session: {
        state: 'active',
        profile: 'ana',
        access: 'play',
        game: { source: 'steam', id: '332310', name: 'LEGO Worlds', state: 'running' },
      },
    };
    const second = { index: 2, name: 'Sala', port: 29089, running: false, session: { state: 'idle' } };
    bridge.setResponse('consoles', { consoles: [runningOne, second] });
    const h = await bootReady(bridge);

    await click(h, h.target.querySelector('[aria-label="Apagar consola TV comedor"]'));
    await settle();
    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 120,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'ana', name: 'Ana', state: 'free' }],
          consoles: [
            { index: 1, name: 'TV comedor', port: 28989, running: false, session: { state: 'idle' } },
            second,
          ],
        },
      }),
    );
    await settle();
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 121,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'ana', name: 'Ana', state: 'in_use', console: 1, console_name: 'TV comedor' }],
          consoles: [runningOne, second],
        },
      }),
    );
    await settle();
    await click(h, h.target.querySelector('[aria-label="Apagar consola TV comedor"]'));
    await settle();
    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 122,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'ana', name: 'Ana', state: 'free' }],
          consoles: [second],
        },
      }),
    );
    await settle();
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
  });
});
