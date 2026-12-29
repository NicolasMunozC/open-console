/**
 * Create-console and firewall helpers: pure Spanish text and error mapping.
 * The page never asks for or handles the system password: only pkexec,
 * outside the app, does.
 */

/** @param {number} index */
export function firewallRemedy(index) {
  return `ocd console firewall ${index} open`;
}

const FIREWALL_ERRORS = {
  firewall_cancelled: [
    'Se canceló la petición de contraseña',
    'No se abrió el firewall porque se canceló el aviso de contraseña del sistema. La consola sigue creada; puedes volver a intentarlo cuando quieras.',
  ],
  firewall_no_agent: [
    'No hay un agente de autenticación',
    'No hay un agente de autenticación gráfico (polkit) disponible para pedir la contraseña del sistema. Instálalo o abre los puertos con el comando indicado en una terminal.',
  ],
  firewall_not_authorized: [
    'No se concedió la autorización',
    'El sistema no concedió la autorización para abrir el firewall y no indica el motivo. Puedes volver a intentarlo o abrir los puertos con el comando indicado en una terminal.',
  ],
  firewall_helper_missing: [
    'El ayudante del firewall no está instalado',
    'Falta /usr/lib/open-console/oc-firewall en el PC. Instálalo (ver docs/FIRST-RUN.md) o abre los puertos con el comando indicado.',
  ],
  firewall_unknown_firewall: [
    'El firewall del PC no está gestionado por el ayudante',
    'El ayudante encontró reglas de firewall que no reconoce. Abre los puertos a mano o revisa el firewall del PC.',
  ],
  firewall_partial: [
    'El firewall quedó abierto solo en parte',
    'No se pudieron abrir todos los puertos de la consola. Vuelve a intentarlo o revisa el firewall del PC.',
  ],
  firewall_conflict: [
    'Hay un conflicto con una regla del firewall',
    'Una regla del firewall del PC impide abrir los puertos de la consola. Revisa esa regla y vuelve a intentarlo.',
  ],
  firewall_root_required: [
    'El ayudante del firewall necesita permisos de administrador',
    'No se pudo pedir la contraseña del sistema. Abre los puertos con el comando indicado en una terminal.',
  ],
  firewall_failed: [
    'No se pudo completar la apertura del firewall',
    'El ayudante del firewall no terminó correctamente; no se pudo completar la apertura. La consola sigue creada; vuelve a intentarlo o usa el comando indicado.',
  ],
  firewall_not_started: [
    'No se pudo iniciar la petición de contraseña',
    'No se pudo ejecutar pkexec para abrir el firewall, así que no se abrió ningún puerto. La consola sigue creada; vuelve a intentarlo o usa el comando indicado en una terminal.',
  ],
  firewall_timeout: [
    'No se sabe si el firewall quedó abierto',
    'La petición del firewall no terminó a tiempo. Puede que se haya detenido pkexec pero el ayudante con permisos siga ejecutándose, así que no se sabe si los puertos quedaron abiertos o si cambiarán. Revisa el firewall del PC o vuelve a intentarlo con el comando indicado.',
  ],
  firewall_pending: [
    'Ya hay una petición del firewall en marcha',
    'La petición anterior de esta consola todavía sigue viva. Espera a que termine antes de volver a intentarlo; no se sabe si alcanzó a abrir los puertos.',
  ],
  invalid_console: [
    'El número de consola no es válido',
    'La consola no se pudo identificar para abrir su firewall.',
  ],
};

const HELPER_DETAIL_PREFIXES = {
  firewall_failed: [
    'helper failed (helper exit 1): ',
    'helper rejected the request (helper exit 2): ',
  ],
  firewall_unknown_firewall: ['unmanaged firewall (helper exit 3): '],
  firewall_partial: ['partial firewall change (helper exit 4): '],
  firewall_conflict: ['conflict with a user firewall rule (helper exit 5): '],
};

/**
 * Only the helper's own output goes in the helper-detail block; the app's
 * synthesized English explanation (pkexec/spawn/timeout messages) never does.
 * @param {string} code
 * @param {unknown} message
 */
