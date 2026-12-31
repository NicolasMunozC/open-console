/**
 * Pure text/state helpers for the manual non-Steam games view.
 * Nothing here invents data: every value shown comes from the admin API.
 */

import { idMap, copyIdMap, isConnectionLoss } from './profiles.js';

export { idMap, copyIdMap, isConnectionLoss };

/** @param {any} game */
export function gameName(game) {
  if (game && typeof game.name === 'string' && game.name.trim()) return game.name;
  if (game && typeof game.id === 'string' && game.id) return game.id;
  return 'Juego local';
}

/** @param {any} game */
export function gameSourceLabel(game) {
  if (game?.detected === true) return 'Acceso directo de Steam';
  const origin = typeof game?.origin === 'string' ? game.origin.trim() : '';
  if (origin) return origin;
  for (const key of ['linked_shortcut', 'shortcut', 'from_shortcut', 'detected_shortcut', 'shortcut_id']) {
    const value = game?.[key];
    if (value === true || (typeof value === 'string' && value.trim())) {
      return 'Acceso directo de Steam';
    }
  }
  return 'Juego local';
}

/** @param {unknown} value @param {boolean} [protonDefault] */
export function protonLabel(value, protonDefault = false) {
  if (protonDefault === true) {
    const name = typeof value === 'string' && value.trim() ? value.trim() : '';
    return name ? `Proton por defecto del PC (${name})` : 'Proton por defecto del PC';
  }
  if (typeof value === 'string' && value.trim()) return value;
  return 'El que use el PC por defecto';
}

/** @param {any} game */
export function stateKey(game) {
  if (!game || typeof game !== 'object') return 'unavailable';
  const state = typeof game.state === 'string' ? game.state : '';
  if (state === 'pending') return 'pending';
  if (state === 'unavailable') return 'unavailable';
  if (state === 'ready' || state === '') return 'ready';
  return 'unavailable';
}

/** @param {any} games */
export function groupLocalGames(games) {
  const list = Array.isArray(games) ? games.filter((game) => game && game.source === 'local') : [];
  /** @type {{ pending: any[], unavailable: any[], ready: any[] }} */
  const groups = { pending: [], unavailable: [], ready: [] };
  for (const game of list) {
    groups[/** @type {'pending' | 'unavailable' | 'ready'} */ (stateKey(game))].push(game);
  }
  return groups;
}

/** @param {any} game */
export function gameStateLine(game) {
  const key = stateKey(game);
  if (key === 'ready') return 'Listo · las consolas pueden abrirlo';
  if (key === 'unavailable') {
    return game?.reason
      ? `No disponible · texto de ocd (en inglés): ${game.reason}`
      : 'No disponible · las consolas no lo listan';
  }
  if (game?.detected === true) return 'Pendiente · detectado en el PC, falta confirmar y probar';
  return 'Pendiente · falta probar en una consola';
}

/** @param {any} game */
export function shouldShowLaunchOptions(game) {
  if (!game || game.detected !== true) return false;
  return typeof game.launch_options === 'string' && !Array.isArray(game.args);
}

/** @param {any} game */
export function gameFingerprint(game) {
  if (!game || typeof game !== 'object') return '';
  return JSON.stringify({
    source: game.source || null,
    id: game.id || null,
    name: game.name || null,
    dir: game.dir || null,
    exe: game.exe || null,
    proton: game.proton || null,
    proton_default: typeof game.proton_default === 'boolean' ? game.proton_default : null,
    detected: game.detected === true,
    launch_options: game.launch_options ?? null,
    args: Array.isArray(game.args) ? game.args : null,
    no_conhost: typeof game.no_conhost === 'boolean' ? game.no_conhost : null,
    prefix_installed: game.prefix_installed === true,
  });
}

/** @param {any} game */
export function gameHasKnownArgs(game) {
  return Array.isArray(game?.args);
}

/** @param {any[]} consoles */
function consoleList(consoles) {
  return Array.isArray(consoles) ? consoles.filter((c) => c && typeof c === 'object') : [];
}

