export const FAKE_BRIDGE_MARKER = 'FAKE_BRIDGE_MARKER';
export const FAKE_CONNECT_MS = 250;

const ALLOWED_OPERATIONS = new Set([
  'status',
  'profiles',
  'profile_saves',
  'import_saves',
  'consoles',
  'start_console',
  'stop_console',
  'recheck_console',
  'pick_profile',
  'release_profile',
  'launch_game',
  'close_game',
  'pairing_requests',
  'pairing_pin',
  'devices',
  'unpair_device',
  'unpair_all',
  'games',
  'rescan_games',
  'game_detail',
  'reload_config',
  'add_profile',
  'add_console',
  'remove_console',
  'add_game',
  'confirm_game',
  'remove_game',
  'test_game',
  'test_game_result',
]);

const FAKE_PROFILES = Object.freeze([
  { id: 'alex', name: 'Alex', state: 'free' },
  { id: 'bea', name: 'Bea', state: 'in_use', console: 1, console_name: 'TV comedor' },
]);

const FAKE_CONSOLES = Object.freeze([
  {
    index: 1,
    name: 'TV comedor',
    port: 28989,
    running: true,
    session: {
      state: 'active',
      profile: 'bea',
      access: 'play',
      game: {
        source: 'steam',
        id: '332310',
        name: 'LEGO Worlds',
        state: 'running',
      },
    },
  },
  {
    index: 2,
    name: 'Habitación',
    port: 29089,
    running: false,
    session: { state: 'idle' },
  },
]);

const FAKE_SAVES = Object.freeze([
  {
    name: 'LEGO Worlds',
    source: 'steam',
    id: '332310',
    size: 1234567890,
    in_profile: true,
    pc_has_data: true,
  },
  {
    name: 'Hollow Knight',
    source: 'steam',
    id: '367520',
    size: 0,
    in_profile: false,
    pc_has_data: true,
  },
  {
    name: 'Sin Datos',
    source: 'steam',
    id: '400',
    size: 0,
    in_profile: false,
    pc_has_data: false,
  },
  {
    name: 'Example local game',
    source: 'local',
    id: 'example-local',
    size: 0,
    in_profile: false,
    pc_has_data: false,
  },
]);

const IMPORT_ERROR_MESSAGES = {
  saves_already_present: 'the profile already has saves for this game',
  game_running_on_pc: 'the game is using the PC prefix',
  legacy_profile_layer: 'the profile layer uses the old layout',
  insufficient_space: 'not enough free space to copy the saves',
  profile_in_use: 'the profile is already reserved',
  profile_may_be_in_use: 'the profile may be in use',
  saves_not_found: 'there are no saves for this game on the PC',
  profile_not_found: 'profile not found',
  game_not_found: 'game not found',
  saves_source_ambiguous: 'more than one PC Proton prefix with saves; choose one',
  bad_request: "a local game import requires 'from' (the PC prefix directory)",
};

function importFailure(code) {
  const status =
    code === 'insufficient_space'
      ? 507
      : code === 'saves_not_found' || code === 'profile_not_found' || code === 'game_not_found'
        ? 404
        : code === 'bad_request'
          ? 400
          : 409;
  return {
    code,
    message: IMPORT_ERROR_MESSAGES[code] || `daemon rejected the import with ${code}`,
    status,
  };
}

const FAKE_DEFAULT_PROTON = 'Proton - Experimental';

const FAKE_GAMES = Object.freeze([
  {
    source: 'steam',
    id: '332310',
    name: 'LEGO Worlds',
    fully_installed: true,
    state: 'ready',
    reason: null,
  },
  {
    source: 'local',
    id: 'example-local',
    name: 'Example local game',
    fully_installed: true,
    state: 'ready',
    reason: null,
    dir: '/home/ana/Juegos/Example local game',
    exe: 'Example.exe',
    proton: FAKE_DEFAULT_PROTON,
    proton_default: false,
    detected: false,
    args: ['--windowed'],
    no_conhost: true,
  },
  {
    source: 'local',
    id: 'graveyard-keeper',
    name: 'Graveyard Keeper',
    fully_installed: true,
    state: 'pending',
    reason: 'Steam launch options are imported as game arguments; review them before playing',
    dir: '/home/ana/Juegos/Graveyard Keeper',
    exe: 'Graveyard Keeper.exe',
    proton: 'GE-Proton11-14',
    proton_default: false,
    detected: true,
    launch_options: '-screen-fullscreen 0 "arg with spaces"',
    args: ['-screen-fullscreen', '0', 'arg with spaces'],
  },
  {
    source: 'local',
    id: 'hades-command',
    name: 'Hades',
    fully_installed: true,
    state: 'pending',
    reason:
      'launch options contain %command% and cannot be imported as arguments; fill them in by hand',
    dir: '/home/ana/Juegos/Hades',
    exe: 'Hades.exe',
    proton: 'GE-Proton11-14',
    proton_default: false,
    detected: true,
    launch_options: 'PROTON_LOG=1 WINEDLLOVERRIDES="winmm=n,b" %command% --skip',
  },
  {
    source: 'local',
    id: 'slay-the-spire',
    name: 'Slay the Spire',
    fully_installed: true,
    state: 'unavailable',
    reason: "game folder does not exist: '/home/ana/Juegos/Slay the Spire'",
    dir: '/home/ana/Juegos/Slay the Spire',
    exe: 'SlayTheSpire.exe',
    proton: 'GE-Proton11-14',
    proton_default: false,
    detected: true,
  },
  {
    source: 'local',
    id: 'retro-mario',
    name: 'Emulador — Super Mario World',
    fully_installed: true,
    state: 'pending',
    reason: 'Steam launch options are imported as game arguments; review them before playing',
    dir: '/home/ana/Juegos/RetroArch',
    exe: 'retroarch.exe',
    proton: 'Proton - Experimental',
    proton_default: true,
    detected: true,
    launch_options: '-L cores/snes9x_libretro.so "D:\\roms\\Super Mario World.sfc"',
    args: ['-L', 'cores/snes9x_libretro.so', 'D:\\roms\\Super Mario World.sfc'],
  },
  {
    source: 'local',
    id: 'retro-zelda',
    name: 'Emulador — A Link to the Past',
    fully_installed: true,
    state: 'pending',
    reason: 'Steam launch options are imported as game arguments; review them before playing',
    dir: '/home/ana/Juegos/RetroArch',
    exe: 'retroarch.exe',
    proton: 'Proton - Experimental',
    proton_default: false,
    detected: true,
    launch_options: '-L cores/snes9x_libretro.so "D:\\roms\\A Link to the Past.sfc"',
    args: ['-L', 'cores/snes9x_libretro.so', 'D:\\roms\\A Link to the Past.sfc'],
  },
]);