function helperDetailFromMessage(code, message) {
  if (typeof message !== 'string' || !message) return null;
  const prefixes = HELPER_DETAIL_PREFIXES[code] || [];
  let remainder = null;
  for (const prefix of prefixes) {
    if (message.startsWith(prefix)) {
      remainder = message.slice(prefix.length);
      break;
    }
  }
  if (remainder === null && code === 'firewall_failed') {
    const match = /^helper failed \(exit \d+\): /.exec(message);
    if (match) remainder = message.slice(match[0].length);
  }
  if (remainder === null) return null;
  const trimmed = remainder.trim();
  return trimmed || null;
}

/** @param {unknown} error */
export function firewallErrorMessage(error) {
  const shaped = error && typeof error === 'object' ? /** @type {Record<string, unknown>} */ (error) : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'error';
  const detail = helperDetailFromMessage(code, shaped.message);
  const mapped = FIREWALL_ERRORS[code];
  if (mapped) return { title: mapped[0], body: mapped[1], code, detail };
  return {
    title: 'No se pudo abrir el firewall',
    body: 'El sistema no pudo abrir los puertos de la consola. La consola sigue creada; vuelve a intentarlo o usa el comando indicado.',
    code,
    detail,
  };
}

/** @param {unknown} error */
export function createConsoleError(error) {
  const shaped = error && typeof error === 'object' ? /** @type {Record<string, unknown>} */ (error) : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'error';
  const message = typeof shaped.message === 'string' ? shaped.message : '';
  const detail = message.trim() ? message.trim() : null;
  /** @param {string} title @param {string} body @param {boolean} [unknownOutcome] */
  const make = (title, body, unknownOutcome = false) => ({
    field: 'form',
    title,
    body,
    code,
    ...(detail ? { detail } : {}),
    ...(unknownOutcome ? { unknownOutcome: true } : {}),
  });
  if (code === 'invalid_config') {
    return make(
      'No se pudo crear la consola',
      'El nombre de la consola no es válido. Revisa el nombre e inténtalo de nuevo.',
    );
  }
  if (code === 'invalid_console_index') {
    return make(
      'No hay números libres para otra consola',
      'El servicio ya tiene consolas en todos los números disponibles (del 1 al 8) o sus bloques de puertos están ocupados. Elimina una consola que no uses o libera los puertos y vuelve a intentarlo.',
    );
  }
  if (code === 'config_in_use') {
    return make(
      'El servicio está ocupado',
      'Hay otra operación en marcha. Espera un momento y vuelve a intentarlo.',
    );
  }
  if (code === 'port_busy') {
    return make(
      'No hay puertos libres para otra consola',
      'El PC no tiene un bloque de puertos libre para una consola nueva. Libera los puertos o detén el proceso que los usa.',
    );
  }
  if (code === 'internal_error' && /no free console index/i.test(message)) {
    return make(
      'No hay números libres para otra consola',
      'El servicio ya tiene consolas en todos los números disponibles (del 1 al 8) o sus bloques de puertos están ocupados. Elimina una consola que no uses o libera los puertos y vuelve a intentarlo.',
    );
  }
  if (code === 'daemon_not_ready' || code === 'console_not_ready') {
    return make(
      'El servicio todavía no está listo',
      'El servicio está preparando su estado y no llegó a crear la consola. Espera un momento y vuelve a intentarlo.',
    );
  }
  if (code === 'config_write_failed' || code === 'io_error') {
    return make(
      'El servicio no pudo guardar la consola',
      'No se pudo guardar la configuración del servicio, así que la consola no se creó. Revisa el detalle del servicio y vuelve a intentarlo.',
    );
  }
  if (code === 'bad_request' || code === 'invalid_json') {
    return make(
      'El servicio rechazó la petición',
      'La petición para crear la consola no es válida. Revisa el nombre e inténtalo de nuevo.',
    );
  }
  if (code === 'timeout') {
    return make(
      'No se sabe si la consola se creó',
      'El servicio no respondió a tiempo. La consola pudo haberse creado o no; actualiza la lista de consolas antes de volver a intentarlo.',
      true,
    );
  }
  if (
    code === 'daemon_stopped' ||
    code === 'transport' ||
    code === 'malformed' ||
    code === 'host_unavailable'
  ) {
    return make(
      'No se sabe si la consola se creó',
      'Se perdió la conexión con el servicio antes de saber si la consola llegó a crearse. Actualiza la lista de consolas antes de volver a intentarlo.',
      true,
    );
  }
  if (code === 'internal_error') {
    return make(
      'El servicio no pudo crear la consola',
      'El servicio rechazó la creación de la consola. Revisa el detalle del servicio y vuelve a intentarlo.',
    );
  }
  return make(
    'No se pudo crear la consola',
    'El servicio rechazó la creación de la consola. Revisa el detalle del servicio y vuelve a intentarlo.',
  );
}

