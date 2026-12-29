/**
 * Pure parsing, classification and Spanish copy for the doctor view.
 *
 * The page never runs checks itself: every check, status, found text and
 * fix/check command comes from `ocd doctor`. Unknown check ids, statuses or
 * malformed lines are kept verbatim and never turned into `ok`.
 */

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

/**
 * @param {string} stdout
 */
export function parseDoctorOutput(stdout) {
  const text = typeof stdout === 'string' ? stdout : '';
  const lines = text
    .split('\n')
    .map((line) => (line.endsWith('\r') ? line.slice(0, -1) : line))
    .filter((line) => line.length > 0);
  /** @type {any[]} */
  const entries = [];
  const counts = { fail: 0, warn: 0, skip: 0, ok: 0 };
  let parseableCount = 0;
  for (const raw of lines) {
    const fields = raw.split('\t');
    const status = fields[0];
    const known = DOCTOR_STATUSES.includes(status);
    if (!known) {
      if (fields.length >= 3) {
        const name = fields[1];
        entries.push({
          kind: 'unknown-status',
          raw,
          status,
          name,
          title: doctorCheckTitle(name),
          found: fields[2],
          fix: fields.length > 3 ? fields.slice(3).join('\t') : null,
        });
        parseableCount += 1;
      } else {
        entries.push({ kind: 'malformed', raw });
      }
      continue;
    }
    const expected = status === 'ok' ? 3 : 4;
    if (fields.length !== expected) {
      entries.push({ kind: 'malformed', raw });
      continue;
    }
    const name = fields[1];
    entries.push({
      kind: 'check',
      status,
      raw,
      name,
      title: doctorCheckTitle(name),
      found: fields[2],
      fix: status === 'ok' ? null : fields[3],
    });
    counts[status] += 1;
    parseableCount += 1;
  }
  const checks = entries.filter((entry) => entry.kind === 'check');
  const unknown = entries.filter((entry) => entry.kind !== 'check');
  return { entries, checks, unknown, parseableCount, counts };
}

/**
 * @typedef {{ tone: 'ok' | 'warn' | 'err', title: string, body: string, ordered: any[], counts: { fail: number, warn: number, skip: number, ok: number }, unknown: any[], unknownCount: number }} DoctorResultModel
 * @typedef {{ title: string, body: string, code: string, detail: string }} DoctorErrorCopy
 * @typedef {{ kind: 'result', exitCode: number, signal: number | null, parsed: any, summary: DoctorResultModel, stdoutTruncated: boolean, stderrTruncated: boolean, stderr: string, stdout: string }} DoctorViewResult
 * @typedef {{ kind: 'failure', exitCode: number | null, signal: number | null, title: string, body: string, code: string | null, detail: string, stderr: string, stderrTruncated: boolean, stdout: string, stdoutTruncated: boolean }} DoctorViewFailure
 * @typedef {DoctorViewResult | DoctorViewFailure} DoctorInterpreted
 */

/**
 * @param {ReturnType<typeof parseDoctorOutput>} parsed
 * @returns {DoctorResultModel}
 */