function gameIdError(id) {
  if (typeof id !== 'string') {
    return { code: 'invalid_operation', message: "field 'id' must be a string" };
  }
  if (!/^[a-z0-9][a-z0-9_-]{0,31}$/.test(id)) {
    return {
      code: 'invalid_operation',
      message: `invalid game id '${id}': must be 1-32 characters of a-z, 0-9, '-' or '_', starting with a letter or digit`,
    };
  }
  return null;
}

function validateFakeGame(op, { confirm = false } = {}) {
  const idError = gameIdError(op.id);
  if (idError) return idError;
  if (typeof op.name !== 'string' || !op.name.trim()) {
    return { code: 'invalid_config', message: `game '${op.id}' name must not be empty`, status: 400 };
  }
  if (typeof op.dir !== 'string' || !op.dir) {
    return { code: 'invalid_config', message: 'game dir must not be empty', status: 400 };
  }
  if (!op.dir.startsWith('/')) {
    return {
      code: 'invalid_config',
      message: `game dir must be an absolute path: '${op.dir}'`,
      status: 400,
    };
  }
  if (op.dir.split('/').includes('..')) {
    return {
      code: 'invalid_config',
      message: `game dir must not contain '..': '${op.dir}'`,
      status: 400,
    };
  }
  if (typeof op.exe !== 'string' || !op.exe) {
    return {
      code: 'invalid_config',
      message: `game '${op.id}' exe must not be empty`,
      status: 400,
    };
  }
  if (op.exe.includes('\\')) {
    return {
      code: 'invalid_config',
      message: `game '${op.id}' exe must use '/' as path separator (no '\\'): '${op.exe}'`,
      status: 400,
    };
  }
  if (Array.isArray(op.args) && op.args.length > 64) {
    return {
      code: 'invalid_config',
      message: `game '${op.id}' has too many arguments (max 64)`,
      status: 400,
    };
  }
  if (op.proton !== undefined && op.proton !== null) {
    if (
      typeof op.proton !== 'string' ||
      op.proton.includes('/') ||
      op.proton.includes(':') ||
      op.proton.includes(',')
    ) {
      return {
        code: 'invalid_config',
        message: `invalid Proton tool name '${String(op.proton)}'`,
        status: 400,
      };
    }
  }
  if (confirm && op.from !== undefined && op.from !== null) {
    const fromError = gameIdError(op.from);
    if (fromError) return { ...fromError, message: `invalid detected shortcut id '${op.from}'` };
  }
  return null;
}

const CONNECTIONS = ['connecting', 'ready', 'rebuilding', 'stopped'];

const FAKE_DOCTOR_OK_IDS = [
  ['config', 'valid (/home/ana/.config/open-console/config.toml)'],
  ['profiles', '1 profile home exists'],
  ['library', 'exists (/home/ana/.steam/steamapps)'],
  ['image', "image 'localhost/open-console:dev' has contract '5'"],
  ['nvidia_driver', 'loaded driver 620.85.02'],
  ['cdi', 'NVIDIA CDI spec matches driver 620.85.02'],
  ['stale_cdi', 'no stale or conflicting CDI specs'],
  ['lib32', '32-bit NVIDIA libraries match driver 620.85.02'],
  ['gamepad_groups', 'host groups oc-console-1..8 exist'],
  ['gamepad_subgid', "subgid maps oc-console-1..8 for user 'ana'"],
  ['uhid', "'/dev/uhid' is readable and writable"],
  ['udev_rule', 'installed and matches the shipped rule'],
  ['firewall_helper', 'installed (/usr/lib/open-console/oc-firewall)'],
  ['firewall_policy', 'installed (/usr/share/polkit-1/actions/oc.policy)'],
  ['firewall_ports', 'console 1 firewall is open'],
  ['discovery', 'Avahi is running on the system bus; 1 LAN interface found'],
  ['nvenc', 'NVENC library is present for driver 620.85.02; real encoding is not tested by doctor'],
  ['disk_space', 'data and library share one filesystem with 20.0 GiB free'],
  ['service', 'installed and active (/home/ana/.config/systemd/user/ocd.service)'],
  ['daemon', 'daemon is running'],
];

function fakeDoctorCheck(id, status, found, fix = null, commands = [], action = undefined) {
  const entry = { id, status, found, fix, commands };
  if (action !== undefined) entry.action = action;
  return entry;
}

function fakeDoctorOkChecks() {
  return FAKE_DOCTOR_OK_IDS.map(([id, found]) => fakeDoctorCheck(id, 'ok', found));
}

function fakeDoctorJson(checks) {
  return `${JSON.stringify({ version: 1, checks })}\n`;
}

function fakeDoctorRun(overrides = {}) {
  return {
    exit_code: 0,
    signal: null,
    stdout: fakeDoctorJson(fakeDoctorOkChecks()),
    stderr: '',
    stdout_truncated: false,
    stderr_truncated: false,
    ...overrides,
  };
}

const FAKE_DOCTOR_MIXED = [
  fakeDoctorCheck('config', 'ok', 'valid'),
  fakeDoctorCheck(
    'cdi',
    'fail',
    'the CDI spec is stale',
    'sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml',
    ['sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml'],
    { id: 'cdi_generate_etc_yaml' },
  ),
  fakeDoctorCheck(
    'firewall_ports',
    'skip',
    'console 1 firewall status not checked',
    'ocd console firewall 1 status',
    ['ocd console firewall 1 status'],
    { id: 'firewall_check', consoles: [1] },
  ),
  fakeDoctorCheck(
    'daemon',
    'warn',
    'daemon is not running',
    'start it with: systemctl --user start ocd.service',
    ['systemctl --user start ocd.service'],
    { id: 'service_start' },
  ),
  fakeDoctorCheck('disk_space', 'ok', 'shared filesystem with 20.0 GiB free'),
];

