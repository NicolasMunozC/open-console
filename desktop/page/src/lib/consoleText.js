/** @param {any} item */
export function sessionOf(item) {
  const session = item?.session;
  return session && typeof session === 'object' ? session : null;
}

/** @param {string} id @param {any[]} profiles */
export function profileNameFor(id, profiles) {
  const profile = (profiles || []).find((entry) => entry && entry.id === id);
  return profile && typeof profile.name === 'string' && profile.name.trim() ? profile.name : id;
}

/** @param {any} item @param {any[]} profiles */
export function profileDisplay(item, profiles) {
  const session = sessionOf(item);
  const id =
    session && typeof session.profile === 'string' && session.profile ? session.profile : null;
  if (!id) return null;
  return { id, name: profileNameFor(id, profiles) };
}

/** @param {any} item */
export function gameOf(item) {
  const session = sessionOf(item);
  const game = session && session.game && typeof session.game === 'object' ? session.game : null;
  if (!game) return null;
  const source = typeof game.source === 'string' ? game.source : '';
  const id = typeof game.id === 'string' ? game.id : '';
  const rawName = typeof game.name === 'string' && game.name.trim() ? game.name.trim() : '';
  const name = rawName || (source && id ? `${source}:${id}` : source || id || 'Juego');
  const progress =
    Number.isInteger(game.progress) && game.progress >= 0 && game.progress <= 100
      ? game.progress
      : null;
  return {
    name,
    state: typeof game.state === 'string' ? game.state : '',
    stage: typeof game.stage === 'string' && game.stage ? game.stage : null,
    progress,
    attention: game.attention === true,
  };
}

/** @param {string} value */
export function gameStateLabel(value) {
  switch (value) {
    case 'opening':
      return 'Abriendo';
    case 'running':
      return 'En marcha';
    case 'closing':
      return 'Cerrándose';
    case '':
      return 'Estado desconocido';
    default:
      return value;
  }
}

/** @param {string} value */
export function stageLabel(value) {
  switch (value) {
    case 'starting_client':
      return 'Iniciando cliente';
    case 'updating_client':
      return 'Actualizando cliente';
    case 'signing_in':
      return 'Iniciando sesión';
    case 'syncing':
      return 'Sincronizando';
    case 'installing':
      return 'Instalando';
    case 'preparing_graphics':
      return 'Preparando gráficos';
    case 'preparing_prefix':
      return 'Preparando el prefijo del juego';
    case 'launching':
      return 'Lanzando';
    case 'closing_game':
      return 'Cerrando juego';
    case 'closing_client':
      return 'Cerrando cliente';
    default:
      return value;
  }
}

/** @param {NonNullable<ReturnType<typeof gameOf>>} game */
export function gameDetail(game) {
  let label = gameStateLabel(game.state);
  if (game.stage) label += ` · ${stageLabel(game.stage)}`;
  if (game.progress !== null) label += ` · ${game.progress}%`;
  return label;
}

/** @param {unknown} value */
export function sessionStateLabel(value) {
  if (typeof value !== 'string' || !value) return 'Estado de sesión desconocido';
  switch (value) {
    case 'idle':
      return 'Sin sesión';
    case 'starting':
      return 'Iniciando sesión';
    case 'active':
      return 'Sesión activa';
    case 'switching':
      return 'Cambiando de perfil';
    case 'stopping':
      return 'Cerrando sesión';
    case 'stop_failed':
      return 'No se pudo cerrar la sesión';
    case 'start_failed':
      return 'No se pudo iniciar la sesión';
    case 'blocked':
      return 'Sesión bloqueada';
    case 'unknown':
      return 'Estado de sesión desconocido';
    default:
      return value;
  }
}

/** @param {any} item @param {any[]} profiles */
export function sessionSummary(item, profiles) {
  const session = sessionOf(item);
  const profile = profileDisplay(item, profiles);
  const game = gameOf(item);
  if (game) {
    return profile
      ? `${profile.name} está jugando a ${game.name}.`
      : `Juego abierto: ${game.name}.`;
  }
  if (profile) {
    if (session && session.state === 'active') {
      return item.running
        ? `La consola está encendida con el perfil de ${profile.name}; no hay ningún juego abierto.`
        : `La consola tiene el perfil de ${profile.name} abierto; no hay ningún juego abierto.`;
    }
    return `Perfil en uso: ${profile.name}.`;
  }
  if (item.running) {
    return 'La consola está encendida y esperando en la pantalla de perfiles. Nadie está jugando ahora mismo.';
  }
  return 'Apagada. No hay ninguna sesión abierta.';
}

