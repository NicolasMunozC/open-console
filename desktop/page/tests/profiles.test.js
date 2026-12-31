import { describe, it, expect, afterEach, vi } from 'vitest';
import { makeManualBridge, mountApp, ops, settle, text } from './helpers.js';
import { importErrorMessage, savesListErrorMessage } from '../src/lib/profiles.js';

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

async function chooseExistingHome(h, root) {
  const label = [...root.querySelectorAll('label')].find(
    (el) => (el.textContent || '').trim() === 'Usar una carpeta que ya existe',
  );
  expect(label, 'existing folder radio').toBeTruthy();
  const input = label.querySelector('input[type="radio"]');
  expect(input, 'existing folder radio input').toBeTruthy();
  await h.sync(() => {
    input.checked = true;
    input.dispatchEvent(new Event('change', { bubbles: true }));
  });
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
    expect(navButtons.map((el) => text(el))).toEqual(['Consolas', 'Perfiles', 'Juegos', 'Doctor']);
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
    const panel = h.target.querySelector('.create-panel');
    await chooseExistingHome(h, panel);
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
    await chooseExistingHome(h, h.target.querySelector('.create-panel'));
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
    await chooseExistingHome(h, h.target.querySelector('.create-panel'));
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
    await chooseExistingHome(h, h.target.querySelector('.create-panel'));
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
    expect(text(profilesSection(h.target))).toContain('El prefijo del juego está en uso en el PC');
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
      /El prefijo del juego está en uso en el PC/,
      /Ciérralo o espera/,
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
      /No se sabe si el perfil está en uso/,
      /Espera a que la consola/,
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
    bridge.setResponse('profiles', {
      profiles: [PROFILES.profiles[0], { id: 'bea', name: 'Bea', state: 'free' }],
    });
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


describe('T5 blockers', () => {
  async function start() {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    setSaves(bridge, SAVES.games);
    const h = await bootReady(bridge);
    await openProfiles(h);
    return { bridge, h };
  }
  const type = (h, el, v) => h.sync(() => { el.value = v; el.dispatchEvent(new Event('input', { bubbles: true })); });
  for (const state of ['stopped', 'rebuilding', 'connecting']) {
    it(`closes the replace dialog on ${state}`, async () => {
      const { bridge, h } = await start();
      await click(h, button(saveRow(h.target, 'LEGO Worlds'), 'Importar del PC (reemplaza)'));
      await h.sync(() => bridge.emitConnection(state));
      await settle(16);
      expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
      await h.sync(() => bridge.emitConnection('ready'));
      await settle(16);
      expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
      expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(0);
    });
  }
  it('does not blame the profile for a PC folder without pfx', async () => {
    const { bridge, h } = await start();
    bridge.setFailure('import_saves', { code: 'invalid_saves_path', status: 409,
      message: "unsafe saves path: local game prefix '/x' does not contain a Proton 'pfx' directory" });
    const row = saveRow(h.target, 'Juego Local');
    await type(h, row.querySelector('input'), '/x');
    await click(h, button(row, 'Importar desde carpeta'));
    await settle(16);
    const alert = profilesSection(h.target).querySelector('[role="alert"]');
    expect(text(alert)).toContain('pfx');
    expect(text(alert)).not.toContain('crea uno nuevo');
  });
  it('explains an invalid profile id refused by the shell', async () => {
    const { bridge, h } = await start();
    bridge.setFailure('add_profile', { code: 'invalid_operation', message: "invalid game id 'Mi Perfil'" });
    await click(h, button(profilesSection(h.target), '+ Nuevo perfil'));
    for (const [id, v] of [['profile-name', 'Mi'], ['profile-id', 'Mi Perfil']]) {
      await type(h, h.target.querySelector(`#${id}`), v);
    }
    await click(h, button(profilesSection(h.target), 'Crear perfil'));
    await settle(16);
    const panel = text(h.target.querySelector('.create-panel'));
    expect(panel).not.toContain('game id');
    expect(panel).toContain('El identificador no es válido');
  });
  it('does not offer to prepare saves while a console holds the profile', async () => {
    const { h } = await start();
    await click(h, profileCard(h.target, 'bea').querySelector('.phead'));
    expect(text(profileCard(h.target, 'bea'))).not.toContain('Puedes preparar sus partidas');
  });
  it('does not point insufficient_space at the profile folder disk', () => {
    expect(importErrorMessage({ code: 'insufficient_space' }).body).not.toContain('donde está el perfil');
  });

  it('closes the replace dialog when the daemon is no longer ready or on reconnect', async () => {
    const { bridge, h } = await start();
    await click(h, button(saveRow(h.target, 'LEGO Worlds'), 'Importar del PC (reemplaza)'));
    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 2,
        snapshot: { ready: false, rebuild_error: 'rebuilding', profiles: PROFILES.profiles },
      }),
    );
    await settle(16);
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 3,
        snapshot: { ready: true, rebuild_error: null, profiles: PROFILES.profiles },
      }),
    );
    await settle(16);
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(0);
  });

  it('closes the replace dialog when the profile changes, is removed or is re-created', async () => {
    const { bridge, h } = await start();
    await click(h, button(saveRow(h.target, 'LEGO Worlds'), 'Importar del PC (reemplaza)'));
    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 2,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ ...PROFILES.profiles[0], name: 'Alex Nuevo' }, PROFILES.profiles[1]],
        },
      }),
    );
    await settle(16);
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 3,
        snapshot: { ready: true, rebuild_error: null, profiles: PROFILES.profiles },
      }),
    );
    await settle(16);
    await click(h, button(saveRow(h.target, 'LEGO Worlds'), 'Importar del PC (reemplaza)'));
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 4,
        snapshot: { ready: true, rebuild_error: null, profiles: [PROFILES.profiles[1]] },
      }),
    );
    await settle(16);
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 5,
        snapshot: { ready: true, rebuild_error: null, profiles: PROFILES.profiles },
      }),
    );
    await settle(16);
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(0);
  });

  it('closes the local replace dialog when the from path changes', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    const games = [
      {
        name: 'Juego Local',
        source: 'local',
        id: 'local-game',
        size: 12,
        in_profile: true,
        pc_has_data: false,
      },
    ];
    setSaves(bridge, games);
    const h = await bootReady(bridge);
    await openProfiles(h);
    const row = saveRow(h.target, 'Juego Local');
    const input = row.querySelector('input');
    await type(h, input, '/pc/prefix/a');
    await click(h, button(row, 'Importar desde carpeta (reemplaza)'));
    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();
    await type(h, input, '/pc/prefix/b');
    await settle(16);
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(0);
  });

  it('validates every fact of the replace confirmation', async () => {
    const mod = await import('../src/lib/profiles.js');
    expect(typeof mod.replaceConfirmationValid).toBe('function');
    const expected = {
      profileId: 'alex',
      profileEpoch: 2,
      profileName: 'Alex',
      profileState: 'free',
      source: 'steam',
      gameId: '332310',
      gameName: 'LEGO Worlds',
      inProfile: true,
      pcHasData: true,
      from: null,
      connectionSession: 4,
    };
    const base = () => ({
      connection: 'ready',
      ready: true,
      connectionSession: 4,
      profileEpoch: 2,
      profile: { id: 'alex', name: 'Alex', state: 'free' },
      game: {
        source: 'steam',
        id: '332310',
        name: 'LEGO Worlds',
        in_profile: true,
        pc_has_data: true,
      },
      from: null,
    });
    expect(mod.replaceConfirmationValid(expected, base())).toBe(true);
    const changes = [
      (c) => { c.connection = 'stopped'; },
      (c) => { c.connection = 'rebuilding'; },
      (c) => { c.connection = 'connecting'; },
      (c) => { c.connection = 'ready'; c.ready = false; },
      (c) => { c.connectionSession = 5; },
      (c) => { c.profile = null; },
      (c) => { c.profileEpoch = 3; },
      (c) => { c.profile = { ...c.profile, name: 'Alex 2' }; },
      (c) => { c.profile = { ...c.profile, state: 'in_use' }; },
      (c) => { c.game = null; },
      (c) => { c.game = { ...c.game, source: 'local' }; },
      (c) => { c.game = { ...c.game, id: '400' }; },
      (c) => { c.game = { ...c.game, name: 'Other' }; },
      (c) => { c.game = { ...c.game, in_profile: false }; },
      (c) => { c.game = { ...c.game, pc_has_data: false }; },
      (c) => { c.from = '/pc/a'; },
    ];
    for (const change of changes) {
      const current = base();
      change(current);
      expect(mod.replaceConfirmationValid(expected, current)).toBe(false);
    }
    const localExpected = {
      ...expected,
      source: 'local',
      gameId: 'local-game',
      gameName: 'Juego Local',
      inProfile: true,
      pcHasData: false,
      from: '/pc/a',
    };
    const localCurrent = {
      connection: 'ready',
      ready: true,
      connectionSession: 4,
      profileEpoch: 2,
      profile: { id: 'alex', name: 'Alex', state: 'free' },
      game: {
        source: 'local',
        id: 'local-game',
        name: 'Juego Local',
        in_profile: true,
        pc_has_data: false,
      },
      from: '/pc/a',
    };
    expect(mod.replaceConfirmationValid(localExpected, localCurrent)).toBe(true);
    expect(
      mod.replaceConfirmationValid(localExpected, { ...localCurrent, from: '/pc/b' }),
    ).toBe(false);
    expect(
      mod.replaceConfirmationValid(localExpected, { ...localCurrent, from: null }),
    ).toBe(false);
  });

  it('disables import with a visible reason while a console holds the profile and re-enables it when freed', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setHandler('profile_saves', (op) =>
      Promise.resolve({ profile: op.profile, games: SAVES.games }),
    );
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, profileCard(h.target, 'bea').querySelector('.phead'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const card = () => profileCard(h.target, 'bea');
    expect(text(card())).toContain('No se pueden importar partidas');
    expect(text(card())).not.toContain('Puedes preparar sus partidas');
    const importButton = () => button(saveRow(h.target, 'Hollow Knight'), 'Importar del PC');
    expect(importButton().disabled).toBe(true);
    expect(saveRow(h.target, 'Juego Local').querySelector('input').disabled).toBe(true);
    await click(h, importButton());
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(0);

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 2,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [
            PROFILES.profiles[0],
            { id: 'bea', name: 'Bea', state: 'free' },
          ],
        },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    expect(text(card())).not.toContain('No se pueden importar partidas');
    expect(importButton().disabled).toBe(false);
    expect(saveRow(h.target, 'Juego Local').querySelector('input').disabled).toBe(false);
  });

  it('does not claim the saves list was refreshed or that the drop happened during the copy', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    setSaves(bridge, SAVES.games);
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(saveRow(h.target, 'Hollow Knight'), 'Importar del PC'));
    await settle(16);
    await h.sync(() => bridge.emitConnection('stopped'));
    pending.reject({ code: 'daemon_stopped', message: 'the daemon is not running' });
    await settle(16);
    await h.sync(() => {});
    const beforeReady = text(profilesSection(h.target));
    expect(beforeReady).toContain('No se sabe si terminó la importación');
    expect(beforeReady).toMatch(/no se sabe si/i);
    expect(beforeReady).toContain('lista de partidas');
    expect(beforeReady).not.toContain('durante la copia');
    expect(beforeReady).not.toContain('Hemos actualizado');
    expect(beforeReady).toContain('se actualizará');
  });

  it('shows an unknown creation result and refetches profiles after a dropped connection', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, []);
    const pending = deferred();
    bridge.setHandler('add_profile', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(profilesSection(h.target), '+ Nuevo perfil'));
    for (const [id, v] of [['profile-name', 'Amigos'], ['profile-id', 'amigos']]) {
      await type(h, h.target.querySelector(`#${id}`), v);
    }
    await click(h, button(profilesSection(h.target), 'Crear perfil'));
    await h.sync(() => bridge.emitConnection('stopped'));
    pending.reject({ code: 'daemon_stopped', message: 'the daemon is not running' });
    await settle(16);
    await h.sync(() => {});
    const beforeReady = bridge.requests.filter((r) => r.op === 'profiles').length;
    await h.sync(() => bridge.emitConnection('ready'));
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const panel = h.target.querySelector('.create-panel');
    expect(panel).toBeTruthy();
    expect(text(panel)).toContain('No se sabe si el perfil se creó');
    expect(text(panel)).toContain('resultado es desconocido');
    expect(bridge.requests.filter((r) => r.op === 'profiles').length).toBeGreaterThan(beforeReady);
    expect(bridge.requests.filter((r) => r.op === 'add_profile')).toHaveLength(1);
  });

  it('does not allow opening or submitting another new profile form while creating', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, []);
    const pending = deferred();
    bridge.setHandler('add_profile', (op) => pending.promise.then(() => ({ profile: { id: op.id, name: op.name } })));
    const h = await bootReady(bridge);
    await openProfiles(h);
    const newButton = () => button(profilesSection(h.target), '+ Nuevo perfil');
    await click(h, newButton());
    for (const [id, v] of [['profile-name', 'Amigos'], ['profile-id', 'amigos']]) {
      await type(h, h.target.querySelector(`#${id}`), v);
    }
    await click(h, button(profilesSection(h.target), 'Crear perfil'));
    await settle(16);
    expect(newButton().disabled).toBe(true);
    expect(h.target.querySelector('.create-panel')).toBeTruthy();
    await click(h, newButton());
    expect(h.target.querySelector('.create-panel')).toBeTruthy();
    expect(h.target.querySelectorAll('.create-panel')).toHaveLength(1);
    expect(bridge.requests.filter((r) => r.op === 'add_profile')).toHaveLength(1);
    bridge.setResponse('profiles', {
      profiles: [...PROFILES.profiles, { id: 'amigos', name: 'Amigos', state: 'free' }],
    });
    pending.resolve();
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    expect(profileCard(h.target, 'amigos')).toBeTruthy();
    expect(button(profilesSection(h.target), '+ Nuevo perfil')).toBeTruthy();
  });

  it('lets a profile re-created during an import start a new import', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    setSaves(bridge, SAVES.games);
    const first = deferred();
    const second = deferred();
    let calls = 0;
    bridge.setHandler('import_saves', () => {
      calls += 1;
      return calls === 1 ? first.promise : second.promise;
    });
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(saveRow(h.target, 'Hollow Knight'), 'Importar del PC'));
    await settle(16);
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(1);

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 2,
        snapshot: { ready: true, rebuild_error: null, profiles: [PROFILES.profiles[1]] },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 3,
        snapshot: { ready: true, rebuild_error: null, profiles: PROFILES.profiles },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    await click(h, profileCard(h.target, 'alex').querySelector('.phead'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const row = saveRow(h.target, 'Hollow Knight');
    expect(row).toBeTruthy();
    const retryButton = button(row, 'Importar del PC');
    expect(retryButton).toBeTruthy();
    expect(retryButton.disabled).toBe(false);
    await click(h, retryButton);
    await settle(16);
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(2);

    first.resolve({
      profile: 'alex',
      imported: { source: 'steam', id: '367520', bytes: 1, files: 1, symlinks: 0, skipped: [], replaced: false, backup: null },
    });
    await settle(16);
    await h.sync(() => {});
    expect(text(profilesSection(h.target))).toContain('Importando partidas de Hollow Knight…');
    second.resolve({
      profile: 'alex',
      imported: { source: 'steam', id: '367520', bytes: 2, files: 1, symlinks: 0, skipped: [], replaced: false, backup: null },
    });
    await settle(16);
    await h.sync(() => {});
  });

  it('keeps every mapped error truthful and includes the daemon detail', () => {
    const invalidPath = importErrorMessage(
      {
        code: 'invalid_saves_path',
        message: "unsafe saves path: local game prefix '/x' does not contain a Proton 'pfx' directory",
      },
      { from: '/x' },
    );
    expect(invalidPath.body).not.toContain('crea uno nuevo');
    expect(invalidPath.detail).toContain('pfx');
    expect(invalidPath.body).toContain('pfx');

    const steamInvalid = importErrorMessage(
      { code: 'invalid_saves_path', message: 'unsafe saves path: PC prefix is not a real directory' },
      { from: null },
    );
    expect(steamInvalid.body).not.toContain('crea uno nuevo');
    expect(steamInvalid.detail).toContain('PC prefix');

    const running = importErrorMessage({
      code: 'game_running_on_pc',
      message: 'steam:332310 is running on the PC with that prefix; close it before importing',
    });
    expect(`${running.title} ${running.body}`).not.toContain('El juego está abierto');
    expect(running.detail).toContain('close it');

    const present = importErrorMessage({
      code: 'saves_already_present',
      message: 'profile a already has data',
    });
    expect(present.body).not.toContain('después de cargar la lista');

    const mayBe = importErrorMessage({
      code: 'profile_may_be_in_use',
      message: 'profile a may be in use by console 1 (status unknown)',
    });
    expect(`${mayBe.title} ${mayBe.body}`).not.toContain('importación');

    const space = importErrorMessage({
      code: 'insufficient_space',
      message: 'not enough free space for saves: need 10 bytes, 2 available',
    });
    expect(space.body).toContain('carpeta de datos');
    expect(space.body).not.toContain('donde está el perfil');
    expect(space.detail).toContain('not enough free space');

    const missingSteam = importErrorMessage(
      { code: 'saves_not_found', message: 'the PC has no Proton saves for steam:332310' },
      { from: null },
    );
    expect(missingSteam.body).toContain('abierto en el PC');
    const missingLocal = importErrorMessage(
      { code: 'saves_not_found', message: 'the PC has no Proton saves for local:game' },
      { from: '/pc/missing' },
    );
    expect(missingLocal.body).toContain('La carpeta indicada');
  });
});

