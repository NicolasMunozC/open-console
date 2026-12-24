import { describe, it, expect } from 'vitest';
import { safeImageUrl } from '../src/lib/images.js';

describe('safeImageUrl', () => {
  it('accepts the expected image schemes only', () => {
    expect(safeImageUrl('oc-image://abc/cover')).toBe('oc-image://abc/cover');
    expect(safeImageUrl('oc-image:abc')).toBe('oc-image:abc');
    expect(safeImageUrl('http://oc-image.localhost/steam/332310/cover?x=1')).toBe(
      'http://oc-image.localhost/steam/332310/cover?x=1',
    );
    expect(safeImageUrl('data:image/svg+xml,%3Csvg%3E%3C/svg%3E')).toBe(
      'data:image/svg+xml,%3Csvg%3E%3C/svg%3E',
    );
    expect(safeImageUrl('data:image/png;base64,AAAA')).toBe('data:image/png;base64,AAAA');
  });

  it('rejects everything else', () => {
    for (const bad of [
      '',
      null,
      undefined,
      42,
      'javascript:alert(1)',
      'data:text/html,<script>',
      'https://example.com/x.png',
      'http://evil.localhost/x.png',
      'http://oc-image.localhost.evil.com/x.png',
      'http://oc-image.localhost:8080/x.png',
      'http://oc-image.localhost/x.png\nfoo',
      'file:///etc/passwd',
      '//evil.example/x.png',
      'oc-image:',
      'oc-image:foo bar',
      'data:image/svg+xml,<svg onload=alert(1)>',
    ]) {
      expect(safeImageUrl(bad), String(bad)).toBeNull();
    }
  });
});
