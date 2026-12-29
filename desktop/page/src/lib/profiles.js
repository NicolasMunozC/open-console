/**
 * Pure text/state helpers for the profiles and saves view.
 * Nothing here invents data: every value shown comes from the admin API.
 */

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
  if (game?.source === 'local') {
    pc = 'En el PC: indica la carpeta al importar';
  } else if (game?.pc_has_data === true) {
    pc = 'En el PC: hay partidas';
  } else {
    pc = 'En el PC: no hay partidas';
  }
  return `${inProfile} · ${pc}`;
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

const IMPORT_ERRORS = {
  saves_already_present: {
    title: 'Ya hay partidas de este juego en el perfil',
    body: 'El perfil recibió partidas de este juego después de cargar la lista. Actualiza la lista y confirma el reemplazo si quieres sustituirlas; la copia anterior se conserva como respaldo y no se borra.',
  },
  game_running_on_pc: {
    title: 'El juego está abierto en el PC',
    body: 'Cierra el juego en el PC y vuelve a intentar la importación. No se copió nada.',
  },
  legacy_profile_layer: {
    title: 'El perfil tiene una capa de una versión anterior',
    body: 'No se puede importar en este perfil sin arriesgar sus datos. Crea un perfil nuevo y vuelve a intentarlo allí; no se tocó nada.',
  },
  insufficient_space: {
    title: 'No hay espacio suficiente en el PC',
    body: 'Libera espacio en el disco donde está el perfil y vuelve a intentar la importación. No se copió nada.',
  },
  profile_in_use: {
    title: 'El perfil está en uso',
    body: 'El perfil está abierto en una consola o lo está usando otra importación. Ciérralo o espera a que termine y vuelve a intentarlo.',
  },
  profile_may_be_in_use: {
    title: 'El perfil está en uso',
    body: 'El perfil puede estar abierto en una consola o lo está usando otra importación. Ciérralo o espera a que termine y vuelve a intentarlo.',
  },
  saves_not_found: {
    title: 'No hay partidas para importar en el PC',
    body: 'El PC no tiene un prefijo de este juego para copiar. Comprueba que el juego se haya abierto en el PC y vuelve a intentarlo.',
  },
  profile_not_found: {
    title: 'El perfil ya no existe',
    body: 'La lista de perfiles cambió mientras se importaba. Actualiza y elige otro perfil.',
  },
  game_not_found: {
    title: 'El juego ya no está configurado',
    body: 'El juego local ya no aparece en la configuración del PC. Actualiza la lista y vuelve a intentarlo.',
  },
  invalid_saves_path: {
    title: 'La carpeta de partidas no es válida',
    body: 'El servicio encontró un enlace o un archivo en lugar de una carpeta de partidas. Revisa el perfil en el PC o crea uno nuevo.',
  },
};

/** @param {any} error */
export function importErrorMessage(error) {
  const code = typeof error?.code === 'string' && error.code ? error.code : 'error';
  const mapped = IMPORT_ERRORS[code];
  if (mapped) return { title: mapped.title, body: mapped.body, code, generic: false };
  const message =
    typeof error?.message === 'string' && error.message
      ? error.message
      : 'El servicio no explicó el motivo.';
  return { title: 'No se pudieron importar las partidas', body: message, code, generic: true };
}

const SAVES_LIST_ERRORS = {
  legacy_profile_layer: {
    title: 'El perfil tiene una capa de una versión anterior',
    body: 'El servicio no puede leer sus partidas porque el perfil guarda datos de una versión anterior. Crea un perfil nuevo para importar las partidas del PC; no se tocó nada.',
  },
  profile_not_found: {
    title: 'El perfil ya no existe',
    body: 'La lista de perfiles cambió. Elige otro perfil o actualiza la lista.',
  },
  invalid_saves_path: {
    title: 'La carpeta de partidas del perfil no es válida',
    body: 'El servicio encontró un enlace o un archivo donde esperaba una carpeta. Revisa el perfil en el PC o crea uno nuevo.',
  },
};

