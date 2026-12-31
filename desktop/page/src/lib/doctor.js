/**
 * Pure parsing, classification and Spanish copy for the doctor view.
 *
 * The page never runs checks itself: every check id, status, found text,
 * fix/check prose and exact runnable command comes from `ocd doctor --json`
 * (versioned JSON). The app never guesses commands from prose and never turns
 * malformed or truncated output into a partial result.
 */

export const DOCTOR_VERSION = 1;
export const DOCTOR_STATUSES = Object.freeze(['ok', 'warn', 'fail', 'skip']);

export const DOCTOR_TITLES = Object.freeze({
  config: 'Configuración',
  profiles: 'Perfiles',
  library: 'Biblioteca',
  image: 'Imagen de la consola',
  nvidia_driver: 'Driver NVIDIA',
  cdi: 'CDI',
  stale_cdi: 'CDI antiguo',
  lib32: 'Bibliotecas de 32 bits',
  gamepad_groups: 'Grupos de mandos',
  gamepad_subgid: 'Subgid de mandos',
  uhid: 'Acceso uhid',
  udev_rule: 'Regla udev',
  firewall_helper: 'Ayudante del firewall',
  firewall_policy: 'Política del firewall',
  firewall_ports: 'Puertos del firewall',
  discovery: 'Descubrimiento en la red',
  nvenc: 'NVENC',
  disk_space: 'Espacio en disco',
  service: 'Servicio',
  daemon: 'Daemon',
});

/** @param {unknown} name */
export function doctorCheckTitle(name) {
  const id = typeof name === 'string' ? name : '';
  return Object.hasOwn(DOCTOR_TITLES, id) ? DOCTOR_TITLES[id] : id;
}

/** @param {unknown} status */
export function doctorStatusLabel(status) {
  if (status === 'fail') return 'Fallo';
  if (status === 'warn') return 'Aviso';
  if (status === 'skip') return 'Sin comprobar';
  if (status === 'ok') return 'Correcto';
  return typeof status === 'string' ? status : 'Desconocido';
}

const ACTION_IDS = new Set([
  'firewall_check',
  'firewall_open',
  'service_start',
  'service_enable',
  'modprobe_nvidia',
  'modprobe_uhid',
  'avahi_start',
  'cdi_generate_etc_yaml',
  'cdi_generate_run_yaml',
  'cdi_generate_etc_json',
  'cdi_generate_run_json',
]);

const CDI_ACTION_IDS = new Set([
  'cdi_generate_etc_yaml',
  'cdi_generate_run_yaml',
  'cdi_generate_etc_json',
  'cdi_generate_run_json',
]);

/**
 * Validates the optional structured action beside `commands`. An unknown or
 * malformed action is ignored so the card falls back to the old command view;
 * it never rejects the whole doctor result.
 *
 * @param {unknown} raw
 * @param {string} status
 */
export function parseDoctorAction(raw, status = 'fail') {
  if (status === 'ok') return null;
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const shaped = /** @type {Record<string, unknown>} */ (raw);
  if (typeof shaped.id !== 'string' || !ACTION_IDS.has(shaped.id)) return null;
  const id = shaped.id;
  const keys = Object.keys(shaped);
  const only = (...allowed) => keys.every((key) => allowed.includes(key));
  if (id === 'firewall_check' || id === 'firewall_open') {
    if (!only('id', 'consoles')) return null;
    if (!Array.isArray(shaped.consoles)) return null;
    if (shaped.consoles.length === 0 || shaped.consoles.length > 8) return null;
    const seen = new Set();
    const consoles = [];
    for (const item of shaped.consoles) {
      if (!Number.isInteger(item) || item < 1 || item > 8) return null;
      if (seen.has(item)) return null;
      seen.add(item);
      consoles.push(item);
    }
    consoles.sort((a, b) => a - b);
    return { id, consoles };
  }
  if (CDI_ACTION_IDS.has(id)) {
    if (!only('id')) return null;
    return { id };
  }
  if (!only('id')) return null;
  return { id };
}

