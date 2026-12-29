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
  firewall_not_authorized: [
    'No se pudo pedir la contraseña del sistema',
    'No hay autorización o agente de autenticación disponible para pkexec. Abre los puertos con el comando indicado en una terminal.',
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
  invalid_console: [
    'El número de consola no es válido',
    'La consola no se pudo identificar para abrir su firewall.',
  ],
};

/** @param {unknown} error */
export function firewallErrorMessage(error) {
  const shaped = error && typeof error === 'object' ? /** @type {Record<string, unknown>} */ (error) : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'error';
  const mapped = FIREWALL_ERRORS[code];
  if (mapped) return { title: mapped[0], body: mapped[1], code };
  return {
    title: 'No se pudo abrir el firewall',
    body: 'El sistema no pudo abrir los puertos de la consola. La consola sigue creada; vuelve a intentarlo o usa el comando indicado.',
    code,
  };
}

/** @param {unknown} error */
export function createConsoleError(error) {
  const shaped = error && typeof error === 'object' ? /** @type {Record<string, unknown>} */ (error) : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'error';
  const message = typeof shaped.message === 'string' ? shaped.message : '';
  if (code === 'invalid_config') {
    return {
      field: 'form',
      title: 'No se pudo crear la consola',
      body: 'El nombre de la consola no es válido. Revisa el nombre e inténtalo de nuevo.',
      code,
    };
  }
  if (code === 'config_in_use') {
    return {
      field: 'form',
      title: 'El servicio está ocupado',
      body: 'Hay otra operación en marcha. Espera un momento y vuelve a intentarlo.',
      code,
    };
  }
  if (code === 'port_busy') {
    return {
      field: 'form',
      title: 'No hay puertos libres para otra consola',
      body: 'El PC no tiene un bloque de puertos libre para una consola nueva. Libera los puertos o detén el proceso que los usa.',
      code,
    };
  }
  if (code === 'daemon_stopped' || code === 'transport' || code === 'malformed') {
    return {
      field: 'form',
      title: 'Se perdió la conexión con el servicio',
      body: 'No se sabe si la consola llegó a crearse. Actualiza la lista de consolas antes de volver a intentarlo.',
      code,
    };
  }
  return {
    field: 'form',
    title: 'No se pudo crear la consola',
    body: message || 'El servicio rechazó la creación de la consola.',
    code,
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

/** @param {unknown} response */
export function parsePaired(response) {
  const shaped = response && typeof response === 'object' ? /** @type {Record<string, unknown>} */ (response) : {};
  const paired =
    shaped.paired && typeof shaped.paired === 'object'
      ? /** @type {Record<string, unknown>} */ (shaped.paired)
      : null;
  if (!paired) return null;
  const name =
    typeof paired.name === 'string' && paired.name.trim() ? paired.name.trim() : 'Dispositivo';
  const uuid = typeof paired.uuid === 'string' ? paired.uuid : '';
  const remaining = Array.isArray(shaped.remaining)
    ? shaped.remaining.filter((item) => item && typeof item === 'object')
    : [];
  return { name, uuid, enabled: paired.enabled !== false, remaining };
}
