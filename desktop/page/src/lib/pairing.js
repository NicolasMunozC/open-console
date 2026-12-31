/**
 * Pairing and device-list helpers: pure normalization and Spanish text.
 * PINs never enter these helpers except as the short string that is sent to
 * the daemon; no helper returns or logs a PIN.
 */

export const PAIRING_POLL_MS = 1500;
export const DEVICES_START_RETRY_MS = 1500;
export const DEVICES_START_GRACE_MS = 60000;

/** @param {unknown} error */
export function isSunshineUnavailable(error) {
  const shaped = error && typeof error === 'object' ? /** @type {Record<string, unknown>} */ (error) : {};
  return shaped.code === 'sunshine_unavailable';
}

/**
 * Milliseconds to wait before another device-list query while Sunshine starts,
 * or null once the bounded grace period has run out.
 * @param {number} waitingSince
 * @param {number} [now]
 */
export function nextDevicesRetryDelay(waitingSince, now = Date.now()) {
  const elapsed = Math.max(0, now - waitingSince);
  const remaining = DEVICES_START_GRACE_MS - elapsed;
  if (remaining <= 0) return null;
  return Math.min(DEVICES_START_RETRY_MS, remaining);
}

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
  let list = [];
  let unreadable = 0;
  if (Array.isArray(shaped.requests)) {
    list = shaped.requests;
  } else {
    unreadable += 1;
  }
  const out = [];
  const seen = new Set();
  for (const item of list) {
    if (!item || typeof item !== 'object') {
      unreadable += 1;
      continue;
    }
    if (!validRequestId(item.id)) {
      unreadable += 1;
      continue;
    }
    if (seen.has(item.id)) continue;
    seen.add(item.id);
    const name =
      typeof item.name === 'string' && item.name.trim() ? item.name.trim() : 'Dispositivo Moonlight';
    const address = typeof item.address === 'string' ? item.address : '';
    out.push({ id: item.id, name, address });
  }
  return { requests: out, unreadable };
}

/** @param {unknown} response */
export function normalizeDevices(response) {
  const shaped = response && typeof response === 'object' ? /** @type {Record<string, unknown>} */ (response) : {};
  let list = [];
  let unreadable = 0;
  if (Array.isArray(shaped.devices)) {
    list = shaped.devices;
  } else {
    unreadable += 1;
  }
  const out = [];
  const seen = new Set();
  for (const item of list) {
    if (!item || typeof item !== 'object' || Array.isArray(item)) {
      unreadable += 1;
      continue;
    }
    const uuid = typeof item.uuid === 'string' ? item.uuid : '';
    if (!/^[A-Za-z0-9_-]{1,64}$/.test(uuid)) {
      unreadable += 1;
      continue;
    }
    if (seen.has(uuid)) continue;
    seen.add(uuid);
    const name =
      typeof item.name === 'string' && item.name.trim() ? item.name.trim() : 'Dispositivo';
    out.push({ name, uuid, enabled: item.enabled !== false });
  }
  return { devices: out, unreadable };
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
    'La solicitud tardó demasiado. El dispositivo puede haber quedado emparejado; revisa la lista de dispositivos antes de volver a intentarlo.',
  ],
  poll_timeout: [
    'No se pudo consultar la solicitud',
    'El servicio no respondió a la consulta de solicitudes. El panel sigue abierto y se volverá a intentar; no se envió ningún PIN.',
  ],
  timeout: [
    'El servicio no respondió a tiempo',
    'No se sabe si el emparejamiento terminó. Revisa la lista de dispositivos antes de volver a intentarlo.',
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
    'La conexión con Sunshine presentó un certificado distinto del guardado. Reinicia la consola y vuelve a intentarlo; si ya habías enviado el PIN, revisa la lista de dispositivos.',
  ],
  sunshine_state_unavailable: [
    'No se pudo leer el estado de Sunshine',
    'El servicio no pudo comprobar los dispositivos emparejados. Revisa la lista de dispositivos antes de volver a intentarlo.',
  ],
  pairing_not_confirmed: [
    'Moonlight no completó el emparejamiento',
    'El PIN se envió, pero el dispositivo no apareció a tiempo como emparejado. Puede aparecer más tarde; revisa la lista de dispositivos antes de volver a intentarlo.',
  ],
  console_changed: [
    'La consola cambió',
    'La consola cambió mientras escribías el PIN, así que no se envió. Revisa la lista de consolas y vuelve a intentarlo.',
  ],
  devices_unknown: [
    'No se pudo comprobar la lista de dispositivos',
    'No se sabe si la consola ya tiene un dispositivo emparejado, así que no se envió el PIN. Espera a que termine la consulta y vuelve a intentarlo.',
  ],
  unreadable_device_list: [
    'No se pudo leer la lista de dispositivos',
    'La consola tiene un registro de dispositivo que la aplicación no puede leer, así que no se sabe si está vacía. Para borrar todos los dispositivos de la consola usa este comando en una terminal.',
  ],
  pairing_duplicate_cleanup_failed: [
    'No se pudo limpiar un emparejamiento anterior',
    'El dispositivo puede haberse emparejado o quedar algún dispositivo anterior; comprueba la lista de dispositivos de la consola y vuelve a intentarlo.',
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
    'No se sabe si el emparejamiento terminó. Cuando vuelva el servicio, revisa la lista de dispositivos antes de volver a intentarlo.',
  ],
  transport: [
    'Se perdió la conexión con el servicio',
    'No se sabe si el emparejamiento terminó. Cuando vuelva el servicio, revisa la lista de dispositivos antes de volver a intentarlo.',
  ],
  malformed: [
    'Se perdió la conexión con el servicio',
    'No se sabe si el emparejamiento terminó. Cuando vuelva el servicio, revisa la lista de dispositivos antes de volver a intentarlo.',
  ],
  host_unavailable: [
    'Se perdió la conexión con el servicio',
    'No se sabe si el emparejamiento terminó. Cuando vuelva el servicio, revisa la lista de dispositivos antes de volver a intentarlo.',
  ],
};

