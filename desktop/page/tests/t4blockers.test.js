import { describe, it, expect, afterEach, vi } from 'vitest';
import { makeManualBridge, mountApp, settle, text } from './helpers.js';
import { createAdminStore } from '../src/store.js';
import { createConsoleError } from '../src/lib/consoleAdmin.js';
import { unpairErrorMessage, devicesErrorMessage } from '../src/lib/pairing.js';

let cleanup = [];
afterEach(async () => { vi.useRealTimers(); for (const f of cleanup.reverse()) await f(); cleanup = []; document.body.innerHTML = ''; });
const R = '0123456789abcdef0123456789abcdef';
const con = (i, running) => ({ index: i, name: `C${i}`, port: 28989 + (i - 1) * 100, running, session: { state: 'idle' } });
const dev = (uuid) => ({ name: uuid, uuid, enabled: true });
const state = (consoles) => ({ type: 'state', snapshot: { ready: true, consoles, profiles: [] } });
async function flush(h) { for (let i = 0; i < 2; i++) { await settle(30); await h.sync(() => {}); } }
async function boot(b) { const h = await mountApp(b); cleanup.push(h.destroy); await h.sync(() => b.emitConnection('ready')); await flush(h); b.clearRequests(); return h; }
const btn = (root, l) => [...root.querySelectorAll('button')].find((e) => e.getAttribute('aria-label') === l || e.textContent.trim() === l);
const card = (h, i) => h.target.querySelector(`[data-console-index="${i}"]`);
const dialog = (h) => h.target.querySelector('[role="dialog"]');
async function click(h, el) { expect(el).toBeTruthy(); await h.sync(() => el.click()); await flush(h); }
const event = async (h, b, e) => { await h.sync(() => b.emitEvent(e)); await flush(h); };
const EMPTY = 'no tiene ningún dispositivo';

function bridge(consoles, list) {
  const b = makeManualBridge();
  b.setResponse('consoles', { consoles });
  b.setResponse('devices', () => ({ devices: list() }));
  b.setResponse('pairing_requests', { requests: [{ id: R, name: 'deck', address: '' }] });
  return b;
}
async function submit(h) {
  await click(h, btn(card(h, 1), 'Emparejar dispositivo en C1'));
  const i = card(h, 1).querySelector('input[name="pin"]');
  i.value = '1234'; i.dispatchEvent(new Event('input', { bubbles: true }));
  await click(h, btn(card(h, 1), 'Emparejar'));
}

describe('T4 S7 and confirmation', () => {
  for (const label of ['Desemparejar u1 de C1', 'Desemparejar todos los dispositivos de C1']) {
    it(`closes "${label}" on disconnect and on console stop`, async () => {
      for (const change of [
        (h, b) => h.sync(() => b.emitConnection('stopped')),
        (h, b) => h.sync(() => b.emitEvent(state([con(1, false)]))),
      ]) {
        const b = bridge([con(1, true)], () => [dev('u1'), dev('u2')]);
        const h = await boot(b);
        await click(h, btn(card(h, 1), label));
        await change(h, b);
        await flush(h);
        expect(dialog(h)).toBeFalsy();
      }
    });
  }

  it('closes unpair-all when the device list changes', async () => {
    let list = [dev('u1'), dev('u2')];
    const b = bridge([con(1, true)], () => list);
    const h = await boot(b);
    await click(h, btn(card(h, 1), 'Desemparejar todos los dispositivos de C1'));
    list = [dev('u3')];
    await event(h, b, state([con(1, false)]));
    await event(h, b, state([con(1, true)]));
    expect(dialog(h)).toBeFalsy();
  });

  it('does not claim a new, never-queried console is empty', async () => {
    const b = bridge([], () => [dev('old')]);
    b.setHandler('add_console', () => {
      b.setResponse('consoles', { consoles: [con(1, false)] });
      return { console: con(1, false) };
    });
    const h = await boot(b);
    await click(h, btn(h.target, 'Crear mi primera consola'));
    await click(h, btn(h.target, 'Crear consola'));
    expect(text(card(h, 1))).not.toContain(EMPTY);
    expect(btn(card(h, 1), 'Emparejar dispositivo en C1')).toBeFalsy();
  });

  it('does not offer pairing when the reload after a restart fails', async () => {
    let fail = false;
    const b = bridge([con(1, true)], () => []);
    b.setHandler('devices', () => { if (fail) throw { code: 'sunshine_unavailable' }; return { devices: [] }; });
    const h = await boot(b);
    await event(h, b, state([con(1, false)]));
    fail = true;
    await event(h, b, state([con(1, true)]));
    expect(btn(card(h, 1), 'Emparejar dispositivo en C1')).toBeFalsy();
  });

  it('refetches devices after a failed pairing and after reconnecting', async () => {
    let list = [];
    const b = bridge([con(1, true)], () => list);
    b.setHandler('pairing_pin', () => { list = [dev('n')]; throw { code: 'pairing_duplicate_cleanup_failed' }; });
    const h = await boot(b);
    await submit(h);
    expect(text(card(h, 1))).not.toContain(EMPTY);
    list = [dev('other')];
    await h.sync(() => b.emitConnection('stopped')); await flush(h);
    await h.sync(() => b.emitConnection('ready')); await flush(h);
    expect(text(card(h, 1))).toContain('other');
  });

  it('keeps the pairing result when another panel is opened while submitting', async () => {
    let list = [], resolve;
    const b = bridge([con(1, true), con(2, true)], () => []);
    b.setResponse('devices', (op) => ({ devices: op.console === 1 ? list : [] }));
    b.setHandler('pairing_pin', () => new Promise((r) => (resolve = r)));
    const h = await boot(b);
    await submit(h);
    const other = btn(card(h, 2), 'Emparejar dispositivo en C2');
    if (other && !other.disabled) await click(h, other);
    list = [dev('n')];
    resolve?.({ paired: dev('n'), remaining: [] });
    await flush(h);
    expect(text(card(h, 1))).not.toContain(EMPTY);
  });
});

