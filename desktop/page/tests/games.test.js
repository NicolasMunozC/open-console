import { describe, it, expect, afterEach, vi } from 'vitest';
import { mount, unmount, flushSync, tick } from 'svelte';
import { makeManualBridge, mountApp, ops, settle, text } from './helpers.js';
import GamesView from '../src/views/GamesView.svelte';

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
  return [...root.querySelectorAll('nav button')].find((el) => text(el) === label);
}

function gamesSection(root) {
  return root.querySelector('[data-section="games"]');
}

async function openGames(h) {
  const tab = navButton(h.target, 'Juegos');
  expect(tab).toBeTruthy();
  await click(h, tab);
  await settle(16);
  await h.sync(() => {});
  return gamesSection(h.target);
}

function gameCard(root, id) {
  return gamesSection(root).querySelector(`[data-game-id="${id}"]`);
}

async function openGameCard(h, id, label = 'Abrir') {
  const card = gameCard(h.target, id);
  expect(card, `card ${id}`).toBeTruthy();
  const head = card.querySelector('.ghead');
  const current = head?.getAttribute('aria-expanded');
  if (current !== 'true') await click(h, head);
  const open = gameCard(h.target, id);
  if (label) {
    const action = button(open, label);
    if (action) return { card: open, action };
  }
  return { card: open, action: null };
}

function field(root, label) {
  if (label === 'Argumentos') {
    const wrapper = root.querySelector('[data-args-field]');
    expect(wrapper, 'args field').toBeTruthy();
    return { label: null, control: wrapper.querySelector('textarea'), wrapper };
  }
  const labels = [...root.querySelectorAll('label')];
  const match = labels.find((el) => (el.textContent || '').replace(/\s+/g, ' ').trim() === label);
  expect(match, `label ${label}`).toBeTruthy();
  const control = root.querySelector(`#${match.getAttribute('for')}`);
  expect(control, `control for ${label}`).toBeTruthy();
  return { label: match, control, wrapper: control.closest('.field') };
}

function argControls(root) {
  return [...root.querySelectorAll('[data-arg-row] textarea')];
}

async function setArguments(h, form, values) {
  let rows = argControls(form);
  const add = button(form, 'Añadir argumento');
  while (rows.length < values.length) {
    expect(add).toBeTruthy();
    await click(h, add);
    rows = argControls(form);
  }
  while (rows.length > values.length) {
    const remove = button(form, `Quitar argumento ${rows.length}`);
    expect(remove).toBeTruthy();
    await click(h, remove);
    rows = argControls(form);
  }
  for (let index = 0; index < values.length; index += 1) {
    await setValue(h, rows[index], values[index]);
  }
}

function fieldError(root, label) {
  const { wrapper } = field(root, label);
  return wrapper.querySelector('[role="alert"]');
}

async function setValue(h, control, value) {
  await h.sync(() => {
    control.value = value;
    control.dispatchEvent(new Event('input', { bubbles: true }));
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

const CONSOLES = {
  consoles: [
    {
      index: 1,
      name: 'TV comedor',
      port: 28989,
      running: true,
      session: { state: 'idle' },
    },
    {
      index: 2,
      name: 'Habitación',
      port: 29089,
      running: false,
      session: { state: 'idle' },
    },
  ],
};

function localGame(overrides = {}) {
  return {
    source: 'local',
    id: 'pending-game',
    name: 'Pending Game',
    fully_installed: true,
    state: 'pending',
    reason: null,
    dir: '/home/ana/Juegos/Pending Game',
    exe: 'Pending.exe',
    proton: 'GE-Proton11-14',
    detected: false,
    ...overrides,
  };
}

const MIXED_GAMES = {
  games: [
    {
      source: 'steam',
      id: '332310',
      name: 'Steam Solo',
      fully_installed: true,
      state: 'ready',
      reason: null,
    },
    localGame({
      id: 'det-plain',
      name: 'Detected Plain',
      detected: true,
      args: ['--flag', 'arg with spaces'],
      launch_options: '--flag "arg with spaces"',
      reason: 'Steam launch options are imported as game arguments; review them before playing',
    }),
    localGame({
      id: 'det-cmd',
      name: 'Detected Command',
      detected: true,
      dir: '/home/ana/Juegos/Hades',
      exe: 'Hades.exe',
      launch_options: 'PROTON_LOG=1 %command% --windowed',
      reason:
        'launch options contain %command% and cannot be imported as arguments; fill them in by hand',
    }),
    localGame({
      id: 'unavail-game',
      name: 'Unavailable Game',
      state: 'unavailable',
      reason: "game folder does not exist: '/home/ana/Juegos/gone'",
    }),
    localGame({
      id: 'ready-game',
      name: 'Ready Game',
      state: 'ready',
      dir: '/home/ana/Juegos/Ready Game',
      exe: 'Ready.exe',
      proton: 'Proton - Experimental',
    }),
  ],
};

function useGames(h, bridge, games) {
  bridge.setResponse('games', { games });
  return h.sync(() => bridge.emitEvent({ type: 'games_changed', seq: 50, source: 'local' }));
}

describe('games view list and rescan', () => {
  it('groups local games in pending, unavailable and ready, hides Steam and rescans', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', MIXED_GAMES);
    const rescanPending = deferred();
    bridge.setHandler('rescan_games', () => rescanPending.promise);
    const h = await bootReady(bridge);
    const section = await openGames(h);

    expect(navButton(h.target, 'Juegos')?.getAttribute('aria-current')).toBe('page');
    expect(text(section)).toContain('Juegos añadidos a mano');
    expect(text(section)).toContain('Los juegos de Steam aparecen solos');
    expect(text(section)).not.toContain('Steam Solo');

    const pending = section.querySelector('[data-group="pending"]');
    const unavailable = section.querySelector('[data-group="unavailable"]');
    const ready = section.querySelector('[data-group="ready"]');
    expect(text(pending)).toContain('Detected Plain');
    expect(text(pending)).toContain('Detected Command');
    expect(text(pending)).not.toContain('Ready Game');
    expect(text(unavailable)).toContain('Unavailable Game');
    expect(text(unavailable)).toContain("game folder does not exist: '/home/ana/Juegos/gone'");
    expect(text(ready)).toContain('Ready Game');
    expect(text(ready)).toContain('las consolas pueden abrir');

    const readyCard = gameCard(h.target, 'ready-game');
    await click(h, readyCard.querySelector('.ghead'));
    expect(text(gameCard(h.target, 'ready-game'))).toContain('las consolas pueden abrir');
    const pendingCard = gameCard(h.target, 'pending-game');
    expect(pendingCard).toBeNull();
    const detectedCard = gameCard(h.target, 'det-plain');
    await click(h, detectedCard.querySelector('.ghead'));
    const detectedText = text(gameCard(h.target, 'det-plain'));
    expect(detectedText).toContain('/home/ana/Juegos/Pending Game');
    expect(detectedText).toContain('Pending.exe');
    expect(detectedText).toContain('GE-Proton11-14');
    expect(detectedText).toContain('todavía no');
    expect(detectedText).not.toContain('las consolas pueden abrir');

    const beforeGames = bridge.requests.filter((r) => r.op === 'games').length;
    const rescan = button(section, 'Buscar juegos');
    await h.sync(() => {
      rescan.click();
      rescan.click();
    });
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'rescan_games')).toHaveLength(1);
    expect(button(section, 'Buscando…')?.disabled).toBe(true);

    bridge.setResponse('games', {
      games: [
        ...MIXED_GAMES.games,
        localGame({
          id: 'new-detected',
          name: 'New Detected',
          detected: true,
          dir: '/home/ana/Juegos/New',
          exe: 'New.exe',
          args: [],
          launch_options: '',
        }),
      ],
    });
    rescanPending.resolve({ games: bridge.requests.length ? undefined : undefined });
    // The rescan answer is same shape; the store refetches or applies it.
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    expect(text(section)).toContain('New Detected');
    expect(bridge.requests.filter((r) => r.op === 'games').length).toBeGreaterThan(beforeGames);
  });

  it('shows the empty state and the library error with a Spanish message', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('games', { games: [] });
    const h = await bootReady(bridge);
    const section = await openGames(h);
    expect(text(section)).toContain('No hay juegos añadidos a mano');

    const failing = makeManualBridge();
    failing.setFailure('games', {
      code: 'library_unavailable',
      message: 'cannot read Steam library',
      status: 503,
    });
    const bad = await bootReady(failing);
    const badSection = await openGames(bad);
    const alert = badSection.querySelector('[role="alert"]');
    expect(text(alert)).toContain('biblioteca');
    expect(text(alert)).toContain('library_unavailable');
    expect(text(alert)).toContain('cannot read Steam library');
  });
});

