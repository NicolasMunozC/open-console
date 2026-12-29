import { describe, it, expect, afterEach, vi } from 'vitest';
import { makeManualBridge, mountApp, settle, text } from './helpers.js';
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
  const tab = navButton(h.target, 'Doctor');
  expect(tab).toBeTruthy();
  await click(h, tab);
  return doctorSection(h.target);
}

function doctorCheck(id, status = 'ok', found = 'ok', fix = null, commands = []) {
  return { id, status, found, fix, commands };
}

function doctorStdout(checks) {
  return `${JSON.stringify({ version: 1, checks })}\n`;
}

function allOkStdout() {
  const ids = [
    ['config', 'valid (/home/ana/.config/open-console/config.toml)'],
    ['profiles', '1 profile home exists'],
    ['library', 'exists (/home/ana/.steam/steamapps)'],
    ['image', "image 'localhost/open-console:dev' has contract '4'"],
    ['nvidia_driver', 'loaded driver 620.85.02'],
    ['cdi', 'NVIDIA CDI spec matches driver 620.85.02'],
    ['stale_cdi', 'no stale or conflicting CDI specs'],
    ['lib32', '32-bit NVIDIA libraries match driver 620.85.02'],
    ['gamepad_groups', 'host groups oc-console-1..8 exist'],
    ['gamepad_subgid', "subgid maps oc-console-1..8 for user 'ana'"],
    ['uhid', "'/dev/uhid' is readable and writable"],
    ['udev_rule', 'installed and matches the shipped rule'],
    ['firewall_helper', 'installed (/usr/lib/open-console/oc-firewall)'],
    ['firewall_policy', 'installed (/usr/share/polkit-1/actions/oc.policy)'],
    ['firewall_ports', 'console 1 firewall is open'],
    ['discovery', 'Avahi is running on the system bus; 1 LAN interface found'],
    ['nvenc', 'NVENC library is present for driver 620.85.02; real encoding is not tested by doctor'],
    ['disk_space', 'data and library share one filesystem with 20.0 GiB free'],
    ['service', 'installed and active (/home/ana/.config/systemd/user/ocd.service)'],
    ['daemon', 'daemon is running'],
  ];
  return doctorStdout(ids.map(([id, found]) => doctorCheck(id, 'ok', found)));
}

function runResult(overrides = {}) {
  return {
    exit_code: 0,
    signal: null,
    stdout: allOkStdout(),
    stderr: '',
    stdout_truncated: false,
    stderr_truncated: false,
    ...overrides,
  };
}

const MIXED_STDOUT = doctorStdout([
  doctorCheck('config', 'ok', 'valid'),
  doctorCheck(
    'cdi',
    'fail',
    'the CDI spec is stale',
    'sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml',
    ['sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml'],
  ),
  doctorCheck(
    'firewall_ports',
    'skip',
    'console 1 firewall status not checked',
    'ocd console firewall 1 status',
    ['ocd console firewall 1 status'],
  ),
  doctorCheck(
    'daemon',
    'warn',
    'daemon is not running',
    'start it with: systemctl --user start ocd.service',
    ['systemctl --user start ocd.service'],
  ),
  doctorCheck('disk_space', 'ok', 'shared filesystem with 20.0 GiB free'),
]);