/** @param {any} item */
export function isTransitional(item) {
  const session = sessionOf(item);
  return session?.state === 'starting' || session?.state === 'stopping';
}

/** @param {any} item */
export function hasOpenSession(item) {
  const session = sessionOf(item);
  if (!session) return false;
  if (session.game && typeof session.game === 'object') return true;
  if (typeof session.profile === 'string' && session.profile.length > 0) return true;
  if (Array.isArray(session.profiles) && session.profiles.length > 0) return true;
  return typeof session.state === 'string' && session.state !== 'idle';
}

/** @param {any} item @param {{ busy?: string | null }} entry */
export function consoleBadge(item, entry) {
  const session = sessionOf(item);
  if (entry.busy === 'restart') {
    return { label: 'Reiniciando…', tone: 'busy' };
  }
  if (entry.busy === 'start' || session?.state === 'starting') {
    return { label: 'Arrancando…', tone: 'busy' };
  }
  if (entry.busy === 'stop' || session?.state === 'stopping') {
    return { label: 'Apagando…', tone: 'busy' };
  }
  return item.running
    ? { label: 'Encendida', tone: 'on' }
    : { label: 'Apagada', tone: 'off' };
}

/** @param {any} item @param {{ busy?: string | null, syncing?: boolean }} entry */
export function powerLabel(item, entry) {
  const session = sessionOf(item);
  if (entry.busy === 'restart') return 'Reiniciando…';
  if (entry.busy === 'start' || session?.state === 'starting') return 'Encendiendo…';
  if (entry.busy === 'stop' || session?.state === 'stopping') return 'Apagando…';
  return item.running ? 'Apagar consola' : 'Encender consola';
}

/** @param {any} item @param {{ busy?: string | null, syncing?: boolean }} entry */
export function powerHint(item, entry) {
  const session = sessionOf(item);
  if (entry.syncing) {
    return 'Actualizando el estado de la consola…';
  }
  if (entry.busy === 'restart') {
    return 'Apagando y volviendo a encender la consola…';
  }
  if (entry.busy === 'start' || session?.state === 'starting') {
    return 'Puede tardar hasta medio minuto; no hace falta hacer nada.';
  }
  if (entry.busy === 'stop' || session?.state === 'stopping') {
    return 'Cerrando la sesión y la consola…';
  }
  if (item.running) {
    return gameOf(item) ? 'Apagarla cierra el juego en marcha.' : 'Encendida y sin juego abierto.';
  }
  return 'Apagada: no aparece en la red.';
}

/** @param {any} item @param {any} entry */
export function actionErrorTitle(item, entry) {
  if (entry.lastAction === 'restart_start') {
    if (entry.error?.code === 'timeout') {
      return `Se apagó ${item.name}, pero no se sabe si volvió a encender`;
    }
    if (entry.error?.code === 'daemon_stopped') {
      return `Se apagó ${item.name}, pero el servicio se detuvo al volver a encenderla`;
    }
    return `Se apagó ${item.name}, pero no se pudo volver a encender`;
  }
  if (entry.lastAction === 'restart') {
    if (entry.error?.code === 'timeout') return `Tiempo de espera agotado al reiniciar ${item.name}`;
    if (entry.error?.code === 'daemon_stopped') {
      return `El servicio se detuvo al reiniciar ${item.name}`;
    }
    return `No se pudo reiniciar ${item.name}`;
  }
  const action = entry.lastAction === 'stop' ? 'apagar' : 'encender';
  if (entry.error?.code === 'timeout') return `Tiempo de espera agotado al ${action} ${item.name}`;
  if (entry.error?.code === 'daemon_stopped') {
    return `El servicio se detuvo al ${action} ${item.name}`;
  }
  return `No se pudo ${action} ${item.name}`;
}

