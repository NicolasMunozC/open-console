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

function firewallResult(consoles, found = null) {
  return runJson([
    check('config', 'ok', 'valid'),
    check(
      'firewall_ports',
      'skip',
      found ||
        consoles.map((n) => `console ${n} firewall status needs root`).join('; '),
      consoles.map((n) => `ocd console firewall ${n} status`).join('; '),
      consoles.map((n) => `ocd console firewall ${n} status`),
      { id: 'firewall_check', consoles },
    ),
    check('disk_space', 'ok', 'shared filesystem with 20.0 GiB free'),
  ]);
}

async function runDoctorWith(h, section, result) {
  h.bridge.setDoctorHandler(() => Promise.resolve(result));
  await click(h, button(section, 'Volver a revisar') || button(section, 'Revisar el PC'));
  await settle(24);
  await h.sync(() => {});
}

function card(section, id = 'firewall_ports') {
  return section.querySelector(`[data-doctor-id="${id}"]`);
}

describe('effective firewall result and summary', () => {
  it('uses privileged results in the summary, counts and badge; never says command below when a button exists', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    const base = firewallResult([1]);
    await runDoctorWith(h, section, base);

    bridge.setDoctorActionHandler(() =>
      Promise.resolve({
        kind: 'firewall_status',
        consoles: [{ console: 1, state: 'closed' }],
      }),
    );
    await click(h, button(card(section), 'Comprobar el firewall'));
    await settle(32);
    await h.sync(() => {});
    const closedView = text(section);
    expect(closedView).not.toMatch(/Sin problemas/);
    expect(closedView).toMatch(/1 problema/);
    expect(closedView).not.toContain('arréglalos con el comando de abajo');
    expect(card(section).getAttribute('data-doctor-check')).toBe('fail');
    expect(button(card(section), 'Abrir el firewall')).toBeTruthy();
    expect(button(card(section), 'Volver a comprobar')).toBeTruthy();

    bridge.setDoctorActionHandler(() =>
      Promise.resolve({ kind: 'firewall_opened', consoles: [1] }),
    );
    await click(h, button(card(section), 'Abrir el firewall'));
    await settle(32);
    await h.sync(() => {});
    const openView = text(section);
    expect(openView).not.toMatch(/sin hacer/);
    expect(openView).toMatch(/Todo listo/);
    expect(card(section).getAttribute('data-doctor-check')).toBe('ok');
  });

  it('keeps each console time independently across a later open', async () => {
    vi.useFakeTimers({ toFake: ['Date'] });
    vi.setSystemTime(new Date(2025, 0, 15, 10, 0, 0));
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    const base = firewallResult([1, 2]);
    await runDoctorWith(h, section, base);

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
    expect(text(card(section).querySelector('[data-firewall-console="1"]'))).toContain('10:00:00');
    expect(text(card(section).querySelector('[data-firewall-console="2"]'))).toContain('10:00:00');

    vi.setSystemTime(new Date(2025, 0, 15, 18, 30, 0));
    bridge.setDoctorActionHandler(() =>
      Promise.resolve({ kind: 'firewall_opened', consoles: [2] }),
    );
    await click(h, button(card(section), 'Abrir el firewall'));
    await settle(32);
    await h.sync(() => {});
    expect(text(card(section).querySelector('[data-firewall-console="1"]'))).toContain('10:00:00');
    expect(text(card(section).querySelector('[data-firewall-console="2"]'))).toContain('18:30:00');
    expect(text(card(section))).toContain('Consola 1: abierto');
  });

  it('shows the date when a console was checked on a previous day', async () => {
    vi.useFakeTimers({ toFake: ['Date'] });
    vi.setSystemTime(new Date(2025, 0, 15, 10, 0, 0));
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    const base = firewallResult([1]);
    await runDoctorWith(h, section, base);
    bridge.setDoctorActionHandler(() =>
      Promise.resolve({
        kind: 'firewall_status',
        consoles: [{ console: 1, state: 'open' }],
      }),
    );
    await click(h, button(card(section), 'Comprobar el firewall'));
    await settle(32);
    await h.sync(() => {});

    vi.setSystemTime(new Date(2025, 0, 16, 9, 0, 0));
    await click(h, button(section, 'Volver a revisar'));
    await settle(24);
    await h.sync(() => {});
    const row = text(card(section).querySelector('[data-firewall-console="1"]'));
    expect(row).toContain('15/01/2025');
    expect(row).toContain('10:00:00');
  });

  it('drops facts for consoles the current doctor run does not list and never opens them', async () => {
    const bridge = makeManualBridge();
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
    expect(text(card(section))).toContain('Consola 2');
    expect(button(card(section), 'Abrir el firewall')).toBeTruthy();

    await runDoctorWith(h, section, firewallResult([1]));
    const view = text(card(section));
    expect(view).not.toContain('Consola 2');
    expect(button(card(section), 'Abrir el firewall')).toBeFalsy();
    expect(text(card(section).querySelector('[data-firewall-console="1"]'))).toContain('abierto');
  });

  it('drops privileged facts when the daemon reconnects', async () => {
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
    expect(card(section).querySelector('[data-doctor-firewall-result]')).toBeTruthy();

    await h.sync(() => bridge.emitConnection('stopped'));
    await settle();
    expect(card(section).querySelector('[data-doctor-firewall-result]')).toBeFalsy();
    await h.sync(() => bridge.emitConnection('ready'));
    await settle(16);
    await h.sync(() => {});
    expect(card(section).querySelector('[data-doctor-firewall-result]')).toBeFalsy();
  });

  it('drops privileged facts on a resync event', async () => {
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
    expect(card(section).querySelector('[data-doctor-firewall-result]')).toBeTruthy();
    await h.sync(() => bridge.emitEvent({ type: 'resync' }));
    await settle(16);
    await h.sync(() => {});
    expect(card(section).querySelector('[data-doctor-firewall-result]')).toBeFalsy();
  });

  it('keeps partial results and names the consoles not checked after a cancelled check', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await runDoctorWith(h, section, firewallResult([1, 2]));
    bridge.setDoctorActionHandler(() =>
      Promise.reject({
        code: 'action_cancelled',
        message: 'authorization cancelled (pkexec exit 126)',
        partial: {
          kind: 'firewall_status',
          consoles: [{ console: 1, state: 'open' }],
          not_checked: [2],
        },
      }),
    );
    await click(h, button(card(section), 'Comprobar el firewall'));
    await settle(24);
    await h.sync(() => {});
    const view = text(card(section));
    expect(view).toContain('Consola 1: abierto');
    expect(view).toMatch(/Sin comprobar: consola 2/);
    expect(view).toMatch(/canceló la petición/i);
    expect(card(section).querySelector('[data-doctor-action-error]')).toBeTruthy();
  });

  it('clears an old action error when the doctor is run again', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await runDoctorWith(h, section, firewallResult([1]));
    bridge.setDoctorActionHandler(() =>
      Promise.reject({ code: 'action_not_authorized', message: 'pkexec exit 127' }),
    );
    await click(h, button(card(section), 'Comprobar el firewall'));
    await settle(24);
    await h.sync(() => {});
    expect(card(section).querySelector('[data-doctor-action-error]')).toBeTruthy();

    await runDoctorWith(h, section, firewallResult([1]));
    expect(text(card(section))).not.toContain('action_not_authorized');
    expect(card(section).querySelector('[data-doctor-action-error]')).toBeFalsy();
  });

  it('uses the secondary Volver a comprobar button while a closed console offers Abrir', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await runDoctorWith(h, section, firewallResult([1]));
    bridge.setDoctorActionHandler(() =>
      Promise.resolve({
        kind: 'firewall_status',
        consoles: [{ console: 1, state: 'closed' }],
      }),
    );
    await click(h, button(card(section), 'Comprobar el firewall'));
    await settle(32);
    await h.sync(() => {});
    const before = bridge.doctorActionCalls.length;
    const secondary = button(card(section), 'Volver a comprobar');
    expect(secondary).toBeTruthy();
    expect(button(card(section), 'Abrir el firewall')).toBeTruthy();
    await click(h, secondary);
    await settle(32);
    await h.sync(() => {});
    expect(bridge.doctorActionCalls.slice(before)).toEqual([
      { id: 'firewall_check', consoles: [1] },
    ]);
  });

  it('a slow check does not overwrite a later open done from the consoles view', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await runDoctorWith(h, section, firewallResult([1]));

    const pending = deferred();
    bridge.setDoctorActionHandler(() => pending.promise);
    await click(h, button(card(section), 'Comprobar el firewall'));
    expect(bridge.doctorActionCalls.at(-1)).toEqual({ id: 'firewall_check', consoles: [1] });

    await click(h, navButton(h.target, 'Consolas'));
    const consolesSection = h.target.querySelector('[data-section="consoles"]');
    bridge.setFirewallHandler(() => Promise.resolve(null));
    await click(h, consolesSection.querySelector('[data-firewall-network]'));
    await settle(16);
    await h.sync(() => {});

    pending.resolve({
      kind: 'firewall_status',
      consoles: [{ console: 1, state: 'closed' }],
    });
    await settle(32);
    await h.sync(() => {});
    await click(h, navButton(h.target, 'Doctor'));
    const view = text(card(section));
    expect(view).toContain('Consola 1: abierto');
    expect(view).not.toContain('Consola 1: cerrado');
  });

  it('tells before the first prompt how many times the password will be asked', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    await runDoctorWith(h, section, firewallResult([1, 2]));
    expect(text(card(section))).toContain(
      'Tienes 2 consolas: te pedirá la contraseña 2 veces',
    );
    await runDoctorWith(h, section, firewallResult([1]));
    expect(text(card(section))).toContain('Tienes 1 consola: te pedirá la contraseña 1 vez');
  });
});