describe('confirming and adding games', () => {
  it('prefills a detected form, edits arguments one per line and always sends from', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', MIXED_GAMES);
    const pending = deferred();
    bridge.setHandler('confirm_game', (op) => {
      const updated = localGame({
        id: op.id,
        name: op.name,
        dir: op.dir,
        exe: op.exe,
        proton: op.proton,
        state: 'pending',
        reason: null,
      });
      bridge.setResponse('games', {
        games: [updated, ...MIXED_GAMES.games.filter((g) => g.id !== 'det-plain')],
      });
      pending.next = op;
      return pending.promise;
    });
    const h = await bootReady(bridge);
    const section = await openGames(h);
    const card = gameCard(h.target, 'det-plain');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'det-plain'), 'Confirmar datos'));
    const form = gameCard(h.target, 'det-plain').querySelector('[data-game-form]');
    expect(text(form)).toContain('Confirmar juego detectado');

    const name = field(form, 'Nombre del juego').control;
    const dir = field(form, 'Carpeta del juego en el PC').control;
    const exe = field(form, 'Ejecutable dentro de la carpeta').control;
    const proton = field(form, 'Proton').control;
    expect(name.value).toBe('Detected Plain');
    expect(dir.value).toBe('/home/ana/Juegos/Pending Game');
    expect(exe.value).toBe('Pending.exe');
    expect(proton.value).toBe('GE-Proton11-14');
    expect(argControls(form).map((el) => el.value)).toEqual(['--flag', 'arg with spaces']);

    await setValue(h, name, 'Confirmed Plain');
    await setArguments(h, form, ['--flag', 'arg with spaces', '  leading space', '--last']);
    const submit = button(form, 'Confirmar juego');
    await h.sync(() => {
      submit.click();
      submit.click();
    });
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'confirm_game')).toHaveLength(1);
    const op = bridge.requests.find((r) => r.op === 'confirm_game');
    expect(op).toMatchObject({
      op: 'confirm_game',
      id: 'det-plain',
      name: 'Confirmed Plain',
      dir: '/home/ana/Juegos/Pending Game',
      exe: 'Pending.exe',
      proton: 'GE-Proton11-14',
      from: 'det-plain',
      args: ['--flag', 'arg with spaces', '  leading space', '--last'],
    });
    expect(submit.disabled).toBe(true);
    pending.resolve({
      game: { id: 'det-plain', name: 'Confirmed Plain', state: 'pending' },
      linked_shortcut: 'det-plain',
    });
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    expect(gameCard(h.target, 'det-plain').querySelector('[data-game-form]')).toBeFalsy();
    expect(text(gameCard(h.target, 'det-plain'))).toContain('Pendiente de probar');
  });

  it('shows full launch options and reason when %command% could not become arguments', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', MIXED_GAMES);
    const h = await bootReady(bridge);
    await openGames(h);
    const card = gameCard(h.target, 'det-cmd');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'det-cmd'), 'Confirmar datos'));
    const form = gameCard(h.target, 'det-cmd').querySelector('[data-game-form]');
    const view = text(form);
    expect(view).toContain('PROTON_LOG=1 %command% --windowed');
    expect(view).toContain('%command%');
    expect(view).toContain('fill them in by hand');
    expect(argControls(form)).toHaveLength(0);
  });

  it('maps daemon form errors beside each field with the real code and message', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', MIXED_GAMES);
    let rejection = {
      code: 'invalid_config',
      message: "game dir does not exist: '/no/existe'",
      status: 400,
    };
    bridge.setHandler('confirm_game', () => Promise.reject(rejection));
    const h = await bootReady(bridge);
    await openGames(h);
    const card = gameCard(h.target, 'det-cmd');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'det-cmd'), 'Confirmar datos'));
    const form = () => gameCard(h.target, 'det-cmd').querySelector('[data-game-form]');

    await click(h, button(form(), 'Confirmar juego'));
    await settle(16);
    expect(fieldError(form(), 'Carpeta del juego en el PC')?.textContent).toContain(
      "game dir does not exist: '/no/existe'",
    );
    expect(fieldError(form(), 'Carpeta del juego en el PC')?.textContent).toContain(
      'invalid_config',
    );
    expect(field(form(), 'Carpeta del juego en el PC').control.getAttribute('aria-invalid')).toBe(
      'true',
    );
    expect(fieldError(form(), 'Ejecutable dentro de la carpeta')).toBeFalsy();

    const cases = [
      {
        rejection: {
          code: 'invalid_config',
          message: "game exe does not exist: '/x/Hades.exe'",
          status: 400,
        },
        label: 'Ejecutable dentro de la carpeta',
      },
      {
        rejection: {
          code: 'invalid_config',
          message: "game 'hades' name must not be empty",
          status: 400,
        },
        label: 'Nombre del juego',
      },
      {
        rejection: {
          code: 'invalid_config',
          message: "game 'hades' has too many arguments (max 64)",
          status: 400,
        },
        label: 'Argumentos',
      },
      {
        rejection: {
          code: 'invalid_config',
          message: "Proton tool 'Missing Proton' not found in the Steam library or compatibilitytools.d",
          status: 400,
        },
        label: 'Proton',
      },
      {
        rejection: {
          code: 'invalid_config',
          message: "game 'hades' already exists",
          status: 400,
        },
        label: 'Identificador',
      },
    ];
    for (const item of cases) {
      rejection = item.rejection;
      await click(h, button(form(), 'Confirmar juego'));
      await settle(16);
      expect(fieldError(form(), item.label)?.textContent, item.label).toContain(
        item.rejection.message,
      );
      expect(fieldError(form(), item.label)?.textContent, item.label).toContain(
        item.rejection.code,
      );
    }
  });

  it('shows a hint from the answer and lets the person link a detected shortcut', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        localGame({
          id: 'manual-pending',
          name: 'Manual Pending',
          dir: '/home/ana/Juegos/RetroArch',
          exe: 'retroarch.exe',
          detected: false,
          state: 'pending',
        }),
        localGame({
          id: 'emu-mario',
          name: 'Emulador Mario',
          dir: '/home/ana/Juegos/RetroArch',
          exe: 'retroarch.exe',
          detected: true,
          state: 'pending',
          args: ['-L', 'snes.so', 'mario.sfc'],
          launch_options: '-L snes.so mario.sfc',
        }),
      ],
    });
    let confirmCalls = 0;
    bridge.setHandler('confirm_game', (op) => {
      confirmCalls += 1;
      if (confirmCalls === 1) {
        return Promise.resolve({
          game: { id: op.id, name: op.name, state: 'pending' },
          linked_shortcut: null,
          hint: "detected shortcut 'emu-mario' ('Emulador Mario') in the same folder; link one with: ocd game confirm manual-pending --from <detected-id>",
          link_hint: {
            shortcuts: [{ id: 'emu-mario', name: 'Emulador Mario' }],
            message:
              "detected shortcut 'emu-mario' ('Emulador Mario') in the same folder; link one with: ocd game confirm manual-pending --from <detected-id>",
          },
        });
      }
      bridge.setResponse('games', {
        games: [
          localGame({
            id: op.id,
            name: op.name,
            dir: op.dir,
            exe: op.exe,
            proton: op.proton,
            detected: false,
            state: 'pending',
          }),
        ],
      });
      return Promise.resolve({
        game: { id: op.id, name: op.name, state: 'pending' },
        linked_shortcut: op.from || null,
      });
    });
    const h = await bootReady(bridge);
    const section = await openGames(h);
    const card = gameCard(h.target, 'manual-pending');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'manual-pending'), 'Editar datos'));
    const form = gameCard(h.target, 'manual-pending').querySelector('[data-game-form]');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const view = text(section);
    expect(view).toContain("detected shortcut 'emu-mario'");
    expect(view).toContain('Emulador Mario');
    const linkButton = button(gameCard(h.target, 'manual-pending'), 'Vincular con Emulador Mario');
    expect(linkButton).toBeTruthy();
    await click(h, linkButton);
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const calls = bridge.requests.filter((r) => r.op === 'confirm_game');
    expect(calls).toHaveLength(2);
    expect(calls[1]).toMatchObject({
      op: 'confirm_game',
      id: 'manual-pending',
      name: 'Manual Pending',
      dir: '/home/ana/Juegos/RetroArch',
      exe: 'retroarch.exe',
      from: 'emu-mario',
      edit: true,
    });
    expect(calls[1].args).toBeUndefined();
    expect(calls[1].no_conhost).toBeUndefined();
    expect(calls[1].proton).toBeUndefined();
  });

  it('adds by hand with the same form and sends add_game without from', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [] });
    bridge.setHandler('add_game', (op) => {
      bridge.setResponse('games', {
        games: [
          localGame({
            id: op.id,
            name: op.name,
            dir: op.dir,
            exe: op.exe,
            proton: op.proton,
            state: 'ready',
          }),
        ],
      });
      return Promise.resolve({ game: { id: op.id, name: op.name, state: 'ready' } });
    });
    const h = await bootReady(bridge);
    const section = await openGames(h);
    await click(h, button(section, '+ Añadir a mano'));
    const form = section.querySelector('[data-game-form]');
    const name = field(form, 'Nombre del juego').control;
    const id = field(form, 'Identificador').control;
    const dir = field(form, 'Carpeta del juego en el PC').control;
    const exe = field(form, 'Ejecutable dentro de la carpeta').control;
    const proton = field(form, 'Proton').control;
    await setValue(h, name, 'My Manual Game');
    expect(id.value).toBe('my-manual-game');
    await setValue(h, dir, '/home/ana/Juegos/My Manual Game');
    await setValue(h, exe, 'Game.exe');
    await setValue(h, proton, 'GE-Proton11-14');
    await setArguments(h, form, ['--one two', '--three']);
    await click(h, button(form, 'Añadir juego'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const add = bridge.requests.filter((r) => r.op === 'add_game');
    expect(add).toHaveLength(1);
    expect(add[0]).toMatchObject({
      op: 'add_game',
      id: 'my-manual-game',
      name: 'My Manual Game',
      dir: '/home/ana/Juegos/My Manual Game',
      exe: 'Game.exe',
      proton: 'GE-Proton11-14',
      args: ['--one two', '--three'],
    });
    expect(add[0].from).toBeUndefined();
    expect(text(gameCard(h.target, 'my-manual-game'))).toContain('las consolas pueden abrir');
  });

  it('keeps the form truthful on a lost connection and refetches games', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', MIXED_GAMES);
    bridge.setFailure('confirm_game', {
      code: 'transport',
      message: 'connection reset by peer',
    });
    const h = await bootReady(bridge);
    await openGames(h);
    const card = gameCard(h.target, 'det-cmd');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'det-cmd'), 'Confirmar datos'));
    const form = gameCard(h.target, 'det-cmd').querySelector('[data-game-form]');
    const before = bridge.requests.filter((r) => r.op === 'games').length;
    await click(h, button(form, 'Confirmar juego'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    expect(text(form)).toContain('No se sabe si se guardó el juego');
    expect(text(form)).toContain('puede haberse guardado o no');
    expect(text(form)).toContain('transport');
    expect(bridge.requests.filter((r) => r.op === 'games').length).toBeGreaterThan(before);
    expect(text(gameCard(h.target, 'det-cmd'))).not.toContain('las consolas pueden abrir');
  });
});

