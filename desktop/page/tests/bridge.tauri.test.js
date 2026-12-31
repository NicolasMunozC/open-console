import { describe, it, expect, vi } from 'vitest';
import { createTauriBridge } from '../src/bridge.tauri.js';

function mocks() {
  const listeners = new Map();
  const invoked = [];
  const unlistened = [];
  const invoke = vi.fn(async (cmd, args) => {
    invoked.push([cmd, args]);
    if (cmd === 'admin_request') return { ok: true };
    return null;
  });
  const listen = vi.fn(async (event, handler) => {
    listeners.set(event, handler);
    return () => unlistened.push(event);
  });
  return { invoke, listen, listeners, invoked, unlistened };
}

const settle = () => new Promise((r) => setTimeout(r, 0));

describe('Tauri admin bridge adapter', () => {
  it('listens to admin:connection and admin:event and asks the host to replay', async () => {
    const m = mocks();
    const b = createTauriBridge(m);
    const states = [];
    const events = [];
    b.onConnection((state) => states.push(state));
    b.onEvent((event) => events.push(event));
    await settle();

    expect(m.listen).toHaveBeenCalledWith('admin:connection', expect.any(Function));
    expect(m.listen).toHaveBeenCalledWith('admin:event', expect.any(Function));
    expect(m.invoked.filter(([cmd]) => cmd === 'admin_ready')).toHaveLength(1);

    m.listeners.get('admin:connection')({ payload: 'ready' });
    const event = { type: 'state', seq: 2, snapshot: { ready: true } };
    m.listeners.get('admin:event')({ payload: event });
    expect(states).toEqual(['ready']);
    expect(events).toEqual([event]);
  });

  it('replays the latest connection state to a late subscriber', async () => {
    const m = mocks();
    const b = createTauriBridge(m);
    b.onConnection(() => {});
    b.onEvent(() => {});
    await settle();
    m.listeners.get('admin:connection')({ payload: 'rebuilding' });
    const late = [];
    b.onConnection((state) => late.push(state));
    expect(late).toEqual(['rebuilding']);
  });

  it('sends allow-listed operations through admin_request and preserves error shape', async () => {
    const m = mocks();
    const b = createTauriBridge(m);
    const result = await b.request({ op: 'start_console', console: 1 });
    expect(result).toEqual({ ok: true });
    expect(m.invoked).toContainEqual([
      'admin_request',
      { operation: { op: 'start_console', console: 1 } },
    ]);

    const error = { code: 'console_busy', message: 'console 1 is busy', status: 409 };
    const failing = createTauriBridge({
      invoke: vi.fn(async () => {
        throw error;
      }),
      listen: vi.fn(async () => () => {}),
    });
    await expect(failing.request({ op: 'start_console', console: 1 })).rejects.toEqual(error);
  });

  it('runs the doctor through the no-argument command and preserves error shape', async () => {
    const m = mocks();
    const b = createTauriBridge(m);
    await b.runDoctor();
    expect(m.invoked).toContainEqual(['run_doctor', undefined]);
    const error = {
      code: 'doctor_unsupported',
      message: 'the installed ocd is an older version without the doctor command',
    };
    const failing = createTauriBridge({
      invoke: vi.fn(async () => {
        throw error;
      }),
      listen: vi.fn(async () => () => {}),
    });
    await expect(failing.runDoctor()).rejects.toEqual(error);
  });

  it('runs a doctor action through the allow-listed host command and preserves error shape', async () => {
    const m = mocks();
    const b = createTauriBridge(m);
    const action = { id: 'firewall_check', consoles: [1, 2] };
    await b.runDoctorAction(action);
    expect(m.invoked).toContainEqual(['run_doctor_action', { action }]);
    const error = {
      code: 'action_cancelled',
      message: 'authorization cancelled (pkexec exit 126)',
    };
    const failing = createTauriBridge({
      invoke: vi.fn(async () => {
        throw error;
      }),
      listen: vi.fn(async () => () => {}),
    });
    await expect(failing.runDoctorAction(action)).rejects.toEqual(error);
  });

  it('opens the console firewall through the narrow validated command only', async () => {
    const m = mocks();
    const b = createTauriBridge(m);
    await b.openFirewall(2);
    expect(m.invoked).toContainEqual(['open_console_firewall', { console: 2 }]);
    const before = m.invoked.length;
    await expect(b.openFirewall(0)).rejects.toMatchObject({ code: 'invalid_console' });
    await expect(b.openFirewall(9)).rejects.toMatchObject({ code: 'invalid_console' });
    await expect(b.openFirewall('2')).rejects.toMatchObject({ code: 'invalid_console' });
    expect(m.invoked).toHaveLength(before);

    const failing = createTauriBridge({
      invoke: vi.fn(async () => {
        throw { code: 'firewall_cancelled', message: 'authorization cancelled' };
      }),
      listen: vi.fn(async () => () => {}),
    });
    await expect(failing.openFirewall(1)).rejects.toEqual({
      code: 'firewall_cancelled',
      message: 'authorization cancelled',
    });
  });

  it('unsubscribes callbacks and tolerates a missing Tauri host', async () => {
    const m = mocks();
    const b = createTauriBridge(m);
    const states = [];
    const off = b.onConnection((state) => states.push(state));
    b.onEvent(() => {});
    await settle();
    off();
    b.onEvent(() => {});
    m.listeners.get('admin:connection')({ payload: 'ready' });
    expect(states).toHaveLength(0);

    const failing = createTauriBridge({
      invoke: vi.fn(async () => {
        throw new Error('no tauri');
      }),
      listen: vi.fn(async () => {
        throw new Error('no tauri');
      }),
    });
    expect(() => {
      failing.onConnection(() => {});
      failing.onEvent(() => {});
    }).not.toThrow();
    await expect(failing.request({ op: 'status' })).rejects.toMatchObject({
      code: 'host_unavailable',
    });
    await settle();
  });
});

