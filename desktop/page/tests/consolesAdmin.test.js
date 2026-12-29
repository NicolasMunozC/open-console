import { describe, it, expect, afterEach, vi } from 'vitest';
import { makeManualBridge, mountApp, ops, settle, text } from './helpers.js';
import { pairingErrorMessage } from '../src/lib/pairing.js';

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

function consolesSection(root) {
  return root.querySelector('[data-section="consoles"]');
}

function section(root, id) {
  return root.querySelector(`[data-section="${id}"]`);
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

const REQUEST_A = '0123456789abcdef0123456789abcdef';
const REQUEST_B = 'fedcba9876543210fedcba9876543210';

describe('create console and firewall', () => {
  it('creates a console at the daemon index and opens the firewall with a explained prompt', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [] });
    const h = await bootReady(bridge);

    const empty = text(section(h.target, 'consoles'));
    expect(empty).toContain('Todavía no hay consolas');
    await click(h, button(section(h.target, 'consoles'), 'Crear mi primera consola'));
    const form = section(h.target, 'consoles');
    expect(text(form)).toContain('Nueva consola');
    expect(text(form)).toContain('primer número libre');
    expect(text(form)).toContain('cualquier dispositivo con Moonlight');
    expect(text(form)).not.toContain('TV o monitor');

    const nameInput = form.querySelector('#console-name');
    await h.sync(() => {
      nameInput.value = 'TV estudio';
      nameInput.dispatchEvent(new Event('input', { bubbles: true }));
    });

    const pending = deferred();
    bridge.setHandler('add_console', () => pending.promise);
    const submit = button(form, 'Crear consola');
    await h.sync(() => {
      submit.click();
      submit.click();
    });
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'add_console')).toHaveLength(1);
    expect(bridge.requests.find((r) => r.op === 'add_console')).toEqual({
      op: 'add_console',
      name: 'TV estudio',
    });
    expect(button(section(h.target, 'consoles'), 'Creando consola…')?.disabled).toBe(true);

    bridge.setResponse('consoles', {
      consoles: [
        { index: 3, name: 'TV estudio', port: 29189, running: false, session: { state: 'idle' } },
      ],
    });
    pending.resolve({
      console: { index: 3, name: 'TV estudio', port: 29189 },
      skipped: [],
    });
    await settle(24);
    await h.sync(() => {});

    const view = consolesSection(h.target);
    expect(text(view)).toContain('Consola 3 · puerto 29189');
    expect(text(view)).toContain('Consola creada en el puerto 29189');
    expect(text(view)).toContain('Te pedirá la contraseña de tu usuario');
    expect(text(view)).toContain('solo se abren los puertos de esta consola');
    expect(view.querySelector('input[type="password"]')).toBeFalsy();
    expect(bridge.firewallCalls).toEqual([]);

    const open = button(card(h.target, 3), 'Abrir el firewall');
    const firewallPending = deferred();
    bridge.setFirewallHandler(() => firewallPending.promise);
    await h.sync(() => {
      open.click();
      open.click();
    });
    await settle();
    expect(bridge.firewallCalls).toEqual([3]);
    expect(text(card(h.target, 3))).toContain('Abriendo el firewall de TV estudio');
    expect(text(card(h.target, 3))).toContain('El sistema te está pidiendo la contraseña');

    firewallPending.resolve(null);
    await settle(16);
    await h.sync(() => {});
    expect(text(card(h.target, 3))).toContain('Firewall abierto para TV estudio');
    expect(text(card(h.target, 3))).toContain('red local');
  });

  it('leaves the console created and shows the exact remedy and retry after cancel, missing helper or failure', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [] });
    const h = await bootReady(bridge);
    bridge.setHandler('add_console', () => {
      bridge.setResponse('consoles', {
        consoles: [
          { index: 1, name: 'Sala', port: 28989, running: false, session: { state: 'idle' } },
        ],
      });
      return Promise.resolve({ console: { index: 1, name: 'Sala', port: 28989 }, skipped: [] });
    });
    await click(h, button(section(h.target, 'consoles'), 'Crear mi primera consola'));
    const nameInput = section(h.target, 'consoles').querySelector('#console-name');
    await h.sync(() => {
      nameInput.value = 'Sala';
      nameInput.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(section(h.target, 'consoles'), 'Crear consola'));
    await settle(24);
    await h.sync(() => {});
    expect(card(h.target, 1)).toBeTruthy();

    const cases = [
      {
        error: { code: 'firewall_cancelled', message: 'authorization cancelled' },
        fragment: 'Se canceló la petición de contraseña',
      },
      {
        error: { code: 'firewall_helper_missing', message: 'firewall helper is not installed' },
        fragment: 'El ayudante del firewall no está instalado',
      },
      {
        error: { code: 'firewall_conflict', message: 'conflict with a user firewall rule' },
        fragment: 'conflicto con una regla',
      },
      {
        error: { code: 'firewall_failed', message: 'helper failed (helper exit 1)' },
        fragment: 'no se pudo completar',
      },
    ];

    for (const item of cases) {
      bridge.setFirewallHandler(() => Promise.reject(item.error));
      const retryLabel =
        card(h.target, 1).querySelector('[data-firewall-retry]')?.textContent.trim() ===
        'Reintentar abrir el firewall'
          ? 'Reintentar abrir el firewall'
          : 'Abrir el firewall';
      await click(h, button(card(h.target, 1), retryLabel));
      await settle(16);
      await h.sync(() => {});
      const view = text(card(h.target, 1));
      expect(card(h.target, 1)).toBeTruthy();
      expect(view).toContain('La consola está creada, pero el firewall sigue cerrado');
      expect(view).toContain(item.fragment);
      expect(view).toContain('ocd console firewall 1 open');
      expect(view).toContain(item.error.code);
      expect(button(card(h.target, 1), 'Reintentar abrir el firewall')).toBeTruthy();
      expect(card(h.target, 1).querySelector('[role="alert"]')).toBeTruthy();
    }

    bridge.setFirewallHandler(() => Promise.resolve(null));
    await click(h, button(card(h.target, 1), 'Reintentar abrir el firewall'));
    await settle(16);
    await h.sync(() => {});
    expect(text(card(h.target, 1))).toContain('Firewall abierto para Sala');
    expect(button(card(h.target, 1), 'Reintentar abrir el firewall')).toBeFalsy();
  });

  it('lets the person skip the firewall now and keeps the remedy and retry on the card', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [] });
    const h = await bootReady(bridge);
    bridge.setHandler('add_console', () => {
      bridge.setResponse('consoles', {
        consoles: [
          { index: 1, name: 'Sala', port: 28989, running: false, session: { state: 'idle' } },
        ],
      });
      return Promise.resolve({ console: { index: 1, name: 'Sala', port: 28989 }, skipped: [] });
    });
    await click(h, button(section(h.target, 'consoles'), 'Crear mi primera consola'));
    await click(h, button(section(h.target, 'consoles'), 'Crear consola'));
    await settle(24);
    await h.sync(() => {});
    expect(text(card(h.target, 1))).toContain('Te pedirá la contraseña de tu usuario');

    await click(h, button(card(h.target, 1), 'Ahora no'));
    expect(bridge.firewallCalls).toEqual([]);
    const view = text(card(h.target, 1));
    expect(view).toContain('La consola está creada, pero el firewall sigue cerrado');
    expect(view).toContain('ocd console firewall 1 open');
    expect(button(card(h.target, 1), 'Reintentar abrir el firewall')).toBeTruthy();
  });

  it('updates the firewall open notice to only what is missing and hides it when nothing is', async () => {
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
    await click(h, button(section(h.target, 'consoles'), 'Crear mi primera consola'));
    const nameInput = section(h.target, 'consoles').querySelector('#console-name');
    await h.sync(() => {
      nameInput.value = 'Sala';
      nameInput.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(section(h.target, 'consoles'), 'Crear consola'));
    await settle(24);
    await h.sync(() => {});
    await click(h, button(card(h.target, 1), 'Abrir el firewall'));
    await settle(16);
    await h.sync(() => {});
    expect(text(card(h.target, 1))).toContain('Ya solo falta encender la consola.');
    expect(text(card(h.target, 1))).not.toContain('emparejar el dispositivo');

    bridge.setResponse('consoles', {
      consoles: [
        { index: 1, name: 'Sala', port: 28989, running: true, session: { state: 'idle' } },
      ],
    });
    bridge.setResponse('start_console', { console: 1, running: true, warnings: [] });
    await click(h, h.target.querySelector('[aria-label="Encender consola Sala"]'));
    await settle(24);
    await h.sync(() => {});
    expect(text(card(h.target, 1))).toContain('Ya solo falta emparejar el dispositivo.');
    expect(text(card(h.target, 1))).not.toContain('encender la consola');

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
    await click(h, button(card(h.target, 1), 'Emparejar dispositivo en Sala'));
    await settle(16);
    const input = card(h.target, 1).querySelector('input[name="pin"]');
    await h.sync(() => {
      input.value = '1234';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    bridge.setResponse('devices', {
      console: 1,
      devices: [{ name: 'Tablet', uuid: 'u-tablet', enabled: true }],
    });
    await click(h, button(card(h.target, 1), 'Emparejar'));
    await settle(24);
    await h.sync(() => {});
    const view = text(card(h.target, 1));
    expect(view).toContain('Tablet');
    expect(view).not.toContain('Firewall abierto para Sala');
    expect(view).not.toContain('Ya solo falta');
  });

  it('shows a clear Spanish create error and keeps the form usable', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [] });
    const h = await bootReady(bridge);
    await click(h, button(section(h.target, 'consoles'), 'Crear mi primera consola'));
    bridge.setFailure('add_console', {
      code: 'invalid_config',
      message: 'invalid console name',
      status: 400,
    });
    await click(h, button(section(h.target, 'consoles'), 'Crear consola'));
    await settle(16);
    const view = text(section(h.target, 'consoles'));
    expect(view).toContain('No se pudo crear la consola');
    expect(view).toContain('invalid_config');
    expect(button(section(h.target, 'consoles'), 'Crear consola')?.disabled).toBe(false);
  });
});

