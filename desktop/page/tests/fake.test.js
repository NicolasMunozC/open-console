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

  it('has sample profiles and saves, validates profile creation and imports saves', async () => {
    const bridge = make('?connection=ready', { autoConnect: false });
    const profiles = await bridge.request({ op: 'profiles' });
    expect(profiles.profiles.some((p) => p.state === 'in_use')).toBe(true);
    expect(profiles.profiles.some((p) => p.state === 'free')).toBe(true);
    const saves = await bridge.request({ op: 'profile_saves', profile: 'alex' });
    expect(saves.games.some((g) => g.in_profile && g.pc_has_data)).toBe(true);
    const fresh = saves.games.find((g) => !g.in_profile && g.pc_has_data);
    expect(fresh).toBeTruthy();

    const imported = await bridge.request({
      op: 'import_saves',
      profile: 'alex',
      source: fresh.source,
      id: fresh.id,
      replace: false,
    });
    expect(imported.imported.bytes).toBeGreaterThan(0);
    expect(imported.imported.files).toBeGreaterThan(0);
    expect(imported.imported.replaced).toBe(false);
    await expect(
      bridge.request({
        op: 'import_saves',
        profile: 'alex',
        source: fresh.source,
        id: fresh.id,
        replace: false,
      }),
    ).rejects.toMatchObject({ code: 'saves_already_present' });
    const replaced = await bridge.request({
      op: 'import_saves',
      profile: 'alex',
      source: fresh.source,
      id: fresh.id,
      replace: true,
    });
    expect(replaced.imported.replaced).toBe(true);
    expect(typeof replaced.imported.backup).toBe('string');

    await expect(
      bridge.request({
        op: 'add_profile',
        id: 'alex',
        name: 'Alex',
        home: '/home/example/profiles/alex',
      }),
    ).rejects.toMatchObject({ code: 'invalid_config' });
    await expect(
      bridge.request({
        op: 'add_profile',
        id: '../x',
        name: 'Mal',
        home: '/home/example/profiles/x',
      }),
    ).rejects.toMatchObject({
      code: 'invalid_operation',
      message:
        "invalid profile id '../x': must be 1-32 characters of a-z, 0-9, '-' or '_', starting with a letter or digit",
    });
    await expect(
      bridge.request({
        op: 'add_profile',
        id: 'Mi Perfil',
        name: 'Mi',
        home: '/home/example/profiles/mi',
      }),
    ).rejects.toMatchObject({
      code: 'invalid_operation',
      message:
        "invalid profile id 'Mi Perfil': must be 1-32 characters of a-z, 0-9, '-' or '_', starting with a letter or digit",
    });
    await expect(
      bridge.request({ op: 'profile_saves', profile: 'Mi Perfil' }),
    ).rejects.toMatchObject({ code: 'invalid_operation' });
    await expect(
      bridge.request({
        op: 'import_saves',
        profile: 'Mi Perfil',
        source: 'steam',
        id: '332310',
        replace: false,
      }),
    ).rejects.toMatchObject({ code: 'invalid_operation' });
    await expect(
      bridge.request({ op: 'pick_profile', console: 1, profile: 'Mi Perfil' }),
    ).rejects.toMatchObject({ code: 'invalid_operation' });
    const added = await bridge.request({
      op: 'add_profile',
      id: 'carla',
      name: 'Carla',
      home: '/home/example/profiles/carla',
    });
    expect(added.profile).toEqual({ id: 'carla', name: 'Carla' });
    const after = await bridge.request({ op: 'profiles' });
    expect(after.profiles.some((p) => p.id === 'carla')).toBe(true);
    bridge.dispose();
  });

  it('supports empty and import scenario query options', async () => {
    const emptyProfiles = make('?connection=ready&profiles=empty', { autoConnect: false });
    expect((await emptyProfiles.request({ op: 'profiles' })).profiles).toEqual([]);
    emptyProfiles.dispose();

    const emptySaves = make('?connection=ready&saves=empty', { autoConnect: false });
    expect((await emptySaves.request({ op: 'profile_saves', profile: 'alex' })).games).toEqual(
      [],
    );
    emptySaves.dispose();

    const failing = make('?connection=ready&import_error=insufficient_space', {
      autoConnect: false,
    });
    await expect(
      failing.request({
        op: 'import_saves',
        profile: 'alex',
        source: 'steam',
        id: '367520',
        replace: false,
      }),
    ).rejects.toMatchObject({ code: 'insufficient_space', status: 507 });
    failing.dispose();

    const slow = make('?connection=ready&import=slow', { autoConnect: false });
    const pending = slow.request({
      op: 'import_saves',
      profile: 'alex',
      source: 'steam',
      id: '367520',
      replace: false,
    });
    vi.advanceTimersByTime(10_000);
    await expect(pending).resolves.toMatchObject({ profile: 'alex' });
    slow.dispose();

    const drop = make('?connection=ready&import=drop', { autoConnect: false });
    const dropped = drop.request({
      op: 'import_saves',
      profile: 'alex',
      source: 'steam',
      id: '367520',
      replace: false,
    });
    vi.advanceTimersByTime(3_000);
    await expect(dropped).rejects.toMatchObject({ code: 'transport' });
    drop.dispose();
  });

  it('creates consoles at the first free index and opens the firewall with scenarios', async () => {
    const empty = make('?connection=ready&consoles=empty', { autoConnect: false });
    const events = [];
    empty.onEvent((event) => events.push(event));
    const created = await empty.request({ op: 'add_console', name: 'Sala' });
    expect(created.console).toEqual({ index: 1, name: 'Sala', port: 28989 });
    const after = await empty.request({ op: 'consoles' });
    expect(after.consoles.map((item) => item.index)).toEqual([1]);
    expect(events.some((event) => event.type === 'state')).toBe(true);
    const second = await empty.request({ op: 'add_console', name: '' });
    expect(second.console).toEqual({ index: 2, name: 'Open Console 2', port: 29089 });
    await expect(empty.openFirewall(1)).resolves.toBeNull();
    await expect(empty.openFirewall(0)).rejects.toMatchObject({ code: 'invalid_console' });
    empty.dispose();

    for (const [scenario, code] of [
      ['cancel', 'firewall_cancelled'],
      ['missing', 'firewall_helper_missing'],
      ['fail', 'firewall_failed'],
    ]) {
      const bridge = make(`?connection=ready&firewall=${scenario}`, { autoConnect: false });
      await expect(bridge.openFirewall(1)).rejects.toMatchObject({ code });
      bridge.dispose();
    }
  });

  it('pairs a waiting Moonlight request, keeps one device per console and supports pairing scenarios', async () => {
    const bridge = make('?connection=ready', { autoConnect: false });
    await bridge.request({ op: 'start_console', console: 2 });
    const devices = await bridge.request({ op: 'devices', console: 2 });
    expect(devices.devices).toEqual([]);
    const one = await bridge.request({ op: 'devices', console: 1 });
    expect(one.devices.length).toBeGreaterThan(0);
    await expect(bridge.request({ op: 'pairing_requests', console: 1 })).resolves.toBeTruthy();
    await expect(bridge.request({ op: 'pairing_requests', console: 2 })).resolves.toMatchObject({
      requests: [expect.objectContaining({ name: expect.any(String) })],
    });
    const waiting = (await bridge.request({ op: 'pairing_requests', console: 2 })).requests[0];
    await expect(
      bridge.request({ op: 'pairing_pin', console: 2, pin: '0000', request: waiting.id }),
    ).rejects.toMatchObject({ code: 'pin_rejected' });
    await expect(
      bridge.request({ op: 'pairing_pin', console: 2, pin: '12', request: waiting.id }),
    ).rejects.toMatchObject({ code: 'invalid_pin' });
    await expect(
      bridge.request({ op: 'pairing_pin', console: 2, pin: '1234', request: 'f'.repeat(32) }),
    ).rejects.toMatchObject({ code: 'pairing_request_not_found' });
    const paired = await bridge.request({
      op: 'pairing_pin',
      console: 2,
      pin: '0123',
      name: 'deck',
      request: waiting.id,
    });
    expect(paired.paired).toMatchObject({ name: 'deck', enabled: true });
    const afterPair = await bridge.request({ op: 'devices', console: 2 });
    expect(afterPair.devices.map((device) => device.name)).toEqual(['deck']);
    await expect(
      bridge.request({ op: 'pairing_pin', console: 2, pin: '1234', name: 'other' }),
    ).rejects.toMatchObject({ code: 'console_has_device' });
    const removed = await bridge.request({
      op: 'unpair_device',
      console: 2,
      uuid: afterPair.devices[0].uuid,
    });
    expect(removed.removed).toBe(true);
    await expect(
      bridge.request({ op: 'unpair_device', console: 2, uuid: 'missing' }),
    ).rejects.toMatchObject({ code: 'device_not_found' });

    await bridge.request({ op: 'stop_console', console: 2 });
    await expect(bridge.request({ op: 'devices', console: 2 })).rejects.toMatchObject({
      code: 'console_not_running',
    });
    await expect(bridge.request({ op: 'pairing_requests', console: 2 })).rejects.toMatchObject({
      code: 'console_not_running',
    });
    bridge.dispose();

    const several = make('?connection=ready&pairing=several', { autoConnect: false });
    await several.request({ op: 'start_console', console: 2 });
    expect((await several.request({ op: 'pairing_requests', console: 2 })).requests).toHaveLength(2);
    several.dispose();

    const none = make('?connection=ready&pairing=none', { autoConnect: false });
    await none.request({ op: 'start_console', console: 2 });
    expect((await none.request({ op: 'pairing_requests', console: 2 })).requests).toEqual([]);
    none.dispose();

    const timeout = make('?connection=ready&pairing=timeout', { autoConnect: false });
    await timeout.request({ op: 'start_console', console: 2 });
    const asked = (await timeout.request({ op: 'pairing_requests', console: 2 })).requests[0];
    await expect(
      timeout.request({ op: 'pairing_pin', console: 2, pin: '1234', request: asked.id }),
    ).rejects.toMatchObject({ code: 'pairing_timeout' });
    timeout.dispose();

    const hasDevice = make('?connection=ready&pairing=has_device', { autoConnect: false });
    await hasDevice.request({ op: 'start_console', console: 2 });
    const req = (await hasDevice.request({ op: 'pairing_requests', console: 2 })).requests[0];
    await expect(
      hasDevice.request({ op: 'pairing_pin', console: 2, pin: '1234', request: req.id }),
    ).rejects.toMatchObject({ code: 'console_has_device' });
    hasDevice.dispose();

    const expired = make('?connection=ready&pairing=expired', { autoConnect: false });
    await expired.request({ op: 'start_console', console: 2 });
    const expiring = (await expired.request({ op: 'pairing_requests', console: 2 })).requests[0];
    expect(expiring).toBeTruthy();
    expect((await expired.request({ op: 'pairing_requests', console: 2 })).requests).toEqual([]);
    await expect(
      expired.request({ op: 'pairing_pin', console: 2, pin: '1234', request: expiring.id }),
    ).rejects.toMatchObject({ code: 'pairing_request_not_found' });
    expired.dispose();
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
