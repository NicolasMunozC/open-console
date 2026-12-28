import { describe, it, expect, afterEach } from 'vitest';
import { makeManualBridge, mountApp, settle, text } from './helpers.js';

let cleanup = [];
afterEach(async () => {
  for (const fn of cleanup.reverse()) await fn();
  cleanup = [];
  document.body.innerHTML = '';
});

async function boot(bridge) {
  const handle = await mountApp(bridge);
  cleanup.push(handle.destroy);
  return handle;
}

describe('desktop shell page', () => {
  it('shows the daemon connection state without any view or styling', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await settle();
    expect(text(h.target)).toContain('Connecting');
    expect(h.target.querySelector('main')?.getAttribute('data-connection')).toBe('connecting');

    await h.sync(() => bridge.emitConnection('stopped'));
    expect(text(h.target)).toContain('Daemon stopped');
    expect(h.target.querySelector('main')?.getAttribute('data-connection')).toBe('stopped');

    await h.sync(() => bridge.emitConnection('rebuilding'));
    expect(text(h.target)).toContain('Rebuilding');

    await h.sync(() => bridge.emitConnection('ready'));
    await settle();
    expect(text(h.target)).toContain('Connected');
    expect(h.target.querySelector('main')?.getAttribute('data-connection')).toBe('ready');
  });
});