/** @param {unknown} action @param {boolean} [running] */
export function doctorActionLabel(action, running = false) {
  const id = action && typeof action === 'object' ? action.id : '';
  const labels = {
    firewall_check: ['Comprobar el firewall', 'Comprobando el firewall…'],
    firewall_open: ['Abrir el firewall', 'Abriendo el firewall…'],
    service_start: ['Iniciar el servicio', 'Iniciando el servicio…'],
    service_enable: ['Habilitar e iniciar el servicio', 'Habilitando e iniciando el servicio…'],
    modprobe_nvidia: ['Cargar el driver NVIDIA', 'Cargando el driver NVIDIA…'],
    modprobe_uhid: ['Cargar el módulo uhid', 'Cargando el módulo uhid…'],
    avahi_start: ['Activar Avahi', 'Activando Avahi…'],
    cdi_generate_etc_yaml: ['Regenerar el CDI', 'Regenerando el CDI…'],
    cdi_generate_run_yaml: ['Regenerar el CDI', 'Regenerando el CDI…'],
    cdi_generate_etc_json: ['Regenerar el CDI', 'Regenerando el CDI…'],
    cdi_generate_run_json: ['Regenerar el CDI', 'Regenerando el CDI…'],
  };
  const pair = labels[id];
  if (!pair) return '';
  return running ? pair[1] : pair[0];
}

/** @param {unknown} action */
export function doctorActionExplanation(action) {
  if (!action || typeof action !== 'object') return '';
  const consoles = Array.isArray(action.consoles) ? action.consoles : [];
  if (action.id === 'firewall_check') {
    if (consoles.length > 0) {
      const noun = consoles.length === 1 ? 'consola' : 'consolas';
      const times = consoles.length === 1 ? 'vez' : 'veces';
      const why =
        consoles.length === 1
          ? ' para comprobar el firewall'
          : ' (el ayudante del firewall comprueba una consola por llamada)';
      return `Tienes ${consoles.length} ${noun}: te pedirá la contraseña ${consoles.length} ${times}${why}. La app no guarda tu contraseña.`;
    }
    return 'El sistema pedirá la contraseña de tu usuario en su propia ventana para comprobar el firewall. La app no guarda tu contraseña.';
  }
  if (action.id === 'firewall_open') {
    if (consoles.length > 1) {
      return `Tienes ${consoles.length} consolas: te pedirá la contraseña 1 vez y abrirá el firewall de todas juntas. La app no guarda tu contraseña.`;
    }
    return 'El sistema pedirá la contraseña de tu usuario en su propia ventana para abrir el firewall. La app no guarda tu contraseña.';
  }
  if (action.id === 'service_start') return 'Se inicia sin pedir contraseña.';
  if (action.id === 'service_enable') return 'Se habilita e inicia sin pedir contraseña.';
  if (
    action.id === 'modprobe_nvidia' ||
    action.id === 'modprobe_uhid' ||
    action.id === 'avahi_start' ||
    CDI_ACTION_IDS.has(action.id)
  ) {
    return 'El sistema pedirá la contraseña de tu usuario en su propia ventana. La app no guarda tu contraseña.';
  }
  return '';
}

/** @param {unknown} checkName @param {unknown} action */
export function doctorActionKey(checkName, action) {
  if (!action || typeof action !== 'object' || typeof action.id !== 'string') return '';
  const consoles = Array.isArray(action.consoles) ? action.consoles.join(',') : '';
  return `${checkName || ''}:${action.id}:${consoles}`;
}

/** @param {unknown} state */
export function doctorFirewallStateLabel(state) {
  if (state === 'open') return 'abierto';
  if (state === 'closed') return 'cerrado';
  if (state === 'partial') return 'abierto solo en parte';
  if (state === 'blocked') return 'bloqueado por otra regla del firewall';
  if (state === 'unmanaged') return 'firewall no gestionado';
  return typeof state === 'string' && state ? `estado ${state}` : 'estado desconocido';
}

/** @param {unknown} state */
export function doctorFirewallStateCanOpen(state) {
  return state === 'closed' || state === 'partial';
}