/** @param {Array<{ name?: string, uuid?: string }>} items */
function outcomeNames(items) {
  const names = items.map((item) => item.name || item.uuid || 'Dispositivo').filter(Boolean);
  return names.join(', ');
}

/**
 * @param {unknown} error
 * @param {ReturnType<import('./consoleAdmin.js').parsePairingOutcome> | null} [outcome]
 */
export function pairingErrorMessage(error, outcome = null) {
  const shaped = error && typeof error === 'object' ? /** @type {Record<string, unknown>} */ (error) : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'error';
  const mapped = PAIRING_ERRORS[code];
  const base = mapped
    ? { title: mapped[0], body: mapped[1], code }
    : {
        title: 'No se pudo emparejar',
        body: 'El servicio rechazó el emparejamiento. Vuelve a intentarlo con una solicitud nueva de Moonlight.',
        code,
      };
  if (!outcome || !outcome.hasOutcome) return base;
  const remaining = outcomeNames(outcome.remaining || []);
  const unverified = outcomeNames(outcome.unverified || []);
  const notes = [];
  if (remaining) notes.push(`Siguen emparejados: ${remaining}.`);
  if (unverified) notes.push(`No se pudo confirmar si se quitaron: ${unverified}.`);
  const noteText = notes.length ? ` ${notes.join(' ')}` : '';
  if (outcome.confirmed === true && outcome.paired) {
    const name = outcome.paired.name || outcome.paired.uuid || 'El dispositivo';
    if (code === 'console_not_running') {
      return {
        title: 'La consola se apagó durante el emparejamiento',
        body: `La consola se apagó, pero ${name} quedó emparejado.${noteText} Enciéndela y revisa la lista de dispositivos.`.replace(
          /\s+/g,
          ' ',
        ),
        code,
      };
    }
    return {
      title: `${name} quedó emparejado`,
      body: `${name} quedó emparejado.${noteText} Revisa la lista de dispositivos de la consola.`.replace(
        /\s+/g,
        ' ',
      ),
      code,
    };
  }
  if (code === 'pin_rejected') return base;
  if (code === 'pairing_timeout') {
    return {
      title: 'No se pudo confirmar si el dispositivo quedó emparejado',
      body: `El servicio no recibió a tiempo la respuesta de Moonlight. El dispositivo puede haber quedado emparejado; revisa la lista de dispositivos antes de volver a intentarlo.${noteText}`.trim(),
      code,
    };
  }
  if (code === 'pairing_not_confirmed') {
    return {
      title: 'No se pudo confirmar el emparejamiento',
      body: `El PIN se envió, pero el dispositivo no apareció a tiempo en la lista. Puede aparecer más tarde; revisa la lista de dispositivos antes de volver a intentarlo.${noteText}`.trim(),
      code,
    };
  }
  if (code === 'pairing_duplicate_cleanup_failed') {
    return {
      title: 'El dispositivo no aparece en la lista tras emparejarlo',
      body: `El servicio lo confirmó un momento, pero ya no aparece en la lista de dispositivos. Revisa la lista y vuelve a intentarlo.${noteText}`.trim(),
      code,
    };
  }
  if (code === 'console_not_running') {
    return {
      title: 'La consola se apagó durante el emparejamiento',
      body: `No se pudo confirmar si el dispositivo quedó emparejado. Enciéndela y revisa la lista de dispositivos antes de volver a intentarlo.${noteText}`.trim(),
      code,
    };
  }
  return {
    title: base.title,
    body: `El PIN ya se envió, pero no se pudo confirmar si el dispositivo quedó emparejado. Puede haber quedado emparejado; revisa la lista de dispositivos antes de volver a intentarlo.${noteText}`.trim(),
    code,
  };
}

