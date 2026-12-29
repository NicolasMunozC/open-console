import { describe, it, expect, afterEach, vi } from 'vitest';
import { mount, unmount, flushSync, tick } from 'svelte';
import ConsolesView from '../src/views/ConsolesView.svelte';
import { makeManualBridge, mountApp, ops, settle, text } from './helpers.js';
import { normalizeDevices, normalizePairingRequests } from '../src/lib/pairing.js';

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

const PROFILES = {
  profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
};
const R = '0123456789abcdef0123456789abcdef';
const con = (i, running = true, extra = {}) => ({
  index: i,
  name: `C${i}`,
  port: 28989 + (i - 1) * 100,
  running,
  session: { state: 'idle' },
  ...extra,
});
const btn = (root, label) =>
  [...root.querySelectorAll('button')].find(
    (el) =>
      el.getAttribute('aria-label') === label ||
      (el.textContent || '').replace(/\s+/g, ' ').trim() === label,
  );
const card = (h, i) => h.target.querySelector(`[data-console-index="${i}"]`);

async function flush(h, rounds = 2) {
  for (let i = 0; i < rounds; i += 1) {
    await settle(30);
    await h.sync(() => {});
  }
}

async function boot(bridge, consoles = [con(1, true)]) {
  const b = bridge;
  b.setResponse('profiles', PROFILES);
  b.setResponse('status', { ready: true, rebuild_error: null, version: '0.1.0' });
  b.setResponse('consoles', { consoles });
  const h = await mountApp(b);
  cleanup.push(h.destroy);
  await h.sync(() => b.emitConnection('ready'));
  await flush(h);
  b.clearRequests();
  return h;
}

async function click(h, el) {
  expect(el).toBeTruthy();
  await h.sync(() => el.click());
  await flush(h);
}

const stateEvent = (consoles) => ({
  type: 'state',
  seq: 600,
  snapshot: { ready: true, rebuild_error: null, profiles: PROFILES.profiles, consoles },
});

