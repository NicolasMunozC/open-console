// @vitest-environment node
import { describe, it, expect } from 'vitest';
import { build } from 'vite';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));

describe('production build', () => {
  it('emits static relative assets under a strict CSP with no fake bridge', async () => {
    const result = await build({
      root,
      configFile: fileURLToPath(new URL('../vite.config.js', import.meta.url)),
      mode: 'production',
      logLevel: 'silent',
      build: { write: false },
    });
    const output = Array.isArray(result) ? result[0].output : result.output;
    const html = output.find((f) => f.fileName === 'index.html');
    expect(html).toBeTruthy();
    const htmlText = String(html.source);
    expect(htmlText).not.toMatch(/<script(?![^>]*\bsrc=)[^>]*>/i);
    expect(htmlText).toMatch(/<script[^>]*\bsrc="\.\/assets\//);
    expect(htmlText).toContain("default-src 'none'");
    expect(htmlText).toContain("script-src 'self'");
    expect(htmlText).toContain("connect-src ipc: http://ipc.localhost");
    expect(htmlText).not.toMatch(/https?:\/\/(?!oc-image\.localhost|ipc\.localhost)/);
    expect(htmlText).not.toMatch(/fonts\.googleapis|cdn\./i);

    const js = output
      .filter((f) => f.type === 'chunk')
      .map((f) => String(f.code))
      .join('\n');
    expect(js).not.toContain('FAKE_BRIDGE_MARKER');
    expect(js).not.toContain('createFakeBridge');
    expect(js).not.toContain('debugEmitEvent');
    expect(js).toContain('admin_request');
    expect(js).toContain('admin:connection');
    expect(js).toContain('admin:event');
    expect(js).not.toMatch(/eval\(|new Function\(/);
  }, 30000);
});
