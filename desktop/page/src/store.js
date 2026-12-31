/**
 * @typedef {'connecting' | 'ready' | 'rebuilding' | 'stopped'} ConnectionState
 * @typedef {{ id: string, name: string, state: string, console?: number, console_name?: string, message?: string }} Profile
 * @typedef {{ index: number, name: string, port: number, running: boolean, session?: Record<string, unknown>, restart_required?: { profiles?: string[], games?: string[] } }} Console
 * @typedef {{ source: string, id: string, name: string, fully_installed: boolean, state?: string, reason?: string | null }} Game
 * @typedef {{ console?: number, name?: string, port?: number, state?: string, announced_name?: string | null, reason?: string | null }} DiscoveryConsole
 * @typedef {{ enabled?: boolean, state?: string, reason?: string | null, consoles?: DiscoveryConsole[] }} Discovery
 * @typedef {{ code: string, message: string, status?: number }} AdminErrorShape
 * @typedef {{ type: string, seq?: number, snapshot?: Record<string, unknown>, source?: string, id?: string, [key: string]: unknown }} AdminEvent
 * @typedef {{ op: string, [key: string]: unknown }} AdminOperation
 * @typedef {{ onConnection: (cb: (state: ConnectionState) => void) => () => void, onEvent: (cb: (event: AdminEvent) => void) => () => void, request: (operation: AdminOperation) => Promise<unknown> }} AdminBridge
 * @typedef {Object} StoreState
 * @property {ConnectionState} connection
 * @property {boolean} ready
 * @property {string | null} rebuild_error
 * @property {string | null} version
 * @property {Discovery | null} discovery
 * @property {number} resyncSeq
 * @property {Profile[]} profiles
 * @property {Console[]} consoles
 * @property {Game[]} games
 * @property {Record<string, boolean>} stale
 * @property {Record<string, AdminErrorShape>} errors
 * @property {AdminErrorShape | null} error
 * @typedef {{ getState: () => StoreState, subscribe: (cb: (state: StoreState) => void) => () => void, refresh: (resource: string) => Promise<boolean>, refreshFresh: (resource: string) => Promise<boolean>, invalidate: (resource: string) => void, invalidateAll: () => void, dispose: () => void }} AdminStore
 */