/** @param {unknown} firewallFacts */
export function doctorFirewallFactsList(firewallFacts) {
  if (!firewallFacts || typeof firewallFacts !== 'object' || Array.isArray(firewallFacts)) {
    return [];
  }
  const list = [];
  for (const [key, fact] of Object.entries(firewallFacts)) {
    const consoleNumber = Number(key);
    if (!Number.isInteger(consoleNumber) || consoleNumber < 1 || consoleNumber > 8) continue;
    if (!fact || typeof fact !== 'object') continue;
    if (typeof fact.state !== 'string' || !fact.state) continue;
    list.push({
      console: consoleNumber,
      state: fact.state,
      checkedAt: Number.isFinite(fact.checkedAt) ? fact.checkedAt : null,
    });
  }
  list.sort((a, b) => a.console - b.console);
  return list;
}

/** @param {unknown} entry */
export function doctorFirewallListedConsoles(entry) {
  if (!entry || typeof entry !== 'object' || entry.name !== 'firewall_ports') return [];
  const action = entry.action;
  if (!action || typeof action !== 'object' || !Array.isArray(action.consoles)) return [];
  return action.consoles.filter((value) => Number.isInteger(value) && value >= 1 && value <= 8);
}

/** @param {unknown} entry @param {unknown} firewallFacts */
export function doctorFirewallFactsForEntry(entry, firewallFacts) {
  const listed = new Set(doctorFirewallListedConsoles(entry));
  if (listed.size === 0) return [];
  return doctorFirewallFactsList(firewallFacts).filter((fact) => listed.has(fact.console));
}

/** @param {unknown} entry @param {unknown} firewallFacts */
export function doctorEffectiveStatus(entry, firewallFacts) {
  if (!entry || typeof entry !== 'object') return 'ok';
  if (entry.name !== 'firewall_ports' || entry.status !== 'skip') return entry.status;
  const listed = doctorFirewallListedConsoles(entry);
  if (listed.length === 0) return entry.status;
  const facts = doctorFirewallFactsForEntry(entry, firewallFacts);
  if (facts.some((fact) => fact.state !== 'open')) return 'fail';
  const open = new Set(
    facts.filter((fact) => fact.state === 'open').map((fact) => fact.console),
  );
  if (listed.every((consoleNumber) => open.has(consoleNumber))) return 'ok';
  return entry.status;
}

/** @param {unknown} entry @param {unknown} firewallFacts */
export function doctorEffectiveEntry(entry, firewallFacts) {
  if (!entry || typeof entry !== 'object') return entry;
  const status = doctorEffectiveStatus(entry, firewallFacts);
  return status === entry.status ? entry : { ...entry, status };
}

/** @param {unknown} entry @param {unknown} firewallFacts */
export function doctorEffectiveAction(entry, firewallFacts) {
  if (!entry || typeof entry !== 'object') return null;
  const action = entry.action || null;
  if (entry.name === 'firewall_ports' && action) {
    const closed = doctorFirewallFactsForEntry(entry, firewallFacts)
      .filter((fact) => doctorFirewallStateCanOpen(fact.state))
      .map((fact) => fact.console)
      .sort((a, b) => a - b);
    if (closed.length > 0) return { id: 'firewall_open', consoles: closed };
  }
  return action;
}