describe('one-time test launch', () => {
  function pendingGames(overrides = []) {
    return {
      games: [
        localGame({
          id: 'pending-game',
          name: 'Pending Game',
          detected: false,
          state: 'pending',
          dir: '/home/ana/Juegos/Pending Game',
          exe: 'Pending.exe',
          proton: 'GE-Proton11-14',
          ...overrides[0],
        }),
        localGame({
          id: 'second-pending',
          name: 'Second Pending',
          detected: false,
          state: 'pending',
          dir: '/home/ana/Juegos/Second',
          exe: 'Second.exe',
          ...overrides[1],
        }),
      ],
    };
  }

  it('offers only valid consoles and profiles with reasons, explains the test and approves only after an explicit click', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', {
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
        { id: 'carla', name: 'Carla', state: 'conflict', message: 'en uso en varias consolas' },
      ],
    });
    bridge.setResponse('consoles', {
      consoles: [
        {
          index: 1,
          name: 'TV comedor',
          port: 28989,
          running: true,
          session: { state: 'active', profile: 'bea', access: 'play' },
        },
        {
          index: 2,
          name: 'Habitación',
          port: 29089,
          running: false,
          session: { state: 'idle' },
        },
        {
          index: 3,
          name: 'Sala',
          port: 29189,
          running: true,
          session: { state: 'idle' },
        },
      ],
    });
    bridge.setResponse('games', pendingGames());
    const launch = deferred();
    bridge.setHandler('test_game', (op) => {
      launch.op = op;
      return launch.promise;
    });
    const h = await bootReady(bridge);
    const section = await openGames(h);
    const card = gameCard(h.target, 'pending-game');
    await click(h, card.querySelector('.ghead'));
    const panel = gameCard(h.target, 'pending-game').querySelector('[data-test-panel]');
    expect(text(panel)).toContain('La prueba abrirá Pending Game una vez en la consola elegida');
    expect(text(panel)).toContain('dispositivo con Moonlight');
    expect(text(panel)).toContain('Se rechaza si ya hay un juego abierto');
    expect(text(panel)).toContain('perfil está en uso');

    const consoleSelect = field(panel, 'Consola para la prueba').control;
    const consoleOptions = [...consoleSelect.querySelectorAll('option')];
    expect(consoleOptions.find((o) => o.value === '2').disabled).toBe(true);
    expect(text(consoleOptions.find((o) => o.value === '2'))).toContain('apagada');
    expect(consoleOptions.find((o) => o.value === '1').disabled).toBe(false);
    expect(consoleOptions.find((o) => o.value === '3').disabled).toBe(false);

    const profileSelect = field(panel, 'Perfil para la prueba').control;
    const profileOptions = [...profileSelect.querySelectorAll('option')];
    expect(profileOptions.find((o) => o.value === 'alex').disabled).toBe(true);
    expect(text(profileOptions.find((o) => o.value === 'alex'))).toContain('Bea');
    expect(profileOptions.find((o) => o.value === 'bea').disabled).toBe(false);
    expect(profileOptions.find((o) => o.value === 'carla').disabled).toBe(true);

    await h.sync(() => {
      consoleSelect.value = '3';
      consoleSelect.dispatchEvent(new Event('change', { bubbles: true }));
    });
    const profileAfter = field(gameCard(h.target, 'pending-game').querySelector('[data-test-panel]'), 'Perfil para la prueba').control;
    expect([...profileAfter.querySelectorAll('option')].find((o) => o.value === 'alex').disabled).toBe(false);
    expect([...profileAfter.querySelectorAll('option')].find((o) => o.value === 'bea').disabled).toBe(true);
    expect(text([...profileAfter.querySelectorAll('option')].find((o) => o.value === 'bea'))).toContain('TV comedor');
    await h.sync(() => {
      profileAfter.value = 'alex';
      profileAfter.dispatchEvent(new Event('change', { bubbles: true }));
    });

    const testButton = button(gameCard(h.target, 'pending-game'), 'Probar una vez');
    await h.sync(() => {
      testButton.click();
      testButton.click();
    });
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'test_game')).toHaveLength(1);
    expect(launch.op).toMatchObject({ op: 'test_game', console: 3, id: 'pending-game', profile: 'alex' });
    const starting = text(gameCard(h.target, 'pending-game'));
    expect(starting).toContain('Iniciando prueba de Pending Game');
    expect(starting).not.toContain('¿Funcionó?');
    expect(gameCard(h.target, 'pending-game').querySelector('[data-group]')).toBeNull();
    expect(text(section).includes('Pendiente de probar')).toBe(true);

    // The console state shown comes from events/consoles answers, not invented.
    bridge.setResponse('consoles', {
      consoles: [
        {
          index: 3,
          name: 'Sala',
          port: 29189,
          running: true,
          session: {
            state: 'active',
            profile: 'alex',
            access: 'play',
            game: { source: 'local', id: 'pending-game', name: 'Pending Game', state: 'running' },
          },
        },
      ],
    });
    await h.sync(() =>
      bridge.emitEvent({
        type: 'game',
        seq: 60,
        console: 3,
        source: 'local',
        id: 'pending-game',
        state: 'running',
      }),
    );
    await settle(16);
    // Switch section and collapse the card: the attempt is not lost.
    await click(h, navButton(h.target, 'Consolas'));
    await click(h, navButton(h.target, 'Juegos'));
    await settle(16);
    expect(text(gameCard(h.target, 'pending-game'))).toContain('Iniciando prueba de Pending Game');

    launch.resolve({
      console: 3,
      test_launch: { source: 'local', id: 'pending-game', profile: 'alex' },
    });
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const opened = gameCard(h.target, 'pending-game');
    const openedText = text(opened);
    expect(openedText).toContain('Se abrió Pending Game en Sala');
    expect(openedText).toContain('¿Funcionó?');
    expect(openedText).toContain('Estado de la consola:');
    expect(openedText).toContain('Pending Game');
    expect(openedText).not.toContain('Listo: las consolas pueden abrir');

    const result = deferred();
    bridge.setHandler('test_game_result', (op) => {
      result.op = op;
      return result.promise;
    });
    const yes = button(opened, 'Sí, funciona');
    await h.sync(() => {
      yes.click();
      yes.click();
    });
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'test_game_result')).toHaveLength(1);
    expect(result.op).toMatchObject({ op: 'test_game_result', id: 'pending-game', worked: true });
    expect(text(gameCard(h.target, 'pending-game'))).not.toContain('Listo: las consolas pueden abrir');

    bridge.setResponse('games', {
      games: [
        localGame({
          id: 'pending-game',
          name: 'Pending Game',
          state: 'ready',
          dir: '/home/ana/Juegos/Pending Game',
          exe: 'Pending.exe',
          proton: 'GE-Proton11-14',
        }),
      ],
    });
    result.resolve({ game: { id: 'pending-game', name: 'Pending Game', state: 'ready', reason: null } });
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const readyCard = gameCard(h.target, 'pending-game');
    expect(text(readyCard)).toContain('Listo: las consolas pueden abrir Pending Game');
    expect(section.querySelector('[data-group="ready"]')).toBeTruthy();
  });

  it('keeps a pending game pending with the reason when the answer is No', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', pendingGames());
    bridge.setHandler('test_game', () =>
      Promise.resolve({
        console: 1,
        test_launch: { source: 'local', id: 'pending-game', profile: 'alex' },
      }),
    );
    bridge.setHandler('test_game_result', (op) => {
      const reason = op.reason || 'the test launch did not work';
      bridge.setResponse('games', {
        games: [
          localGame({
            id: op.id,
            name: 'Pending Game',
            state: 'pending',
            reason,
            dir: '/home/ana/Juegos/Pending Game',
            exe: 'Pending.exe',
          }),
        ],
      });
      return Promise.resolve({
        game: { id: op.id, name: 'Pending Game', state: 'pending', reason },
      });
    });
    const h = await bootReady(bridge);
    await openGames(h);
    const card = gameCard(h.target, 'pending-game');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'pending-game'), 'Probar una vez'));
    await settle(16);
    const panel = gameCard(h.target, 'pending-game').querySelector('[data-test-panel]');
    const reasonInput = field(panel, 'Motivo si no funcionó (opcional)').control;
    const longReason = 'x'.repeat(600);
    expect(reasonInput.getAttribute('maxlength')).toBe('512');
    await setValue(h, reasonInput, longReason);
    await click(h, button(panel, 'No'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const result = bridge.requests.filter((r) => r.op === 'test_game_result').at(-1);
    expect(result).toMatchObject({ id: 'pending-game', worked: false, reason: longReason.slice(0, 512) });
    const updated = gameCard(h.target, 'pending-game');
    expect(text(updated)).toContain(longReason.slice(0, 100));
    expect(text(updated)).toContain('sigue pendiente');
    expect(gamesSection(h.target).querySelector('[data-group="ready"]')).toBeFalsy();
    expect(button(updated, 'Probar de nuevo')).toBeTruthy();
  });

  it('shows failed launch and refused result truthfully with Probar de nuevo', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', pendingGames());
    let launchFailure = {
      code: 'game_running',
      message: 'game steam:332310 is already running; close it first',
      status: 409,
    };
    bridge.setHandler('test_game', () => Promise.reject(launchFailure));
    const h = await bootReady(bridge);
    await openGames(h);
    let card = gameCard(h.target, 'pending-game');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'pending-game'), 'Probar una vez'));
    await settle(16);
    card = gameCard(h.target, 'pending-game');
    expect(text(card)).toContain('Hay un juego abierto en la consola');
    expect(text(card)).toContain('Código: game_running');
    expect(text(card)).toContain('game steam:332310 is already running');
    expect(button(card, 'Probar de nuevo')).toBeTruthy();
    expect(text(card)).not.toContain('¿Funcionó?');

    launchFailure = null;
    bridge.setHandler('test_game', () =>
      Promise.resolve({
        console: 1,
        test_launch: { source: 'local', id: 'pending-game', profile: 'alex' },
      }),
    );
    bridge.setFailure('test_game_result', {
      code: 'test_not_started',
      message: "game 'pending-game' has no test launch to report for its current definition; run 'ocd game test' first",
      status: 409,
    });
    await click(h, button(card, 'Probar de nuevo'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    await click(h, button(gameCard(h.target, 'pending-game'), 'Sí, funciona'));
    await settle(16);
    const after = text(gameCard(h.target, 'pending-game'));
    expect(after).toContain('test_not_started');
    expect(after).toContain('no tiene constancia');
    expect(after).toContain('Probar de nuevo');
    expect(gamesSection(h.target).querySelector('[data-group="ready"]')).toBeFalsy();
  });

  it('marks an attempt unknown on disconnect or daemon restart and never claims success', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', pendingGames());
    const start = deferred();
    bridge.setHandler('test_game', () => start.promise);
    const h = await bootReady(bridge);
    await openGames(h);
    let card = gameCard(h.target, 'pending-game');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'pending-game'), 'Probar una vez'));
    await settle();
    await h.sync(() => bridge.emitConnection('stopped'));
    await settle();
    card = gameCard(h.target, 'pending-game');
    expect(text(card)).toContain('No se sabe si la prueba funcionó');
    expect(text(card)).toContain('no se da por buena');
    expect(text(card)).not.toContain('¿Funcionó?');
    start.resolve({ console: 1, test_launch: { source: 'local', id: 'pending-game', profile: 'alex' } });
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    expect(text(gameCard(h.target, 'pending-game'))).toContain('No se sabe si la prueba funcionó');
    expect(text(gameCard(h.target, 'pending-game'))).not.toContain('¿Funcionó?');
    expect(gamesSection(h.target).querySelector('[data-group="ready"]')).toBeFalsy();

    await h.sync(() => bridge.emitConnection('ready'));
    await settle(16);
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const second = deferred();
    bridge.setHandler('test_game', () => second.promise);
    await click(h, button(gameCard(h.target, 'pending-game'), 'Probar de nuevo'));
    await settle();
    second.resolve({ console: 1, test_launch: { source: 'local', id: 'pending-game', profile: 'alex' } });
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    expect(text(gameCard(h.target, 'pending-game'))).toContain('¿Funcionó?');
    await h.sync(() => bridge.emitEvent({ type: 'resync', reason: 'reconnected' }));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    expect(text(gameCard(h.target, 'pending-game'))).toContain('No se sabe si la prueba funcionó');
    expect(text(gameCard(h.target, 'pending-game'))).not.toContain('¿Funcionó?');
  });

  it('shows a test launched elsewhere only when the API reports it, and never invents one', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', {
      consoles: [
        {
          index: 1,
          name: 'TV comedor',
          port: 28989,
          running: true,
          session: {
            state: 'active',
            profile: 'alex',
            access: 'play',
            game: {
              source: 'local',
              id: 'pending-game',
              name: 'Pending Game',
              state: 'running',
            },
          },
        },
      ],
    });
    bridge.setResponse('games', pendingGames());
    bridge.setHandler('test_game_result', (op) => {
      bridge.setResponse('games', {
        games: [localGame({ id: op.id, name: 'Pending Game', state: 'ready' })],
      });
      return Promise.resolve({ game: { id: op.id, name: 'Pending Game', state: 'ready' } });
    });
    const h = await bootReady(bridge);
    const section = await openGames(h);
    let card = gameCard(h.target, 'pending-game');
    await click(h, card.querySelector('.ghead'));
    let view = text(gameCard(h.target, 'pending-game'));
    expect(view).toContain('Prueba en marcha de Pending Game');
    expect(view).toContain('abierto en TV comedor');
    expect(view).toContain('fuera de esta ventana');
    expect(bridge.requests.filter((r) => r.op === 'test_game')).toHaveLength(0);
    expect(bridge.requests.filter((r) => r.op === 'test_game_result')).toHaveLength(0);

    bridge.setResponse('consoles', CONSOLES);
    await h.sync(() => bridge.emitEvent({ type: 'game', seq: 70, console: 1, source: 'local', id: 'pending-game', state: 'ended' }));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    view = text(gameCard(h.target, 'pending-game'));
    expect(view).not.toContain('Prueba en marcha');
    expect(view).not.toContain('¿Funcionó?');
    expect(text(section)).not.toContain('Prueba en marcha');
  });
});

