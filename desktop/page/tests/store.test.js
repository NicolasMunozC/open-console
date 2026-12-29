import { describe, it, expect, afterEach } from 'vitest';
import { createAdminStore } from '../src/store.js';
import { makeManualBridge, ops, settle } from './helpers.js';

let cleanup = [];
afterEach(() => {
  for (const fn of cleanup.reverse()) fn();
  cleanup = [];
});

function makeStore(bridge) {
  const store = createAdminStore({ bridge });
  cleanup.push(() => store.dispose());
  return store;
}

async function readyWithData(bridge, store) {
  bridge.emitConnection('ready');
  await settle();
  expect(store.getState().connection).toBe('ready');
  expect(store.getState().profiles).toHaveLength(1);
  expect(store.getState().consoles).toHaveLength(1);
  expect(store.getState().games).toHaveLength(1);
  bridge.clearRequests();
}

describe('admin store connection state', () => {
  it('starts connecting, marks everything stale and refetches all resources when ready', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    expect(store.getState().connection).toBe('connecting');
    expect(store.getState().ready).toBe(false);
    expect(store.getState().stale).toMatchObject({
      status: true,
      profiles: true,
      consoles: true,
      games: true,
    });

    bridge.emitConnection('ready');
    await settle();
    const state = store.getState();
    expect(state.connection).toBe('ready');
    expect(state.ready).toBe(true);
    expect(state.profiles.map((p) => p.id)).toEqual(['alex']);
    expect(state.consoles.map((c) => c.index)).toEqual([1]);
    expect(state.games.map((g) => g.id)).toEqual(['332310']);
    expect(state.stale).toMatchObject({
      status: false,
      profiles: false,
      consoles: false,
      games: false,
    });
    expect(new Set(ops(bridge.requests))).toEqual(
      new Set(['status', 'profiles', 'consoles', 'games']),
    );
  });

  it('reflects stopped and rebuilding, and fetches status for the rebuild reason', async () => {
    const bridge = makeManualBridge();
    bridge.setResponse('status', { ready: false, rebuild_error: 'podman is not answering' });
    const store = makeStore(bridge);

    bridge.emitConnection('rebuilding');
    await settle();
    expect(store.getState().connection).toBe('rebuilding');
    expect(store.getState().ready).toBe(false);
    expect(store.getState().rebuild_error).toBe('podman is not answering');
    expect(ops(bridge.requests)).toContain('status');

    bridge.clearRequests();
    bridge.emitConnection('stopped');
    await settle();
    expect(store.getState().connection).toBe('stopped');
    expect(store.getState().ready).toBe(false);
    expect(store.getState().stale).toMatchObject({
      status: true,
      profiles: true,
      consoles: true,
      games: true,
    });
    expect(bridge.requests).toHaveLength(0);
  });

  it('on reconnect marks everything stale and refetches each resource once', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);

    bridge.emitConnection('connecting');
    expect(store.getState().stale).toMatchObject({
      status: true,
      profiles: true,
      consoles: true,
      games: true,
    });
    bridge.emitEvent({ type: 'resync', reason: 'reconnected' });
    await settle();
    expect(bridge.requests).toHaveLength(0);

    bridge.emitConnection('ready');
    await settle();
    expect(store.getState().stale).toMatchObject({
      status: false,
      profiles: false,
      consoles: false,
      games: false,
    });
    const requestOps = ops(bridge.requests);
    for (const op of ['status', 'profiles', 'consoles', 'games']) {
      expect(requestOps.filter((x) => x === op), op).toHaveLength(1);
    }
  });
});

