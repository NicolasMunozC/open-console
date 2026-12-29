import { describe, it, expect, afterEach, vi } from 'vitest';
import { mount, unmount, flushSync, tick } from 'svelte';
import { makeManualBridge, mountApp, settle, text } from './helpers.js';
import FirewallPanel from '../src/components/FirewallPanel.svelte';
import { doctorErrorMessage } from '../src/lib/doctor.js';
import { copyText } from '../src/lib/clipboard.js';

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
  const tab = navButton(h.target, 'Doctor');
  expect(tab).toBeTruthy();
  await click(h, tab);
  return doctorSection(h.target);
}

function check(id, status = 'ok', found = 'ok', fix = null, commands = []) {
  return { id, status, found, fix, commands };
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

const OK_CHECKS = [
  check('config', 'ok', 'valid (/home/ana/.config/open-console/config.toml)'),
  check('profiles', 'ok', '1 profile home exists'),
  check('library', 'ok', 'exists (/home/ana/.steam/steamapps)'),
];

describe('doctor JSON commands and truthful summaries (T8 fixes)', () => {
  it('copies each exact command with no trailing newline and no button for prose-only checks', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    });

    const checks = [
      check('config', 'ok', 'valid'),
      check(
        'stale_cdi',
        'warn',
        'CDI spec old is overridden',
        'remove the stale file with: sudo rm /etc/cdi/a.yaml',
        ['sudo rm /etc/cdi/a.yaml'],
      ),
      check(
        'lib32',
        'fail',
        '32-bit NVIDIA libraries are not installed',
        'install them with: sudo pacman -S lib32-nvidia-utils',
        ['sudo pacman -S lib32-nvidia-utils'],
      ),
      check(
        'daemon',
        'warn',
        'daemon is not running',
        'start it with: systemctl --user start ocd.service',
        ['systemctl --user start ocd.service'],
      ),
      check(
        'cdi',
        'skip',
        'NVIDIA driver version is unknown',
        'fix the nvidia_driver check first',
        [],
      ),
    ];
    bridge.setDoctorHandler(() => Promise.resolve(runJson(checks)));
    await click(h, button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});

    const cards = [...section.querySelectorAll('[data-doctor-check]')];
    expect(cards).toHaveLength(5);
    const copyButtons = [...section.querySelectorAll('[data-copy-command]')];
    expect(copyButtons).toHaveLength(3);

    const expectedByCard = {
      stale_cdi: 'sudo rm /etc/cdi/a.yaml',
      lib32: 'sudo pacman -S lib32-nvidia-utils',
      daemon: 'systemctl --user start ocd.service',
    };
    for (const [id, command] of Object.entries(expectedByCard)) {
      expect(section.textContent).toContain(command);
      writeText.mockClear();
      const card = section.querySelector(`[data-doctor-id="${id}"]`);
      const copy = card.querySelector('[data-copy-command]');
      expect(copy).toBeTruthy();
      await click(h, copy);
      expect(writeText).toHaveBeenCalledTimes(1);
      expect(writeText).toHaveBeenCalledWith(command);
      expect(command.endsWith('\n')).toBe(false);
      expect(button(card, 'Copiado')).toBeTruthy();
    }

    const skipCard = section.querySelector('[data-doctor-id="cdi"]');
    expect(skipCard.querySelector('[data-copy-command]')).toBeFalsy();
    expect(text(skipCard)).toContain('fix the nvidia_driver check first');
    expect(bridge.requests).toEqual([]);
    expect(bridge.doctorCalls).toBe(1);
  });

  it('tells contradictory exit codes and never says Todo listo', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);

    bridge.setDoctorHandler(() =>
      Promise.resolve(runJson(OK_CHECKS, { exit_code: 1, stderr: 'ocd: boom\n' })),
    );
    await click(h, button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    let view = text(section);
    expect(view).not.toContain('Todo listo');
    expect(view).toContain('no coincide con el código de salida');

    const failing = [
      check('config', 'ok', 'valid'),
      check(
        'cdi',
        'fail',
        'the CDI spec is stale',
        'regenerate it with: sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml',
        ['sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml'],
      ),
    ];
    bridge.setDoctorHandler(() => Promise.resolve(runJson(failing, { exit_code: 0 })));
    await click(h, button(section, 'Volver a revisar'));
    await settle(24);
    await h.sync(() => {});
    view = text(section);
    expect(view).not.toContain('Todo listo');
    expect(view).toContain('no coincide con el código de salida');
    expect(section.querySelector('[role="alert"]')).toBeTruthy();
  });

  it('shows truncated or invalid JSON as a failure with bounded raw output and no partial commands', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);

    const cases = [
      runJson(OK_CHECKS, { stdout: '{not json', exit_code: 0, stderr: '' }),
      runJson(OK_CHECKS, { stdout_truncated: true }),
      runJson(
        [
          check('config', 'ok', 'valid'),
          {
            id: 'cdi',
            status: 'fail',
            found: 'stale',
            fix: 'sudo rm /etc/cdi/a.yaml',
            commands: 'sudo rm /etc/cdi/a.yaml',
          },
        ],
        { exit_code: 0 },
      ),
      runJson(OK_CHECKS, {
        stdout: 'x'.repeat(50000),
        stdout_truncated: true,
        exit_code: 0,
      }),
    ];
    for (const run of cases) {
      bridge.setDoctorHandler(() => Promise.resolve(run));
      await click(h, button(section, 'Volver a revisar') || button(section, 'Revisar el PC'));
      await settle(24);
      await h.sync(() => {});
      expect(section.querySelector('[data-doctor-failure]')).toBeTruthy();
      expect(section.querySelector('[data-doctor-result]')).toBeFalsy();
      expect(section.querySelectorAll('[data-doctor-check]')).toHaveLength(0);
      expect(section.querySelectorAll('[data-copy-command]')).toHaveLength(0);
      const raw = section.querySelector('[data-doctor-stdout]');
      expect(raw).toBeTruthy();
      expect(raw.textContent.length).toBeLessThan(5000);
    }
  });

  it('says an older ocd is too old for the button and how to run it in a terminal', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);

    bridge.setDoctorHandler(() =>
      Promise.resolve({
        exit_code: 2,
        signal: null,
        stdout: '',
        stderr:
          "ocd: doctor takes no arguments\nusage: ocd <command>\n  doctor      check this PC is ready for Open Console\n",
        stdout_truncated: false,
        stderr_truncated: false,
      }),
    );
    await click(h, button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    const view = text(section);
    expect(view).toContain('antiguo');
    expect(view).toContain('terminal');
    expect(view).toContain('ocd doctor');
    expect(section.querySelector('[data-doctor-failure]')).toBeTruthy();
    expect(section.querySelectorAll('[data-copy-command]')).toHaveLength(0);
  });

  it('does not overclaim when the only warning is the daemon not running', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    bridge.setDoctorHandler(() =>
      Promise.resolve(
        runJson([
          ...OK_CHECKS,
          check(
            'daemon',
            'warn',
            'daemon is not running',
            'start it with: systemctl --user start ocd.service',
            ['systemctl --user start ocd.service'],
          ),
        ]),
      ),
    );
    await click(h, button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    const view = text(section);
    expect(view).toContain('aviso');
    expect(view).not.toContain('Puedes usar las consolas');
    expect(view).not.toContain('no impiden jugar');
  });
});