async function flushMicrotasks(rounds = 12) {
  for (let i = 0; i < rounds; i += 1) await Promise.resolve();
}

describe('Tauri bridge admin_ready retry', () => {
  it('retries admin_ready with backoff on a healthy host and recovers', async () => {
    vi.useFakeTimers();
    try {
      const listeners = new Map();
      const unlistened = [];
      const readyCalls = [];
      const invoke = vi.fn(async (cmd) => {
        if (cmd === 'admin_ready') {
          readyCalls.push(Date.now());
          if (readyCalls.length <= 2) throw new Error('host busy');
        }
        return null;
      });
      const listen = vi.fn(async (event, handler) => {
        listeners.set(event, handler);
        return () => {
          listeners.delete(event);
          unlistened.push(event);
        };
      });

      const b = createTauriBridge({ invoke, listen });
      const states = [];
      const events = [];
      const offConnection = b.onConnection((state) => states.push(state));
      const offEvent = b.onEvent((event) => events.push(event));
      await flushMicrotasks();

      expect(readyCalls).toHaveLength(1);
      expect(listeners.size).toBe(2);
      expect(listeners.get('admin:connection')).toBeTypeOf('function');

      await vi.advanceTimersByTimeAsync(249);
      await flushMicrotasks();
      expect(readyCalls).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(1);
      await flushMicrotasks();
      expect(readyCalls).toHaveLength(2);

      await vi.advanceTimersByTimeAsync(499);
      await flushMicrotasks();
      expect(readyCalls).toHaveLength(2);
      await vi.advanceTimersByTimeAsync(1);
      await flushMicrotasks();
      expect(readyCalls).toHaveLength(3);

      await vi.advanceTimersByTimeAsync(60_000);
      await flushMicrotasks();
      expect(readyCalls).toHaveLength(3);
      expect(listeners.size).toBe(2);

      listeners.get('admin:connection')({ payload: 'stopped' });
      const event = { type: 'state', seq: 1, snapshot: { ready: false } };
      listeners.get('admin:event')({ payload: event });
      expect(states).toEqual(['stopped']);
      expect(events).toEqual([event]);

      offConnection();
      offEvent();
      await flushMicrotasks();
      expect(unlistened.sort()).toEqual(['admin:connection', 'admin:event']);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it('caps admin_ready retry backoff and stops retrying when the last subscriber leaves', async () => {
    vi.useFakeTimers();
    try {
      const listeners = new Map();
      let readyCalls = 0;
      const invoke = vi.fn(async (cmd) => {
        if (cmd === 'admin_ready') {
          readyCalls += 1;
          throw new Error('host still busy');
        }
        return null;
      });
      const listen = vi.fn(async (event, handler) => {
        listeners.set(event, handler);
        return () => listeners.delete(event);
      });
      const b = createTauriBridge({ invoke, listen });
      const off = b.onConnection(() => {});
      await flushMicrotasks();
      expect(readyCalls).toBe(1);

      for (const delay of [250, 500, 1000, 2000, 4000, 8000, 16000, 30000, 30000]) {
        const before = readyCalls;
        await vi.advanceTimersByTimeAsync(delay - 1);
        await flushMicrotasks();
        expect(readyCalls).toBe(before);
        await vi.advanceTimersByTimeAsync(1);
        await flushMicrotasks();
        expect(readyCalls).toBe(before + 1);
      }

      off();
      await flushMicrotasks();
      const stoppedAt = readyCalls;
      expect(listeners.size).toBe(0);
      expect(vi.getTimerCount()).toBe(0);
      await vi.advanceTimersByTimeAsync(60_000);
      await flushMicrotasks();
      expect(readyCalls).toBe(stoppedAt);
    } finally {
      vi.useRealTimers();
    }
  });

  it('does not retry when Tauri is absent (listen fails)', async () => {
    vi.useFakeTimers();
    try {
      const listen = vi.fn(async () => {
        throw new Error('no tauri');
      });
      const invoke = vi.fn(async () => null);
      const b = createTauriBridge({ invoke, listen });
      b.onConnection(() => {});
      await flushMicrotasks();
      expect(listen).toHaveBeenCalledTimes(1);
      expect(invoke).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(60_000);
      await flushMicrotasks();
      expect(listen).toHaveBeenCalledTimes(1);
      expect(invoke).not.toHaveBeenCalled();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('Tauri bridge start/stop races', () => {
  it('cleans up when unsubscribed while listen is pending and never duplicates listeners', async () => {
    const active = new Map();
    const unlistened = [];
    const pending = [];
    const invoke = vi.fn(async () => null);
    const listen = vi.fn((event, handler) => {
      if (!active.has(event)) active.set(event, new Set());
      active.get(event).add(handler);
      return new Promise((resolve) => {
        pending.push({
          event,
          handler,
          resolve: () =>
            resolve(() => {
              active.get(event)?.delete(handler);
              unlistened.push(event);
            }),
        });
      });
    });
    const b = createTauriBridge({ invoke, listen });

    const off = b.onConnection(() => {});
    expect(listen).toHaveBeenCalledTimes(1);
    expect(pending).toHaveLength(1);
    off();
    pending.shift().resolve();
    await settle();

    expect(unlistened).toEqual(['admin:connection']);
    expect(active.get('admin:connection')?.size ?? 0).toBe(0);
    expect(listen).toHaveBeenCalledTimes(1);
    expect(invoke).not.toHaveBeenCalled();

    const states = [];
    const events = [];
    const offConnection = b.onConnection((state) => states.push(state));
    const offEvent = b.onEvent((event) => events.push(event));
    expect(listen).toHaveBeenCalledTimes(2);
    expect(pending).toHaveLength(1);
    pending.shift().resolve();
    await settle();
    expect(listen).toHaveBeenCalledTimes(3);
    expect(pending).toHaveLength(1);
    pending.shift().resolve();
    await settle();

    expect(invoke).toHaveBeenCalledTimes(1);
    expect(active.get('admin:connection')?.size).toBe(1);
    expect(active.get('admin:event')?.size).toBe(1);
    for (const handler of active.get('admin:connection')) {
      handler({ payload: 'ready' });
    }
    for (const handler of active.get('admin:event')) {
      handler({ payload: { type: 'resync', reason: 'reconnected' } });
    }
    expect(states).toEqual(['ready']);
    expect(events).toEqual([{ type: 'resync', reason: 'reconnected' }]);

    offConnection();
    offEvent();
    await settle();
    expect(active.get('admin:connection')?.size ?? 0).toBe(0);
    expect(active.get('admin:event')?.size ?? 0).toBe(0);
  });
});
