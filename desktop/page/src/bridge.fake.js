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
    running: false,
    session: { state: 'idle' },
  },
]);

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

  let connection = initialConnection(query);
  const connectionCallbacks = new Set();
  const eventCallbacks = new Set();
  const requests = [];
  let timer = null;
  let disposed = false;

  function snapshotEvent() {
    return {
      type: 'snapshot',
      seq: 1,
      snapshot: {
        ready: true,
        rebuild_error: null,
        profiles: clone(FAKE_PROFILES),
        consoles: clone(FAKE_CONSOLES),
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
        };
      case 'profiles':
        return { profiles: clone(FAKE_PROFILES) };
      case 'consoles':
        return { consoles: clone(FAKE_CONSOLES) };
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
        return { profile: op.profile, games: [] };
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
      connectionCallbacks.clear();
      eventCallbacks.clear();
    },
  };
}

const defaultFake = createFakeBridge();

export const onConnection = (cb) => defaultFake.onConnection(cb);
export const onEvent = (cb) => defaultFake.onEvent(cb);
export const request = (op) => defaultFake.request(op);