describe('admin store event invalidation', () => {
  it('applies snapshot/state snapshots for profiles and consoles', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);

    bridge.emitEvent({
      type: 'state',
      seq: 5,
      snapshot: {
        ready: true,
        rebuild_error: null,
        profiles: [{ id: 'bea', name: 'Bea', state: 'free' }],
        consoles: [{ index: 2, name: 'Sala', port: 29089, running: true, session: { state: 'idle' } }],
      },
    });
    await settle();
    expect(store.getState().profiles.map((p) => p.id)).toEqual(['bea']);
    expect(store.getState().consoles.map((c) => c.index)).toEqual([2]);
    expect(store.getState().stale.profiles).toBe(false);
    expect(store.getState().stale.consoles).toBe(false);

    bridge.emitEvent({
      type: 'snapshot',
      seq: 6,
      snapshot: {
        ready: false,
        rebuild_error: 'podman is not answering',
        profiles: [],
        consoles: [],
      },
    });
    await settle();
    expect(store.getState().ready).toBe(false);
    expect(store.getState().rebuild_error).toBe('podman is not answering');
    expect(store.getState().profiles).toEqual([]);
    expect(store.getState().consoles).toEqual([]);
  });

  it('invalidates and refetches games on library_warning', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);

    bridge.setResponse('games', {
      games: [{ source: 'steam', id: '10', name: 'New Game', fully_installed: true, state: 'ready', reason: null }],
    });
    bridge.emitEvent({
      type: 'library_warning',
      seq: 7,
      warning: { kind: 'changed', console: 1, appid: 332310, name: 'LEGO Worlds' },
    });
    expect(store.getState().stale.games).toBe(true);
    await settle();
    expect(ops(bridge.requests)).toEqual(['games']);
    expect(store.getState().games.map((g) => g.id)).toEqual(['10']);
    expect(store.getState().stale.games).toBe(false);
  });

  it('invalidates and refetches consoles on game and game_ended, and details on game_details', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);

    bridge.emitEvent({
      type: 'game',
      seq: 8,
      console: 1,
      source: 'steam',
      id: '332310',
      state: 'running',
    });
    expect(store.getState().stale.consoles).toBe(true);
    await settle();
    expect(ops(bridge.requests)).toEqual(['consoles']);
    bridge.clearRequests();

    bridge.emitEvent({
      type: 'game_ended',
      seq: 9,
      console: 1,
      source: 'steam',
      id: '332310',
      reason: 'exited',
    });
    await settle();
    expect(ops(bridge.requests)).toEqual(['consoles']);
    bridge.clearRequests();

    bridge.emitEvent({
      type: 'game_details',
      seq: 10,
      source: 'steam',
      id: '332310',
    });
    await settle();
    expect(store.getState().stale['game_detail:steam:332310']).toBe(true);
    expect(bridge.requests).toHaveLength(0);
  });

  it('resync while ready invalidates and refetches everything', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);

    bridge.emitEvent({ type: 'resync', reason: 'reconnected' });
    await settle();
    const requestOps = ops(bridge.requests);
    for (const op of ['status', 'profiles', 'consoles', 'games']) {
      expect(requestOps.filter((x) => x === op), op).toHaveLength(1);
    }
    expect(store.getState().stale).toMatchObject({
      status: false,
      profiles: false,
      consoles: false,
      games: false,
    });
  });

  it('keeps the daemon error code and message when a refresh fails', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);
    const previousGames = store.getState().games;

    bridge.setFailure('games', {
      code: 'daemon_not_ready',
      message: 'daemon is still rebuilding after startup',
      status: 503,
    });
    bridge.emitEvent({
      type: 'library_warning',
      seq: 11,
      warning: { kind: 'changed', console: 1, appid: 1 },
    });
    await settle();
    const state = store.getState();
    expect(state.error).toEqual({
      code: 'daemon_not_ready',
      message: 'daemon is still rebuilding after startup',
      status: 503,
    });
    expect(state.games).toBe(previousGames);
    expect(state.stale.games).toBe(true);
  });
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