/** @type {readonly string[]} */
const RESOURCES = ['status', 'profiles', 'consoles', 'games'];
const RETRY_BASE_MS = 250;
const RETRY_MAX_MS = 30_000;
const REBUILD_POLL_MS = 5_000;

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
    version: null,
    discovery: null,
    resyncSeq: 0,
    profiles: [],
    consoles: [],
    games: [],
    stale: {
      status: true,
      profiles: true,
      consoles: true,
      games: true,
    },
    errors: {},
    error: null,
  };

  /** @type {Set<(state: StoreState) => void>} */
  const listeners = new Set();
  /** @type {Map<string, Promise<boolean>>} */
  const inflight = new Map();
  /** @type {Map<string, number>} */
  const generations = new Map();
  /** @type {Map<string, number>} */
  const dataRevisions = new Map();
  /** @type {Map<string, ReturnType<typeof setTimeout>>} */
  const retryTimers = new Map();
  /** @type {Map<string, number>} */
  const retryDelays = new Map();
  /** @type {ReturnType<typeof setTimeout> | null} */
  let rebuildTimer = null;
  /** @type {string | null} */
  let lastErrorResource = null;
  let disposed = false;

  /** @returns {StoreState} */
  function getState() {
    /** @type {Record<string, AdminErrorShape>} */
    const errors = {};
    for (const [resource, error] of Object.entries(state.errors)) {
      errors[resource] = { ...error };
    }
    return {
      ...state,
      stale: { ...state.stale },
      errors,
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
  function bump(resource) {
    generations.set(resource, (generations.get(resource) || 0) + 1);
  }

  /** @param {string} resource */
  function bumpData(resource) {
    dataRevisions.set(resource, (dataRevisions.get(resource) || 0) + 1);
  }

  /** @param {string} resource */
  function markStale(resource) {
    state.stale[resource] = true;
    bump(resource);
  }

  /**
   * @param {string} resource
   * @param {AdminErrorShape} error
   */
  function setResourceError(resource, error) {
    state.errors[resource] = error;
    lastErrorResource = resource;
    state.error = error;
  }

  /** @param {string} resource */
  function clearRetryTimer(resource) {
    const timer = retryTimers.get(resource);
    if (timer !== undefined) {
      clearTimeout(timer);
      retryTimers.delete(resource);
    }
  }

  /** @param {string} resource */
  function resetRetry(resource) {
    clearRetryTimer(resource);
    retryDelays.delete(resource);
  }

  function clearAllRetries() {
    for (const timer of retryTimers.values()) clearTimeout(timer);
    retryTimers.clear();
    retryDelays.clear();
  }

  function clearRebuildTimer() {
    if (rebuildTimer !== null) {
      clearTimeout(rebuildTimer);
      rebuildTimer = null;
    }
  }

  function scheduleRebuildPoll() {
    const live = state.connection === 'ready' || state.connection === 'rebuilding';
    if (disposed || !live || state.ready) {
      clearRebuildTimer();
      return;
    }
    if (rebuildTimer !== null) return;
    rebuildTimer = setTimeout(() => {
      rebuildTimer = null;
      const stillLive = state.connection === 'ready' || state.connection === 'rebuilding';
      if (disposed || !stillLive || state.ready) return;
      void refresh('status');
    }, REBUILD_POLL_MS);
  }

  function retryLive() {
    return !disposed && state.connection === 'ready' && state.ready;
  }

  /** @param {string} resource */
  function scheduleRetry(resource) {
    if (!retryLive() || retryTimers.has(resource)) return;
    const delay = retryDelays.get(resource) ?? RETRY_BASE_MS;
    retryDelays.set(resource, Math.min(delay * 2, RETRY_MAX_MS));
    const timer = setTimeout(() => {
      retryTimers.delete(resource);
      if (!retryLive()) return;
      void refresh(resource);
    }, delay);
    retryTimers.set(resource, timer);
  }

  /** @param {string} resource */
  function clearResourceError(resource) {
    delete state.errors[resource];
    if (lastErrorResource === resource) {
      const remaining = Object.keys(state.errors);
      lastErrorResource = remaining.length ? remaining[remaining.length - 1] : null;
    }
    state.error = lastErrorResource ? state.errors[lastErrorResource] || null : null;
  }

  /** @param {string} resource */
  function invalidate(resource) {
    markStale(resource);
  }

  function invalidateAll() {
    for (const resource of RESOURCES) markStale(resource);
  }

  /**
   * @param {string} resource
   * @param {unknown} value
   */
  function applyResource(resource, value) {
    if (!value || typeof value !== 'object') return;
    const data = /** @type {Record<string, unknown>} */ (value);
    if (resource === 'status') {
      if (typeof data.ready === 'boolean') {
        state.ready = data.ready;
        if (!data.ready) clearAllRetries();
      }
      if (Object.hasOwn(data, 'rebuild_error')) {
        state.rebuild_error = typeof data.rebuild_error === 'string' ? data.rebuild_error : null;
      }
      if (typeof data.version === 'string') state.version = data.version;
      if (Object.hasOwn(data, 'discovery')) {
        state.discovery =
          data.discovery && typeof data.discovery === 'object' && !Array.isArray(data.discovery)
            ? /** @type {Discovery} */ (data.discovery)
            : null;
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
    clearRetryTimer(resource);
    const generation = generations.get(resource) || 0;
    const dataRevision = dataRevisions.get(resource) || 0;
    const operation = OPERATIONS[resource];
    const promise = Promise.resolve()
      .then(() => bridge.request(operation))
      .then(
        (value) => {
          if ((dataRevisions.get(resource) || 0) !== dataRevision) return 'superseded';
          applyResource(resource, value);
          bumpData(resource);
          // An event invalidated the resource while this answer was in flight:
          // accept the answer, keep it stale and let the follow-up fetch win.
          if ((generations.get(resource) || 0) === generation) {
            state.stale[resource] = false;
          }
          clearResourceError(resource);
          resetRetry(resource);
          return 'applied';
        },
        (err) => {
          if ((dataRevisions.get(resource) || 0) !== dataRevision) return 'superseded';
          setResourceError(resource, normalizeError(err));
          state.stale[resource] = true;
          return 'failed';
        },
      )
      .then((result) => {
        inflight.delete(resource);
        const current = generations.get(resource) || 0;
        notify();
        const live = state.connection === 'ready' || state.connection === 'rebuilding';
        if (resource === 'status') {
          if (state.ready) clearRebuildTimer();
          else scheduleRebuildPoll();
        }
        if (live && state.stale[resource] && current !== generation) {
          void refresh(resource);
        } else if (result === 'failed') {
          scheduleRetry(resource);
        }
        return result === 'applied';
      });
    inflight.set(resource, promise);
    return promise;
  }

  /**
   * Fetches a resource only after any in-flight fetch finishes, so the answer
   * is guaranteed to have started after the caller asked. Used after an action
   * answer replaces the local view of a resource.
   * @param {string} resource
   * @returns {Promise<boolean>}
   */
  async function refreshFresh(resource) {
    if (!RESOURCES.includes(resource)) return false;
    markStale(resource);
    const running = inflight.get(resource);
    if (running) await running;
    return refresh(resource);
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
    clearAllRetries();
    clearRebuildTimer();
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

  /**
   * @param {Record<string, unknown>} snapshot
   * @returns {boolean} whether the snapshot was accepted as live state
   */
  function applySnapshot(snapshot) {
    const connection = state.connection;
    const live = connection === 'ready' || connection === 'rebuilding';
    if (!live) return false;
    if (connection !== 'ready' && snapshot.ready === true) return false;

    if (typeof snapshot.ready === 'boolean') {
      if (snapshot.ready === false) {
        state.ready = false;
        clearAllRetries();
        scheduleRebuildPoll();
      } else if (connection === 'ready') {
        state.ready = true;
        clearRebuildTimer();
      }
    }
    if (Object.hasOwn(snapshot, 'rebuild_error')) {
      state.rebuild_error =
        typeof snapshot.rebuild_error === 'string' ? snapshot.rebuild_error : null;
    }
    if (typeof snapshot.version === 'string') state.version = snapshot.version;
    if (
      snapshot.discovery &&
      typeof snapshot.discovery === 'object' &&
      !Array.isArray(snapshot.discovery)
    ) {
      state.discovery = /** @type {Discovery} */ (snapshot.discovery);
    }
    if (Array.isArray(snapshot.profiles)) {
      state.profiles = /** @type {Profile[]} */ (snapshot.profiles);
      state.stale.profiles = false;
      bump('profiles');
      bumpData('profiles');
      clearResourceError('profiles');
      resetRetry('profiles');
    }
    if (Array.isArray(snapshot.consoles)) {
      state.consoles = /** @type {Console[]} */ (snapshot.consoles);
      state.stale.consoles = false;
      bump('consoles');
      bumpData('consoles');
      clearResourceError('consoles');
      resetRetry('consoles');
    }
    if (typeof snapshot.ready === 'boolean') {
      state.stale.status = false;
      bump('status');
      bumpData('status');
      clearResourceError('status');
      resetRetry('status');
    }
    return true;
  }

  /** @param {AdminEvent} event */
  function handleEvent(event) {
    if (!event || typeof event !== 'object' || typeof event.type !== 'string') return;
    switch (event.type) {
      case 'resync':
        state.resyncSeq += 1;
        invalidateAll();
        if (state.connection === 'ready' && state.ready) {
          void refreshAll();
        } else {
          notify();
        }
        break;
      case 'status': {
        const live = state.connection === 'ready' || state.connection === 'rebuilding';
        if (live && applySnapshot(event)) {
          state.stale.status = false;
          bump('status');
          clearResourceError('status');
        }
        notify();
        break;
      }
      case 'snapshot':
      case 'state': {
        const snapshot =
          event.snapshot && typeof event.snapshot === 'object'
            ? /** @type {Record<string, unknown>} */ (event.snapshot)
            : null;
        if (snapshot) applySnapshot(snapshot);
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
      case 'games_changed':
        invalidate('games');
        notify();
        if (state.connection === 'ready' && state.ready) void refresh('games');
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
    refreshFresh,
    invalidate,
    invalidateAll,
    dispose() {
      disposed = true;
      clearAllRetries();
      clearRebuildTimer();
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
