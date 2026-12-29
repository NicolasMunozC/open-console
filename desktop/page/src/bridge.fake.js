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
  'game_detail',
  'reload_config',
  'add_profile',
  'add_console',
  'remove_console',
  'add_game',
  'remove_game',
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
  },
]);

const CONNECTIONS = ['connecting', 'ready', 'rebuilding', 'stopped'];

const FAKE_DOCTOR_OK_IDS = [
  ['config', 'valid (/home/ana/.config/open-console/config.toml)'],
  ['profiles', '1 profile home exists'],
  ['library', 'exists (/home/ana/.steam/steamapps)'],
  ['image', "image 'localhost/open-console:dev' has contract '4'"],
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

function fakeDoctorCheck(id, status, found, fix = null, commands = []) {
  return { id, status, found, fix, commands };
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
  ),
  fakeDoctorCheck(
    'firewall_ports',
    'skip',
    'console 1 firewall status not checked',
    'ocd console firewall 1 status',
    ['ocd console firewall 1 status'],
  ),
  fakeDoctorCheck(
    'daemon',
    'warn',
    'daemon is not running',
    'start it with: systemctl --user start ocd.service',
    ['systemctl --user start ocd.service'],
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
  const savesEmpty = params.get('saves') === 'empty';
  let connection = initialConnection(query);
  let consoles = params.get('consoles') === 'empty' ? [] : clone(FAKE_CONSOLES);
  let profiles = params.get('profiles') === 'empty' ? [] : clone(FAKE_PROFILES);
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
        return { games: clone(FAKE_GAMES) };
      case 'game_detail': {
        const game = FAKE_GAMES.find((g) => g.source === op.source && g.id === op.id);
        return {
          ...(game ?? { source: op.source, id: op.id, name: '', fully_installed: false }),
          state: 'ready',
          reason: null,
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
      const home = typeof op.home === 'string' ? op.home : '';
      const invalid = (message) =>
        Promise.reject({ code: 'invalid_config', message, status: 400 });
      if (!name) return invalid(`profile '${id}' name must not be empty`);
      if (!home.startsWith('/')) {
        return invalid(`profile home must be an absolute path: '${home}'`);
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
      if (op.source === 'local' && (typeof op.from !== 'string' || !op.from.startsWith('/'))) {
        return Promise.reject(importFailure('bad_request'));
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

  return {
    requests,
    get doctorCalls() {
      return doctorCalls;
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