/** @param {any} console */
export function consoleReason(console) {
  if (!console) return 'ya no está en la lista';
  if (console.running !== true) return 'apagada';
  const session =
    console.session && typeof console.session === 'object' ? console.session : {};
  const state = typeof session.state === 'string' ? session.state : '';
  if (state === 'stopping' || state === 'stop_failed') return 'se está apagando';
  if (state && state !== 'idle' && state !== 'active') return `no está libre (${state})`;
  return null;
}

/** @param {any[]} consoles */
export function consoleChoices(consoles) {
  return consoleList(consoles).map((console) => {
    const reason = consoleReason(console);
    return {
      console,
      index: console.index,
      name:
        typeof console.name === 'string' && console.name
          ? console.name
          : `Consola ${console.index}`,
      valid: reason === null,
      reason,
    };
  });
}

/**
 * @param {any[]} profiles
 * @param {any} console
 */
export function profileChoices(profiles, console) {
  const list = Array.isArray(profiles) ? profiles.filter((p) => p && typeof p === 'object') : [];
  const session =
    console && console.session && typeof console.session === 'object' ? console.session : {};
  const activeId =
    session.state === 'active' && typeof session.profile === 'string' ? session.profile : null;
  const sessionState = typeof session.state === 'string' ? session.state : '';
  const consoleFree = !sessionState || sessionState === 'idle';
  const activeProfile = activeId ? list.find((p) => p.id === activeId) : null;
  const activeName =
    activeProfile && typeof activeProfile.name === 'string' && activeProfile.name
      ? activeProfile.name
      : activeId;
  return list.map((profile) => {
    const name =
      typeof profile.name === 'string' && profile.name ? profile.name : String(profile.id || '');
    if (activeId) {
      if (profile.id === activeId) {
        return { profile, name, valid: true, reason: null };
      }
      return {
        profile,
        name,
        valid: false,
        reason: `La consola ya está usando ${activeName}`,
      };
    }
    if (!consoleFree) {
      return {
        profile,
        name,
        valid: false,
        reason: 'La consola no está libre para probar',
      };
    }
    if (profile.state === 'free') {
      return { profile, name, valid: true, reason: null };
    }
    let reason = 'No está libre';
    if (profile.state === 'in_use') {
      if (profile.message === 'importing saves') {
        reason = 'Reservado por una importación';
      } else if (typeof profile.console_name === 'string' && profile.console_name) {
        reason = `En uso en ${profile.console_name}`;
      } else if (typeof profile.message === 'string' && profile.message) {
        reason = profile.message.charAt(0).toUpperCase() + profile.message.slice(1);
      } else {
        reason = 'En uso en otra consola';
      }
    } else if (profile.state === 'conflict') {
      const names = Array.isArray(profile.console_names)
        ? profile.console_names.filter((value) => typeof value === 'string' && value)
        : [];
      reason = names.length > 0 ? `En uso en ${names.join(', ')}` : 'En uso en varias consolas';
    } else if (profile.state === 'unknown') {
      reason = 'No se sabe si está libre';
    }
    return { profile, name, valid: false, reason };
  });
}

/** @param {any} console */
export function consoleStateLine(console) {
  if (!console) return 'ya no está en la lista de consolas';
  if (console.running !== true) return 'apagada';
  const session =
    console.session && typeof console.session === 'object' ? console.session : {};
  const game =
    session.game && typeof session.game === 'object' ? session.game : null;
  if (game) {
    const label =
      typeof game.name === 'string' && game.name
        ? game.name
        : typeof game.id === 'string' && game.id
          ? game.id
          : 'un juego';
    return `abierta con ${label} en ${typeof game.state === 'string' && game.state ? game.state : 'marcha'}`;
  }
  return 'encendida, sin juego abierto';
}

/**
 * A test launched outside the app is only shown when the API tells it:
 * a pending configured game open on a console or an additive test_launched flag.
 * @param {any} game
 * @param {any[]} consoles
 */