/** @param {unknown} action @param {unknown} partial */
export function parseDoctorActionPartial(action, partial) {
  if (!action || typeof action !== 'object' || action.id !== 'firewall_check') return null;
  if (!partial || typeof partial !== 'object' || Array.isArray(partial)) return null;
  const shaped = /** @type {Record<string, unknown>} */ (partial);
  if (shaped.kind !== 'firewall_status') return null;
  if (!Array.isArray(shaped.consoles) || !Array.isArray(shaped.not_checked)) return null;
  const requested = new Set(
    Array.isArray(action.consoles)
      ? action.consoles.filter((value) => Number.isInteger(value) && value >= 1 && value <= 8)
      : [],
  );
  const seen = new Set();
  const states = [];
  for (const item of shaped.consoles) {
    if (!item || typeof item !== 'object') return null;
    const entry = /** @type {Record<string, unknown>} */ (item);
    if (!Number.isInteger(entry.console) || !requested.has(entry.console)) return null;
    if (typeof entry.state !== 'string' || !entry.state || entry.state.length > 64) return null;
    if (/[\u0000-\u001f\u007f]/.test(entry.state)) return null;
    if (seen.has(entry.console)) return null;
    seen.add(entry.console);
    states.push({ console: entry.console, state: entry.state });
  }
  const notChecked = [];
  for (const value of shaped.not_checked) {
    if (!Number.isInteger(value) || !requested.has(value)) return null;
    if (seen.has(value)) return null;
    seen.add(value);
    notChecked.push(value);
  }
  if (seen.size !== requested.size) return null;
  states.sort((a, b) => a.console - b.console);
  notChecked.sort((a, b) => a - b);
  return { kind: 'firewall_status', consoles: states, notChecked };
}

/** @param {unknown} action @param {unknown} result */
export function parseDoctorActionResult(action, result) {
  if (!action || typeof action !== 'object' || !result || typeof result !== 'object') {
    return null;
  }
  const shaped = /** @type {Record<string, unknown>} */ (result);
  const requested = Array.isArray(action.consoles) ? action.consoles : [];
  if (action.id === 'firewall_check') {
    if (shaped.kind !== 'firewall_status' || !Array.isArray(shaped.consoles)) return null;
    const seen = new Set();
    const states = [];
    for (const item of shaped.consoles) {
      if (!item || typeof item !== 'object') return null;
      const entry = /** @type {Record<string, unknown>} */ (item);
      if (!Number.isInteger(entry.console) || entry.console < 1 || entry.console > 8) return null;
      if (typeof entry.state !== 'string' || !entry.state || entry.state.length > 64) return null;
      if (/[\u0000-\u001f\u007f]/.test(entry.state)) return null;
      if (seen.has(entry.console)) return null;
      seen.add(entry.console);
      states.push({ console: entry.console, state: entry.state });
    }
    if (states.length !== requested.length) return null;
    if (!requested.every((console) => seen.has(console))) return null;
    states.sort((a, b) => a.console - b.console);
    return { kind: 'firewall_status', consoles: states };
  }
  if (action.id === 'firewall_open') {
    if (shaped.kind !== 'firewall_opened' || !Array.isArray(shaped.consoles)) return null;
    const returned = new Set();
    for (const console of shaped.consoles) {
      if (!Number.isInteger(console) || console < 1 || console > 8) return null;
      returned.add(console);
    }
    if (returned.size !== requested.length) return null;
    if (!requested.every((console) => returned.has(console))) return null;
    return { kind: 'firewall_opened', consoles: requested.slice().sort((a, b) => a - b) };
  }
  if (shaped.kind !== 'done') return null;
  return { kind: 'done' };
}

const DOCTOR_ACTION_ERRORS = {
  action_cancelled: [
    'Se canceló la petición de contraseña',
    'No se hizo ningún cambio en el PC. Puedes volver a intentarlo cuando quieras.',
  ],
  action_not_authorized: [
    'No se autorizó la acción',
    'La contraseña no es correcta o el sistema no concedió el permiso. No se hizo ningún cambio en el PC.',
  ],
  action_no_agent: [
    'No hay un agente de autenticación',
    'No hay un agente de autenticación gráfico (polkit) disponible para pedir la contraseña. No se hizo ningún cambio en el PC; puedes usar el comando de abajo en una terminal.',
  ],
  action_not_started: [
    'No se pudo iniciar la acción',
    'No se pudo ejecutar pkexec o el programa necesario. No se hizo ningún cambio en el PC.',
  ],
  action_helper_missing: [
    'El ayudante del firewall no está instalado',
    'Falta /usr/lib/open-console/oc-firewall en el PC. Instálalo (ver docs/FIRST-RUN.md); no se hizo ningún cambio.',
  ],
  action_timeout: [
    'La acción tardó demasiado',
    'La app dejó de esperar: no se sabe si el cambio se aplicó y el proceso puede seguir en marcha. Revisa el PC o vuelve a intentarlo.',
  ],
  action_busy: [
    'Ya hay una acción en marcha',
    'Espera a que termine la acción anterior antes de volver a intentarlo. No se lanzó otra acción.',
  ],
  invalid_action: [
    'La acción no es válida',
    'La app no reconoce esta acción y no ejecutó nada.',
  ],
  action_failed: [
    'No se pudo completar la acción',
    'La acción no terminó correctamente. No se sabe si alcanzó a cambiar algo en el PC; revisa el detalle o vuelve a revisar.',
  ],
};

