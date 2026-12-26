import { describe, it, expect, afterEach, vi } from 'vitest';
import { baseState, makeManualBridge, mountApp, sampleGame, sampleProfile, text } from './helpers.js';

let cleanup = [];
afterEach(async () => {
  vi.useRealTimers();
  for (const c of cleanup.reverse()) await c();
  cleanup = [];
  document.body.innerHTML = '';
});

async function boot(bridge) {
  const h = await mountApp(bridge);
  cleanup.push(h.destroy);
  return h;
}

function profilesState(over = {}) {
  return baseState({
    screen: 'profiles',
    profiles: [
      sampleProfile({ id: 'alex', name: 'Alex', status: 'free' }),
      sampleProfile({ id: 'bea', name: 'Bea', status: 'in_use', where: 'TV comedor' }),
      sampleProfile({ id: 'ciro', name: 'Ciro', status: 'unavailable' }),
    ],
    ...over,
  });
}

function gamesState(over = {}) {
  const games = [
    sampleGame({ key: 'steam:1', name: 'LEGO Worlds', source: 'Steam' }),
    sampleGame({
      key: 'gog:2',
      name: 'Hollow Knight',
      source: 'GOG',
      description: 'Baja a un reino subterráneo.',
      genres: ['Acción'],
      developer: 'Team Cherry',
    }),
  ];
  return baseState({
    screen: 'games',
    profile: sampleProfile(),
    games,
    ...over,
  });
}