describe('T4 messages and status retry', () => {
  it('translates create errors and does not speak of pairing when unpairing or listing fails', () => {
    const full = 'cannot create console: no free console index left (indexes 1..=8 are used or their port block is busy)';
    expect(createConsoleError({ code: 'internal_error', message: full }).body).not.toContain('cannot create');
    expect(createConsoleError({ code: 'timeout', message: 'request timed out' }).body).not.toContain('request timed out');
    for (const code of ['timeout', 'transport', 'daemon_stopped']) {
      expect(unpairErrorMessage({ code }).body).not.toMatch(/emparejamiento/i);
      expect(devicesErrorMessage({ code }).body).not.toMatch(/emparejamiento/i);
    }
  });

  it('keeps polling status after one failed rebuild poll', async () => {
    vi.useFakeTimers();
    const b = makeManualBridge();
    let n = 0;
    b.setHandler('status', () => { if (++n === 3) throw { code: 'timeout' }; return { ready: false }; });
    const store = createAdminStore({ bridge: b });
    b.emitConnection('rebuilding');
    await vi.advanceTimersByTimeAsync(10);
    b.emitConnection('ready');
    await vi.advanceTimersByTimeAsync(120000);
    expect(n).toBeGreaterThan(3);
    store.dispose();
  });
});


describe('T4 N2', () => {
  it('drops the "only pairing is left" line once a device is listed', async () => {
    let consoles = [], list = [];
    const b = bridge([], () => list);
    b.setResponse('consoles', () => ({ consoles }));
    b.setHandler('add_console', () => { consoles = [con(1, false)]; return { console: con(1, false) }; });
    b.setHandler('start_console', () => { consoles = [con(1, true)]; return { running: true }; });
    b.setHandler('pairing_pin', () => { list = [dev('n')]; return { paired: dev('n'), remaining: [] }; });
    const h = await boot(b);
    await click(h, btn(h.target, 'Crear mi primera consola'));
    await click(h, btn(h.target, 'Crear consola'));
    await click(h, btn(card(h, 1), 'Abrir el firewall'));
    await click(h, btn(card(h, 1), 'Encender consola C1'));
    await submit(h);
    expect(text(card(h, 1))).not.toContain('Ya solo falta');
  });
});


describe('T4 F1', () => {
  it('never says pairing is missing after a paired console is turned off', async () => {
    let consoles = [], list = [];
    const b = bridge([], () => list);
    b.setResponse('consoles', () => ({ consoles }));
    b.setHandler('add_console', () => { consoles = [con(1, false)]; return { console: con(1, false) }; });
    b.setHandler('start_console', () => { consoles = [con(1, true)]; return { running: true }; });
    b.setHandler('stop_console', () => { consoles = [con(1, false)]; return { running: false }; });
    b.setHandler('pairing_pin', () => { list = [dev('n')]; return { paired: dev('n'), remaining: [] }; });
    const h = await boot(b);
    await click(h, btn(h.target, 'Crear mi primera consola'));
    await click(h, btn(h.target, 'Crear consola'));
    await click(h, btn(card(h, 1), 'Abrir el firewall'));
    await click(h, btn(card(h, 1), 'Encender consola C1'));
    await submit(h);
    await click(h, btn(card(h, 1), 'Apagar consola C1'));
    expect(text(card(h, 1))).not.toContain('emparejar el dispositivo');
  });
});
