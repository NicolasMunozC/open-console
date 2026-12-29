import { describe, it, expect, afterEach, vi } from 'vitest';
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
  await h.sync(() => {});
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
  return [...root.querySelectorAll('nav button')].find(
    (el) => (el.textContent || '').replace(/\s+/g, ' ').trim() === label,
  );
}

function profilesSection(root) {
  return root.querySelector('[data-section="profiles"]');
}

function consolesSection(root) {
  return root.querySelector('[data-section="consoles"]');
}

function profileCard(root, id) {
  return profilesSection(root).querySelector(`[data-profile-id="${id}"]`);
}

function saveRow(root, gameName) {
  return [...profilesSection(root).querySelectorAll('.save-row')].find((row) =>
    (row.querySelector('.save-name')?.textContent || '').trim().includes(gameName),
  );
}

function field(root, label) {
  const labels = [...profilesSection(root).querySelectorAll('label')];
  const match = labels.find((el) => (el.textContent || '').trim() === label);
  expect(match, `label ${label}`).toBeTruthy();
  const control = root.querySelector(`#${match.getAttribute('for')}`);
  expect(control, `control for ${label}`).toBeTruthy();
  return { label: match, control, wrapper: control.closest('.field') };
}

function fieldError(root, label) {
  const { wrapper } = field(root, label);
  return wrapper.querySelector('[role="alert"]');
}

const PROFILES = {
  profiles: [
    { id: 'alex', name: 'Alex', state: 'free' },
    {
      id: 'bea',
      name: 'Bea',
      state: 'in_use',
      console: 1,
      console_name: 'TV comedor',
      message: 'en uso en TV comedor',
    },
  ],
};

const SAVES = {
  games: [
    {
      name: 'LEGO Worlds',
      source: 'steam',
      id: '332310',
      size: 1234567890,
      in_profile: true,
      pc_has_data: true,
    },
    {
      name: 'Hollow Knight',
      source: 'steam',
      id: '367520',
      size: 0,
      in_profile: false,
      pc_has_data: true,
    },
    {
      name: 'Sin Datos',
      source: 'steam',
      id: '400',
      size: 0,
      in_profile: false,
      pc_has_data: false,
    },
    {
      name: 'Juego Local',
      source: 'local',
      id: 'local-game',
      size: 0,
      in_profile: false,
      pc_has_data: false,
    },
  ],
};

function setSaves(bridge, games, profile = 'alex') {
  bridge.setHandler('profile_saves', (op) =>
    Promise.resolve({ profile: op.profile, games: op.profile === profile ? games : [] }),
  );
}

async function openProfiles(h) {
  await click(h, navButton(h.target, 'Perfiles'));
  await settle(16);
  await h.sync(() => {});
  await settle(16);
}