describe('firewall first-time setup notice (T8 fixes)', () => {
  it('does not come back after the console is stopped once setup completed', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [] });
    const h = await bootReady(bridge);
    bridge.setHandler('add_console', () => {
      bridge.setResponse('consoles', {
        consoles: [
          { index: 1, name: 'Sala', port: 28989, running: false, session: { state: 'idle' } },
        ],
      });
      bridge.setResponse('devices', { console: 1, devices: [] });
      return Promise.resolve({ console: { index: 1, name: 'Sala', port: 28989 }, skipped: [] });
    });
    const section = () => h.target.querySelector('[data-section="consoles"]');
    const card = () => h.target.querySelector('[data-console-index="1"]');
    await click(h, button(section(), 'Crear mi primera consola'));
    await click(h, button(section(), 'Crear consola'));
    await settle(24);
    await h.sync(() => {});
    await click(h, button(card(), 'Abrir el firewall'));
    await settle(16);
    await h.sync(() => {});
    expect(text(card())).toContain('Ya solo falta encender la consola.');

    bridge.setResponse('consoles', {
      consoles: [{ index: 1, name: 'Sala', port: 28989, running: true, session: { state: 'idle' } }],
    });
    bridge.setResponse('start_console', { console: 1, running: true, warnings: [] });
    await click(h, h.target.querySelector('[aria-label="Encender consola Sala"]'));
    await settle(24);
    await h.sync(() => {});
    expect(text(card())).toContain('Ya solo falta emparejar el dispositivo.');

    const REQUEST_A = '0123456789abcdef0123456789abcdef';
    bridge.setResponse('pairing_requests', {
      console: 1,
      requests: [{ id: REQUEST_A, name: 'Tablet', address: '192.168.1.50' }],
    });
    bridge.setResponse('pairing_pin', {
      console: 1,
      paired: { name: 'Tablet', uuid: 'u-tablet', enabled: true },
      previously_paired: false,
      replaced: [],
      remaining: [],
    });
    await click(h, button(card(), 'Emparejar dispositivo en Sala'));
    await settle(16);
    const input = card().querySelector('input[name="pin"]');
    await h.sync(() => {
      input.value = '1234';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    bridge.setResponse('devices', {
      console: 1,
      devices: [{ name: 'Tablet', uuid: 'u-tablet', enabled: true }],
    });
    await click(h, button(card(), 'Emparejar'));
    await settle(24);
    await h.sync(() => {});
    expect(text(card())).not.toContain('Firewall abierto para Sala');

    bridge.setResponse('consoles', {
      consoles: [{ index: 1, name: 'Sala', port: 28989, running: false, session: { state: 'idle' } }],
    });
    bridge.setResponse('stop_console', { console: 1, running: false });
    await click(h, h.target.querySelector('[aria-label="Apagar consola Sala"]'));
    await settle(24);
    await h.sync(() => {});
    expect(text(card())).not.toContain('Firewall abierto para Sala');
    expect(text(card())).not.toContain('Ya solo falta');
  });

  it('stays visible when a running console device list is unknown', async () => {
    for (const loaded of [false, true]) {
      const target = document.createElement('div');
      document.body.appendChild(target);
      const app = mount(FirewallPanel, {
        target,
        props: {
          item: { index: 1, name: 'Sala', port: 28989, running: true },
          entry: { epoch: 0, status: 'open', error: null, token: 1 },
          devices: {
            epoch: 0,
            status: loaded ? 'unknown' : 'loading',
            devices: [],
            error: { code: 'daemon_unavailable', message: 'cannot reach daemon', status: 503 },
          },
        },
      });
      cleanup.push(async () => {
        await unmount(app);
        target.remove();
      });
      await tick();
      flushSync();
      const view = text(target);
      expect(view).toContain('Firewall abierto para Sala');
      expect(view).not.toContain('Ya solo falta');
      expect(view).toContain('Falta comprobar si la consola ya tiene un dispositivo emparejado.');
    }
  });
});

