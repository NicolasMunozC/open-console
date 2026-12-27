import { ERROR_CODES } from './i18n/index.js';

export const FAKE_BRIDGE_MARKER = 'FAKE_BRIDGE_MARKER';

export const FAKE_TRANSITIONS = {
  loadingMs: 350,
  openingProfileMs: 1800,
  openingGameMs: 4000,
  closingGameMs: 1200,
  closingProfileMs: 900,
};

export const FAKE_FAILING_PROFILE_ID = 'dani';

export const FAKE_STAGES = Object.freeze([
  'starting_client',
  'updating_client',
  'signing_in',
  'syncing',
  'installing',
  'preparing_graphics',
  'launching',
  'closing_game',
  'closing_client',
]);

const FAKE_OPENING_STAGES = [
  { stage: 'starting_client', progress: 10 },
  { stage: 'updating_client', progress: 25 },
  { stage: 'signing_in', progress: 40 },
  { stage: 'syncing', progress: 55 },
  { stage: 'installing', progress: 70 },
  { stage: 'preparing_graphics', progress: 82 },
  { stage: 'launching', progress: 95 },
];

const SOURCE_CLIENT_LABELS = { steam: 'Steam' };

function clientForGame(game) {
  const source = String(game?.key ?? '').split(':')[0];
  return SOURCE_CLIENT_LABELS[source] ?? undefined;
}

const GAME_PALETTES = [
  ['#1f6fb5', '#4a9fe0', '#ffce2c', '#e84a3a'],
  ['#9d1f2e', '#f0b34a', '#1f4f9d', '#f2e9d8'],
  ['#182a20', '#2f5a4a', '#cfe3d2', '#0c1711'],
  ['#7cc6e8', '#75bf48', '#ffe066', '#8a5a2c'],
  ['#16243f', '#223a5e', '#dfe6ee', '#9fb2c9'],
  ['#3c1f5e', '#7b3a98', '#f0b8de', '#fbe9f6'],
  ['#26143c', '#4a2f68', '#f1e3c3', '#d6453a'],
  ['#0f2138', '#1d4a7a', '#63b3ed', '#ffd166'],
  ['#5c94fc', '#3fa34d', '#e8b23c', '#9b5b2e'],
  ['#20362e', '#3e5f45', '#e8e3c9', '#f7f2e7'],
];

function hash(text) {
  let h = 0;
  for (let i = 0; i < text.length; i++) h = (h * 31 + text.charCodeAt(i)) % 9973;
  return h;
}

