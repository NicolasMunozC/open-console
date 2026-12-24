import { describe, it, expect, vi } from 'vitest';
import { createTauriBridge } from '../src/bridge.tauri.js';

function mocks() {
  const listeners = new Map();
  const invoked = [];
  const unlistened = [];
  const invoke = vi.fn(async (cmd, args) => {
    invoked.push([cmd, args]);
    return null;
  });
  const listen = vi.fn(async (event, handler) => {
    listeners.set(event, handler);
    return () => unlistened.push(event);
  });
  return { invoke, listen, listeners, invoked, unlistened };
}

const settle = () => new Promise((r) => setTimeout(r, 0));

describe('Tauri bridge adapter', () => {
  it('listens to launcher:state and launcher:input and asks for the initial state', async () => {
    const m = mocks();
    const b = createTauriBridge(m);
    const states = [];
    const inputs = [];
    b.onState((s) => states.push(s));
    b.onInput((e) => inputs.push(e));
    await settle();

    expect(m.listen).toHaveBeenCalledWith('launcher:state', expect.any(Function));
    expect(m.listen).toHaveBeenCalledWith('launcher:input', expect.any(Function));
    expect(m.invoked.filter(([cmd]) => cmd === 'launcher_ready')).toHaveLength(1);

    const state = { version: 1, screen: 'profiles' };
    m.listeners.get('launcher:state')({ payload: state });
    m.listeners.get('launcher:input')({ payload: 'accept' });
    expect(states).toEqual([state]);
    expect(inputs).toEqual(['accept']);
  });

  it('replays the latest state to a late subscriber', async () => {
    const m = mocks();
    const b = createTauriBridge(m);
    b.onState(() => {});
    await settle();
    const state = { version: 1, screen: 'games' };
    m.listeners.get('launcher:state')({ payload: state });
    const late = [];
    b.onState((s) => late.push(s));
    expect(late).toEqual([state]);
  });

  it('sends actions through the launcher_send command', async () => {
    const m = mocks();
    const b = createTauriBridge(m);
    b.send('pick_profile', 'alex');
    b.send('retry');
    await settle();
    expect(m.invoked).toContainEqual(['launcher_send', { action: 'pick_profile', arg: 'alex' }]);
    expect(m.invoked).toContainEqual(['launcher_send', { action: 'retry', arg: null }]);
  });

  it('unsubscribes callbacks and tolerates a missing Tauri host', async () => {
    const m = mocks();
    const b = createTauriBridge(m);
    const states = [];
    const off = b.onState((s) => states.push(s));
    b.onInput(() => {});
    await settle();
    off();
    m.listeners.get('launcher:state')({ payload: { version: 1 } });
    expect(states).toEqual([]);

    const failing = createTauriBridge({
      invoke: vi.fn(async () => {
        throw new Error('no tauri');
      }),
      listen: vi.fn(async () => {
        throw new Error('no tauri');
      }),
    });
    expect(() => {
      failing.onState(() => {});
      failing.onInput(() => {});
      failing.send('retry');
    }).not.toThrow();
    await settle();
  });
});