describe('consoles advisories', () => {
  it('keeps the confirmed running state when the refresh after start is not applied', async () => {
    const b = makeManualBridge();
    b.setResponse('devices', { devices: [] });
    const h = await boot(b, [con(1, false)]);
    b.setHandler('start_console', () => Promise.resolve({ console: 1, running: true, warnings: [] }));
    b.setHandler('consoles', () =>
      Promise.reject({ code: 'transport', message: 'connection reset by peer' }),
    );
    await click(h, btn(h.target, 'Encender consola C1'));
    await flush(h);
    const view = text(card(h, 1));
    expect(view).toContain('Encendida');
    expect(btn(card(h, 1), 'Apagar consola C1')).toBeTruthy();
    expect(btn(card(h, 1), 'Encender consola C1')).toBeFalsy();
  });

  it('keeps the confirmed running state when a bounded power wait resolves later without applying', async () => {
    vi.useFakeTimers();
    const b = makeManualBridge();
    b.setResponse('devices', { devices: [] });
    const h = await boot(b, [con(1, false)]);
    let rejectConsoles;
    b.setHandler('start_console', () => Promise.resolve({ console: 1, running: true, warnings: [] }));
    b.setHandler('consoles', () => new Promise((_resolve, reject) => (rejectConsoles = reject)));
    await h.sync(() => btn(h.target, 'Encender consola C1').click());
    await settle(10);
    await vi.advanceTimersByTimeAsync(10000);
    await flush(h);
    expect(text(card(h, 1))).toContain('Encendida');
    expect(btn(card(h, 1), 'Apagar consola C1')).toBeTruthy();
    expect(btn(card(h, 1), 'Apagar consola C1').disabled).toBe(false);
    // The delayed answer fails and is not applied, so it must not clear the confirmed state.
    rejectConsoles({ code: 'transport', message: 'connection reset by peer' });
    await settle(10);
    await flush(h);
    expect(text(card(h, 1))).toContain('Encendida');
  });

  it('clears the confirmed running state when fresh console data arrives after a failed refresh', async () => {
    const b = makeManualBridge();
    b.setResponse('devices', { devices: [] });
    const h = await boot(b, [con(1, false)]);
    b.setHandler('start_console', () => Promise.resolve({ console: 1, running: true, warnings: [] }));
    b.setHandler('consoles', () =>
      Promise.reject({ code: 'transport', message: 'connection reset by peer' }),
    );
    await click(h, btn(h.target, 'Encender consola C1'));
    await flush(h);
    expect(text(card(h, 1))).toContain('Encendida');

    // A later fresh listing says the console is stopped; the old override must not stick.
    b.setHandler('consoles', () => Promise.resolve({ consoles: [con(1, false)] }));
    await h.sync(() => b.emitEvent(stateEvent([con(1, false)])));
    await flush(h);
    expect(text(card(h, 1))).toContain('Apagada');
    expect(btn(card(h, 1), 'Encender consola C1')).toBeTruthy();
  });

  it('handles a rejected refresh after start without an unhandled rejection', async () => {
    const seen = [];
    const onUnhandled = (err) => seen.push(err);
    process.on('unhandledRejection', onUnhandled);
    try {
      const b = makeManualBridge();
      b.setHandler('start_console', () =>
        Promise.resolve({ console: 1, running: true, warnings: [] }),
      );
      const target = document.createElement('div');
      document.body.appendChild(target);
      const store = {
        refresh: () => Promise.reject(new Error('refresh failed')),
        refreshFresh: () => Promise.reject(new Error('refresh failed')),
      };
      const app = mount(ConsolesView, {
        target,
        props: {
          viewState: {
            connection: 'ready',
            ready: true,
            resyncSeq: 0,
            errors: {},
            consoles: [con(1, false)],
            profiles: PROFILES.profiles,
            games: [],
            stale: {},
          },
          bridge: b,
          store,
          announce: () => {},
        },
      });
      cleanup.push(async () => {
        await unmount(app);
        target.remove();
      });
      await tick();
      await flushSync(() => target.querySelector('[aria-label="Encender consola C1"]').click());
      await settle(20);
      await tick();
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(seen).toEqual([]);
      expect(text(card({ target }, 1))).toContain('Encendida');
    } finally {
      process.off('unhandledRejection', onUnhandled);
    }
  });

  it('closes the create form when the new console appears in a later list update', async () => {
    const b = makeManualBridge();
    b.setHandler('consoles', () => ({ consoles: [] }));
    b.setHandler('add_console', () => ({
      console: { index: 1, name: 'Sala', port: 28989 },
      skipped: [],
    }));
    const h = await boot(b, []);
    await click(h, btn(h.target, 'Crear mi primera consola'));
    await click(h, btn(h.target, 'Crear consola'));
    expect(h.target.querySelector('#console-name')).toBeFalsy();
    await h.sync(() => b.emitEvent(stateEvent([con(1, false)])));
    await flush(h);
    expect(h.target.querySelector('#console-name')).toBeFalsy();
    expect(card(h, 1)).toBeTruthy();
  });

  it('reads the confirmed running state in the pairing effect instead of closing a just-opened panel', async () => {
    const b = makeManualBridge();
    b.setResponse('devices', { devices: [] });
    b.setResponse('pairing_requests', { requests: [] });
    const h = await boot(b, [con(1, false)]);
    const consolesFetch = deferred();
    b.setHandler('start_console', () => Promise.resolve({ console: 1, running: true, warnings: [] }));
    b.setHandler('consoles', () => consolesFetch.promise);
    await click(h, btn(h.target, 'Encender consola C1'));
    await flush(h);
    const pair = btn(card(h, 1), 'Emparejar dispositivo en C1');
    expect(pair).toBeTruthy();
    await click(h, pair);
    const panel = card(h, 1).querySelector('[data-pairing-panel]');
    expect(panel).toBeTruthy();
    expect(text(card(h, 1))).not.toContain('La consola se apagó');
    consolesFetch.resolve({ consoles: [con(1, true)] });
  });

  it('treats responses without devices or requests as failed reads, not empty lists', async () => {
    expect(normalizeDevices({})).toMatchObject({ devices: [], unreadable: 1 });
    expect(normalizeDevices({ devices: undefined })).toMatchObject({ devices: [], unreadable: 1 });
    expect(normalizePairingRequests({})).toMatchObject({ requests: [], unreadable: 1 });
    expect(normalizePairingRequests({ requests: undefined })).toMatchObject({
      requests: [],
      unreadable: 1,
    });

    const b = makeManualBridge();
    b.setResponse('devices', {});
    const h = await boot(b, [con(1, true)]);
    const view = text(card(h, 1));
    expect(view).not.toContain('no tiene ningún dispositivo emparejado');
    expect(btn(card(h, 1), 'Emparejar dispositivo en C1')).toBeFalsy();

    const b2 = makeManualBridge();
    b2.setResponse('devices', { devices: [] });
    b2.setResponse('pairing_requests', {});
    const h2 = await boot(b2, [con(1, true)]);
    await click(h2, btn(card(h2, 1), 'Emparejar dispositivo en C1'));
    expect(text(card(h2, 1))).toContain('1 solicitud de PIN que no se puede leer');
  });

  it('retries a timed-out requests poll, tells it calmly after several and clears it on recovery', async () => {
    vi.useFakeTimers();
    const b = makeManualBridge();
    b.setResponse('devices', { devices: [] });
    let poll = 0;
    b.setHandler('pairing_requests', () => {
      poll += 1;
      if (poll === 1) {
        return Promise.resolve({ requests: [{ id: R, name: 'deck', address: '' }] });
      }
      if (poll <= 4) return Promise.reject({ code: 'timeout', message: 'request timed out' });
      return Promise.resolve({ requests: [{ id: R, name: 'deck', address: '' }] });
    });
    const h = await boot(b, [con(1, true)]);
    await click(h, btn(card(h, 1), 'Emparejar dispositivo en C1'));
    await settle(20);
    await h.sync(() => {});
    expect(text(card(h, 1))).toContain('deck');

    // One timeout keeps the panel open and does not say the connection was lost.
    await vi.advanceTimersByTimeAsync(1600);
    await settle(20);
    await h.sync(() => {});
    expect(card(h, 1).querySelector('[data-pairing-panel]')).toBeTruthy();
    expect(text(card(h, 1))).not.toContain('Se perdió la conexión');

    // A second timeout still retries.
    await vi.advanceTimersByTimeAsync(1600);
    await settle(20);
    await h.sync(() => {});
    expect(card(h, 1).querySelector('[data-pairing-panel]')).toBeTruthy();

    // After several consecutive timeouts it says so calmly and keeps the panel open.
    await vi.advanceTimersByTimeAsync(1600);
    await settle(20);
    await h.sync(() => {});
    expect(card(h, 1).querySelector('[data-pairing-panel]')).toBeTruthy();
    expect(text(card(h, 1))).not.toContain('Se perdió la conexión');
    expect(text(card(h, 1))).toContain('no respondió');
    expect(text(card(h, 1))).toContain('se volverá a intentar');

    // Recovery clears the error text.
    await vi.advanceTimersByTimeAsync(1600);
    await settle(20);
    await h.sync(() => {});
    expect(card(h, 1).querySelector('[data-pairing-panel]')).toBeTruthy();
    expect(text(card(h, 1))).not.toContain('no respondió');
    expect(text(card(h, 1))).toContain('deck');
  });

  it('keeps the pairing panel paused while rebuilding and resumes on ready', async () => {
    vi.useFakeTimers();
    const b = makeManualBridge();
    b.setResponse('devices', { devices: [] });
    b.setResponse('pairing_requests', {
      requests: [{ id: R, name: 'deck', address: '' }],
    });
    const h = await boot(b, [con(1, true)]);
    await click(h, btn(card(h, 1), 'Emparejar dispositivo en C1'));
    await settle(20);
    await h.sync(() => {});
    const before = b.requests.filter((r) => r.op === 'pairing_requests').length;
    expect(before).toBeGreaterThan(0);

    await h.sync(() => b.emitConnection('rebuilding'));
    await flush(h);
    expect(card(h, 1).querySelector('[data-pairing-panel]')).toBeTruthy();
    await vi.advanceTimersByTimeAsync(10000);
    await settle(20);
    expect(b.requests.filter((r) => r.op === 'pairing_requests')).toHaveLength(before);

    await h.sync(() => b.emitConnection('ready'));
    await flush(h);
    await vi.advanceTimersByTimeAsync(2000);
    await settle(20);
    await h.sync(() => {});
    expect(card(h, 1).querySelector('[data-pairing-panel]')).toBeTruthy();
    expect(b.requests.filter((r) => r.op === 'pairing_requests').length).toBeGreaterThan(before);
  });

  it('treats rebuilding with a PIN in flight as an unknown outcome and refetches devices', async () => {
    vi.useFakeTimers();
    const b = makeManualBridge();
    b.setResponse('devices', { devices: [] });
    b.setResponse('pairing_requests', {
      requests: [{ id: R, name: 'deck', address: '' }],
    });
    const pin = deferred();
    b.setHandler('pairing_pin', () => pin.promise);
    const h = await boot(b, [con(1, true)]);
    await click(h, btn(card(h, 1), 'Emparejar dispositivo en C1'));
    await settle(20);
    await h.sync(() => {});
    const input = card(h, 1).querySelector('input[name="pin"]');
    input.value = '1234';
    input.dispatchEvent(new Event('input', { bubbles: true }));
    await click(h, btn(card(h, 1), 'Emparejar'));
    expect(pin).toBeTruthy();
    await h.sync(() => b.emitConnection('rebuilding'));
    await flush(h);
    expect(card(h, 1).querySelector('[data-pairing-panel]')).toBeFalsy();
    expect(text(card(h, 1))).toContain('No se sabe si el emparejamiento terminó');
    b.clearRequests();
    await h.sync(() => b.emitConnection('ready'));
    await flush(h);
    await vi.advanceTimersByTimeAsync(2000);
    await settle(20);
    expect(b.requests.filter((r) => r.op === 'devices').length).toBeGreaterThan(0);
  });

  it('disables Actualizar lista in the create form with a reason when there is no connection', async () => {
    const b = makeManualBridge();
    b.setHandler('add_console', () => {
      throw { code: 'timeout', message: 'request timed out' };
    });
    const h = await boot(b, [con(1, true)]);
    await click(h, btn(h.target, '+ Nueva consola'));
    await click(h, btn(h.target, 'Crear consola'));
    const view = h.target.querySelector('[data-section="consoles"]');
    expect(text(view)).toContain('No se sabe si la consola se creó');
    await h.sync(() => b.emitConnection('stopped'));
    await flush(h);
    const retry = btn(view, 'Actualizar lista');
    expect(retry).toBeTruthy();
    expect(retry.disabled).toBe(true);
    expect(text(view)).toContain('cuando vuelva la conexión');
  });

  it('disables Actualizar lista with a reason when there is no connection', async () => {
    const b = makeManualBridge();
    let added = false;
    b.setHandler('add_console', () => {
      added = true;
      return { console: { index: 2, name: 'Sala', port: 29089 }, skipped: [] };
    });
    b.setHandler('consoles', () => ({ consoles: [con(1, true)] }));
    const h = await boot(b, [con(1, true)]);
    await click(h, btn(h.target, '+ Nueva consola'));
    await click(h, btn(h.target, 'Crear consola'));
    expect(added).toBe(true);
    const view = h.target.querySelector('[data-section="consoles"]');
    expect(text(view)).toContain('no se pudo actualizar la lista');
    await h.sync(() => b.emitConnection('stopped'));
    await flush(h);
    const retry = btn(view, 'Actualizar lista');
    expect(retry).toBeTruthy();
    expect(retry.disabled).toBe(true);
    expect(text(view)).toContain('cuando vuelva la conexión');
  });
});