function escapeXml(s) {
  return String(s)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

function dataSvg(svg) {
  return `data:image/svg+xml,${encodeURIComponent(svg)}`;
}

function sampleCover(name) {
  const p = GAME_PALETTES[hash(name) % GAME_PALETTES.length];
  return dataSvg(
    `<svg xmlns="http://www.w3.org/2000/svg" width="200" height="300" viewBox="0 0 200 300">` +
      `<rect width="200" height="300" fill="${p[0]}"/>` +
      `<circle cx="152" cy="62" r="42" fill="${p[1]}" opacity=".85"/>` +
      `<path d="M0 214 L66 128 L132 214 L164 160 L200 214 V300 H0 Z" fill="${p[2]}" opacity=".8"/>` +
      `<path d="M0 248 L82 162 L164 248 L200 206 V300 H0 Z" fill="${p[3]}"/>` +
      `<rect x="118" y="-30" width="34" height="360" fill="${p[2]}" opacity=".38" transform="rotate(22 135 150)"/>` +
      `</svg>`,
  );
}

function sampleWide(name) {
  const p = GAME_PALETTES[hash(name) % GAME_PALETTES.length];
  return dataSvg(
    `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="108" viewBox="0 0 320 108">` +
      `<rect width="320" height="108" fill="${p[0]}"/>` +
      `<circle cx="256" cy="30" r="30" fill="${p[1]}" opacity=".8"/>` +
      `<path d="M0 108 L70 54 L140 108 L214 40 L286 108 V108 Z" fill="${p[2]}" opacity=".7"/>` +
      `<path d="M0 108 L104 62 L210 108 L268 74 L320 108 Z" fill="${p[3]}"/>` +
      `<rect y="86" width="320" height="22" fill="${p[0]}" opacity=".55"/>` +
      `</svg>`,
  );
}

function sampleLogo(name) {
  const safe = escapeXml(name.slice(0, 22));
  return dataSvg(
    `<svg xmlns="http://www.w3.org/2000/svg" width="380" height="56" viewBox="0 0 380 56">` +
      `<rect width="380" height="56" rx="10" fill="#101a16"/>` +
      `<text x="18" y="38" font-family="sans-serif" font-size="28" font-weight="800" fill="#f7f2e7">${safe}</text>` +
      `</svg>`,
  );
}

function sampleAvatar(name, color) {
  const letter = escapeXml((Array.from(name.trim())[0] || '?').toUpperCase());
  return dataSvg(
    `<svg xmlns="http://www.w3.org/2000/svg" width="200" height="200" viewBox="0 0 200 200"><rect width="200" height="200" fill="${color}"/><circle cx="100" cy="100" r="66" fill="#f7f2e7" opacity=".16"/><text x="100" y="138" text-anchor="middle" font-family="sans-serif" font-size="104" font-weight="800" fill="#f7f2e7">${letter}</text></svg>`,
  );
}

export const FAKE_PROFILES = Object.freeze([
  { id: 'alex', name: 'Alex', status: 'free', image: sampleAvatar('Alex', '#2f4a3a') },
  { id: 'bea', name: 'Bea', status: 'in_use', where: 'TV comedor' },
  { id: 'ciro', name: 'Ciro', status: 'unavailable' },
  { id: 'dani', name: 'Dani', status: 'free' },
  { id: 'eva', name: 'Eva', status: 'free' },
  { id: 'familia', name: 'Familia', status: 'free' },
  { id: 'visitas', name: 'Visitas', status: 'free' },
]);

const BASE_GAMES = [
  {
    key: 'steam:332310',
    source: 'Steam',
    name: 'LEGO Worlds',
    description: 'Explora mundos hechos de piezas y construye lo que imagines, solo o con amigos.',
    genres: ['Aventura', 'Construcción'],
    developer: 'TT Games',
  },
  {
    key: 'steam:249130',
    source: 'Steam',
    name: 'LEGO MARVEL Super Heroes',
    description: 'Une a los héroes de Marvel y LEGO para frenar a Loki en una aventura a dos.',
    genres: ['Aventura', 'Acción'],
    developer: 'TT Games',
  },
  {
    key: 'steam:valheim',
    source: 'Steam',
    name: 'Valheim',
    description: 'Sobrevive y levanta tu hogar en un mundo nórdico, solo o en compañía.',
    genres: ['Supervivencia', 'Mundo abierto'],
    developer: 'Iron Gate',
  },
  {
    key: 'steam:413150',
    source: 'Steam',
    name: 'Stardew Valley',
    description: 'Hereda una granja, cultiva, pesca y haz amigos en un valle tranquilo.',
    genres: ['Simulación', 'Rol'],
    developer: 'ConcernedApe',
  },
  {
    key: 'gog:367520',
    source: 'GOG',
    name: 'Hollow Knight',
    description: 'Baja a un reino subterráneo de insectos y descubre lo que guarda.',
    genres: ['Acción', 'Plataformas'],
    developer: 'Team Cherry',
    images: { cover: sampleCover('Hollow Knight') },
  },
  {
    key: 'steam:1145360',
    source: 'Steam',
    name: 'Hades',
    description: 'Escapa del inframundo encadenando huidas y favores de los dioses.',
    genres: ['Acción', 'Roguelite'],
    developer: 'Supergiant Games',
  },
  {
    key: 'steam:620',
    source: 'Steam',
    name: 'Portal 2',
    description: 'Resuelve puzles con portales junto a una nueva compañera de pruebas.',
    genres: ['Puzles', 'Aventura'],
    developer: 'Valve',
  },
  {
    key: 'steam:431960',
    source: 'Steam',
    name: 'Wallpaper Engine',
    description: 'Anima el escritorio con fondos y escenas personalizables.',
    genres: ['Utilidad'],
    developer: 'Wallpaper Engine Team',
    images: { wide: sampleWide('Wallpaper Engine') },
  },
  {
    key: 'epic:celeste',
    source: 'Epic Games',
    name: 'Celeste',
    description: 'Ayuda a Madeline a subir la montaña y a convivir con sus miedos.',
    genres: ['Plataformas'],
    developer: 'Maddy Makes Games',
  },
  {
    key: 'epic:slay-the-spire',
    source: 'Epic Games',
    name: 'Slay the Spire',
    description: 'Combina cartas y reliquias para escalar una torre siempre distinta.',
    genres: ['Roguelite', 'Cartas'],
    developer: 'Mega Crit',
  },
  {
    key: 'snes:super-mario-world',
    source: 'Emulador · SNES',
    name: 'Super Mario World',
    description: 'Corre, salta y descubre secretos en un mundo de plataformas de 16 bits.',
    genres: ['Plataformas'],
    developer: 'Nintendo',
  },
  {
    key: 'manual:minecraft',
    source: 'Añadido a mano',
    name: 'Minecraft',
    description: '',
    genres: [],
    developer: '',
    images: {},
  },
].map((g, index) => {
  const images = { ...(g.images || {}) };
  if (index === 0) {
    images.cover = sampleCover(g.name);
    images.wide = sampleWide(g.name);
  }
  if (index === 2) {
    images.cover = sampleCover(g.name);
    images.wide = sampleWide(g.name);
    images.logo = sampleLogo(g.name);
  }
  return {
    ...g,
    installed: true,
    images,
  };
});

export const FAKE_GAMES = Object.freeze(BASE_GAMES);

const LONG_PROFILE_NAMES = [
  'Alex de la casa',
  'Bea y la familia del tercer piso',
  'Ciro con el nombre más largo que cabe en la pantalla',
  'Dani',
  'Eva',
  'Familia',
  'Visitas',
];

const LONG_GAME_SUFFIX = ' edición especial de colección para toda la familia';

function clone(value) {
  return JSON.parse(JSON.stringify(value));
}

function parseQuery(query) {
  try {
    return new URLSearchParams(query || '');
  } catch {
    return new URLSearchParams('');
  }
}

function buildScenario(query) {
  const params = parseQuery(query);
  const locale = (params.get('locale') || 'es').toLowerCase().startsWith('es') ? 'es' : 'en';
  let profiles = clone(FAKE_PROFILES);
  let games = clone(FAKE_GAMES);
  let consoleName = 'TV comedor';

  if (params.get('empty') === 'profiles') profiles = [];
  if (params.get('long') === '1') {
    profiles = profiles.map((p, i) => ({ ...p, name: LONG_PROFILE_NAMES[i % LONG_PROFILE_NAMES.length] }));
    games = games.map((g, i) => ({
      ...g,
      images: i === 0 ? { ...(g.images || {}), logo: undefined } : g.images,
      name: i === 0 ? `${g.name}${LONG_GAME_SUFFIX}` : g.name,
      description:
        i === 0
          ? `${g.description || ''} Una descripción bastante larga para comprobar que se corta con elegancia sin romper la pantalla ni tapar el resto de la información.`
          : g.description,
    }));
    consoleName = 'Consola del salón principal de la casa';
  }
  if (params.get('hundred') === '1') {
    const sources = ['Steam', 'GOG', 'Epic Games', 'Añadido a mano', 'Emulador · SNES'];
    const more = [];
    for (let i = games.length; i < 100; i++) {
      const base = games[i % games.length];
      more.push({
        key: `manual:extra-${i + 1}`,
        source: sources[i % sources.length],
        name: i === 99 ? 'Último juego de la lista con un nombre largo de prueba' : `Juego de ejemplo ${i + 1}`,
        installed: true,
        description: base.description,
        genres: base.genres,
        developer: base.developer,
        images: {},
      });
    }
    games = [...games, ...more];
  }
  if (params.get('empty') === 'games') games = [];
  if (params.get('broken') === '1' && games.length > 0) {
    games[0] = {
      ...games[0],
      images: {
        cover: 'javascript:alert(1)',
        wide: 'https://evil.example/wide.png',
        logo: 'data:text/html,<script>alert(1)</script>',
      },
    };
    if (games[1]) {
      games[1] = {
        ...games[1],
        images: { cover: 'oc-image://missing/cover', wide: 'oc-image://missing/wide' },
      };
    }
  }
  const free = profiles.find((p) => p.status === 'free');
  const firstGame = games[0];
  const stageParam = params.get('stage');
  const stage = FAKE_STAGES.includes(stageParam) ? stageParam : null;
  const progressRaw = params.get('progress');
  const progressNumber =
    progressRaw !== null && /^\d+$/.test(progressRaw) ? Number(progressRaw) : null;
  const progress =
    progressNumber !== null && progressNumber >= 0 && progressNumber <= 100
      ? progressNumber
      : null;
  const scenario = {
    locale,
    profiles,
    games,
    consoleName,
    pad: { connected: params.get('pad') !== 'off' },
    connection: params.get('connection') === 'reconnecting' ? 'reconnecting' : 'ok',
    screen: params.get('screen'),
    waiting: params.get('waiting') === '1',
    sourceWindow: params.get('source') === '1',
    code: params.get('code'),
    retry: params.get('retry') !== '0',
    stage,
    progress,
    client: params.get('client') !== '0',
    free,
    firstGame,
  };
  return scenario;
}

export function createFakeBridge(options = {}) {
  const win = options.window ?? (typeof window !== 'undefined' ? window : null);
  const query = options.query ?? (win?.location?.search ?? '');
  const schedule =
    options.setTimeout ?? ((fn, ms) => globalThis.setTimeout(fn, ms));
  const cancel =
    options.clearTimeout ?? ((id) => globalThis.clearTimeout(id));

  const scenario = buildScenario(query);
  const stateCallbacks = new Set();
  const inputCallbacks = new Set();
  let timer = null;
  let errorIndex = 0;
  let retryTarget = null;

  const state = {
    version: 1,
    console: { name: scenario.consoleName },
    locale: scenario.locale,
    connection: scenario.connection,
    screen: 'loading',
    profiles: scenario.profiles,
    games: scenario.games,
    pad: scenario.pad,
  };

  function activeGame(game, phase, extra = {}) {
    const client = scenario.client ? clientForGame(game) : undefined;
    return {
      key: game.key,
      name: game.name,
      state: phase,
      ...(client ? { client } : {}),
      ...extra,
    };
  }

  function clearTimer() {
    if (timer !== null) {
      cancel(timer);
      timer = null;
    }
  }

  function arm(fn, ms) {
    clearTimer();
    timer = schedule(() => {
      timer = null;
      fn();
    }, ms);
  }

  function snapshot() {
    const out = {
      version: 1,
      console: { name: state.console.name },
      locale: state.locale,
      connection: state.connection,
      screen: state.screen,
      profiles: state.profiles,
      games: state.games,
      pad: state.pad,
    };
    if (state.profile !== undefined) out.profile = state.profile;
    if (state.game !== undefined) out.game = state.game;
    if (state.error !== undefined) out.error = state.error;
    return clone(out);
  }

  function emit() {
    const s = snapshot();
    for (const cb of [...stateCallbacks]) cb(s);
  }

  function nextErrorCode() {
    const code = ERROR_CODES[errorIndex % ERROR_CODES.length];
    errorIndex += 1;
    return code;
  }

  function setScreen(screen, patch = {}) {
    state.screen = screen;
    for (const [k, v] of Object.entries(patch)) {
      if (v === undefined) delete state[k];
      else state[k] = v;
    }
    emit();
  }

  function finishPick(profile) {
    if (state.screen !== 'opening_profile' || !state.profile || state.profile.id !== profile.id) return;
    if (profile.id === FAKE_FAILING_PROFILE_ID) {
      const code = nextErrorCode();
      retryTarget = { type: 'profile', id: profile.id };
      setScreen('error', { error: { code, retry: true } });
      return;
    }
    setScreen('games', { game: undefined, error: undefined });
  }

  function startPick(profileId) {
    const profile = state.profiles.find((p) => p.id === profileId);
    if (!profile) return;
    clearTimer();
    retryTarget = { type: 'profile', id: profileId };
    setScreen('opening_profile', {
      profile: { id: profile.id, name: profile.name, ...(profile.image ? { image: profile.image } : {}) },
      game: undefined,
      error: undefined,
    });
    arm(() => finishPick(profile), FAKE_TRANSITIONS.openingProfileMs);
  }

  function finishLaunch(game) {
    if (state.screen !== 'opening_game' || !state.game || state.game.key !== game.key) return;
    setScreen('playing', { game: activeGame(game, 'running') });
  }

  function startLaunch(key) {
    const game = state.games.find((g) => g.key === key);
    if (!game) return;
    clearTimer();
    retryTarget = { type: 'launch', key };
    const first = FAKE_OPENING_STAGES[0];
    setScreen('opening_game', {
      game: activeGame(game, 'opening', { stage: first.stage, progress: first.progress }),
      error: undefined,
    });
    let index = 0;
    const step = Math.max(
      1,
      Math.floor(FAKE_TRANSITIONS.openingGameMs / FAKE_OPENING_STAGES.length),
    );
    const tick = () => {
      if (state.screen !== 'opening_game' || !state.game) return;
      index += 1;
      if (index < FAKE_OPENING_STAGES.length) {
        const item = FAKE_OPENING_STAGES[index];
        setScreen('opening_game', {
          game: { ...state.game, stage: item.stage, progress: item.progress },
        });
        arm(tick, step);
      } else {
        finishLaunch(game);
      }
    };
    arm(tick, step);
  }

  function startClosing(game, after) {
    clearTimer();
    const total = FAKE_TRANSITIONS.closingGameMs;
    const half = Math.max(1, Math.floor(total / 2));
    setScreen('closing_game', {
      game: { ...game, state: 'closing', stage: 'closing_game' },
    });
    arm(() => {
      if (state.screen !== 'closing_game') return;
      setScreen('closing_game', {
        game: { ...state.game, state: 'closing', stage: 'closing_client' },
      });
      arm(() => {
        if (state.screen === 'closing_game') after();
      }, Math.max(1, total - half));
    }, half);
  }

  function finishCloseGame() {
    if (state.screen !== 'closing_game') return;
    setScreen('games', { game: undefined });
  }

  function finishLeaveProfile() {
    if (state.screen !== 'closing_profile') return;
    clearTimer();
    setScreen('profiles', { profile: undefined, game: undefined, error: undefined });
  }

  function leaveProfile() {
    if (state.screen === 'games') {
      clearTimer();
      setScreen('closing_profile');
      arm(finishLeaveProfile, FAKE_TRANSITIONS.closingProfileMs);
      return;
    }
    if ((state.screen === 'menu' || state.screen === 'playing') && state.game) {
      startClosing(state.game, () => {
        if (state.screen !== 'closing_game') return;
        setScreen('closing_profile', { game: undefined });
        arm(finishLeaveProfile, FAKE_TRANSITIONS.closingProfileMs);
      });
    }
  }

  function send(action, arg) {
    switch (action) {
      case 'pick_profile': {
        if (state.screen !== 'profiles') return;
        const profile = state.profiles.find((p) => p.id === arg);
        if (!profile) return;
        if (profile.status === 'in_use') {
          retryTarget = null;
          setScreen('error', { error: { code: 'profile_in_use', retry: false } });
          return;
        }
        if (profile.status === 'unavailable') {
          retryTarget = null;
          setScreen('error', { error: { code: 'profile_unavailable', retry: false } });
          return;
        }
        startPick(arg);
        return;
      }
      case 'cancel_opening': {
        if (state.screen === 'opening_game') {
          clearTimer();
          retryTarget = null;
          if (state.game) {
            startClosing(state.game, () =>
              setScreen('games', { game: undefined, error: undefined }),
            );
          } else {
            setScreen('games', { game: undefined, error: undefined });
          }
        }
        return;
      }
      case 'launch': {
        if (state.screen !== 'games') return;
        if (!state.games.some((g) => g.key === arg)) {
          retryTarget = { type: 'launch', key: arg };
          setScreen('error', { error: { code: 'game_not_found', retry: false } });
          return;
        }
        startLaunch(arg);
        return;
      }
      case 'open_menu': {
        if (state.screen === 'playing' && state.game?.state === 'running') {
          setScreen('menu');
        }
        return;
      }
      case 'show_source': {
        if (state.screen === 'playing' && state.game?.waiting) {
          const { waiting: _waiting, ...game } = state.game;
          setScreen('playing', { game });
        }
        return;
      }
      case 'resume_game': {
        if (state.screen === 'menu' && state.game) {
          setScreen('playing', { game: { ...state.game, state: 'running' } });
        }
        return;
      }
      case 'close_game': {
        if ((state.screen !== 'menu' && state.screen !== 'playing') || !state.game) return;
        clearTimer();
        retryTarget = null;
        startClosing(state.game, finishCloseGame);
        return;
      }
      case 'leave_profile': {
        leaveProfile();
        return;
      }
      case 'retry': {
        if (state.screen !== 'error' || !state.error?.retry || !retryTarget) return;
        const target = retryTarget;
        if (target.type === 'profile') startPick(target.id);
        else if (target.type === 'launch') startLaunch(target.key);
        return;
      }
      case 'dismiss_error': {
        if (state.screen !== 'error') return;
        clearTimer();
        const target = retryTarget;
        retryTarget = null;
        if (target?.type === 'profile' || !state.profile) {
          setScreen('profiles', { profile: undefined, game: undefined, error: undefined });
        } else {
          setScreen('games', { game: undefined, error: undefined });
        }
        return;
      }
      default:
        return;
    }
  }

  const KEY_MAP = {
    ArrowLeft: 'left',
    ArrowRight: 'right',
    ArrowUp: 'up',
    ArrowDown: 'down',
    Enter: 'accept',
    ' ': 'accept',
    Escape: 'back',
    PageUp: 'prev',
    PageDown: 'next',
    m: 'menu',
    M: 'menu',
  };

  function emitInput(name) {
    for (const cb of [...inputCallbacks]) cb(name);
  }

  function onKeyDown(event) {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const name = KEY_MAP[event.key];
    if (!name) return;
    event.preventDefault();
    emitInput(name);
    if (name === 'menu' && state.game && state.game.state === 'running') {
      if (state.screen === 'playing') setScreen('menu');
      else if (state.screen === 'menu') setScreen('playing');
    }
  }

  if (win && typeof win.addEventListener === 'function') {
    win.addEventListener('keydown', onKeyDown);
  }

  // Debug scenarios select a screen directly (used by the layout check and manual review).
  const requested = scenario.screen;
  if (requested) {
    const free = scenario.free;
    state.screen = requested;
    if (['opening_profile', 'games', 'opening_game', 'playing', 'menu', 'closing_game'].includes(requested)) {
      if (free) state.profile = { ...free };
    }
    if (requested === 'closing_profile' && free) state.profile = { ...free };
    if (['opening_game', 'closing_game'].includes(requested) && scenario.firstGame) {
      const game = activeGame(
        scenario.firstGame,
        requested === 'opening_game' ? 'opening' : 'closing',
      );
      if (scenario.stage) game.stage = scenario.stage;
      if (scenario.progress !== null) game.progress = scenario.progress;
      state.game = game;
    }
    if (['playing', 'menu'].includes(requested) && scenario.firstGame) {
      state.game = activeGame(scenario.firstGame, 'running', {
        ...(requested === 'playing' && scenario.waiting ? { waiting: true } : {}),
        ...(requested === 'playing' && scenario.sourceWindow ? { source_window: true } : {}),
      });
    }
    if (requested === 'error') {
      const params = parseQuery(query);
      const code = scenario.code || 'profile_home_missing';
      retryTarget = { type: 'profile', id: free?.id || 'alex' };
      state.error = { code, retry: scenario.retry };
      if (params.get('profile') === '1' && free) state.profile = { ...free };
    }
  } else if (scenario.screen === null) {
    state.screen = 'loading';
    aimLoad();
  } else {
    state.screen = 'loading';
  }

  function aimLoad() {
    arm(() => {
      if (state.screen === 'loading') setScreen('profiles');
    }, FAKE_TRANSITIONS.loadingMs);
  }

  const api = {
    onState(cb) {
      stateCallbacks.add(cb);
      cb(snapshot());
      return () => stateCallbacks.delete(cb);
    },
    onInput(cb) {
      inputCallbacks.add(cb);
      return () => inputCallbacks.delete(cb);
    },
    send,
    dispose() {
      clearTimer();
      if (win && typeof win.removeEventListener === 'function') {
        win.removeEventListener('keydown', onKeyDown);
      }
      stateCallbacks.clear();
      inputCallbacks.clear();
    },
    debugEmitInput(name) {
      emitInput(name);
    },
    debugEmitState(patch) {
      Object.assign(state, patch);
      emit();
    },
  };
  return api;
}

// The dev/test singleton is created only when this module is bundled, which never
// happens in the production build.
const defaultFake = createFakeBridge();

export const onState = (cb) => defaultFake.onState(cb);
export const onInput = (cb) => defaultFake.onInput(cb);
export const send = (action, arg) => defaultFake.send(action, arg);
