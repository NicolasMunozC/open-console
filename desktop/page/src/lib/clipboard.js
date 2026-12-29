/**
 * Copies text to the system clipboard without executing anything.
 * Uses the async Clipboard API when available and a selected textarea fallback
 * in plain browsers/tests that do not provide it.
 */

/** @param {string} value */
export async function copyText(value) {
  const text = typeof value === 'string' ? value : '';
  if (!text) return false;
  try {
    if (
      typeof navigator !== 'undefined' &&
      navigator.clipboard &&
      typeof navigator.clipboard.writeText === 'function'
    ) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through to the selection fallback.
  }
  try {
    if (typeof document === 'undefined' || typeof document.execCommand !== 'function') {
      return false;
    }
    const area = document.createElement('textarea');
    area.value = text;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.opacity = '0';
    document.body.appendChild(area);
    try {
      area.select();
      return Boolean(document.execCommand('copy'));
    } finally {
      area.remove();
    }
  } catch {
    return false;
  }
}