/** @param {unknown} value */
function restartIds(value) {
  if (!Array.isArray(value)) return [];
  const out = [];
  const seen = new Set();
  for (const entry of value) {
    const id =
      typeof entry === 'string'
        ? entry
        : entry && typeof entry === 'object' && typeof entry.id === 'string'
          ? entry.id
          : '';
    if (!id || seen.has(id)) continue;
    seen.add(id);
    out.push(id);
  }
  return out;
}

/** @param {any} item @param {any[]} profiles @param {any[]} games */
export function restartRequiredOf(item, profiles, games) {
  if (!item || item.running !== true) return null;
  const raw = item.restart_required;
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const profileIds = restartIds(raw.profiles);
  const gameIds = restartIds(raw.games);
  if (profileIds.length === 0 && gameIds.length === 0) return null;
  const profileName = (id) => {
    const p = (profiles || []).find((entry) => entry && entry.id === id);
    return p && typeof p.name === 'string' && p.name.trim() ? p.name.trim() : id;
  };
  const gameName = (id) => {
    const list = Array.isArray(games) ? games : [];
    const g =
      list.find((entry) => entry && entry.id === id && entry.source === 'local') ||
      list.find((entry) => entry && entry.id === id);
    return g && typeof g.name === 'string' && g.name.trim() ? g.name.trim() : id;
  };
  const profileNames = profileIds.map(profileName);
  const gameNames = gameIds.map(gameName);
  const parts = [];
  if (profileNames.length > 0) parts.push(`Perfiles nuevos o cambiados: ${profileNames.join(', ')}.`);
  if (gameNames.length > 0) parts.push(`Juegos nuevos o cambiados: ${gameNames.join(', ')}.`);
  return {
    profileIds,
    gameIds,
    profileNames,
    gameNames,
    body: `Se agregaron o cambiaron después de encender la consola y no se pueden usar hasta reiniciarla. ${parts.join(' ')}`,
  };
}

/** @param {any} item */
export function imageOutdatedOf(item) {
  if (!item || item.running !== true || item.image_outdated !== true) return null;
  return {
    body: 'La imagen de la consola en el PC está desactualizada. Actualiza o reconstruye la imagen en el PC y reinicia la consola para usar la nueva.',
  };
}

/** @param {any} state @param {number} index */
export function restartConfirmTitle(state, index) {
  const item = (state?.consoles || []).find((entry) => entry.index === index);
  return `¿Reiniciar ${item?.name || `consola ${index}`}?`;
}

/** @param {any} state @param {number} index */
export function canConfirmRestart(state, index) {
  const item = (state?.consoles || []).find((entry) => entry.index === index);
  return Boolean(item && item.running && hasOpenSession(item) && !isTransitional(item));
}

/** @param {any} state @param {number} index */
export function restartConfirmMessage(state, index) {
  const item = (state?.consoles || []).find((entry) => entry.index === index);
  if (!item) return '';
  const session = sessionOf(item);
  const profiles = state?.profiles || [];
  const profile = profileDisplay(item, profiles);
  const game = gameOf(item);
  if (game) {
    if (profile) {
      return `${profile.name} está jugando a ${game.name}. Si reinicias la consola se cerrará el juego y se perderá lo que no se haya guardado.`;
    }
    return `Hay un juego abierto: ${game.name}. Si reinicias la consola se cerrará el juego y se perderá lo que no se haya guardado.`;
  }
  if (profile) {
    return `${profile.name} tiene una sesión abierta en esta consola. Si reinicias la consola se cerrará la sesión.`;
  }
  if (session) {
    return 'La consola tiene una sesión abierta. Si reinicias la consola se cerrará la sesión.';
  }
  return 'La consola tiene una sesión abierta. Si reinicias la consola se cerrará la sesión.';
}

/** @param {string} value */
export function profileInitial(value) {
  const trimmed = typeof value === 'string' ? value.trim() : '';
  return trimmed ? trimmed.charAt(0).toUpperCase() : '?';
}

/** @param {unknown[]} ids @param {any[]} profiles */
export function affectedProfiles(ids, profiles) {
  return ids
    .filter((id) => typeof id === 'string' && id.length > 0)
    .map((id) => profileNameFor(/** @type {string} */ (id), profiles))
    .join(', ');
}