describe('devices and unpair', () => {
  it('lists every paired device, offers no pairing on a console with a device, and unpairs with confirmation', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: { running: true },
        2: { running: true },
      }),
    );
    bridge.setResponse('devices', (op) =>
      op.console === 1
        ? {
            console: 1,
            devices: [
              { name: 'Tablet del salón', uuid: 'tab-1', enabled: true },
              { name: 'Teléfono', uuid: 'phone-1', enabled: false },
            ],
          }
        : { console: 2, devices: [] },
    );
    const h = await bootReady(bridge);
    await settle(16);
    await h.sync(() => {});

    const one = card(h.target, 1);
    expect(text(one)).toContain('Tablet del salón');
    expect(text(one)).toContain('Teléfono');
    expect(text(one)).toContain('Deshabilitado');
    expect(button(one, 'Emparejar dispositivo en TV comedor')).toBeFalsy();
    expect(button(card(h.target, 2), 'Emparejar dispositivo en Sala')).toBeTruthy();
    expect(text(card(h.target, 2))).toContain('no tiene ningún dispositivo emparejado');

    const unpair = button(one, 'Desemparejar Tablet del salón de TV comedor');
    await click(h, unpair);
    let dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('Tablet del salón');
    expect(text(dialog)).toContain('TV comedor');
    expect(text(dialog)).toContain('dejará de poder conectarse');
    expect(bridge.requests.filter((r) => r.op === 'unpair_device')).toHaveLength(0);

    await click(h, button(dialog, 'Cancelar'));
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'unpair_device')).toHaveLength(0);

    await click(h, unpair);
    dialog = h.target.querySelector('[role="dialog"]');
    const pending = deferred();
    bridge.setHandler('unpair_device', (op) => {
      if (op.uuid === 'tab-1') return pending.promise;
      return Promise.resolve({ console: op.console, uuid: op.uuid, removed: true });
    });
    const accept = button(dialog, 'Sí, desemparejar');
    await h.sync(() => {
      accept.click();
      accept.click();
    });
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'unpair_device')).toHaveLength(1);
    expect(bridge.requests.find((r) => r.op === 'unpair_device')).toEqual({
      op: 'unpair_device',
      console: 1,
      uuid: 'tab-1',
    });
    expect(button(card(h.target, 1), 'Desemparejar Teléfono de TV comedor')?.disabled).toBe(true);

    bridge.setResponse('devices', {
      console: 1,
      devices: [{ name: 'Teléfono', uuid: 'phone-1', enabled: false }],
    });
    pending.resolve({ console: 1, uuid: 'tab-1', removed: true });
    await settle(24);
    await h.sync(() => {});
    expect(text(card(h.target, 1))).not.toContain('Tablet del salón');
    expect(text(card(h.target, 1))).toContain('Teléfono');

    bridge.setResponse('devices', { console: 1, devices: [] });
    await click(h, button(card(h.target, 1), 'Desemparejar Teléfono de TV comedor'));
    dialog = h.target.querySelector('[role="dialog"]');
    await click(h, button(dialog, 'Sí, desemparejar'));
    await settle(24);
    await h.sync(() => {});
    expect(text(card(h.target, 1))).toContain('no tiene ningún dispositivo emparejado');
    expect(button(card(h.target, 1), 'Emparejar dispositivo en TV comedor')).toBeTruthy();
  });

  it('unpairs all devices with a confirmation naming them and the console', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', twoConsoles({ 1: { running: true } }));
    bridge.setResponse('devices', {
      console: 1,
      devices: [
        { name: 'Tablet', uuid: 'tab-1', enabled: true },
        { name: 'TV', uuid: 'tv-1', enabled: true },
      ],
    });
    const h = await bootReady(bridge);
    await settle(16);
    await h.sync(() => {});
    await click(h, button(card(h.target, 1), 'Desemparejar todos los dispositivos de TV comedor'));
    const dialog = h.target.querySelector('[role="dialog"]');
    expect(text(dialog)).toContain('Tablet');
    expect(text(dialog)).toContain('TV');
    expect(text(dialog)).toContain('TV comedor');
    bridge.setResponse('devices', { console: 1, devices: [] });
    await click(h, button(dialog, 'Sí, desemparejar todos'));
    await settle(24);
    await h.sync(() => {});
    expect(bridge.requests.find((r) => r.op === 'unpair_all')).toEqual({
      op: 'unpair_all',
      console: 1,
    });
    expect(text(card(h.target, 1))).toContain('no tiene ningún dispositivo emparejado');
  });

  it('shows a truthful Spanish error when unpairing fails', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', twoConsoles({ 1: { running: true } }));
    bridge.setResponse('devices', {
      console: 1,
      devices: [{ name: 'Tablet', uuid: 'tab-1', enabled: true }],
    });
    bridge.setFailure('unpair_device', {
      code: 'sunshine_unavailable',
      message: 'sunshine did not answer',
      status: 502,
    });
    const h = await bootReady(bridge);
    await settle(16);
    await h.sync(() => {});
    await click(h, button(card(h.target, 1), 'Desemparejar Tablet de TV comedor'));
    await click(h, button(h.target.querySelector('[role="dialog"]'), 'Sí, desemparejar'));
    await settle(16);
    await h.sync(() => {});
    const view = text(card(h.target, 1));
    expect(view).toContain('Sunshine no responde');
    expect(view).toContain('sunshine_unavailable');
    expect(card(h.target, 1).querySelector('[role="alert"]')).toBeTruthy();
  });

  it('does not request devices for a stopped console and offers no pairing when it cannot know', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', twoConsoles());
    const h = await bootReady(bridge);
    await settle(16);
    await h.sync(() => {});
    expect(bridge.requests.filter((r) => r.op === 'devices')).toHaveLength(0);
    const one = card(h.target, 1);
    expect(text(one)).toContain('Enciende la consola para ver qué dispositivo tiene emparejado');
    expect(button(one, 'Emparejar dispositivo en TV comedor')).toBeFalsy();
  });
});

