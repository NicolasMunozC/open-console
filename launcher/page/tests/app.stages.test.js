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

const GAMES = [
  sampleGame({ key: 'steam:1', name: 'LEGO Worlds', source: 'Steam' }),
  sampleGame({ key: 'steam:2', name: 'Portal 2', source: 'Steam' }),
];

function openingState(gameOver = {}, over = {}) {
  return baseState({
    screen: 'opening_game',
    profile: sampleProfile(),
    games: GAMES,
    game: { key: 'steam:1', name: 'LEGO Worlds', state: 'opening', client: 'Steam', ...gameOver },
    ...over,
  });
}

function closingState(gameOver = {}, over = {}) {
  return baseState({
    screen: 'closing_game',
    profile: sampleProfile(),
    games: GAMES,
    game: { key: 'steam:1', name: 'LEGO Worlds', state: 'closing', client: 'Steam', ...gameOver },
    ...over,
  });
}

describe('T11 stage text and progress on opening', () => {
  it('shows each source stage text in place of elapsed seconds and keeps the options', async () => {
    vi.useFakeTimers({ now: 1000000 });
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    const expected = [
      ['starting_client', 'Abriendo Steam'],
      ['updating_client', 'Actualizando Steam'],
      ['signing_in', 'Iniciando sesión'],
      ['syncing', 'Sincronizando tu partida'],
      ['installing', 'Instalando lo necesario'],
      ['preparing_graphics', 'Preparando los gráficos'],
      ['preparing_prefix', 'Preparando el juego por primera vez…'],
      ['launching', 'Abriendo el juego'],
    ];
    for (const [stage, label] of expected) {
      await h.push(openingState({ stage }));
      const line = h.target.querySelector('[data-opening-stage]');
      expect(line, stage).toBeTruthy();
      expect(text(line)).toBe(label);
      expect(text(h.target)).not.toMatch(/Lleva \d+ s/);
      expect(h.target.querySelector('[data-opening-cancel]')).toBeTruthy();
      expect(h.target.querySelector('[data-opening-source]')).toBeTruthy();
    }
    await h.push(openingState({ stage: 'preparing_graphics' }));
    expect(text(h.target.querySelector('[data-stage-hint]'))).toMatch(/primera vez|controladores/i);

    await h.push(openingState({ stage: 'starting_client' }, { locale: 'en' }));
    expect(text(h.target.querySelector('[data-opening-stage]'))).toBe('Opening Steam');
    await h.push(openingState({ stage: 'preparing_graphics' }, { locale: 'en' }));
    expect(text(h.target.querySelector('[data-opening-stage]'))).toBe('Preparing graphics');
    expect(text(h.target.querySelector('[data-stage-hint]'))).toMatch(/first time|driver/i);
    await h.push(openingState({ stage: 'preparing_prefix' }, { locale: 'en' }));
    expect(text(h.target.querySelector('[data-opening-stage]'))).toBe(
      'Preparing the game for the first time…',
    );
  });

  it('shows progress as a percentage and a bar, and ignores invalid progress', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(openingState({ stage: 'launching', progress: 40 }));
    expect(text(h.target.querySelector('[data-opening-progress]'))).toMatch(/40\s*%/);
    const fill = h.target.querySelector('.bar > i');
    expect(fill.style.width).toBe('40%');

    await h.push(openingState({ stage: 'launching', progress: 100 }));
    expect(text(h.target.querySelector('[data-opening-progress]'))).toMatch(/100\s*%/);
    expect(h.target.querySelector('.bar > i').style.width).toBe('100%');

    for (const progress of [undefined, null, 101, -1, 42.5, '40']) {
      await h.push(openingState({ stage: 'launching', progress }));
      expect(h.target.querySelector('[data-opening-progress]'), String(progress)).toBeNull();
    }
  });

  it('uses neutral text without stage or client and never names Steam', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(openingState({ stage: undefined, progress: 40 }));
    const neutral = text(h.target.querySelector('[data-opening-stage]'));
    expect(neutral.length).toBeGreaterThan(4);
    expect(neutral).not.toMatch(/steam|Lleva \d+ s/i);
    expect(text(h.target)).not.toMatch(/Lleva \d+ s/);
    expect(h.target.querySelector('[data-opening-cancel]')).toBeTruthy();
    expect(h.target.querySelector('[data-opening-source]')).toBeTruthy();

    for (const stage of ['starting_client', 'updating_client', 'closing_client']) {
      await h.push(openingState({ stage, client: undefined }));
      const line = text(h.target.querySelector('[data-opening-stage]'));
      expect(line.length, stage).toBeGreaterThan(3);
      expect(line, stage).not.toMatch(/steam/i);
    }
  });

  it('follows the last stage even when it repeats or goes backwards', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(openingState({ stage: 'signing_in' }));
    expect(text(h.target.querySelector('[data-opening-stage]'))).toBe('Iniciando sesión');
    await h.push(openingState({ stage: 'starting_client' }));
    expect(text(h.target.querySelector('[data-opening-stage]'))).toBe('Abriendo Steam');
    await h.push(openingState({ stage: 'starting_client' }));
    expect(text(h.target.querySelector('[data-opening-stage]'))).toBe('Abriendo Steam');
    await h.push(openingState({ stage: 'installing' }));
    expect(text(h.target.querySelector('[data-opening-stage]'))).toBe('Instalando lo necesario');
  });
});

