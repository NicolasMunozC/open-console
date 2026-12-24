/**
 * Only image URLs with the schemes allowed by the page CSP are used.
 * Everything else is treated as missing and the page draws its own art.
 */
const DATA_IMAGE_RE = /^data:image\/(?:png|jpeg|webp|gif|svg\+xml)(?:;[a-z0-9=.+-]+)*[,;]/i;
const CONTROL_OR_SPACE_RE = /[\s\u0000-\u001f\u007f]/;
const DATA_UNSAFE_RE = /[<>]/;

export function safeImageUrl(value) {
  if (typeof value !== 'string' || value.length === 0) return null;
  if (CONTROL_OR_SPACE_RE.test(value)) return null;
  if (value.startsWith('oc-image:')) {
    return value.length > 'oc-image:'.length ? value : null;
  }
  if (/^http:\/\/oc-image\.localhost\//i.test(value)) {
    try {
      const u = new URL(value);
      if (u.protocol !== 'http:' || u.hostname !== 'oc-image.localhost' || u.port) return null;
      return value;
    } catch {
      return null;
    }
  }
  if (DATA_IMAGE_RE.test(value)) {
    if (DATA_UNSAFE_RE.test(value)) return null;
    return value;
  }
  return null;
}
