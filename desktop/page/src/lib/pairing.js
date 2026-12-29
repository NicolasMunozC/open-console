/**
 * Pairing and device-list helpers: pure normalization and Spanish text.
 * PINs never enter these helpers except as the short string that is sent to
 * the daemon; no helper returns or logs a PIN.
 */

export const PAIRING_POLL_MS = 1500;

/** @param {unknown} value */
export function sanitizePin(value) {
  return String(value ?? '')
    .replace(/\D+/g, '')
    .slice(0, 4);
}

/** @param {unknown} value */
export function isValidPin(value) {
  return typeof value === 'string' && /^\d{4}$/.test(value);
}

/** @param {unknown} value */
function validRequestId(value) {
  return typeof value === 'string' && /^[0-9a-fA-F]{32}$/.test(value);
}

/** @param {unknown} response */
export function normalizePairingRequests(response) {
  const shaped = response && typeof response === 'object' ? /** @type {Record<string, unknown>} */ (response) : {};
  const list = Array.isArray(shaped.requests) ? shaped.requests : [];
  const out = [];
  for (const item of list) {
    if (!item || typeof item !== 'object') continue;
    if (!validRequestId(item.id)) continue;
    const name =
      typeof item.name === 'string' && item.name.trim() ? item.name.trim() : 'Dispositivo Moonlight';
    const address = typeof item.address === 'string' ? item.address : '';
    out.push({ id: item.id, name, address });
  }
  return out;
}

/** @param {unknown} response */
export function normalizeDevices(response) {
  const shaped = response && typeof response === 'object' ? /** @type {Record<string, unknown>} */ (response) : {};
  const list = Array.isArray(shaped.devices) ? shaped.devices : [];
  const out = [];
  const seen = new Set();
  for (const item of list) {
    if (!item || typeof item !== 'object') continue;
    const uuid = typeof item.uuid === 'string' ? item.uuid : '';
    if (!/^[A-Za-z0-9_-]{1,64}$/.test(uuid) || seen.has(uuid)) continue;
    seen.add(uuid);
    const name =
      typeof item.name === 'string' && item.name.trim() ? item.name.trim() : 'Dispositivo';
    out.push({ name, uuid, enabled: item.enabled !== false });
  }
  return out;
}

const PAIRING_ERRORS = {
  invalid_pin: ['PIN no válido', 'Escribe las 4 cifras del PIN que muestra Moonlight. Solo números, sin espacios.'],
  pin_rejected: [
    'PIN incorrecto',
    'Ese PIN no vale. Moonlight cambia el PIN cada vez que lo pides: pide uno nuevo en el dispositivo y escríbelo aquí.',
  ],
  no_pairing_request: [
    'Moonlight no ha pedido ningún PIN',
    'Abre Moonlight en el dispositivo y elige la consola. Cuando muestre el PIN de 4 cifras, aparecerá aquí.',
  ],
  multiple_pairing_requests: [
    'Hay varias solicitudes de PIN',
    'Elige en la lista el dispositivo que quieres emparejar antes de escribir el PIN.',
  ],
  pairing_request_not_found: [
    'La solicitud de PIN expiró',
    'Moonlight canceló o cambió esa solicitud. Pide un PIN nuevo en el dispositivo y vuelve a intentarlo.',
  ],
  pairing_timeout: [
    'Moonlight no respondió a tiempo',
    'La solicitud tardó demasiado. Pide un PIN nuevo en Moonlight y vuelve a intentarlo.',
  ],
  timeout: [
    'El servicio no respondió a tiempo',
    'El emparejamiento tardó demasiado. Vuelve a intentarlo con una solicitud nueva de Moonlight.',
  ],
  console_not_running: [
    'La consola está apagada',
    'El emparejamiento necesita la consola encendida. Enciéndela y vuelve a intentarlo.',
  ],
  console_not_found: [
    'La consola ya no existe',
    'La lista de consolas cambió. Actualiza la pantalla y elige otra consola.',
  ],
  console_has_device: [
    'La consola ya tiene un dispositivo emparejado',
    'Alguien emparejó un dispositivo mientras tanto. Para usar otro, desempareja el actual o crea una consola nueva.',
  ],
  pairing_busy: [
    'Ya hay un emparejamiento en marcha',
    'Espera a que termine la otra operación de esta consola y vuelve a intentarlo.',
  ],
  sunshine_unavailable: [
    'Sunshine no responde',
    'La consola no contestó a tiempo. Comprueba que esté encendida y vuelve a intentarlo.',
  ],
  sunshine_auth_failed: [
    'Sunshine rechazó la conexión del servicio',
    'El servicio no pudo autenticarse con Sunshine en la consola. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_unexpected_response: [
    'Sunshine dio una respuesta inesperada',
    'La consola contestó algo que el servicio no entiende. Vuelve a intentarlo.',
  ],
  sunshine_bad_response: [
    'Sunshine dio una respuesta no válida',
    'La consola contestó algo que el servicio no entiende. Vuelve a intentarlo.',
  ],
  sunshine_credentials_unavailable: [
    'Faltan las credenciales de Sunshine',
    'La consola no tiene listas sus credenciales de Sunshine. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_certificate_unavailable: [
    'Falta el certificado de Sunshine',
    'La consola no tiene su certificado de Sunshine. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_certificate_mismatch: [
    'El certificado de la consola no coincide',
    'Por seguridad no se envió el PIN. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_state_unavailable: [
    'No se pudo leer el estado de Sunshine',
    'El servicio no pudo comprobar los dispositivos emparejados. Reinicia la consola y vuelve a intentarlo.',
  ],
  pairing_not_confirmed: [
    'Moonlight no completó el emparejamiento',
    'El PIN se aceptó, pero el dispositivo no apareció como emparejado. Pide un PIN nuevo en Moonlight y vuelve a intentarlo.',
  ],
  pairing_duplicate_cleanup_failed: [
    'No se pudo limpiar un emparejamiento anterior',
    'Comprueba la lista de dispositivos de la consola y vuelve a intentarlo.',
  ],
  invalid_client_name: [
    'El nombre del dispositivo no es válido',
    'Cierra el panel y elige de nuevo la solicitud de Moonlight.',
  ],
  invalid_pairing_request: [
    'La solicitud de PIN no es válida',
    'Cierra el panel y vuelve a intentarlo con una solicitud nueva de Moonlight.',
  ],
  invalid_operation: [
    'El servicio rechazó la operación',
    'Vuelve a intentarlo; si sigue igual, cierra y abre la aplicación.',
  ],
  daemon_stopped: [
    'Se perdió la conexión con el servicio',
    'El emparejamiento se detuvo. Cuando vuelva el servicio, vuelve a intentarlo.',
  ],
  transport: [
    'Se perdió la conexión con el servicio',
    'El emparejamiento se detuvo. Cuando vuelva el servicio, vuelve a intentarlo.',
  ],
  malformed: [
    'Se perdió la conexión con el servicio',
    'El emparejamiento se detuvo. Cuando vuelva el servicio, vuelve a intentarlo.',
  ],
  host_unavailable: [
    'Se perdió la conexión con el servicio',
    'El emparejamiento se detuvo. Cuando vuelva el servicio, vuelve a intentarlo.',
  ],
};

