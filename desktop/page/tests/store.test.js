import { describe, it, expect, afterEach, vi } from 'vitest';
import { createAdminStore } from '../src/store.js';
import { defaultResponses, makeManualBridge, ops, settle } from './helpers.js';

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

  it('invalidates and refetches only games on games_changed', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);

    bridge.setResponse('games', {
      games: [
        { source: 'local', id: 'pending-game', name: 'Pending Game', fully_installed: true, state: 'pending', reason: null },
      ],
    });
    bridge.emitEvent({ type: 'games_changed', seq: 9, source: 'local', id: 'pending-game' });
    expect(store.getState().stale.games).toBe(true);
    await settle();
    expect(ops(bridge.requests)).toEqual(['games']);
    expect(store.getState().games.map((g) => g.id)).toEqual(['pending-game']);
    expect(store.getState().stale.games).toBe(false);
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

  it('a later state snapshot clears the previous error of the resource it refreshes', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);

    bridge.setFailure('consoles', {
      code: 'podman_unavailable',
      message: 'podman failed',
      status: 503,
    });
    await store.refresh('consoles');
    expect(store.getState().errors.consoles).toBeDefined();
    expect(store.getState().stale.consoles).toBe(true);

    bridge.emitEvent({
      type: 'state',
      seq: 60,
      snapshot: {
        ready: true,
        rebuild_error: null,
        profiles: [{ id: 'alex', name: 'Alex', state: 'free' }],
        consoles: [{ index: 2, name: 'Sala', port: 29089, running: true }],
      },
    });
    await settle();

    const state = store.getState();
    expect(state.consoles.map((c) => c.index)).toEqual([2]);
    expect(state.stale.consoles).toBe(false);
    expect(state.errors.consoles).toBeUndefined();
    expect(state.error).toBeNull();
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

const RESOURCE_EVENTS = {
  status: (bridge) => bridge.emitEvent({ type: 'resync', reason: 'reconnected' }),
  profiles: (bridge) => bridge.emitEvent({ type: 'resync', reason: 'reconnected' }),
  consoles: (bridge) =>
    bridge.emitEvent({
      type: 'game',
      seq: 70,
      console: 1,
      source: 'steam',
      id: '332310',
      state: 'running',
    }),
  games: (bridge) =>
    bridge.emitEvent({
      type: 'library_warning',
      seq: 71,
      warning: { kind: 'changed', console: 1, appid: 332310 },
    }),
};

describe('admin store refresh with events mid-fetch (regression)', () => {
  for (const resource of ['status', 'profiles', 'consoles', 'games']) {
    for (const outcome of ['resolve', 'reject']) {
      it(`${resource} ${outcome}: an event mid-fetch causes exactly one more fetch and ends not stale`, async () => {
        const bridge = makeManualBridge();
        const store = makeStore(bridge);
        await readyWithData(bridge, store);

        const pending = [];
        let calls = 0;
        bridge.setHandler(resource, () => {
          calls += 1;
          if (calls === 1) {
            const next = deferred();
            pending.push(next);
            return next.promise;
          }
          return Promise.resolve(defaultResponses[resource]);
        });

        const first = store.refresh(resource);
        await settle();
        expect(calls).toBe(1);

        RESOURCE_EVENTS[resource](bridge);
        await settle();

        if (outcome === 'resolve') {
          pending[0].resolve(defaultResponses[resource]);
        } else {
          pending[0].reject({
            code: 'daemon_not_ready',
            message: 'daemon is still rebuilding after startup',
            status: 503,
          });
        }
        await first;
        await settle();

        expect(ops(bridge.requests).filter((op) => op === resource)).toHaveLength(2);
        expect(calls).toBe(2);
        const state = store.getState();
        expect(state.stale[resource]).toBe(false);
        expect(state.errors[resource]).toBeUndefined();
      });
    }
  }

  it('accepts in-flight answers while invalidations keep arriving without losing the last refetch', async () => {
    const bridge = makeManualBridge();
    const store = makeStore(bridge);
    await readyWithData(bridge, store);

    const pending = [];
    let calls = 0;
    bridge.setHandler('consoles', () => {
      calls += 1;
      const next = deferred();
      pending.push(next);
      return next.promise;
    });

    const first = store.refresh('consoles');
    await settle();
    for (let round = 0; round < 3; round += 1) {
      bridge.emitEvent({
        type: 'game',
        seq: 80 + round,
        console: 1,
        source: 'steam',
        id: '332310',
        state: 'running',
      });
      await settle();
      expect(calls).toBe(round + 1);
      pending[round].resolve({
        consoles: [
          {
            index: 10 + round,
            name: `Ronda ${round}`,
            port: 28989 + round * 100,
            running: true,
            session: { state: 'idle' },
          },
        ],
      });
      await settle();
      expect(store.getState().consoles[0].index).toBe(10 + round);
      expect(store.getState().stale.consoles).toBe(true);
    }

    expect(calls).toBe(4);
    pending[3].resolve({
      consoles: [
        { index: 99, name: 'Final', port: 29999, running: false, session: { state: 'idle' } },
      ],
    });
    await settle();
    expect(store.getState().consoles[0].index).toBe(99);
    expect(store.getState().stale.consoles).toBe(false);
    await first;
    expect(ops(bridge.requests).filter((op) => op === 'consoles')).toHaveLength(4);
  });
});

