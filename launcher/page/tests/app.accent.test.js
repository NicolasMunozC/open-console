import { describe, it, expect, afterEach } from 'vitest';
import { baseState, makeManualBridge, mountApp, sampleGame, sampleProfile } from './helpers.js';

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

function primaryButtons(root) {
  return [...root.querySelectorAll('.btn.primary, .mitem.primary')];
}

function expectAccentFollowsFocus(root, focused) {
  const primary = primaryButtons(root);
  expect(primary).toHaveLength(1);
  expect(primary[0]).toBe(focused);
  expect(primary[0].classList.contains('focused')).toBe(true);
  for (const button of root.querySelectorAll('.btn, .mitem')) {
    if (button !== focused) {
      expect(button.classList.contains('primary')).toBe(false);
    }
  }
}

describe('accent colour follows focus', () => {
  it('on the error screen the filled action is the focused button', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      baseState({
        screen: 'error',
        profile: sampleProfile(),
        error: { code: 'game_failed', retry: true },
      }),
    );
    const buttons = h.target.querySelectorAll('[data-error-action]');
    expect(buttons).toHaveLength(2);
    expect(document.activeElement).toBe(buttons[0]);
    expectAccentFollowsFocus(h.target, buttons[0]);
    await h.input('right');
    expect(document.activeElement).toBe(buttons[1]);
    expectAccentFollowsFocus(h.target, buttons[1]);
    await h.input('accept');
    expect(bridge.actions).toEqual([{ action: 'dismiss_error' }]);
  });

  it('in the menu the filled action follows the focused item', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      baseState({
        screen: 'menu',
        profile: sampleProfile(),
        games: [sampleGame({ key: 'steam:1', name: 'LEGO Worlds' })],
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'running' },
      }),
    );
    const items = h.target.querySelectorAll('[data-menu-item]');
    expect(document.activeElement).toBe(items[0]);
    expectAccentFollowsFocus(h.target, items[0]);
    await h.input('down');
    expect(document.activeElement).toBe(items[1]);
    expectAccentFollowsFocus(h.target, items[1]);
    await h.input('down');
    expect(document.activeElement).toBe(items[2]);
    expectAccentFollowsFocus(h.target, items[2]);
  });

  it('in a confirmation dialog the filled action follows the focused button', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await h.push(
      baseState({
        screen: 'menu',
        profile: sampleProfile(),
        games: [sampleGame({ key: 'steam:1', name: 'LEGO Worlds' })],
        game: { key: 'steam:1', name: 'LEGO Worlds', state: 'running' },
      }),
    );
    await h.input('down');
    await h.input('accept');
    const dialog = h.target.querySelector('[role="dialog"]');
    const buttons = dialog.querySelectorAll('.btn');
    expect(document.activeElement).toBe(buttons[0]);
    expect(buttons[0].classList.contains('primary')).toBe(true);
    expect(buttons[1].classList.contains('primary')).toBe(false);
    await h.input('right');
    expect(document.activeElement).toBe(buttons[1]);
    expect(buttons[1].classList.contains('primary')).toBe(true);
    expect(buttons[0].classList.contains('primary')).toBe(false);
  });
});