describe('pairing', () => {
  async function pairingReady(bridge) {
    bridge.setResponse('consoles', twoConsoles({ 2: { running: true } }));
    bridge.setResponse('devices', (op) =>
      op.console === 2 ? { console: 2, devices: [] } : { console: 1, devices: [] },
    );
    const h = await bootReady(bridge);
    await settle(16);
    await h.sync(() => {});
    return h;
  }

  it('explains Moonlight steps with name and port, polls only while open, and pairs with a paste keeping leading zeros', async () => {
    vi.useFakeTimers();
    const bridge = makeManualBridge();
    bridge.setResponse('pairing_requests', {
      console: 2,
      requests: [{ id: REQUEST_A, name: 'deck', address: '192.168.1.50' }],
    });
    const h = await pairingReady(bridge);
    bridge.clearRequests();

    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'pairing_requests')).toHaveLength(1);
    let panel = card(h.target, 2);
    const panelText = text(panel);
    expect(panelText).toContain('Abre Moonlight en el dispositivo');
    expect(panelText).toContain('Sala');
    expect(panelText).toContain('29089');
    expect(panelText).toContain('si no aparece');
    expect(panelText).toContain('deck');
    expect(panelText).toContain('quiere emparejarse con Sala');

    const input = panel.querySelector('input[name="pin"]');
    expect(input).toBeTruthy();
    expect(input.getAttribute('inputmode')).toBe('numeric');
    expect(input.getAttribute('maxlength')).toBe('4');
    await h.sync(() => {
      input.value = '00a42';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(input.value).toBe('0042');

    const pending = deferred();
    bridge.setHandler('pairing_pin', () => pending.promise);
    const submit = button(panel, 'Emparejar');
    await h.sync(() => {
      submit.click();
      submit.click();
    });
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'pairing_pin')).toHaveLength(1);
    const sent = bridge.requests.find((r) => r.op === 'pairing_pin');
    expect(sent).toEqual({
      op: 'pairing_pin',
      console: 2,
      pin: '0042',
      name: 'deck',
      request: REQUEST_A,
    });
    expect(sent.replace).toBeUndefined();
    expect(panel.querySelector('input[name="pin"]').value).toBe('');

    await vi.advanceTimersByTimeAsync(500);
    expect(bridge.requests.filter((r) => r.op === 'pairing_requests')).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(2000);
    expect(bridge.requests.filter((r) => r.op === 'pairing_requests').length).toBeGreaterThan(1);

    bridge.setResponse('devices', {
      console: 2,
      devices: [{ name: 'deck', uuid: 'u-deck', enabled: true }],
    });
    bridge.setResponse('pairing_requests', { console: 2, requests: [] });
    pending.resolve({
      console: 2,
      paired: { name: 'deck', uuid: 'u-deck', enabled: true },
      previously_paired: false,
      replaced: [],
      remaining: [],
    });
    await settle(24);
    await h.sync(() => {});

    const view = text(card(h.target, 2));
    expect(view).toContain('deck');
    expect(view).toContain('lista');
    expect(view).toContain('se emparejó con Sala');
    expect(view).not.toContain('PIN de 4 cifras');
    expect(card(h.target, 2).querySelector('input[name="pin"]')).toBeFalsy();
    expect(h.target.querySelector('[role="status"]')?.textContent || text(h.target)).not.toContain(
      '0042',
    );

    const before = bridge.requests.filter((r) => r.op === 'pairing_requests').length;
    await vi.advanceTimersByTimeAsync(10000);
    expect(bridge.requests.filter((r) => r.op === 'pairing_requests')).toHaveLength(before);
  });

  it('stops polling when the panel closes, the section is hidden, the console stops or the connection drops', async () => {
    vi.useFakeTimers();
    const bridge = makeManualBridge();
    bridge.setResponse('pairing_requests', { console: 2, requests: [] });
    const h = await pairingReady(bridge);
    bridge.clearRequests();

    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle();
    const afterOpen = bridge.requests.filter((r) => r.op === 'pairing_requests').length;
    await click(h, button(card(h.target, 2), 'Cancelar'));
    expect(card(h.target, 2).querySelector('input[name="pin"]')).toBeFalsy();
    await vi.advanceTimersByTimeAsync(10000);
    expect(bridge.requests.filter((r) => r.op === 'pairing_requests')).toHaveLength(afterOpen);

    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle();
    const beforeHidden = bridge.requests.filter((r) => r.op === 'pairing_requests').length;
    await click(h, h.target.querySelector('nav button:nth-child(2)'));
    await vi.advanceTimersByTimeAsync(10000);
    expect(bridge.requests.filter((r) => r.op === 'pairing_requests')).toHaveLength(beforeHidden);
    await click(h, h.target.querySelector('nav button:nth-child(1)'));
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'pairing_requests').length).toBeGreaterThan(
      beforeHidden,
    );

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 300,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
          consoles: twoConsoles({ 2: { running: false } }).consoles,
        },
      }),
    );
    await settle();
    await h.sync(() => {});
    expect(card(h.target, 2).querySelector('input[name="pin"]')).toBeFalsy();
    const stoppedCount = bridge.requests.filter((r) => r.op === 'pairing_requests').length;
    await vi.advanceTimersByTimeAsync(10000);
    expect(bridge.requests.filter((r) => r.op === 'pairing_requests')).toHaveLength(stoppedCount);
    expect(text(card(h.target, 2))).toContain('La consola se apagó');

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 301,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
          consoles: twoConsoles({ 2: { running: true } }).consoles,
        },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle();
    const beforeDrop = bridge.requests.filter((r) => r.op === 'pairing_requests').length;
    await h.sync(() => bridge.emitConnection('connecting'));
    await settle();
    await vi.advanceTimersByTimeAsync(10000);
    expect(bridge.requests.filter((r) => r.op === 'pairing_requests')).toHaveLength(beforeDrop);
    expect(card(h.target, 2).querySelector('input[name="pin"]')).toBeFalsy();
  });

  it('picks one when several requests wait and sends the chosen request id', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('pairing_requests', {
      console: 2,
      requests: [
        { id: REQUEST_A, name: 'deck', address: '192.168.1.50' },
        { id: REQUEST_B, name: 'phone', address: '192.168.1.51' },
      ],
    });
    const h = await pairingReady(bridge);
    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle(16);
    await h.sync(() => {});
    const panel = card(h.target, 2);
    expect(text(panel)).toContain('Hay varias solicitudes esperando');
    expect(panel.querySelector('input[name="pin"]')).toBeFalsy();
    expect(text(panel)).toContain('deck');
    expect(text(panel)).toContain('phone');

    await click(h, button(panel, 'Elegir phone'));
    expect(text(card(h.target, 2))).toContain('phone quiere emparejarse con Sala');
    const input = card(h.target, 2).querySelector('input[name="pin"]');
    await h.sync(() => {
      input.value = '1234';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    bridge.setHandler('pairing_pin', () => Promise.resolve({
      console: 2,
      paired: { name: 'phone', uuid: 'u-phone', enabled: true },
      previously_paired: false,
      replaced: [],
      remaining: [],
    }));
    bridge.setResponse('devices', {
      console: 2,
      devices: [{ name: 'phone', uuid: 'u-phone', enabled: true }],
    });
    bridge.setResponse('pairing_requests', { console: 2, requests: [] });
    await click(h, button(card(h.target, 2), 'Emparejar'));
    await settle(24);
    await h.sync(() => {});
    const sent = bridge.requests.find((r) => r.op === 'pairing_pin');
    expect(sent.request).toBe(REQUEST_B);
    expect(sent.name).toBe('phone');
  });

  it('handles console_has_device truthfully, refreshes devices and never offers replace', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('pairing_requests', {
      console: 2,
      requests: [{ id: REQUEST_A, name: 'deck', address: '192.168.1.50' }],
    });
    const h = await pairingReady(bridge);
    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle(16);
    await h.sync(() => {});
    bridge.setFailure('pairing_pin', {
      code: 'console_has_device',
      message: 'console 2 already has paired devices; pass replace to replace them',
      status: 409,
    });
    bridge.setResponse('devices', {
      console: 2,
      devices: [{ name: 'Otro dispositivo', uuid: 'other-1', enabled: true }],
    });
    const input = card(h.target, 2).querySelector('input[name="pin"]');
    await h.sync(() => {
      input.value = '4321';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(card(h.target, 2), 'Emparejar'));
    await settle(24);
    await h.sync(() => {});
    const view = text(card(h.target, 2));
    expect(view).toContain('ya tiene un dispositivo emparejado');
    expect(view).toContain('Otro dispositivo');
    expect(view).not.toContain('Reemplazar');
    expect(button(card(h.target, 2), 'Emparejar dispositivo en Sala')).toBeFalsy();
    expect(card(h.target, 2).querySelector('input[name="pin"]')).toBeFalsy();
    const sent = bridge.requests.find((r) => r.op === 'pairing_pin');
    expect(sent.replace).toBeUndefined();
  });

  it('shows clear Spanish messages with the code for pairing failures and clears the PIN', async () => {
    const cases = [
      ['pin_rejected', 'Ese PIN no vale'],
      ['no_pairing_request', 'Moonlight no ha pedido ningún PIN'],
      ['pairing_request_not_found', 'La solicitud de PIN expiró'],
      ['pairing_timeout', 'Moonlight no respondió a tiempo'],
      ['timeout', 'no respondió a tiempo'],
      ['sunshine_unavailable', 'Sunshine no responde'],
      ['sunshine_auth_failed', 'Sunshine rechazó la conexión'],
      ['sunshine_bad_response', 'respuesta no válida'],
      ['sunshine_unexpected_response', 'respuesta inesperada'],
      ['sunshine_credentials_unavailable', 'Faltan las credenciales'],
      ['sunshine_certificate_unavailable', 'Falta el certificado'],
      ['sunshine_certificate_mismatch', 'certificado de la consola no coincide'],
      ['sunshine_state_unavailable', 'estado de Sunshine'],
      ['pairing_not_confirmed', 'no completó el emparejamiento'],
      ['pairing_duplicate_cleanup_failed', 'limpiar un emparejamiento anterior'],
      ['pairing_busy', 'Ya hay un emparejamiento en marcha'],
      ['invalid_pin', 'PIN no válido'],
    ];

    for (const [code, fragment] of cases) {
      const bridge = makeManualBridge();
      bridge.setResponse('pairing_requests', {
        console: 2,
        requests: [{ id: REQUEST_A, name: 'deck', address: '192.168.1.50' }],
      });
      const h = await pairingReady(bridge);
      await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
      await settle(16);
      await h.sync(() => {});
      bridge.setFailure('pairing_pin', {
        code,
        message: `daemon failed with ${code} for pin 9876`,
        status: 409,
      });
      const input = card(h.target, 2).querySelector('input[name="pin"]');
      await h.sync(() => {
        input.value = '9876';
        input.dispatchEvent(new Event('input', { bubbles: true }));
      });
      await click(h, button(card(h.target, 2), 'Emparejar'));
      await settle(16);
      await h.sync(() => {});
      const panel = text(card(h.target, 2));
      expect(panel, code).toContain(fragment);
      expect(panel, code).toContain(code);
      expect(panel, code).not.toContain('9876');
      expect(card(h.target, 2).querySelector('input[name="pin"]').value).toBe('');
      expect(text(h.target.querySelector('.sr-only[role="status"]') || h.target)).not.toContain(
        '9876',
      );
      await h.destroy();
      cleanup = cleanup.filter((fn) => fn !== h.destroy);
    }
  });

  it('closes pairing after console_not_running and keeps the PIN field empty', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('pairing_requests', {
      console: 2,
      requests: [{ id: REQUEST_A, name: 'deck', address: '192.168.1.50' }],
    });
    const h = await pairingReady(bridge);
    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle(16);
    await h.sync(() => {});
    bridge.setFailure('pairing_pin', {
      code: 'console_not_running',
      message: 'console 2 is not running',
      status: 409,
    });
    const input = card(h.target, 2).querySelector('input[name="pin"]');
    await h.sync(() => {
      input.value = '2468';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(card(h.target, 2), 'Emparejar'));
    await settle(16);
    await h.sync(() => {});
    expect(card(h.target, 2).querySelector('input[name="pin"]')).toBeFalsy();
    expect(text(card(h.target, 2))).toContain('La consola está apagada');
    expect(text(card(h.target, 2))).not.toContain('2468');
  });

  it('shows a newly paired device and unverified old ones from a real-shaped error', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('pairing_requests', {
      console: 2,
      requests: [{ id: REQUEST_A, name: 'tablet', address: '192.168.1.50' }],
    });
    const h = await pairingReady(bridge);
    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle(16);
    await h.sync(() => {});
    bridge.setFailure('pairing_pin', {
      code: 'pairing_duplicate_cleanup_failed',
      message:
        'device tablet was paired, but the device list could not be read to verify removal of phone; check ocd console devices 2',
      status: 502,
      confirmed: true,
      paired: { name: 'tablet', uuid: 'new-uuid' },
      previously_paired: true,
      replaced: [],
      remaining: [],
      unverified: [{ name: 'phone', uuid: 'old-uuid' }],
    });
    const input = card(h.target, 2).querySelector('input[name="pin"]');
    await h.sync(() => {
      input.value = '2468';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(card(h.target, 2), 'Emparejar'));
    await settle(24);
    await h.sync(() => {});
    const view = text(card(h.target, 2));
    expect(view).toContain('tablet quedó emparejado');
    expect(view).toContain('No se pudo confirmar si se quitaron: phone');
    expect(view).toContain('Revisa la lista de dispositivos');
    expect(view).toContain('pairing_duplicate_cleanup_failed');
    expect(view).not.toContain('2468');
  });

  it('guides a new console from firewall to turning it on, checking devices, and only then pairing', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [] });
    const h = await bootReady(bridge);
    bridge.setHandler('add_console', () => {
      bridge.setResponse('consoles', {
        consoles: [
          { index: 1, name: 'Sala', port: 28989, running: false, session: { state: 'idle' } },
        ],
      });
      return Promise.resolve({ console: { index: 1, name: 'Sala', port: 28989 }, skipped: [] });
    });
    await click(h, button(section(h.target, 'consoles'), 'Crear mi primera consola'));
    await click(h, button(section(h.target, 'consoles'), 'Crear consola'));
    await settle(24);
    await h.sync(() => {});
    expect(card(h.target, 1)).toBeTruthy();
    expect(text(card(h.target, 1))).not.toContain('no tiene ningún dispositivo emparejado');
    expect(button(card(h.target, 1), 'Emparejar dispositivo en Sala')).toBeFalsy();
    expect(text(card(h.target, 1))).toContain('No se sabe si esta consola tiene un dispositivo');

    await click(h, button(card(h.target, 1), 'Abrir el firewall'));
    expect(text(card(h.target, 1))).toContain('Firewall abierto para Sala');

    bridge.setResponse('consoles', {
      consoles: [
        { index: 1, name: 'Sala', port: 28989, running: true, session: { state: 'idle' } },
      ],
    });
    bridge.setResponse('devices', { console: 1, devices: [] });
    bridge.setResponse('pairing_requests', { console: 1, requests: [] });
    await click(h, button(card(h.target, 1), 'Encender consola Sala'));
    await settle(24);
    await h.sync(() => {});
    expect(bridge.requests.find((r) => r.op === 'start_console')?.console).toBe(1);
    const devicesRequest = bridge.requests.filter((r) => r.op === 'devices' && r.console === 1);
    expect(devicesRequest.length).toBeGreaterThan(0);
    expect(text(card(h.target, 1))).toContain('no tiene ningún dispositivo emparejado');
    const openPair = button(card(h.target, 1), 'Emparejar dispositivo en Sala');
    expect(openPair).toBeTruthy();
    await click(h, openPair);
    await settle(16);
    await h.sync(() => {});
    expect(text(card(h.target, 1))).toContain('Esperando a que Moonlight pida un PIN');
    expect(bridge.requests.filter((r) => r.op === 'pairing_requests').length).toBeGreaterThan(0);
  });
});