/** @param {unknown} error */
export function pairingErrorMessage(error) {
  const shaped = error && typeof error === 'object' ? /** @type {Record<string, unknown>} */ (error) : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'error';
  const mapped = PAIRING_ERRORS[code];
  if (mapped) return { title: mapped[0], body: mapped[1], code };
  return {
    title: 'No se pudo emparejar',
    body: 'El servicio rechazó el emparejamiento. Vuelve a intentarlo con una solicitud nueva de Moonlight.',
    code,
  };
}

const UNPAIR_ERRORS = {
  device_not_found: [
    'El dispositivo ya no estaba emparejado',
    'La lista de dispositivos cambió. Se actualizó para mostrar los que siguen emparejados.',
  ],
  console_not_running: [
    'La consola está apagada',
    'Desemparejar necesita la consola encendida. Enciéndela y vuelve a intentarlo.',
  ],
  console_not_found: [
    'La consola ya no existe',
    'La lista de consolas cambió. Actualiza la pantalla y elige otra consola.',
  ],
  invalid_device_id: [
    'El dispositivo no es válido',
    'Actualiza la lista de dispositivos y vuelve a intentarlo.',
  ],
  pairing_busy: [
    'Ya hay un emparejamiento en marcha',
    'Espera a que termine la otra operación de esta consola y vuelve a intentarlo.',
  ],
};

/** @param {unknown} error */
export function devicesErrorMessage(error) {
  const shaped = error && typeof error === 'object' ? /** @type {Record<string, unknown>} */ (error) : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'error';
  const mapped = UNPAIR_ERRORS[code] || PAIRING_ERRORS[code];
  if (mapped) {
    if (code === 'console_not_running') {
      return {
        title: 'La consola está apagada',
        body: 'Enciéndela para ver qué dispositivo tiene emparejado.',
        code,
      };
    }
    return { title: mapped[0], body: mapped[1], code };
  }
  return {
    title: 'No se pudo cargar el dispositivo',
    body: 'El servicio no pudo consultar los dispositivos emparejados. Vuelve a intentarlo.',
    code,
  };
}

/** @param {unknown} error */
export function unpairErrorMessage(error) {
  const shaped = error && typeof error === 'object' ? /** @type {Record<string, unknown>} */ (error) : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'error';
  const mapped = UNPAIR_ERRORS[code] || PAIRING_ERRORS[code];
  if (mapped) return { title: mapped[0], body: mapped[1], code };
  return {
    title: 'No se pudo desemparejar el dispositivo',
    body: 'El servicio rechazó la operación. Vuelve a intentarlo.',
    code,
  };
}
