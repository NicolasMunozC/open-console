/**
 * @typedef {'connecting' | 'ready' | 'rebuilding' | 'stopped'} ConnectionState
 * @typedef {{ id: string, name: string, state: string, console?: number, console_name?: string, message?: string }} Profile
 * @typedef {{ index: number, name: string, port: number, running: boolean, session?: Record<string, unknown> }} Console
 * @typedef {{ source: string, id: string, name: string, fully_installed: boolean, state?: string, reason?: string | null }} Game
 * @typedef {{ code: string, message: string, status?: number }} AdminErrorShape
 * @typedef {{ type: string, seq?: number, snapshot?: Record<string, unknown>, source?: string, id?: string, [key: string]: unknown }} AdminEvent
 * @typedef {{ op: string, [key: string]: unknown }} AdminOperation
 * @typedef {{ onConnection: (cb: (state: ConnectionState) => void) => () => void, onEvent: (cb: (event: AdminEvent) => void) => () => void, request: (operation: AdminOperation) => Promise<unknown> }} AdminBridge
 * @typedef {Object} StoreState
 * @property {ConnectionState} connection
 * @property {boolean} ready
 * @property {string | null} rebuild_error
 * @property {Profile[]} profiles
 * @property {Console[]} consoles
 * @property {Game[]} games
 * @property {Record<string, boolean>} stale
 * @property {AdminErrorShape | null} error
 * @typedef {{ getState: () => StoreState, subscribe: (cb: (state: StoreState) => void) => () => void, refresh: (resource: string) => Promise<boolean>, invalidate: (resource: string) => void, invalidateAll: () => void, dispose: () => void }} AdminStore
 */

/** @type {readonly string[]} */
const RESOURCES = ['status', 'profiles', 'consoles', 'games'];

/** @type {Record<string, AdminOperation>} */
const OPERATIONS = {
  status: { op: 'status' },
  profiles: { op: 'profiles' },
  consoles: { op: 'consoles' },
  games: { op: 'games' },
};

/**
 * @param {{ bridge: AdminBridge }} options
 * @returns {AdminStore}
 */