describe('editing and removing confirmed games', () => {
  it('warns before editing a confirmed game that it goes back to pending and edits without from', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        localGame({
          id: 'ready-game',
          name: 'Ready Game',
          state: 'ready',
          dir: '/home/ana/Juegos/Ready Game',
          exe: 'Ready.exe',
          proton: 'Proton - Experimental',
        }),
      ],
    });
    bridge.setHandler('confirm_game', (op) => {
      bridge.setResponse('games', {
        games: [
          localGame({
            id: op.id,
            name: op.name,
            state: 'pending',
            dir: op.dir,
            exe: op.exe,
            proton: op.proton,
          }),
        ],
      });
      return Promise.resolve({ game: { id: op.id, name: op.name, state: 'pending' } });
    });
    const h = await bootReady(bridge);
    await openGames(h);
    const card = gameCard(h.target, 'ready-game');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'ready-game'), 'Editar datos y volver a probar'));
    const form = gameCard(h.target, 'ready-game').querySelector('[data-game-form]');
    expect(text(form)).toContain('volverá a quedar pendiente');
    expect(text(form)).toContain('las consolas dejarán de verlo');
    const name = field(form, 'Nombre del juego').control;
    await setValue(h, name, 'Edited Ready');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const op = bridge.requests.find((r) => r.op === 'confirm_game');
    expect(op).toMatchObject({ op: 'confirm_game', id: 'ready-game', name: 'Edited Ready' });
    expect(op.from).toBeUndefined();
    expect(text(gameCard(h.target, 'ready-game'))).toContain('Pendiente de probar');
  });

  it('removes with confirmation bound to live facts and says what is not deleted', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        localGame({
          id: 'ready-game',
          name: 'Ready Game',
          state: 'ready',
          dir: '/home/ana/Juegos/Ready Game',
          exe: 'Ready.exe',
        }),
      ],
    });
    const remove = deferred();
    bridge.setHandler('remove_game', (op) => {
      remove.op = op;
      return remove.promise;
    });
    const h = await bootReady(bridge);
    await openGames(h);
    const card = gameCard(h.target, 'ready-game');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'ready-game'), 'Quitar de la lista'));
    let dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('Ready Game');
    expect(text(dialog)).toContain('no borra el juego ni tus partidas');
    expect(text(dialog)).toContain('configuración');
    expect(bridge.requests.filter((r) => r.op === 'remove_game')).toHaveLength(0);
    await click(h, button(dialog, 'Cancelar'));
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'remove_game')).toHaveLength(0);

    await click(h, button(gameCard(h.target, 'ready-game'), 'Quitar de la lista'));
    dialog = h.target.querySelector('[role="dialog"]');
    await h.sync(() => {
      bridge.setResponse('games', {
        games: [
          localGame({
            id: 'ready-game',
            name: 'Ready Game changed',
            state: 'ready',
            dir: '/home/ana/Juegos/Ready Game',
            exe: 'Ready.exe',
          }),
        ],
      });
      bridge.emitEvent({ type: 'games_changed', seq: 80, source: 'local' });
    });
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'remove_game')).toHaveLength(0);

    await click(h, button(gameCard(h.target, 'ready-game'), 'Quitar de la lista'));
    dialog = h.target.querySelector('[role="dialog"]');
    await h.sync(() => {
      const accept = button(dialog, 'Sí, quitar de la lista');
      accept.click();
      accept.click();
    });
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'remove_game')).toHaveLength(1);
    expect(remove.op).toMatchObject({ op: 'remove_game', id: 'ready-game' });
    bridge.setResponse('games', { games: [] });
    remove.resolve({ removed: { id: 'ready-game' } });
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    expect(gameCard(h.target, 'ready-game')).toBeNull();
    expect(text(gamesSection(h.target))).toContain('No hay juegos añadidos a mano');
  });

  it('closes a removal dialog when the connection drops and never sends', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [localGame({ id: 'ready-game', name: 'Ready Game', state: 'ready' })],
    });
    const h = await bootReady(bridge);
    await openGames(h);
    const card = gameCard(h.target, 'ready-game');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'ready-game'), 'Quitar de la lista'));
    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();
    await h.sync(() => bridge.emitConnection('stopped'));
    await settle();
    expect(h.target.querySelector('[role="dialog"]')).toBeFalsy();
    expect(bridge.requests.filter((r) => r.op === 'remove_game')).toHaveLength(0);
  });

  it('blocks a stale form and closes it when its entry changes or disappears', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        localGame({
          id: 'ready-game',
          name: 'Ready Game',
          state: 'ready',
          dir: '/home/ana/Juegos/Ready Game',
          exe: 'Ready.exe',
        }),
        localGame({
          id: 'pending-game',
          name: 'Pending Game',
          detected: true,
          state: 'pending',
          dir: '/home/ana/Juegos/Pending Game',
          exe: 'Pending.exe',
          args: [],
          launch_options: '',
        }),
      ],
    });
    bridge.setHandler('confirm_game', () => Promise.resolve({ game: { id: 'ready-game', state: 'pending' } }));
    const h = await bootReady(bridge);
    await openGames(h);
    let card = gameCard(h.target, 'ready-game');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'ready-game'), 'Editar datos y volver a probar'));
    const form = () => gameCard(h.target, 'ready-game').querySelector('[data-game-form]');
    expect(form()).toBeTruthy();

    await useGames(h, bridge, [
      localGame({
        id: 'ready-game',
        name: 'Changed Elsewhere',
        state: 'pending',
        dir: '/home/ana/Juegos/Ready Game',
        exe: 'Ready.exe',
      }),
    ]);
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const stale = gameCard(h.target, 'ready-game').querySelector('[data-game-form]');
    expect(text(stale)).toContain('cambió');
    expect(button(stale, 'Guardar y volver a probar')?.disabled).toBe(true);
    await h.sync(() => button(stale, 'Guardar y volver a probar')?.click());
    await settle();
    expect(bridge.requests.filter((r) => r.op === 'confirm_game')).toHaveLength(0);

    await useGames(h, bridge, [
      localGame({
        id: 'pending-game',
        name: 'Pending Game',
        detected: true,
        state: 'pending',
        dir: '/home/ana/Juegos/Pending Game',
        exe: 'Pending.exe',
        args: [],
        launch_options: '',
      }),
    ]);
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    card = gameCard(h.target, 'pending-game');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'pending-game'), 'Confirmar datos'));
    expect(gameCard(h.target, 'pending-game').querySelector('[data-game-form]')).toBeTruthy();
    await useGames(h, bridge, []);
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    expect(gameCard(h.target, 'pending-game')).toBeNull();
    expect(bridge.requests.filter((r) => r.op === 'confirm_game')).toHaveLength(0);
  });
});