describe('T3 advisories', () => {
  it('keeps the card consistent with the start/stop answer until a fresh consoles fetch lands', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', twoConsoles());
    const h = await bootReady(bridge);

    const startPending = deferred();
    const consolesFetch = deferred();
    let consolesCalls = 0;
    bridge.setHandler('start_console', () => startPending.promise);
    bridge.setHandler('consoles', () => {
      consolesCalls += 1;
      if (consolesCalls === 1) return consolesFetch.promise;
      return Promise.resolve(twoConsoles({ 1: { running: true } }));
    });

    const start = h.target.querySelector('[aria-label="Encender consola TV comedor"]');
    await h.sync(() => start.click());
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'status')).toHaveLength(0);

    startPending.resolve({ console: 1, running: true, warnings: [] });
    await settle(16);
    await h.sync(() => {});
    const one = card(h.target, 1);
    expect(text(one)).toContain('Encendida');
    expect(text(one)).not.toContain('Apagada');
    expect(button(one, 'Encender consola TV comedor')).toBeFalsy();
    const stopButton = button(one, 'Apagar consola TV comedor');
    expect(stopButton).toBeTruthy();
    expect(stopButton.disabled).toBe(true);
    expect(bridge.requests.filter((r) => r.op === 'status').length).toBeGreaterThan(0);

    consolesFetch.resolve(twoConsoles({ 1: { running: true } }));
    await settle(24);
    await h.sync(() => {});
    expect(button(card(h.target, 1), 'Apagar consola TV comedor').disabled).toBe(false);
    expect(text(card(h.target, 1))).toContain('Encendida');
  });

  it('ties an in-flight action to the console instance, not only its index', async () => {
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
        seq: 400,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
          consoles: [{ index: 2, name: 'Sala', port: 29089, running: false, session: { state: 'idle' } }],
        },
      }),
    );
    await settle();
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 401,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
          consoles: twoConsoles().consoles,
        },
      }),
    );
    await settle();

    pending.resolve({ console: 1, running: true, warnings: ['stale warning'] });
    await settle(24);
    await h.sync(() => {});
    const one = card(h.target, 1);
    expect(text(one)).not.toContain('Encendiendo…');
    expect(text(one)).not.toContain('stale warning');
    expect(text(one)).toContain('Apagada');
    expect(one.querySelector('[aria-label="Encender consola TV comedor"]').disabled).toBe(false);
    expect(one.querySelector('[role="alert"]')).toBeFalsy();
  });

  it('closes the stop confirmation while the session is already starting or stopping', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
      profiles: [{ id: 'ana', name: 'Ana', state: 'in_use', console: 1, console_name: 'TV comedor' }],
    });
    const running = {
      index: 1,
      name: 'TV comedor',
      port: 28989,
      running: true,
      session: { state: 'active', profile: 'ana', access: 'play' },
    };
    bridge.setResponse('consoles', {
      consoles: [running, { index: 2, name: 'Sala', port: 29089, running: false, session: { state: 'idle' } }],
    });
    const h = await bootReady(bridge);
    await click(h, h.target.querySelector('[aria-label="Apagar consola TV comedor"]'));
    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 410,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'ana', name: 'Ana', state: 'in_use', console: 1, console_name: 'TV comedor' }],
          consoles: [
            { ...running, session: { state: 'stopping' } },
            { index: 2, name: 'Sala', port: 29089, running: false, session: { state: 'idle' } },
          ],
        },
      }),
    );
    await settle();
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();

    await h.sync(() => {
      const btn = h.target.querySelector('[aria-label="Apagar consola TV comedor"]');
      if (btn && !btn.disabled) btn.click();
    });
    await settle();
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
  });

  it('restores focus to the power control after a confirmed stop, or to a neighbour if the console is gone', async () => {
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
    const stopPending = deferred();
    bridge.setHandler('stop_console', () => stopPending.promise);
    await click(h, h.target.querySelector('[aria-label="Apagar consola TV comedor"]'));
    await click(h, button(h.target.querySelector('[role="dialog"]'), 'Sí, apagar'));
    expect(document.activeElement).not.toBe(document.body);
    bridge.setResponse(
      'consoles',
      twoConsoles({ 1: { running: false, session: { state: 'idle' } } }),
    );
    stopPending.resolve({ console: 1, running: false });
    await settle(24);
    await h.sync(() => {});
    const power = h.target.querySelector('[data-power-index="1"]');
    expect(power).toBeTruthy();
    expect(power.getAttribute('aria-label')).toBe('Encender consola TV comedor');
    expect(document.activeElement).toBe(power);

    bridge.setResponse('profiles', {
      profiles: [{ id: 'leo', name: 'Leo', state: 'in_use', console: 2, console_name: 'Sala' }],
    });
    bridge.setResponse(
      'consoles',
      twoConsoles({
        1: { running: false },
        2: { running: true, session: { state: 'active', profile: 'leo', access: 'play' } },
      }),
    );
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 420,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'leo', name: 'Leo', state: 'in_use', console: 2, console_name: 'Sala' }],
          consoles: twoConsoles({
            1: { running: false },
            2: { running: true, session: { state: 'active', profile: 'leo', access: 'play' } },
          }).consoles,
        },
      }),
    );
    await settle(16);
    const stopTwoPending = deferred();
    bridge.setHandler('stop_console', () => stopTwoPending.promise);
    await click(h, h.target.querySelector('[aria-label="Apagar consola Sala"]'));
    await click(h, button(h.target.querySelector('[role="dialog"]'), 'Sí, apagar'));
    bridge.setResponse('consoles', twoConsoles({ 1: { running: false }, 2: { running: false } }));
    stopTwoPending.resolve({ console: 2, running: false });
    await settle(24);
    await h.sync(() => {});
    expect(document.activeElement).toBe(h.target.querySelector('[data-power-index="2"]'));

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 421,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'leo', name: 'Leo', state: 'in_use', console: 2, console_name: 'Sala' }],
          consoles: twoConsoles({
            1: { running: false },
            2: { running: true, session: { state: 'active', profile: 'leo', access: 'play' } },
          }).consoles,
        },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    const neighbourPending = deferred();
    bridge.setHandler('stop_console', () => neighbourPending.promise);
    await click(h, h.target.querySelector('[aria-label="Apagar consola Sala"]'));
    await click(h, button(h.target.querySelector('[role="dialog"]'), 'Sí, apagar'));
    bridge.setResponse('consoles', twoConsoles({ 1: { running: false } }));
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 422,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'leo', name: 'Leo', state: 'free' }],
          consoles: [{ index: 1, name: 'TV comedor', port: 28989, running: false, session: { state: 'idle' } }],
        },
      }),
    );
    await settle();
    neighbourPending.resolve({ console: 2, running: false });
    await settle(24);
    await h.sync(() => {});
    expect(document.activeElement).toBe(h.target.querySelector('[data-power-index="1"]'));
  });

  it('ignores stale pairing and unpair results after the console is removed and re-added with the same number', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', twoConsoles({ 1: { running: true }, 2: { running: false } }));
    bridge.setResponse('devices', {
      console: 1,
      devices: [{ name: 'Tablet', uuid: 'tab-1', enabled: true }],
    });
    bridge.setResponse('pairing_requests', {
      console: 1,
      requests: [{ id: REQUEST_A, name: 'deck', address: '192.168.1.50' }],
    });
    const h = await bootReady(bridge);
    await settle(16);
    await h.sync(() => {});

    const pendingUnpair = deferred();
    bridge.setHandler('unpair_device', () => pendingUnpair.promise);
    await click(h, button(card(h.target, 1), 'Desemparejar Tablet de TV comedor'));
    await click(h, button(h.target.querySelector('[role="dialog"]'), 'Sí, desemparejar'));

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 430,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
          consoles: [{ index: 2, name: 'Sala', port: 29089, running: false, session: { state: 'idle' } }],
        },
      }),
    );
    await settle();
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 431,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
          consoles: twoConsoles({ 1: { running: true }, 2: { running: false } }).consoles,
        },
      }),
    );
    await settle();
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    pendingUnpair.resolve({ console: 1, uuid: 'tab-1', removed: true });
    await settle(24);
    await h.sync(() => {});
    expect(card(h.target, 1).querySelector('[role="alert"]')).toBeFalsy();
    const unpairBtn = button(card(h.target, 1), 'Desemparejar Tablet de TV comedor');
    expect(unpairBtn && unpairBtn.disabled).toBe(false);
    expect(text(card(h.target, 1))).not.toContain('se desemparejó');
  });
});


