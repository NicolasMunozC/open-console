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
 *   - `open_console_firewall`: { console } — validated console number only; the
 *     host runs the installed helper through pkexec with fixed paths and args
 *   - `run_doctor`: no arguments; the host runs the installed ocd with the
 *     fixed `doctor` argument and never executes fix commands
 *   - `run_doctor_action`: { action } — one structured action from the doctor
 *     JSON; the host maps its id to a fixed allowlist and validates its
 *     console numbers before running anything (CDI output paths are chosen by
 *     the host from a closed list, never sent by the page)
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

const READY_RETRY_BASE_MS = 250;
const READY_RETRY_MAX_MS = 30_000;

export function createTauriBridge({ invoke = realInvoke, listen = realListen } = {}) {
  const connectionCallbacks = new Set();
  const eventCallbacks = new Set();
  let lastConnection = null;
  let sessionCounter = 0;
  let session = 0;
  let unlisteners = [];
  let readyRetryTimer = null;
  let readyRetryDelayMs = READY_RETRY_BASE_MS;

  function isActive() {
    return connectionCallbacks.size > 0 || eventCallbacks.size > 0;
  }

  function removeListeners(list) {
    for (const off of list.splice(0)) {
      try {
        off();
      } catch {
        // ignore
      }
    }
  }

  function clearReadyRetry() {
    if (readyRetryTimer !== null) {
      clearTimeout(readyRetryTimer);
      readyRetryTimer = null;
    }
    readyRetryDelayMs = READY_RETRY_BASE_MS;
  }

  function stopIfIdle() {
    if (isActive() || session === 0) return;
    session = 0;
    clearReadyRetry();
    removeListeners(unlisteners);
  }

  async function announceReady(token) {
    if (session !== token || !isActive()) return;
    try {
      await invoke('admin_ready');
      if (session === token) readyRetryDelayMs = READY_RETRY_BASE_MS;
    } catch {
      if (session !== token || !isActive()) return;
      const delay = readyRetryDelayMs;
      readyRetryDelayMs = Math.min(delay * 2, READY_RETRY_MAX_MS);
      readyRetryTimer = setTimeout(() => {
        readyRetryTimer = null;
        void announceReady(token);
      }, delay);
    }
  }

  async function start() {
    if (session !== 0) return;
    const token = ++sessionCounter;
    session = token;
    readyRetryDelayMs = READY_RETRY_BASE_MS;
    const offs = [];
    try {
      const offConnection = await listen('admin:connection', (event) => {
        if (session !== token) return;
        const state = event?.payload ?? 'connecting';
        lastConnection = state;
        for (const cb of [...connectionCallbacks]) cb(state);
      });
      if (typeof offConnection === 'function') offs.push(offConnection);
      if (session !== token || !isActive()) {
        if (session === token) session = 0;
        removeListeners(offs);
        return;
      }

      const offEvent = await listen('admin:event', (event) => {
        if (session !== token) return;
        const payload = event?.payload;
        for (const cb of [...eventCallbacks]) cb(payload);
      });
      if (typeof offEvent === 'function') offs.push(offEvent);
      if (session !== token || !isActive()) {
        if (session === token) session = 0;
        removeListeners(offs);
        return;
      }

      unlisteners = offs.splice(0);
    } catch {
      // Tauri is absent (for example the built page opened in a browser);
      // there is no host to retry against, so keep the connection screen.
      if (session === token) session = 0;
      removeListeners(offs);
      removeListeners(unlisteners);
      return;
    }
    await announceReady(token);
  }

  function ensureStarted() {
    if (session === 0) void start();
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

  function openFirewall(console) {
    if (!Number.isInteger(console) || console < 1 || console > 8) {
      return Promise.reject({
        code: 'invalid_console',
        message: 'console number must be between 1 and 8',
      });
    }
    try {
      return Promise.resolve(invoke('open_console_firewall', { console })).catch((err) =>
        Promise.reject(normalizeError(err)),
      );
    } catch (err) {
      return Promise.reject(normalizeError(err));
    }
  }

  function runDoctor() {
    try {
      return Promise.resolve(invoke('run_doctor')).catch((err) =>
        Promise.reject(normalizeError(err)),
      );
    } catch (err) {
      return Promise.reject(normalizeError(err));
    }
  }

  function runDoctorAction(action) {
    try {
      return Promise.resolve(invoke('run_doctor_action', { action })).catch((err) =>
        Promise.reject(normalizeError(err)),
      );
    } catch (err) {
      return Promise.reject(normalizeError(err));
    }
  }

  return { onConnection, onEvent, request, openFirewall, runDoctor, runDoctorAction };
}

const defaultBridge = createTauriBridge();

export const onConnection = (cb) => defaultBridge.onConnection(cb);
export const onEvent = (cb) => defaultBridge.onEvent(cb);
export const request = (op) => defaultBridge.request(op);
export const openFirewall = (console) => defaultBridge.openFirewall(console);
export const runDoctor = () => defaultBridge.runDoctor();
export const runDoctorAction = (action) => defaultBridge.runDoctorAction(action);
