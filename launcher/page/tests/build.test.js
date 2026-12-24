// @vitest-environment node
import { describe, it, expect } from 'vitest';
import { build } from 'vite';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));

describe('production build', () => {
  it('emits static relative assets with no inline script and no fake bridge', async () => {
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
    // No inline script blocks: every script tag loads a relative file.
    expect(htmlText).not.toMatch(/<script(?![^>]*\bsrc=)[^>]*>/i);
    expect(htmlText).toMatch(/<script[^>]*\bsrc="\.\/assets\//);
    // CSP from index.html is preserved.
    expect(htmlText).toContain("default-src 'none'");
    expect(htmlText).toContain("script-src 'self'");
    // No external fonts or URLs in the shell.
    expect(htmlText).not.toMatch(/https?:\/\/(?!oc-image\.localhost|ipc\.localhost)/);
    expect(htmlText).not.toMatch(/fonts\.googleapis|cdn\./i);

    const js = output
      .filter((f) => f.type === 'chunk')
      .map((f) => String(f.code))
      .join('\n');
    // The fake bridge and its sample data must not be bundled in production.
    expect(js).not.toContain('FAKE_BRIDGE_MARKER');
    expect(js).not.toContain('createFakeBridge');
    expect(js).not.toContain('debugEmitInput');
    expect(js).not.toContain('__ocFake');
    // Real bridge command/event names are present.
    expect(js).toContain('launcher_send');
    expect(js).toContain('launcher:state');
    expect(js).not.toMatch(/eval\(|new Function\(/);
  }, 30000);
});