/** @param {unknown} error */
export function doctorActionErrorMessage(error) {
  const shaped =
    error && typeof error === 'object'
      ? /** @type {Record<string, unknown>} */ (error)
      : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'action_failed';
  const message = typeof shaped.message === 'string' ? shaped.message : '';
  const mapped = Object.hasOwn(DOCTOR_ACTION_ERRORS, code)
    ? DOCTOR_ACTION_ERRORS[code]
    : DOCTOR_ACTION_ERRORS.action_failed;
  return { title: mapped[0], body: mapped[1], code, detail: message };
}

/**
 * Parses and validates the versioned JSON document printed by `ocd doctor --json`.
 * Any malformed field rejects the whole document: the page never shows partial
 * checks or partial commands from invalid output.
 *
 * @param {string} stdout
 */
export function parseDoctorJson(stdout) {
  const invalid = (reason) => ({
    valid: false,
    reason,
    checks: [],
    unknown: [],
    parseableCount: 0,
    counts: { fail: 0, warn: 0, skip: 0, ok: 0 },
  });
  const text = typeof stdout === 'string' ? stdout : '';
  let doc;
  try {
    doc = JSON.parse(text);
  } catch {
    return invalid('not_json');
  }
  if (!doc || typeof doc !== 'object' || Array.isArray(doc)) {
    return invalid('not_object');
  }
  if (doc.version !== DOCTOR_VERSION) {
    return invalid('wrong_version');
  }
  if (!Array.isArray(doc.checks)) {
    return invalid('missing_checks');
  }
  /** @type {any[]} */
  const checks = [];
  const counts = { fail: 0, warn: 0, skip: 0, ok: 0 };
  for (const raw of doc.checks) {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
      return invalid('invalid_check');
    }
    const { id, status, found, fix, commands } = /** @type {Record<string, unknown>} */ (raw);
    if (typeof id !== 'string' || !id) {
      return invalid('invalid_id');
    }
    if (typeof status !== 'string' || !DOCTOR_STATUSES.includes(status)) {
      return invalid('invalid_status');
    }
    if (typeof found !== 'string') {
      return invalid('invalid_found');
    }
    if (!(fix === null || typeof fix === 'string')) {
      return invalid('invalid_fix');
    }
    if (!Array.isArray(commands) || !commands.every((item) => typeof item === 'string')) {
      return invalid('invalid_commands');
    }
    if (status === 'ok' && commands.length > 0) {
      return invalid('ok_with_commands');
    }
    const entry = {
      kind: 'check',
      status,
      name: id,
      title: doctorCheckTitle(id),
      found,
      fix: typeof fix === 'string' && fix.length > 0 ? fix : null,
      commands: commands.slice(),
      action: parseDoctorAction(/** @type {Record<string, unknown>} */ (raw).action, status),
    };
    checks.push(entry);
    counts[/** @type {'ok' | 'warn' | 'fail' | 'skip'} */ (status)] += 1;
  }
  return {
    valid: true,
    checks,
    unknown: [],
    parseableCount: checks.length,
    counts,
  };
}

/**
 * @typedef {{ tone: 'ok' | 'warn' | 'err', title: string, body: string, ordered: any[], counts: { fail: number, warn: number, skip: number, ok: number }, unknown: any[], unknownCount: number }} DoctorResultModel
 * @typedef {{ title: string, body: string, code: string, detail: string }} DoctorErrorCopy
 * @typedef {{ kind: 'result', exitCode: number, signal: number | null, parsed: any, summary: DoctorResultModel, stdoutTruncated: boolean, stderrTruncated: boolean, stderr: string, stdout: string }} DoctorViewResult
 * @typedef {{ kind: 'failure', exitCode: number | null, signal: number | null, title: string, body: string, code: string | null, detail: string, stderr: string, stderrTruncated: boolean, stdout: string, stdoutTruncated: boolean }} DoctorViewFailure
 * @typedef {DoctorViewResult | DoctorViewFailure} DoctorInterpreted
 */