describe('launcher page flow', () => {
  it('renders loading at first paint before any state arrives', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    expect(h.target.querySelector('[data-screen]')?.getAttribute('data-screen')).toBe('loading');
    expect(text(h.target)).toMatch(/Cargando/);
  });

  it('shows profiles, blocks in-use and unavailable ones, and picks a free one', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(profilesState());
    expect(text(h.target)).toContain('¿Quién juega?');
    const items = h.target.querySelectorAll('[data-profile-id]');
    expect(items).toHaveLength(3);
    expect(text(items[1])).toContain('En uso en TV comedor');
    expect(text(items[2])).toContain('No disponible');

    // initial focus is on Alex (free)
    expect(document.activeElement?.getAttribute('data-profile-id')).toBe('alex');

    await h.input('right');
    expect(document.activeElement?.getAttribute('data-profile-id')).toBe('bea');
    await h.input('accept');
    expect(bridge.actions).toEqual([]);
    expect(text(h.target)).toContain('Bea está en uso en TV comedor');
    expect(text(h.target)).toMatch(/Elige otro perfil/);

    await h.input('right');
    expect(document.activeElement?.getAttribute('data-profile-id')).toBe('ciro');
    await h.input('accept');
    expect(bridge.actions).toEqual([]);
    expect(text(h.target)).toContain('Ciro no está disponible');

    await h.input('right');
    expect(document.activeElement?.getAttribute('data-profile-id')).toBe('alex');
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'pick_profile', arg: 'alex' }]);
  });

  it('keeps focus on the same profile id when the list changes order or shrinks', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(profilesState());
    await h.input('right');
    expect(document.activeElement?.getAttribute('data-profile-id')).toBe('bea');

    await h.push(
      profilesState({
        profiles: [
          sampleProfile({ id: 'ciro', name: 'Ciro', status: 'unavailable' }),
          sampleProfile({ id: 'alex', name: 'Alex', status: 'free' }),
          sampleProfile({ id: 'bea', name: 'Bea', status: 'in_use', where: 'TV comedor' }),
        ],
      }),
    );
    expect(document.activeElement?.getAttribute('data-profile-id')).toBe('bea');

    await h.push(
      profilesState({
        profiles: [sampleProfile({ id: 'ciro', name: 'Ciro', status: 'unavailable' })],
      }),
    );
    expect(document.activeElement?.getAttribute('data-profile-id')).toBe('ciro');
  });

  it('shows the focused game details, source label and no separate play button', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    const state = gamesState({
      games: [
        sampleGame({
          key: 'steam:1',
          name: 'LEGO Worlds',
          source: 'Steam',
          description: 'Explora mundos de piezas.',
          genres: ['Aventura', 'Construcción'],
          developer: 'TT Games',
        }),
        sampleGame({ key: 'gog:2', name: 'Hollow Knight', source: 'GOG' }),
      ],
    });
    await h.push(state);
    expect(text(h.target)).toContain('LEGO Worlds');
    expect(text(h.target)).toContain('Explora mundos de piezas.');
    expect(text(h.target)).toContain('Aventura');
    expect(text(h.target)).toContain('TT Games');
    expect(text(h.target.querySelector('.gmeta'))).toContain('Steam');
    expect(text(h.target.querySelector('.hints'))).toContain('Jugar');
    expect(h.target.querySelector('.ginfo button')).toBeNull();

    await h.input('right');
    expect(text(h.target.querySelector('.ginfo'))).toContain('Hollow Knight');
    expect(text(h.target.querySelector('.gmeta'))).toContain('GOG');

    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'launch', arg: 'gog:2' }]);
  });

  it('keeps focus on the same game key when the list changes and clamps when it shrinks', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(gamesState());
    await h.input('right');
    expect(document.activeElement?.getAttribute('data-game-key')).toBe('gog:2');

    await h.push(
      gamesState({
        games: [
          sampleGame({ key: 'gog:2', name: 'Hollow Knight', source: 'GOG' }),
          sampleGame({ key: 'steam:1', name: 'LEGO Worlds', source: 'Steam' }),
        ],
      }),
    );
    expect(document.activeElement?.getAttribute('data-game-key')).toBe('gog:2');

    await h.push(
      gamesState({
        games: [sampleGame({ key: 'steam:1', name: 'LEGO Worlds', source: 'Steam' })],
      }),
    );
    expect(document.activeElement?.getAttribute('data-game-key')).toBe('steam:1');
  });

  it('virtualizes a hundred games and reaches the last one quickly', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    const games = Array.from({ length: 100 }, (_, i) =>
      sampleGame({
        key: `manual:${i}`,
        name: `Juego ${i}`,
        source: i % 2 ? 'Steam' : 'Añadido a mano',
      }),
    );
    await h.push(gamesState({ games }));
    expect(h.target.querySelectorAll('[data-game-key]').length).toBeLessThan(30);
    expect(h.target.querySelectorAll('img').length).toBeLessThan(30);

    for (let i = 0; i < 99; i++) await h.input('right');
    expect(document.activeElement?.getAttribute('data-game-key')).toBe('manual:99');
    expect(h.target.querySelectorAll('[data-game-key]').length).toBeLessThan(30);
    expect(text(h.target.querySelector('.cue'))).toContain('100 de 100');
  });

  it('jumps pages with prev/next in games and profiles', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    const games = Array.from({ length: 12 }, (_, i) =>
      sampleGame({ key: `s:${i}`, name: `Juego ${i}`, source: 'Steam' }),
    );
    await h.push(gamesState({ games }));
    await h.input('next');
    expect(document.activeElement?.getAttribute('data-game-key')).toBe('s:4');
    await h.input('next');
    expect(document.activeElement?.getAttribute('data-game-key')).toBe('s:8');
    await h.input('prev');
    expect(document.activeElement?.getAttribute('data-game-key')).toBe('s:4');
  });

  it('shows empty profiles, empty games, no pad and reconnecting without blocking playing', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(profilesState({ profiles: [] }));
    expect(text(h.target)).toMatch(/No hay perfiles/);
    expect(h.target.querySelectorAll('[data-profile-id]')).toHaveLength(0);

    await h.push(gamesState({ games: [] }));
    expect(text(h.target)).toMatch(/No hay juegos instalados/);
    expect(h.target.querySelector('[data-game-key]')).toBeNull();
    await h.input('back');
    expect(bridge.actions).toEqual([{ action: 'leave_profile' }]);
    bridge.clearActions();

    await h.push(
      gamesState({
        screen: 'playing',
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'running' },
        connection: 'reconnecting',
        pad: { connected: false },
      }),
    );
    expect(h.target.querySelector('[data-screen]')?.getAttribute('data-screen')).toBe('playing');
    expect(text(h.target)).toMatch(/Sin conexión con la consola/);
    expect(text(h.target)).toMatch(/Sin mando conectado/);
    expect(text(h.target)).toMatch(/LEGO Worlds/);
  });

  it('shows opening, closing, loading and error screens with their actions', async () => {
    vi.useFakeTimers({ now: 1000000 });
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      baseState({
        screen: 'opening_profile',
        profile: sampleProfile({ id: 'alex', name: 'Alex' }),
        profiles: [sampleProfile()],
      }),
    );
    expect(text(h.target)).toContain('Preparando el perfil de Alex');
    expect(text(h.target)).toContain('Puede tardar un poco la primera vez');
    expect(text(h.target)).not.toMatch(/minuto/i);
    expect(h.target.querySelector('[data-opening-cancel]')).toBeNull();
    await h.input('accept');
    await h.input('back');
    expect(bridge.actions).toEqual([]);

    await h.push(
      gamesState({
        screen: 'opening_game',
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'opening' },
      }),
    );
    expect(text(h.target)).toContain('Abriendo LEGO Worlds');
    expect(text(h.target)).not.toMatch(/minuto/i);
    expect(document.activeElement?.hasAttribute('data-opening-source')).toBe(true);
    await h.input('back');
    expect(bridge.actions).toEqual([]);
    vi.advanceTimersByTime(2500);
    await h.input('back');
    expect(bridge.actions).toEqual([{ action: 'cancel_opening' }]);
    bridge.clearActions();

    await h.push(gamesState({ screen: 'closing_game', game: { key: 'steam:1', name: 'LEGO Worlds', state: 'closing' } }));
    expect(text(h.target)).toContain('Cerrando LEGO Worlds');

    await h.push(gamesState({ screen: 'closing_profile' }));
    expect(text(h.target)).toContain('Cerrando el perfil');

    await h.push(baseState({ screen: 'loading' }));
    expect(text(h.target)).toContain('Cargando');
  });

  it('maps error codes to readable text, never raw codes, and handles retry and dismiss', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      baseState({
        screen: 'error',
        profiles: [sampleProfile()],
        error: { code: 'profile_home_missing', retry: true },
      }),
    );
    expect(text(h.target)).not.toContain('profile_home_missing');
    expect(text(h.target)).toMatch(/No se encontró el perfil/);
    const buttons = h.target.querySelectorAll('.btn');
    expect(buttons.length).toBe(2);
    expect(document.activeElement).toBe(buttons[0]);
    expect(text(buttons[0])).toBe('Reintentar');
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'retry' }]);
    bridge.clearActions();

    await h.input('right');
    expect(document.activeElement).toBe(buttons[1]);
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'dismiss_error' }]);
    bridge.clearActions();

    await h.push(
      baseState({
        screen: 'error',
        profiles: [sampleProfile()],
        error: { code: 'unknown_xyz', retry: false },
      }),
    );
    expect(text(h.target)).not.toContain('unknown_xyz');
    expect(text(h.target)).toMatch(/Algo no salió como esperaba/);
    const retryLess = h.target.querySelectorAll('.btn');
    expect(retryLess.length).toBe(1);
    expect(document.activeElement).toBe(retryLess[0]);
    await h.input('back');
    expect(bridge.actions).toEqual([{ action: 'dismiss_error' }]);
    bridge.clearActions();

    // error during a game keeps the profile and labels the dismiss action accordingly
    await h.push(
      gamesState({
        screen: 'error',
        error: { code: 'game_not_found', retry: true },
        game: undefined,
      }),
    );
    expect(text(h.target)).toContain('Volver a los juegos');

    await h.push(
      baseState({
        screen: 'error',
        profiles: [sampleProfile()],
        error: { code: 'game_failed', retry: true },
      }),
    );
    const failedText = text(h.target);
    expect(failedText).toMatch(/No se pudo abrir el juego/);
    expect(failedText).toMatch(/Inténtalo de nuevo en un momento/);
    expect(failedText).not.toMatch(/steam|library|\//i);
    expect(text(h.target.querySelector('[data-error-action="retry"]'))).toBe('Reintentar');
  });

  it('ignores the pad menu input (the logic owns playing/menu) and confirms leaving a running game', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      gamesState({
        screen: 'menu',
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'running' },
      }),
    );
    await h.input('menu');
    expect(bridge.actions).toEqual([]);
    expect(h.target.querySelector('[data-screen]')?.getAttribute('data-screen')).toBe('menu');
    await h.input('down');
    await h.input('down');
    await h.input('accept');
    const panel = h.target.querySelector('[data-dialog-panel="confirmSwitch"]');
    expect(panel).toBeTruthy();
    await h.input('right');
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'leave_profile' }]);
  });

  it('uses English strings from locale and falls back to English for unknown locales', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(profilesState({ locale: 'en' }));
    expect(text(h.target)).toContain('Who is playing?');
    await h.push(profilesState({ locale: 'fr-FR' }));
    expect(text(h.target)).toContain('Who is playing?');
    await h.push(profilesState({ locale: 'es-AR' }));
    expect(text(h.target)).toContain('¿Quién juega?');
  });
});

