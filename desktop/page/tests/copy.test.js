import { describe, it, expect, afterEach } from 'vitest';
import { makeManualBridge, mountApp, settle, text } from './helpers.js';

let cleanup = [];

afterEach(async () => {
  for (const fn of cleanup.reverse()) await fn();
  cleanup = [];
  document.body.innerHTML = '';
});

function button(root, label) {
  return [...root.querySelectorAll('button')].find(
    (el) =>
      el.getAttribute('aria-label') === label ||
      (el.textContent || '').replace(/\s+/g, ' ').trim() === label,
  );
}

describe('copy across views', () => {
  it('speaks about any console device in the new profile form', async () => {
    const bridge = makeManualBridge();
    const target = document.createElement('div');
    document.body.appendChild(target);
    const app = await mountApp(bridge);
    cleanup.push(app.destroy);
    await app.sync(() => bridge.emitConnection('ready'));
    await settle(16);
    await settle(16);
    const navProfiles = [...app.target.querySelectorAll('nav button')].find(
      (el) => text(el) === 'Perfiles',
    );
    await app.sync(() => navProfiles.click());
    await settle();
    const profiles = app.target.querySelector('[data-section="profiles"]');
    await app.sync(() => button(profiles, '+ Nuevo perfil').click());
    await settle();
    const view = text(profiles);
    expect(view).toContain('Se verá en la pantalla de perfiles de la consola.');
    expect(view).not.toContain('del televisor');
    await app.sync(() => button(profiles, 'Crear perfil').click());
    await settle();
    expect(text(profiles)).toContain('Se verá en la pantalla de perfiles de la consola.');
    expect(text(profiles)).not.toContain('del televisor');
  });
});