describe('games view id safety and remove errors', () => {
  it('does not use ids from outside to index plain objects', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        localGame({ id: 'constructor', name: 'Constructor Game', state: 'pending' }),
        localGame({ id: '__proto__', name: 'Proto Game', state: 'ready' }),
      ],
    });
    const h = await bootReady(bridge);
    const section = await openGames(h);
    expect(text(section)).toContain('Constructor Game');
    const card = gameCard(h.target, 'constructor');
    await click(h, card.querySelector('.ghead'));
    expect(text(gameCard(h.target, 'constructor'))).toContain('Pendiente de probar');
    expect(text(section)).toContain('Proto Game');
  });

  it('shows config_in_use when removing is refused and keeps the card', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [localGame({ id: 'ready-game', name: 'Ready Game', state: 'ready' })],
    });
    bridge.setFailure('remove_game', {
      code: 'config_in_use',
      message: "game 'ready-game' dir is mounted in running console 1",
      status: 409,
    });
    const h = await bootReady(bridge);
    await openGames(h);
    const card = gameCard(h.target, 'ready-game');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'ready-game'), 'Quitar de la lista'));
    const dialog = h.target.querySelector('[role="dialog"]');
    await click(h, button(dialog, 'Sí, quitar de la lista'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const view = text(gameCard(h.target, 'ready-game'));
    expect(view).toContain('No se puede quitar el juego ahora');
    expect(view).toContain('Código: config_in_use');
    expect(view).toContain('no se quitó nada');
    expect(gameCard(h.target, 'ready-game')).toBeTruthy();
  });
});

describe('editing configured games with arguments and conhost (T7 adjustments)', () => {
  function configured(overrides = {}) {
    return localGame({
      id: 'configured',
      name: 'Configured Game',
      state: 'ready',
      dir: '/home/ana/Juegos/Configured',
      exe: 'Configured.exe',
      proton: 'GE-Proton11-14',
      args: ['--windowed', 'arg with spaces'],
      no_conhost: true,
      ...overrides,
    });
  }

  it('prefills known arguments and no_conhost and sends edit true for edits only', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        configured(),
        localGame({
          id: 'configured-pending',
          name: 'Configured Pending',
          state: 'pending',
          dir: '/home/ana/Juegos/Configured Pending',
          exe: 'Pending.exe',
          proton: 'Proton - Experimental',
          args: [],
          no_conhost: false,
        }),
        localGame({
          id: 'det-plain',
          name: 'Detected Plain',
          detected: true,
          state: 'pending',
          args: ['--flag'],
          launch_options: '--flag',
        }),
      ],
    });
    bridge.setHandler('confirm_game', (op) => {
      const baseGames = [
        configured(),
        localGame({
          id: 'configured-pending',
          name: 'Configured Pending',
          state: 'pending',
          dir: '/home/ana/Juegos/Configured Pending',
          exe: 'Pending.exe',
          proton: 'Proton - Experimental',
          args: [],
          no_conhost: false,
        }),
        localGame({
          id: 'det-plain',
          name: 'Detected Plain',
          detected: true,
          state: 'pending',
          args: ['--flag'],
          launch_options: '--flag',
        }),
      ];
      bridge.setResponse('games', {
        games: baseGames.map((game) =>
          game.id === op.id
            ? configured({
                id: op.id,
                name: op.name,
                state: 'pending',
                args: op.args,
                no_conhost: op.no_conhost,
                dir: op.dir,
                exe: op.exe,
                proton: op.proton,
              })
            : game,
        ).filter((game) => !(game.detected === true && op.from === game.id)),
      });
      return Promise.resolve({ game: { id: op.id, name: op.name, state: 'pending' } });
    });
    const h = await bootReady(bridge);
    await openGames(h);

    const opened = await openGameCard(h, 'configured', 'Editar datos y volver a probar');
    await click(h, opened.action);
    const form = gameCard(h.target, 'configured').querySelector('[data-game-form]');
    expect(text(form)).toContain('volverá a quedar pendiente');
    expect(text(form)).toContain('las consolas dejarán de verlo');
    expect(text(form)).not.toContain('no devuelve los argumentos actuales');
    expect(argControls(form).map((el) => el.value)).toEqual(['--windowed', 'arg with spaces']);
    const conhost = form.querySelector('input[name="no_conhost"]');
    expect(conhost).toBeTruthy();
    expect(conhost.checked).toBe(true);
    await setValue(h, field(form, 'Nombre del juego').control, 'Edited Configured');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const op = bridge.requests.find((r) => r.op === 'confirm_game');
    expect(op).toMatchObject({
      op: 'confirm_game',
      id: 'configured',
      name: 'Edited Configured',
      edit: true,
    });
    expect(op.args).toBeUndefined();
    expect(op.proton).toBeUndefined();
    expect(op.from).toBeUndefined();
    expect(op.no_conhost).toBeUndefined();
    expect(text(gameCard(h.target, 'configured'))).toContain('Pendiente de probar');

    const pendingOpened = await openGameCard(h, 'configured-pending', 'Editar datos');
    await click(h, pendingOpened.action);
    const pendingForm = gameCard(h.target, 'configured-pending').querySelector('[data-game-form]');
    expect(pendingForm.querySelector('input[name="no_conhost"]').checked).toBe(false);
    expect(argControls(pendingForm)).toHaveLength(0);
    await click(h, button(pendingForm, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const calls = bridge.requests.filter((r) => r.op === 'confirm_game');
    expect(calls).toHaveLength(2);
    expect(calls[1]).toMatchObject({
      op: 'confirm_game',
      id: 'configured-pending',
      edit: true,
    });
    expect(calls[1].args).toBeUndefined();
    expect(calls[1].proton).toBeUndefined();

    bridge.clearRequests();
    const confirmOpened = await openGameCard(h, 'det-plain', 'Confirmar datos');
    await click(h, confirmOpened.action);
    const confirmForm = gameCard(h.target, 'det-plain').querySelector('[data-game-form]');
    await click(h, button(confirmForm, 'Confirmar juego'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const confirmed = bridge.requests.find((r) => r.op === 'confirm_game');
    expect(confirmed.from).toBe('det-plain');
    expect(confirmed.edit).toBeUndefined();
  });

  it('keeps a ready game ready when nothing changes and shows the daemon warning', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [configured()] });
    bridge.setHandler('confirm_game', () =>
      Promise.resolve({
        game: { id: 'configured', name: 'Configured Game', state: 'ready' },
        warning: "the detected shortcut's launch options were not carried: %command% is not supported",
      }),
    );
    const h = await bootReady(bridge);
    await openGames(h);
    const opened = await openGameCard(h, 'configured', 'Editar datos y volver a probar');
    await click(h, opened.action);
    const form = gameCard(h.target, 'configured').querySelector('[data-game-form]');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const view = text(gameCard(h.target, 'configured'));
    expect(view).toContain('Listo: las consolas pueden abrir');
    expect(view).not.toContain('Pendiente de probar');
    expect(view).toContain('Aviso del servicio');
    expect(view).toContain('texto de ocd, en inglés');
    expect(view).toContain("launch options were not carried");
  });

  it('keeps the unknown-arguments notice and omits absent fields with an older daemon', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        localGame({
          id: 'legacy-ready',
          name: 'Legacy Ready',
          state: 'ready',
        }),
      ],
    });
    bridge.setHandler('confirm_game', () =>
      Promise.resolve({ game: { id: 'legacy-ready', name: 'Legacy Ready', state: 'pending' } }),
    );
    const h = await bootReady(bridge);
    await openGames(h);
    const opened = await openGameCard(h, 'legacy-ready', 'Editar datos y volver a probar');
    await click(h, opened.action);
    const form = gameCard(h.target, 'legacy-ready').querySelector('[data-game-form]');
    expect(text(form)).toContain('no devuelve los argumentos actuales');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    const op = bridge.requests.find((r) => r.op === 'confirm_game');
    expect(op).toMatchObject({ op: 'confirm_game', id: 'legacy-ready', edit: true });
    expect(op.args).toBeUndefined();
    expect(op.no_conhost).toBeUndefined();
    expect(op.proton).toBeUndefined();
  });

  it('shows the daemon reason for an edit refused because the game is open or being tested', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [configured()] });
    bridge.setFailure('confirm_game', {
      code: 'config_in_use',
      message: "game 'configured' is open on console 1; close it before editing",
      status: 409,
    });
    const h = await bootReady(bridge);
    await openGames(h);
    const opened = await openGameCard(h, 'configured', 'Editar datos y volver a probar');
    await click(h, opened.action);
    const form = () => gameCard(h.target, 'configured').querySelector('[data-game-form]');
    await click(h, button(form(), 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    const view = text(form());
    expect(view).toContain('config_in_use');
    expect(view).toContain('is open on console 1');
    expect(gameCard(h.target, 'configured')).toBeTruthy();
  });

  it('labels daemon reasons as from ocd and uses a neutral origin unless the API says it', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        configured({ id: 'plain-local' }),
        configured({
          id: 'linked-local',
          linked_shortcut: 'det-origin',
        }),
        localGame({
          id: 'det-pending',
          name: 'Detected Pending',
          detected: true,
          reason: 'Steam launch options are imported as game arguments; review them before playing',
          args: [],
          launch_options: '',
        }),
        localGame({
          id: 'missing-game',
          name: 'Missing Game',
          state: 'unavailable',
          reason: "game folder does not exist: '/home/ana/Juegos/gone'",
        }),
      ],
    });
    const h = await bootReady(bridge);
    await openGames(h);
    await openGameCard(h, 'plain-local');
    expect(text(gameCard(h.target, 'plain-local'))).toContain('Juego local');
    expect(text(gameCard(h.target, 'plain-local'))).not.toContain('Añadido a mano');

    await openGameCard(h, 'linked-local');
    expect(text(gameCard(h.target, 'linked-local'))).toContain('Acceso directo de Steam');

    await openGameCard(h, 'det-pending');
    const detected = text(gameCard(h.target, 'det-pending'));
    expect(detected).toContain('Aviso de detección');
    expect(detected).toContain('texto de ocd, en inglés');
    expect(detected).toContain('Steam launch options are imported');

    await openGameCard(h, 'missing-game');
    const unavailable = text(gameCard(h.target, 'missing-game'));
    expect(unavailable).toContain('Motivo');
    expect(unavailable).toContain('texto de ocd, en inglés');
    expect(unavailable).toContain("game folder does not exist");
  });
});