describe('T5 final error text corrections', () => {
  const error = { code: 'invalid_saves_path', message: 'unsafe saves path: x' };
  it('does not require pfx for a Steam import', () => {
    expect(importErrorMessage(error).body).not.toContain('pfx');
  });
  it('does not blame the typed folder when the cause is unknown', () => {
    const { body } = importErrorMessage(error, { from: '/x' });
    expect(body).not.toContain('rechazó la ruta indicada');
  });
  it('does not claim the console state could not be read', () => {
    const content = importErrorMessage({ code: 'profile_may_be_in_use', message: 'x' });
    expect(content.body).not.toContain('no se pudo leer');
  });
  it('does not claim nothing was copied on insufficient_space', () => {
    const content = importErrorMessage({ code: 'insufficient_space', message: 'x' });
    expect(content.body).not.toContain('No se copió nada');
  });
});

describe('T5 state maps keyed by external ids', () => {
  it('loads and shows saves for a profile whose id is constructor', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [{ id: 'constructor', name: 'Constructor', state: 'free' }] });
    setSaves(
      bridge,
      [{ name: 'Hollow Knight', source: 'steam', id: '367520', size: 0, in_profile: false, pc_has_data: true }],
      'constructor',
    );
    const h = await bootReady(bridge);
    await openProfiles(h);
    const pane = text(profilesSection(h.target));
    expect(pane).toContain('Hollow Knight');
    expect(pane).toContain('En el PC: hay partidas');
  });

  it('keys local game paths and errors for a local game whose id is constructor', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [{ id: 'alex', name: 'Alex', state: 'free' }] });
    setSaves(
      bridge,
      [{ name: 'Juego Raro', source: 'local', id: 'constructor', size: 0, in_profile: false, pc_has_data: false }],
      'alex',
    );
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);
    const row = saveRow(h.target, 'Juego Raro');
    const input = row.querySelector('input');
    expect(input.value).toBe('');
    expect(input.getAttribute('aria-invalid')).toBeNull();
    expect(row.querySelector('[role="alert"]')).toBeNull();
    await click(h, button(row, 'Importar desde carpeta'));
    await settle(16);
    await h.sync(() => {});
    expect(row.querySelector('[role="alert"]')?.textContent).toContain('Escribe la carpeta');
    await h.sync(() => {
      input.value = '/pc/prefix/raro';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await settle(16);
    await h.sync(() => {});
    expect(row.querySelector('[role="alert"]')).toBeNull();
    expect(input.getAttribute('aria-invalid')).toBeNull();
    await click(h, button(row, 'Importar desde carpeta'));
    await settle(16);
    expect(bridge.requests.find((r) => r.op === 'import_saves')).toMatchObject({
      profile: 'alex',
      source: 'local',
      id: 'constructor',
      from: '/pc/prefix/raro',
    });
    pending.resolve({ profile: 'alex', imported: { source: 'local', id: 'constructor', bytes: 10, files: 1, symlinks: 0, skipped: [], replaced: false, backup: null } });
    await settle(16);
    await h.sync(() => {});
  });

  it('treats an unknown error code named constructor as unknown', () => {
    const content = importErrorMessage({ code: 'constructor', message: 'el servicio dijo algo raro' });
    expect(content.generic).toBe(true);
    expect(content.title).toBe('No se pudieron importar las partidas');
    expect(content.body).toBe('El servicio no pudo completar la importación.');
    expect(content.detail).toBe('el servicio dijo algo raro');
    expect(content.code).toBe('constructor');
    const list = savesListErrorMessage({ code: 'constructor', message: 'el servicio dijo algo raro' });
    expect(list.title).toBe('No se pudieron cargar las partidas');
    expect(list.body).toBe('El servicio no pudo cargar la lista de partidas.');
  });
});

