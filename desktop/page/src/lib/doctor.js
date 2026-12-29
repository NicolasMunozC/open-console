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
 * @returns {DoctorResultModel}
 */
export function doctorSummary(parsed, exitCode) {
  const { counts } = parsed;
  const ordered = [
    ...parsed.checks.filter((entry) => entry.status === 'fail'),
    ...parsed.checks.filter((entry) => entry.status === 'warn'),
    ...parsed.checks.filter((entry) => entry.status === 'skip'),
    ...parsed.checks.filter((entry) => entry.status === 'ok'),
  ];
  const countWord = (value, one, many) => `${value} ${value === 1 ? one : many}`;
  /** @type {'ok' | 'warn' | 'err'} */
  let tone = 'ok';
  let title = '';
  let body = '';
  const mismatch = (exitCode === 1 && counts.fail === 0) || (exitCode === 0 && counts.fail > 0);
  if (mismatch) {
    tone = 'err';
    title = 'El resultado no coincide con el código de salida';
    if (exitCode === 1) {
      body = `ocd terminó con código 1 (la revisión encontró fallos) pero ninguna comprobación es un fallo (${countWord(counts.ok, 'correcta', 'correctas')}${counts.warn > 0 ? `, ${countWord(counts.warn, 'aviso', 'avisos')}` : ''}${counts.skip > 0 ? `, ${counts.skip} sin hacer` : ''}). No des por buena la revisión; vuelve a revisarla o revisa el PC.`;
    } else {
      body = `ocd terminó con código 0 (sin fallos) pero hay ${countWord(counts.fail, 'fallo', 'fallos')} en las comprobaciones. No des por buena la revisión; arréglalo con el comando de abajo y vuelve a revisar.`;
    }
  } else if (counts.fail > 0) {
    tone = 'err';
    title = countWord(counts.fail, 'problema', 'problemas');
    const parts = [];
    if (counts.warn > 0) parts.push(countWord(counts.warn, 'aviso', 'avisos'));
    if (counts.skip > 0) parts.push(`${counts.skip} sin hacer`);
    if (counts.ok > 0) parts.push(countWord(counts.ok, 'correcta', 'correctas'));
    body = `${parts.length ? `${parts.join(', ')}. ` : ''}Revisa los fallos y arréglalos con el comando de abajo; vuelve a revisar cuando termines.`;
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
  return { tone, title, body, ordered, counts: { ...counts }, unknown: parsed.unknown, unknownCount: 0 };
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