/**
 * @param {ReturnType<typeof parseDoctorJson>} parsed
 * @param {number} exitCode
 * @param {Record<string, unknown>} [firewallFacts]
 * @returns {DoctorResultModel}
 */
export function doctorSummary(parsed, exitCode, firewallFacts = {}) {
  const rawCounts = { ...parsed.counts };
  const checks = parsed.checks.map((entry) => doctorEffectiveEntry(entry, firewallFacts));
  /** @type {{ fail: number, warn: number, skip: number, ok: number }} */
  const counts = { fail: 0, warn: 0, skip: 0, ok: 0 };
  for (const entry of checks) {
    counts[/** @type {'ok' | 'fail' | 'warn' | 'skip'} */ (entry.status)] += 1;
  }
  const ordered = [
    ...checks.filter((entry) => entry.status === 'fail'),
    ...checks.filter((entry) => entry.status === 'warn'),
    ...checks.filter((entry) => entry.status === 'skip'),
    ...checks.filter((entry) => entry.status === 'ok'),
  ];
  const countWord = (value, one, many) => `${value} ${value === 1 ? one : many}`;
  /** @type {'ok' | 'warn' | 'err'} */
  let tone = 'ok';
  let title = '';
  let body = '';
  const mismatch =
    (exitCode === 1 && rawCounts.fail === 0) || (exitCode === 0 && rawCounts.fail > 0);
  if (mismatch) {
    tone = 'err';
    title = 'El resultado no coincide con el código de salida';
    if (exitCode === 1) {
      body = `ocd terminó con código 1 (la revisión encontró fallos) pero ninguna comprobación es un fallo (${countWord(counts.ok, 'correcta', 'correctas')}${counts.warn > 0 ? `, ${countWord(counts.warn, 'aviso', 'avisos')}` : ''}${counts.skip > 0 ? `, ${counts.skip} sin hacer` : ''}). No des por buena la revisión; vuelve a revisarla o revisa el PC.`;
    } else {
      body = `ocd terminó con código 0 (sin fallos) pero hay ${countWord(rawCounts.fail, 'fallo', 'fallos')} en las comprobaciones. No des por buena la revisión; revisa y arréglalo con el botón o el comando de la tarjeta, y vuelve a revisar.`;
    }
  } else if (counts.fail > 0) {
    tone = 'err';
    title = countWord(counts.fail, 'problema', 'problemas');
    const parts = [];
    if (counts.warn > 0) parts.push(countWord(counts.warn, 'aviso', 'avisos'));
    if (counts.skip > 0) parts.push(`${counts.skip} sin hacer`);
    if (counts.ok > 0) parts.push(countWord(counts.ok, 'correcta', 'correctas'));
    const actionable = ordered.some(
      (entry) => entry.status === 'fail' && entry.action && typeof entry.action.id === 'string',
    );
    const hint = actionable
      ? 'Revisa los fallos y arréglalos con el botón de la tarjeta o, si no tiene botón, con su comando; vuelve a revisar cuando termines.'
      : 'Revisa los fallos y arréglalos con el comando de abajo; vuelve a revisar cuando termines.';
    body = `${parts.length ? `${parts.join(', ')}. ` : ''}${hint}`;
  } else if (counts.warn > 0) {
    tone = 'warn';
    title = `Sin problemas: ${countWord(counts.warn, 'aviso', 'avisos')}`;
    body = 'No hay fallos en las comprobaciones. Los avisos señalan cosas que conviene revisar o arreglar; mira cada tarjeta para ver qué significa.';
  } else if (counts.skip > 0) {
    tone = 'warn';
    title = `Sin problemas: ${countWord(counts.skip, 'comprobación sin hacer', 'comprobaciones sin hacer')}`;
    body = 'Algunas comprobaciones no se pudieron hacer; no hay problemas conocidos en las demás.';
  } else if (counts.ok > 0) {
    tone = 'ok';
    title = `Todo listo: ${countWord(counts.ok, 'comprobación correcta', 'comprobaciones correctas')}`;
    body = 'No hay fallos ni avisos en las comprobaciones.';
  } else {
    tone = 'warn';
    title = 'La revisión no devolvió comprobaciones';
    body = 'No hay comprobaciones que mostrar.';
  }
  return { tone, title, body, ordered, counts, unknown: parsed.unknown, unknownCount: 0 };
}