export function createUnreadableConsoleError() {
  return {
    field: 'form',
    title: 'No se sabe si la consola se creó',
    body: 'El servicio respondió, pero no se pudo leer el número o el puerto de la consola. Se actualizará la lista de consolas antes de permitir otro intento.',
    code: null,
    unknownOutcome: true,
  };
}

/** @param {unknown} response */
export function parseCreatedConsole(response) {
  const shaped = response && typeof response === 'object' ? /** @type {Record<string, unknown>} */ (response) : {};
  const created =
    shaped.console && typeof shaped.console === 'object'
      ? /** @type {Record<string, unknown>} */ (shaped.console)
      : null;
  if (!created) return null;
  const index = created.index;
  const port = created.port;
  const name = typeof created.name === 'string' ? created.name : '';
  if (typeof index !== 'number' || !Number.isInteger(index) || index < 1 || index > 8) return null;
  if (typeof port !== 'number' || !Number.isInteger(port) || port < 1 || port > 65535) return null;
  return { index, name, port };
}

/** @param {unknown} value */
function normalizeOutcomeDevices(value) {
  if (!Array.isArray(value)) return [];
  const out = [];
  for (const item of value) {
    if (!item || typeof item !== 'object') continue;
    const shaped = /** @type {Record<string, unknown>} */ (item);
    const uuid = typeof shaped.uuid === 'string' ? shaped.uuid : '';
    const name =
      typeof shaped.name === 'string' && shaped.name.trim()
        ? shaped.name.trim()
        : uuid || 'Dispositivo';
    out.push({ name, uuid, enabled: shaped.enabled !== false });
  }
  return out;
}

/** @param {unknown} response */
export function parsePairingOutcome(response) {
  const shaped = response && typeof response === 'object' ? /** @type {Record<string, unknown>} */ (response) : {};
  const pairedRaw =
    shaped.paired && typeof shaped.paired === 'object'
      ? /** @type {Record<string, unknown>} */ (shaped.paired)
      : null;
  const paired = pairedRaw
    ? {
        name:
          typeof pairedRaw.name === 'string' && pairedRaw.name.trim()
            ? pairedRaw.name.trim()
            : 'Dispositivo',
        uuid: typeof pairedRaw.uuid === 'string' ? pairedRaw.uuid : '',
        enabled: pairedRaw.enabled !== false,
      }
    : null;
  const hasOutcome =
    typeof shaped.confirmed === 'boolean' ||
    Object.hasOwn(shaped, 'paired') ||
    Object.hasOwn(shaped, 'replaced') ||
    Object.hasOwn(shaped, 'remaining') ||
    Object.hasOwn(shaped, 'unverified');
  const confirmed =
    typeof shaped.confirmed === 'boolean' ? shaped.confirmed : Boolean(paired);
  return {
    hasOutcome,
    confirmed,
    paired,
    previously_paired: shaped.previously_paired === true,
    replaced: normalizeOutcomeDevices(shaped.replaced),
    remaining: normalizeOutcomeDevices(shaped.remaining),
    unverified: normalizeOutcomeDevices(shaped.unverified),
  };
}

/** @param {unknown} response */
export function parsePaired(response) {
  const outcome = parsePairingOutcome(response);
  if (!outcome.paired) return null;
  return {
    ...outcome.paired,
    confirmed: outcome.confirmed,
    replaced: outcome.replaced,
    remaining: outcome.remaining,
    unverified: outcome.unverified,
  };
}
