import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import {
  createFakeBridge,
  FAKE_BRIDGE_MARKER,
  FAKE_CONNECT_MS,
} from '../src/bridge.fake.js';

function make(query = '', extra = {}) {
  const bridge = createFakeBridge({ query, ...extra });
  return bridge;
}

describe('fake admin bridge', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('starts connecting, becomes ready and emits a snapshot for browser development', () => {
    expect(FAKE_BRIDGE_MARKER).toBe('FAKE_BRIDGE_MARKER');
    const bridge = make();
    const connections = [];
    const events = [];
    bridge.onConnection((state) => connections.push(state));
    bridge.onEvent((event) => events.push(event));
    expect(connections[0]).toBe('connecting');
    vi.advanceTimersByTime(FAKE_CONNECT_MS);
    expect(connections[connections.length - 1]).toBe('ready');
    const snapshot = events.find((event) => event.type === 'snapshot');
    expect(snapshot).toBeTruthy();
    expect(snapshot.snapshot.ready).toBe(true);
    expect(snapshot.snapshot.profiles.length).toBeGreaterThan(0);
    expect(snapshot.snapshot.consoles.length).toBeGreaterThan(0);
    bridge.dispose();
  });

  it('answers the allowed operations with fake data and refuses unknown ones', async () => {
    const bridge = make('?connection=ready', { autoConnect: false });
    const status = await bridge.request({ op: 'status' });
    expect(status.ready).toBe(true);
    const consoles = await bridge.request({ op: 'consoles' });
    expect(Array.isArray(consoles.consoles)).toBe(true);
    const profiles = await bridge.request({ op: 'profiles' });
    expect(Array.isArray(profiles.profiles)).toBe(true);
    const games = await bridge.request({ op: 'games' });
    expect(Array.isArray(games.games)).toBe(true);
    await expect(
      bridge.request({ op: 'exec', path: '/status' }),
    ).rejects.toMatchObject({ code: 'invalid_operation' });
    await expect(bridge.request({})).rejects.toMatchObject({ code: 'invalid_operation' });
    expect(bridge.requests.length).toBe(4);
    bridge.dispose();
  });

  it('supports debug connection/event injection and ?connection= scenarios', () => {
    const stopped = make('?connection=stopped', { autoConnect: false });
    const seen = [];
    stopped.onConnection((state) => seen.push(state));
    expect(seen[0]).toBe('stopped');
    stopped.dispose();

    const rebuilding = make('?connection=rebuilding', { autoConnect: false });
    const rebuild = [];
    rebuilding.onConnection((state) => rebuild.push(state));
    expect(rebuild[0]).toBe('rebuilding');
    rebuilding.dispose();

    const bridge = make('?connection=ready', { autoConnect: false });
    const events = [];
    bridge.onEvent((event) => events.push(event));
    bridge.debugEmitEvent({ type: 'library_warning', seq: 2, warning: { kind: 'changed' } });
    expect(events).toHaveLength(1);
    expect(events[0].type).toBe('library_warning');
    bridge.dispose();
  });

  it('mutates consoles on start/stop and supports the empty scenario', async () => {
    const bridge = make('?connection=ready', { autoConnect: false });
    const started = await bridge.request({ op: 'start_console', console: 2 });
    expect(started.running).toBe(true);
    const consoles = await bridge.request({ op: 'consoles' });
    expect(consoles.consoles.find((item) => item.index === 2).running).toBe(true);
    await expect(bridge.request({ op: 'start_console', console: 2 })).rejects.toMatchObject({
      code: 'console_already_running',
    });
    const stopped = await bridge.request({ op: 'stop_console', console: 1 });
    expect(stopped.running).toBe(false);
    await expect(bridge.request({ op: 'stop_console', console: 9 })).rejects.toMatchObject({
      code: 'console_not_found',
    });
    bridge.dispose();

    const empty = make('?connection=ready&consoles=empty', { autoConnect: false });
    const list = await empty.request({ op: 'consoles' });
    expect(list.consoles).toEqual([]);
    empty.dispose();
  });

  it('stops timers and callbacks on dispose', () => {
    const bridge = make();
    const connections = [];
    bridge.onConnection((state) => connections.push(state));
    const before = connections.length;
    bridge.dispose();
    vi.advanceTimersByTime(FAKE_CONNECT_MS * 2);
    expect(connections).toHaveLength(before);
  });
});