/** @param {Date} date */
export function formatDoctorTime(date) {
  const pad = (value) => String(value).padStart(2, '0');
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

/**
 * Shows only the time when the check happened today, and the date too when it
 * was on another day.
 * @param {number} timestamp
 * @param {Date} [now]
 */
export function formatDoctorFirewallTime(timestamp, now = new Date()) {
  const date = new Date(timestamp);
  if (!Number.isFinite(date.getTime())) return '';
  const pad = (value) => String(value).padStart(2, '0');
  const time = `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate();
  if (sameDay) return time;
  return `${pad(date.getDate())}/${pad(date.getMonth() + 1)}/${date.getFullYear()} ${time}`;
}

/**
 * @param {string} value
 * @param {number} max
 */
export function clipDoctorText(value, max = 4000) {
  const text = typeof value === 'string' ? value : '';
  if (text.length <= max) return { text, clipped: false };
  return { text: `${text.slice(0, max)}…`, clipped: true };
}

const DOCTOR_ERRORS = {
  doctor_binary_missing: [
    'No se encontró el ocd instalado',
    'La app busca el binario que usa el servicio en ~/.local/bin/ocd. Instálalo ahí (ver docs/FIRST-RUN.md) y vuelve a revisar.',
  ],
  doctor_binary_untrusted: [
    'El ocd instalado no se puede ejecutar con seguridad',
    'El archivo ~/.local/bin/ocd debe ser un archivo ejecutable normal, propiedad de tu usuario o de root y que no puedan escribir su grupo ni otros usuarios. Corrígelo y vuelve a revisar.',
  ],
  doctor_unsupported: [
    'El ocd instalado es demasiado antiguo para este botón',
    'Esta versión de ocd no admite `ocd doctor --json`. Para revisar el PC ahora, ejecuta `ocd doctor` en una terminal. Actualiza el binario ~/.local/bin/ocd para ver aquí los comandos.',
  ],
  doctor_timeout: [
    'La revisión tardó demasiado',
    'El doctor no terminó a tiempo. La app dejó de esperar para no dejar la revisión colgada: el resultado es desconocido y el proceso puede seguir en marcha. Vuelve a intentarlo o revisa el PC.',
  ],
  doctor_timeout_output: [
    'La revisión terminó con la salida incompleta',
    'ocd terminó, pero su salida no se cerró a tiempo: el resultado puede estar incompleto. Vuelve a revisar el PC si quieres asegurarte.',
  ],
  doctor_busy: [
    'El proceso de la revisión anterior sigue vivo',
    'La app no inició otra revisión porque una anterior aún tiene un proceso vivo. No se sabe si llegó a terminar: el resultado es desconocido. Espera a que ese proceso se cierre y vuelve a intentarlo.',
  ],
  doctor_failed: [
    'No se pudo ejecutar el doctor',
    'La app no pudo iniciar, leer o esperar al proceso de ocd. Revisa la instalación y vuelve a intentarlo.',
  ],
};

/** @param {unknown} error @returns {DoctorErrorCopy} */
export function doctorErrorMessage(error) {
  const shaped =
    error && typeof error === 'object'
      ? /** @type {Record<string, unknown>} */ (error)
      : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'error';
  const message = typeof shaped.message === 'string' ? shaped.message : '';
  const mapped = Object.hasOwn(DOCTOR_ERRORS, code) ? DOCTOR_ERRORS[code] : null;
  if (mapped) return { title: mapped[0], body: mapped[1], code, detail: message };
  return {
    title: 'No se pudo completar la revisión',
    body: 'La app no pudo ejecutar el doctor o leer su resultado.',
    code,
    detail: message,
  };
}

/**
 * @param {unknown} run
 * @returns {DoctorInterpreted}
 */
export function interpretDoctorRun(run) {
  const shaped =
    run && typeof run === 'object'
      ? /** @type {Record<string, unknown>} */ (run)
      : {};
  const stdout = typeof shaped.stdout === 'string' ? shaped.stdout : '';
  const stderr = typeof shaped.stderr === 'string' ? shaped.stderr : '';
  const exitCode = Number.isInteger(shaped.exit_code)
    ? /** @type {number} */ (shaped.exit_code)
    : null;
  const signal = Number.isInteger(shaped.signal)
    ? /** @type {number} */ (shaped.signal)
    : null;
  const stdoutTruncated = shaped.stdout_truncated === true;
  const stderrTruncated = shaped.stderr_truncated === true;
  /**
   * @param {string} title
   * @param {string} body
   * @param {string | null} code
   * @param {string} detail
   * @returns {DoctorViewFailure}
   */
  const failure = (title, body, code, detail) => {
    const stderrClip = clipDoctorText(stderr);
    const stdoutClip = clipDoctorText(stdout);
    return {
      kind: 'failure',
      exitCode,
      signal,
      title,
      body,
      code,
      detail,
      stderr: stderrClip.text,
      stderrTruncated: stderrTruncated || stderrClip.clipped,
      stdout: stdoutClip.text,
      stdoutTruncated: stdoutTruncated || stdoutClip.clipped,
    };
  };

  if (signal !== null) {
    return failure(
      'El doctor se interrumpió por una señal',
      `El proceso terminó con la señal ${signal}; su salida no se puede usar como resultado.`,
      null,
      '',
    );
  }
  if (exitCode === null) {
    return failure(
      'El doctor no terminó normalmente',
      'El proceso no devolvió un código de salida utilizable.',
      null,
      '',
    );
  }
  const lowerStderr = stderr.toLocaleLowerCase();
  const looksOld =
    exitCode === 2 &&
    ((lowerStderr.includes('unknown command') && lowerStderr.includes('doctor')) ||
      (lowerStderr.includes('usage: ocd') && !lowerStderr.includes('doctor')) ||
      lowerStderr.includes('doctor takes no arguments') ||
      lowerStderr.includes("unknown option '--json'"));
  if (looksOld) {
    const mapped = doctorErrorMessage({ code: 'doctor_unsupported', message: stderr.trim() });
    return failure(mapped.title, mapped.body, mapped.code, mapped.detail);
  }
  if (exitCode !== 0 && exitCode !== 1) {
    return failure(
      `El doctor terminó con código ${exitCode}`,
      'La revisión no terminó como se esperaba; no se muestra como resultado.',
      null,
      '',
    );
  }
  if (stdoutTruncated) {
    return failure(
      'La salida del doctor llegó recortada',
      'No se puede leer el resultado completo del doctor; se muestra la salida recortada abajo y no se usan sus comandos.',
      null,
      '',
    );
  }
  const parsed = parseDoctorJson(stdout);
  if (!parsed.valid) {
    return failure(
      'El doctor no devolvió un resultado válido',
      'La salida de ocd no es el documento JSON del doctor (versión 1); se muestra tal cual abajo y no se usan comandos.',
      null,
      '',
    );
  }
  if (parsed.checks.length === 0) {
    return failure(
      'El doctor no devolvió comprobaciones',
      'El documento del doctor no trae ninguna comprobación; no se muestra como resultado.',
      null,
      '',
    );
  }
  return {
    kind: 'result',
    exitCode,
    signal,
    parsed,
    summary: doctorSummary(parsed, exitCode),
    stdoutTruncated,
    stderrTruncated,
    stderr: clipDoctorText(stderr).text,
    stdout: clipDoctorText(stdout).text,
  };
}
