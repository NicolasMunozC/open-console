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