const DEVICES_ERRORS = {
  console_not_running: [
    'La consola está apagada',
    'Enciéndela para ver qué dispositivo tiene emparejado.',
  ],
  console_not_found: [
    'La consola ya no existe',
    'La lista de consolas cambió. Actualiza la pantalla y elige otra consola.',
  ],
  pairing_busy: [
    'La consola está ocupada',
    'Hay una operación en marcha en esta consola. Espera a que termine y vuelve a consultar la lista de dispositivos.',
  ],
  sunshine_unavailable: [
    'Sunshine no responde',
    'No se pudo consultar la lista de dispositivos porque la consola no contestó. Comprueba que esté encendida y vuelve a intentarlo.',
  ],
  sunshine_auth_failed: [
    'Sunshine rechazó la conexión del servicio',
    'No se pudo consultar la lista de dispositivos porque el servicio no pudo autenticarse con Sunshine. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_unexpected_response: [
    'Sunshine dio una respuesta inesperada',
    'No se pudo leer la lista de dispositivos de la consola. Vuelve a intentarlo.',
  ],
  sunshine_bad_response: [
    'Sunshine dio una respuesta no válida',
    'No se pudo leer la lista de dispositivos de la consola. Vuelve a intentarlo.',
  ],
  sunshine_credentials_unavailable: [
    'Faltan las credenciales de Sunshine',
    'La consola no tiene listas sus credenciales de Sunshine, así que no se pudo consultar la lista de dispositivos. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_certificate_unavailable: [
    'Falta el certificado de Sunshine',
    'La consola no tiene su certificado de Sunshine, así que no se pudo consultar la lista de dispositivos. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_certificate_mismatch: [
    'El certificado de la consola no coincide',
    'Por seguridad no se consultó la lista de dispositivos. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_state_unavailable: [
    'No se pudo leer el estado de Sunshine',
    'No se pudo consultar la lista de dispositivos de la consola. Reinicia la consola y vuelve a intentarlo.',
  ],
  pairing_timeout: [
    'La operación tardó demasiado',
    'No se pudo consultar la lista de dispositivos a tiempo. Vuelve a intentarlo.',
  ],
  timeout: [
    'El servicio no respondió a tiempo',
    'No se pudo consultar la lista de dispositivos. Vuelve a intentarlo cuando el servicio responda.',
  ],
  daemon_stopped: [
    'Se perdió la conexión con el servicio',
    'No se pudo consultar la lista de dispositivos. Vuelve a intentarlo cuando vuelva el servicio.',
  ],
  transport: [
    'Se perdió la conexión con el servicio',
    'No se pudo consultar la lista de dispositivos. Vuelve a intentarlo cuando vuelva el servicio.',
  ],
  malformed: [
    'Se perdió la conexión con el servicio',
    'No se pudo consultar la lista de dispositivos. Vuelve a intentarlo cuando vuelva el servicio.',
  ],
  host_unavailable: [
    'Se perdió la conexión con el servicio',
    'No se pudo consultar la lista de dispositivos. Vuelve a intentarlo cuando vuelva el servicio.',
  ],
  internal_error: [
    'El servicio no pudo consultar los dispositivos',
    'El servicio falló al consultar la lista de dispositivos. Revisa el detalle y vuelve a intentarlo.',
  ],
};