export function externalAttempt(game, consoles) {
  if (!game || typeof game !== 'object') return null;
  if (game.detected === true) return null;
  if (stateKey(game) !== 'pending') return null;
  for (const console of consoleList(consoles)) {
    const session =
      console.session && typeof console.session === 'object' ? console.session : {};
    const open = session.game && typeof session.game === 'object' ? session.game : null;
    if (
      open &&
      open.source === 'local' &&
      open.id === game.id &&
      (open.state === 'opening' || open.state === 'running')
    ) {
      return {
        key: `console:${console.index}:${open.state}`,
        source: 'console',
        consoleIndex: console.index,
        consoleName:
          typeof console.name === 'string' && console.name
            ? console.name
            : `Consola ${console.index}`,
        state: open.state,
      };
    }
  }
  if (game.test_launched === true) {
    return {
      key: 'launched',
      source: 'game',
      consoleIndex: null,
      consoleName: null,
      state: 'launched',
    };
  }
  return null;
}

/**
 * The removal confirmation is bound to the exact facts it showed; any change
 * closes it and nothing is sent.
 * @param {any} expected
 * @param {any} current
 */
export function removalConfirmationValid(expected, current) {
  if (!expected || !current) return false;
  if (current.connection !== 'ready' || current.ready !== true) return false;
  if (current.connectionSession !== expected.connectionSession) return false;
  const game = current.game;
  if (!game || typeof game !== 'object') return false;
  if (game.source !== 'local' || game.id !== expected.gameId) return false;
  if (game.detected === true || expected.detected === true) return false;
  if (gameFingerprint(game) !== expected.fingerprint) return false;
  return true;
}

function messageOf(error) {
  return typeof error?.message === 'string' && error.message ? error.message : null;
}

function codeOf(error) {
  return typeof error?.code === 'string' && error.code ? error.code : 'error';
}

/** @param {any} error */
export function gamesListErrorMessage(error) {
  const code = codeOf(error);
  const message = messageOf(error);
  if (code === 'library_unavailable') {
    return {
      title: 'No se pudo leer la biblioteca de juegos',
      body: 'El servicio no pudo leer los juegos instalados en el PC. Revisa el detalle y vuelve a intentarlo con «Buscar juegos».',
      detail: message,
      code,
    };
  }
  if (code === 'daemon_not_ready') {
    return {
      title: 'El servicio se está preparando',
      body: 'El servicio todavía no está listo para listar los juegos. Espera a que termine de prepararse; la lista se actualizará sola.',
      detail: message,
      code,
    };
  }
  if (isConnectionLoss(code) || code === 'daemon_stopped') {
    return {
      title: 'No se pudieron cargar los juegos',
      body: 'Se perdió la conexión con el servicio. La lista se actualizará cuando vuelva la conexión.',
      detail: message,
      code,
    };
  }
  return {
    title: 'No se pudieron cargar los juegos',
    body: message
      ? 'El servicio no pudo cargar la lista de juegos.'
      : 'El servicio no explicó el motivo.',
    detail: message,
    code,
  };
}

/** @param {any} error */
export function rescanErrorMessage(error) {
  const code = codeOf(error);
  const message = messageOf(error);
  if (code === 'library_unavailable') {
    return {
      title: 'No se pudo volver a buscar juegos',
      body: 'El servicio no pudo leer los juegos instalados en el PC. Revisa el detalle y vuelve a intentarlo.',
      detail: message,
      code,
    };
  }
  if (code === 'daemon_not_ready') {
    return {
      title: 'El servicio se está preparando',
      body: 'El servicio todavía no está listo para buscar juegos. Espera a que termine de prepararse y vuelve a intentarlo.',
      detail: message,
      code,
    };
  }
  if (isConnectionLoss(code) || code === 'daemon_stopped') {
    return {
      title: 'No se pudo completar la búsqueda de juegos',
      body: 'Se perdió la conexión con el servicio antes de recibir la respuesta. La lista se actualizará cuando vuelva la conexión.',
      detail: message,
      code,
    };
  }
  return {
    title: 'No se pudo volver a buscar juegos',
    body: message
      ? 'El servicio no pudo buscar los juegos del PC.'
      : 'El servicio no explicó el motivo.',
    detail: message,
    code,
  };
}