describe('admin store in-flight invalidation and errors', () => {
  for (const [name, emit, resource] of [
    [
      'game',
      (bridge) =>
        bridge.emitEvent({
          type: 'game',
          seq: 40,
          console: 1,
          source: 'steam',
          id: '332310',
          state: 'running',
        }),
      'consoles',
    ],
    ['resync', (bridge) => bridge.emitEvent({ type: 'resync', reason: 'reconnected' }), 'consoles'],
    [
      'reconnect',
      (bridge) => {
        bridge.emitConnection('connecting');
        bridge.emitConnection('ready');
      },
      'consoles',
    ],
    ['unknown', (bridge) => bridge.emitEvent({ type: 'future_event', seq: 41 }), 'consoles'],
  ]) {
    it(`keeps one follow-up fetch when a ${name} invalidation lands during a fetch`, async () => {
      const bridge = makeManualBridge();
      const store = makeStore(bridge);
      await readyWithData(bridge, store);

      const pending = [];
      bridge.setHandler(resource, () => {
        const next = deferred();
        pending.push(next);
        return next.promise;
      });

      const first = store.refresh(resource);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === resource)).toEqual([resource]);
      expect(pending).toHaveLength(1);

      emit(bridge, store);
      await settle();

      pending[0].resolve({
        consoles: [{ index: 99, name: 'Older answer', port: 29999, running: false }],
      });
      await first;
      await settle();

      expect(ops(bridge.requests).filter((op) => op === resource)).toEqual([resource, resource]);
      expect(pending).toHaveLength(2);

      pending[1].resolve({
        consoles: [{ index: 2, name: 'Newer answer', port: 29089, running: true }],
      });
      await settle();

      expect(store.getState().consoles.map((c) => c.index)).toEqual([2]);
      expect(store.getState().stale[resource]).toBe(false);
      expect(ops(bridge.requests).filter((op) => op === resource)).toEqual([resource, resource]);
    });
  }

  it('does not let an older HTTP answer overwrite a newer event snapshot', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);

    const pending = [];
    bridge.setHandler('consoles', () => {
      const next = deferred();
      pending.push(next);
      return next.promise;
    });
    const fetch = store.refresh('consoles');
    await settle();

    bridge.emitEvent({
      type: 'state',
      seq: 42,
      snapshot: {
        ready: true,
        rebuild_error: null,
        profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
        consoles: [{ index: 3, name: 'Event snapshot', port: 29289, running: true }],
      },
    });
    await settle();

    pending[0].resolve({
      consoles: [{ index: 1, name: 'Old HTTP answer', port: 28989, running: false }],
    });
    await fetch;
    await settle();

    const state = store.getState();
    expect(state.consoles.map((c) => c.index)).toEqual([3]);
    expect(state.consoles[0].name).toBe('Event snapshot');
    expect(state.stale.consoles).toBe(false);
  });

  it('keeps errors per resource and clears only the successful resource error', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);

    bridge.setFailure('games', {
      code: 'library_unavailable',
      message: 'library failed',
      status: 503,
    });
    bridge.setFailure('consoles', {
      code: 'podman_unavailable',
      message: 'podman failed',
      status: 503,
    });
    await store.refresh('games');
    await store.refresh('consoles');
    expect(store.getState().errors.games).toEqual({
      code: 'library_unavailable',
      message: 'library failed',
      status: 503,
    });
    expect(store.getState().errors.consoles).toEqual({
      code: 'podman_unavailable',
      message: 'podman failed',
      status: 503,
    });

    await store.refresh('profiles');
    expect(store.getState().errors.games.message).toBe('library failed');
    expect(store.getState().errors.consoles.message).toBe('podman failed');
    expect(store.getState().error).not.toBeNull();

    bridge.setHandler('games', () => Promise.resolve({ games: [] }));
    await store.refresh('games');
    expect(store.getState().errors.games).toBeUndefined();
    expect(store.getState().errors.consoles.message).toBe('podman failed');

    bridge.setHandler('consoles', () => Promise.resolve({ consoles: [] }));
    await store.refresh('consoles');
    expect(store.getState().errors.consoles).toBeUndefined();
    expect(store.getState().error).toBeNull();
  });

  it('a replayed snapshot never makes a stopped daemon ready nor old data fresh', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);

    const oldSnapshot = {
      type: 'snapshot',
      seq: 50,
      snapshot: {
        ready: true,
        rebuild_error: null,
        profiles: [{ id: 'old', name: 'Old', state: 'free' }],
        consoles: [{ index: 7, name: 'Old console', port: 29589, running: true }],
      },
    };

    bridge.emitConnection('stopped');
    await settle();
    bridge.emitEvent(oldSnapshot);
    await settle();
    let state = store.getState();
    expect(state.connection).toBe('stopped');
    expect(state.ready).toBe(false);
    expect(state.stale).toMatchObject({
      status: true,
      profiles: true,
      consoles: true,
      games: true,
    });

    bridge.emitConnection('ready');
    await settle();
    bridge.emitConnection('stopped');
    await settle();
    state = store.getState();
    expect(state.ready).toBe(false);
    expect(state.stale.profiles).toBe(true);
    expect(state.stale.consoles).toBe(true);

    bridge.emitEvent(oldSnapshot);
    bridge.emitConnection('stopped');
    await settle();
    state = store.getState();
    expect(state.connection).toBe('stopped');
    expect(state.ready).toBe(false);
    expect(state.stale.profiles).toBe(true);
  });
});