describe('doctor timeout copy (T8, S10)', () => {
  it('does not claim the process was stopped', () => {
    const copy = doctorErrorMessage({
      code: 'doctor_timeout',
      message: 'doctor timed out after 60000 ms; could not stop the child; outcome unknown',
    });
    expect(`${copy.title} ${copy.body}`).not.toMatch(/se detuvo|detuvo el proceso/);
    expect(copy.detail).toContain('could not stop');
  });

  it('says the app stopped waiting, the outcome is unknown and the process may still be running', () => {
    const copy = doctorErrorMessage({
      code: 'doctor_timeout',
      message:
        'doctor timed out after 60000 ms; stop signal sent and the child will be reaped when it exits; outcome unknown',
    });
    const all = `${copy.title} ${copy.body}`;
    expect(all).toContain('tardó demasiado');
    expect(all).toMatch(/dejó de esperar/);
    expect(all).toMatch(/desconocido|no se sabe/);
    expect(all).toMatch(/puede seguir en marcha/);
    expect(copy.detail).toContain('outcome unknown');
  });

  it('says output may be incomplete when ocd exited but its pipes stayed open', () => {
    const copy = doctorErrorMessage({ code: 'doctor_timeout_output', message: 'the doctor process finished, but its output was not closed within 60000 ms; the output may be incomplete' });
    const all = `${copy.title} ${copy.body}`;
    expect(all).toMatch(/incompleta/); expect(all).not.toMatch(/puede seguir en marcha/);
  });

  it('does not say a review is running when the earlier process is still alive', () => {
    const copy = doctorErrorMessage({
      code: 'doctor_busy',
      message:
        'previous doctor run (pid 1234) is still alive (outcome unknown); wait for it to end before retrying',
    });
    const all = `${copy.title} ${copy.body}`;
    expect(all).not.toMatch(/revisión en marcha/);
    expect(all).toMatch(/sigue vivo/);
    expect(all).toMatch(/desconocido|no se sabe/);
    expect(copy.detail).toContain('still alive');
  });

  it('does not claim the app only failed to start or wait when reading the pipes failed', () => {
    const copy = doctorErrorMessage({
      code: 'doctor_failed',
      message:
        'doctor stdout pipe was not captured; could not stop the child (Permission denied) and it will be reaped when it exits',
    });
    expect(`${copy.title} ${copy.body}`).toMatch(/iniciar, leer o esperar/);
    expect(copy.detail).toContain('could not stop');
  });
});

it('removes the hidden textarea when execCommand throws', async () => {
  Object.defineProperty(navigator, 'clipboard', { value: undefined, configurable: true });
  document.execCommand = () => { throw new Error('blocked'); };
  await expect(copyText('echo hi')).resolves.toBe(false);
  expect(document.body.querySelector('textarea')).toBeNull();
  delete document.execCommand;
});
