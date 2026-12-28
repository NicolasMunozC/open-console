import { invoke as realInvoke } from '@tauri-apps/api/core';
import { listen as realListen } from '@tauri-apps/api/event';

/**
 * Real bridge to the Tauri admin shell.
 *
 * Events (host -> page):
 *   - `admin:connection`: connection state string
 *   - `admin:event`: one `ocd` admin event JSON object (or synthetic `resync`)
 * Commands (page -> host):
 *   - `admin_ready`: tells the host the page is listening; the host replays the
 *     current connection state and the last snapshot/state event
 *   - `admin_request`: { operation } — a host allow-listed operation object,
 *     never a free path or HTTP method
 */

function normalizeError(err) {
  if (
    err &&
    typeof err === 'object' &&
    typeof err.code === 'string' &&
    typeof err.message === 'string'
  ) {
    return err;
  }
  const message = typeof err === 'string' ? err : err?.message || 'desktop host unavailable';
  return { code: 'host_unavailable', message };
}

export function createTauriBridge({ invoke = realInvoke, listen = realListen } = {}) {
  const connectionCallbacks = new Set();
  const eventCallbacks = new Set();
  let lastConnection = null;
  let started = false;
  let listening = null;
  let unlisteners = [];

  function stopIfIdle() {
    if (connectionCallbacks.size === 0 && eventCallbacks.size === 0) {
      for (const off of unlisteners.splice(0)) {
        try {
          off();
        } catch {
          // ignore
        }
      }
      started = false;
      listening = null;
    }
  }

  async function start() {
    if (started) return;
    started = true;
    try {
      const offConnection = await listen('admin:connection', (event) => {
        const state = event?.payload ?? 'connecting';
        lastConnection = state;
        for (const cb of [...connectionCallbacks]) cb(state);
      });
      const offEvent = await listen('admin:event', (event) => {
        const payload = event?.payload;
        for (const cb of [...eventCallbacks]) cb(payload);
      });
      unlisteners = [offConnection, offEvent].filter((fn) => typeof fn === 'function');
      await invoke('admin_ready');
    } catch {
      // Tauri is absent (for example the built page opened in a browser);
      // the page keeps its connection screen without crashing.
    }
  }

  function ensureStarted() {
    if (!listening) listening = start();
    return listening;
  }

  function onConnection(cb) {
    connectionCallbacks.add(cb);
    if (lastConnection !== null) cb(lastConnection);
    ensureStarted();
    return () => {
      connectionCallbacks.delete(cb);
      stopIfIdle();
    };
  }

  function onEvent(cb) {
    eventCallbacks.add(cb);
    ensureStarted();
    return () => {
      eventCallbacks.delete(cb);
      stopIfIdle();
    };
  }

  function request(operation) {
    try {
      return Promise.resolve(invoke('admin_request', { operation })).catch((err) =>
        Promise.reject(normalizeError(err)),
      );
    } catch (err) {
      return Promise.reject(normalizeError(err));
    }
  }

  return { onConnection, onEvent, request };
}

const defaultBridge = createTauriBridge();

export const onConnection = (cb) => defaultBridge.onConnection(cb);
export const onEvent = (cb) => defaultBridge.onEvent(cb);
export const request = (op) => defaultBridge.request(op);