describe('doctor view', () => {
  it('runs with a running state without fake progress, shows all ok, when it ran and can run again', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    expect(text(section)).toContain('Revisar que el PC puede con las consolas');
    expect(text(section)).toContain('No cambia nada en el PC ni te pide contraseña');
    expect(text(section)).toContain('Revisar el PC');
    expect(bridge.doctorCalls).toBe(0);

    const pending = deferred();
    bridge.setDoctorHandler(() => pending.promise);
    await click(h, button(section, 'Revisar el PC'));
    expect(bridge.doctorCalls).toBe(1);
    expect(text(section)).toContain('Revisando el PC…');
    expect(section.querySelector('[role="progressbar"]')).toBeFalsy();
    expect(text(section)).not.toContain('%');
    const runningButton = button(section, 'Revisando…');
    expect(runningButton?.disabled).toBe(true);

    pending.resolve(runResult());
    await settle(24);
    await h.sync(() => {});
    const view = text(section);
    expect(view).toContain('Todo listo: 20 comprobaciones correctas');
    expect(view).toContain('Driver NVIDIA');
    expect(view).toContain('loaded driver 620.85.02');
    expect(view).toContain('Última revisión:');
    expect(view).toMatch(/Última revisión: \d{2}:\d{2}:\d{2}/);
    expect(view).toContain('Los textos de «Encontrado» y «Arreglo» vienen tal cual de ocd, en inglés.');
    expect(section.querySelectorAll('[data-doctor-check]')).toHaveLength(20);
    expect(section.querySelector('[data-doctor-check="ok"]')?.getAttribute('data-doctor-id')).toBe(
      'config',
    );

    bridge.setDoctorHandler(() => Promise.resolve(runResult()));
    await click(h, button(section, 'Volver a revisar'));
    expect(bridge.doctorCalls).toBe(2);
    await settle(16);
    await h.sync(() => {});
    expect(text(section)).toContain('Todo listo: 20 comprobaciones correctas');
  });

  it('treats exit 1 with parseable lines as a normal result ordered problems, warnings, skipped and ok', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    bridge.setDoctorHandler(() =>
      Promise.resolve(
        runResult({
          exit_code: 1,
          stdout: MIXED_STDOUT,
          stderr: 'ocd: doctor found 1 failing check\n',
        }),
      ),
    );
    await click(h, section.querySelector('button[data-doctor-run]') || button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    const view = text(section);
    expect(view).toContain('1 problema');
    expect(view).toContain('the CDI spec is stale');
    expect(view).toContain('sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml');
    expect(view).toContain('daemon is not running');
    expect(view).toContain('start it with: systemctl --user start ocd.service');
    expect(view).toContain('console 1 firewall status not checked');
    expect(view).toContain('ocd console firewall 1 status');
    expect(view).toContain('Encontrado (texto de ocd, en inglés)');
    expect(view).toContain('Arreglo o comprobación (texto de ocd, en inglés)');
    const statuses = [...section.querySelectorAll('[data-doctor-check]')].map((el) =>
      el.getAttribute('data-doctor-check'),
    );
    expect(statuses).toEqual(['fail', 'warn', 'skip', 'ok', 'ok']);
    const ids = [...section.querySelectorAll('[data-doctor-check]')].map((el) =>
      el.getAttribute('data-doctor-id'),
    );
    expect(ids).toEqual(['cdi', 'daemon', 'firewall_ports', 'config', 'disk_space']);
    expect(button(section, 'Copiar comando')).toBeTruthy();
  });

  it('keeps unknown check ids truthful and rejects invalid statuses or shapes', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    bridge.setDoctorHandler(() =>
      Promise.resolve(
        runResult({
          stdout: doctorStdout([
            doctorCheck('config', 'ok', 'valid'),
            doctorCheck('future_check', 'warn', 'new warning', 'fix future'),
          ]),
        }),
      ),
    );
    await click(h, button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    let view = text(section);
    expect(view).toContain('future_check');
    expect(view).toContain('new warning');
    expect(view).not.toContain('Todo listo');
    expect(
      [...section.querySelectorAll('[data-doctor-check]')].map((el) =>
        el.getAttribute('data-doctor-check'),
      ),
    ).toEqual(['warn', 'ok']);

    bridge.setDoctorHandler(() =>
      Promise.resolve(
        runResult({
          stdout: doctorStdout([
            doctorCheck('config', 'ok', 'valid'),
            doctorCheck('odd_check', 'mystery', 'odd found', 'odd fix'),
          ]),
        }),
      ),
    );
    await click(h, button(section, 'Volver a revisar'));
    await settle(24);
    await h.sync(() => {});
    view = text(section);
    expect(section.querySelector('[data-doctor-failure]')).toBeTruthy();
    expect(view).not.toContain('Todo listo');
    expect(section.querySelectorAll('[data-doctor-check]')).toHaveLength(0);
  });

  it('shows other exits, signals, missing output and bounded stderr truthfully as failures', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    const cases = [
      {
        run: runResult({ exit_code: 2, stdout: '', stderr: 'ocd: boom\n' }),
        fragment: 'terminó con código 2',
      },
      {
        run: runResult({ exit_code: null, signal: 9, stdout: '', stderr: '' }),
        fragment: 'señal',
      },
      {
        run: runResult({ exit_code: 0, stdout: 'garbage without tabs\n', stderr: '' }),
        fragment: 'resultado válido',
      },
      {
        run: runResult({ exit_code: 0, stdout: '', stderr: '' }),
        fragment: 'resultado válido',
      },
      {
        run: runResult({
          exit_code: 3,
          stdout: '',
          stderr: 'x'.repeat(50000),
          stderr_truncated: true,
        }),
        fragment: 'La salida de error se recortó',
      },
    ];
    for (const item of cases) {
      bridge.setDoctorHandler(() => Promise.resolve(item.run));
      const retry = button(section, 'Volver a revisar') || button(section, 'Revisar el PC');
      await click(h, retry);
      await settle(24);
      await h.sync(() => {});
      const view = text(section);
      expect(view).toContain(item.fragment);
      expect(section.querySelector('[role="alert"]')).toBeTruthy();
      const stderr = section.querySelector('[data-doctor-stderr]');
      if (item.run.stderr) {
        expect(stderr).toBeTruthy();
        expect(stderr.textContent.length).toBeLessThan(5000);
      }
      expect(text(section)).not.toContain('Todo listo');
    }
  });

  it('maps missing, untrusted, old, timeout and busy doctor errors to clear Spanish answers', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    const cases = [
      {
        error: { code: 'doctor_binary_missing', message: 'installed ocd not found at /home/ana/.local/bin/ocd' },
        title: 'No se encontró el ocd instalado',
        fragment: '~/.local/bin/ocd',
      },
      {
        error: { code: 'doctor_binary_untrusted', message: 'ocd is not executable' },
        title: 'El ocd instalado no se puede ejecutar con seguridad',
        fragment: 'usuario o de root',
      },
      {
        error: { code: 'doctor_unsupported', message: 'installed ocd is too old for --json' },
        title: 'El ocd instalado es demasiado antiguo para este botón',
        fragment: 'terminal',
      },
      {
        error: { code: 'doctor_timeout', message: 'doctor timed out after 60000 ms and was stopped' },
        title: 'La revisión tardó demasiado',
        fragment: 'doctor_timeout',
      },
      {
        error: { code: 'doctor_busy', message: 'another doctor run is already in progress' },
        title: 'El proceso de la revisión anterior sigue vivo',
        fragment: 'doctor_busy',
      },
    ];
    for (const item of cases) {
      bridge.setDoctorHandler(() => Promise.reject(item.error));
      await click(h, button(section, 'Volver a revisar') || button(section, 'Revisar el PC'));
      await settle(16);
      await h.sync(() => {});
      const view = text(section);
      expect(view).toContain(item.title);
      expect(view).toContain(item.fragment);
      expect(view).toContain(item.error.code);
      expect(view).toContain(item.error.message);
      expect(button(section, 'Volver a revisar')).toBeTruthy();
    }
  });

  it('guards double clicks, shows a truncated note and keeps the last result across sections', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    const pending = deferred();
    bridge.setDoctorHandler(() => pending.promise);
    const runButton = button(section, 'Revisar el PC');
    await h.sync(() => {
      runButton.click();
      runButton.click();
    });
    await settle();
    expect(bridge.doctorCalls).toBe(1);
    expect(button(section, 'Revisando…')?.disabled).toBe(true);

    await click(h, navButton(h.target, 'Consolas'));
    expect(doctorSection(h.target).hasAttribute('hidden')).toBe(true);
    pending.resolve(
      runResult({
        exit_code: 1,
        stdout: MIXED_STDOUT,
        stderr: 'ocd: doctor found 1 failing check\n',
      }),
    );
    await settle(24);
    await h.sync(() => {});
    await openDoctor(h);
    const view = text(section);
    expect(view).toContain('1 problema');
    expect(bridge.doctorCalls).toBe(1);
  });

  it('copies a fix command as text and never executes it', async () => {
    const bridge = makeManualBridge();
    const h = await bootReady(bridge);
    const section = await openDoctor(h);
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    });
    bridge.setDoctorHandler(() => Promise.resolve(runResult({ exit_code: 1, stdout: MIXED_STDOUT })));
    await click(h, button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    const fix = 'sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml';
    const card = section.querySelector('[data-doctor-check="fail"]');
    expect(card).toBeTruthy();
    expect(card.querySelector('code')?.textContent).toContain(fix);
    const copy = button(card, 'Copiar comando');
    expect(copy).toBeTruthy();
    await click(h, copy);
    expect(writeText).toHaveBeenCalledWith(fix);
    expect(button(card, 'Copiado')).toBeTruthy();
    expect(bridge.requests).toEqual([]);
    expect(bridge.doctorCalls).toBe(1);
  });

  it('is reachable in every connection state and offers the doctor from the down screen', async () => {
    const bridge = makeManualBridge();
    bridge.setDoctorHandler(() => Promise.resolve(runResult()));
    const h = await boot(bridge);
    await h.sync(() => bridge.emitConnection('stopped'));
    await settle();
    expect(text(h.target)).toContain('El servicio está parado');
    await click(h, button(h.target, 'Ir al doctor'));
    const section = doctorSection(h.target);
    expect(section.hasAttribute('hidden')).toBe(false);
    expect(text(h.target)).not.toContain('El servicio está parado');
    expect(text(section)).toContain('Revisar que el PC puede con las consolas');
    bridge.clearRequests();
    await click(h, button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    expect(text(section)).toContain('Todo listo: 20 comprobaciones correctas');
    expect(bridge.doctorCalls).toBe(1);
    expect(bridge.requests).toEqual([]);

    await click(h, navButton(h.target, 'Consolas'));
    expect(text(h.target)).toContain('El servicio está parado');
    expect(doctorSection(h.target).hasAttribute('hidden')).toBe(true);

    await h.sync(() => bridge.emitConnection('ready'));
    bridge.setResponse('status', { ready: false, rebuild_error: 'podman is not answering' });
    await h.sync(() => bridge.emitConnection('rebuilding'));
    await settle();
    expect(text(h.target)).toContain('Preparando el servicio');
    await openDoctor(h);
    expect(text(doctorSection(h.target))).toContain('Revisar que el PC puede con las consolas');
    expect(text(h.target)).not.toContain('El servicio se está preparando');

    await click(h, navButton(h.target, 'Consolas'));
    await click(h, button(h.target, 'Ir al doctor'));
    expect(doctorSection(h.target).hasAttribute('hidden')).toBe(false);
  });

  it('works from the fake bridge scenarios with a stopped daemon', async () => {
    const fake = createFakeBridge({ query: '?connection=stopped&doctor=problems', autoConnect: false });
    const h = await boot(fake);
    await h.sync(() => {});
    await click(h, button(h.target, 'Ir al doctor'));
    const section = doctorSection(h.target);
    await click(h, button(section, 'Revisar el PC'));
    await settle(24);
    await h.sync(() => {});
    const view = text(section);
    expect(view).toContain('1 problema');
    expect(view).toContain('the CDI spec is stale');
    fake.dispose();
  });
});

