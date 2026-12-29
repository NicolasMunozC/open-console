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

  it('includes detected, %command%, unavailable, ready and emulator games in the fake listing', async () => {
    const bridge = make('?connection=ready', { autoConnect: false });
    const { games } = await bridge.request({ op: 'games' });
    const local = games.filter((game) => game.source === 'local');
    const detectedPlain = local.find((game) => game.detected && Array.isArray(game.args) && game.args.length > 0 && game.args.includes('arg with spaces'));
    expect(detectedPlain).toBeTruthy();
    expect(detectedPlain.launch_options).toContain('arg with spaces');
    const command = local.find((game) => game.detected && game.launch_options?.includes('%command%'));
    expect(command).toBeTruthy();
    expect(command.args).toBeUndefined();
    expect(command.reason).toBeTruthy();
    const unavailable = local.find((game) => game.state === 'unavailable');
    expect(unavailable).toBeTruthy();
    expect(unavailable.reason).toBeTruthy();
    const ready = local.find((game) => game.state === 'ready' && !game.detected);
    expect(ready).toBeTruthy();
    const emulator = local.filter((game) => game.detected && game.dir?.includes('RetroArch'));
    expect(emulator).toHaveLength(2);
    expect(new Set(emulator.map((game) => game.id)).size).toBe(2);
    bridge.dispose();
  });

  it('rescans, confirms with from or a hint, adds ready games, removes and tests with result', async () => {
    const bridge = make('?connection=ready', { autoConnect: false });
    const events = [];
    bridge.onEvent((event) => events.push(event));

    const scanned = await bridge.request({ op: 'rescan_games' });
    expect(Array.isArray(scanned.games)).toBe(true);
    const before = scanned.games;
    const detected = before.find((game) => game.detected && Array.isArray(game.args) && game.args.length > 0);
    expect(detected).toBeTruthy();

    const confirmed = await bridge.request({
      op: 'confirm_game',
      id: detected.id,
      name: 'Confirmed Detected',
      dir: detected.dir,
      exe: detected.exe,
      args: detected.args,
      proton: detected.proton,
      from: detected.id,
    });
    expect(confirmed.game).toMatchObject({ id: detected.id, name: 'Confirmed Detected', state: 'pending' });
    expect(confirmed.linked_shortcut).toBe(detected.id);
    const afterConfirm = (await bridge.request({ op: 'games' })).games;
    expect(afterConfirm.some((game) => game.id === detected.id && game.detected === true)).toBe(false);
    expect(afterConfirm.some((game) => game.id === detected.id && game.state === 'pending')).toBe(true);

    const hinted = await bridge.request({
      op: 'confirm_game',
      id: 'retro-custom',
      name: 'Retro Custom',
      dir: '/home/ana/Juegos/RetroArch',
      exe: detected.exe,
      args: [],
    });
    expect(hinted.linked_shortcut).toBeNull();
    expect(hinted.link_hint?.shortcuts?.length).toBeGreaterThan(0);
    expect(hinted.hint).toContain('--from');

    const added = await bridge.request({
      op: 'add_game',
      id: 'manual-ready',
      name: 'Manual Ready',
      dir: '/home/ana/Juegos/Manual',
      exe: 'Manual.exe',
      args: ['--one two'],
      proton: 'GE-Proton11-14',
    });
    expect(added.game).toMatchObject({ id: 'manual-ready', state: 'ready' });
    await expect(
      bridge.request({
        op: 'add_game',
        id: 'manual-ready',
        name: 'Again',
        dir: '/home/ana/Juegos/Manual',
        exe: 'Manual.exe',
      }),
    ).rejects.toMatchObject({ code: 'invalid_config' });

    await bridge.request({ op: 'start_console', console: 2 });
    const launched = await bridge.request({
      op: 'test_game',
      console: 2,
      id: 'manual-ready',
      profile: 'alex',
    }).catch((err) => err);
    expect(launched.code).toBe('game_not_pending');

    const pending = afterConfirm.find((game) => game.id === detected.id);
    expect(pending).toBeTruthy();
    await expect(
      bridge.request({ op: 'test_game', console: 2, id: detected.id, profile: 'bea' }),
    ).rejects.toMatchObject({ code: 'profile_in_use' });
    const started = await bridge.request({
      op: 'test_game',
      console: 2,
      id: detected.id,
      profile: 'alex',
    });
    expect(started.test_launch).toEqual({ source: 'local', id: detected.id, profile: 'alex' });
    const consoles = (await bridge.request({ op: 'consoles' })).consoles;
    expect(consoles.find((c) => c.index === 2).session.game).toMatchObject({
      source: 'local',
      id: detected.id,
      state: 'running',
    });
    const refused = await bridge.request({
      op: 'test_game_result',
      id: detected.id,
      worked: true,
      reason: 'not allowed',
    }).catch((err) => err);
    expect(['invalid_operation', 'bad_request']).toContain(refused.code);
    const badResult = await bridge.request({
      op: 'test_game_result',
      id: detected.id,
      worked: false,
      reason: '',
    }).catch((err) => err);
    expect(badResult.code).toBe('invalid_operation');

    const failed = await bridge.request({
      op: 'test_game_result',
      id: detected.id,
      worked: false,
      reason: 'pantalla negra',
    });
    expect(failed.game).toMatchObject({ id: detected.id, state: 'pending', reason: 'pantalla negra' });
    await expect(
      bridge.request({ op: 'test_game_result', id: detected.id, worked: true }),
    ).rejects.toMatchObject({ code: 'test_not_started' });

    await bridge.request({
      op: 'test_game',
      console: 2,
      id: detected.id,
      profile: 'alex',
    });
    const worked = await bridge.request({ op: 'test_game_result', id: detected.id, worked: true });
    expect(worked.game).toMatchObject({ id: detected.id, state: 'ready', reason: null });
    expect(events.some((event) => event.type === 'games_changed')).toBe(true);

    const removed = await bridge.request({ op: 'remove_game', id: detected.id });
    expect(removed.removed).toEqual({ id: detected.id });
    await expect(bridge.request({ op: 'remove_game', id: detected.id })).rejects.toMatchObject({
      code: 'game_not_found',
    });
    bridge.dispose();
  });

  it('supports test failure and unknown scenarios', async () => {
    const fail = make('?connection=ready&test=fail', { autoConnect: false });
    await fail.request({ op: 'confirm_game', id: 'g1', name: 'G1', dir: '/home/ana/Juegos/G1', exe: 'G.exe', args: [] });
    await fail.request({ op: 'start_console', console: 2 });
    await expect(
      fail.request({ op: 'test_game', console: 2, id: 'g1', profile: 'alex' }),
    ).rejects.toMatchObject({ code: 'game_not_available' });
    fail.dispose();

    const unknown = make('?connection=ready&test=unknown', { autoConnect: false });
    await unknown.request({ op: 'confirm_game', id: 'g2', name: 'G2', dir: '/home/ana/Juegos/G2', exe: 'G.exe', args: [] });
    await unknown.request({ op: 'start_console', console: 2 });
    await expect(
      unknown.request({ op: 'test_game', console: 2, id: 'g2', profile: 'alex' }),
    ).rejects.toMatchObject({ code: 'transport' });
    unknown.dispose();
  });

  it('allows add_profile without home and rejects an empty home', async () => {
    const bridge = make('?connection=ready', { autoConnect: false });
    const added = await bridge.request({ op: 'add_profile', id: 'default-home', name: 'Default Home' });
    expect(added.profile).toEqual({ id: 'default-home', name: 'Default Home' });
    expect(
      (await bridge.request({ op: 'profiles' })).profiles.some((p) => p.id === 'default-home'),
    ).toBe(true);
    await expect(
      bridge.request({ op: 'add_profile', id: 'empty-home', name: 'Empty', home: '' }),
    ).rejects.toMatchObject({ code: 'invalid_config' });
    bridge.dispose();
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

describe('fake bridge edit and free-console happy path', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('edits a configured game: ready changes become pending, unchanged stays ready, and refusals show', async () => {
    const bridge = make('?connection=ready', { autoConnect: false });
    const ready = {
      op: 'confirm_game',
      id: 'example-local',
      name: 'Example local game',
      dir: '/home/ana/Juegos/Example local game',
      exe: 'Example.exe',
      args: ['--windowed'],
      proton: 'Proton - Experimental',
      no_conhost: true,
      edit: true,
    };
    const unchanged = await bridge.request(ready);
    expect(unchanged.game).toMatchObject({ id: 'example-local', state: 'ready' });

    const changed = await bridge.request({ ...ready, name: 'Edited local game' });
    expect(changed.game).toMatchObject({ id: 'example-local', state: 'pending' });
    let games = (await bridge.request({ op: 'games' })).games;
    const stored = games.find((game) => game.id === 'example-local');
    expect(stored).toMatchObject({
      state: 'pending',
      args: ['--windowed'],
      no_conhost: true,
    });

    // An identical edit of the now pending game is still pending.
    const samePending = await bridge.request({ ...ready, name: 'Edited local game' });
    expect(samePending.game).toMatchObject({ state: 'pending' });

    // Field-absent edit keeps current values.
    const kept = await bridge.request({
      op: 'confirm_game',
      id: 'example-local',
      name: 'Edited again',
      dir: '/home/ana/Juegos/Example local game',
      exe: 'Example.exe',
      edit: true,
    });
    games = (await bridge.request({ op: 'games' })).games;
    expect(games.find((game) => game.id === 'example-local')).toMatchObject({
      args: ['--windowed'],
      proton: 'Proton - Experimental',
      no_conhost: true,
    });

    await expect(
      bridge.request({ ...ready, id: 'missing-local' }),
    ).rejects.toMatchObject({ code: 'game_not_found' });
    await expect(
      bridge.request({ ...ready, edit: 'yes' }),
    ).rejects.toMatchObject({ code: 'invalid_operation' });
    await expect(
      bridge.request({
        ...ready,
        dir: '/home/ana/Juegos/Other',
      }),
    ).resolves.toMatchObject({ game: { state: 'pending' } });
    bridge.dispose();
  });

  it('refuses editing a game that is open on a console or has a test launch in progress', async () => {
    const bridge = make('?connection=ready', { autoConnect: false });
    await bridge.request({
      op: 'confirm_game',
      id: 'g-open',
      name: 'G Open',
      dir: '/home/ana/Juegos/G Open',
      exe: 'G.exe',
      args: [],
    });
    await bridge.request({ op: 'start_console', console: 2 });
    await bridge.request({ op: 'test_game', console: 2, id: 'g-open', profile: 'alex' });
    await expect(
      bridge.request({
        op: 'confirm_game',
        id: 'g-open',
        name: 'G Open edited',
        dir: '/home/ana/Juegos/G Open',
        exe: 'G.exe',
        args: [],
        edit: true,
      }),
    ).rejects.toMatchObject({ code: 'test_in_progress' });
    bridge.dispose();
  });

  it('offers a free running console scenario for the whole test happy path', async () => {
    const bridge = make('?connection=ready&consoles=free', { autoConnect: false });
    const consoles = (await bridge.request({ op: 'consoles' })).consoles;
    const free = consoles.find((console) => console.running === true);
    expect(free).toBeTruthy();
    expect(free.session?.game).toBeUndefined();

    await bridge.request({
      op: 'confirm_game',
      id: 'happy-game',
      name: 'Happy Game',
      dir: '/home/ana/Juegos/Happy Game',
      exe: 'Happy.exe',
      args: [],
    });
    const started = await bridge.request({
      op: 'test_game',
      console: free.index,
      id: 'happy-game',
      profile: 'alex',
    });
    expect(started.test_launch).toMatchObject({ id: 'happy-game', profile: 'alex' });
    const worked = await bridge.request({ op: 'test_game_result', id: 'happy-game', worked: true });
    expect(worked.game).toMatchObject({ id: 'happy-game', state: 'ready' });
    bridge.dispose();
  });
});