describe('configured Proton defaults (proton_default)', () => {
  function gameWithProton(overrides = {}) {
    return localGame({
      id: 'default-proton',
      name: 'Default Proton',
      state: 'ready',
      dir: '/home/ana/Juegos/Default Proton',
      exe: 'Default.exe',
      proton: 'Proton - Experimental',
      args: [],
      no_conhost: false,
      ...overrides,
    });
  }

  it('shows the PC default on the card and leaves the edit field empty with today default hint', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [gameWithProton({ proton_default: true })] });
    bridge.setHandler('confirm_game', (op) =>
      Promise.resolve({ game: { id: op.id, name: op.name, state: 'pending' } }),
    );
    const h = await bootReady(bridge);
    await openGames(h);
    const opened = await openGameCard(h, 'default-proton', 'Editar datos y volver a probar');
    expect(text(opened.card)).toContain('Proton por defecto del PC (Proton - Experimental)');
    await click(h, opened.action);
    const form = gameCard(h.target, 'default-proton').querySelector('[data-game-form]');
    expect(field(form, 'Proton').control.value).toBe('');
    expect(text(form)).toContain('Por defecto del PC: Proton - Experimental');
    await setValue(h, field(form, 'Nombre del juego').control, 'Default Proton Edited');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const op = bridge.requests.find((r) => r.op === 'confirm_game');
    expect(op).toMatchObject({
      op: 'confirm_game',
      id: 'default-proton',
      name: 'Default Proton Edited',
      edit: true,
    });
    expect(op.proton).toBeUndefined();
  });

  it('keeps pinned and old-daemon values as today and sends a Proton typed over the PC default', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        gameWithProton({ proton_default: true }),
        gameWithProton({
          id: 'pinned-proton',
          name: 'Pinned Proton',
          proton: 'GE-Proton11-14',
          proton_default: false,
        }),
        gameWithProton({
          id: 'legacy-proton',
          name: 'Legacy Proton',
          proton: 'GE-Proton11-14',
        }),
      ],
    });
    bridge.setHandler('confirm_game', (op) =>
      Promise.resolve({ game: { id: op.id, name: op.name, state: 'pending' } }),
    );
    const h = await bootReady(bridge);
    await openGames(h);

    const pinnedOpened = await openGameCard(h, 'pinned-proton', 'Editar datos y volver a probar');
    const pinnedCard = text(pinnedOpened.card);
    expect(pinnedCard).toContain('GE-Proton11-14');
    expect(pinnedCard).not.toContain('Proton por defecto del PC');
    await click(h, pinnedOpened.action);
    let form = gameCard(h.target, 'pinned-proton').querySelector('[data-game-form]');
    expect(field(form, 'Proton').control.value).toBe('GE-Proton11-14');
    expect(text(form)).not.toContain('Por defecto del PC:');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const pinnedOp = bridge.requests.find(
      (r) => r.op === 'confirm_game' && r.id === 'pinned-proton',
    );
    expect(pinnedOp).toMatchObject({ op: 'confirm_game', id: 'pinned-proton', edit: true });
    expect(pinnedOp.proton).toBeUndefined();

    const legacyOpened = await openGameCard(h, 'legacy-proton', 'Editar datos y volver a probar');
    expect(text(legacyOpened.card)).toContain('GE-Proton11-14');
    expect(text(legacyOpened.card)).not.toContain('Proton por defecto del PC');
    await click(h, legacyOpened.action);
    form = gameCard(h.target, 'legacy-proton').querySelector('[data-game-form]');
    expect(field(form, 'Proton').control.value).toBe('GE-Proton11-14');
    expect(text(form)).not.toContain('Por defecto del PC:');
    await click(h, button(form, 'Cancelar'));
    await settle();

    const defaultOpened = await openGameCard(h, 'default-proton', 'Editar datos y volver a probar');
    await click(h, defaultOpened.action);
    form = gameCard(h.target, 'default-proton').querySelector('[data-game-form]');
    expect(field(form, 'Proton').control.value).toBe('');
    await setValue(h, field(form, 'Proton').control, 'GE-Proton11-14');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const typedOp = bridge.requests.find(
      (r) => r.op === 'confirm_game' && r.id === 'default-proton',
    );
    expect(typedOp).toMatchObject({
      op: 'confirm_game',
      id: 'default-proton',
      edit: true,
      proton: 'GE-Proton11-14',
    });
  });

  it('marks Proton touched on typing, clearing and paste and keeps an untouched Proton on edit', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        gameWithProton({ id: 'typed-proton', name: 'Typed Proton' }),
        gameWithProton({ id: 'cleared-proton', name: 'Cleared Proton' }),
        gameWithProton({ id: 'pasted-proton', name: 'Pasted Proton' }),
        gameWithProton({ id: 'untouched-proton', name: 'Untouched Proton' }),
      ],
    });
    bridge.setHandler('confirm_game', (op) =>
      Promise.resolve({ game: { id: op.id, name: op.name, state: 'pending' } }),
    );
    const h = await bootReady(bridge);
    await openGames(h);

    async function edit(id) {
      const opened = await openGameCard(h, id, 'Editar datos y volver a probar');
      await click(h, opened.action);
      const form = gameCard(h.target, id).querySelector('[data-game-form]');
      return { form, proton: field(form, 'Proton').control };
    }
    async function save(form) {
      await click(h, button(form, 'Guardar y volver a probar'));
      await settle(16);
      await h.sync(() => {});
      await settle(16);
    }

    let current = await edit('typed-proton');
    await setValue(h, current.proton, 'Proton - Experimental');
    await save(current.form);
    let op = bridge.requests.find((r) => r.op === 'confirm_game' && r.id === 'typed-proton');
    expect(op).toMatchObject({ edit: true, proton: 'Proton - Experimental' });

    current = await edit('cleared-proton');
    await setValue(h, current.proton, '');
    await save(current.form);
    op = bridge.requests.find((r) => r.op === 'confirm_game' && r.id === 'cleared-proton');
    expect(op).toMatchObject({ edit: true, proton: '' });

    current = await edit('pasted-proton');
    await h.sync(() => {
      current.proton.dispatchEvent(new Event('paste', { bubbles: true }));
      current.proton.value = 'GE-Proton10-1';
      current.proton.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await save(current.form);
    op = bridge.requests.find((r) => r.op === 'confirm_game' && r.id === 'pasted-proton');
    expect(op).toMatchObject({ edit: true, proton: 'GE-Proton10-1' });

    current = await edit('untouched-proton');
    await setValue(h, field(current.form, 'Nombre del juego').control, 'Untouched Proton Edited');
    await save(current.form);
    op = bridge.requests.find((r) => r.op === 'confirm_game' && r.id === 'untouched-proton');
    expect(op).toMatchObject({ edit: true, name: 'Untouched Proton Edited' });
    expect(op.proton).toBeUndefined();
  });

  it('shows the PC default for a detected entry and omits its untouched Proton on first confirmation', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        localGame({
          id: 'det-default',
          name: 'Detected Default',
          detected: true,
          state: 'pending',
          dir: '/home/ana/Juegos/Detected Default',
          exe: 'Detected.exe',
          proton: 'Proton - Experimental',
          proton_default: true,
          args: [],
          launch_options: '',
        }),
      ],
    });
    bridge.setHandler('confirm_game', (op) =>
      Promise.resolve({ game: { id: op.id, name: op.name, state: 'pending' } }),
    );
    const h = await bootReady(bridge);
    await openGames(h);
    const opened = await openGameCard(h, 'det-default', 'Confirmar datos');
    expect(text(opened.card)).toContain('Proton por defecto del PC (Proton - Experimental)');
    await click(h, opened.action);
    const form = gameCard(h.target, 'det-default').querySelector('[data-game-form]');
    expect(field(form, 'Proton').control.value).toBe('');
    expect(text(form)).toContain('Por defecto del PC: Proton - Experimental');
    await click(h, button(form, 'Confirmar juego'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const op = bridge.requests.find((r) => r.op === 'confirm_game');
    expect(op).toMatchObject({
      op: 'confirm_game',
      id: 'det-default',
      from: 'det-default',
    });
    expect(op.proton).toBeUndefined();
    expect(op.edit).toBeUndefined();
  });

  it('omits an untouched Proton for a detected pinned entry and sends a typed one over the PC default', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [
        localGame({
          id: 'det-pinned',
          name: 'Detected Pinned',
          detected: true,
          state: 'pending',
          dir: '/home/ana/Juegos/Detected Pinned',
          exe: 'Pinned.exe',
          proton: 'GE-Proton11-14',
          proton_default: false,
          args: [],
          launch_options: '',
        }),
        localGame({
          id: 'det-typed',
          name: 'Detected Typed',
          detected: true,
          state: 'pending',
          dir: '/home/ana/Juegos/Detected Typed',
          exe: 'Typed.exe',
          proton: 'Proton - Experimental',
          proton_default: true,
          args: [],
          launch_options: '',
        }),
      ],
    });
    bridge.setHandler('confirm_game', (op) =>
      Promise.resolve({ game: { id: op.id, name: op.name, state: 'pending' } }),
    );
    const h = await bootReady(bridge);
    await openGames(h);

    const pinnedOpened = await openGameCard(h, 'det-pinned', 'Confirmar datos');
    expect(text(pinnedOpened.card)).toContain('GE-Proton11-14');
    expect(text(pinnedOpened.card)).not.toContain('Proton por defecto del PC');
    await click(h, pinnedOpened.action);
    let form = gameCard(h.target, 'det-pinned').querySelector('[data-game-form]');
    expect(field(form, 'Proton').control.value).toBe('GE-Proton11-14');
    expect(text(form)).not.toContain('Por defecto del PC:');
    await click(h, button(form, 'Confirmar juego'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const pinnedOp = bridge.requests.find(
      (r) => r.op === 'confirm_game' && r.id === 'det-pinned',
    );
    expect(pinnedOp).toMatchObject({ op: 'confirm_game', id: 'det-pinned', from: 'det-pinned' });
    expect(pinnedOp.proton).toBeUndefined();

    const typedOpened = await openGameCard(h, 'det-typed', 'Confirmar datos');
    await click(h, typedOpened.action);
    form = gameCard(h.target, 'det-typed').querySelector('[data-game-form]');
    expect(field(form, 'Proton').control.value).toBe('');
    await setValue(h, field(form, 'Proton').control, 'GE-Proton11-14');
    await click(h, button(form, 'Confirmar juego'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const typedOp = bridge.requests.find(
      (r) => r.op === 'confirm_game' && r.id === 'det-typed',
    );
    expect(typedOp).toMatchObject({
      op: 'confirm_game',
      id: 'det-typed',
      from: 'det-typed',
      proton: 'GE-Proton11-14',
    });
  });
});

