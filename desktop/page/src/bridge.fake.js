export const FAKE_BRIDGE_MARKER = 'FAKE_BRIDGE_MARKER';
export const FAKE_CONNECT_MS = 250;

const ALLOWED_OPERATIONS = new Set([
  'status',
  'profiles',
  'profile_saves',
  'import_saves',
  'consoles',
  'start_console',
  'stop_console',
  'recheck_console',
  'pick_profile',
  'release_profile',
  'launch_game',
  'close_game',
  'pairing_requests',
  'pairing_pin',
  'devices',
  'unpair_device',
  'unpair_all',
  'games',
  'game_detail',
  'reload_config',
  'add_profile',
  'add_console',
  'remove_console',
  'add_game',
  'remove_game',
]);

const FAKE_PROFILES = Object.freeze([
  { id: 'alex', name: 'Alex', state: 'free' },
  { id: 'bea', name: 'Bea', state: 'in_use', console: 1, console_name: 'TV comedor' },
]);

const FAKE_CONSOLES = Object.freeze([
  {
    index: 1,
    name: 'TV comedor',
    port: 28989,
    running: true,
    session: {
      state: 'active',
      profile: 'bea',
      access: 'play',
      game: {
        source: 'steam',
        id: '332310',
        name: 'LEGO Worlds',
        state: 'running',
      },
    },
  },
  {
    index: 2,
    name: 'Habitación',
    port: 29089,
    running: false,
    session: { state: 'idle' },
  },
]);

const FAKE_SAVES = Object.freeze([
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
    name: 'Example local game',
    source: 'local',
    id: 'example-local',
    size: 0,
    in_profile: false,
    pc_has_data: false,
  },
]);

const IMPORT_ERROR_MESSAGES = {
  saves_already_present: 'the profile already has saves for this game',
  game_running_on_pc: 'the game is using the PC prefix',
  legacy_profile_layer: 'the profile layer uses the old layout',
  insufficient_space: 'not enough free space to copy the saves',
  profile_in_use: 'the profile is already reserved',
  profile_may_be_in_use: 'the profile may be in use',
  saves_not_found: 'there are no saves for this game on the PC',
  profile_not_found: 'profile not found',
  game_not_found: 'game not found',
  bad_request: "a local game import requires 'from' (the PC prefix directory)",
};

function importFailure(code) {
  const status =
    code === 'insufficient_space'
      ? 507
      : code === 'saves_not_found' || code === 'profile_not_found' || code === 'game_not_found'
        ? 404
        : code === 'bad_request'
          ? 400
          : 409;
  return {
    code,
    message: IMPORT_ERROR_MESSAGES[code] || `daemon rejected the import with ${code}`,
    status,
  };
}

const FAKE_GAMES = Object.freeze([
  {
    source: 'steam',
    id: '332310',
    name: 'LEGO Worlds',
    fully_installed: true,
    state: 'ready',
    reason: null,
  },
  {
    source: 'local',
    id: 'example-local',
    name: 'Example local game',
    fully_installed: true,
    state: 'ready',
    reason: null,
  },
]);

const CONNECTIONS = ['connecting', 'ready', 'rebuilding', 'stopped'];

function profileIdError(id, field) {
  if (typeof id !== 'string') {
    return { code: 'invalid_operation', message: `field '${field}' must be a string` };
  }
  if (!/^[a-z0-9][a-z0-9_-]{0,31}$/.test(id)) {
    return {
      code: 'invalid_operation',
      message: `invalid profile id '${id}': must be 1-32 characters of a-z, 0-9, '-' or '_', starting with a letter or digit`,
    };
  }
  return null;
}

function clone(value) {
  return JSON.parse(JSON.stringify(value));
}

function initialConnection(query) {
  try {
    const requested = new URLSearchParams(query || '').get('connection');
    return requested && CONNECTIONS.includes(requested) ? requested : 'connecting';
  } catch {
    return 'connecting';
  }
}

/**
 * @param {{ window?: Window | null, query?: string, setTimeout?: (fn: () => void, ms: number) => unknown, clearTimeout?: (id: unknown) => void, autoConnect?: boolean }} [options]
 */
