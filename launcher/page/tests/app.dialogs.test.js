import { describe, it, expect, afterEach } from 'vitest';
import { baseState, makeManualBridge, mountApp, sampleGame, sampleProfile, text } from './helpers.js';

let cleanup = [];
afterEach(async () => {
  for (const c of cleanup.reverse()) await c();
  cleanup = [];
  document.body.innerHTML = '';
});

async function boot(bridge) {
  const h = await mountApp(bridge);
  cleanup.push(h.destroy);
  return h;
}

function menuState(over = {}) {
  return baseState({
    screen: 'menu',
    profile: sampleProfile({ id: 'alex', name: 'Alex' }),
    games: [
      sampleGame({ key: 'steam:1', name: 'LEGO Worlds' }),
      sampleGame({ key: 'gog:2', name: 'Hollow Knight', source: 'GOG' }),
    ],
    game: { key: 'steam:1', name: 'LEGO Worlds', state: 'running' },
    ...over,
  });
}

describe('menu, confirmations and dialogs', () => {
  it('navigates the in-game menu and resumes the game', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(menuState());
    const items = () => h.target.querySelectorAll('[data-menu-item]');
    expect(items()).toHaveLength(3);
    expect(document.activeElement?.getAttribute('data-menu-item')).toBe('continue');

    await h.input('down');
    expect(document.activeElement?.getAttribute('data-menu-item')).toBe('close');
    await h.input('down');
    expect(document.activeElement?.getAttribute('data-menu-item')).toBe('switch');
    await h.input('down');
    expect(document.activeElement?.getAttribute('data-menu-item')).toBe('continue');

    await h.input('back');
    expect(bridge.actions).toEqual([{ action: 'resume_game' }]);
  });

  it('asks before closing a running game with Cancelar focused', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(menuState());
    await h.input('down');
    await h.input('accept');

    const dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('¿Cerrar juego?');
    expect(text(dialog)).toContain('LEGO Worlds');
    const buttons = dialog.querySelectorAll('.btn');
    expect(text(buttons[0])).toBe('Cancelar');
    expect(text(buttons[1])).toMatch(/cerrar juego/i);
    expect(document.activeElement).toBe(buttons[0]);

    // left/right toggles the confirmation buttons
    await h.input('right');
    expect(document.activeElement).toBe(buttons[1]);
    await h.input('left');
    expect(document.activeElement).toBe(buttons[0]);

    // cancel closes the dialog without sending any action
    await h.input('accept');
    expect(h.target.querySelector('[role="dialog"]')).toBeNull();
    expect(bridge.actions).toEqual([]);
    expect(document.activeElement?.getAttribute('data-menu-item')).toBe('close');

    // reopen and confirm
    await h.input('accept');
    const dialog2 = h.target.querySelector('[role="dialog"]');
    await h.input('right');
    expect(document.activeElement).toBe(dialog2.querySelectorAll('.btn')[1]);
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'close_game' }]);
    expect(h.target.querySelector('[role="dialog"]')).toBeNull();
  });

  it('asks before changing profile over a running game with Cancelar focused', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(menuState());
    await h.input('down');
    await h.input('down');
    await h.input('accept');

    const dialog = h.target.querySelector('[role="dialog"]');
    expect(dialog).toBeTruthy();
    expect(text(dialog)).toContain('¿Cambiar de perfil?');
    expect(text(dialog)).toContain('LEGO Worlds');
    const buttons = dialog.querySelectorAll('.btn');
    expect(text(buttons[0])).toBe('Cancelar');
    expect(document.activeElement).toBe(buttons[0]);

    // Escape cancels the dialog and returns focus to the switch item
    await h.input('back');
    expect(h.target.querySelector('[role="dialog"]')).toBeNull();
    expect(bridge.actions).toEqual([]);
    expect(document.activeElement?.getAttribute('data-menu-item')).toBe('switch');

    await h.input('accept');
    const dialog2 = h.target.querySelector('[role="dialog"]');
    await h.input('right');
    expect(document.activeElement).toBe(dialog2.querySelectorAll('.btn')[1]);
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'leave_profile' }]);
  });

  it('does not ask for confirmation to leave a profile with no game open', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      baseState({
        screen: 'games',
        profile: sampleProfile(),
        games: [sampleGame()],
      }),
    );
    await h.input('back');
    expect(h.target.querySelector('[role="dialog"]')).toBeNull();
    expect(bridge.actions).toEqual([{ action: 'leave_profile' }]);
  });

  it('closes a dialog when the state changes while it is open', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(menuState());
    await h.input('down');
    await h.input('accept');
    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();

    // screen changes to closing_game
    await h.push(
      menuState({
        screen: 'closing_game',
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'closing' },
      }),
    );
    expect(h.target.querySelector('[role="dialog"]')).toBeNull();

    // reopen dialog, then the running game changes
    await h.push(menuState());
    await h.input('down');
    await h.input('accept');
    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();
    await h.push(
      menuState({
        game: { key: 'gog:2', name: 'Hollow Knight', state: 'running' },
      }),
    );
    expect(h.target.querySelector('[role="dialog"]')).toBeNull();

    // error arrives while a dialog is open
    await h.input('down');
    await h.input('accept');
    expect(h.target.querySelector('[role="dialog"]')).toBeTruthy();
    await h.push(menuState({ screen: 'error', error: { code: 'internal_error', retry: true } }));
    expect(h.target.querySelector('[role="dialog"]')).toBeNull();
    expect(text(h.target)).toMatch(/Algo no salió/);
  });

  it('shows generated artwork and falls back when images are missing or broken', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      baseState({
        screen: 'games',
        profile: sampleProfile({ id: 'alex', name: 'Alex', image: 'javascript:alert(1)' }),
        games: [
          sampleGame({
            key: 'manual:1',
            name: 'Minecraft',
            source: 'Añadido a mano',
            description: '',
            genres: [],
            developer: '',
            images: {},
          }),
          sampleGame({
            key: 'steam:2',
            name: 'LEGO Worlds',
            images: {
              cover: 'oc-image://cover/1',
              wide: 'oc-image://wide/1',
              logo: 'oc-image://logo/1',
            },
          }),
          sampleGame({
            key: 'steam:3',
            name: 'Broken Game',
            images: {
              cover: 'javascript:alert(1)',
              wide: 'https://evil.example/wide.png',
              logo: 'data:image/svg+xml,%3Csvg%3E%3C/svg%3E',
            },
          }),
        ],
      }),
    );

    // avatar invalid URL falls back to initial with a stable colour variable
    const av = h.target.querySelector('[data-top-avatar]');
    expect(av).toBeTruthy();
    expect(av.querySelector('img')).toBeNull();
    expect(text(av)).toBe('A');
    expect(av.getAttribute('style') || '').toContain('--av');

    // generated tile and backdrop from the name
    expect(h.target.querySelector('.gen-cover')).toBeTruthy();
    expect(text(h.target.querySelector('.gen-cover'))).toContain('M');
    expect(h.target.querySelector('.gen-hero')).toBeTruthy();

    // valid image URLs are used
    await h.input('right');
    const coverImg = h.target.querySelector('.gitem.focused img');
    expect(coverImg).toBeTruthy();
    expect(coverImg.getAttribute('src')).toBe('oc-image://cover/1');
    const heroImg = h.target.querySelector('.hero-layer.on img');
    expect(heroImg).toBeTruthy();
    expect(heroImg.getAttribute('src')).toBe('oc-image://wide/1');
    const logoImg = h.target.querySelector('.gtitle img');
    expect(logoImg).toBeTruthy();

    // broken image falls back to generated art
    await h.input('right');
    expect(h.target.querySelector('.gitem.focused img')).toBeNull();
    expect(h.target.querySelector('.gitem.focused .gen-cover')).toBeTruthy();
    expect(h.target.querySelector('.hero-layer.on img')).toBeNull();
    expect(h.target.querySelector('.hero-layer.on .gen-hero')).toBeTruthy();
    const logo = h.target.querySelector('.gtitle img');
    if (logo) {
      logo.dispatchEvent(new Event('error'));
      await h.sync(() => {});
      expect(h.target.querySelector('.gtitle img')).toBeNull();
    }
    expect(text(h.target.querySelector('.gtitle'))).toContain('Broken Game');
  });

  it('falls back when a valid-looking image fails to load', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      baseState({
        screen: 'games',
        profile: sampleProfile({ id: 'alex', name: 'Alex', image: 'oc-image://avatar/1' }),
        games: [
          sampleGame({
            key: 'steam:1',
            name: 'LEGO Worlds',
            images: { cover: 'oc-image://missing/cover', wide: 'oc-image://missing/wide' },
          }),
        ],
      }),
    );
    const avatarImg = h.target.querySelector('[data-top-avatar] img');
    expect(avatarImg).toBeTruthy();
    await h.sync(() => avatarImg.dispatchEvent(new Event('error')));
    expect(h.target.querySelector('[data-top-avatar] img')).toBeNull();
    expect(text(h.target.querySelector('[data-top-avatar]'))).toBe('A');

    const coverImg = h.target.querySelector('.gitem.focused img');
    await h.sync(() => coverImg.dispatchEvent(new Event('error')));
    expect(h.target.querySelector('.gitem.focused img')).toBeNull();
    expect(h.target.querySelector('.gitem.focused .gen-cover')).toBeTruthy();

    const heroImg = h.target.querySelector('.hero-layer.on img');
    await h.sync(() => heroImg.dispatchEvent(new Event('error')));
    // the cover is still usable: the backdrop is derived from it
    const derivedImg = h.target.querySelector('.hero-layer.on [data-hero-derived] img');
    expect(derivedImg).toBeTruthy();
    await h.sync(() => derivedImg.dispatchEvent(new Event('error')));
    expect(h.target.querySelector('.hero-layer.on img')).toBeNull();
    expect(h.target.querySelector('.hero-layer.on .gen-hero')).toBeTruthy();
  });

  it('treats untrusted state text as text and never as HTML', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    const evil = '<img src=x onerror="window.__pwned=1">';
    await h.push(
      baseState({
        screen: 'games',
        console: { name: evil },
        profile: sampleProfile({ id: 'alex', name: evil }),
        games: [
          sampleGame({
            key: 'x:1',
            name: evil,
            source: evil,
            description: evil,
            genres: [evil],
            developer: evil,
          }),
        ],
      }),
    );
    expect(h.target.querySelector('img[src="x"]')).toBeNull();
    expect(window.__pwned).toBeUndefined();
    expect(text(h.target)).toContain(evil);
  });
});