describe('T4 advisories', () => {
  async function emptyConsole(bridge, list = []) {
    bridge.setResponse('consoles', twoConsoles({ 2: { running: true } }));
    bridge.setResponse('devices', (op) =>
      op.console === 2 ? { console: 2, devices: list } : { console: 1, devices: [] },
    );
    const h = await bootReady(bridge);
    await settle(16);
    await h.sync(() => {});
    return h;
  }

  it('clears a typed PIN when the selected request changes', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('pairing_requests', {
      console: 2,
      requests: [
        { id: REQUEST_A, name: 'deck', address: '192.168.1.50' },
        { id: REQUEST_B, name: 'phone', address: '192.168.1.51' },
      ],
    });
    const h = await emptyConsole(bridge);
    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle(16);
    await h.sync(() => {});
    await click(h, button(card(h.target, 2), 'Elegir phone'));
    let input = card(h.target, 2).querySelector('input[name="pin"]');
    expect(input).toBeTruthy();
    await h.sync(() => {
      input.value = '1234';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(input.value).toBe('1234');
    await click(h, button(card(h.target, 2), 'Elegir deck'));
    input = card(h.target, 2).querySelector('input[name="pin"]');
    expect(input).toBeTruthy();
    expect(input.value).toBe('');
  });

  it('clears the expired message when one new request replaces the expired one', async () => {
    vi.useFakeTimers();
    try {
      const bridge = makeManualBridge();
      let list = [{ id: REQUEST_A, name: 'deck', address: '' }];
      bridge.setResponse('pairing_requests', () => ({ console: 2, requests: list }));
      const h = await emptyConsole(bridge);
      await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
      await settle(16);
      await h.sync(() => {});
      expect(text(card(h.target, 2))).toContain('deck quiere emparejarse con Sala');

      list = [{ id: REQUEST_B, name: 'phone', address: '' }];
      await vi.advanceTimersByTimeAsync(1600);
      await settle(16);
      await h.sync(() => {});
      const view = text(card(h.target, 2));
      expect(view).not.toContain('La solicitud de PIN expiró');
      expect(view).toContain('phone quiere emparejarse con Sala');
      expect(card(h.target, 2).querySelector('input[name="pin"]')).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it('lists a second request that arrives after auto-selection', async () => {
    vi.useFakeTimers();
    try {
      const bridge = makeManualBridge();
      let list = [{ id: REQUEST_A, name: 'deck', address: '' }];
      bridge.setResponse('pairing_requests', () => ({ console: 2, requests: list }));
      const h = await emptyConsole(bridge);
      await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
      await settle(16);
      await h.sync(() => {});
      list = [
        { id: REQUEST_A, name: 'deck', address: '' },
        { id: REQUEST_B, name: 'phone', address: '' },
      ];
      await vi.advanceTimersByTimeAsync(1600);
      await settle(16);
      await h.sync(() => {});
      const panel = card(h.target, 2);
      expect(text(panel)).toContain('phone');
      expect(button(panel, 'Elegir phone')).toBeTruthy();
      expect(panel.querySelector('input[name="pin"]')).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it('does not claim pairing stopped when the connection drops on transport', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('pairing_requests', {
      console: 2,
      requests: [{ id: REQUEST_A, name: 'deck', address: '' }],
    });
    const h = await emptyConsole(bridge);
    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle(16);
    await h.sync(() => {});
    bridge.setFailure('pairing_pin', {
      code: 'transport',
      message: 'connection reset',
    });
    const input = card(h.target, 2).querySelector('input[name="pin"]');
    await h.sync(() => {
      input.value = '1234';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(card(h.target, 2), 'Emparejar'));
    await settle(16);
    await h.sync(() => {});
    const view = text(card(h.target, 2));
    expect(view).toContain('No se sabe si el emparejamiento terminó');
    expect(view).not.toMatch(/se detuvo/i);
  });

  it('drops old device state when a console is removed and re-added with the same name and port before refetching', async () => {
    const bridge = makeManualBridge();
    let list = [{ name: 'Old device', uuid: 'old-1', enabled: true }];
    bridge.setResponse('consoles', twoConsoles({ 1: { running: true } }));
    bridge.setResponse('devices', (op) =>
      op.console === 1
        ? { console: 1, devices: list }
        : { console: 2, devices: [] },
    );
    const h = await bootReady(bridge);
    await settle(16);
    await h.sync(() => {});
    expect(text(card(h.target, 1))).toContain('Old device');

    list = [];
    await h.sync(() => {
      bridge.emitEvent({
        type: 'state',
        seq: 500,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
          consoles: [{ index: 2, name: 'Sala', port: 29089, running: false, session: { state: 'idle' } }],
        },
      });
      bridge.emitEvent({
        type: 'state',
        seq: 501,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
          consoles: twoConsoles({ 1: { running: true } }).consoles,
        },
      });
    });
    await settle(24);
    await h.sync(() => {});
    const view = text(card(h.target, 1));
    expect(view).not.toContain('Old device');
    expect(view).toContain('no tiene ningún dispositivo emparejado');
  });

  it('says the create outcome is unknown on timeout and refetches consoles', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [] });
    const h = await bootReady(bridge);
    await click(h, button(section(h.target, 'consoles'), 'Crear mi primera consola'));
    bridge.setFailure('add_console', { code: 'timeout', message: 'request timed out' });
    const before = bridge.requests.filter((r) => r.op === 'consoles').length;
    await click(h, button(section(h.target, 'consoles'), 'Crear consola'));
    await settle(24);
    await h.sync(() => {});
    const view = text(section(h.target, 'consoles'));
    expect(view).toContain('No se sabe si la consola se creó');
    expect(view).toContain('Detalle del servicio: request timed out');
    expect(bridge.requests.filter((r) => r.op === 'consoles').length).toBeGreaterThan(before);
  });

  it('shows exit 3 firewall rule suggestions as visible text', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [] });
    const h = await bootReady(bridge);
    bridge.setHandler('add_console', () => {
      bridge.setResponse('consoles', twoConsoles({ 1: { running: false } }));
      return Promise.resolve({ console: { index: 1, name: 'TV comedor', port: 28989 }, skipped: [] });
    });
    await click(h, button(section(h.target, 'consoles'), 'Crear mi primera consola'));
    await click(h, button(section(h.target, 'consoles'), 'Crear consola'));
    await settle(24);
    await h.sync(() => {});
    bridge.setFirewallHandler(() =>
      Promise.reject({
        code: 'firewall_unknown_firewall',
        message:
          'unmanaged firewall (helper exit 3): unmanaged nftables firewall\nadd equivalent rules yourself, for example:\n  nft add rule inet filter input ip saddr 192.168.1.0/24 tcp dport { 47989 } accept',
      }),
    );
    await click(h, button(card(h.target, 1), 'Abrir el firewall'));
    await settle(16);
    await h.sync(() => {});
    const view = text(card(h.target, 1));
    expect(view).toContain('add equivalent rules yourself');
    expect(view).toContain('nft add rule inet filter input');
  });

  it('uses truthful additive pairing outcome fields on an error', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('pairing_requests', {
      console: 2,
      requests: [{ id: REQUEST_A, name: 'deck', address: '' }],
    });
    let list = [];
    const h = await emptyConsole(bridge, []);
    bridge.setResponse('devices', (op) =>
      op.console === 2 ? { console: 2, devices: list } : { console: 1, devices: [] },
    );
    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle(16);
    await h.sync(() => {});
    list = [
      { name: 'deck', uuid: 'u-deck', enabled: true },
      { name: 'old', uuid: 'u-old', enabled: true },
    ];
    bridge.setHandler('pairing_pin', () => {
      throw {
        code: 'pairing_duplicate_cleanup_failed',
        message: 'could not confirm cleanup',
        confirmed: true,
        paired: { name: 'deck', uuid: 'u-deck', enabled: true },
        replaced: [],
        remaining: [],
        unverified: [{ name: 'old', uuid: 'u-old', enabled: true }],
      };
    });
    const input = card(h.target, 2).querySelector('input[name="pin"]');
    await h.sync(() => {
      input.value = '1234';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(card(h.target, 2), 'Emparejar'));
    await settle(24);
    await h.sync(() => {});
    const view = text(card(h.target, 2));
    expect(view).not.toContain('no tiene ningún dispositivo emparejado');
    expect(view).toContain('deck quedó emparejado');
    expect(view).toContain('No se pudo confirmar si se quitaron: old');
    expect(button(card(h.target, 2), 'Desemparejar deck de Sala')).toBeTruthy();
  });
  it('keeps the submitting state when a poll no longer lists the request', async () => {
    vi.useFakeTimers();
    try {
      const bridge = makeManualBridge();
      bridge.setResponse('consoles', twoConsoles({ 2: { running: true } }));
      bridge.setResponse('devices', {
        console: 2,
        devices: [],
      });
      let polls = 0;
      bridge.setHandler('pairing_requests', () => {
        polls += 1;
        return {
          console: 2,
          requests:
            polls === 1
              ? [{ id: REQUEST_A, name: 'deck', address: '192.168.1.50' }]
              : [],
        };
      });
      const h = await bootReady(bridge);
      await settle(16);
      await h.sync(() => {});
      await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
      await settle(16);
      await h.sync(() => {});
      const input = card(h.target, 2).querySelector('input[name="pin"]');
      await h.sync(() => {
        input.value = '1234';
        input.dispatchEvent(new Event('input', { bubbles: true }));
      });
      const pending = deferred();
      bridge.setHandler('pairing_pin', () => pending.promise);
      await click(h, button(card(h.target, 2), 'Emparejar'));
      expect(text(card(h.target, 2))).toContain('Emparejando…');
      await vi.advanceTimersByTimeAsync(1600);
      await settle(16);
      await h.sync(() => {});
      const panel = card(h.target, 2);
      expect(text(panel)).toContain('Emparejando…');
      expect(button(panel, 'Emparejando…')?.disabled).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it('shows a pairing_duplicate_cleanup_failed error on the card when the device list closes the panel', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', twoConsoles({ 2: { running: true } }));
    let list = [];
    bridge.setResponse('devices', (op) =>
      op.console === 2 ? { console: 2, devices: list } : { console: 1, devices: [] },
    );
    bridge.setResponse('pairing_requests', {
      console: 2,
      requests: [{ id: REQUEST_A, name: 'deck', address: '192.168.1.50' }],
    });
    const h = await bootReady(bridge);
    await settle(16);
    await h.sync(() => {});
    await click(h, button(card(h.target, 2), 'Emparejar dispositivo en Sala'));
    await settle(16);
    await h.sync(() => {});
    list = [{ name: 'deck', uuid: 'u-deck', enabled: true }];
    bridge.setFailure('pairing_pin', {
      code: 'pairing_duplicate_cleanup_failed',
      message: 'could not confirm cleanup',
    });
    const input = card(h.target, 2).querySelector('input[name="pin"]');
    await h.sync(() => {
      input.value = '1234';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(card(h.target, 2), 'Emparejar'));
    await settle(24);
    await h.sync(() => {});
    const view = text(card(h.target, 2));
    expect(view).toContain('No se pudo limpiar un emparejamiento anterior');
    expect(view).toContain('pairing_duplicate_cleanup_failed');
    expect(view).toContain('deck');
  });

  it('does not claim the PIN was not sent on certificate mismatch unless the outcome proves it', () => {
    expect(pairingErrorMessage({ code: 'sunshine_certificate_mismatch' }).body).not.toMatch(
      /no se envió el PIN/i,
    );
    const withPaired = pairingErrorMessage(
      { code: 'sunshine_certificate_mismatch' },
      {
        hasOutcome: true,
        confirmed: true,
        paired: { name: 'deck', uuid: 'u-deck', enabled: true },
        replaced: [],
        remaining: [],
        unverified: [],
      },
    );
    expect(withPaired.title).toContain('deck quedó emparejado');
    expect(withPaired.body).toContain('Revisa la lista de dispositivos');
  });

  it('only labels real helper output as firewall helper detail and explains a missing auth agent', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('consoles', { consoles: [] });
    const h = await bootReady(bridge);
    bridge.setHandler('add_console', () => {
      bridge.setResponse('consoles', twoConsoles({ 1: { running: false } }));
      return Promise.resolve({ console: { index: 1, name: 'TV comedor', port: 28989 }, skipped: [] });
    });
    await click(h, button(section(h.target, 'consoles'), 'Crear mi primera consola'));
    await click(h, button(section(h.target, 'consoles'), 'Crear consola'));
    await settle(24);
    await h.sync(() => {});

    bridge.setFirewallHandler(() =>
      Promise.reject({
        code: 'firewall_no_agent',
        message: 'no authentication agent found (pkexec exit 127)',
      }),
    );
    await click(h, button(card(h.target, 1), 'Abrir el firewall'));
    await settle(16);
    await h.sync(() => {});
    let view = text(card(h.target, 1));
    expect(view).toContain('No hay un agente de autenticación');
    expect(view).toContain('ocd console firewall 1 open');
    expect(view).not.toContain('Detalle del ayudante del firewall');
    expect(view).not.toContain('no authentication agent found');

    bridge.setFirewallHandler(() =>
      Promise.reject({
        code: 'firewall_not_authorized',
        message: 'authorization was not granted (pkexec exit 127)',
      }),
    );
    await click(h, button(card(h.target, 1), 'Reintentar abrir el firewall'));
    await settle(16);
    await h.sync(() => {});
    view = text(card(h.target, 1));
    expect(view).toContain('No se concedió la autorización');
    expect(view).not.toContain('No hay un agente de autenticación');
    expect(view).toContain('ocd console firewall 1 open');

    bridge.setFirewallHandler(() =>
      Promise.reject({
        code: 'firewall_failed',
        message:
          'helper failed (helper exit 1): conflict with user rule 28989/tcp',
      }),
    );
    await click(h, button(card(h.target, 1), 'Reintentar abrir el firewall'));
    await settle(16);
    await h.sync(() => {});
    view = text(card(h.target, 1));
    expect(view).toContain('Detalle del ayudante del firewall');
    expect(view).toContain('conflict with user rule 28989/tcp');
    expect(view).not.toContain('helper failed');
  });

});