export function createAdminStore({ bridge }) {
  /** @type {StoreState} */
  let state = {
    connection: 'connecting',
    ready: false,
    rebuild_error: null,
    profiles: [],
    consoles: [],
    games: [],
    stale: {
      status: true,
      profiles: true,
      consoles: true,
      games: true,
    },
    error: null,
  };

  /** @type {Set<(state: StoreState) => void>} */
  const listeners = new Set();
  /** @type {Map<string, Promise<boolean>>} */
  const inflight = new Map();
  /** @type {Map<string, boolean>} */
  const pending = new Map();

  /** @returns {StoreState} */
  function getState() {
    return {
      ...state,
      stale: { ...state.stale },
      error: state.error ? { ...state.error } : null,
    };
  }

  function notify() {
    for (const cb of [...listeners]) {
      try {
        cb(getState());
      } catch {
        // a listener error never breaks the store
      }
    }
  }

  /**
   * @param {unknown} err
   * @returns {AdminErrorShape}
   */
  function normalizeError(err) {
    if (err && typeof err === 'object') {
      const shaped = /** @type {Record<string, unknown>} */ (err);
      /** @type {AdminErrorShape} */
      const out = {
        code: typeof shaped.code === 'string' ? shaped.code : 'error',
        message: typeof shaped.message === 'string' ? shaped.message : String(err),
      };
      if (typeof shaped.status === 'number') out.status = shaped.status;
      return out;
    }
    return { code: 'error', message: String(err) };
  }

  /** @param {string} resource */
  function invalidate(resource) {
    state.stale[resource] = true;
    if (inflight.has(resource)) pending.set(resource, true);
  }

  function invalidateAll() {
    for (const resource of RESOURCES) state.stale[resource] = true;
  }

  /**
   * @param {string} resource
   * @param {unknown} value
   */
  function applyResource(resource, value) {
    if (!value || typeof value !== 'object') return;
    const data = /** @type {Record<string, unknown>} */ (value);
    if (resource === 'status') {
      if (typeof data.ready === 'boolean') state.ready = data.ready;
      if (Object.hasOwn(data, 'rebuild_error')) {
        state.rebuild_error = typeof data.rebuild_error === 'string' ? data.rebuild_error : null;
      }
      return;
    }
    if (resource === 'profiles' && Array.isArray(data.profiles)) {
      state.profiles = /** @type {Profile[]} */ (data.profiles);
      return;
    }
    if (resource === 'consoles' && Array.isArray(data.consoles)) {
      state.consoles = /** @type {Console[]} */ (data.consoles);
      return;
    }
    if (resource === 'games' && Array.isArray(data.games)) {
      state.games = /** @type {Game[]} */ (data.games);
    }
  }

  /**
   * @param {string} resource
   * @returns {Promise<boolean>}
   */
  function refresh(resource) {
    if (!RESOURCES.includes(resource)) return Promise.resolve(false);
    const running = inflight.get(resource);
    if (running) return running;
    const operation = OPERATIONS[resource];
    const promise = Promise.resolve()
      .then(() => bridge.request(operation))
      .then(
        (value) => {
          applyResource(resource, value);
          state.stale[resource] = false;
          state.error = null;
          return true;
        },
        (err) => {
          state.error = normalizeError(err);
          state.stale[resource] = true;
          return false;
        },
      )
      .then((result) => {
        inflight.delete(resource);
        const queued = pending.get(resource) === true;
        pending.delete(resource);
        notify();
        if (queued && state.stale[resource]) {
          void refresh(resource);
        }
        return result;
      });
    inflight.set(resource, promise);
    return promise;
  }

  function refreshAll() {
    return Promise.all(RESOURCES.map((resource) => refresh(resource)));
  }

  /** @param {string} next */
  function handleConnection(next) {
    const allowed = ['connecting', 'ready', 'rebuilding', 'stopped'];
    const connection = allowed.includes(next)
      ? /** @type {ConnectionState} */ (next)
      : 'connecting';
    if (connection === state.connection) return;
    state.connection = connection;
    if (connection === 'ready') {
      state.ready = true;
      invalidateAll();
      notify();
      void refreshAll();
      return;
    }
    state.ready = false;
    invalidateAll();
    notify();
    if (connection === 'rebuilding') {
      void refresh('status');
    }
  }

  /** @param {AdminEvent} event */
  function handleEvent(event) {
    if (!event || typeof event !== 'object' || typeof event.type !== 'string') return;
    switch (event.type) {
      case 'resync':
        invalidateAll();
        if (state.connection === 'ready' && state.ready) {
          void refreshAll();
        } else {
          notify();
        }
        break;
      case 'snapshot':
      case 'state': {
        const snapshot =
          event.snapshot && typeof event.snapshot === 'object'
            ? /** @type {Record<string, unknown>} */ (event.snapshot)
            : null;
        if (snapshot) {
          if (typeof snapshot.ready === 'boolean') state.ready = snapshot.ready;
          if (Object.hasOwn(snapshot, 'rebuild_error')) {
            state.rebuild_error =
              typeof snapshot.rebuild_error === 'string' ? snapshot.rebuild_error : null;
          }
          if (Array.isArray(snapshot.profiles)) {
            state.profiles = /** @type {Profile[]} */ (snapshot.profiles);
            state.stale.profiles = false;
          }
          if (Array.isArray(snapshot.consoles)) {
            state.consoles = /** @type {Console[]} */ (snapshot.consoles);
            state.stale.consoles = false;
          }
          if (typeof snapshot.ready === 'boolean') state.stale.status = false;
        }
        notify();
        if (state.connection === 'ready' && state.ready && state.stale.games) {
          void refresh('games');
        }
        break;
      }
      case 'library_warning':
        invalidate('games');
        notify();
        if (state.connection === 'ready' && state.ready) void refresh('games');
        break;
      case 'game':
      case 'game_ended':
        invalidate('consoles');
        notify();
        if (state.connection === 'ready' && state.ready) void refresh('consoles');
        break;
      case 'game_details':
        if (typeof event.source === 'string' && typeof event.id === 'string') {
          state.stale[`game_detail:${event.source}:${event.id}`] = true;
        }
        notify();
        break;
      default:
        invalidateAll();
        notify();
        if (state.connection === 'ready' && state.ready) void refreshAll();
        break;
    }
  }

  /** @param {(state: StoreState) => void} cb */
  function subscribe(cb) {
    listeners.add(cb);
    cb(getState());
    return () => {
      listeners.delete(cb);
    };
  }

  const offConnection = bridge.onConnection(handleConnection);
  const offEvent = bridge.onEvent(handleEvent);

  return {
    getState,
    subscribe,
    refresh,
    invalidate,
    invalidateAll,
    dispose() {
      try {
        if (typeof offConnection === 'function') offConnection();
      } catch {
        // ignore
      }
      try {
        if (typeof offEvent === 'function') offEvent();
      } catch {
        // ignore
      }
      listeners.clear();
    },
  };
}