/** @param {any} error */
export function savesListErrorMessage(error) {
  const code = typeof error?.code === 'string' && error.code ? error.code : 'error';
  const mapped = SAVES_LIST_ERRORS[code];
  if (mapped) return { title: mapped.title, body: mapped.body, code };
  const message =
    typeof error?.message === 'string' && error.message
      ? error.message
      : 'El servicio no explicó el motivo.';
  return { title: 'No se pudieron cargar las partidas', body: message, code };
}

/** @param {any} error */
export function createProfileError(error) {
  const code = typeof error?.code === 'string' && error.code ? error.code : 'error';
  const message = typeof error?.message === 'string' ? error.message : '';
  const lower = message.toLowerCase();
  if (code === 'invalid_config') {
    if (lower.includes('already exists')) {
      return {
        field: 'id',
        title: 'Ya hay un perfil con ese identificador',
        body: 'Elige otro identificador para este perfil.',
        code,
      };
    }
    if (lower.includes('invalid profile id')) {
      return {
        field: 'id',
        title: 'El identificador no es válido',
        body: 'Usa de 1 a 32 caracteres: letras minúsculas, números, guiones o guiones bajos, empezando por letra o número.',
        code,
      };
    }
    if (lower.includes('home') || lower.includes('carpeta')) {
      if (lower.includes('does not exist')) {
        return {
          field: 'home',
          title: 'La carpeta no existe en el PC',
          body: 'Crea la carpeta o elige una carpeta que ya exista; el servicio no crea carpetas nuevas.',
          code,
        };
      }
      if (lower.includes('not a directory')) {
        return {
          field: 'home',
          title: 'Esa ruta no es una carpeta',
          body: 'Elige una carpeta del PC.',
          code,
        };
      }
      if (lower.includes('absolute')) {
        return {
          field: 'home',
          title: 'La carpeta debe ser una ruta absoluta',
          body: 'Empieza por /, por ejemplo /home/tu-usuario/Perfiles/amigos.',
          code,
        };
      }
      if (
        lower.includes('already used') ||
        lower.includes('nested') ||
        lower.includes('overlap') ||
        lower.includes('must not') ||
        lower.includes('contain')
      ) {
        return {
          field: 'home',
          title: 'Esa carpeta no se puede usar para el perfil',
          body: 'No puede ser tu carpeta personal, la biblioteca de Steam, la carpeta del servicio ni estar anidada con otro perfil. Elige otra carpeta.',
          code,
        };
      }
      return {
        field: 'home',
        title: 'La carpeta del perfil no es válida',
        body: message || 'Elige otra carpeta del PC.',
        code,
      };
    }
    if (lower.includes('name') || lower.includes('nombre')) {
      return {
        field: 'name',
        title: 'El nombre del perfil no es válido',
        body: 'Escribe un nombre para el perfil.',
        code,
      };
    }
    if (lower.includes('profile id')) {
      return {
        field: 'id',
        title: 'El identificador no es válido',
        body: 'Usa de 1 a 32 caracteres: letras minúsculas, números, guiones o guiones bajos, empezando por letra o número.',
        code,
      };
    }
    return {
      field: 'form',
      title: 'No se pudo crear el perfil',
      body: message || 'Revisa los datos e inténtalo de nuevo.',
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
  return {
    field: 'form',
    title: 'No se pudo crear el perfil',
    body: message || 'El servicio no explicó el motivo.',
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

/** @param {any} profile @param {any} game @param {string | null} from */
export function importTargetText(profile, game, from) {
  const profileName = profile?.name || profile?.id || 'el perfil';
  const gameName = game?.name || 'el juego';
  if (game?.source === 'local') {
    const origin =
      typeof from === 'string' && from
        ? `la carpeta «${from}» del PC`
        : 'una carpeta del PC';
    return `Se copiarán las partidas de ${gameName} desde ${origin} al perfil de ${profileName}. La carpeta del PC no se modifica.`;
  }
  return `Se copiarán las partidas de ${gameName} desde el prefijo de Steam del PC al perfil de ${profileName}. El PC no se modifica.`;
}
