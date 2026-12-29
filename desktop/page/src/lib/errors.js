/**
 * @typedef {{ code: string, message: string, status?: number }} ErrorShape
 */

/** @param {unknown} err @returns {ErrorShape} */
export function normalizeError(err) {
  if (err && typeof err === 'object') {
    const shaped = /** @type {Record<string, unknown>} */ (err);
    /** @type {ErrorShape} */
    const out = {
      code: typeof shaped.code === 'string' ? shaped.code : 'error',
      message: typeof shaped.message === 'string' ? shaped.message : String(err),
    };
    if (typeof shaped.status === 'number') out.status = shaped.status;
    return out;
  }
  return { code: 'error', message: String(err) };
}