describe('profiles view navigation', () => {
  it('has two accessible sections and keeps a running import alive while switching', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    setSaves(bridge, SAVES.games);
    const pendingImport = deferred();
    bridge.setHandler('import_saves', () => pendingImport.promise);
    bridge.setHandler('start_console', (op) =>
      Promise.resolve({ console: op.console, running: true, warnings: [] }),
    );

    const h = await bootReady(bridge);
    const navButtons = [...h.target.querySelectorAll('nav button')];
    expect(navButtons.map((el) => text(el))).toEqual(['Consolas', 'Perfiles']);
    expect(navButtons.every((el) => el.tagName === 'BUTTON' && !el.disabled)).toBe(true);
    expect(navButton(h.target, 'Consolas').getAttribute('aria-current')).toBe('page');
    expect(profilesSection(h.target).hasAttribute('hidden')).toBe(true);

    await openProfiles(h);
    expect(navButton(h.target, 'Perfiles').getAttribute('aria-current')).toBe('page');
    expect(profilesSection(h.target).hasAttribute('hidden')).toBe(false);
    expect(consolesSection(h.target).hasAttribute('hidden')).toBe(true);
    expect(text(profilesSection(h.target))).toContain('Partidas y cuentas de cada persona');

    const row = saveRow(h.target, 'Hollow Knight');
    const importButton = button(row, 'Importar del PC');
    expect(importButton).toBeTruthy();
    importButton.focus();
    expect(document.activeElement).toBe(importButton);
    await click(h, importButton);
    await settle(16);

    const importRequests = bridge.requests.filter((r) => r.op === 'import_saves');
    expect(importRequests).toHaveLength(1);
    expect(importRequests[0]).toMatchObject({
      profile: 'alex',
      source: 'steam',
      id: '367520',
      replace: false,
    });
    const sectionText = text(profilesSection(h.target));
    expect(sectionText).toContain('Importando partidas de Hollow Knight…');
    expect(sectionText).toContain('Puede tardar varios minutos');
    expect(sectionText).toContain('Tiempo transcurrido: 0 s');
    expect(sectionText).toContain('perfil de Alex');
    expect(profilesSection(h.target).querySelector('[role="progressbar"]')).toBeFalsy();
    expect(sectionText).not.toContain('%');

    await click(h, navButton(h.target, 'Consolas'));
    expect(consolesSection(h.target).hasAttribute('hidden')).toBe(false);
    expect(profilesSection(h.target).hasAttribute('hidden')).toBe(true);
    const start = h.target.querySelector('[aria-label="Encender consola TV comedor"]');
    expect(start).toBeTruthy();
    await click(h, start);
    await settle(16);
    expect(bridge.requests.filter((r) => r.op === 'start_console')).toHaveLength(1);

    await openProfiles(h);
    expect(text(profilesSection(h.target))).toContain('Importando partidas de Hollow Knight…');
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(1);

    const savesBefore = bridge.requests.filter(
      (r) => r.op === 'profile_saves' && r.profile === 'alex',
    ).length;
    setSaves(
      bridge,
      SAVES.games.map((game) =>
        game.id === '367520' ? { ...game, in_profile: true, size: 2048 } : game,
      ),
    );
    pendingImport.resolve({
      profile: 'alex',
      imported: {
        source: 'steam',
        id: '367520',
        bytes: 2048,
        files: 12,
        symlinks: 2,
        skipped: [{ path: 'pfx/pipe.fifo', kind: 'fifo' }],
        replaced: false,
        backup: null,
      },
    });
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    await settle(16);

    const doneText = text(profilesSection(h.target));
    expect(doneText).toContain('Partidas de Hollow Knight importadas al perfil de Alex');
    expect(doneText).toContain('12 archivos');
    expect(doneText).toContain('2 enlaces');
    expect(doneText).toContain('pfx/pipe.fifo');
    expect(doneText).toContain('fifo');
    expect(doneText).not.toContain('copia anterior');
    expect(
      bridge.requests.filter((r) => r.op === 'profile_saves' && r.profile === 'alex').length,
    ).toBeGreaterThan(savesBefore);
    expect(button(saveRow(h.target, 'Hollow Knight'), 'Importar del PC (reemplaza)')).toBeTruthy();
  });

  it('shows elapsed time while importing, without percentages', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval', 'Date'] });
    vi.setSystemTime(new Date('2026-01-01T10:00:00Z'));
    try {
      const bridge = makeManualBridge();
      bridge.setResponse('profiles', PROFILES);
      setSaves(bridge, SAVES.games);
      const pending = deferred();
      bridge.setHandler('import_saves', () => pending.promise);
      const h = await bootReady(bridge);
      await openProfiles(h);
      const row = saveRow(h.target, 'Hollow Knight');
      await click(h, button(row, 'Importar del PC'));
      expect(text(profilesSection(h.target))).toContain('Tiempo transcurrido: 0 s');
      vi.advanceTimersByTime(65_000);
      await h.sync(() => {});
      const current = text(profilesSection(h.target));
      expect(current).toContain('Tiempo transcurrido: 1 min 5 s');
      expect(current).not.toContain('%');
      pending.resolve({
        profile: 'alex',
        imported: {
          source: 'steam',
          id: '367520',
          bytes: 1,
          files: 1,
          symlinks: 0,
          skipped: [],
          replaced: false,
          backup: null,
        },
      });
      await settle(16);
      await h.sync(() => {});
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('profiles list and creation', () => {
  it('lists profiles with their use on a console and shows the empty state', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    setSaves(bridge, SAVES.games);
    const h = await bootReady(bridge);
    await openProfiles(h);

    const alex = profileCard(h.target, 'alex');
    const bea = profileCard(h.target, 'bea');
    expect(text(alex)).toContain('Alex');
    expect(text(alex)).toContain('Libre');
    expect(text(bea)).toContain('Bea');
    expect(text(bea)).toContain('En uso en TV comedor');
    expect(alex.querySelector('button').getAttribute('aria-expanded')).toBe('true');

    const listText = text(profilesSection(h.target));
    expect(listText).toContain('LEGO Worlds');
    expect(listText).toContain('En el perfil:');
    expect(listText).toContain('En el PC: hay partidas');
    expect(listText).toContain('Sin partidas en el perfil');
    expect(listText).toContain('En el PC: no hay partidas');
    expect(listText).not.toContain('332310');
    expect(listText).not.toContain('367520');

    bridge.setResponse('profiles', { profiles: [] });
    const emptyBridge = makeManualBridge();
    emptyBridge.setResponse('profiles', { profiles: [] });
    const empty = await bootReady(emptyBridge);
    await openProfiles(empty);
    const emptyText = text(profilesSection(empty.target));
    expect(emptyText).toContain('Todavía no hay perfiles');
    expect(button(profilesSection(empty.target), '+ Nuevo perfil')).toBeTruthy();
    expect(emptyBridge.requests.filter((r) => r.op === 'profile_saves')).toHaveLength(0);
  });

  it('shows the no-saves state and the legacy_layer error for a profile', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, []);
    const h = await bootReady(bridge);
    await openProfiles(h);
    expect(text(profilesSection(h.target))).toContain('No hay partidas');
    cleanup.length = 0;

    const legacyBridge = makeManualBridge();
    legacyBridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    legacyBridge.setFailure('profile_saves', {
      code: 'legacy_profile_layer',
      message: 'profile layer uses the old layout',
      status: 409,
    });
    const legacy = await bootReady(legacyBridge);
    await openProfiles(legacy);
    const legacyText = text(profilesSection(legacy.target));
    expect(legacyText).toContain('versión anterior');
    expect(legacyText).toContain('Código: legacy_profile_layer');
    expect(profilesSection(legacy.target).querySelector('[role="alert"]')).toBeTruthy();
  });

  it('creates a profile, derives its id and refreshes the list', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, SAVES.games);
    bridge.setHandler('add_profile', (op) => {
      bridge.setResponse('profiles', {
        profiles: [
          ...PROFILES.profiles,
          { id: op.id, name: op.name, state: 'free' },
        ],
      });
      return Promise.resolve({ profile: { id: op.id, name: op.name } });
    });
    const h = await bootReady(bridge);
    await openProfiles(h);

    await click(h, button(profilesSection(h.target), '+ Nuevo perfil'));
    const name = field(h.target, 'Nombre del perfil').control;
    const id = field(h.target, 'Identificador').control;
    const home = field(h.target, 'Carpeta del perfil').control;
    await h.sync(() => {
      name.value = 'Amigos';
      name.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(id.value).toBe('amigos');
    await h.sync(() => {
      id.value = 'amigos';
      home.value = '/home/ana/Perfiles/amigos';
      home.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(profilesSection(h.target), 'Crear perfil'));
    await settle(16);
    await settle(16);
    await h.sync(() => {});

    const add = bridge.requests.filter((r) => r.op === 'add_profile');
    expect(add).toHaveLength(1);
    expect(add[0]).toMatchObject({
      id: 'amigos',
      name: 'Amigos',
      home: '/home/ana/Perfiles/amigos',
    });
    expect(profilesSection(h.target).querySelector('form')).toBeFalsy();
    expect(profileCard(h.target, 'amigos')).toBeTruthy();
    expect(text(profileCard(h.target, 'amigos'))).toContain('Amigos');
    expect(bridge.requests.some((r) => r.op === 'profiles')).toBe(true);
  });

  it('prevents double submit and disables the form while creating', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, []);
    const pending = deferred();
    bridge.setHandler('add_profile', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);

    await click(h, button(profilesSection(h.target), '+ Nuevo perfil'));
    const name = field(h.target, 'Nombre del perfil').control;
    const id = field(h.target, 'Identificador').control;
    const home = field(h.target, 'Carpeta del perfil').control;
    await h.sync(() => {
      name.value = 'Amigos';
      name.dispatchEvent(new Event('input', { bubbles: true }));
      id.value = 'amigos';
      home.value = '/home/ana/Perfiles/amigos';
      home.dispatchEvent(new Event('input', { bubbles: true }));
    });
    const submit = button(profilesSection(h.target), 'Crear perfil');
    await h.sync(() => {
      submit.click();
      submit.click();
    });
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'add_profile')).toHaveLength(1);
    expect(submit.disabled).toBe(true);
    expect(submit.getAttribute('aria-busy')).toBe('true');

    bridge.setResponse('profiles', {
      profiles: [...PROFILES.profiles, { id: 'amigos', name: 'Amigos', state: 'free' }],
    });
    pending.resolve({ profile: { id: 'amigos', name: 'Amigos' } });
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    expect(profileCard(h.target, 'amigos')).toBeTruthy();
  });

  it('shows daemon validation errors next to the right field for invalid and duplicate profiles', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, []);
    let rejection = {
      code: 'invalid_config',
      message: "profile home does not exist: '/no/existe'",
      status: 400,
    };
    bridge.setHandler('add_profile', () => Promise.reject(rejection));
    const h = await bootReady(bridge);
    await openProfiles(h);

    await click(h, button(profilesSection(h.target), '+ Nuevo perfil'));
    const name = field(h.target, 'Nombre del perfil').control;
    const id = field(h.target, 'Identificador').control;
    const home = field(h.target, 'Carpeta del perfil').control;
    await h.sync(() => {
      name.value = 'Amigos';
      name.dispatchEvent(new Event('input', { bubbles: true }));
      home.value = '/no/existe';
      home.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(profilesSection(h.target), 'Crear perfil'));
    await settle(16);
    expect(fieldError(h.target, 'Carpeta del perfil')).toBeTruthy();
    expect(text(fieldError(h.target, 'Carpeta del perfil'))).toContain('no existe');
    expect(text(fieldError(h.target, 'Carpeta del perfil'))).toContain('invalid_config');
    expect(home.getAttribute('aria-invalid')).toBe('true');
    expect(id.getAttribute('aria-invalid')).toBeNull();
    expect(profilesSection(h.target).querySelector('form')).toBeTruthy();

    rejection = {
      code: 'invalid_config',
      message: "profile 'amigos' already exists",
      status: 400,
    };
    await h.sync(() => {
      home.value = '/home/ana/Perfiles/amigos';
      home.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(profilesSection(h.target), 'Crear perfil'));
    await settle(16);
    expect(fieldError(h.target, 'Identificador')).toBeTruthy();
    expect(text(fieldError(h.target, 'Identificador'))).toContain('Ya hay un perfil');
    expect(id.getAttribute('aria-invalid')).toBe('true');
    expect(home.getAttribute('aria-invalid')).toBeNull();
  });

  it('shows a busy error for config_in_use and keeps the form open', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, []);
    bridge.setFailure('add_profile', {
      code: 'config_in_use',
      message: 'configuration is busy',
      status: 409,
    });
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(profilesSection(h.target), '+ Nuevo perfil'));
    const name = field(h.target, 'Nombre del perfil').control;
    const home = field(h.target, 'Carpeta del perfil').control;
    await h.sync(() => {
      name.value = 'Amigos';
      name.dispatchEvent(new Event('input', { bubbles: true }));
      home.value = '/home/ana/Perfiles/amigos';
      home.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(profilesSection(h.target), 'Crear perfil'));
    await settle(16);
    const form = profilesSection(h.target).querySelector('form');
    expect(form).toBeTruthy();
    expect(text(form)).toContain('ocupado');
    expect(text(form)).toContain('config_in_use');
  });
});