describe('T5 default profile home and review fixes', () => {
  const type = (h, el, v) =>
    h.sync(() => {
      el.value = v;
      el.dispatchEvent(new Event('input', { bubbles: true }));
    });

  function radio(root, labelText) {
    const labels = [...root.querySelectorAll('label')];
    const match = labels.find((el) => (el.textContent || '').trim() === labelText);
    expect(match, `radio label ${labelText}`).toBeTruthy();
    const input = match.querySelector('input[type="radio"]');
    expect(input, `radio input for ${labelText}`).toBeTruthy();
    return input;
  }

  async function choose(h, input) {
    await h.sync(() => {
      input.checked = true;
      input.dispatchEvent(new Event('change', { bubbles: true }));
    });
  }

  function formAlert(root) {
    return root.querySelector('.create-panel [role="alert"]');
  }

  it('defaults to a new folder, sends no home, and hides the path field', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, []);
    bridge.setHandler('add_profile', (op) => {
      bridge.setResponse('profiles', {
        profiles: [...PROFILES.profiles, { id: op.id, name: op.name, state: 'free' }],
      });
      return Promise.resolve({ profile: { id: op.id, name: op.name } });
    });
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(profilesSection(h.target), '+ Nuevo perfil'));

    const panel = h.target.querySelector('.create-panel');
    expect(text(panel)).toContain('Carpeta nueva (recomendado)');
    expect(text(panel)).toContain('Usar una carpeta que ya existe');
    expect(text(panel)).not.toContain('no la crea');
    expect(text(panel)).not.toContain('no crea');
    const fresh = radio(panel, 'Carpeta nueva (recomendado)');
    const existing = radio(panel, 'Usar una carpeta que ya existe');
    expect(fresh.checked).toBe(true);
    expect(existing.checked).toBe(false);
    expect(panel.querySelector('#profile-home')).toBeNull();

    await type(h, panel.querySelector('#profile-name'), 'Amigos');
    expect(panel.querySelector('#profile-id').value).toBe('amigos');
    await click(h, button(panel, 'Crear perfil'));
    await settle(16);
    await settle(16);
    await h.sync(() => {});

    const add = bridge.requests.filter((r) => r.op === 'add_profile');
    expect(add).toHaveLength(1);
    expect(add[0]).toMatchObject({ id: 'amigos', name: 'Amigos' });
    expect(Object.hasOwn(add[0], 'home')).toBe(false);
    expect(profileCard(h.target, 'amigos')).toBeTruthy();
  });

  it('shows the path field for an existing folder and sends it', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, []);
    bridge.setHandler('add_profile', (op) => {
      bridge.setResponse('profiles', {
        profiles: [...PROFILES.profiles, { id: op.id, name: op.name, state: 'free' }],
      });
      return Promise.resolve({ profile: { id: op.id, name: op.name } });
    });
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(profilesSection(h.target), '+ Nuevo perfil'));
    const panel = h.target.querySelector('.create-panel');
    await choose(h, radio(panel, 'Usar una carpeta que ya existe'));
    const homeField = field(h.target, 'Carpeta del perfil');
    expect(text(panel)).not.toContain('no la crea');
    expect(text(panel)).not.toContain('no crea');
    await type(h, panel.querySelector('#profile-name'), 'Amigos');
    await type(h, homeField.control, '/home/ana/Perfiles/amigos');
    await click(h, button(panel, 'Crear perfil'));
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
  });

  it('requires a path only for the existing folder choice', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, []);
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(profilesSection(h.target), '+ Nuevo perfil'));
    const panel = h.target.querySelector('.create-panel');
    await choose(h, radio(panel, 'Usar una carpeta que ya existe'));
    await type(h, panel.querySelector('#profile-name'), 'Amigos');
    await click(h, button(panel, 'Crear perfil'));
    await settle(16);
    expect(fieldError(h.target, 'Carpeta del perfil')).toBeTruthy();
    expect(bridge.requests.filter((r) => r.op === 'add_profile')).toHaveLength(0);
  });

  it('shows a non-empty default folder error truthfully and suggests the existing folder choice', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, []);
    bridge.setFailure('add_profile', {
      code: 'invalid_config',
      status: 400,
      message:
        "default profile home '/home/ana/.local/share/open-console-profiles/amigos' already exists and is not empty; pass it explicitly as home (--home) if you want to use it",
    });
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(profilesSection(h.target), '+ Nuevo perfil'));
    const panel = h.target.querySelector('.create-panel');
    await type(h, panel.querySelector('#profile-name'), 'Amigos');
    await click(h, button(panel, 'Crear perfil'));
    await settle(16);
    const alert = formAlert(h.target);
    expect(alert).toBeTruthy();
    expect(alert.textContent).toContain('Usar una carpeta que ya existe');
    expect(alert.textContent).toContain('ya existe');
    expect(alert.textContent).toContain('invalid_config');
    expect(panel.querySelector('#profile-home')).toBeNull();
  });

  it('collapses an open profile card with Ocultar and keeps aria-expanded right', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    setSaves(bridge, SAVES.games);
    const h = await bootReady(bridge);
    await openProfiles(h);
    const alex = () => profileCard(h.target, 'alex');
    const header = () => alex().querySelector('.phead');
    expect(header().getAttribute('aria-expanded')).toBe('true');
    await click(h, header());
    expect(header().getAttribute('aria-expanded')).toBe('false');
    expect(text(header())).toContain('Ver partidas');
    expect(alex().querySelector('.pbody')).toBeFalsy();
    await click(h, header());
    expect(header().getAttribute('aria-expanded')).toBe('true');
    expect(alex().querySelector('.pbody')).toBeTruthy();
    await click(h, profileCard(h.target, 'bea').querySelector('.phead'));
    expect(header().getAttribute('aria-expanded')).toBe('false');
    expect(profileCard(h.target, 'bea').querySelector('.phead').getAttribute('aria-expanded')).toBe(
      'true',
    );
  });

  it('clears the edited identifier and derives it from the name again', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, []);
    const h = await bootReady(bridge);
    await openProfiles(h);
    await click(h, button(profilesSection(h.target), '+ Nuevo perfil'));
    const panel = h.target.querySelector('.create-panel');
    const name = panel.querySelector('#profile-name');
    const id = panel.querySelector('#profile-id');
    await type(h, name, 'Amigos');
    expect(id.value).toBe('amigos');
    await type(h, id, 'otro');
    expect(id.value).toBe('otro');
    await type(h, id, '');
    expect(id.value).toBe('amigos');
    await type(h, name, 'Amigos Dos');
    expect(id.value).toBe('amigos-dos');
  });

  it('does not let an old saves answer land on a re-created profile', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    const oldSaves = deferred();
    const newSaves = deferred();
    let calls = 0;
    bridge.setHandler('profile_saves', () => {
      calls += 1;
      return calls === 1 ? oldSaves.promise : newSaves.promise;
    });
    const h = await bootReady(bridge);
    await openProfiles(h);
    expect(calls).toBeGreaterThan(0);

    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 2,
        snapshot: { ready: true, rebuild_error: null, profiles: [] },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 3,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
        },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    await settle(16);
    expect(calls).toBeGreaterThan(1);
    newSaves.resolve({
      profile: 'alex',
      games: [
        {
          name: 'New Game',
          source: 'steam',
          id: '1000',
          size: 0,
          in_profile: false,
          pc_has_data: true,
        },
      ],
    });
    await settle(16);
    await h.sync(() => {});
    expect(text(profilesSection(h.target))).toContain('New Game');

    oldSaves.resolve({
      profile: 'alex',
      games: [
        {
          name: 'Old Game',
          source: 'steam',
          id: '999',
          size: 0,
          in_profile: false,
          pc_has_data: true,
        },
      ],
    });
    await settle(16);
    await h.sync(() => {});
    const section = text(profilesSection(h.target));
    expect(section).toContain('New Game');
    expect(section).not.toContain('Old Game');
  });
});

