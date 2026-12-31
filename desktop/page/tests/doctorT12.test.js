import { describe, it, expect, afterEach, vi } from 'vitest';
import { makeManualBridge, mountApp, settle, text } from './helpers.js';
import { parseDoctorJson, doctorActionErrorMessage } from '../src/lib/doctor.js';
import { createFakeBridge } from '../src/bridge.fake.js';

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

const FIREWALL_SKIP = check(
  'firewall_ports',
  'skip',
  'console 1 firewall status needs root; console 2 firewall status needs root',
  'ocd console firewall 1 status; ocd console firewall 2 status',
  ['ocd console firewall 1 status', 'ocd console firewall 2 status'],
  { id: 'firewall_check', consoles: [1, 2] },
);

const FIREWALL_RESULT = runJson([
  check('config', 'ok', 'valid'),
  FIREWALL_SKIP,
  check('disk_space', 'ok', 'shared filesystem with 20.0 GiB free'),
]);

function card(section, id) {
  return section.querySelector(`[data-doctor-id="${id}"]`);
}

async function runDoctorWith(h, section, result = FIREWALL_RESULT) {
  h.bridge.setDoctorHandler(() => Promise.resolve(result));
  await click(h, button(section, 'Revisar el PC'));
  await settle(24);
  await h.sync(() => {});
  return card(section, 'firewall_ports');
}