export function createFakeBridge(options = {}) {
  const win = options.window ?? (typeof window !== 'undefined' ? window : null);
  const query = options.query ?? (win?.location?.search ?? '');
  const schedule = options.setTimeout ?? ((fn, ms) => globalThis.setTimeout(fn, ms));
  const cancel = options.clearTimeout ?? ((id) => globalThis.clearTimeout(/** @type {number} */ (id)));
  const autoConnect = options.autoConnect ?? true;

  const params = new URLSearchParams(query || '');
  const importScenario = params.get('import') || '';
  const importError = params.get('import_error') || '';
  const savesEmpty = params.get('saves') === 'empty';
  let connection = initialConnection(query);
  let consoles = params.get('consoles') === 'empty' ? [] : clone(FAKE_CONSOLES);
  let profiles = params.get('profiles') === 'empty' ? [] : clone(FAKE_PROFILES);
  const savesByProfile = new Map();
  const connectionCallbacks = new Set();
  const eventCallbacks = new Set();
  const requests = [];
  let seq = 1;
  let timer = null;
  let disposed = false;
  /** @type {Set<unknown>} */
  const extraTimers = new Set();

  function later(fn, ms) {
    const id = schedule(() => {
      extraTimers.delete(id);
      fn();
    }, ms);
    extraTimers.add(id);
    return id;
  }

  function savesFor(profile) {
    if (savesEmpty) return [];
    if (!savesByProfile.has(profile)) {
      savesByProfile.set(profile, clone(FAKE_SAVES));
    }
    return savesByProfile.get(profile);
  }

  function snapshotEvent() {
    return {
      type: 'snapshot',
      seq: ++seq,
      snapshot: {
        ready: true,
        rebuild_error: null,
        profiles: clone(profiles),
        consoles: clone(consoles),
      },
    };
  }

  function emitEvent(event) {
    for (const cb of [...eventCallbacks]) cb(clone(event));
  }

  function emitConnection() {
    for (const cb of [...connectionCallbacks]) cb(connection);
  }

  function setConnection(next) {
    if (!CONNECTIONS.includes(next)) return;
    connection = next;
    emitConnection();
    if (connection === 'ready') emitEvent(snapshotEvent());
  }

  if (autoConnect && connection === 'connecting') {
    timer = schedule(() => {
      timer = null;
      if (!disposed && connection === 'connecting') setConnection('ready');
    }, FAKE_CONNECT_MS);
  }

  function responseFor(op) {
    switch (op.op) {
      case 'status':
        return {
          ready: connection === 'ready',
          rebuild_error: connection === 'rebuilding' ? 'podman is not answering' : null,
          version: '0.1.0',
          discovery: {
            enabled: true,
            state: consoles.some((item) => item.running) ? 'announced' : 'idle',
            reason: null,
            consoles: consoles
              .filter((item) => item.running)
              .map((item) => ({
                console: item.index,
                name: item.name,
                port: item.port,
                state: 'announced',
                announced_name: item.name,
                reason: null,
              })),
          },
        };
      case 'profiles':
        return { profiles: clone(profiles) };
      case 'consoles':
        return { consoles: clone(consoles) };
      case 'games':
        return { games: clone(FAKE_GAMES) };
      case 'game_detail': {
        const game = FAKE_GAMES.find((g) => g.source === op.source && g.id === op.id);
        return {
          ...(game ?? { source: op.source, id: op.id, name: '', fully_installed: false }),
          state: 'ready',
          reason: null,
          images: {},
        };
      }
      case 'profile_saves':
        return { profile: op.profile, games: clone(savesFor(op.profile)) };
      default:
        return {};
    }
  }

  function request(op) {
    if (!op || typeof op !== 'object' || typeof op.op !== 'string') {
      return Promise.reject({
        code: 'invalid_operation',
        message: 'operation must be a JSON object with a string op',
      });
    }
    if (!ALLOWED_OPERATIONS.has(op.op)) {
      return Promise.reject({
        code: 'invalid_operation',
        message: `unsupported admin operation '${op.op}'`,
      });
    }
    requests.push(clone(op));
    if (op.op === 'add_profile') {
      const idError = profileIdError(op.id, 'id');
      if (idError) return Promise.reject(idError);
      const id = op.id;
      const name = typeof op.name === 'string' ? op.name.trim() : '';
      const home = typeof op.home === 'string' ? op.home : '';
      const invalid = (message) =>
        Promise.reject({ code: 'invalid_config', message, status: 400 });
      if (!name) return invalid(`profile '${id}' name must not be empty`);
      if (!home.startsWith('/')) {
        return invalid(`profile home must be an absolute path: '${home}'`);
      }
      if (profiles.some((profile) => profile.id === id)) {
        return invalid(`profile '${id}' already exists`);
      }
      profiles = [...profiles, { id, name, state: 'free' }];
      emitEvent({
        type: 'state',
        seq: ++seq,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: clone(profiles),
          consoles: clone(consoles),
        },
      });
      return Promise.resolve({ profile: { id, name } });
    }
    if (op.op === 'profile_saves') {
      const idError = profileIdError(op.profile, 'profile');
      if (idError) return Promise.reject(idError);
      if (!profiles.some((profile) => profile.id === op.profile)) {
        return Promise.reject(importFailure('profile_not_found'));
      }
      return Promise.resolve({ profile: op.profile, games: clone(savesFor(op.profile)) });
    }
    if (op.op === 'import_saves') {
      const idError = profileIdError(op.profile, 'profile');
      if (idError) return Promise.reject(idError);
      const profile = profiles.find((entry) => entry.id === op.profile);
      if (!profile) return Promise.reject(importFailure('profile_not_found'));
      const games = savesFor(op.profile);
      const game = games.find((entry) => entry.source === op.source && entry.id === op.id);
      if (!game) return Promise.reject(importFailure('game_not_found'));
      if (op.source === 'steam' && !game.pc_has_data) {
        return Promise.reject(importFailure('saves_not_found'));
      }
      if (op.source === 'local' && (typeof op.from !== 'string' || !op.from.startsWith('/'))) {
        return Promise.reject(importFailure('bad_request'));
      }
      if (importError) return Promise.reject(importFailure(importError));
      if (game.in_profile && op.replace !== true) {
        return Promise.reject(importFailure('saves_already_present'));
      }
      const finish = () => {
        const replaced = game.in_profile === true;
        const bytes = 1234567;
        game.in_profile = true;
        game.size = bytes;
        return {
          profile: op.profile,
          imported: {
            source: op.source,
            id: op.id,
            bytes,
            files: 42,
            symlinks: 3,
            skipped: [],
            replaced,
            backup: replaced ? `${op.id}.old-1798000000` : null,
          },
        };
      };
      if (importScenario === 'slow') {
        const delay = Number(params.get('import_ms')) || 8000;
        return new Promise((resolve) => later(() => resolve(finish()), delay));
      }
      if (importScenario === 'drop') {
        const delay = Number(params.get('import_ms')) || 1200;
        return new Promise((_resolve, reject) =>
          later(
            () =>
              reject({
                code: 'transport',
                message: 'cannot read from daemon: connection reset by peer',
              }),
            delay,
          ),
        );
      }
      return Promise.resolve(finish());
    }
    if (op.op === 'pick_profile') {
      const idError = profileIdError(op.profile, 'profile');
      if (idError) return Promise.reject(idError);
    }
    if (op.op === 'start_console' || op.op === 'stop_console') {
      const index = Number(op.console);
      const item = consoles.find((entry) => entry.index === index);
      if (!item) {
        return Promise.reject({
          code: 'console_not_found',
          message: `console ${index} not found`,
          status: 404,
        });
      }
      if (op.op === 'start_console') {
        if (item.running) {
          return Promise.reject({
            code: 'console_already_running',
            message: `console ${index} is already running`,
            status: 409,
          });
        }
        item.running = true;
        item.session = { state: 'idle' };
        return Promise.resolve({ console: index, running: true, warnings: [] });
      }
      if (!item.running) {
        return Promise.reject({
          code: 'console_not_running',
          message: `console ${index} is not running`,
          status: 409,
        });
      }
      item.running = false;
      item.session = { state: 'idle' };
      return Promise.resolve({ console: index, running: false });
    }
    return Promise.resolve(responseFor(op));
  }

  return {
    requests,
    onConnection(cb) {
      connectionCallbacks.add(cb);
      cb(connection);
      return () => connectionCallbacks.delete(cb);
    },
    onEvent(cb) {
      eventCallbacks.add(cb);
      return () => eventCallbacks.delete(cb);
    },
    request,
    debugEmitEvent(event) {
      emitEvent(event);
    },
    debugSetConnection(next) {
      setConnection(next);
    },
    dispose() {
      disposed = true;
      if (timer !== null) {
        cancel(timer);
        timer = null;
      }
      for (const id of extraTimers) cancel(id);
      extraTimers.clear();
      connectionCallbacks.clear();
      eventCallbacks.clear();
    },
  };
}

const defaultFake = createFakeBridge();

export const onConnection = (cb) => defaultFake.onConnection(cb);
export const onEvent = (cb) => defaultFake.onEvent(cb);
export const request = (op) => defaultFake.request(op);