describe('local game automatic PC saves', () => {
  const year = new Date().getFullYear();
  const day = (date) => Math.floor(new Date(year, 11, date, 12, 0, 0).getTime() / 1000);
  const localSaves = (extra) => [
    {
      name: 'Juego Local',
      source: 'local',
      id: 'local-game',
      size: 0,
      in_profile: false,
      ...extra,
    },
  ];

  it('offers the same one-button import and says where the PC data comes from', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(
      bridge,
      localSaves({
        pc_has_data: true,
        pc_status: 'found',
        pc_candidates: [
          { from: '/pc/compatdata/4321', last_used: day(29), size: 2048, origin: 'layout' },
        ],
      }),
    );
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);
    const row = saveRow(h.target, 'Juego Local');
    expect(text(row)).toContain('Datos del PC modificados por última vez el 29 de diciembre');
    expect(row.querySelector('input')).toBeFalsy();
    const importButton = button(row, 'Importar del PC');
    expect(importButton).toBeTruthy();
    await click(h, importButton);
    await settle(16);
    const request = bridge.requests.find((r) => r.op === 'import_saves');
    expect(request).toMatchObject({
      profile: 'alex',
      source: 'local',
      id: 'local-game',
      replace: false,
    });
    expect(request.from).toBe('/pc/compatdata/4321');
    expect(text(profilesSection(h.target))).not.toContain('/pc/compatdata/4321');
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

  it('keeps the replace confirmation and backup message for a found local game', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(
      bridge,
      localSaves({
        in_profile: true,
        size: 12,
        pc_has_data: true,
        pc_status: 'found',
        pc_candidates: [
          { from: '/pc/compatdata/4321', last_used: day(29), size: 2048, origin: 'layout' },
        ],
      }),
    );
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);
    const row = () => saveRow(h.target, 'Juego Local');
    await click(h, button(row(), 'Importar del PC (reemplaza)'));
    const dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('copia de seguridad');
    expect(text(dialog)).toContain('no se borra');
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(0);
    await click(h, button(dialog, 'Sí, reemplazar partidas'));
    await settle(16);
    const request = bridge.requests.find((r) => r.op === 'import_saves');
    expect(request).toMatchObject({ profile: 'alex', source: 'local', id: 'local-game', replace: true });
    expect(request.from).toBe('/pc/compatdata/4321');
    pending.resolve({
      profile: 'alex',
      imported: {
        source: 'local',
        id: 'local-game',
        bytes: 10,
        files: 1,
        symlinks: 0,
        skipped: [],
        replaced: true,
        backup: 'compatdata.old-1798000000-123',
      },
    });
    await settle(16);
    await h.sync(() => {});
    expect(text(profilesSection(h.target))).toContain('compatdata.old-1798000000-123');
  });

  it('says plainly when the PC has no local saves and keeps another folder secondary', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(bridge, localSaves({ pc_has_data: false, pc_status: 'none', pc_candidates: [] }));
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);
    const row = saveRow(h.target, 'Juego Local');
    expect(text(row)).toContain('No encontramos partidas de este juego en el PC');
    expect(button(row, 'Importar del PC')).toBeFalsy();
    expect(row.querySelector('input')).toBeFalsy();
    await click(h, button(row, 'Usar otra carpeta'));
    const input = row.querySelector('input');
    expect(input).toBeTruthy();
    await h.sync(() => {
      input.value = '/pc/otra-carpeta';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(row, 'Importar desde esa carpeta'));
    await settle(16);
    const request = bridge.requests.find((r) => r.op === 'import_saves');
    expect(request).toMatchObject({
      profile: 'alex',
      source: 'local',
      id: 'local-game',
      replace: false,
      from: '/pc/otra-carpeta',
    });
    pending.resolve({
      profile: 'alex',
      imported: {
        source: 'local',
        id: 'local-game',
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
  });

  it('lists ambiguous PC sources by last used date and size and sends the chosen one', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(
      bridge,
      localSaves({
        pc_has_data: true,
        pc_status: 'ambiguous',
        pc_candidates: [
          { from: '/pc/compatdata/100', last_used: day(28), size: 3 * 1024 * 1024, origin: 'layout' },
          { from: '/pc/compatdata/200', last_used: day(29), size: 1536 * 1024, origin: 'shortcut' },
        ],
      }),
    );
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);
    const row = saveRow(h.target, 'Juego Local');
    const rowText = text(row);
    expect(rowText).toContain('28 de diciembre');
    expect(rowText).toContain('3 MB');
    expect(rowText).toContain('29 de diciembre');
    expect(rowText).toContain('1,5 MB');
    expect(rowText).not.toContain('/pc/compatdata/100');
    expect(rowText).not.toContain('/pc/compatdata/200');
    expect(button(row, 'Importar del PC')).toBeFalsy();
    const choices = [...row.querySelectorAll('button')].filter(
      (el) => text(el) === 'Importar estas partidas',
    );
    expect(choices).toHaveLength(2);
    await click(h, choices[1]);
    await settle(16);
    const request = bridge.requests.find((r) => r.op === 'import_saves');
    expect(request).toMatchObject({
      profile: 'alex',
      source: 'local',
      id: 'local-game',
      replace: false,
      from: '/pc/compatdata/200',
    });
    pending.resolve({
      profile: 'alex',
      imported: {
        source: 'local',
        id: 'local-game',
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
  });

  it('confirms replacement for an ambiguous chosen source and sends that candidate', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(
      bridge,
      localSaves({
        in_profile: true,
        size: 12,
        pc_has_data: true,
        pc_status: 'ambiguous',
        pc_candidates: [
          { from: '/pc/compatdata/100', last_used: day(28), size: 3 * 1024 * 1024, origin: 'layout' },
          { from: '/pc/compatdata/200', last_used: day(29), size: 1536 * 1024, origin: 'shortcut' },
        ],
      }),
    );
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);
    const row = saveRow(h.target, 'Juego Local');
    const choices = [...row.querySelectorAll('button')].filter(
      (el) => text(el) === 'Importar estas partidas',
    );
    expect(choices).toHaveLength(2);
    await click(h, choices[1]);
    const dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('29 de diciembre');
    expect(text(dialog)).toContain('1,5 MB');
    expect(bridge.requests.filter((r) => r.op === 'import_saves')).toHaveLength(0);
    await click(h, button(dialog, 'Sí, reemplazar partidas'));
    await settle(16);
    const request = bridge.requests.find((r) => r.op === 'import_saves');
    expect(request).toMatchObject({
      profile: 'alex',
      source: 'local',
      id: 'local-game',
      replace: true,
      from: '/pc/compatdata/200',
    });
    pending.resolve({
      profile: 'alex',
      imported: {
        source: 'local',
        id: 'local-game',
        bytes: 1,
        files: 1,
        symlinks: 0,
        skipped: [],
        replaced: true,
        backup: 'compatdata.old-1798000000-123',
      },
    });
    await settle(16);
    await h.sync(() => {});
  });

  it('imports a found source with leftover other-folder text using the shown candidate', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', { profiles: [PROFILES.profiles[0]] });
    setSaves(
      bridge,
      localSaves({
        in_profile: true,
        size: 12,
        pc_has_data: true,
        pc_status: 'found',
        pc_candidates: [
          { from: '/pc/compatdata/4321', last_used: day(29), size: 2048, origin: 'layout' },
        ],
      }),
    );
    const pending = deferred();
    bridge.setHandler('import_saves', () => pending.promise);
    const h = await bootReady(bridge);
    await openProfiles(h);
    const row = saveRow(h.target, 'Juego Local');
    await click(h, button(row, 'Usar otra carpeta'));
    const input = row.querySelector('input');
    expect(input).toBeTruthy();
    await h.sync(() => {
      input.value = '/pc/otra-carpeta';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await click(h, button(row, 'Importar del PC (reemplaza)'));
    const dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('29 de diciembre');
    expect(text(dialog)).toContain('2 KB');
    await click(h, button(dialog, 'Sí, reemplazar partidas'));
    await settle(16);
    const request = bridge.requests.find((r) => r.op === 'import_saves');
    expect(request).toMatchObject({
      profile: 'alex',
      source: 'local',
      id: 'local-game',
      replace: true,
      from: '/pc/compatdata/4321',
    });
    expect(request.from).not.toBe('/pc/otra-carpeta');
    pending.resolve({
      profile: 'alex',
      imported: {
        source: 'local',
        id: 'local-game',
        bytes: 1,
        files: 1,
        symlinks: 0,
        skipped: [],
        replaced: true,
        backup: 'compatdata.old-1798000000-123',
      },
    });
    await settle(16);
    await h.sync(() => {});
  });
});