describe('games review fixes', () => {
  async function finish(h) {
    await settle(16);
    await h.sync(() => {});
    await settle(16);
  }

  it('sends a touched no_conhost for a game that had no boolean value', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES); bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', {
      games: [localGame({ id: 'unknown-conhost', name: 'No Flag', state: 'pending' })],
    });
    bridge.setHandler('confirm_game', (op) =>
      Promise.resolve({ game: { id: op.id, name: op.name, state: 'pending' } }),
    );
    const h = await bootReady(bridge);
    await openGames(h);
    const opened = await openGameCard(h, 'unknown-conhost', 'Editar datos');
    await click(h, opened.action);
    const form = gameCard(h.target, 'unknown-conhost').querySelector('[data-game-form]');
    const conhost = form.querySelector('input[name="no_conhost"]');
    expect([conhost.disabled, conhost.checked]).toEqual([false, false]);
    await h.sync(() => conhost.click());
    await click(h, button(form, 'Guardar y volver a probar'));
    await finish(h);
    const op = bridge.requests.find((r) => r.op === 'confirm_game');
    expect(op).toMatchObject({ op: 'confirm_game', id: 'unknown-conhost', edit: true, no_conhost: true });
  });

  it('drops a stored test result when the game data changes', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES); bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [localGame({ id: 'pending-game', name: 'Pending Game' })] });
    bridge.setHandler('test_game', () =>
      Promise.reject({ code: 'game_running', message: 'busy', status: 409 }),
    );
    const h = await bootReady(bridge);
    await openGames(h);
    await click(h, gameCard(h.target, 'pending-game').querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'pending-game'), 'Probar una vez'));
    await finish(h);
    expect(text(gameCard(h.target, 'pending-game'))).toContain('Hay un juego abierto');
    bridge.setResponse('games', { games: [localGame({ id: 'pending-game', name: 'Renamed Game' })] });
    await h.sync(() => bridge.emitEvent({ type: 'games_changed', seq: 71, source: 'local' }));
    await finish(h);
    const view = text(gameCard(h.target, 'pending-game'));
    expect(view).toContain('Renamed Game');
    expect(view).not.toContain('Hay un juego abierto');
  });

  it('disables the test start with the reason while disconnected', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES); bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [localGame({ id: 'pending-game', name: 'Pending Game' })] });
    const h = await bootReady(bridge);
    await openGames(h);
    await click(h, gameCard(h.target, 'pending-game').querySelector('.ghead'));
    expect(button(gameCard(h.target, 'pending-game'), 'Probar una vez').disabled).toBe(false);
    await h.sync(() => bridge.emitConnection('stopped'));
    await finish(h);
    const panel = gameCard(h.target, 'pending-game');
    expect(button(panel, 'Probar una vez').disabled).toBe(true);
    expect(text(panel)).toContain('conexión');
  });

  it('keeps a successful write when the follow-up refresh rejects', async () => {
    const bridge = makeManualBridge();
    const seen = [], onUnhandled = (err) => seen.push(err);
    process.on('unhandledRejection', onUnhandled);
    try {
      bridge.setHandler('confirm_game', () => Promise.resolve({ game: { id: 'g1', name: 'G', state: 'pending' } }));
      const target = document.createElement('div');
      document.body.appendChild(target);
      const store = {
        refresh: () => Promise.resolve(false),
        refreshFresh: () => Promise.reject(new Error('refresh failed')),
      };
      const app = mount(GamesView, {
        target,
        props: {
          viewState: {
            connection: 'ready', ready: true, resyncSeq: 0, errors: {}, consoles: [], profiles: [],
            games: [localGame({ id: 'g1', name: 'G', state: 'pending' })],
          },
          bridge,
          store,
          announce: () => {},
        },
      });
      cleanup.push(async () => { await unmount(app); target.remove(); });
      await tick();
      const h = { sync: async (fn) => { flushSync(fn); await tick(); } };
      await h.sync(() => target.querySelector('.ghead').click());
      await h.sync(() => button(target, 'Editar datos').click());
      await h.sync(() => button(target, 'Guardar y volver a probar').click());
      await finish(h);
      expect(seen).toEqual([]);
      expect(target.querySelector('[data-game-form]')).toBeNull();
    } finally {
      process.off('unhandledRejection', onUnhandled);
    }
  });
});