/** @param {any} state @param {number} index */
export function discoveryFor(state, index) {
  const discovery = state?.discovery;
  if (!discovery || !Array.isArray(discovery.consoles)) return null;
  return discovery.consoles.find((entry) => entry && entry.console === index) ?? null;
}

/** @param {any} entry */
export function discoveryIsWarning(entry) {
  return entry?.state === 'error' || entry?.state === 'unavailable';
}

/** @param {any} entry */
export function discoveryConsoleText(entry) {
  const st = typeof entry?.state === 'string' ? entry.state : '';
  if (st === 'announced') {
    const announced =
      typeof entry.announced_name === 'string' && entry.announced_name
        ? entry.announced_name
        : null;
    return announced ? `Visible en la red como «${announced}»` : 'Anunciada en la red';
  }
  if (st === 'announcing') return 'Anunciando en la red…';
  if (st === 'error' || st === 'unavailable') {
    const reason = typeof entry.reason === 'string' && entry.reason ? entry.reason : 'sin detalle';
    return `No se anuncia en la red: ${reason}`;
  }
  return st ? `Descubrimiento: ${st}` : 'Sin datos de descubrimiento';
}

/** @param {any} state */
export function discoveryGlobalWarning(state) {
  const discovery = state?.discovery;
  if (!discovery || typeof discovery !== 'object') return null;
  if (discovery.enabled === false) {
    return {
      kind: 'info',
      title: 'Descubrimiento en la red desactivado',
      body: 'La configuración tiene el descubrimiento desactivado; las consolas no se anuncian en la red local.',
    };
  }
  const reason = typeof discovery.reason === 'string' && discovery.reason ? discovery.reason : null;
  if (discovery.state === 'unavailable') {
    return {
      kind: 'err',
      title: 'Descubrimiento en la red no disponible',
      body: reason || 'No se pueden anunciar las consolas en la red local.',
    };
  }
  if (discovery.state === 'partial') {
    return {
      kind: 'warn',
      title: 'Algunas consolas no se anuncian en la red',
      body: reason || 'Revisa los avisos de cada consola.',
    };
  }
  return null;
}

/** @param {any} state */
export function resourceErrors(state) {
  const list = [];
  const errors = state?.errors || {};
  if (errors.status) {
    list.push({
      key: 'status',
      title: 'No se pudo consultar el estado del servicio',
      error: errors.status,
    });
  }
  if (errors.profiles) {
    list.push({
      key: 'profiles',
      title: 'No se pudieron cargar los perfiles',
      error: errors.profiles,
    });
  }
  if (errors.consoles) {
    list.push({
      key: 'consoles',
      title: 'No se pudieron cargar las consolas',
      error: errors.consoles,
    });
  }
  return list;
}

/** @param {any} state @param {number} index */
export function confirmTitle(state, index) {
  const item = (state?.consoles || []).find((entry) => entry.index === index);
  return `¿Apagar ${item?.name || `consola ${index}`}?`;
}

/** @param {any} state @param {number} index */
export function canConfirmStop(state, index) {
  const item = (state?.consoles || []).find((entry) => entry.index === index);
  return Boolean(item && item.running && hasOpenSession(item) && !isTransitional(item));
}

/** @param {any} state @param {number} index */
export function confirmMessage(state, index) {
  const item = (state?.consoles || []).find((entry) => entry.index === index);
  if (!item) return '';
  const session = sessionOf(item);
  const profiles = state?.profiles || [];
  const profile = profileDisplay(item, profiles);
  const game = gameOf(item);
  if (game) {
    if (profile) {
      return `${profile.name} está jugando a ${game.name}. Si apagas la consola se cerrará el juego y se perderá lo que no se haya guardado.`;
    }
    return `Hay un juego abierto: ${game.name}. Si apagas la consola se cerrará el juego y se perderá lo que no se haya guardado.`;
  }
  if (profile) {
    return `${profile.name} tiene una sesión abierta en esta consola. Si apagas la consola se cerrará la sesión.`;
  }
  if (session) {
    return 'La consola tiene una sesión abierta. Si apagas la consola se cerrará la sesión.';
  }
  return 'La consola tiene una sesión abierta. Si apagas la consola se cerrará la sesión.';
}
