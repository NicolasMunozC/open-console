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
  it('shows the daemon connection state and reconnects to the consoles view', async () => {
    const bridge = makeManualBridge();
    const h = await boot(bridge);
    await settle();
    expect(text(h.target)).toContain('Reconectando');
    expect(h.target.querySelector('main')?.getAttribute('data-connection')).toBe('connecting');

    await h.sync(() => bridge.emitConnection('stopped'));
    expect(text(h.target)).toContain('Servicio parado');
    expect(text(h.target)).toContain('El servicio está parado');
    expect(h.target.querySelector('main')?.getAttribute('data-connection')).toBe('stopped');

    bridge.setResponse('status', {
      ready: false,
      rebuild_error: 'podman is not answering',
    });
    await h.sync(() => bridge.emitConnection('rebuilding'));
    await settle();
    expect(text(h.target)).toContain('Preparando el servicio');
    expect(text(h.target)).toContain('podman is not answering');
    expect(h.target.querySelector('main')?.getAttribute('data-connection')).toBe('rebuilding');

    bridge.setResponse('status', { ready: true, rebuild_error: null, version: '0.1.0' });
    await h.sync(() => bridge.emitConnection('ready'));
    await settle(16);
    await settle(16);
    expect(text(h.target)).toContain('Servicio en marcha');
    expect(text(h.target)).toContain('TV comedor');
    expect(h.target.querySelector('main')?.getAttribute('data-connection')).toBe('ready');
  });
});
