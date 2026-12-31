/**
 * Pure text/state helpers for the profiles and saves view.
 * Nothing here invents data: every value shown comes from the admin API.
 */

/**
 * A map keyed by an id from outside (profile or game id) that never resolves a
 * missing key to Object.prototype. A spread copy loses the null prototype, so
 * state maps are only copied through copyIdMap.
 * @template T
 * @returns {Record<string, T>}
 */
export function idMap() {
  return /** @type {Record<string, T>} */ (Object.create(null));
}

/**
 * @template T
 * @param {Record<string, T>} source
 * @returns {Record<string, T>}
 */
export function copyIdMap(source) {
  return /** @type {Record<string, T>} */ (Object.assign(idMap(), source));
}

/** @param {unknown} value */
export function formatBytes(value) {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) return null;
  if (value < 1024) return `${Math.round(value)} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let size = value;
  let index = -1;
  do {
    size /= 1024;
    index += 1;
  } while (size >= 1024 && index < units.length - 1);
  const digits = size >= 100 ? 0 : size >= 10 ? 1 : 2;
  const number = Number(size.toFixed(digits)).toString().replace('.', ',');
  return `${number} ${units[index]}`;
}

/** @param {string} value */
export function slugifyProfileId(value) {
  const base = String(value || '')
    .normalize('NFD')
    .replace(/[\u0300-\u036f]/g, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '');
  return base.slice(0, 32).replace(/-+$/g, '');
}

/** @param {string} value */
function sentence(value) {
  if (!value) return value;
  return value.charAt(0).toUpperCase() + value.slice(1);
}

/**
 * @param {any} profile
 * @param {{ status?: string } | null} importEntry
 */
export function profileStateLine(profile, importEntry) {
  if (importEntry?.status === 'busy') return 'Importando partidas…';
  const state = profile?.state;
  if (state === 'in_use') {
    if (profile.message === 'importing saves') return 'Importando partidas';
    if (typeof profile.console_name === 'string' && profile.console_name) {
      return `En uso en ${profile.console_name}`;
    }
    if (typeof profile.message === 'string' && profile.message) return sentence(profile.message);
    return 'En uso';
  }
  if (state === 'conflict') {
    const names = Array.isArray(profile.console_names)
      ? profile.console_names.filter((name) => typeof name === 'string' && name)
      : [];
    if (names.length > 0) return `En uso en ${names.join(', ')}`;
    if (typeof profile.message === 'string' && profile.message) return sentence(profile.message);
    return 'En uso en varias consolas';
  }
  if (state === 'unknown') {
    if (typeof profile.console_name === 'string' && profile.console_name) {
      return `Estado desconocido en ${profile.console_name}`;
    }
    if (typeof profile.message === 'string' && profile.message && profile.message !== 'estado desconocido') {
      return `Estado desconocido (${profile.message})`;
    }
    return 'Estado desconocido';
  }
  if (state === 'free') return 'Libre';
  if (typeof profile.message === 'string' && profile.message) return sentence(profile.message);
  return typeof state === 'string' && state ? sentence(state) : 'Estado desconocido';
}

/** @param {any} game */
export function saveMeta(game) {
  let inProfile;
  if (game?.in_profile === true) {
    const size = formatBytes(game.size);
    inProfile = size ? `En el perfil: ${size}` : 'En el perfil: con datos';
  } else {
    inProfile = 'Sin partidas en el perfil';
  }
  let pc;
  if (game?.source === 'local' && typeof game?.pc_status === 'string') {
    if (game.pc_status === 'found') pc = 'En el PC: hay partidas';
    else if (game.pc_status === 'ambiguous') pc = 'En el PC: hay partidas en varios lugares';
    else pc = 'En el PC: no hay partidas';
  } else if (game?.source === 'local') {
    pc = 'En el PC: indica la carpeta al importar';
  } else if (game?.pc_has_data === true) {
    pc = 'En el PC: hay partidas';
  } else {
    pc = 'En el PC: no hay partidas';
  }
  return `${inProfile} · ${pc}`;
}

const SPANISH_MONTHS = [
  'enero',
  'febrero',
  'marzo',
  'abril',
  'mayo',
  'junio',
  'julio',
  'agosto',
  'septiembre',
  'octubre',
  'noviembre',
  'diciembre',
];

/**
 * Spanish day/month for a Unix timestamp in seconds; adds the year only when
 * it differs from `nowMs`'s year.
 * @param {unknown} seconds
 * @param {number} [nowMs]
 */
export function formatLastUsedDate(seconds, nowMs = Date.now()) {
  if (typeof seconds !== 'number' || !Number.isFinite(seconds) || seconds < 0) return null;
  const date = new Date(seconds * 1000);
  if (Number.isNaN(date.getTime())) return null;
  const nowYear = new Date(Number.isFinite(nowMs) ? nowMs : Date.now()).getFullYear();
  const year = date.getFullYear();
  const text = `${date.getDate()} de ${SPANISH_MONTHS[date.getMonth()]}`;
  return year === nowYear ? text : `${text} de ${year}`;
}

/**
 * Description of one PC prefix candidate by what helps a person choose:
 * last used date and size, never the raw path alone.
 * @param {any} candidate
 * @param {number} [nowMs]
 */
export function candidateDescription(candidate, nowMs = Date.now()) {
  const parts = [];
  const date = formatLastUsedDate(candidate?.last_used, nowMs);
  if (date) parts.push(`Datos modificados por última vez el ${date}`);
  const size = formatBytes(candidate?.size);
  if (size) parts.push(size);
  if (parts.length === 0) return 'Partidas del PC';
  return parts.join(' · ');
}

/**
 * Plain Spanish line saying where a local game's PC saves come from, or the
 * plain no-data message. Null for old daemons without the additive fields.
 * @param {any} game
 * @param {number} [nowMs]
 */
export function localPcSourceLine(game, nowMs = Date.now()) {
  if (game?.source !== 'local' || typeof game?.pc_status !== 'string') return null;
  if (game.pc_status === 'none') return 'No encontramos partidas de este juego en el PC';
  if (game.pc_status === 'found') {
    const candidates = Array.isArray(game.pc_candidates) ? game.pc_candidates : [];
    const date = candidates.length > 0 ? formatLastUsedDate(candidates[0]?.last_used, nowMs) : null;
    return date
      ? `Datos del PC modificados por última vez el ${date}`
      : 'Partidas del PC';
  }
  return null;
}

/** @param {string} source */
export function saveSourceLabel(source) {
  if (source === 'steam') return 'Steam';
  if (source === 'local') return 'Juego local';
  return typeof source === 'string' && source ? source : 'Juego';
}

/** @param {number} ms */
export function formatElapsed(ms) {
  const total = Math.max(0, Math.floor((Number.isFinite(ms) ? ms : 0) / 1000));
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  if (minutes > 0) return `${minutes} min ${seconds} s`;
  return `${seconds} s`;
}

/** @param {string | undefined} code */
export function isConnectionLoss(code) {
  return (
    code === 'daemon_stopped' ||
    code === 'transport' ||
    code === 'malformed' ||
    code === 'host_unavailable' ||
    code === 'timeout'
  );
}

/**
 * Why importing into a profile is unavailable right now, or null when it is free.
 * The daemon refuses an import into a held profile with 409 profile_in_use.
 * @param {any} profile
 */
export function importBlockNotice(profile) {
  if (!profile || typeof profile !== 'object') return null;
  if (profile.state === 'free') return null;
  if (profile.state === 'in_use') {
    if (profile.message === 'importing saves') {
      return {
        title: 'El perfil está reservado por una importación',
        body: 'No se pueden importar partidas mientras otra importación esté usando el perfil. Espera a que termine; se podrá importar cuando quede libre.',
      };
    }
    const consoleName =
      typeof profile.console_name === 'string' && profile.console_name
        ? profile.console_name
        : 'una consola';
    return {
      title: `${profile.name || 'El perfil'} está en uso en ${consoleName}`,
      body: `No se pueden importar partidas mientras el perfil esté en uso en ${consoleName}. Espera a que se cierre la sesión o libéralo en Consolas; se podrá importar cuando quede libre.`,
    };
  }
  if (profile.state === 'conflict') {
    return {
      title: 'El perfil está en uso en varias consolas',
      body: 'No se pueden importar partidas mientras el perfil esté en uso en varias consolas. Espera a que se libere; se podrá importar cuando quede libre.',
    };
  }
  if (profile.state === 'unknown') {
    return {
      title: 'No se sabe si el perfil está libre',
      body: 'No se pueden importar partidas mientras el estado del perfil sea desconocido. Espera a que se actualice en Consolas; se podrá importar cuando quede libre.',
    };
  }
  return {
    title: 'El perfil no está disponible para importar',
    body: 'No se pueden importar partidas mientras el perfil no esté libre.',
  };
}

/**
 * The replace confirmation is bound to the exact facts it showed.
 * @param {any} expected
 * @param {any} current
 */
export function replaceConfirmationValid(expected, current) {
  if (!expected || !current) return false;
  if (current.connection !== 'ready' || current.ready !== true) return false;
  if (current.connectionSession !== expected.connectionSession) return false;
  const profile = current.profile;
  if (!profile || typeof profile !== 'object') return false;
  if (profile.id !== expected.profileId) return false;
  if (current.profileEpoch !== expected.profileEpoch) return false;
  if ((profile.name || profile.id) !== expected.profileName) return false;
  if (profile.state !== expected.profileState) return false;
  const game = current.game;
  if (!game || typeof game !== 'object') return false;
  if (game.source !== expected.source || game.id !== expected.gameId) return false;
  if ((game.name || 'este juego') !== expected.gameName) return false;
  if ((game.in_profile === true) !== expected.inProfile) return false;
  if ((game.pc_has_data === true) !== expected.pcHasData) return false;
  const from =
    typeof current.from === 'string' && current.from.trim() ? current.from.trim() : null;
  if (from !== expected.from) return false;
  return true;
}

const IMPORT_ERRORS = Object.assign(idMap(), {
  saves_already_present: {
    title: 'Ya hay partidas de este juego en el perfil',
    body: 'El perfil ya tiene datos de este juego y esta importación no pidió reemplazarlos. Actualiza la lista y confirma el reemplazo si quieres sustituirlos; la copia anterior se conserva como respaldo y no se borra.',
  },
  game_running_on_pc: {
    title: 'El prefijo del juego está en uso en el PC',
    body: 'El servicio encontró un proceso usando el prefijo de este juego en el PC. Ciérralo o espera a que termine y vuelve a intentar la importación. No se copió nada al perfil.',
  },
  legacy_profile_layer: {
    title: 'El perfil tiene una capa de una versión anterior',
    body: 'El perfil no tiene el formato actual y el servicio no importa en él para no arriesgar sus datos. Crea un perfil nuevo y vuelve a intentarlo allí; no se tocó nada.',
  },
  insufficient_space: {
    title: 'No hay espacio suficiente en el PC',
    body: 'El servicio necesita espacio libre en el disco donde guarda sus datos para copiar las partidas; el destino es su carpeta de datos, no la carpeta del perfil. Libera espacio en ese disco y vuelve a intentar la importación.',
  },
  profile_in_use: {
    title: 'El perfil está en uso',
    body: 'El perfil está en uso por una consola o por otra importación. Espera a que se libere (cierra la sesión o espera a que termine la importación) y vuelve a intentarlo. No se copió nada.',
  },
  profile_may_be_in_use: {
    title: 'No se sabe si el perfil está en uso',
    body: 'No se sabe con certeza si el perfil está en uso: una consola podría estar usándolo y su estado aún no es seguro (por ejemplo, mientras se está deteniendo o en pausa). Espera a que la consola se actualice o revísala en Consolas y vuelve a intentarlo. No se copió nada.',
  },
  saves_not_found: {
    title: 'No hay partidas para importar en el PC',
    body: (context) =>
      context.from
        ? 'La carpeta indicada en el PC no existe o no se puede leer. Revisa la ruta y vuelve a intentarlo.'
        : 'El PC no tiene la carpeta de prefijo de este juego para copiar. Comprueba que el juego se haya abierto en el PC y que la biblioteca de Steam sea la correcta; vuelve a intentarlo.',
  },
  profile_not_found: {
    title: 'El perfil ya no existe',
    body: 'La lista de perfiles cambió mientras se importaba. Actualiza la lista y elige otro perfil.',
  },
  game_not_found: {
    title: 'El juego ya no está configurado',
    body: 'El juego local ya no aparece en la configuración del PC. Actualiza la lista y vuelve a intentarlo.',
  },
  invalid_saves_path: {
    title: 'La ruta de las partidas no es válida',
    body: (context) =>
      context.from
        ? 'El servicio rechazó una ruta de la importación, en el PC o en el perfil. Revisa el detalle del servicio: si indicaste una carpeta del PC, debe ser una ruta absoluta sin «..», una carpeta real (no un enlace simbólico) y contener una carpeta pfx real; y ni el origen ni las rutas del perfil deben ser enlaces simbólicos ni dejar de ser carpetas reales. Corrige lo que indique el detalle y vuelve a intentarlo.'
        : 'El servicio rechazó una ruta de la importación, en el PC o en el perfil. Revisa el detalle del servicio: ni el origen ni las rutas del perfil deben ser enlaces simbólicos y deben ser carpetas reales (el marcador del perfil, un archivo regular). Corrige lo que indique el detalle y vuelve a intentarlo.',
  },
  saves_source_ambiguous: {
    title: 'Hay partidas de este juego en más de un lugar del PC',
    body: 'El servicio encontró más de un prefijo con partidas y no elige por ti. Elige una de las opciones de la lista (o usa «Usar otra carpeta») y vuelve a intentarlo. No se copió nada.',
  },
  bad_request: {
    title: 'La petición de importación no es válida',
    body: 'El servicio rechazó los datos de la importación. Revisa la carpeta indicada (solo se usa en juegos locales) y vuelve a intentarlo.',
  },
  invalid_game_id: {
    title: 'El identificador del juego no es válido',
    body: 'El servicio no acepta el identificador de este juego para su origen. Actualiza la lista y vuelve a intentarlo.',
  },
  invalid_game_source: {
    title: 'El origen del juego no es válido',
    body: 'El servicio no reconoce el origen de este juego. Actualiza la lista y vuelve a intentarlo.',
  },
  daemon_not_ready: {
    title: 'El servicio se está preparando',
    body: 'El servicio todavía no está listo para importar. Espera a que termine de prepararse y vuelve a intentarlo.',
  },
  io_error: {
    title: 'El servicio falló al copiar las partidas',
    body: 'El servicio falló al leer o escribir durante la importación. Revisa el detalle y vuelve a intentarlo; si el perfil ya tenía partidas de este juego, comprueba la lista antes de repetir.',
  },
});

/**
 * @param {any} error
 * @param {{ from?: string | null }} [options]
 */
export function importErrorMessage(error, options = {}) {
  const code = typeof error?.code === 'string' && error.code ? error.code : 'error';
  const mapped = IMPORT_ERRORS[code];
  const message =
    typeof error?.message === 'string' && error.message ? error.message : null;
  const context = { from: typeof options?.from === 'string' && options.from ? options.from : null };
  if (mapped) {
    const body = typeof mapped.body === 'function' ? mapped.body(context) : mapped.body;
    return { title: mapped.title, body, detail: message, code, generic: false };
  }
  return {
    title: 'No se pudieron importar las partidas',
    body: message
      ? 'El servicio no pudo completar la importación.'
      : 'El servicio no explicó el motivo.',
    detail: message,
    code,
    generic: true,
  };
}

const SAVES_LIST_ERRORS = Object.assign(idMap(), {
  legacy_profile_layer: {
    title: 'El perfil tiene una capa de una versión anterior',
    body: 'El servicio no puede leer sus partidas porque el perfil guarda datos de una versión anterior. Crea un perfil nuevo para importar las partidas del PC; no se tocó nada.',
  },
  profile_not_found: {
    title: 'El perfil ya no existe',
    body: 'La lista de perfiles cambió. Elige otro perfil o actualiza la lista.',
  },
  invalid_saves_path: {
    title: 'La ruta de las partidas del perfil no es válida',
    body: 'El servicio no pudo leer las partidas del perfil porque una ruta de sus datos no cumple el formato esperado (por ejemplo, un enlace simbólico o un archivo donde debería haber una carpeta o el marcador del perfil). Revisa el detalle del servicio; si el problema está en los datos de este perfil, usa otro perfil.',
  },
  daemon_not_ready: {
    title: 'El servicio se está preparando',
    body: 'El servicio todavía no está listo para listar las partidas. Espera a que termine de prepararse y vuelve a intentarlo.',
  },
});

/** @param {any} error */
export function savesListErrorMessage(error) {
  const code = typeof error?.code === 'string' && error.code ? error.code : 'error';
  const mapped = SAVES_LIST_ERRORS[code];
  const message =
    typeof error?.message === 'string' && error.message ? error.message : null;
  if (mapped) return { title: mapped.title, body: mapped.body, detail: message, code };
  return {
    title: 'No se pudieron cargar las partidas',
    body: message
      ? 'El servicio no pudo cargar la lista de partidas.'
      : 'El servicio no explicó el motivo.',
    detail: message,
    code,
  };
}

/** @param {any} error */
export function createProfileError(error) {
  const code = typeof error?.code === 'string' && error.code ? error.code : 'error';
  const message = typeof error?.message === 'string' ? error.message : '';
  const detail = message || null;
  const lower = message.toLowerCase();
  const idRule =
    'Usa de 1 a 32 caracteres: letras minúsculas, números, guiones o guiones bajos, empezando por letra o número.';
  if (code === 'invalid_operation') {
    return {
      field: 'id',
      title: 'El identificador no es válido',
      body: idRule,
      detail: lower.includes('game id') ? null : detail,
      code,
    };
  }
  if (code === 'invalid_config') {
    if (lower.includes('already exists and is not empty') || lower.includes('pass it explicitly as home')) {
      return {
        field: 'home',
        title: 'La carpeta nueva del perfil ya existe y tiene datos',
        body: 'El servicio no usa una carpeta con contenido para un perfil nuevo. Si esa carpeta es tuya, elige «Usar una carpeta que ya existe» e indica su ruta; si no, usa otro identificador.',
        detail,
        code,
      };
    }
    if (lower.includes('default profile') && (lower.includes('symlink') || lower.includes('not owned') || lower.includes('cannot create') || lower.includes('cannot use'))) {
      return {
        field: 'home',
        title: 'No se pudo preparar la carpeta nueva del perfil',
        body: 'El servicio no pudo crear ni reutilizar la carpeta nueva del perfil en su ubicación habitual. Revisa el detalle; si esa ruta está ocupada por un enlace o por datos de otra persona, elige «Usar una carpeta que ya existe» e indica una carpeta propia.',
        detail,
        code,
      };
    }
    if (lower.includes('already exists') || lower.includes('duplicate profile id')) {
      return {
        field: 'id',
        title: 'Ya hay un perfil con ese identificador',
        body: 'Elige otro identificador para este perfil.',
        detail,
        code,
      };
    }
    if (lower.includes('invalid profile id')) {
      return {
        field: 'id',
        title: 'El identificador no es válido',
        body: idRule,
        detail,
        code,
      };
    }
    if (lower.includes('home') || lower.includes('carpeta')) {
      if (lower.includes('does not exist')) {
        return {
          field: 'home',
          title: 'La carpeta no existe en el PC',
          body: 'Crea la carpeta o elige una carpeta que ya exista en el PC; también puedes usar «Carpeta nueva (recomendado)».',
          detail,
          code,
        };
      }
      if (lower.includes('not a directory')) {
        return {
          field: 'home',
          title: 'Esa ruta no es una carpeta',
          body: 'Elige una carpeta del PC.',
          detail,
          code,
        };
      }
      if (lower.includes('absolute')) {
        return {
          field: 'home',
          title: 'La carpeta debe ser una ruta absoluta',
          body: 'Empieza por /, por ejemplo /home/tu-usuario/Perfiles/amigos.',
          detail,
          code,
        };
      }
      if (
        lower.includes('already used') ||
        lower.includes('nested') ||
        lower.includes('same home') ||
        lower.includes('overlap') ||
        lower.includes('must not') ||
        lower.includes('contain')
      ) {
        return {
          field: 'home',
          title: 'Esa carpeta no se puede usar para el perfil',
          body: 'No puede ser tu carpeta personal ni contenerla, ni la biblioteca de Steam, ni la carpeta del servicio, ni estar anidada o repetida con otro perfil. Elige otra carpeta.',
          detail,
          code,
        };
      }
      return {
        field: 'home',
        title: 'La carpeta del perfil no es válida',
        body: 'Revisa la carpeta del perfil y vuelve a intentarlo.',
        detail,
        code,
      };
    }
    if (lower.includes('name') || lower.includes('nombre')) {
      return {
        field: 'name',
        title: 'El nombre del perfil no es válido',
        body: 'Escribe un nombre para el perfil; no puede estar vacío ni contener caracteres de control.',
        detail,
        code,
      };
    }
    if (lower.includes('profile id')) {
      return {
        field: 'id',
        title: 'El identificador no es válido',
        body: idRule,
        detail,
        code,
      };
    }
    return {
      field: 'form',
      title: 'No se pudo crear el perfil',
      body: 'El servicio rechazó los datos del perfil. Revisa el detalle y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (code === 'config_in_use') {
    return {
      field: 'form',
      title: 'El servicio está ocupado o la configuración está en uso',
      body: 'El servicio rechazó el cambio de configuración porque hay otra operación en marcha o la configuración está en uso. Espera a que termine y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (isConnectionLoss(code)) {
    return {
      field: 'form',
      title: 'No se sabe si el perfil se creó',
      body: 'Se perdió la conexión con el servicio antes de recibir la respuesta. El resultado es desconocido: el perfil puede haberse creado o no. La lista de perfiles se actualizará cuando vuelva la conexión; compruébala antes de intentarlo de nuevo.',
      detail: null,
      code,
    };
  }
  return {
    field: 'form',
    title: 'No se pudo crear el perfil',
    body: message
      ? 'El servicio no pudo crear el perfil.'
      : 'El servicio no explicó el motivo.',
    detail,
    code,
  };
}

/** @param {any} imported */
export function importResultContent(imported) {
  const data = imported && typeof imported === 'object' ? imported : {};
  const parts = [];
  if (Number.isInteger(data.files)) parts.push(`${data.files} archivos`);
  if (Number.isInteger(data.symlinks)) parts.push(`${data.symlinks} enlaces`);
  const size = formatBytes(data.bytes);
  if (size) parts.push(`${size} copiados del PC`);
  const summary = parts.length > 0 ? `${parts.join(', ')}.` : 'La copia terminó correctamente.';
  const replaced = data.replaced === true;
  const backup = typeof data.backup === 'string' && data.backup ? data.backup : null;
  const backupText = backup
    ? `La copia anterior no se borró: quedó guardada como copia de seguridad en ${backup}.`
    : replaced
      ? 'La copia anterior no se borró: quedó guardada como copia de seguridad.'
      : null;
  const skipped = Array.isArray(data.skipped)
    ? data.skipped
        .filter((entry) => entry && typeof entry === 'object' && typeof entry.path === 'string')
        .map((entry) => ({
          path: entry.path,
          kind: typeof entry.kind === 'string' && entry.kind ? entry.kind : 'especial',
        }))
    : [];
  return { summary, backupText, skipped };
}

/** @param {any} profile @param {any} game @param {string | null} from @param {string | null} [fromMode] */
export function importTargetText(profile, game, from, fromMode = null) {
  const profileName = profile?.name || profile?.id || 'el perfil';
  const gameName = game?.name || 'el juego';
  if (game?.source === 'local') {
    const origin =
      typeof from === 'string' && from && fromMode !== 'candidate'
        ? `la carpeta «${from}» del PC`
        : 'las partidas del PC';
    return `Se copiarán las partidas de ${gameName} desde ${origin} al perfil de ${profileName}. La carpeta del PC no se modifica.`;
  }
  return `Se copiarán las partidas de ${gameName} desde el prefijo de Steam del PC al perfil de ${profileName}. El PC no se modifica.`;
}