/**
 * @param {any} error
 * @returns {{ field: string, title: string, body: string, detail: string | null, code: string, unknown?: boolean }}
 */
export function gameFormError(error) {
  const code = codeOf(error);
  const message = messageOf(error) || '';
  const lower = message.toLowerCase();
  const detail = message || null;
  const idRule =
    'Usa de 1 a 32 caracteres: letras minúsculas, números, guiones o guiones bajos, empezando por letra o número.';
  if (code === 'invalid_operation') {
    if (lower.includes('game id')) {
      return {
        field: 'id',
        title: 'El identificador no es válido',
        body: idRule,
        detail,
        code,
      };
    }
    if (lower.includes('detected shortcut') || lower.includes('from')) {
      return {
        field: 'form',
        title: 'No se pudo vincular el acceso directo detectado',
        body: 'El servicio rechazó el vínculo con el acceso directo. Cierra el formulario y vuelve a buscar juegos si el acceso directo cambió.',
        detail,
        code,
      };
    }
    return {
      field: 'form',
      title: 'La petición no es válida',
      body: 'El servicio no aceptó los datos enviados. Revisa el detalle y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (code === 'invalid_config') {
    if (
      lower.includes('already exists') ||
      lower.includes('already has local profile data') ||
      lower.includes('duplicate game id') ||
      lower.includes('invalid game id')
    ) {
      return {
        field: 'id',
        title: lower.includes('already') ? 'Ese identificador ya está en uso' : 'El identificador no es válido',
        body: lower.includes('already')
          ? 'Elige otro identificador para este juego o edita el juego que ya existe.'
          : idRule,
        detail,
        code,
      };
    }
    if (lower.includes('detected shortcut') || lower.includes('already linked')) {
      return {
        field: 'form',
        title: 'No se pudo vincular el acceso directo detectado',
        body: 'El servicio rechazó el vínculo con el acceso directo. Cierra el formulario y vuelve a buscar juegos si el acceso directo cambió.',
        detail,
        code,
      };
    }
    if (lower.includes('proton')) {
      return {
        field: 'proton',
        title: 'El Proton no es válido o no está instalado',
        body: 'Escribe el nombre exacto de una herramienta Proton instalada en la biblioteca de Steam o en compatibilitytools.d, o déjalo vacío para usar el Proton por defecto del PC.',
        detail,
        code,
      };
    }
    if (
      lower.includes('game dir') ||
      lower.includes(' dir ') ||
      lower.includes('overlaps') ||
      lower.includes('system directory') ||
      lower.includes('runtime part of /run') ||
      lower.includes('runtime directory') ||
      lower.includes('user home') ||
      lower.includes('steam library') ||
      lower.includes('steam app folder') ||
      lower.includes('steam tool folder') ||
      (lower.includes('profile') && lower.includes('home'))
    ) {
      return {
        field: 'dir',
        title: 'La carpeta del juego no es válida',
        body: 'Revisa la carpeta del juego en el PC: debe ser una carpeta real que no sea tu carpeta personal, la biblioteca de Steam ni una carpeta del sistema o del servicio, y no puede solaparse con otro juego. El detalle del servicio dice qué falló.',
        detail,
        code,
      };
    }
    if (lower.includes(' exe ') || lower.includes('game exe') || lower.includes('exe must')) {
      return {
        field: 'exe',
        title: 'El ejecutable no es válido',
        body: 'Escribe un ejecutable relativo dentro de la carpeta, con «/» como separador, sin «..» y que exista como archivo regular dentro de la carpeta.',
        detail,
        code,
      };
    }
    if (lower.includes('argument') || lower.includes('launch metadata') || lower.includes(' args ')) {
      return {
        field: 'args',
        title: 'Los argumentos no son válidos',
        body: 'Revisa los argumentos: como máximo 64, sin caracteres nulos y con un tamaño que quepa en el límite del servicio. El detalle dice qué falló.',
        detail,
        code,
      };
    }
    if (lower.includes('name')) {
      return {
        field: 'name',
        title: 'El nombre del juego no es válido',
        body: 'Escribe un nombre para el juego; no puede estar vacío ni contener caracteres de control.',
        detail,
        code,
      };
    }
    return {
      field: 'form',
      title: 'No se pudo guardar el juego',
      body: 'El servicio rechazó los datos del juego. Revisa el detalle y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (code === 'invalid_game_id') {
    return {
      field: 'id',
      title: 'El identificador no es válido',
      body: idRule,
      detail,
      code,
    };
  }
  if (code === 'bad_request') {
    return {
      field: 'form',
      title: 'La petición no es válida',
      body: 'El servicio rechazó los datos enviados. Revisa el detalle y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (code === 'config_in_use') {
    return {
      field: 'form',
      title: 'La configuración está en uso',
      body: 'El servicio rechazó el cambio porque hay otra operación de configuración en marcha, el juego está abierto o en prueba, o una consola encendida lo tiene montado. Espera, ciérralo o apaga esa consola y vuelve a intentarlo; no se guardó nada.',
      detail,
      code,
    };
  }
  if (code === 'game_not_found') {
    return {
      field: 'form',
      title: 'El juego ya no está en la lista',
      body: 'Puede que ya se haya quitado o cambiado. Cierra el formulario y vuelve a abrir la lista.',
      detail,
      code,
    };
  }
  if (code === 'config_write_failed') {
    return {
      field: 'form',
      title: 'El servicio no pudo guardar la configuración',
      body: 'El servicio falló al escribir la configuración del juego. Revisa el detalle; el cambio no se da por bueno.',
      detail,
      code,
    };
  }
  if (code === 'daemon_not_ready') {
    return {
      field: 'form',
      title: 'El servicio se está preparando',
      body: 'El servicio todavía no está listo para guardar cambios. Espera a que termine de prepararse y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (isConnectionLoss(code) || code === 'daemon_stopped') {
    return {
      field: 'form',
      title: 'No se sabe si se guardó el juego',
      body: 'Se perdió la conexión con el servicio antes de recibir la respuesta. El resultado es desconocido: el juego puede haberse guardado o no. La lista se actualizará cuando vuelva la conexión; compruébala antes de intentarlo de nuevo.',
      detail: null,
      code,
      unknown: true,
    };
  }
  return {
    field: 'form',
    title: 'No se pudo guardar el juego',
    body: message
      ? 'El servicio no pudo guardar el juego.'
      : 'El servicio no explicó el motivo.',
    detail,
    code,
  };
}

/** @param {any} error */
export function removeErrorMessage(error) {
  const code = codeOf(error);
  const message = messageOf(error);
  if (code === 'config_in_use') {
    return {
      title: 'No se puede quitar el juego ahora',
      body: 'El servicio rechazó quitar el juego porque una consola encendida lo tiene montado o hay otra operación de configuración en marcha. Apaga la consola o espera y vuelve a intentarlo; no se quitó nada.',
      detail: message,
      code,
    };
  }
  if (code === 'game_not_found') {
    return {
      title: 'El juego ya no está en la lista',
      body: 'Puede que ya se haya quitado. La lista se actualizará; compruébala antes de volver a intentarlo.',
      detail: message,
      code,
    };
  }
  if (code === 'daemon_not_ready') {
    return {
      title: 'El servicio se está preparando',
      body: 'El servicio todavía no está listo para quitar juegos. Espera a que termine de prepararse y vuelve a intentarlo.',
      detail: message,
      code,
    };
  }
  if (isConnectionLoss(code) || code === 'daemon_stopped') {
    return {
      title: 'No se sabe si se quitó el juego',
      body: 'Se perdió la conexión con el servicio antes de recibir la respuesta. El juego puede haberse quitado o no; la lista se actualizará cuando vuelva la conexión. Compruébala antes de intentarlo de nuevo.',
      detail: null,
      code,
      unknown: true,
    };
  }
  return {
    title: 'No se pudo quitar el juego',
    body: message
      ? 'El servicio no pudo quitar el juego de la lista.'
      : 'El servicio no explicó el motivo.',
    detail: message,
    code,
  };
}

/**
 * @param {any} error
 * @param {{ result?: boolean }} [options]
 */
export function testErrorMessage(error, options = {}) {
  const code = codeOf(error);
  const message = messageOf(error);
  const detail = message;
  const result = options?.result === true;
  const connectionLoss = isConnectionLoss(code) || code === 'daemon_stopped';
  if (connectionLoss) {
    if (result) {
      return {
        title: 'No se sabe si el resultado se guardó',
        body: 'Se perdió la conexión con el servicio antes de saber si guardó el resultado. El juego puede seguir pendiente o haber quedado listo; no se da por aprobado. La lista se actualizará cuando vuelva la conexión; compruébala antes de volver a probar.',
        detail: null,
        code,
        unknown: true,
      };
    }
    return {
      title: 'No se sabe si la prueba funcionó',
      body: 'Se perdió la conexión con el servicio antes de recibir la respuesta (o el servicio se reinició). No se sabe si la prueba llegó a abrir el juego; no se da por buena. La lista se actualizará cuando vuelva la conexión y tendrás que probarlo de nuevo.',
      detail: null,
      code,
      unknown: true,
    };
  }
  if (code === 'game_running') {
    return {
      title: 'Hay un juego abierto en la consola',
      body: 'La prueba se rechazó porque ya hay un juego abierto en la consola elegida. Ciérralo o espera a que termine y vuelve a intentarlo; no se abrió nada.',
      detail,
      code,
    };
  }
  if (code === 'profile_in_use') {
    return {
      title: 'El perfil está en uso',
      body: 'El perfil elegido está en uso en otra consola o la consola elegida ya está usando otro perfil. No se cambió nada: usa el perfil activo de esa consola o libéralo y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (code === 'profile_may_be_in_use') {
    return {
      title: 'No se sabe si el perfil está libre',
      body: 'El servicio no sabe con certeza si el perfil está libre. Espera a que se actualice en Consolas y vuelve a intentarlo; no se cambió nada.',
      detail,
      code,
    };
  }
  if (code === 'profile_not_mounted') {
    return {
      title: 'El perfil no está montado en esa consola',
      body: 'La consola se encendió antes de que existiera el perfil o cambió su configuración. Reiníciala en Consolas y vuelve a intentarlo; no se abrió el juego.',
      detail,
      code,
    };
  }
  if (code === 'profile_home_missing') {
    return {
      title: 'La carpeta del perfil no está disponible',
      body: 'La carpeta registrada del perfil no existe o no es una carpeta. Corrígela en Perfiles o usa otro perfil y vuelve a intentarlo; no se abrió el juego.',
      detail,
      code,
    };
  }
  if (code === 'profile_not_found') {
    return {
      title: 'El perfil ya no existe',
      body: 'La lista de perfiles cambió. Elige otro perfil y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (code === 'console_not_running') {
    return {
      title: 'La consola está apagada',
      body: 'Enciende la consola en Consolas y vuelve a intentarlo; no se abrió el juego.',
      detail,
      code,
    };
  }
  if (code === 'console_not_found') {
    return {
      title: 'La consola ya no existe',
      body: 'La lista de consolas cambió. Elige otra consola encendida y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (code === 'console_busy') {
    return {
      title: 'La consola está ocupada',
      body: 'Hay otra operación en marcha en esa consola. Espera a que termine y vuelve a intentarlo; no se abrió el juego.',
      detail,
      code,
    };
  }
  if (code === 'console_has_session') {
    return {
      title: 'La consola no está libre para probar',
      body: 'La consola tiene otra sesión o está cambiando de estado. Espera a que quede libre o ciérrala en Consolas y vuelve a intentarlo; no se abrió el juego.',
      detail,
      code,
    };
  }
  if (code === 'game_running_on_pc') {
    return {
      title: 'El juego está abierto en el PC con el mismo prefijo',
      body: 'El juego usa ahora mismo su prefijo en el PC, así que no se preparó el prefijo del perfil ni se abrió nada. Ciérralo en el PC y vuelve a probarlo.',
      detail,
      code,
    };
  }
  if (code === 'insufficient_space') {
    return {
      title: 'No hay espacio para preparar el prefijo del juego',
      body: 'El servicio comprobó el tamaño real de lo que hay que copiar y no cabe en el disco. Libera espacio y vuelve a intentarlo; no se creó ningún prefijo.',
      detail,
      code,
    };
  }
  if (code === 'game_not_pending') {
    return {
      title: 'El juego ya no está pendiente',
      body: 'Solo se puede probar un juego pendiente. Puede que ya se haya aprobado o cambiado; actualiza la lista.',
      detail,
      code,
    };
  }
  if (code === 'game_not_ready') {
    return {
      title: 'El juego no está disponible para probar',
      body: 'El servicio comprobó el juego o la consola y no está listo para probarlo; revisa el detalle. No se abrió el juego.',
      detail,
      code,
    };
  }
  if (code === 'game_not_available') {
    return {
      title: 'El juego no está montado en esa consola',
      body: 'La consola se encendió antes de confirmar o cambiar este juego. Reiníciala desde Consolas y vuelve a intentarlo; no se abrió el juego.',
      detail,
      code,
    };
  }
  if (code === 'test_in_progress') {
    return {
      title: 'Ya hay una prueba en marcha',
      body: 'Este juego ya tiene una prueba iniciada en el servicio. Espera a que termine o completa su resultado; no se lanzó otra.',
      detail,
      code,
    };
  }
  if (code === 'test_not_started') {
    const lower = (message || '').toLowerCase();
    if (lower.includes('still starting')) {
      return {
        title: 'La prueba todavía se está iniciando',
        body: 'El servicio dice que la prueba aún se está iniciando. Espera a que termine de abrir y vuelve a intentarlo.',
        detail,
        code,
      };
    }
    return {
      title: 'La prueba no está lista para aprobarse',
      body: 'El servicio no tiene constancia de una prueba lanzada para los datos actuales del juego; puede haberse cerrado o haber cambiado. Vuelve a probarlo.',
      detail,
      code,
    };
  }
  if (code === 'game_not_found') {
    return {
      title: 'El juego ya no está configurado',
      body: 'La lista de juegos cambió. Actualiza y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (code === 'invalid_game_id') {
    return {
      title: 'El identificador del juego no es válido',
      body: 'La lista de juegos cambió o el identificador no cumple las reglas. Actualiza y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (code === 'config_write_failed') {
    return {
      title: 'El servicio no pudo registrar la prueba',
      body: 'El detalle del servicio dice lo que pasó; la prueba no quedó registrada y no se puede aprobar. Vuelve a probarlo.',
      detail,
      code,
    };
  }
  if (code === 'config_in_use') {
    return {
      title: 'La configuración está en uso',
      body: 'El servicio rechazó la operación porque hay otra operación de configuración en marcha. Espera y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (code === 'daemon_not_ready') {
    return {
      title: 'El servicio se está preparando',
      body: 'El servicio todavía no está listo. Espera a que termine de prepararse y vuelve a intentarlo.',
      detail,
      code,
    };
  }
  if (code === 'invalid_config' || code === 'bad_request') {
    return {
      title: 'El servicio rechazó el resultado de la prueba',
      body: 'Revisa el detalle; el juego no cambió de estado. Vuelve a probarlo.',
      detail,
      code,
    };
  }
  return {
    title: result ? 'No se pudo guardar el resultado de la prueba' : 'No se pudo probar el juego',
    body: message
      ? 'El servicio no pudo completar la operación de prueba.'
      : 'El servicio no explicó el motivo.',
    detail,
    code,
  };
}

/** @param {string} text */
export function slugifyGameId(text) {
  return String(text || '')
    .normalize('NFD')
    .replace(/[\u0300-\u036f]/g, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 32)
    .replace(/-+$/g, '');
}