function fakeDoctorScenario(scenario) {
  switch (scenario) {
    case 'problems':
      return fakeDoctorRun({
        exit_code: 1,
        stdout: fakeDoctorJson(FAKE_DOCTOR_MIXED),
        stderr: 'ocd: doctor found 1 failing check\n',
      });
    case 'warnings':
      return fakeDoctorRun({
        stdout: fakeDoctorJson([
          fakeDoctorCheck('config', 'ok', 'valid'),
          fakeDoctorCheck(
            'stale_cdi',
            'warn',
            'stale CDI spec overridden by a valid one',
            'remove the stale file with: sudo rm /etc/cdi/nvidia-old.yaml',
            ['sudo rm /etc/cdi/nvidia-old.yaml'],
          ),
          fakeDoctorCheck('disk_space', 'ok', 'shared filesystem with 20.0 GiB free'),
        ]),
      });
    case 'skipped':
      return fakeDoctorRun({
        stdout: fakeDoctorJson([
          fakeDoctorCheck('config', 'ok', 'valid'),
          fakeDoctorCheck(
            'firewall_ports',
            'skip',
            'console 1 firewall status not checked',
            'ocd console firewall 1 status',
            ['ocd console firewall 1 status'],
            { id: 'firewall_check', consoles: [1] },
          ),
        ]),
      });
    case 'unknown':
      return fakeDoctorRun({
        stdout: fakeDoctorJson([
          fakeDoctorCheck('config', 'ok', 'valid'),
          fakeDoctorCheck('future_check', 'warn', 'new warning', 'fix future'),
        ]),
      });
    case 'malformed':
      return fakeDoctorRun({ stdout: '{not valid json\n' });
    case 'huge': {
      const checks = [];
      for (let i = 0; i < 300; i += 1) {
        checks.push(fakeDoctorCheck('config', 'ok', `line ${i} ${'x'.repeat(120)}`));
      }
      return fakeDoctorRun({ stdout: fakeDoctorJson(checks), stdout_truncated: true });
    }
    case 'contradiction':
      return fakeDoctorRun({
        exit_code: 1,
        stdout: fakeDoctorJson([fakeDoctorCheck('config', 'ok', 'valid')]),
        stderr: 'ocd: doctor found 1 failing check\n',
      });
    case 'exit2':
      return fakeDoctorRun({ exit_code: 2, stdout: '', stderr: 'ocd: something broke\n' });
    case 'signal':
      return fakeDoctorRun({ exit_code: null, signal: 9, stdout: '', stderr: '' });
    case 'no-output':
      return fakeDoctorRun({ stdout: '', stderr: '' });
    default:
      return fakeDoctorRun();
  }
}

const FAKE_DOCTOR_ERRORS = {
  missing: {
    code: 'doctor_binary_missing',
    message: 'installed ocd not found at ~/.local/bin/ocd',
  },
  'not-executable': {
    code: 'doctor_binary_untrusted',
    message: 'installed ocd at ~/.local/bin/ocd is not executable',
  },
  old: {
    code: 'doctor_unsupported',
    message:
      'the installed ocd is too old for `ocd doctor --json`; run `ocd doctor` in a terminal and update ocd (~/.local/bin/ocd)',
  },
  timeout: {
    code: 'doctor_timeout',
    message: 'doctor timed out after 60000 ms and was stopped',
  },
  busy: {
    code: 'doctor_busy',
    message: 'another doctor run is already in progress',
  },
};

function profileIdError(id, field) {
  if (typeof id !== 'string') {
    return { code: 'invalid_operation', message: `field '${field}' must be a string` };
  }
  if (!/^[a-z0-9][a-z0-9_-]{0,31}$/.test(id)) {
    return {
      code: 'invalid_operation',
      message: `invalid profile id '${id}': must be 1-32 characters of a-z, 0-9, '-' or '_', starting with a letter or digit`,
    };
  }
  return null;
}

function clone(value) {
  return JSON.parse(JSON.stringify(value));
}

function initialConnection(query) {
  try {
    const requested = new URLSearchParams(query || '').get('connection');
    return requested && CONNECTIONS.includes(requested) ? requested : 'connecting';
  } catch {
    return 'connecting';
  }
}

/**
 * @param {{ window?: Window | null, query?: string, setTimeout?: (fn: () => void, ms: number) => unknown, clearTimeout?: (id: unknown) => void, autoConnect?: boolean }} [options]
 */