describe('admin store rebuild status polling', () => {
  it('retries status at a low bounded rate while connected but the daemon is not ready', async () => {
    vi.useFakeTimers();
    try {
      const bridge = makeManualBridge();
      let ready = false;
      bridge.setResponse('status', () => ({
        ready,
        rebuild_error: ready ? null : 'podman is not answering',
        version: '0.1.0',
      }));
      const store = makeStore(bridge);
      bridge.emitConnection('ready');
      await settle();
      expect(store.getState().ready).toBe(false);
      bridge.clearRequests();

      await vi.advanceTimersByTimeAsync(1000);
      expect(ops(bridge.requests).filter((op) => op === 'status')).toHaveLength(0);
      await vi.advanceTimersByTimeAsync(4000);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === 'status')).toHaveLength(1);
      expect(store.getState().ready).toBe(false);

      ready = true;
      await vi.advanceTimersByTimeAsync(5000);
      await settle();
      expect(store.getState().ready).toBe(true);
      const count = ops(bridge.requests).filter((op) => op === 'status').length;
      await vi.advanceTimersByTimeAsync(30_000);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === 'status')).toHaveLength(count);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('admin store retry of transient refresh failures', () => {
  it('retries with bounded backoff while the daemon is ready and stops after success', async () => {
    vi.useFakeTimers();
    try {
      const bridge = makeManualBridge();
      const store = makeStore(bridge);
      await readyWithData(bridge, store);
      bridge.clearRequests();

      let attempts = 0;
      bridge.setHandler('consoles', () => {
        attempts += 1;
        if (attempts <= 3) {
          return Promise.reject({
            code: 'podman_unavailable',
            message: 'podman is not answering',
            status: 503,
          });
        }
        return Promise.resolve({
          consoles: [
            { index: 5, name: 'Recovered', port: 28989, running: true, session: { state: 'idle' } },
          ],
        });
      });

      await store.refresh('consoles');
      expect(ops(bridge.requests).filter((op) => op === 'consoles')).toHaveLength(1);
      expect(store.getState().stale.consoles).toBe(true);
      expect(store.getState().errors.consoles?.code).toBe('podman_unavailable');

      await vi.advanceTimersByTimeAsync(249);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === 'consoles')).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(1);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === 'consoles')).toHaveLength(2);

      await vi.advanceTimersByTimeAsync(499);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === 'consoles')).toHaveLength(2);
      await vi.advanceTimersByTimeAsync(1);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === 'consoles')).toHaveLength(3);

      await vi.advanceTimersByTimeAsync(999);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === 'consoles')).toHaveLength(3);
      await vi.advanceTimersByTimeAsync(1);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === 'consoles')).toHaveLength(4);
      expect(store.getState().stale.consoles).toBe(false);
      expect(store.getState().consoles[0].name).toBe('Recovered');
      expect(store.getState().errors.consoles).toBeUndefined();

      await vi.advanceTimersByTimeAsync(60_000);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === 'consoles')).toHaveLength(4);
    } finally {
      vi.useRealTimers();
    }
  });

  it('caps the backoff and never overlaps retry timers', async () => {
    vi.useFakeTimers();
    try {
      const bridge = makeManualBridge();
      const store = makeStore(bridge);
      await readyWithData(bridge, store);
      bridge.clearRequests();
      bridge.setFailure('games', {
        code: 'library_unavailable',
        message: 'library is not answering',
        status: 503,
      });

      await store.refresh('games');
      let calls = 1;
      expect(ops(bridge.requests).filter((op) => op === 'games')).toHaveLength(calls);
      expect(vi.getTimerCount()).toBe(1);

      for (const delay of [250, 500, 1000, 2000, 4000, 8000, 16000, 30000, 30000]) {
        await vi.advanceTimersByTimeAsync(delay - 1);
        await settle();
        expect(ops(bridge.requests).filter((op) => op === 'games')).toHaveLength(calls);
        await vi.advanceTimersByTimeAsync(1);
        await settle();
        calls += 1;
        expect(ops(bridge.requests).filter((op) => op === 'games')).toHaveLength(calls);
        expect(vi.getTimerCount()).toBe(1);
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it('stops retrying when the connection is no longer ready or the store is disposed', async () => {
    vi.useFakeTimers();
    try {
      const bridge = makeManualBridge();
      const store = makeStore(bridge);
      await readyWithData(bridge, store);
      bridge.clearRequests();
      bridge.setFailure('status', {
        code: 'daemon_not_ready',
        message: 'daemon is still rebuilding',
        status: 503,
      });

      await store.refresh('status');
      expect(ops(bridge.requests).filter((op) => op === 'status')).toHaveLength(1);
      expect(vi.getTimerCount()).toBe(1);

      bridge.emitConnection('stopped');
      expect(vi.getTimerCount()).toBe(0);
      await vi.advanceTimersByTimeAsync(60_000);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === 'status')).toHaveLength(1);

      bridge.emitConnection('ready');
      await settle(16);
      await settle(16);
      expect(vi.getTimerCount()).toBe(1);
      const beforeDispose = ops(bridge.requests).filter((op) => op === 'status').length;
      store.dispose();
      expect(vi.getTimerCount()).toBe(0);
      await vi.advanceTimersByTimeAsync(60_000);
      await settle();
      expect(ops(bridge.requests).filter((op) => op === 'status')).toHaveLength(beforeDispose);
    } finally {
      vi.useRealTimers();
    }
  });
});
