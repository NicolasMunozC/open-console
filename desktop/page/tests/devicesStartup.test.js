import { describe, it, expect, afterEach, vi } from 'vitest';
import { makeManualBridge, mountApp, settle, text } from './helpers.js';

let cleanup = [];

afterEach(async () => {
  vi.useRealTimers();
  for (const fn of cleanup.reverse()) await fn();
  cleanup = [];
  document.body.innerHTML = '';
});

const con = (running = true, extra = {}) => ({
  index: 1,
  name: 'Sala',
  port: 28989,
  running,
  session: { state: 'idle' },
  ...extra,
});

const stateEvent = (consoles, seq = 700) => ({
  type: 'state',
  seq,
  snapshot: { ready: true, rebuild_error: null, profiles: [], consoles },
});

function card(h) {
  return h.target.querySelector('[data-console-index="1"]');
}

function button(root, label) {
  return [...root.querySelectorAll('button')].find(
    (el) =>
      el.getAttribute('aria-label') === label ||
      (el.textContent || '').replace(/\s+/g, ' ').trim() === label,
  );
}

async function flush(h, rounds = 2) {
  for (let i = 0; i < rounds; i += 1) {
    await settle(30);
    await h.sync(() => {});
  }
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function bootRunning(bridge, consoles = [con(true)]) {
  bridge.setResponse('consoles', { consoles });
  const h = await mountApp(bridge);
  cleanup.push(h.destroy);
  await h.sync(() => bridge.emitConnection('ready'));
  await flush(h);
  return h;
}

describe('device list while Sunshine is still starting', () => {
  it('shows calm waiting text on sunshine_unavailable and recovers by itself without overlap', async () => {
    vi.useFakeTimers();
    const bridge = makeManualBridge();
    let calls = 0;
    let second = null;
    bridge.setHandler('devices', () => {
      calls += 1;
      if (calls === 1) throw { code: 'sunshine_unavailable', message: 'sunshine did not answer' };
      if (calls === 2) {
        second = deferred();
        return second.promise;
      }
      return { console: 1, devices: [{ name: 'Tablet', uuid: 'tab-1', enabled: true }] };
    });

    const h = await bootRunning(bridge);
    let view = text(card(h));
    expect(view).toContain('La consola está terminando de arrancar');
    expect(view).not.toContain('Sunshine no responde');
    expect(view).not.toContain('sunshine_unavailable');
    expect(view).not.toContain('no tiene ningún dispositivo emparejado');
    expect(card(h).querySelector('[role="alert"]')).toBeFalsy();
    expect(button(card(h), 'Emparejar dispositivo en Sala')).toBeFalsy();
    const waitingNode = card(h).querySelector('[data-device-waiting]');
    expect(waitingNode).toBeTruthy();
    expect(calls).toBe(1);

    await vi.advanceTimersByTimeAsync(1500);
    await flush(h);
    expect(calls).toBe(2);
    expect(card(h).querySelector('[data-device-waiting]')).toBe(waitingNode);

    // A pending retry must not start another request while it waits.
    await vi.advanceTimersByTimeAsync(5000);
    await flush(h);
    expect(calls).toBe(2);

    second.reject({ code: 'sunshine_unavailable', message: 'still booting' });
    await flush(h);
    view = text(card(h));
    expect(view).toContain('La consola está terminando de arrancar');
    expect(card(h).querySelector('[role="alert"]')).toBeFalsy();
    // The waiting sentence is not recreated on each retry, so it is not
    // announced again and again by a screen reader.
    expect(card(h).querySelector('[data-device-waiting]')).toBe(waitingNode);

    await vi.advanceTimersByTimeAsync(1500);
    await flush(h);
    expect(calls).toBe(3);
    view = text(card(h));
    expect(view).not.toContain('La consola está terminando de arrancar');
    expect(view).toContain('Tablet');
    expect(card(h).querySelector('[data-device-waiting]')).toBeFalsy();
  });

  it('shows the error once the grace period is exhausted and Reintentar starts a fresh attempt', async () => {
    vi.useFakeTimers();
    const bridge = makeManualBridge();
    let healthy = false;
    let calls = 0;
    bridge.setHandler('devices', () => {
      calls += 1;
      if (!healthy) throw { code: 'sunshine_unavailable', message: 'still booting' };
      return { console: 1, devices: [{ name: 'Tablet', uuid: 'tab-1', enabled: true }] };
    });

    const h = await bootRunning(bridge);
    expect(text(card(h))).toContain('La consola está terminando de arrancar');
    await vi.advanceTimersByTimeAsync(59000);
    await flush(h);
    expect(text(card(h))).toContain('La consola está terminando de arrancar');
    expect(card(h).querySelector('[role="alert"]')).toBeFalsy();

    await vi.advanceTimersByTimeAsync(2000);
    await flush(h);
    let view = text(card(h));
    expect(view).toContain('Sunshine no responde');
    expect(view).toContain('sunshine_unavailable');
    expect(view).not.toContain('La consola está terminando de arrancar');
    expect(card(h).querySelector('[role="alert"]')).toBeTruthy();
    const retry = button(card(h), 'Reintentar');
    expect(retry).toBeTruthy();

    const afterGrace = calls;
    await vi.advanceTimersByTimeAsync(10000);
    await flush(h);
    expect(calls).toBe(afterGrace);

    await h.sync(() => retry.click());
    await flush(h);
    view = text(card(h));
    expect(view).toContain('La consola está terminando de arrancar');
    expect(card(h).querySelector('[role="alert"]')).toBeFalsy();
    const freshAttemptCalls = calls;
    await vi.advanceTimersByTimeAsync(1500);
    await flush(h);
    expect(calls).toBe(freshAttemptCalls + 1);

    healthy = true;
    await vi.advanceTimersByTimeAsync(1500);
    await flush(h);
    expect(text(card(h))).toContain('Tablet');
  });

  it('shows other device-list errors immediately', async () => {
    vi.useFakeTimers();
    const bridge = makeManualBridge();
    let calls = 0;
    bridge.setHandler('devices', () => {
      calls += 1;
      throw { code: 'sunshine_auth_failed', message: 'sunshine rejected the daemon' };
    });

    const h = await bootRunning(bridge);
    const view = text(card(h));
    expect(view).toContain('Sunshine rechazó la conexión del servicio');
    expect(view).toContain('sunshine_auth_failed');
    expect(view).not.toContain('La consola está terminando de arrancar');
    expect(card(h).querySelector('[role="alert"]')).toBeTruthy();
    expect(button(card(h), 'Reintentar')).toBeTruthy();
    const before = calls;
    await vi.advanceTimersByTimeAsync(70000);
    await flush(h);
    expect(calls).toBe(before);
  });

  it('cancels pending retries when the console stops', async () => {
    vi.useFakeTimers();
    const bridge = makeManualBridge();
    let calls = 0;
    bridge.setHandler('devices', () => {
      calls += 1;
      throw { code: 'sunshine_unavailable', message: 'still booting' };
    });

    const h = await bootRunning(bridge);
    expect(text(card(h))).toContain('La consola está terminando de arrancar');
    expect(calls).toBe(1);

    await h.sync(() => bridge.emitEvent(stateEvent([con(false)])));
    await flush(h);
    expect(text(card(h))).toContain('Enciende la consola para ver qué dispositivo tiene emparejado');
    expect(text(card(h))).not.toContain('La consola está terminando de arrancar');

    const stoppedCalls = calls;
    await vi.advanceTimersByTimeAsync(70000);
    await flush(h);
    expect(calls).toBe(stoppedCalls);
    expect(card(h).querySelector('[role="alert"]')).toBeFalsy();
  });

  it('begins again with a fresh grace period when the console is started again', async () => {
    vi.useFakeTimers();
    const bridge = makeManualBridge();
    let healthy = false;
    let calls = 0;
    bridge.setHandler('devices', () => {
      calls += 1;
      if (!healthy) throw { code: 'sunshine_unavailable', message: 'still booting' };
      return { console: 1, devices: [{ name: 'Tablet', uuid: 'tab-1', enabled: true }] };
    });

    const h = await bootRunning(bridge);
    await h.sync(() => bridge.emitEvent(stateEvent([con(false)], 701)));
    await flush(h);
    const stoppedCalls = calls;
    await vi.advanceTimersByTimeAsync(70000);
    await flush(h);
    expect(calls).toBe(stoppedCalls);

    await h.sync(() => bridge.emitEvent(stateEvent([con(true)], 702)));
    await flush(h);
    expect(calls).toBe(stoppedCalls + 1);
    expect(text(card(h))).toContain('La consola está terminando de arrancar');

    healthy = true;
    await vi.advanceTimersByTimeAsync(1500);
    await flush(h);
    expect(text(card(h))).toContain('Tablet');
  });

  it('cancels pending retries when the console changes', async () => {
    vi.useFakeTimers();
    const bridge = makeManualBridge();
    let calls = 0;
    let second = null;
    bridge.setHandler('devices', () => {
      calls += 1;
      if (calls === 1) throw { code: 'sunshine_unavailable', message: 'still booting' };
      second = deferred();
      return second.promise;
    });

    const h = await bootRunning(bridge);
    expect(calls).toBe(1);

    await h.sync(() =>
      bridge.emitEvent(
        stateEvent([con(true, { name: 'Sala 2', port: 29089 })], 703),
      ),
    );
    await flush(h);
    expect(calls).toBe(2);

    await vi.advanceTimersByTimeAsync(5000);
    await flush(h);
    expect(calls).toBe(2);

    second.resolve({
      console: 1,
      devices: [{ name: 'Nuevo', uuid: 'new-1', enabled: true }],
    });
    await flush(h);
    expect(text(card(h))).toContain('Nuevo');
  });

  it('ignores a stale device list answer from an earlier run', async () => {
    vi.useFakeTimers();
    const bridge = makeManualBridge();
    let calls = 0;
    const first = deferred();
    bridge.setHandler('devices', () => {
      calls += 1;
      if (calls === 1) return first.promise;
      return { console: 1, devices: [{ name: 'Nuevo', uuid: 'new-1', enabled: true }] };
    });

    const h = await bootRunning(bridge);
    expect(calls).toBe(1);

    await h.sync(() =>
      bridge.emitEvent(
        stateEvent([con(true, { name: 'Sala 2', port: 29089 })], 704),
      ),
    );
    await flush(h);
    expect(calls).toBe(2);
    expect(text(card(h))).toContain('Nuevo');

    first.resolve({
      console: 1,
      devices: [{ name: 'Viejo', uuid: 'old-1', enabled: true }],
    });
    await flush(h);
    expect(text(card(h))).toContain('Nuevo');
    expect(text(card(h))).not.toContain('Viejo');
  });

  it('cancels pending retries when the card unmounts', async () => {
    vi.useFakeTimers();
    const bridge = makeManualBridge();
    let calls = 0;
    bridge.setHandler('devices', () => {
      calls += 1;
      throw { code: 'sunshine_unavailable', message: 'still booting' };
    });

    const h = await bootRunning(bridge);
    expect(calls).toBe(1);
    await h.destroy();
    cleanup = cleanup.filter((fn) => fn !== h.destroy);

    await vi.advanceTimersByTimeAsync(70000);
    await settle(30);
    expect(calls).toBe(1);
  });
});