describe('whole-app verification fixes for games', () => {
  const game = (x = {}) => ({
    source: 'local',
    id: 'g1',
    name: 'G',
    fully_installed: true,
    state: 'pending',
    reason: null,
    dir: '/g/x',
    exe: 'a.exe',
    proton: 'P',
    args: ['a b', '', '"q"'],
    no_conhost: true,
    ...x,
  });

  function argControls(form) {
    return [...form.querySelectorAll('[data-arg-row] textarea')];
  }

  function pendingGames() {
    return {
      games: [
        game({
          id: 'pending-game',
          name: 'Pending Game',
          detected: false,
          state: 'pending',
          dir: '/home/ana/Juegos/Pending Game',
          exe: 'Pending.exe',
          proton: 'GE-Proton11-14',
        }),
      ],
    };
  }

  it('links a shortcut as an edit with the live fields only, preserving no_conhost and args', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [game()] });
    let calls = 0;
    bridge.setHandler('confirm_game', (op) => {
      calls += 1;
      if (calls === 1) {
        bridge.setResponse('games', { games: [game({ dir: '/g/x' })] });
        return Promise.resolve({
          game: { id: 'g1', name: 'G', state: 'pending' },
          linked_shortcut: null,
          link_hint: {
            shortcuts: [{ id: 's-1', name: 'S' }],
            message: "detected shortcut 's-1' ('S') in the same folder",
          },
        });
      }
      bridge.setResponse('games', {
        games: [game({ dir: '/g/x', linked_shortcut: 's-1' })],
      });
      return Promise.resolve({
        game: { id: 'g1', name: 'G', state: 'pending' },
        linked_shortcut: 's-1',
      });
    });
    const h = await bootReady(bridge);
    await openGames(h);
    const opened = await openGameCard(h, 'g1', 'Editar datos');
    await click(h, opened.action);
    const form = gameCard(h.target, 'g1').querySelector('[data-game-form]');
    await setValue(h, field(form, 'Carpeta del juego en el PC').control, '/g/x/');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const linkButton = button(gameCard(h.target, 'g1'), 'Vincular con S');
    expect(linkButton).toBeTruthy();
    await click(h, linkButton);
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const linkCalls = bridge.requests.filter((r) => r.op === 'confirm_game');
    expect(linkCalls).toHaveLength(2);
    const linkOp = linkCalls[1];
    expect(linkOp).toMatchObject({
      op: 'confirm_game',
      id: 'g1',
      name: 'G',
      dir: '/g/x',
      exe: 'a.exe',
      from: 's-1',
      edit: true,
    });
    expect(linkOp.args).toBeUndefined();
    expect(linkOp.no_conhost).toBeUndefined();
    expect(linkOp.proton).toBeUndefined();
  });

  it('says when the daemon refuses a shortcut link instead of doing nothing', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [game()] });
    let calls = 0;
    bridge.setHandler('confirm_game', () => {
      calls += 1;
      if (calls === 1) {
        bridge.setResponse('games', { games: [game()] });
        return Promise.resolve({
          game: { id: 'g1', name: 'G', state: 'pending' },
          link_hint: {
            shortcuts: [{ id: 's-1', name: 'S' }],
            message: "detected shortcut 's-1' ('S') in the same folder",
          },
        });
      }
      return Promise.reject({
        code: 'invalid_config',
        message: "detected shortcut 's-1' was not found",
        status: 400,
      });
    });
    const h = await bootReady(bridge);
    await openGames(h);
    const opened = await openGameCard(h, 'g1', 'Editar datos');
    await click(h, opened.action);
    const form = gameCard(h.target, 'g1').querySelector('[data-game-form]');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    await click(h, button(gameCard(h.target, 'g1'), 'Vincular con S'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const view = text(gameCard(h.target, 'g1'));
    expect(view).toContain('No se pudo vincular el acceso directo detectado');
    expect(view).toContain('invalid_config');
    expect(view).toContain("detected shortcut 's-1' was not found");
  });

  it('sends an emptied Proton as an explicit empty string and leaves untouched arguments absent', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [game()] });
    bridge.setHandler('confirm_game', (op) =>
      Promise.resolve({ game: { id: op.id, name: op.name, state: 'pending' } }),
    );
    const h = await bootReady(bridge);
    await openGames(h);
    const opened = await openGameCard(h, 'g1', 'Editar datos');
    await click(h, opened.action);
    const form = gameCard(h.target, 'g1').querySelector('[data-game-form]');
    expect(argControls(form).map((el) => el.value)).toEqual(['a b', '', '"q"']);
    await setValue(h, field(form, 'Proton').control, '');
    await setValue(h, field(form, 'Nombre del juego').control, 'G renamed');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const op = bridge.requests.find((r) => r.op === 'confirm_game');
    expect(op).toMatchObject({
      op: 'confirm_game',
      id: 'g1',
      name: 'G renamed',
      edit: true,
      proton: '',
    });
    expect(op.args).toBeUndefined();
  });

  it('round-trips touched arguments exactly, including an empty one and one with a newline', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [game()] });
    bridge.setHandler('confirm_game', (op) =>
      Promise.resolve({ game: { id: op.id, name: op.name, state: 'pending' } }),
    );
    const h = await bootReady(bridge);
    await openGames(h);
    const opened = await openGameCard(h, 'g1', 'Editar datos');
    await click(h, opened.action);
    const form = gameCard(h.target, 'g1').querySelector('[data-game-form]');
    const rows = argControls(form);
    expect(rows).toHaveLength(3);
    await setValue(h, rows[0], 'line 1\nline 2');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const op = bridge.requests.find((r) => r.op === 'confirm_game');
    expect(op.args).toEqual(['line 1\nline 2', '', '"q"']);
  });

  it('sends an empty Proton from the add form too', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [] });
    bridge.setHandler('add_game', (op) =>
      Promise.resolve({ game: { id: op.id, name: op.name, state: 'ready' } }),
    );
    const h = await bootReady(bridge);
    const section = await openGames(h);
    await click(h, button(section, '+ Añadir a mano'));
    const form = section.querySelector('[data-game-form]');
    await setValue(h, field(form, 'Nombre del juego').control, 'New Game');
    await setValue(h, field(form, 'Carpeta del juego en el PC').control, '/g/new');
    await setValue(h, field(form, 'Ejecutable dentro de la carpeta').control, 'new.exe');
    await click(h, button(form, 'Añadir juego'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const op = bridge.requests.find((r) => r.op === 'add_game');
    expect(op.proton).toBe('');
  });

  it('focuses the first field when opening a game form and restores focus on cancel and save', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', { games: [game()] });
    bridge.setHandler('confirm_game', (op) =>
      Promise.resolve({ game: { id: op.id, name: op.name, state: 'pending' } }),
    );
    const h = await bootReady(bridge);
    await openGames(h);
    const opened = await openGameCard(h, 'g1', 'Editar datos');
    let trigger = opened.action;
    trigger.focus();
    await click(h, trigger);
    let form = gameCard(h.target, 'g1').querySelector('[data-game-form]');
    expect(document.activeElement).toBe(field(form, 'Nombre del juego').control);
    await click(h, button(form, 'Cancelar'));
    const afterCancel = document.activeElement;
    const cancelCard = gameCard(h.target, 'g1');
    expect(afterCancel).not.toBe(document.body);
    expect(
      afterCancel === trigger ||
        afterCancel === cancelCard ||
        (afterCancel instanceof Node && cancelCard.contains(afterCancel)),
    ).toBe(true);

    const triggerAfterCancel = button(cancelCard, 'Editar datos');
    expect(triggerAfterCancel).toBeTruthy();
    triggerAfterCancel.focus();
    trigger = triggerAfterCancel;
    await click(h, trigger);
    form = gameCard(h.target, 'g1').querySelector('[data-game-form]');
    await click(h, button(form, 'Guardar y volver a probar'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const card = gameCard(h.target, 'g1');
    const active = document.activeElement;
    expect(active).not.toBe(document.body);
    expect(
      active === trigger ||
        active === card ||
        (active instanceof Node && card.contains(active)),
    ).toBe(true);
  });

  it('stops offering ¿Funcionó? and says the outcome is unknown when the console stops during a test', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', CONSOLES);
    bridge.setResponse('games', pendingGames());
    bridge.setHandler('test_game', () =>
      Promise.resolve({
        console: 1,
        test_launch: { source: 'local', id: 'pending-game', profile: 'alex' },
      }),
    );
    const h = await bootReady(bridge);
    await openGames(h);
    const card = gameCard(h.target, 'pending-game');
    await click(h, card.querySelector('.ghead'));
    await click(h, button(gameCard(h.target, 'pending-game'), 'Probar una vez'));
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    expect(text(gameCard(h.target, 'pending-game'))).toContain('¿Funcionó?');

    const stoppedConsoles = {
      consoles: [
        { index: 1, name: 'TV comedor', port: 28989, running: false, session: { state: 'idle' } },
        CONSOLES.consoles[1],
      ],
    };
    bridge.setResponse('consoles', stoppedConsoles);
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 61,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: PROFILES.profiles,
          consoles: stoppedConsoles.consoles,
        },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const view = text(gameCard(h.target, 'pending-game'));
    expect(view).not.toContain('¿Funcionó?');
    expect(view).not.toContain('Sí, funciona');
    expect(view).toContain('No se sabe si la prueba funcionó');
    expect(view).toContain('probar');
  });

  it('marks an external test unknown and stops offering ¿Funcionó? when its console stops', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('profiles', PROFILES);
    bridge.setResponse('consoles', {
      consoles: [
        {
          index: 1,
          name: 'TV comedor',
          port: 28989,
          running: true,
          session: {
            state: 'active',
            profile: 'alex',
            access: 'play',
            game: { source: 'local', id: 'pending-game', name: 'Pending Game', state: 'running' },
          },
        },
      ],
    });
    bridge.setResponse('games', pendingGames());
    const h = await bootReady(bridge);
    await openGames(h);
    const card = gameCard(h.target, 'pending-game');
    await click(h, card.querySelector('.ghead'));
    expect(text(gameCard(h.target, 'pending-game'))).toMatch(/¿funcionó\?/i);

    const stoppedConsoles = {
      consoles: [
        { index: 1, name: 'TV comedor', port: 28989, running: false, session: { state: 'idle' } },
      ],
    };
    bridge.setResponse('consoles', stoppedConsoles);
    await h.sync(() =>
      bridge.emitEvent({
        type: 'state',
        seq: 62,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: PROFILES.profiles,
          consoles: stoppedConsoles.consoles,
        },
      }),
    );
    await settle(16);
    await h.sync(() => {});
    await settle(16);
    const view = text(gameCard(h.target, 'pending-game'));
    expect(view).not.toMatch(/¿funcionó\?/i);
    expect(view).not.toContain('Sí, funciona');
    expect(view).toContain('No se sabe si la prueba funcionó');
    expect(view).toContain('probar');
  });
});