describe('T6f opening game source view', () => {
  it('offers Ver qué está pasando as the default focus and navigates with the pad', async () => {
    vi.useFakeTimers({ now: 1000000 });
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      gamesState({
        screen: 'opening_game',
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'opening' },
      }),
    );
    const cancel = h.target.querySelector('[data-opening-cancel]');
    const source = h.target.querySelector('[data-opening-source]');
    expect(cancel).toBeTruthy();
    expect(source).toBeTruthy();
    expect(text(source)).toBe('Ver qué está pasando');
    expect(document.activeElement).toBe(source);
    expect(text(h.target.querySelector('.hints'))).toContain('Ver qué está pasando');
    // A/B are ignored during the first 2.5 s after the screen appears.
    await h.input('accept');
    await h.input('back');
    expect(bridge.actions).toEqual([]);
    vi.advanceTimersByTime(2500);
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'show_source' }]);
    bridge.clearActions();
    await h.input('left');
    expect(document.activeElement).toBe(cancel);
    expect(text(h.target.querySelector('.hints'))).toContain('Volver a los juegos');
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'cancel_opening' }]);
    bridge.clearActions();
    await h.input('back');
    expect(bridge.actions).toEqual([{ action: 'cancel_opening' }]);
  });

  it('ignores a repeated A for 2.5 s and never cancels an opening by accident', async () => {
    vi.useFakeTimers({ now: 1000000 });
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      gamesState({
        screen: 'opening_game',
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'opening' },
      }),
    );
    // 1.6 s after the launching press (the phone bug): a repeated A is ignored.
    vi.advanceTimersByTime(1600);
    await h.input('accept');
    await h.input('accept');
    await h.input('back');
    expect(bridge.actions).toEqual([]);
    // Moving focus to cancel early still needs the guard to elapse.
    await h.input('left');
    expect(document.activeElement?.hasAttribute('data-opening-cancel')).toBe(true);
    await h.input('accept');
    expect(bridge.actions).toEqual([]);
    vi.advanceTimersByTime(899);
    await h.input('accept');
    expect(bridge.actions).toEqual([]);
    vi.advanceTimersByTime(1);
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'cancel_opening' }]);
    bridge.clearActions();
    // A new opening screen starts a fresh guard and the harmless default.
    await h.push(
      gamesState({
        screen: 'games',
        game: undefined,
      }),
    );
    await h.push(
      gamesState({
        screen: 'opening_game',
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'opening' },
      }),
    );
    expect(document.activeElement?.hasAttribute('data-opening-source')).toBe(true);
    await h.input('accept');
    expect(bridge.actions).toEqual([]);
    vi.advanceTimersByTime(2500);
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'show_source' }]);
  });

  it('shows that the game needs an answer without naming any source', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      gamesState({
        screen: 'opening_game',
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'opening', attention: true },
      }),
    );
    expect(text(h.target)).toContain('necesita una respuesta');
    expect(text(h.target)).not.toMatch(/steam/i);
    await h.push(
      gamesState({
        locale: 'en',
        screen: 'opening_game',
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'opening', attention: true },
      }),
    );
    expect(text(h.target)).toMatch(/needs an answer/i);
    expect(text(h.target)).not.toMatch(/steam/i);
    expect(text(h.target.querySelector('[data-opening-source]'))).toBe('See what’s happening');
  });
});