describe('fake bridge doctor scenarios', () => {
  it('supports ok, problems, warnings, skipped, unknown, malformed, failures and errors', async () => {
    const ok = createFakeBridge({ query: '?connection=ready&doctor=ok', autoConnect: false });
    const okRun = await ok.runDoctor();
    expect(okRun.exit_code).toBe(0);
    const okDoc = JSON.parse(okRun.stdout);
    expect(okDoc.version).toBe(1);
    expect(okDoc.checks.every((entry) => entry.status === 'ok')).toBe(true);
    ok.dispose();

    const problems = createFakeBridge({ query: '?connection=ready&doctor=problems', autoConnect: false });
    const problemRun = await problems.runDoctor();
    expect(problemRun.exit_code).toBe(1);
    const problemDoc = JSON.parse(problemRun.stdout);
    expect(problemDoc.checks.some((entry) => entry.id === 'cdi' && entry.status === 'fail')).toBe(
      true,
    );
    problems.dispose();

    for (const scenario of ['warnings', 'skipped', 'unknown', 'malformed', 'huge', 'slow']) {
      const query =
        scenario === 'slow'
          ? '?connection=ready&doctor=slow&doctor_ms=1'
          : `?connection=ready&doctor=${scenario}`;
      const bridge = createFakeBridge({ query, autoConnect: false });
      const run = await bridge.runDoctor();
      expect(run && typeof run.stdout === 'string').toBe(true);
      bridge.dispose();
    }

    for (const scenario of ['missing', 'not-executable', 'old', 'timeout', 'busy', 'exit2', 'signal', 'no-output']) {
      const bridge = createFakeBridge({
        query: `?connection=ready&doctor=${scenario}`,
        autoConnect: false,
      });
      if (scenario === 'exit2' || scenario === 'signal' || scenario === 'no-output') {
        const run = await bridge.runDoctor();
        expect(run && typeof run.stdout === 'string').toBe(true);
      } else {
        await expect(bridge.runDoctor()).rejects.toMatchObject({
          code: expect.stringMatching(/^doctor_/),
        });
      }
      bridge.dispose();
    }
  });
});