describe('T11 closing screen and natural end', () => {
  it('shows closing the game then closing the client with a truthful saving hint, then returns', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(closingState({ stage: 'closing_game' }));
    expect(text(h.target.querySelector('[data-closing-stage]'))).toBe('Cerrando el juego');
    await h.push(closingState({ stage: 'closing_client' }));
    expect(text(h.target.querySelector('[data-closing-stage]'))).toBe('Cerrando Steam');
    const hint = text(h.target.querySelector('[data-stage-hint]'));
    expect(hint).toMatch(/guardar|cerrando/i);
    expect(hint).not.toMatch(/nube|cloud/i);
    await h.push(closingState({ stage: 'closing_client' }, { locale: 'en' }));
    expect(text(h.target.querySelector('[data-closing-stage]'))).toBe('Closing Steam');
    expect(text(h.target.querySelector('[data-stage-hint]'))).toMatch(/saving|closing/i);
    expect(text(h.target.querySelector('[data-stage-hint]'))).not.toMatch(/cloud/i);

    // No client name data means neutral text, never the word Steam.
    await h.push(closingState({ stage: 'closing_client', client: undefined }));
    expect(text(h.target.querySelector('[data-closing-stage]'))).not.toMatch(/steam/i);
    expect(text(h.target.querySelector('[data-closing-stage]'))).toMatch(/Cerrando/);
  });

  it('keeps a natural closing screen inert and returns to the same selected game', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(baseState({ screen: 'games', profile: sampleProfile(), games: GAMES }));
    await h.input('right');
    expect(document.activeElement?.getAttribute('data-game-key')).toBe('steam:2');

    await h.push(closingState({ stage: 'closing_client', state: 'closing' }));
    expect(h.target.querySelector('[data-screen]')?.getAttribute('data-screen')).toBe('closing_game');
    expect(h.target.querySelector('[data-waiting]')).toBeNull();
    expect(text(h.target)).toContain('Cerrando Steam');
    await h.input('accept');
    await h.input('back');
    await h.input('menu');
    expect(bridge.actions).toEqual([]);

    await h.push(
      baseState({
        screen: 'games',
        profile: sampleProfile(),
        games: GAMES,
        game: undefined,
      }),
    );
    expect(h.target.querySelector('[data-screen]')?.getAttribute('data-screen')).toBe('games');
    expect(document.activeElement?.getAttribute('data-game-key')).toBe('steam:2');
  });

  it('keeps the old closing screen working without a stage', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(closingState({ stage: undefined, client: undefined }));
    expect(text(h.target)).toContain('Cerrando LEGO Worlds');
    expect(h.target.querySelector('[data-closing-stage]')).toBeNull();
  });
});