/** @param {unknown} error @param {number | null} [consoleIndex] */
export function devicesErrorMessage(error, consoleIndex = null) {
  const shaped = error && typeof error === 'object' ? /** @type {Record<string, unknown>} */ (error) : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'error';
  const message = typeof shaped.message === 'string' ? shaped.message : '';
  const unreadableRecord =
    code === 'unreadable_device_list' ||
    (code === 'sunshine_bad_response' && /device record|can't read|unpair/i.test(message));
  if (unreadableRecord) {
    const n = Number.isInteger(consoleIndex) ? String(consoleIndex) : '<n>';
    const title = 'No se pudo leer la lista de dispositivos';
    return {
      title,
      body: `La consola tiene un dispositivo registrado que la aplicación no puede leer, así que no se sabe si está vacía y no se ofrecen el emparejamiento ni el PIN. Para borrar todos los dispositivos de la consola ${n} usa este comando en una terminal: ocd console unpair ${n} --all`,
      code,
    };
  }
  const mapped = DEVICES_ERRORS[code];
  if (mapped) return { title: mapped[0], body: mapped[1], code };
  return {
    title: 'No se pudo cargar la lista de dispositivos',
    body: 'El servicio no pudo consultar los dispositivos de la consola. Vuelve a intentarlo.',
    code,
  };
}

const UNPAIR_ERRORS = {
  device_not_found: [
    'El dispositivo ya no estaba en la lista',
    'La lista de dispositivos cambió. Se actualizó para mostrar los que siguen en la consola.',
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
    'La consola está ocupada',
    'Hay una operación en marcha en esta consola. Espera a que termine y vuelve a intentar desemparejar.',
  ],
  sunshine_unavailable: [
    'Sunshine no responde',
    'No se pudo desemparejar porque la consola no contestó. Comprueba que esté encendida y vuelve a intentarlo.',
  ],
  sunshine_auth_failed: [
    'Sunshine rechazó la conexión del servicio',
    'No se pudo desemparejar porque el servicio no pudo autenticarse con Sunshine. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_unexpected_response: [
    'Sunshine dio una respuesta inesperada',
    'No se pudo desemparejar: la consola contestó algo que el servicio no entiende. Vuelve a intentarlo.',
  ],
  sunshine_bad_response: [
    'Sunshine dio una respuesta no válida',
    'No se pudo desemparejar: la consola contestó algo que el servicio no entiende. Vuelve a intentarlo.',
  ],
  sunshine_credentials_unavailable: [
    'Faltan las credenciales de Sunshine',
    'La consola no tiene listas sus credenciales de Sunshine, así que no se pudo desemparejar. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_certificate_unavailable: [
    'Falta el certificado de Sunshine',
    'La consola no tiene su certificado de Sunshine, así que no se pudo desemparejar. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_certificate_mismatch: [
    'El certificado de la consola no coincide',
    'Por seguridad no se envió la petición para desemparejar. Reinicia la consola y vuelve a intentarlo.',
  ],
  sunshine_state_unavailable: [
    'No se pudo leer el estado de Sunshine',
    'No se pudo comprobar la lista de dispositivos para desemparejar. Reinicia la consola y vuelve a intentarlo.',
  ],
  pairing_timeout: [
    'La operación tardó demasiado',
    'No se sabe si el dispositivo se desemparejó. Comprueba la lista de dispositivos antes de volver a intentarlo.',
  ],
  timeout: [
    'El servicio no respondió a tiempo',
    'No se sabe si el dispositivo se desemparejó. Comprueba la lista de dispositivos antes de volver a intentarlo.',
  ],
  daemon_stopped: [
    'Se perdió la conexión con el servicio',
    'No se sabe si el dispositivo se desemparejó. Comprueba la lista de dispositivos cuando vuelva la conexión.',
  ],
  transport: [
    'Se perdió la conexión con el servicio',
    'No se sabe si el dispositivo se desemparejó. Comprueba la lista de dispositivos cuando vuelva la conexión.',
  ],
  malformed: [
    'Se perdió la conexión con el servicio',
    'No se sabe si el dispositivo se desemparejó. Comprueba la lista de dispositivos cuando vuelva la conexión.',
  ],
  host_unavailable: [
    'Se perdió la conexión con el servicio',
    'No se sabe si el dispositivo se desemparejó. Comprueba la lista de dispositivos cuando vuelva la conexión.',
  ],
  internal_error: [
    'El servicio no pudo desemparejar el dispositivo',
    'El servicio falló al desemparejar. Revisa el detalle y vuelve a intentarlo.',
  ],
};

/** @param {unknown} error */
export function unpairErrorMessage(error) {
  const shaped = error && typeof error === 'object' ? /** @type {Record<string, unknown>} */ (error) : {};
  const code = typeof shaped.code === 'string' && shaped.code ? shaped.code : 'error';
  const mapped = UNPAIR_ERRORS[code];
  if (mapped) return { title: mapped[0], body: mapped[1], code };
  return {
    title: 'No se pudo desemparejar el dispositivo',
    body: 'El servicio rechazó la operación. Vuelve a intentarlo.',
    code,
  };
}
