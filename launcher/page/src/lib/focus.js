export function clampIndex(index, length) {
  if (!Number.isFinite(length) || length <= 0) return 0;
  const n = Number.isFinite(index) ? Math.trunc(index) : 0;
  if (n < 0) return 0;
  if (n > length - 1) return length - 1;
  return n;
}

/**
 * Keeps a focus target by its key when a list is reordered or changed.
 * If the key disappeared, falls back to the previous index clamped to the list.
 */
export function reconcileIndex(items, keyOf, wantedKey, fallbackIndex) {
  const length = Array.isArray(items) ? items.length : 0;
  if (length === 0) return 0;
  if (wantedKey !== null && wantedKey !== undefined) {
    for (let i = 0; i < length; i++) {
      if (keyOf(items[i]) === wantedKey) return i;
    }
  }
  return clampIndex(fallbackIndex, length);
}

export function neighborIndex(index, delta, length, wrap = false) {
  if (length <= 0) return 0;
  if (wrap) {
    return (((index + delta) % length) + length) % length;
  }
  return clampIndex(index + delta, length);
}

export function jumpIndex(index, direction, step, length) {
  if (length <= 0) return 0;
  return clampIndex(index + direction * step, length);
}

export function wrapIndex(index, delta, length) {
  if (length <= 0) return 0;
  return (((index + delta) % length) + length) % length;
}