describe('saves import', () => {
  it('asks confirmation before replacing, cancels with button or Escape, and shows the backup', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, SAVES.games);
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);

    const row = () => saveRow(h.target, 'LEGO Worlds');
    const firstTrigger = button(row(), 'Importar del PC (reemplaza)');
    await click(h, firstTrigger);
    let dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('Ya hay partidas de LEGO Worlds en el perfil de Alex');
    expect(text(dialog)).toContain('reemplazarán');
    expect(text(dialog)).toContain('copia de seguridad');
    expect(text(dialog)).toContain('no se borra');
    expect(text(dialog)).toContain('El PC no se toca');
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(0);

    await click(h, button(dialog, 'Cancelar'));
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(0);
    expect(document.activeElement).toBe(firstTrigger);

    await click(h, button(row(), 'Importar del PC (reemplaza)'));
    dialog = h.target.querySelector('[role="dialog"]');
    await h.sync(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(0);

    await click(h, button(row(), 'Importar del PC (reemplaza)'));
    dialog = h.target.querySelector('[role="dialog"]');
    const accept = button(dialog, 'Sí, reemplazar partidas');
    await h.sync(() => {
      accept.click();
      accept.click();
    });
    await settle();
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    const requests = bridge.requests.filter((r) => r.op === 'import_saves');
    expect(requests).toHaveLength(1);
    expect(requests[0]).toMatchObject({
      profile: 'alex',
      source: 'steam',
      id: '332310',
      replace: true,
    });

    pending.resolve({
      profile: 'alex',
      imported: {
        source: 'steam',
        id: '332310',
        bytes: 4096,
        files: 30,
        symlinks: 1,
        skipped: [],
        replaced: true,
        backup: '332310.old-1798000000-123',
      },
    });
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    const done = text(profilesSection(h.target));
    expect(done).toContain('332310.old-1798000000-123');
    expect(done).toContain('copia anterior no se borró');
  });

  it('never sends replace on retry without a new explicit confirmation', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, SAVES.games);
    let calls = 0;
    bridge.setHandler('import_saves', (op) => {
      calls += 1;
      if (calls === 1) {
        return Promise.reject({
          code: 'game_running_on_pc',
          message: 'the game is using the PC prefix',
          status: 409,
        });
      }
      return Promise.resolve({
        profile: op.profile,
        imported: {
          source: op.source,
          id: op.id,
          bytes: 10,
          files: 1,
          symlinks: 0,
          skipped: [],
          replaced: true,
          backup: '332310.old-1798000001-456',
        },
      });
    });
    const h = await bootReady(bridge);
    await openProfiles(h);

    await click(h, button(saveRow(h.target, 'LEGO Worlds'), 'Importar del PC (reemplaza)'));
    await click(h, button(h.target.querySelector('[role="dialog"]'), 'Sí, reemplazar partidas'));
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    expect(text(profilesSection(h.target))).toContain('El juego está abierto en el PC');
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(1);
    expect(bridge.requests.find((r) => r.op === 'import_saves').replace).toBe(true);

    await click(h, button(profilesSection(h.target), 'Volver a intentar'));
    const dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(1);
    await click(h, button(dialog, 'Cancelar'));
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(1);

    await click(h, button(profilesSection(h.target), 'Volver a intentar'));
    await click(
      h,
      button(h.target.querySelector('[role="dialog"]'), 'Sí, reemplazar partidas'),
    );
    await settle(16);
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(2);
    expect(bridge.requests.filter((r) => r.op === 'import_saves')[1].replace).toBe(true);
  });

  it.each([
    [
      'saves_already_present',
      409,
      /Ya hay partidas de este juego en el perfil/,
      /Actualiza la lista y confirma el reemplazo/,
    ],
    [
      'game_running_on_pc',
      409,
      /El juego está abierto en el PC/,
      /Cierra el juego en el PC/,
    ],
    [
      'legacy_profile_layer',
      409,
      /versión anterior/,
      /Crea un perfil nuevo/,
    ],
    [
      'insufficient_space',
      507,
      /No hay espacio suficiente en el PC/,
      /Libera espacio/,
    ],
    [
      'profile_in_use',
      409,
      /El perfil está en uso/,
      /espera a que termine/,
    ],
    [
      'profile_may_be_in_use',
      409,
      /El perfil está en uso/,
      /espera a que termine/,
    ],
  ])('explains %s with what to do and the code', async (code, status, title, body) => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, SAVES.games);
    bridge.setFailure('import_saves', {
      code,
      message: `daemon detail ${code}`,
      status,
    });
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(saveRow(h.target, 'Hollow Knight'), 'Importar del PC'));
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    const alert = [...profilesSection(h.target).querySelectorAll('[role="alert"]')].find((el) =>
      text(el).includes(`Código: ${code}`),
    );
    expect(alert).toBeTruthy();
    expect(text(alert)).toMatch(title);
    expect(text(alert)).toMatch(body);
    expect(text(profilesSection(h.target))).not.toContain('importadas al perfil');
  });

  it('falls back to the daemon message and code for unknown import errors', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, SAVES.games);
    bridge.setFailure('import_saves', {
      code: 'weird_error',
      message: 'el servicio dijo algo raro',
      status: 500,
    });
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(saveRow(h.target, 'Hollow Knight'), 'Importar del PC'));
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    const alert = [...profilesSection(h.target).querySelectorAll('[role="alert"]')].find((el) =>
      text(el).includes('Código: weird_error'),
    );
    expect(alert).toBeTruthy();
    expect(text(alert)).toContain('el servicio dijo algo raro');
  });

  it('imports a local game from an explicit PC folder and shows from and to', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, SAVES.games);
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);

    const row = saveRow(h.target, 'Juego Local');
    const input = row.querySelector('input');
    expect(input).toBeTruthy();
    await h.sync(() => {
      input.value = '/pc/prefix/local-game';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(row, 'Importar desde carpeta'));
    await settle(16);
    const request = bridge.requests.find((r) => r.op === 'import_saves');
    expect(request).toMatchObject({
      profile: 'alex',
      source: 'local',
      id: 'local-game',
      replace: false,
      from: '/pc/prefix/local-game',
    });
    const busy = text(profilesSection(h.target));
    expect(busy).toContain('/pc/prefix/local-game');
    expect(busy).toContain('perfil de Alex');
    pending.resolve({
      profile: 'alex',
      imported: {
        source: 'local',
        id: 'local-game',
        bytes: 10,
        files: 1,
        symlinks: 0,
        skipped: [],
        replaced: false,
        backup: null,
      },
    });
    await settle(16);
    await h.sync(() => {});
  });

  it('keeps imports per profile, blocks duplicates and lets another profile import', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    const savesByProfile = {
      alex: SAVES.games,
      bea: [
        {
          name: 'Hollow Knight',
          source: 'steam',
          id: '367520',
          size: 0,
          in_profile: false,
          pc_has_data: true,
        },
      ],
    };
    bridge.setHandler('profile_saves', (op) =>
      Promise.resolve({ profile: op.profile, games: savesByProfile[op.profile] || [] }),
    );
    const pendingAlex = deferred();
    const pendingBea = deferred();
    bridge.setHandler('import_saves', (op) =>
      op.profile === 'alex' ? pendingAlex.promise : pendingBea.promise,
    );
    const h = await bootReady(bridge);
    await openProfiles(h);

    const alexRow = () => saveRow(h.target, 'Hollow Knight');
    const alexButton = button(alexRow(), 'Importar del PC');
    await h.sync(() => {
      alexButton.click();
      alexButton.click();
    });
    await settle();
    const imports = bridge.requests.filter((r) => r.op === 'import_saves');
    expect(imports).toHaveLength(1);
    expect(imports[0].profile).toBe('alex');
    expect(alexButton.disabled).toBe(true);
    expect(button(saveRow(h.target, 'LEGO Worlds'), 'Importar del PC (reemplaza)').disabled).toBe(
      true,
    );

    await click(h, profileCard(h.target, 'bea').querySelector('button'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const beaButton = button(saveRow(h.target, 'Hollow Knight'), 'Importar del PC');
    expect(beaButton).toBeTruthy();
    expect(beaButton.disabled).toBe(false);
    await click(h, beaButton);
    await settle(16);
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(2);
    expect(bridge.requests.filter((r) => r.op === 'import_saves')[1].profile).toBe('bea');

    pendingBea.resolve({
      profile: 'bea',
      imported: {
        source: 'steam',
        id: '367520',
        bytes: 5,
        files: 1,
        symlinks: 0,
        skipped: [],
        replaced: false,
        backup: null,
      },
    });
    await settle(16);
    await h.sync(() => {});
    expect(text(profilesSection(h.target))).toContain(
      'Partidas de Hollow Knight importadas al perfil de Bea',
    );
    expect(text(profileCard(h.target, 'alex'))).toContain('Importando partidas…');
    await click(h, profileCard(h.target, 'alex').querySelector('button'));
    await settle(16);
    await h.sync(() => {});
    expect(text(profilesSection(h.target))).toContain(
      'Importando partidas de Hollow Knight…',
    );
    pendingAlex.resolve({
      profile: 'alex',
      imported: {
        source: 'steam',
        id: '367520',
        bytes: 6,
        files: 1,
        symlinks: 0,
        skipped: [],
        replaced: false,
        backup: null,
      },
    });
    await settle(16);
    await h.sync(() => {});
  });

  it('shows an unknown result and refetches saves when the connection drops during import', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, SAVES.games);
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(saveRow(h.target, 'Hollow Knight'), 'Importar del PC'));
    await settle(16);

    await h.sync(() => bridge.emitConnection('stopped'));
    pending.reject({
      code: 'transport',
      message: 'cannot read from daemon: connection reset by peer',
    });
    await settle(16);
    await h.sync(() => {});

    setSaves(
      bridge,
      SAVES.games.map((game) =>
        game.id === '367520' ? { ...game, in_profile: true, size: 2048 } : game,
      ),
    );
    const beforeReady = bridge.requests.filter(
      (r) => r.op === 'profile_saves' && r.profile === 'alex',
    ).length;
    await h.sync(() => bridge.emitConnection('ready'));
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    await settle(16);

    const section = profilesSection(h.target);
    const sectionText = text(section);
    expect(sectionText).toContain('No se sabe si terminó la importación de Hollow Knight');
    expect(sectionText).toMatch(/no se sabe si/i);
    expect(sectionText).toContain('lista de partidas');
    expect(sectionText).not.toContain('Partidas de Hollow Knight importadas');
    expect(sectionText).not.toContain('No se pudieron importar las partidas');
    expect(
      bridge.requests.filter((r) => r.op === 'profile_saves' && r.profile === 'alex').length,
    ).toBeGreaterThan(beforeReady);
    const row = saveRow(h.target, 'Hollow Knight');
    expect(text(row)).toContain('En el perfil:');
    expect(button(row, 'Importar del PC (reemplaza)')).toBeTruthy();
  });

  it('drops feedback and clears the selection when a profile disappears', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, SAVES.games);
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(saveRow(h.target, 'Hollow Knight'), 'Importar del PC'));
    await settle(16);
    expect(text(profilesSection(h.target))).toContain('Importando partidas de Hollow Knight…');

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 2,
        snapshot: { ready: true, rebuild_error: null, profiles: [] },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    expect(text(profilesSection(h.target))).toContain('Todavía no hay perfiles');

    pending.reject({ code: 'profile_not_found', message: 'profile alex not found', status: 404 });
    await settle(16);
    await h.sync(() => {});
    expect(profilesSection(h.target).querySelector('[role="alert"]')).toBeFalsy();
    expect(text(profilesSection(h.target))).not.toContain('profile_not_found');
    expect(text(profilesSection(h.target))).not.toContain('No se pudieron importar');

    setSaves(bridge, SAVES.games);
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 3,
        snapshot: { ready: true, rebuild_error: null, profiles: [PROFILES.profiles[0]] },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const card = profileCard(h.target, 'alex');
    expect(card).toBeTruthy();
    expect(text(card)).not.toContain('Importando partidas');
    expect(text(card)).not.toContain('No se pudieron importar');
    expect(button(saveRow(h.target, 'Hollow Knight'), 'Importar del PC').disabled).toBe(false);
  });
});
