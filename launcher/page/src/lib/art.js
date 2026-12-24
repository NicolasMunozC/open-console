export const PALETTE_COUNT = 6;
export const AVATAR_COLOR_COUNT = 8;

function hashText(input) {
  const text = typeof input === 'string' && input.length > 0 ? input : '?';
  let h = 0;
  for (let i = 0; i < text.length; i++) {
    h = (h * 31 + text.charCodeAt(i)) % 9973;
  }
  return h;
}

export function artPaletteIndex(name) {
  return hashText(name) % PALETTE_COUNT;
}

export function avatarColorIndex(id) {
  return hashText(id) % AVATAR_COLOR_COUNT;
}

export function initialOf(name) {
  const text = typeof name === 'string' ? name.trim() : '';
  if (!text) return '?';
  const first = Array.from(text)[0];
  return first ? first.toUpperCase() : '?';
}