export function createFakeBridge(options = {}) {
  const win = options.window ?? (typeof window !== 'undefined' ? window : null);
  const query = options.query ?? (win?.location?.search ?? '');
  const schedule = options.setTimeout ?? ((fn, ms) => globalThis.setTimeout(fn, ms));
  const cancel = options.clearTimeout ?? ((id) => globalThis.clearTimeout(/** @type {number} */ (id)));
  const autoConnect = options.autoConnect ?? true;

  const params = new URLSearchParams(query || '');
  const importScenario = params.get('import') || '';
  const importError = params.get('import_error') || '';
  const pairingScenario = params.get('pairing') || '';
  const firewallScenario = params.get('firewall') || '';
  const doctorScenario = params.get('doctor') || 'ok';
  const doctorActionScenario = params.get('doctor_action') || '';
  const savesEmpty = params.get('saves') === 'empty';
  const testScenario = params.get('test') || 'ok';
  const testResultScenario = params.get('test_result') || '';
  const testDelay = Number(params.get('test_ms')) || 0;
  let connection = initialConnection(query);
  const freeConsole = params.get('consoles') === 'free';
  let consoles =
    params.get('consoles') === 'empty'
      ? []
      : freeConsole
        ? clone(FAKE_CONSOLES).map((item) =>
            item.index === 1 ? { ...item, session: { state: 'idle' } } : item,
          )
        : clone(FAKE_CONSOLES);
  let profiles =
    params.get('profiles') === 'empty'
      ? []
      : freeConsole
        ? clone(FAKE_PROFILES).map((profile) =>
            profile.id === 'bea' ? { id: 'bea', name: 'Bea', state: 'free' } : profile,
          )
        : clone(FAKE_PROFILES);
  let games = params.get('games') === 'empty' ? [] : clone(FAKE_GAMES);
  const testAttempts = new Map();
  const savesByProfile = new Map();
  const devicesByConsole = new Map([[1, [{ name: 'Tablet del salón', uuid: 'tablet-salon', enabled: true }]], [2, []]]);
  const waitingByConsole = new Map();
  const expiredSeen = new Set();
  const REQUEST_DEFAULT = '11111111111111111111111111111111';
  const REQUEST_SECOND = '22222222222222222222222222222222';
  const connectionCallbacks = new Set();
  const eventCallbacks = new Set();
  const requests = [];
  let doctorCalls = 0;
  let doctorActionCalls = 0;
  let seq = 1;
  let timer = null;
  let disposed = false;
  /** @type {Set<unknown>} */
  const extraTimers = new Set();

  function later(fn, ms) {
    const id = schedule(() => {
      extraTimers.delete(id);
      fn();
    }, ms);
    extraTimers.add(id);
    return id;
  }

  function savesFor(profile) {
    if (savesEmpty) return [];
    if (!savesByProfile.has(profile)) {
      savesByProfile.set(profile, clone(FAKE_SAVES));
    }
    return savesByProfile.get(profile);
  }

  function snapshotEvent() {
    return {
      type: 'snapshot',
      seq: ++seq,
      snapshot: {
        ready: true,
        rebuild_error: null,
        profiles: clone(profiles),
        consoles: clone(consoles),
      },
    };
  }

  function emitEvent(event) {
    for (const cb of [...eventCallbacks]) cb(clone(event));
  }

  function emitConnection() {
    for (const cb of [...connectionCallbacks]) cb(connection);
  }

  function setConnection(next) {
    if (!CONNECTIONS.includes(next)) return;
    connection = next;
    emitConnection();
    if (connection === 'ready') emitEvent(snapshotEvent());
  }

  if (autoConnect && connection === 'connecting') {
    timer = schedule(() => {
      timer = null;
      if (!disposed && connection === 'connecting') setConnection('ready');
    }, FAKE_CONNECT_MS);
  }

  function consoleByIndex(index) {
    return consoles.find((entry) => entry.index === Number(index)) ?? null;
  }

  function devicesFor(index) {
    if (!devicesByConsole.has(index)) devicesByConsole.set(index, []);
    return devicesByConsole.get(index);
  }

  function requestsFor(index) {
    if (waitingByConsole.has(index)) return waitingByConsole.get(index);
    let list;
    if (pairingScenario === 'none') {
      list = [];
    } else if (pairingScenario === 'several') {
      list = [
        { id: REQUEST_DEFAULT, name: 'Tablet del salón', address: '192.168.1.50' },
        { id: REQUEST_SECOND, name: 'Teléfono de Ana', address: '192.168.1.51' },
      ];
    } else {
      list = [{ id: REQUEST_DEFAULT, name: 'Teléfono de Ana', address: '192.168.1.56' }];
    }
    waitingByConsole.set(index, list);
    return list;
  }

  function stoppedError(index) {
    return {
      code: 'console_not_running',
      message: `console ${index} is not running`,
      status: 409,
    };
  }

  async function openFirewall(console) {
    if (!Number.isInteger(console) || console < 1 || console > 8) {
      return Promise.reject({
        code: 'invalid_console',
        message: 'console number must be between 1 and 8',
      });
    }
    requests.push({ op: 'open_console_firewall', console });
    if (firewallScenario === 'cancel') {
      return Promise.reject({
        code: 'firewall_cancelled',
        message: 'authorization cancelled (pkexec exit 126)',
      });
    }
    if (firewallScenario === 'missing') {
      return Promise.reject({
        code: 'firewall_helper_missing',
        message: 'firewall helper is not installed (/usr/lib/open-console/oc-firewall)',
      });
    }
    if (firewallScenario === 'fail') {
      return Promise.reject({
        code: 'firewall_failed',
        message: 'helper failed (helper exit 1)',
      });
    }
    return Promise.resolve(null);
  }

  function responseFor(op) {
    switch (op.op) {
      case 'status':
        return {
          ready: connection === 'ready',
          rebuild_error: connection === 'rebuilding' ? 'podman is not answering' : null,
          version: '0.1.0',
          discovery: {
            enabled: true,
            state: consoles.some((item) => item.running) ? 'announced' : 'idle',
            reason: null,
            consoles: consoles
              .filter((item) => item.running)
              .map((item) => ({
                console: item.index,
                name: item.name,
                port: item.port,
                state: 'announced',
                announced_name: item.name,
                reason: null,
              })),
          },
        };
      case 'profiles':
        return { profiles: clone(profiles) };
      case 'consoles':
        return { consoles: clone(consoles) };
      case 'games':
      case 'rescan_games':
        return { games: clone(games) };
      case 'game_detail': {
        const game = games.find((g) => g.source === op.source && g.id === op.id);
        return {
          ...(game ?? { source: op.source, id: op.id, name: '', fully_installed: false }),
          state: game?.state || 'ready',
          reason: game?.reason ?? null,
          images: {},
        };
      }
      case 'profile_saves':
        return { profile: op.profile, games: clone(savesFor(op.profile)) };
      default:
        return {};
    }
  }

  function request(op) {
    if (!op || typeof op !== 'object' || typeof op.op !== 'string') {
      return Promise.reject({
        code: 'invalid_operation',
        message: 'operation must be a JSON object with a string op',
      });
    }
    if (!ALLOWED_OPERATIONS.has(op.op)) {
      return Promise.reject({
        code: 'invalid_operation',
        message: `unsupported admin operation '${op.op}'`,
      });
    }
    requests.push(clone(op));
    if (op.op === 'add_profile') {
      const idError = profileIdError(op.id, 'id');
      if (idError) return Promise.reject(idError);
      const id = op.id;
      const name = typeof op.name === 'string' ? op.name.trim() : '';
      const invalid = (message) =>
        Promise.reject({ code: 'invalid_config', message, status: 400 });
      if (!name) return invalid(`profile '${id}' name must not be empty`);
      if (op.home === undefined || op.home === null) {
        // The daemon creates a default home when the field is absent.
      } else if (typeof op.home !== 'string' || op.home === '') {
        return invalid(`profile home must not be empty`);
      } else if (!op.home.startsWith('/')) {
        return invalid(`profile home must be an absolute path: '${op.home}'`);
      }
      if (profiles.some((profile) => profile.id === id)) {
        return invalid(`profile '${id}' already exists`);
      }
      profiles = [...profiles, { id, name, state: 'free' }];
      emitEvent({
        type: 'state',
        seq: ++seq,
        snapshot: {
          ready: true,
          rebuild_error: null,
          profiles: clone(profiles),
          consoles: clone(consoles),
        },
      });
      return Promise.resolve({ profile: { id, name } });
    }
    if (op.op === 'profile_saves') {
      const idError = profileIdError(op.profile, 'profile');
      if (idError) return Promise.reject(idError);
      if (!profiles.some((profile) => profile.id === op.profile)) {
        return Promise.reject(importFailure('profile_not_found'));
      }
      return Promise.resolve({ profile: op.profile, games: clone(savesFor(op.profile)) });
    }
    if (op.op === 'import_saves') {
      const idError = profileIdError(op.profile, 'profile');
      if (idError) return Promise.reject(idError);
      const profile = profiles.find((entry) => entry.id === op.profile);
      if (!profile) return Promise.reject(importFailure('profile_not_found'));
      const games = savesFor(op.profile);
      const game = games.find((entry) => entry.source === op.source && entry.id === op.id);
      if (!game) return Promise.reject(importFailure('game_not_found'));
      if (op.source === 'steam' && !game.pc_has_data) {
        return Promise.reject(importFailure('saves_not_found'));
      }
      if (op.source === 'local') {
        const from = typeof op.from === 'string' ? op.from : null;
        if (from !== null && !from.startsWith('/')) {
          return Promise.reject(importFailure('bad_request'));
        }
        if (from === null) {
          if (game.pc_status === 'ambiguous') {
            return Promise.reject(importFailure('saves_source_ambiguous'));
          }
          if (game.pc_status !== 'found' || !Array.isArray(game.pc_candidates)) {
            return Promise.reject(importFailure('bad_request'));
          }
        }
      }
      if (importError) return Promise.reject(importFailure(importError));
      if (game.in_profile && op.replace !== true) {
        return Promise.reject(importFailure('saves_already_present'));
      }
      const finish = () => {
        const replaced = game.in_profile === true;
        const bytes = 1234567;
        game.in_profile = true;
        game.size = bytes;
        return {
          profile: op.profile,
          imported: {
            source: op.source,
            id: op.id,
            bytes,
            files: 42,
            symlinks: 3,
            skipped: [],
            replaced,
            backup: replaced ? `${op.id}.old-1798000000` : null,
          },
        };
      };
      if (importScenario === 'slow') {
        const delay = Number(params.get('import_ms')) || 8000;
        return new Promise((resolve) => later(() => resolve(finish()), delay));
      }
      if (importScenario === 'drop') {
        const delay = Number(params.get('import_ms')) || 1200;
        return new Promise((_resolve, reject) =>
          later(
            () =>
              reject({
                code: 'transport',
                message: 'cannot read from daemon: connection reset by peer',
              }),
            delay,
          ),
        );
      }
      return Promise.resolve(finish());
    }
    if (op.op === 'rescan_games') {
      return Promise.resolve({ games: clone(games) });
    }
    if (op.op === 'add_game') {
      const validation = validateFakeGame(op);
      if (validation) return Promise.reject(validation);
      if (games.some((game) => game.source === 'local' && game.id === op.id)) {
        return Promise.reject({
          code: 'invalid_config',
          message: `game '${op.id}' already exists`,
          status: 400,
        });
      }
      const addedUsesDefault = typeof op.proton !== 'string' || !op.proton;
      const added = {
        source: 'local',
        id: op.id,
        name: op.name.trim(),
        fully_installed: true,
        state: 'ready',
        reason: null,
        dir: op.dir,
        exe: op.exe,
        proton: addedUsesDefault ? FAKE_DEFAULT_PROTON : op.proton,
        proton_default: addedUsesDefault,
        detected: false,
        args: Array.isArray(op.args) ? clone(op.args) : [],
        no_conhost: op.no_conhost === true,
      };
      games = [...games, added];
      emitEvent({ type: 'games_changed', seq: ++seq, source: 'local', id: added.id });
      return Promise.resolve({ game: { id: added.id, name: added.name, state: 'ready' } });
    }
    if (op.op === 'confirm_game') {
      if (op.edit !== undefined && typeof op.edit !== 'boolean') {
        return Promise.reject({
          code: 'invalid_operation',
          message: "field 'edit' must be a boolean",
        });
      }
      const edit = op.edit === true;
      const validation = validateFakeGame(op, { confirm: true });
      if (validation) return Promise.reject(validation);
      const from =
        typeof op.from === 'string' && op.from
          ? op.from
          : !edit
            ? games.find((game) => game.source === 'local' && game.id === op.id && game.detected)?.id ||
              null
            : null;
      const linkedEntry = from
        ? games.find((game) => game.source === 'local' && game.id === from && game.detected)
        : null;
      if (from && !linkedEntry) {
        return Promise.reject({
          code: 'invalid_config',
          message: `detected shortcut '${from}' was not found; use an id from the detected list`,
          status: 400,
        });
      }
      const existing = games.find((game) => game.source === 'local' && game.id === op.id && !game.detected);
      if (edit && !existing) {
        return Promise.reject({
          code: 'game_not_found',
          message: `game 'local:${op.id}' does not exist`,
          status: 404,
        });
      }
      if (edit) {
        if (testAttempts.has(op.id)) {
          return Promise.reject({
            code: 'test_in_progress',
            message: `game '${op.id}' already has a test launch in progress; report its result first`,
            status: 409,
          });
        }
        const open = consoles.find(
          (item) =>
            item.running &&
            item.session &&
            item.session.game &&
            item.session.game.source === 'local' &&
            item.session.game.id === op.id,
        );
        if (open) {
          return Promise.reject({
            code: 'game_running',
            message: `game local:${op.id} is open on console ${open.index}; close it before editing`,
            status: 409,
          });
        }
      }
      if (!edit && existing && existing.state === 'ready') {
        return Promise.reject({
          code: 'invalid_config',
          message: `game '${op.id}' already exists`,
          status: 400,
        });
      }
      const existingArgs = Array.isArray(existing?.args) ? clone(existing.args) : [];
      const existingProton = existing?.proton || FAKE_DEFAULT_PROTON;
      const existingProtonDefault = existing?.proton_default === true;
      const existingNoConhost = existing?.no_conhost === true;
      let proton;
      let protonDefault;
      if (edit) {
        if (op.proton === undefined) {
          proton = existingProton;
          protonDefault = existingProtonDefault;
        } else if (typeof op.proton === 'string' && op.proton) {
          proton = op.proton;
          protonDefault = false;
        } else {
          proton = FAKE_DEFAULT_PROTON;
          protonDefault = true;
        }
      } else if (typeof op.proton === 'string') {
        if (op.proton) {
          proton = op.proton;
          protonDefault = false;
        } else {
          proton = FAKE_DEFAULT_PROTON;
          protonDefault = true;
        }
      } else if (linkedEntry) {
        proton = linkedEntry.proton || FAKE_DEFAULT_PROTON;
        protonDefault = linkedEntry.proton_default === true;
      } else if (existing) {
        proton = existingProton;
        protonDefault = existingProtonDefault;
      } else {
        proton = FAKE_DEFAULT_PROTON;
        protonDefault = true;
      }
      const resolvedArgs = edit
        ? Array.isArray(op.args)
          ? clone(op.args)
          : existingArgs
        : Array.isArray(op.args)
          ? clone(op.args)
          : Array.isArray(linkedEntry?.args)
            ? clone(linkedEntry.args)
            : existingArgs;
      const resolvedNoConhost = edit
        ? typeof op.no_conhost === 'boolean'
          ? op.no_conhost
          : existingNoConhost
        : op.no_conhost === true;
      const sameValues = (left, right) =>
        left.length === right.length && left.every((value, index) => value === right[index]);
      const unchanged =
        Boolean(existing) &&
        existing.name === op.name.trim() &&
        existing.dir === op.dir &&
        existing.exe === op.exe &&
        sameValues(existingArgs, resolvedArgs) &&
        existingProton === proton &&
        existingProtonDefault === protonDefault &&
        existingNoConhost === resolvedNoConhost;
      const state = edit
        ? existing.state === 'ready' && unchanged
          ? 'ready'
          : 'pending'
        : 'pending';
      const confirmed = {
        source: 'local',
        id: op.id,
        name: op.name.trim(),
        fully_installed: true,
        state,
        reason: null,
        dir: op.dir,
        exe: op.exe,
        proton,
        proton_default: protonDefault,
        detected: false,
        args: resolvedArgs,
        no_conhost: resolvedNoConhost,
      };
      const next = games.filter((game) => {
        if (game.source !== 'local') return true;
        if (linkedEntry && game.id === linkedEntry.id) return false;
        if (game.id === op.id && !game.detected) return false;
        return true;
      });
      next.push(confirmed);
      games = next;
      const hintShortcuts = linkedEntry
        ? []
        : games
            .filter(
              (game) =>
                game.source === 'local' &&
                game.detected === true &&
                game.id !== op.id &&
                game.dir === op.dir,
            )
            .map((game) => ({ id: game.id, name: game.name }));
      const response = {
        game: { id: confirmed.id, name: confirmed.name, state: confirmed.state },
        linked_shortcut: linkedEntry ? linkedEntry.id : null,
      };
      if (hintShortcuts.length > 0) {
        const list = hintShortcuts
          .map((shortcut) => `'${shortcut.id}' ('${shortcut.name}')`)
          .join(', ');
        const message = `detected shortcut ${list} in the same folder; link one with: ocd game confirm ${op.id} --from <detected-id>`;
        response.hint = message;
        response.link_hint = { shortcuts: hintShortcuts, message };
      }
      emitEvent({ type: 'games_changed', seq: ++seq, source: 'local', id: confirmed.id });
      return Promise.resolve(response);
    }
    if (op.op === 'remove_game') {
      const idError = gameIdError(op.id);
      if (idError) return Promise.reject(idError);
      const game = games.find(
        (entry) => entry.source === 'local' && entry.id === op.id && entry.detected !== true,
      );
      if (!game) {
        return Promise.reject({
          code: 'game_not_found',
          message: `game 'local:${op.id}' not found`,
          status: 404,
        });
      }
      games = games.filter((entry) => entry !== game);
      emitEvent({ type: 'games_changed', seq: ++seq, source: 'local', id: op.id });
      return Promise.resolve({ removed: { id: op.id } });
    }
    if (op.op === 'test_game') {
      const idError = gameIdError(op.id);
      if (idError) return Promise.reject(idError);
      const consoleItem = consoleByIndex(Number(op.console));
      if (!consoleItem) {
        return Promise.reject({
          code: 'console_not_found',
          message: `console ${Number(op.console)} not found`,
          status: 404,
        });
      }
      if (!consoleItem.running) return Promise.reject(stoppedError(Number(op.console)));
      const game = games.find((entry) => entry.source === 'local' && entry.id === op.id);
      if (!game || game.detected === true) {
        return Promise.reject({
          code: 'game_not_found',
          message: `game 'local:${op.id}' does not exist`,
          status: 404,
        });
      }
      if (game.state === 'ready') {
        return Promise.reject({
          code: 'game_not_pending',
          message: `game '${op.id}' is not pending`,
          status: 409,
        });
      }
      if (game.state === 'unavailable') {
        return Promise.reject({
          code: 'game_not_ready',
          message: `game '${op.id}' is unavailable in console ${op.console}: ${game.reason || 'not available'}`,
          status: 409,
        });
      }
      if (testAttempts.has(op.id)) {
        return Promise.reject({
          code: 'test_in_progress',
          message: `game '${op.id}' already has a test launch in progress; report its result with game test-ok or game test-fail first`,
          status: 409,
        });
      }
      const session = consoleItem.session && typeof consoleItem.session === 'object' ? consoleItem.session : {};
      if (session.game) {
        return Promise.reject({
          code: 'game_running',
          message: `game ${session.game.source}:${session.game.id} is already running; close it first`,
          status: 409,
        });
      }
      const profile = profiles.find((entry) => entry.id === op.profile);
      if (!profile) {
        return Promise.reject({
          code: 'profile_not_found',
          message: `profile '${op.profile}' not found`,
          status: 404,
        });
      }
      if (session.state === 'active' && session.profile && session.profile !== op.profile) {
        return Promise.reject({
          code: 'profile_in_use',
          message: `console ${op.console} is already using profile '${session.profile}'; release it before testing with profile '${op.profile}'`,
          status: 409,
        });
      }
      if (profile.state === 'in_use' && !(session.state === 'active' && session.profile === profile.id)) {
        return Promise.reject({
          code: 'profile_in_use',
          message: `profile '${profile.id}' is in use in console ${profile.console || 1}`,
          status: 409,
        });
      }
      if (profile.state === 'conflict' || profile.state === 'unknown') {
        return Promise.reject({
          code: 'profile_may_be_in_use',
          message: `profile '${profile.id}' may be in use`,
          status: 409,
        });
      }
      if (testScenario === 'fail') {
        return Promise.reject({
          code: 'game_not_available',
          message: `game '${op.id}' is not available in console ${op.console}; restart the console and try again`,
          status: 409,
        });
      }
      const finish = () => {
        if (testScenario === 'unknown') {
          return Promise.reject({
            code: 'transport',
            message: 'cannot read from daemon: connection reset by peer',
          });
        }
        testAttempts.set(op.id, { console: Number(op.console), profile: op.profile });
        consoleItem.session = {
          state: 'active',
          profile: op.profile,
          access: 'play',
          game: { source: 'local', id: game.id, name: game.name, state: 'running' },
        };
        emitEvent({
          type: 'game',
          seq: ++seq,
          console: Number(op.console),
          source: 'local',
          id: op.id,
          state: 'running',
        });
        return {
          console: Number(op.console),
          test_launch: { source: 'local', id: op.id, profile: op.profile },
        };
      };
      if (testDelay > 0) {
        return new Promise((resolve, reject) =>
          later(() => {
            try {
              Promise.resolve(finish()).then(resolve, reject);
            } catch (err) {
              reject(err);
            }
          }, testDelay),
        );
      }
      return Promise.resolve().then(finish);
    }
    if (op.op === 'test_game_result') {
      const idError = gameIdError(op.id);
      if (idError) return Promise.reject(idError);
      if (typeof op.worked !== 'boolean') {
        return Promise.reject({
          code: 'invalid_operation',
          message: "field 'worked' must be a boolean",
        });
      }
      if (op.worked && op.reason !== undefined && op.reason !== null) {
        return Promise.reject({
          code: 'invalid_operation',
          message: "field 'reason' is only valid when 'worked' is false",
        });
      }
      if (op.reason !== undefined && op.reason !== null) {
        if (typeof op.reason !== 'string' || !op.reason.trim()) {
          return Promise.reject({
            code: 'invalid_operation',
            message: "field 'reason' must not be empty",
          });
        }
        if (op.reason.length > 512 || /[\x00-\x1f\x7f]/.test(op.reason)) {
          return Promise.reject({
            code: 'invalid_operation',
            message: "field 'reason' must be at most 512 characters without control characters",
          });
        }
      }
      const game = games.find((entry) => entry.source === 'local' && entry.id === op.id);
      if (!game) {
        return Promise.reject({
          code: 'game_not_found',
          message: `game '${op.id}' does not exist`,
          status: 404,
        });
      }
      if (game.state !== 'pending') {
        return Promise.reject({
          code: 'game_not_pending',
          message: `game '${op.id}' is not pending`,
          status: 409,
        });
      }
      if (testResultScenario === 'unknown') {
        return Promise.reject({
          code: 'transport',
          message: 'cannot read from daemon: connection reset by peer',
        });
      }
      if (testResultScenario === 'refused') {
        return Promise.reject({
          code: 'test_not_started',
          message: `game '${op.id}' has no test launch to report for its current definition; run 'ocd game test' first`,
          status: 409,
        });
      }
      const attempt = testAttempts.get(op.id);
      if (!attempt) {
        return Promise.reject({
          code: 'test_not_started',
          message: `game '${op.id}' has no test launch to report; run 'ocd game test' first`,
          status: 409,
        });
      }
      testAttempts.delete(op.id);
      const reason = op.worked
        ? null
        : typeof op.reason === 'string' && op.reason.trim()
          ? op.reason.trim()
          : 'the test launch did not work';
      game.state = op.worked ? 'ready' : 'pending';
      game.reason = reason;
      const consoleItem = consoleByIndex(attempt.console);
      if (consoleItem && consoleItem.session?.game?.id === op.id) {
        consoleItem.session = {
          state: 'active',
          profile: attempt.profile,
          access: 'play',
        };
        emitEvent({
          type: 'game_ended',
          seq: ++seq,
          console: attempt.console,
          source: 'local',
          id: op.id,
          reason: 'exited',
        });
      }
      emitEvent({ type: 'games_changed', seq: ++seq, source: 'local', id: op.id });
      return Promise.resolve({
        game: { id: game.id, name: game.name, state: game.state, reason: game.reason },
      });
    }
    if (op.op === 'add_console') {
      if (op.name !== undefined && op.name !== null && typeof op.name !== 'string') {
        return Promise.reject({ code: 'invalid_config', message: 'invalid console name', status: 400 });
      }
      let index = 1;
      while (consoles.some((item) => item.index === index)) index += 1;
      if (index > 8) {
        return Promise.reject({ code: 'config_in_use', message: 'no free console index', status: 409 });
      }
      const rawName = typeof op.name === 'string' ? op.name.trim() : '';
      const name = rawName || `Open Console ${index}`;
      const port = 28989 + (index - 1) * 100;
      consoles = [...consoles, { index, name, port, running: false, session: { state: 'idle' } }];
      devicesByConsole.set(index, []);
      waitingByConsole.delete(index);
      emitEvent({ type: 'state', seq: ++seq, snapshot: { ready: true, rebuild_error: null, profiles: clone(profiles), consoles: clone(consoles) } });
      return Promise.resolve({ console: { index, name, port }, skipped: [] });
    }
    if (op.op === 'devices') {
      const index = Number(op.console);
      const item = consoleByIndex(index);
      if (!item) {
        return Promise.reject({ code: 'console_not_found', message: `console ${index} not found`, status: 404 });
      }
      if (!item.running) return Promise.reject(stoppedError(index));
      return Promise.resolve({ console: index, devices: clone(devicesFor(index)) });
    }
    if (op.op === 'pairing_requests') {
      const index = Number(op.console);
      const item = consoleByIndex(index);
      if (!item) {
        return Promise.reject({ code: 'console_not_found', message: `console ${index} not found`, status: 404 });
      }
      if (!item.running) return Promise.reject(stoppedError(index));
      if (pairingScenario === 'expired') {
        if (expiredSeen.has(index)) {
          waitingByConsole.set(index, []);
          return Promise.resolve({ console: index, requests: [] });
        }
        expiredSeen.add(index);
        const list = [{ id: REQUEST_DEFAULT, name: 'Teléfono de Ana', address: '192.168.1.56' }];
        waitingByConsole.set(index, list);
        return Promise.resolve({ console: index, requests: clone(list) });
      }
      return Promise.resolve({ console: index, requests: clone(requestsFor(index)) });
    }
    if (op.op === 'pairing_pin') {
      const index = Number(op.console);
      const item = consoleByIndex(index);
      if (!item) {
        return Promise.reject({ code: 'console_not_found', message: `console ${index} not found`, status: 404 });
      }
      if (typeof op.pin !== 'string' || !/^\d{4}$/.test(op.pin)) {
        return Promise.reject({ code: 'invalid_pin', message: 'PIN must contain exactly 4 numeric digits', status: 400 });
      }
      if (op.name !== undefined && op.name !== null) {
        if (typeof op.name !== 'string' || op.name.length < 1 || op.name.length > 128) {
          return Promise.reject({ code: 'invalid_client_name', message: 'invalid client name', status: 400 });
        }
      }
      if (op.request !== undefined && op.request !== null) {
        if (typeof op.request !== 'string' || !/^[0-9a-fA-F]{32}$/.test(op.request)) {
          return Promise.reject({ code: 'invalid_pairing_request', message: 'invalid pairing request', status: 400 });
        }
      }
      if (!item.running) return Promise.reject(stoppedError(index));
      if (pairingScenario === 'has_device') {
        if (devicesFor(index).length === 0) {
          devicesByConsole.set(index, [{ name: 'Otro dispositivo', uuid: 'otro-1', enabled: true }]);
        }
        return Promise.reject({
          code: 'console_has_device',
          message: `console ${index} already has paired devices; pass replace to replace them`,
          status: 409,
        });
      }
      if (devicesFor(index).length > 0 && op.replace !== true) {
        return Promise.reject({
          code: 'console_has_device',
          message: `console ${index} already has paired devices; pass replace to replace them`,
          status: 409,
        });
      }
      if (pairingScenario === 'timeout') {
        return Promise.reject({ code: 'pairing_timeout', message: 'pairing timed out', status: 504 });
      }
      if (op.pin === '0000') {
        return Promise.reject({ code: 'pin_rejected', message: 'PIN was rejected', status: 409 });
      }
      const list = requestsFor(index);
      const waiting = op.request
        ? list.find((entry) => entry.id === op.request)
        : list.length === 1
          ? list[0]
          : null;
      if (!waiting) {
        if (!op.request && list.length === 0) {
          return Promise.reject({
            code: 'no_pairing_request',
            message: 'there is no waiting pairing request',
            status: 409,
          });
        }
        if (!op.request && list.length > 1) {
          return Promise.reject({
            code: 'multiple_pairing_requests',
            message: 'there are several waiting pairing requests; choose one',
            status: 409,
          });
        }
        return Promise.reject({
          code: 'pairing_request_not_found',
          message: 'the pairing request is no longer waiting',
          status: 404,
        });
      }
      const name = (typeof op.name === 'string' && op.name.trim()) || waiting.name || 'Moonlight';
      const uuid = `device-${devicesFor(index).length + 1}`;
      const paired = { name, uuid, enabled: true };
      devicesByConsole.set(index, [...devicesFor(index), paired]);
      waitingByConsole.set(
        index,
        list.filter((entry) => entry.id !== waiting.id),
      );
      return Promise.resolve({
        console: index,
        paired: clone(paired),
        confirmed: true,
        previously_paired: false,
        replaced: [],
        remaining: [],
        unverified: [],
      });
    }
    if (op.op === 'unpair_device') {
      const index = Number(op.console);
      const item = consoleByIndex(index);
      if (!item) {
        return Promise.reject({ code: 'console_not_found', message: `console ${index} not found`, status: 404 });
      }
      if (!item.running) return Promise.reject(stoppedError(index));
      const uuid = typeof op.uuid === 'string' ? op.uuid : '';
      if (!/^[A-Za-z0-9_-]{1,64}$/.test(uuid)) {
        return Promise.reject({ code: 'invalid_device_id', message: 'invalid device id', status: 400 });
      }
      const list = devicesFor(index);
      if (!list.some((device) => device.uuid === uuid)) {
        return Promise.reject({
          code: 'device_not_found',
          message: `console ${index} has no paired device '${uuid}'`,
          status: 404,
        });
      }
      devicesByConsole.set(index, list.filter((device) => device.uuid !== uuid));
      return Promise.resolve({ console: index, uuid, removed: true });
    }
    if (op.op === 'unpair_all') {
      const index = Number(op.console);
      const item = consoleByIndex(index);
      if (!item) {
        return Promise.reject({ code: 'console_not_found', message: `console ${index} not found`, status: 404 });
      }
      if (!item.running) return Promise.reject(stoppedError(index));
      devicesByConsole.set(index, []);
      return Promise.resolve({ console: index, unpaired: true });
    }
    if (op.op === 'pick_profile') {
      const idError = profileIdError(op.profile, 'profile');
      if (idError) return Promise.reject(idError);
    }
    if (op.op === 'start_console' || op.op === 'stop_console') {
      const index = Number(op.console);
      const item = consoles.find((entry) => entry.index === index);
      if (!item) {
        return Promise.reject({
          code: 'console_not_found',
          message: `console ${index} not found`,
          status: 404,
        });
      }
      if (op.op === 'start_console') {
        if (item.running) {
          return Promise.reject({
            code: 'console_already_running',
            message: `console ${index} is already running`,
            status: 409,
          });
        }
        item.running = true;
        item.session = { state: 'idle' };
        return Promise.resolve({ console: index, running: true, warnings: [] });
      }
      if (!item.running) {
        return Promise.reject({
          code: 'console_not_running',
          message: `console ${index} is not running`,
          status: 409,
        });
      }
      item.running = false;
      item.session = { state: 'idle' };
      return Promise.resolve({ console: index, running: false });
    }
    return Promise.resolve(responseFor(op));
  }

  function runDoctor() {
    doctorCalls += 1;
    const error = FAKE_DOCTOR_ERRORS[doctorScenario];
    if (error) return Promise.reject(clone(error));
    if (doctorScenario === 'slow') {
      const delay = Number(params.get('doctor_ms')) || 8000;
      return new Promise((resolve) => later(() => resolve(fakeDoctorScenario('ok')), delay));
    }
    return Promise.resolve(fakeDoctorScenario(doctorScenario));
  }

  const FAKE_DOCTOR_ACTION_ERRORS = {
    cancel: ['action_cancelled', 'authorization cancelled (pkexec exit 126)'],
    wrong: ['action_not_authorized', 'authorization was not granted or the password was not accepted (pkexec exit 127)'],
    noagent: ['action_no_agent', 'no authentication agent found (pkexec exit 127)'],
    missingpkexec: ['action_not_started', 'cannot start pkexec: No such file or directory'],
    missinghelper: ['action_helper_missing', 'firewall helper is not installed (/usr/lib/open-console/oc-firewall)'],
    timeout: ['action_timeout', 'pkexec did not finish within 300 seconds; outcome unknown'],
    busy: ['action_busy', 'another doctor action is still running; wait for it to end before retrying'],
    fail: ['action_failed', 'the privileged action failed (exit 1)'],
    invalid: ['invalid_action', 'unknown doctor action id'],
  };

  function runDoctorAction(action) {
    doctorActionCalls += 1;
    const mapped = FAKE_DOCTOR_ACTION_ERRORS[doctorActionScenario];
    if (mapped) {
      return Promise.reject({ code: mapped[0], message: mapped[1] });
    }
    if (!action || typeof action !== 'object' || typeof action.id !== 'string') {
      return Promise.reject({ code: 'invalid_action', message: 'doctor action must be an object' });
    }
    if (action.id === 'firewall_check') {
      const consoles = Array.isArray(action.consoles) ? action.consoles : [];
      const state = params.get('firewall_state') === 'open' ? 'open' : 'closed';
      return Promise.resolve({
        kind: 'firewall_status',
        consoles: consoles.map((console) => ({ console, state })),
      });
    }
    if (action.id === 'firewall_open') {
      const consoles = Array.isArray(action.consoles) ? action.consoles.slice() : [];
      consoles.sort((a, b) => a - b);
      return Promise.resolve({ kind: 'firewall_opened', consoles });
    }
    return Promise.resolve({ kind: 'done' });
  }

  return {
    requests,
    get doctorCalls() {
      return doctorCalls;
    },
    get doctorActionCalls() {
      return doctorActionCalls;
    },
    onConnection(cb) {
      connectionCallbacks.add(cb);
      cb(connection);
      return () => connectionCallbacks.delete(cb);
    },
    onEvent(cb) {
      eventCallbacks.add(cb);
      return () => eventCallbacks.delete(cb);
    },
    request,
    openFirewall,
    runDoctor,
    runDoctorAction,
    debugEmitEvent(event) {
      emitEvent(event);
    },
    debugSetConnection(next) {
      setConnection(next);
    },
    dispose() {
      disposed = true;
      if (timer !== null) {
        cancel(timer);
        timer = null;
      }
      for (const id of extraTimers) cancel(id);
      extraTimers.clear();
      connectionCallbacks.clear();
      eventCallbacks.clear();
    },
  };
}

const defaultFake = createFakeBridge();

export const onConnection = (cb) => defaultFake.onConnection(cb);
export const onEvent = (cb) => defaultFake.onEvent(cb);
export const request = (op) => defaultFake.request(op);
export const openFirewall = (console) => defaultFake.openFirewall(console);
export const runDoctor = () => defaultFake.runDoctor();
export const runDoctorAction = (action) => defaultFake.runDoctorAction(action);
