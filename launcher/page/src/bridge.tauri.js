import { invoke as realInvoke } from '@tauri-apps/api/core';
import { listen as realListen } from '@tauri-apps/api/event';

/**
 * Real bridge to the T6d Tauri host.
 *
 * Events (host -> page):
 *   - `launcher:state`: full state object, version 1 (see README)
 *   - `launcher:input`: one input name string
 * Commands (page -> host):
 *   - `launcher_ready`: tells the host the page is listening; the host answers
 *     by emitting the current `launcher:state`
 *   - `launcher_send`: { action, arg } (arg is null when omitted)
 */
export function createTauriBridge({ invoke = realInvoke, listen = realListen } = {}) {
  const stateCallbacks = new Set();
  const inputCallbacks = new Set();
  let lastState = null;
  let started = false;
  let listening = null;
  let unlisteners = [];

  async function start() {
    if (started) return;
    started = true;
    try {
      const offState = await listen('launcher:state', (event) => {
        lastState = event?.payload ?? null;
        for (const cb of [...stateCallbacks]) cb(lastState);
      });
      const offInput = await listen('launcher:input', (event) => {
        const name = event?.payload;
        for (const cb of [...inputCallbacks]) cb(name);
      });
      unlisteners = [offState, offInput].filter((fn) => typeof fn === 'function');
      await invoke('launcher_ready');
    } catch {
      // Tauri is absent (for example when the built page is opened in a browser);
      // the page keeps its loading screen without crashing.
    }
  }

  function ensureStarted() {
    if (!listening) listening = start();
    return listening;
  }

  function onState(cb) {
    stateCallbacks.add(cb);
    if (lastState !== null) cb(lastState);
    ensureStarted();
    return () => {
      stateCallbacks.delete(cb);
      if (stateCallbacks.size === 0 && inputCallbacks.size === 0) {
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
    };
  }

  function onInput(cb) {
    inputCallbacks.add(cb);
    ensureStarted();
    return () => {
      inputCallbacks.delete(cb);
      if (stateCallbacks.size === 0 && inputCallbacks.size === 0) {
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
    };
  }

  function send(action, arg) {
    try {
      const pending = invoke('launcher_send', { action, arg: arg === undefined ? null : arg });
      if (pending && typeof pending.catch === 'function') pending.catch(() => {});
    } catch {
      // ignore when the host is absent
    }
  }

  return { onState, onInput, send };
}

const defaultBridge = createTauriBridge();

export const onState = (cb) => defaultBridge.onState(cb);
export const onInput = (cb) => defaultBridge.onInput(cb);
export const send = (action, arg) => defaultBridge.send(action, arg);