describe('T6f waiting view for a running game without a window', () => {
  function waitingState(over = {}) {
    return gamesState({
      screen: 'playing',
      game: {
        key: 'steam:1',
        name: 'LEGO Worlds',
        state: 'running',
        waiting: true,
        source_window: true,
      },
      ...over,
    });
  }

  it('shows truthful copy, focuses the source view, offers a visible menu and never cancels', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(waitingState());
    const waiting = h.target.querySelector('[data-waiting]');
    expect(waiting).toBeTruthy();
    expect(text(waiting)).toMatch(/LEGO Worlds/);
    expect(text(waiting)).toMatch(/en marcha|ya está abierto/i);
    expect(text(waiting)).toMatch(/ventana/i);
    expect(text(waiting)).not.toMatch(/Se abrirá solo/);
    expect(text(waiting)).not.toMatch(/Volver a los juegos/);
    const source = h.target.querySelector('[data-waiting-source]');
    const menu = h.target.querySelector('[data-waiting-menu]');
    expect(source).toBeTruthy();
    expect(menu).toBeTruthy();
    expect(text(menu)).toMatch(/menú/i);
    expect(document.activeElement).toBe(source);

    // B never closes or cancels a running game.
    await h.input('back');
    expect(bridge.actions).toEqual([]);
    // A on the focused option shows the already existing window.
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'show_source' }]);
    bridge.clearActions();
    // The visible menu option is reachable with the pad.
    await h.input('right');
    expect(document.activeElement).toBe(menu);
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'open_menu' }]);
    bridge.clearActions();
    await h.input('back');
    expect(bridge.actions).toEqual([]);
    // The chord itself stays logic-owned and is ignored by the page.
    await h.input('menu');
    expect(bridge.actions).toEqual([]);
  });

  it('focuses the visible menu option when there is no window to show', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      waitingState({
        game: {
          key: 'steam:1',
          name: 'LEGO Worlds',
          state: 'running',
          waiting: true,
        },
      }),
    );
    expect(h.target.querySelector('[data-waiting]')).toBeTruthy();
    expect(h.target.querySelector('[data-waiting-source]')).toBeNull();
    const menu = h.target.querySelector('[data-waiting-menu]');
    expect(menu).toBeTruthy();
    expect(document.activeElement).toBe(menu);
    await h.input('back');
    expect(bridge.actions).toEqual([]);
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'open_menu' }]);
    expect(bridge.actions).not.toContainEqual({ action: 'close_game' });
    expect(bridge.actions).not.toContainEqual({ action: 'cancel_opening' });
  });

  it('uses English waiting copy and does not promise the old opening text', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      waitingState({
        locale: 'en',
        game: {
          key: 'steam:1',
          name: 'LEGO Worlds',
          state: 'running',
          waiting: true,
          source_window: true,
        },
      }),
    );
    const waiting = h.target.querySelector('[data-waiting]');
    expect(text(waiting)).toMatch(/running/i);
    expect(text(waiting)).toMatch(/window/i);
    expect(text(waiting)).not.toMatch(/It will open by itself/i);
    expect(text(h.target.querySelector('[data-waiting-menu]'))).toMatch(/menu/i);
  });

  it('never sends a close, cancel or leave action from A/B-only sequences', async () => {
    const starts = [
      waitingState(),
      waitingState({
        game: {
          key: 'steam:1',
          name: 'LEGO Worlds',
          state: 'running',
          waiting: true,
        },
      }),
      gamesState({
        screen: 'menu',
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'running' },
      }),
    ];
    const sequences = [['accept'], ['back'], ['accept', 'accept'], ['accept', 'back'], ['back', 'accept'], ['back', 'back'], ['accept', 'back', 'accept']];
    for (const start of starts) {
      for (const seq of sequences) {
        const bridge = makeManualBridge();
        const h = await boot(bridge);
        await h.push(start);
        for (const name of seq) await h.input(name);
        for (const action of bridge.actions) {
          expect(
            ['close_game', 'cancel_opening', 'leave_profile'].includes(action.action),
            `${JSON.stringify(seq)} from ${start.screen} sent ${JSON.stringify(action)}`,
          ).toBe(false);
        }
        await h.destroy();
      }
    }
  });

  it('keeps the normal playing screen when the game window is in front', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      gamesState({
        screen: 'playing',
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'running' },
      }),
    );
    expect(h.target.querySelector('[data-waiting]')).toBeNull();
    expect(text(h.target)).toContain('LEGO Worlds está abierto');
  });
});