describe('whole-app verification advisories', () => {
  const dev = (uuid, name = uuid) => ({ name, uuid, enabled: true });

  it('clears the pairing-ready notice after unpairing and after the console is turned off', async () => {
    const b = makeManualBridge();
    let list = [];
    b.setResponse('devices', () => ({ devices: list }));
    b.setResponse('pairing_requests', { requests: [{ id: R, name: 'deck', address: '' }] });
    const consoles = [con(1, true)];
    b.setHandler('consoles', () => ({ consoles }));
    b.setHandler('pairing_pin', () => {
      list = [dev('u-deck', 'deck')];
      return { paired: dev('u-deck', 'deck'), remaining: [] };
    });
    b.setHandler('unpair_device', () => {
      list = [];
      return { removed: true };
    });
    b.setHandler('stop_console', () => {
      consoles[0] = con(1, false);
      return { console: 1, running: false };
    });
    const h = await boot(b, [con(1, true)]);
    await click(h, btn(card(h, 1), 'Emparejar dispositivo en C1'));
    await settle(20);
    await h.sync(() => {});
    const input = card(h, 1).querySelector('input[name="pin"]');
    await h.sync(() => {
      input.value = '1234';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, btn(card(h, 1), 'Emparejar'));
    await flush(h, 3);
    expect(text(card(h, 1))).toContain('se emparejó con C1');
    expect(text(card(h, 1))).toContain('lista para usarse');

    await click(h, btn(card(h, 1), 'Desemparejar deck de C1'));
    await click(h, btn(h.target.querySelector('[role="dialog"]'), 'Sí, desemparejar'));
    await flush(h, 3);
    expect(text(card(h, 1))).not.toContain('se emparejó con C1');
    expect(text(card(h, 1))).not.toContain('lista para usarse');
  });

  it('clears the pairing-ready notice when the console turns off', async () => {
    const b = makeManualBridge();
    let list = [];
    b.setResponse('devices', () => ({ devices: list }));
    b.setResponse('pairing_requests', { requests: [{ id: R, name: 'deck', address: '' }] });
    const consoles = [con(1, true)];
    b.setHandler('consoles', () => ({ consoles }));
    b.setHandler('pairing_pin', () => {
      list = [dev('u-deck', 'deck')];
      return { paired: dev('u-deck', 'deck'), remaining: [] };
    });
    b.setHandler('stop_console', () => {
      consoles[0] = con(1, false);
      return { console: 1, running: false };
    });
    const h = await boot(b, [con(1, true)]);
    await click(h, btn(card(h, 1), 'Emparejar dispositivo en C1'));
    await settle(20);
    await h.sync(() => {});
    const input = card(h, 1).querySelector('input[name="pin"]');
    await h.sync(() => {
      input.value = '1234';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, btn(card(h, 1), 'Emparejar'));
    await flush(h, 3);
    expect(text(card(h, 1))).toContain('se emparejó con C1');
    const stop = btn(card(h, 1), 'Apagar consola C1');
    await click(h, stop);
    await flush(h, 3);
    expect(text(card(h, 1))).not.toContain('se emparejó con C1');
    expect(text(card(h, 1))).not.toContain('lista para usarse');
  });

  it('keeps the wrong-PIN message until a new request arrives and clears old messages on the new one', async () => {
    vi.useFakeTimers();
    try {
      const b = makeManualBridge();
      b.setResponse('devices', { devices: [] });
      let requests = [{ id: R, name: 'deck', address: '' }];
      b.setResponse('pairing_requests', () => ({ requests }));
      b.setFailure('pairing_pin', { code: 'pin_rejected', message: 'wrong pin', status: 409 });
      const h = await boot(b, [con(1, true)]);
      await click(h, btn(card(h, 1), 'Emparejar dispositivo en C1'));
      await settle(20);
      await h.sync(() => {});
      expect(text(card(h, 1))).toContain('deck quiere emparejarse con C1');
      const input = card(h, 1).querySelector('input[name="pin"]');
      await h.sync(() => {
        input.value = '1234';
        input.dispatchEvent(new Event('input', { bubbles: true }));
      });
      await click(h, btn(card(h, 1), 'Emparejar'));
      await settle(20);
      await h.sync(() => {});
      let view = text(card(h, 1));
      expect(view).toContain('Ese PIN no vale');
      expect(view).not.toContain('La solicitud de PIN expiró');

      // The old request disappears; no new one yet: the wrong-PIN message stays.
      requests = [];
      await vi.advanceTimersByTimeAsync(1600);
      await settle(20);
      await h.sync(() => {});
      view = text(card(h, 1));
      expect(view).not.toContain('La solicitud de PIN expiró');
      expect(view).toContain('Ese PIN no vale');

      // Moonlight now shows a new request: old messages are cleared.
      const R2 = 'fedcba9876543210fedcba9876543210';
      requests = [{ id: R2, name: 'phone', address: '' }];
      await vi.advanceTimersByTimeAsync(1600);
      await settle(20);
      await h.sync(() => {});
      view = text(card(h, 1));
      expect(view).toContain('phone quiere emparejarse con C1');
      expect(view).not.toContain('Ese PIN no vale');
      expect(view).not.toContain('La solicitud de PIN expiró');
    } finally {
      vi.useRealTimers();
    }
  });
});
