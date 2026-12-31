import { describe, it, expect, afterEach, vi } from 'vitest';
import { makeManualBridge, mountApp, settle, text } from './helpers.js';

let cleanup = [];

afterEach(async () => {
  vi.useRealTimers();
  vi.restoreAllMocks();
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
  h.bridge = bridge;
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

function navButton(root, label) {
  return [...root.querySelectorAll('nav button')].find((el) => text(el) === label);
}

function doctorSection(root) {
  return root.querySelector('[data-section="doctor"]');
}

async function openDoctor(h) {
  await click(h, navButton(h.target, 'Doctor'));
  return doctorSection(h.target);
}

async function openConsoles(h) {
  await click(h, navButton(h.target, 'Consolas'));
  return h.target.querySelector('[data-section="consoles"]');
}

function check(id, status, found, fix = null, commands = [], action = undefined) {
  const entry = { id, status, found, fix, commands };
  if (action !== undefined) entry.action = action;
  return entry;
}

function runJson(checks, overrides = {}) {
  const hasFail = checks.some((entry) => entry.status === 'fail');
  return {
    exit_code: hasFail ? 1 : 0,
    signal: null,
    stdout: `${JSON.stringify({ version: 1, checks })}\n`,
    stderr: hasFail ? 'ocd: doctor found 1 failing check\n' : '',
    stdout_truncated: false,
    stderr_truncated: false,
    ...overrides,
  };
}

function firewallResult(consoles) {
  return runJson([
    check('config', 'ok', 'valid'),
    check(
      'firewall_ports',
      'skip',
      consoles.map((n) => `console ${n} firewall status needs root`).join('; '),
      consoles.map((n) => `ocd console firewall ${n} status`).join('; '),
      consoles.map((n) => `ocd console firewall ${n} status`),
      { id: 'firewall_check', consoles },
    ),
    check('disk_space', 'ok', 'shared filesystem with 20.0 GiB free'),
  ]);
}

function consoleInfo(index, name = `Consola ${index}`, port = 28988 + 100 * index) {
  return { index, name, port, running: false, session: { state: 'idle' } };
}

function stateWithConsoles(h, consoles) {
  return h.sync(() =>
    h.bridge.emitEvent({
      type: 'state',
      seq: Date.now(),
      snapshot: { ready: true, rebuild_error: null, consoles },
    }),
  );
}

async function runDoctorWith(h, section, result) {
  h.bridge.setDoctorHandler(() => Promise.resolve(result));
  await click(h, button(section, 'Volver a revisar') || button(section, 'Revisar el PC'));
  await settle(24);
  await h.sync(() => {});
}

function card(section) {
  return section.querySelector('[data-doctor-id="firewall_ports"]');
}

async function closedCard(h, section, consoles = [1]) {
  await runDoctorWith(h, section, firewallResult(consoles));
  h.bridge.setDoctorActionHandler(() =>
    Promise.resolve({
      kind: 'firewall_status',
      consoles: consoles.map((n) => ({ console: n, state: 'closed' })),
    }),
  );
  await click(h, button(card(section), 'Comprobar el firewall'));
  await settle(32);
  await h.sync(() => {});
  expect(button(card(section), 'Abrir el firewall')).toBeTruthy();
}

describe('doctor firewall open states and live console facts', () => {
  it('shows the open button running while pending and shows cancel/no-agent errors with codes', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await closedCard(h, section, [1]);

    const pending = deferred();
    bridge.setDoctorActionHandler(() => pending.promise);
    await click(h, button(card(section), 'Abrir el firewall'));
    const actionButton = card(section).querySelector('[data-action-doctor]');
    expect(actionButton?.textContent).toContain('Abriendo el firewall…');
    expect(actionButton?.getAttribute('data-action-id')).toBe('firewall_open');
    expect(actionButton?.disabled).toBe(true);

    pending.reject({ code: 'action_cancelled', message: 'authorization cancelled (pkexec exit 126)' });
    await settle(24);
    await h.sync(() => {});
    let view = text(card(section));
    expect(view).toContain('action_cancelled');
    expect(view).toMatch(/canceló la petición/i);
    expect(view).toContain('Consola 1: cerrado');
    expect(button(card(section), 'Abrir el firewall')).toBeTruthy();

    bridge.setDoctorActionHandler(() =>
      Promise.reject({
        code: 'action_no_agent',
        message: 'no authentication agent found (pkexec exit 127)',
      }),
    );
    await click(h, button(card(section), 'Abrir el firewall'));
    await settle(24);
    await h.sync(() => {});
    view = text(card(section));
    expect(view).toContain('action_no_agent');
    expect(view).toMatch(/agente de autenticación/i);
    expect(view).toContain('Consola 1: cerrado');
  });

  it('does not present the closed result as current after an unknown timeout outcome', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await closedCard(h, section, [1]);
    bridge.setDoctorActionHandler(() =>
      Promise.reject({
        code: 'action_timeout',
        message: 'pkexec did not finish within 300 seconds; outcome unknown',
      }),
    );
    await click(h, button(card(section), 'Abrir el firewall'));
    await settle(24);
    await h.sync(() => {});
    const view = text(card(section));
    expect(view).toContain('action_timeout');
    expect(view).not.toContain('Consola 1: cerrado');
    expect(card(section).querySelector('[data-doctor-firewall-result]')).toBeFalsy();
  });

  it('prunes removed consoles on state events', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [consoleInfo(1), consoleInfo(2)] });
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await runDoctorWith(h, section, firewallResult([1, 2]));
    bridge.setDoctorActionHandler(() =>
      Promise.resolve({
        kind: 'firewall_status',
        consoles: [
          { console: 1, state: 'open' },
          { console: 2, state: 'closed' },
        ],
      }),
    );
    await click(h, button(card(section), 'Comprobar el firewall'));
    await settle(32);
    await h.sync(() => {});
    expect(text(card(section))).toContain('Consola 2: cerrado');
    expect(button(card(section), 'Abrir el firewall')).toBeTruthy();

    await stateWithConsoles(h, [consoleInfo(1)]);
    await settle(16);
    await h.sync(() => {});
    const view = text(card(section));
    expect(view).not.toContain('Consola 2: cerrado');
    expect(button(card(section), 'Abrir el firewall')).toBeFalsy();
  });

  it('starts a recreated index unknown and keeps it unknown after a doctor re-run', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [consoleInfo(1), consoleInfo(2)] });
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await runDoctorWith(h, section, firewallResult([1, 2]));
    bridge.setDoctorActionHandler(() =>
      Promise.resolve({
        kind: 'firewall_status',
        consoles: [
          { console: 1, state: 'open' },
          { console: 2, state: 'open' },
        ],
      }),
    );
    await click(h, button(card(section), 'Comprobar el firewall'));
    await settle(32);
    await h.sync(() => {});
    expect(text(card(section))).toContain('Consola 2: abierto');

    await stateWithConsoles(h, [consoleInfo(1)]);
    await settle(16);
    await stateWithConsoles(h, [consoleInfo(1), consoleInfo(2)]);
    await settle(16);
    await runDoctorWith(h, section, firewallResult([1, 2]));
    const view = text(card(section));
    expect(view).not.toContain('Consola 2: abierto');
  });

  it('drops a fact when a console identity changes and drops in-flight replies for it', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [consoleInfo(1)] });
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await runDoctorWith(h, section, firewallResult([1]));
    const pending = deferred();
    bridge.setDoctorActionHandler(() => pending.promise);
    await click(h, button(card(section), 'Comprobar el firewall'));
    await stateWithConsoles(h, [consoleInfo(1, 'Consola nueva', 29189)]);
    await settle();
    pending.resolve({
      kind: 'firewall_status',
      consoles: [{ console: 1, state: 'open' }],
    });
    await settle(32);
    await h.sync(() => {});
    expect(text(card(section))).not.toContain('Consola 1: abierto');
    expect(card(section).querySelector('[data-doctor-firewall-result]')).toBeFalsy();
  });

  it('does not drop an open from the consoles view that finishes after a doctor re-run', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [consoleInfo(1)] });
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await runDoctorWith(h, section, firewallResult([1]));

    const pending = deferred();
    bridge.setFirewallHandler(() => pending.promise);
    const consoles = await openConsoles(h);
    await click(h, consoles.querySelector('[data-firewall-network]'));
    await settle(8);

    await click(h, navButton(h.target, 'Doctor'));
    await click(h, button(section, 'Volver a revisar'));
    await settle(24);
    await h.sync(() => {});

    pending.resolve(null);
    await settle(24);
    await h.sync(() => {});
    const view = text(card(section));
    expect(view).toContain('Consola 1: abierto');
  });

  it('does not keep the needs-root found line on a card marked correct', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await runDoctorWith(h, section, firewallResult([1]));
    bridge.setDoctorActionHandler(() =>
      Promise.resolve({
        kind: 'firewall_status',
        consoles: [{ console: 1, state: 'open' }],
      }),
    );
    await click(h, button(card(section), 'Comprobar el firewall'));
    await settle(32);
    await h.sync(() => {});
    expect(card(section).getAttribute('data-doctor-check')).toBe('ok');
    const view = text(card(section));
    expect(view).not.toMatch(/needs root/);
    expect(view).toContain('Consola 1: abierto');
  });
});