export function doctorSummary(parsed) {
  const { counts } = parsed;
  const unknownCount = parsed.unknown.length;
  const ordered = [
    ...parsed.checks.filter((entry) => entry.status === 'fail'),
    ...parsed.checks.filter((entry) => entry.status === 'warn'),
    ...parsed.checks.filter((entry) => entry.status === 'skip'),
    ...parsed.checks.filter((entry) => entry.status === 'ok'),
  ];
  /** @type {'ok' | 'warn' | 'err'} */
  let tone = 'ok';
  let title = '';
  let body = '';
  if (counts.fail > 0) {
    tone = 'err';
    title = `${counts.fail} ${counts.fail === 1 ? 'problema' : 'problemas'}`;
    const parts = [];
    if (counts.warn > 0) parts.push(`${counts.warn} ${counts.warn === 1 ? 'aviso' : 'avisos'}`);
    if (counts.skip > 0) parts.push(`${counts.skip} sin hacer`);
    if (counts.ok > 0) parts.push(`${counts.ok} ${counts.ok === 1 ? 'correcta' : 'correctas'}`);
    body = `${parts.length ? `${parts.join(', ')}. ` : ''}Esto impide usar las consolas. Arréglalo con el comando de abajo y vuelve a revisar.`;
  } else if (counts.warn > 0) {
    tone = 'warn';
    title = `Sin problemas: ${counts.warn} ${counts.warn === 1 ? 'aviso' : 'avisos'}`;
    body = 'Puedes usar las consolas. Conviene arreglar los avisos cuando tengas un momento; no impiden jugar.';
  } else if (counts.skip > 0) {
    tone = 'warn';
    title = `Sin problemas: ${counts.skip} ${counts.skip === 1 ? 'comprobación sin hacer' : 'comprobaciones sin hacer'}`;
    body = 'Algunas comprobaciones no se pudieron hacer; no hay problemas conocidos en las demás.';
  } else if (unknownCount > 0) {
    tone = 'warn';
    title = `Sin problemas conocidos: ${unknownCount} ${unknownCount === 1 ? 'línea sin reconocer' : 'líneas sin reconocer'}`;
    body = 'Hay líneas que esta versión de la app no reconoce; se muestran tal cual abajo y no se cuentan como correctas.';
  } else if (counts.ok > 0) {
    tone = 'ok';
    title = `Todo listo: ${counts.ok} ${counts.ok === 1 ? 'comprobación correcta' : 'comprobaciones correctas'}`;
    body = 'No hay nada que impida usar las consolas. Puedes encenderlas y emparejar dispositivos cuando quieras.';
  } else {
    tone = 'warn';
    title = 'La revisión no devolvió comprobaciones';
    body = 'No hay comprobaciones que mostrar.';
  }
  return { tone, title, body, ordered, counts: { ...counts }, unknown: parsed.unknown, unknownCount };
}

/** @param {Date} date */
export function formatDoctorTime(date) {
  const pad = (value) => String(value).padStart(2, '0');
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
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
    'El archivo ~/.local/bin/ocd debe ser un archivo ejecutable normal, propiedad de tu usuario o de root y que no puedan escribir otros usuarios. Corrígelo y vuelve a revisar.',
  ],
  doctor_unsupported: [
    'El ocd instalado no tiene el comando doctor',
    'Es una versión anterior de ocd. Actualiza el binario de ~/.local/bin/ocd y vuelve a revisar.',
  ],
  doctor_timeout: [
    'La revisión tardó demasiado y se detuvo',
    'El doctor no terminó a tiempo. La app detuvo el proceso para no dejar la revisión colgada. Vuelve a intentarlo o revisa el PC.',
  ],
  doctor_busy: [
    'Ya hay una revisión en marcha',
    'Espera a que termine la revisión actual y vuelve a intentarlo.',
  ],
  doctor_failed: [
    'No se pudo ejecutar el doctor',
    'La app no pudo iniciar o esperar al binario de ocd. Revisa la instalación y vuelve a intentarlo.',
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
  const parsed = parseDoctorOutput(stdout);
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
      (lowerStderr.includes('usage: ocd') && !lowerStderr.includes('doctor')));
  if (looksOld) {
    const mapped = doctorErrorMessage({ code: 'doctor_unsupported', message: stderr.trim() });
    return failure(mapped.title, mapped.body, mapped.code, mapped.detail);
  }
  if ((exitCode === 0 || exitCode === 1) && parsed.parseableCount > 0) {
    return {
      kind: 'result',
      exitCode,
      signal,
      parsed,
      summary: doctorSummary(parsed),
      stdoutTruncated,
      stderrTruncated,
      stderr: clipDoctorText(stderr).text,
      stdout: clipDoctorText(stdout).text,
    };
  }
  if (exitCode !== 0 && exitCode !== 1) {
    return failure(
      `El doctor terminó con código ${exitCode}`,
      'La revisión no terminó como se esperaba; no se muestra como resultado.',
      null,
      '',
    );
  }
  return failure(
    'El doctor no devolvió comprobaciones legibles',
    'La salida no tiene líneas de comprobación del doctor (separadas por tabuladores).',
    null,
    '',
  );
}