describe('doctor actions (T12, S12)', () => {
  it('parses valid actions and ignores unknown or malformed ones without dropping the card', () => {
    const checks = [
      check('firewall_ports', 'skip', 'needs root', 'fix', ['ocd console firewall 1 status'], {
        id: 'firewall_check',
        consoles: [1],
      }),
      check('cdi', 'fail', 'stale', 'fix', ['sudo fix'], {
        id: 'cdi_generate_etc_yaml',
      }),
      check('service', 'fail', 'inactive', 'fix', ['systemctl --user enable --now ocd.service'], {
        id: 'service_enable',
      }),
      check('stale_cdi', 'warn', 'old', 'fix', ['sudo rm'], {
        id: 'cdi_generate',
        output: '/etc/cdi/nvidia.yaml',
      }),
      check('nvidia_driver', 'fail', 'missing', 'fix', ['sudo modprobe nvidia'], {
        id: 'modprobe_nvidia',
      }),
      check('uhid', 'fail', 'missing', 'fix', ['sudo modprobe uhid'], {
        id: 'modprobe_uhid',
      }),
      check('discovery', 'fail', 'avahi down', 'fix', ['sudo systemctl enable --now avahi-daemon'], {
        id: 'avahi_start',
      }),
      check('daemon', 'warn', 'stopped', 'fix', ['systemctl --user start ocd.service'], {
        id: 'unknown_future_action',
      }),
      check('lib32', 'fail', 'missing', 'fix', ['sudo pacman -S lib32-nvidia-utils'], {
        id: 'firewall_check',
        consoles: [9],
      }),
      check('image', 'fail', 'missing', 'fix', ['podman build'], 'firewall_check'),
      check('profiles', 'fail', 'missing', 'fix', [], { id: 'modprobe_nvidia' }),
    ];
    const parsed = parseDoctorJson(JSON.stringify({ version: 1, checks }));
    expect(parsed.valid).toBe(true);
    const byId = Object.fromEntries(parsed.checks.map((entry) => [entry.name, entry]));
    expect(byId.firewall_ports.action).toEqual({ id: 'firewall_check', consoles: [1] });
    expect(byId.cdi.action).toEqual({ id: 'cdi_generate_etc_yaml' });
    expect(byId.service.action).toEqual({ id: 'service_enable' });
    expect(byId.stale_cdi.action).toBeNull();
    expect(byId.nvidia_driver.action).toEqual({ id: 'modprobe_nvidia' });
    expect(byId.uhid.action).toEqual({ id: 'modprobe_uhid' });
    expect(byId.discovery.action).toEqual({ id: 'avahi_start' });
    expect(byId.daemon.action).toBeNull();
    expect(byId.lib32.action).toBeNull();
    expect(byId.image.action).toBeNull();
    // An action on a check without commands is still attached; action on an ok
    // check is not offered.
    expect(byId.profiles.action).toEqual({ id: 'modprobe_nvidia' });
  });

  it('shows a button as the main path and keeps terminal commands under a collapsed detail', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    h.bridge = bridge;
    const section = await openDoctor(h);
    const firewallCard = await runDoctorWith(h, section);
    expect(button(firewallCard, 'Comprobar el firewall')).toBeTruthy();
    const details = firewallCard.querySelector('details');
    expect(details).toBeTruthy();
    expect(details.hasAttribute('open')).toBe(false);
    expect(text(firewallCard)).toContain('ocd console firewall 1 status');
    expect(firewallCard.querySelector('[data-copy-command]')).toBeTruthy();
    // It asks for the password as few times as the fixed helper allows and says why.
    expect(text(firewallCard)).toContain('contraseña');
    expect(text(firewallCard)).toContain(
      'Tienes 2 consolas: te pedirá la contraseña 2 veces',
    );
    // No terminal command is the main path outside the collapsed detail.
    const outside = [...firewallCard.children]
      .filter((child) => child.tagName !== 'DETAILS')
      .map((child) => child.textContent || '')
      .join(' ');
    expect(outside).not.toContain('ocd console firewall 1 status');
  });

  it('checks the firewall with pkexec, shows the real result with time, keeps it across the re-run and offers Abrir', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    h.bridge = bridge;
    const section = await openDoctor(h);
    let firewallCard = await runDoctorWith(h, section);
    expect(bridge.doctorCalls).toBe(1);

    bridge.setDoctorActionHandler(() =>
      Promise.resolve({
        kind: 'firewall_status',
        consoles: [
          { console: 1, state: 'open' },
          { console: 2, state: 'closed' },
        ],
      }),
    );
    const callsBefore = bridge.doctorActionCalls.length;
    await click(h, button(firewallCard, 'Comprobar el firewall'));
    await settle(32);
    await h.sync(() => {});
    expect(bridge.doctorActionCalls.slice(callsBefore)).toEqual([
      { id: 'firewall_check', consoles: [1, 2] },
    ]);
    // The check is repeated afterwards; the unprivileged skip must not hide the result.
    expect(bridge.doctorCalls).toBe(2);
    firewallCard = card(section, 'firewall_ports');
    const view = text(firewallCard);
    expect(view).toContain('Consola 1: abierto');
    expect(view).toContain('Consola 2: cerrado');
    expect(view).toMatch(/Comprobado[^.]*\d{2}:\d{2}:\d{2}/);
    expect(button(firewallCard, 'Abrir el firewall')).toBeTruthy();

    bridge.setDoctorActionHandler(() =>
      Promise.resolve({ kind: 'firewall_opened', consoles: [2] }),
    );
    await click(h, button(firewallCard, 'Abrir el firewall'));
    await settle(32);
    await h.sync(() => {});
    expect(bridge.doctorActionCalls.slice(callsBefore)).toEqual([
      { id: 'firewall_check', consoles: [1, 2] },
      { id: 'firewall_open', consoles: [2] },
    ]);
    expect(bridge.doctorCalls).toBe(3);
    firewallCard = card(section, 'firewall_ports');
    const after = text(firewallCard);
    expect(after).toContain('Consola 1: abierto');
    expect(after).toContain('Consola 2: abierto');
    expect(button(firewallCard, 'Abrir el firewall')).toBeFalsy();
    expect(button(firewallCard, 'Comprobar el firewall')).toBeTruthy();
  });

  it('shows clear Spanish states for every action error and never claims an unknown outcome is safe', async () => {
    const codes = [
      ['action_cancelled', /canceló la petición/i],
      ['action_not_authorized', /contraseña no es correcta|No se autorizó/i],
      ['action_no_agent', /agente de autenticación/i],
      ['action_not_started', /No se pudo iniciar/i],
      ['action_helper_missing', /ayudante del firewall/i],
      ['action_timeout', /No se sabe|desconocido/i],
      ['action_busy', /Ya hay una acción en marcha/i],
      ['invalid_action', /no es válida|no reconoce/i],
      ['action_failed', /No se pudo completar/i],
    ];
    for (const [code, pattern] of codes) {
      const copy = doctorActionErrorMessage({ code, message: `detail for ${code}` });
      expect(`${copy.title} ${copy.body}`).toMatch(pattern);
      expect(copy.code).toBe(code);
      expect(copy.detail).toContain(`detail for ${code}`);
    }
  });

  it('renders an action error in the card and allows retrying', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    h.bridge = bridge;
    const section = await openDoctor(h);
    let firewallCard = await runDoctorWith(h, section);
    bridge.setDoctorActionHandler(() =>
      Promise.reject({ code: 'action_not_authorized', message: 'pkexec exit 127' }),
    );
    await click(h, button(firewallCard, 'Comprobar el firewall'));
    await settle(24);
    await h.sync(() => {});
    firewallCard = card(section, 'firewall_ports');
    const alert = firewallCard.querySelector('[role="alert"]');
    expect(alert).toBeTruthy();
    expect(text(alert)).toMatch(/No se autorizó|contraseña no es correcta/);
    expect(text(alert)).toContain('action_not_authorized');
    expect(button(firewallCard, 'Comprobar el firewall')).toBeTruthy();
    expect(bridge.doctorCalls).toBe(1);
  });

  it('guards against a second click while the action is busy', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    h.bridge = bridge;
    const section = await openDoctor(h);
    const firewallCard = await runDoctorWith(h, section);
    const pending = deferred();
    bridge.setDoctorActionHandler(() => pending.promise);
    const actionButton = button(firewallCard, 'Comprobar el firewall');
    const before = bridge.doctorActionCalls.length;
    await h.sync(() => {
      actionButton.click();
      actionButton.click();
    });
    await settle();
    expect(bridge.doctorActionCalls.length - before).toBe(1);
    const busy = button(firewallCard, 'Comprobando el firewall…');
    expect(busy?.disabled).toBe(true);
    pending.resolve({
      kind: 'firewall_status',
      consoles: [
        { console: 1, state: 'open' },
        { console: 2, state: 'open' },
      ],
    });
    await settle(32);
    await h.sync(() => {});
    expect(bridge.doctorCalls).toBe(2);
  });

  it('shows buttons for the other allow-listed fixes and repeats the check after them', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    h.bridge = bridge;
    const section = await openDoctor(h);
    const checks = [
      check(
        'service',
        'fail',
        'user service is installed but not running (inactive)',
        'systemctl --user enable --now ocd.service',
        ['systemctl --user enable --now ocd.service'],
        { id: 'service_enable' },
      ),
      check(
        'nvidia_driver',
        'fail',
        'NVIDIA driver is not loaded',
        'install the NVIDIA driver and load it (for example: sudo modprobe nvidia)',
        ['sudo modprobe nvidia'],
        { id: 'modprobe_nvidia' },
      ),
      check(
        'uhid',
        'fail',
        'uhid missing',
        'load the uhid module (example: sudo modprobe uhid)',
        ['sudo modprobe uhid'],
        { id: 'modprobe_uhid' },
      ),
      check(
        'discovery',
        'fail',
        'Avahi is not running',
        'install and start Avahi with: sudo systemctl enable --now avahi-daemon',
        ['sudo systemctl enable --now avahi-daemon'],
        { id: 'avahi_start' },
      ),
      check(
        'cdi',
        'fail',
        'stale CDI',
        'regenerate it with: sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml',
        ['sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml'],
        { id: 'cdi_generate_etc_yaml' },
      ),
    ];
    bridge.setDoctorHandler(() => Promise.resolve(runJson(checks)));
    await click(h, button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    const labels = [
      ['service', 'Habilitar e iniciar el servicio', { id: 'service_enable' }],
      ['nvidia_driver', 'Cargar el driver NVIDIA', { id: 'modprobe_nvidia' }],
      ['uhid', 'Cargar el módulo uhid', { id: 'modprobe_uhid' }],
      ['discovery', 'Activar Avahi', { id: 'avahi_start' }],
      ['cdi', 'Regenerar el CDI', { id: 'cdi_generate_etc_yaml' }],
    ];
    for (const [id, label, expectedAction] of labels) {
      const before = bridge.doctorActionCalls.length;
      const beforeRuns = bridge.doctorCalls;
      const entryCard = card(section, id);
      expect(button(entryCard, label), id).toBeTruthy();
      expect(entryCard.querySelector('details')?.hasAttribute('open')).toBe(false);
      bridge.setDoctorActionHandler(() => Promise.resolve({ kind: 'done' }));
      await click(h, button(entryCard, label));
      await settle(32);
      await h.sync(() => {});
      expect(bridge.doctorActionCalls.slice(before), id).toEqual([expectedAction]);
      expect(bridge.doctorCalls, id).toBeGreaterThan(beforeRuns);
    }
  });

  it('keeps the old command card for an unknown or malformed action from a newer ocd', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    h.bridge = bridge;
    const section = await openDoctor(h);
    const checks = [
      check(
        'cdi',
        'fail',
        'stale CDI',
        'regenerate it with: sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml',
        ['sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml'],
        { id: 'run_anything', command: 'rm -rf /' },
      ),
      check(
        'firewall_ports',
        'skip',
        'needs root',
        'ocd console firewall 1 status',
        ['ocd console firewall 1 status'],
        { id: 'firewall_check', consoles: [9] },
      ),
    ];
    bridge.setDoctorHandler(() => Promise.resolve(runJson(checks)));
    await click(h, button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    for (const id of ['cdi', 'firewall_ports']) {
      const entryCard = card(section, id);
      expect(entryCard.querySelector('[data-action-doctor]'), id).toBeFalsy();
      expect(entryCard.querySelector('[data-copy-command]'), id).toBeTruthy();
    }
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    await click(h, card(section, 'cdi').querySelector('[data-copy-command]'));
    expect(writeText).toHaveBeenCalledWith(
      'sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml',
    );
  });

  it('invalidates or refreshes the privileged firewall result when the console firewall is opened elsewhere', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    h.bridge = bridge;
    const section = await openDoctor(h);
    let firewallCard = await runDoctorWith(h, section);
    bridge.setDoctorActionHandler(() =>
      Promise.resolve({
        kind: 'firewall_status',
        consoles: [{ console: 1, state: 'closed' }],
      }),
    );
    // One console only so the derived open action targets console 1.
    const single = runJson([
      check('config', 'ok', 'valid'),
      check(
        'firewall_ports',
        'skip',
        'console 1 firewall status needs root',
        'ocd console firewall 1 status',
        ['ocd console firewall 1 status'],
        { id: 'firewall_check', consoles: [1] },
      ),
    ]);
    bridge.setDoctorHandler(() => Promise.resolve(single));
    await click(h, button(section, 'Volver a revisar') || button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    firewallCard = card(section, 'firewall_ports');
    await click(h, button(firewallCard, 'Comprobar el firewall'));
    await settle(32);
    await h.sync(() => {});
    expect(text(card(section, 'firewall_ports'))).toContain('Consola 1: cerrado');

    // Open it from the Consoles view: the old closed fact must not stay current.
    await click(h, navButton(h.target, 'Consolas'));
    const consolesSection = h.target.querySelector('[data-section="consoles"]');
    const openButton =
      button(consolesSection, 'Si Moonlight no la encuentra, abre el firewall de esta consola') ||
      consolesSection.querySelector('[data-firewall-network]');
    bridge.setFirewallHandler(() => Promise.resolve(null));
    await click(h, openButton);
    await settle(24);
    await h.sync(() => {});
    await click(h, navButton(h.target, 'Doctor'));
    const view = text(card(section, 'firewall_ports'));
    expect(view).toContain('Consola 1: abierto');
    expect(view).not.toContain('Consola 1: cerrado');
    expect(view).toMatch(/Comprobado[^.]*\d{2}:\d{2}:\d{2}/);
  });

  it('works from the fake bridge doctor action scenarios', async () => {
    const fake = createFakeBridge({
      query: '?connection=ready&doctor=problems',
      autoConnect: false,
    });
    const h = await boot(fake);
    await h.sync(() => {});
    const section = await openDoctor(h);
    await click(h, button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    const firewallCard = card(section, 'firewall_ports');
    expect(firewallCard).toBeTruthy();
    const actionButton = button(firewallCard, 'Comprobar el firewall');
    expect(actionButton).toBeTruthy();
    await click(h, actionButton);
    await settle(32);
    await h.sync(() => {});
    expect(text(card(section, 'firewall_ports'))).toContain('Consola 1:');
    fake.dispose();
  });
});
